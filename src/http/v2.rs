//! Versioned `/v2` store routes: ordinary JSON objects and arrays instead of the
//! legacy double-encoded string envelopes. Legacy v0 routes stay unchanged.
use actix_web::{HttpResponse, Responder, delete, get, patch, post, web};
use serde_json::{Map, Value, json};

use super::error::ApiError;
use super::{kv, run_patch};
use crate::checker::{self, CompileResult, Diagnostic};
use crate::state::AppState;
use crate::store::{Command, Response, StoreError, legacy};

/// Register the `/v2` store routes.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(index)
        .service(ip)
        .service(insert)
        .service(list)
        .service(get_key)
        .service(delete_key)
        .service(patch_key)
        .service(patch_typescript_key);
}

/// `GET /v2/` answers a plain JSON welcome object.
#[get("/v2/")]
pub async fn index() -> impl Responder {
    HttpResponse::Ok().json(json!({"message": "Welcome to rs3"}))
}

/// `GET /v2/ip` reports the configured host as a plain JSON object.
#[get("/v2/ip")]
pub async fn ip(state: web::Data<AppState>) -> impl Responder {
    let host = state.settings.server.host.clone();
    HttpResponse::Ok().json(json!({"ip": host}))
}

/// `POST /v2/insert` stores every string pair and returns the inserted object.
#[post("/v2/insert")]
pub async fn insert(
    state: web::Data<AppState>,
    body: web::Bytes,
) -> Result<HttpResponse, ApiError> {
    let text = std::str::from_utf8(&body)
        .map_err(|e| StoreError::MalformedJson(format!("body is not valid UTF-8: {e}")))?;
    let entries = legacy::parse_insert_body(text)?;
    let mut object = Map::new();
    for (key, value) in &entries {
        object.insert(key.clone(), Value::String(value.clone()));
    }
    kv::apply(&state, Command::Put { entries }).await?;
    Ok(HttpResponse::Ok().json(Value::Object(object)))
}

/// `GET /v2/key/{key}` returns `{"key": ..., "value": ...}`.
#[get("/v2/key/{key}")]
pub async fn get_key(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    kv::read_barrier(&state).await?;
    let key = path.into_inner();
    let value = state.store.get(&key)?;
    Ok(HttpResponse::Ok().json(json!({"key": key, "value": value})))
}

/// `DELETE /v2/key/{key}` removes the key and returns `{"key": ..., "value": ...}`.
#[delete("/v2/key/{key}")]
pub async fn delete_key(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let key = path.into_inner();
    match kv::apply(&state, Command::Remove { key: key.clone() }).await? {
        Response::Removed(value) => {
            Ok(HttpResponse::Ok().json(json!({"key": key, "value": value})))
        }
        _ => Err(ApiError::Internal),
    }
}

/// `GET /v2/list` returns an array of `{"key": ..., "value": ...}` sorted by key.
#[get("/v2/list")]
pub async fn list(state: web::Data<AppState>) -> Result<HttpResponse, ApiError> {
    kv::read_barrier(&state).await?;
    let items: Vec<Value> = state
        .store
        .list()
        .into_iter()
        .map(|(key, value)| json!({"key": key, "value": value}))
        .collect();
    Ok(HttpResponse::Ok().json(items))
}

/// `PATCH /v2/key/{key}` runs the stored script and returns `{"key": ..., "result": ...}`.
#[patch("/v2/key/{key}")]
pub async fn patch_key(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let key = path.into_inner();
    kv::read_barrier(&state).await?;
    let source = state.store.get(&key)?;
    let result = run_patch(&state, key.clone(), source).await?;
    Ok(HttpResponse::Ok().json(json!({"key": key, "result": result})))
}

/// Format diagnostics as the `typescript_error` message, one entry per diagnostic in order.
fn diagnostics_message(diagnostics: &[Diagnostic]) -> String {
    let entries: Vec<String> = diagnostics
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{} TS{}: {}",
                d.file, d.line, d.column, d.code, d.message
            )
        })
        .collect();
    format!("typescript error: {}", entries.join("; "))
}

/// `PATCH /v2/typescript/{key}` compiles the stored TypeScript value and runs the emitted
/// JavaScript on the JS pool, with the same limits and cluster semantics as `PATCH /v2/key/{key}`.
#[patch("/v2/typescript/{key}")]
pub async fn patch_typescript_key(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let key = path.into_inner();
    kv::read_barrier(&state).await?;
    let source = state.store.get(&key)?;
    let script = match checker::compile(&source) {
        Ok(CompileResult::Js(js)) => js,
        Ok(CompileResult::Diagnostics(diagnostics)) => {
            return Err(ApiError::TypeScriptError(diagnostics_message(&diagnostics)));
        }
        Err(error) => {
            eprintln!("error: checker failure: {error}");
            return Err(ApiError::Internal);
        }
    };
    let result = run_patch(&state, key.clone(), script).await?;
    Ok(HttpResponse::Ok().json(json!({"key": key, "result": result})))
}

#[cfg(test)]
mod tests {
    use crate::http::configure;
    use crate::http::tests::assert_json_error;
    use crate::state::test_state;
    use actix_web::http::StatusCode;
    use actix_web::{App, test as atest, web};
    use serde_json::{Value, json};

    async fn call<S, R>(app: &S, req: R) -> (StatusCode, web::Bytes)
    where
        S: actix_web::dev::Service<
                R,
                Response = actix_web::dev::ServiceResponse,
                Error = actix_web::Error,
            >,
    {
        let resp = atest::call_service(app, req).await;
        let status = resp.status();
        (status, atest::read_body(resp).await)
    }

    fn post(uri: &str, body: &'static str) -> atest::TestRequest {
        atest::TestRequest::post()
            .uri(uri)
            .insert_header(("Content-Type", "application/json"))
            .set_payload(body)
    }

    #[actix_web::test]
    async fn v2_round_trip_returns_plain_json_containers() {
        let state = test_state();
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let (status, body) = call(
            &app,
            post("/v2/insert", r#"{"q":"say \"hi\"","u":"ü €","a":"1"}"#).to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let echoed: Value = serde_json::from_slice(&body).expect("plain JSON object");
        assert_eq!(echoed, json!({"q": "say \"hi\"", "u": "ü €", "a": "1"}));
        assert_eq!(
            serde_json::from_slice::<Value>(&body)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            3
        );
        let (status, body) =
            call(&app, atest::TestRequest::get().uri("/v2/list").to_request()).await;
        assert_eq!(status, StatusCode::OK);
        let listed: Value = serde_json::from_slice(&body).expect("plain JSON array");
        assert_eq!(
            listed,
            json!([
                {"key": "a", "value": "1"},
                {"key": "q", "value": "say \"hi\""},
                {"key": "u", "value": "ü €"},
            ])
        );
        let (status, body) = call(
            &app,
            atest::TestRequest::get().uri("/v2/key/q").to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let got: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(got, json!({"key": "q", "value": "say \"hi\""}));
        let (status, body) = call(
            &app,
            atest::TestRequest::delete().uri("/v2/key/q").to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let removed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(removed, json!({"key": "q", "value": "say \"hi\""}));
        assert_eq!(
            state.store.get("q"),
            Err(crate::store::StoreError::NotFound("q".into()))
        );
    }

    #[actix_web::test]
    async fn v2_patch_returns_a_plain_result_object() {
        let state = test_state();
        state.store.insert("m".into(), "6*20".into());
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (status, body) = call(
            &app,
            atest::TestRequest::patch().uri("/v2/key/m").to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let got: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(got, json!({"key": "m", "result": "120"}));
    }

    #[actix_web::test]
    async fn v2_index_ip_and_empty_list_are_plain_json() {
        let state = test_state();
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (status, body) = call(&app, atest::TestRequest::get().uri("/v2/").to_request()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"message": "Welcome to rs3"})
        );
        let (status, body) = call(&app, atest::TestRequest::get().uri("/v2/ip").to_request()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"ip": "test-host"})
        );
        let (status, body) =
            call(&app, atest::TestRequest::get().uri("/v2/list").to_request()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!([]));
    }

    #[actix_web::test]
    async fn v2_errors_match_the_legacy_contract() {
        let state = test_state();
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let resp = atest::call_service(&app, post("/v2/insert", "{bad").to_request()).await;
        assert_json_error(resp, StatusCode::BAD_REQUEST, "malformed_json").await;
        let resp = atest::call_service(&app, post("/v2/insert", r#"{"a": 2}"#).to_request()).await;
        assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        let resp = atest::call_service(
            &app,
            atest::TestRequest::post()
                .uri("/v2/insert")
                .set_payload(vec![0xFF, 0xFE])
                .to_request(),
        )
        .await;
        assert_json_error(resp, StatusCode::BAD_REQUEST, "malformed_json").await;
        let resp = atest::call_service(
            &app,
            atest::TestRequest::get()
                .uri("/v2/key/missing")
                .to_request(),
        )
        .await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        let resp = atest::call_service(
            &app,
            atest::TestRequest::delete()
                .uri("/v2/key/missing")
                .to_request(),
        )
        .await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        let resp = atest::call_service(
            &app,
            atest::TestRequest::patch()
                .uri("/v2/key/missing")
                .to_request(),
        )
        .await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn v2_typescript_patch_reports_result_diagnostics_and_missing_keys() {
        let state = test_state();
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let (status, body) = call(
            &app,
            post("/v2/insert", r#"{"ts":"const n: number = 6 * 20; n"}"#).to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body:?}");
        let (status, body) = call(
            &app,
            atest::TestRequest::patch()
                .uri("/v2/typescript/ts")
                .to_request(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"key": "ts", "result": "120"})
        );

        state
            .store
            .insert("bad".into(), r#"const x: number = "a";"#.into());
        let resp = atest::call_service(
            &app,
            atest::TestRequest::patch()
                .uri("/v2/typescript/bad")
                .to_request(),
        )
        .await;
        let error = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "typescript_error")
            .await;
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("typescript error: /guest.ts:1:7 TS2322:"),
            "{error}"
        );

        let resp = atest::call_service(
            &app,
            atest::TestRequest::patch()
                .uri("/v2/typescript/missing")
                .to_request(),
        )
        .await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    mod cluster {
        use std::time::Duration;

        use crate::raft::testing::Cluster;
        use serde_json::{Value, json};

        async fn call(
            method: reqwest::Method,
            addr: &str,
            path: &str,
            body: &str,
        ) -> (u16, String) {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap();
            let resp = client
                .request(method, format!("http://{addr}{path}"))
                .body(body.to_owned())
                .send()
                .await
                .unwrap();
            (resp.status().as_u16(), resp.text().await.unwrap())
        }

        #[actix_web::test]
        async fn v2_write_through_a_follower_is_visible_on_every_node() {
            let cluster = Cluster::start(3, 3).await;
            let follower = &cluster.addrs[cluster.follower().await];
            let (status, body) = call(
                reqwest::Method::POST,
                follower,
                "/v2/insert",
                r#"{"k":"v"}"#,
            )
            .await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap(),
                json!({"k": "v"})
            );
            for addr in &cluster.addrs {
                let (status, body) = call(reqwest::Method::GET, addr, "/v2/key/k", "").await;
                assert_eq!(status, 200, "{addr}: {body}");
                assert_eq!(
                    serde_json::from_str::<Value>(&body).unwrap(),
                    json!({"key": "k", "value": "v"})
                );
                let (status, body) = call(reqwest::Method::GET, addr, "/v2/list", "").await;
                assert_eq!(status, 200, "{addr}: {body}");
                assert_eq!(
                    serde_json::from_str::<Value>(&body).unwrap(),
                    json!([{"key": "k", "value": "v"}])
                );
            }
            cluster.stop().await;
        }
    }
}
