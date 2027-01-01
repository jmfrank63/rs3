//! Read-only dumb HTTP serving of goal repositories so `git clone` works.
//!
//! `git clone` asks `/info/refs?service=git-upload-pack`; a plain ref listing without the smart
//! service header makes git fall back to dumb HTTP and fetch `HEAD` and loose objects with GET.
//! Every read happens behind the cluster read barrier, so a clone right after `GET /goals/{id}`
//! sees the commit on any node.

use actix_web::http::Method;
use actix_web::{HttpRequest, HttpResponse, web};

use super::error::ApiError;
use super::goals::goals;
use super::kv::{blocking_failed, read_barrier};
use crate::goals::Goals;
use crate::state::AppState;

/// Register the git routes. The shared `AppState` is registered by `http::configure`.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(web::resource("/git/{repo}/{tail:.*}").route(web::route().to(handle)));
}

async fn handle(
    state: web::Data<AppState>,
    path: web::Path<(String, String)>,
    req: HttpRequest,
) -> Result<HttpResponse, ApiError> {
    let (repo, tail) = path.into_inner();
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return Ok(HttpResponse::MethodNotAllowed()
            .insert_header(("Allow", "GET, HEAD"))
            .finish());
    }
    let goals = goals(&state)?;
    read_barrier(&state).await?;
    match tail.as_str() {
        "info/refs" => info_refs(&goals, repo).await,
        "HEAD" => head(&goals, repo).await,
        _ => object(&goals, &repo, &tail).await,
    }
}

async fn info_refs(goals: &Goals, repo: String) -> Result<HttpResponse, ApiError> {
    let goals = goals.clone();
    let head = web::block(move || goals.git_head(&repo))
        .await
        .map_err(blocking_failed)??;
    Ok(match head {
        Some(commit) => HttpResponse::Ok()
            .content_type("text/plain")
            .body(format!("{commit}\trefs/heads/main\n")),
        None => HttpResponse::NotFound().finish(),
    })
}

async fn head(goals: &Goals, repo: String) -> Result<HttpResponse, ApiError> {
    let goals = goals.clone();
    let head = web::block(move || goals.git_head(&repo))
        .await
        .map_err(blocking_failed)??;
    Ok(match head {
        Some(_) => HttpResponse::Ok()
            .content_type("text/plain")
            .body("ref: refs/heads/main\n"),
        None => HttpResponse::NotFound().finish(),
    })
}

async fn object(goals: &Goals, repo: &str, tail: &str) -> Result<HttpResponse, ApiError> {
    let Some(id) = tail.strip_prefix("objects/").and_then(object_path) else {
        return Ok(HttpResponse::NotFound().finish());
    };
    let goals = goals.clone();
    let repo = repo.to_owned();
    let bytes = web::block(move || goals.git_object(&repo, &id))
        .await
        .map_err(blocking_failed)??;
    Ok(match bytes {
        Some(bytes) => HttpResponse::Ok()
            .content_type("application/octet-stream")
            .body(bytes),
        None => HttpResponse::NotFound().finish(),
    })
}

/// A loose object path `ab/cdef...`: two and 38 lowercase hex digits.
fn object_path(path: &str) -> Option<String> {
    let (dir, rest) = path.split_once('/')?;
    let is_hex = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    };
    (dir.len() == 2 && rest.len() == 38 && is_hex(dir) && is_hex(rest))
        .then(|| format!("{dir}{rest}"))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use actix_web::dev::ServiceResponse;
    use actix_web::{App, http::StatusCode, test as atest};

    use super::*;
    use crate::git;
    use crate::state::test_state;
    use crate::storage::{TempDir, open};
    use crate::store::Store;

    struct Fixture {
        _dir: TempDir,
        state: AppState,
        commit: String,
        object: (String, Vec<u8>),
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), NonZeroU32::new(1).unwrap()).unwrap();
        let store = Store::durable(db.clone()).unwrap();
        let base = test_state();
        let state = AppState {
            goals: Some(goals),
            ..AppState::new(store, (*base.settings).clone(), base.js.clone())
        };
        let plan = git::build(1, "task", &[("a.ts".into(), "1".into())]).unwrap();
        let txn = db.begin_write().unwrap();
        git::write_in(&txn, &plan.repository, &plan.commit, &plan.objects).unwrap();
        txn.commit().unwrap();
        let object = plan.objects[0].clone();
        Fixture {
            _dir: dir,
            state,
            commit: plan.commit,
            object,
        }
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

    #[actix_web::test]
    async fn info_refs_head_and_objects_are_served_read_only() {
        let f = fixture();
        let (status, text) = body(
            &f.state,
            atest::TestRequest::get().uri("/git/goal-1/info/refs?service=git-upload-pack"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            String::from_utf8(text).unwrap(),
            format!("{}\trefs/heads/main\n", f.commit)
        );
        let resp = call(
            &f.state,
            atest::TestRequest::with_uri("/git/goal-1/info/refs").method(Method::HEAD),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let (status, text) =
            body(&f.state, atest::TestRequest::get().uri("/git/goal-1/HEAD")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(String::from_utf8(text).unwrap(), "ref: refs/heads/main\n");
        let path = format!(
            "/git/goal-1/objects/{}/{}",
            &f.object.0[..2],
            &f.object.0[2..]
        );
        let (status, bytes) = body(&f.state, atest::TestRequest::get().uri(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(bytes, f.object.1);
    }

    #[actix_web::test]
    async fn unknown_repositories_objects_and_unsafe_paths_answer_404() {
        let f = fixture();
        let missing = "0".repeat(40);
        for path in [
            "/git/goal-9/info/refs".to_owned(),
            "/git/goal-9/HEAD".to_owned(),
            format!("/git/goal-1/objects/00/{missing}"),
            "/git/goal-1/objects/info/packs".to_owned(),
            "/git/goal-1/objects/zz/00000000000000000000000000000000000000".to_owned(),
            "/git/goal-1/objects/ab/short".to_owned(),
            "/git/goal-1/objects/AB/00000000000000000000000000000000000000".to_owned(),
            "/git/goal-1/objects/ab/000000000000000000000000000000000000000".to_owned(),
            "/git/goal-1/objects/ab/%2e%2e%2fx".to_owned(),
            "/git/goal-1/other".to_owned(),
        ] {
            let (status, _) = body(&f.state, atest::TestRequest::get().uri(&path)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        }
    }

    #[actix_web::test]
    async fn writes_and_a_node_without_a_database_are_refused() {
        let f = fixture();
        for method in ["POST", "PUT", "DELETE"] {
            let req = atest::TestRequest::with_uri("/git/goal-1/info/refs")
                .method(method.parse::<Method>().unwrap());
            let resp = call(&f.state, req).await;
            assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED, "{method}");
        }
        let (status, _) = body(
            &test_state(),
            atest::TestRequest::get().uri("/git/goal-1/info/refs"),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn object_path_requires_two_and_thirty_eight_lowercase_hex_digits() {
        let valid = "0".repeat(38);
        assert_eq!(
            object_path(&format!("ab/{valid}")),
            Some(format!("ab{valid}"))
        );
        for bad in [
            format!("abc/{valid}"),
            format!("a/{valid}"),
            format!("ab/{}", "0".repeat(37)),
            format!("ab/{}", "0".repeat(39)),
            format!("zz/{valid}"),
            format!("ab/{}", "g".repeat(38)),
            format!("aB/{valid}"),
            "ab".to_owned(),
            "ab/".to_owned(),
            format!("ab/{valid}/x"),
        ] {
            assert_eq!(object_path(&bad), None, "{bad}");
        }
    }
}
