//! Workspace snapshot routes under `/v2/snapshots`: named git bundles stored in the replicated
//! database. Reads pass the cluster read barrier; writes go through Raft when clustered.
use actix_web::{HttpResponse, get, web};

use super::error::ApiError;
use super::kv::{blocking_failed, read_barrier};
use crate::goals::Goals;
use crate::snapshots::{self, PutOutcome, RemoveOutcome};
use crate::state::AppState;
use crate::store::StoreError;

/// Register the snapshot routes. The shared `AppState` is registered by `http::configure`.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(list).service(download).service(
        web::resource("/v2/snapshots/{name}")
            .app_data(web::PayloadConfig::new(2 * 1024 * 1024))
            .route(web::get().to(get_meta))
            .route(web::put().to(upload))
            .route(web::delete().to(remove)),
    );
}

/// The snapshot routes need the durable database; without one they answer 503 `unavailable`.
fn goals(state: &AppState) -> Result<Goals, ApiError> {
    state.goals.clone().ok_or(ApiError::Unavailable)
}

fn valid_name(name: &str) -> Result<(), ApiError> {
    snapshots::validate_name(name).map_err(|why| StoreError::InvalidInput(why).into())
}

fn valid_bundle(body: &[u8]) -> Result<(), ApiError> {
    snapshots::validate_bundle(body).map_err(|why| StoreError::InvalidInput(why).into())
}

/// `PUT /v2/snapshots/{name}` stores the raw git bundle and answers its metadata.
async fn upload(
    state: web::Data<AppState>,
    path: web::Path<String>,
    body: web::Bytes,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    let name = path.into_inner();
    valid_name(&name)?;
    valid_bundle(&body)?;
    let bytes = body.to_vec();
    let stored = name.clone();
    let outcome = web::block(move || goals.snapshot_put(&stored, &bytes))
        .await
        .map_err(blocking_failed)??;
    match outcome {
        PutOutcome::Stored(meta) => Ok(HttpResponse::Ok().json(meta)),
        PutOutcome::Conflict => Err(ApiError::SnapshotExists(name)),
    }
}

/// `GET /v2/snapshots` lists snapshot metadata sorted by name.
#[get("/v2/snapshots")]
async fn list(state: web::Data<AppState>) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    read_barrier(&state).await?;
    let metas = web::block(move || goals.snapshot_list())
        .await
        .map_err(blocking_failed)??;
    Ok(HttpResponse::Ok().json(metas))
}

/// `GET /v2/snapshots/{name}` returns one snapshot's metadata.
async fn get_meta(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    let name = path.into_inner();
    valid_name(&name)?;
    read_barrier(&state).await?;
    let lookup = name.clone();
    let found = web::block(move || goals.snapshot_meta(&lookup))
        .await
        .map_err(blocking_failed)??;
    found
        .map(|meta| HttpResponse::Ok().json(meta))
        .ok_or(ApiError::SnapshotNotFound(name))
}

/// `GET /v2/snapshots/{name}/bundle` returns the exact stored bundle bytes.
#[get("/v2/snapshots/{name}/bundle")]
async fn download(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    let name = path.into_inner();
    valid_name(&name)?;
    read_barrier(&state).await?;
    let lookup = name.clone();
    let found = web::block(move || goals.snapshot_bundle(&lookup))
        .await
        .map_err(blocking_failed)??;
    match found {
        Some(bytes) => Ok(HttpResponse::Ok()
            .content_type("application/octet-stream")
            .body(bytes)),
        None => Err(ApiError::SnapshotNotFound(name)),
    }
}

/// `DELETE /v2/snapshots/{name}` removes a snapshot and returns its metadata.
async fn remove(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    let name = path.into_inner();
    valid_name(&name)?;
    let lookup = name.clone();
    let outcome = web::block(move || goals.snapshot_remove(&lookup))
        .await
        .map_err(blocking_failed)??;
    match outcome {
        RemoveOutcome::Removed(meta) => Ok(HttpResponse::Ok().json(meta)),
        RemoveOutcome::Missing => Err(ApiError::SnapshotNotFound(name)),
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use actix_web::dev::ServiceResponse;
    use actix_web::{App, http::StatusCode, test as atest, web};
    use serde_json::{Value, json};

    use crate::goals::Goals;
    use crate::http::tests::assert_json_error;
    use crate::snapshots::{MAX_BUNDLE_BYTES, checksum};
    use crate::state::{AppState, test_state};
    use crate::storage::{TempDir, open};
    use crate::store::Store;

    const BUNDLE: &[u8] =
        b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 refs/heads/main\n\nPACKdata";
    const OTHER: &[u8] = b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\nOTHER";

    struct Fixture {
        _dir: TempDir,
        state: AppState,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), NonZeroU32::new(1).unwrap()).unwrap();
        let store = Store::durable(db).unwrap();
        let base = test_state();
        let state = AppState {
            goals: Some(goals),
            ..AppState::new(store, (*base.settings).clone(), base.js.clone())
        };
        Fixture { _dir: dir, state }
    }

    async fn call(state: &AppState, req: atest::TestRequest) -> ServiceResponse {
        let app =
            atest::init_service(App::new().configure(crate::http::configure(state.clone()))).await;
        atest::call_service(&app, req.to_request()).await
    }

    async fn body(state: &AppState, req: atest::TestRequest) -> (StatusCode, Vec<u8>) {
        let resp = call(state, req).await;
        let status = resp.status();
        (status, atest::read_body(resp).await.to_vec())
    }

    fn upload(name: &str, bytes: impl Into<web::Bytes>) -> atest::TestRequest {
        atest::TestRequest::put()
            .uri(&format!("/v2/snapshots/{name}"))
            .set_payload(bytes)
    }

    #[actix_web::test]
    async fn snapshot_api_round_trips_and_reports_conflicts() {
        let f = fixture();
        let (status, text) = body(&f.state, upload("work", BUNDLE)).await;
        assert_eq!(status, StatusCode::OK);
        let meta: Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(
            meta,
            json!({"name": "work", "size": BUNDLE.len(), "checksum": checksum(BUNDLE)})
        );
        let (status, text) = body(&f.state, upload("alpha", BUNDLE)).await;
        assert_eq!(status, StatusCode::OK);
        let alpha: Value = serde_json::from_slice(&text).unwrap();
        let (status, text) = body(&f.state, atest::TestRequest::get().uri("/v2/snapshots")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&text).unwrap(),
            json!([alpha, meta])
        );
        let (status, text) = body(
            &f.state,
            atest::TestRequest::get().uri("/v2/snapshots/work"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&text).unwrap(), meta);
        let (status, bytes) = body(
            &f.state,
            atest::TestRequest::get().uri("/v2/snapshots/work/bundle"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, BUNDLE);
        let (status, text) = body(&f.state, upload("work", BUNDLE)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&text).unwrap(), meta);
        let resp = call(&f.state, upload("work", OTHER)).await;
        assert_json_error(resp, StatusCode::CONFLICT, "snapshot_exists").await;
        let (status, text) = body(
            &f.state,
            atest::TestRequest::delete().uri("/v2/snapshots/work"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&text).unwrap(), meta);
        for path in ["/v2/snapshots/work", "/v2/snapshots/work/bundle"] {
            let resp = call(&f.state, atest::TestRequest::get().uri(path)).await;
            assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        }
        let resp = call(
            &f.state,
            atest::TestRequest::delete().uri("/v2/snapshots/work"),
        )
        .await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn snapshot_requests_validate_names_bundles_limit_and_database() {
        let f = fixture();
        for name in [".bad", "-bad", &"x".repeat(65)] {
            let resp = call(&f.state, upload(name, BUNDLE)).await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
            let resp = call(
                &f.state,
                atest::TestRequest::get().uri(&format!("/v2/snapshots/{name}")),
            )
            .await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
            let resp = call(
                &f.state,
                atest::TestRequest::delete().uri(&format!("/v2/snapshots/{name}")),
            )
            .await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        for bad in [
            b"".as_slice(),
            b"not a bundle",
            b"# v2 git bundle\n\nPACK",
            b"# v2 git bundle\n0123456789abcdef0123456789abcdef01234567 HEAD\n\n",
        ] {
            let resp = call(&f.state, upload("bad", bad.to_vec())).await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        let mut big = BUNDLE.to_vec();
        big.resize(MAX_BUNDLE_BYTES + 1, 0);
        let resp = call(&f.state, upload("big", big)).await;
        assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        let mut at_limit = BUNDLE.to_vec();
        at_limit.resize(MAX_BUNDLE_BYTES, 0);
        let (status, _) = body(&f.state, upload("limit", at_limit)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, text) = body(&f.state, atest::TestRequest::get().uri("/v2/snapshots")).await;
        assert_eq!(status, StatusCode::OK);
        let listed: Value = serde_json::from_slice(&text).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["name"], "limit");

        let state = test_state();
        for req in [
            upload("work", BUNDLE),
            atest::TestRequest::get().uri("/v2/snapshots"),
            atest::TestRequest::get().uri("/v2/snapshots/work"),
            atest::TestRequest::get().uri("/v2/snapshots/work/bundle"),
            atest::TestRequest::delete().uri("/v2/snapshots/work"),
        ] {
            let resp = call(&state, req).await;
            assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
        }
    }
}
