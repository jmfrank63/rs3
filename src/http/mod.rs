//! HTTP layer: the route table and its handlers.
use actix_web::{HttpResponse, Responder, get, patch, web};

use crate::checker::{self, CompileResult, Diagnostic};
use crate::state::AppState;
use error::ApiError;

pub mod auth;
pub mod error;
pub mod git;
pub mod goals;
pub mod kv;
pub mod log;
pub mod raft;
pub mod sessions;
pub mod snapshots;
pub mod v2;

/// Build the app configuration for one shared `AppState`.
///
/// The `web::Data` is created here exactly once; the returned closure only
/// clones it, so every actix worker (and every test app) built from clones of
/// this closure sees the same store and settings.
pub fn configure(state: AppState) -> impl Fn(&mut web::ServiceConfig) + Clone + Send + 'static {
    let data = web::Data::new(state);
    move |cfg: &mut web::ServiceConfig| {
        cfg.app_data(data.clone())
            .service(index)
            .service(status)
            .service(patch_key)
            .configure(kv::configure)
            .configure(v2::configure)
            .configure(snapshots::configure)
            .configure(git::configure)
            .configure(goals::configure)
            .configure(sessions::configure);
    }
}

/// `GET /` answers with the JSON welcome string.
#[get("/")]
pub async fn index() -> impl Responder {
    HttpResponse::Ok().json("Welcome to rs3")
}

/// `GET /ip` reports the configured host as the legacy JSON string `"{'IP' : '<host>'}"`.
///
/// The host comes from the settings in the injected `web::Data<AppState>`,
/// loaded once at startup; the handler never re-reads configuration.
#[get("/ip")]
pub async fn status(state: web::Data<AppState>) -> impl Responder {
    HttpResponse::Ok().json(format!("{{'IP' : '{}'}}", state.settings.server.host))
}

/// `PATCH /key/{key}` runs the stored value as JavaScript on the dedicated JS
/// pool; the actix worker only awaits the reply.
///
/// Success is 200 with the JSON string of `String(completion value)`. A
/// missing key is a 404 JSON error, answered before anything is queued.
/// On a cluster the script is read behind a read barrier, as `GET /key` reads,
/// and its writes commit through Raft, as `POST /insert` writes.
#[patch("/key/{key}")]
pub async fn patch_key(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let key = path.into_inner();
    kv::read_barrier(&state).await?;
    let source = state.store.get(&key)?;
    let out = run_patch(&state, key, source).await?;
    Ok(HttpResponse::Ok().json(out))
}

/// Run one PATCH script on the JS pool, committing writes through Raft when clustered.
pub(super) async fn run_patch(
    state: &AppState,
    key: String,
    source: String,
) -> Result<String, ApiError> {
    let store = state.store.clone();
    let out = match &state.cluster {
        Some(node) => {
            let node = node.clone();
            state
                .js
                .execute_in_cluster(store, key, source, node)
                .await?
        }
        None => state.js.execute(store, key, source).await?,
    };
    Ok(out)
}

/// Compile one TypeScript script source with the embedded checker. Diagnostics
/// become 422 `typescript_error`; a checker host fault is logged and becomes
/// 500 `internal` without leaking host details.
pub(super) fn compile_typescript(source: &str) -> Result<String, ApiError> {
    match checker::compile(source) {
        Ok(CompileResult::Js(script)) => Ok(script),
        Ok(CompileResult::Diagnostics(diagnostics)) => {
            Err(ApiError::TypeScriptError(diagnostics_message(&diagnostics)))
        }
        Err(error) => {
            eprintln!("error: checker failure: {error}");
            Err(ApiError::Internal)
        }
    }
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::state::test_state;
    use actix_web::{App, dev::ServiceResponse, http::StatusCode, test as atest};

    /// Assert a JSON error response: status, `application/json`, the `error`
    /// code and a string `message`. Returns the parsed body.
    pub(crate) async fn assert_json_error(
        resp: ServiceResponse,
        expected: StatusCode,
        code: &str,
    ) -> serde_json::Value {
        assert_eq!(resp.status(), expected);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .map(|v| v.as_bytes().to_vec()),
            Some(b"application/json".to_vec())
        );
        let body: serde_json::Value =
            serde_json::from_slice(&atest::read_body(resp).await).expect("JSON error body");
        assert_eq!(body["error"], code, "unexpected error code: {body}");
        assert!(body["message"].is_string(), "no string message: {body}");
        body
    }

    fn ip_request() -> atest::TestRequest {
        atest::TestRequest::get()
            .uri("/ip")
            .insert_header(("content-type", "text/plain"))
    }

    #[actix_web::test]
    async fn test_index_is_ok() {
        let app = atest::init_service(App::new().configure(configure(test_state()))).await;
        let req = atest::TestRequest::default()
            .insert_header(("content-type", "text/plain"))
            .to_request();
        let resp = atest::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[actix_web::test]
    async fn test_index_body_is_welcome() {
        let app = atest::init_service(App::new().configure(configure(test_state()))).await;
        let req = atest::TestRequest::default()
            .insert_header(("content-type", "text/plain"))
            .to_request();
        let resp = atest::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            r#""Welcome to rs3""#.as_bytes()
        );
    }

    #[actix_web::test]
    async fn test_status_is_ok() {
        let app = atest::init_service(App::new().configure(configure(test_state()))).await;
        let resp = atest::call_service(&app, ip_request().to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[actix_web::test]
    async fn test_ip_body_is_ip() {
        let app = atest::init_service(App::new().configure(configure(test_state()))).await;
        let resp = atest::call_service(&app, ip_request().to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            r#""{'IP' : 'test-host'}""#.as_bytes()
        );
    }

    #[actix_web::test]
    async fn test_ip_without_settings_is_500() {
        // No AppState registered: actix answers its own text/plain 500.
        let app = atest::init_service(App::new().service(status)).await;
        let resp = atest::call_service(&app, ip_request().to_request()).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[actix_web::test]
    async fn test_patch_missing_is_404_json() {
        let app = atest::init_service(App::new().configure(configure(test_state()))).await;
        let req = atest::TestRequest::patch().uri("/key/nope").to_request();
        let resp = atest::call_service(&app, req).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn test_patch_existing_runs_script() {
        let state = test_state();
        state.store.insert("p".into(), "1".into());
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let req = atest::TestRequest::patch().uri("/key/p").to_request();
        let resp = atest::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""1""#)
        );
        assert_eq!(state.store.get("p"), Ok("1".to_owned()));
    }

    #[actix_web::test]
    async fn test_patch_runs_script_200() {
        let state = test_state();
        state.store.insert("m".into(), "6*20".into());
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let req = atest::TestRequest::patch().uri("/key/m").to_request();
        let resp = atest::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""120""#)
        );
    }

    #[actix_web::test]
    async fn insert_on_one_app_visible_on_another() {
        // Two apps from clones of one configure closure stand in for two actix workers.
        let state = test_state();
        let cfg = configure(state.clone());
        let a = atest::init_service(App::new().configure(cfg.clone())).await;
        let b = atest::init_service(App::new().configure(cfg)).await;
        let echo = atest::call_and_read_body(
            &a,
            atest::TestRequest::post()
                .uri("/insert")
                .set_payload(r#"{"k":"v"}"#)
                .to_request(),
        )
        .await;
        assert_eq!(echo, web::Bytes::from_static(br#""{\"k\":\"v\"}""#));
        let resp =
            atest::call_service(&b, atest::TestRequest::get().uri("/key/k").to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""v""#)
        );
        assert_eq!(state.store.get("k"), Ok("v".to_owned()));
    }

    /// Seed `pairs` into a fresh test state, PATCH `/key/{key}` and return the response.
    async fn patch_seeded(pairs: &[(&str, &str)], key: &str) -> ServiceResponse {
        let state = test_state();
        for (k, v) in pairs {
            state.store.insert((*k).to_owned(), (*v).to_owned());
        }
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let req = atest::TestRequest::patch()
            .uri(&format!("/key/{key}"))
            .to_request();
        atest::call_service(&app, req).await
    }

    #[actix_web::test]
    async fn test_patch_throw_is_422_js_error() {
        let resp = patch_seeded(&[("t", r#"throw new Error("boom")"#)], "t").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(
            body,
            serde_json::json!({"error": "js_error", "message": "Uncaught Error: boom"})
        );
    }

    /// The `js_depth_limit` body for the default limit of 4 and `chain`.
    fn depth_body(chain: &str) -> serde_json::Value {
        serde_json::json!({
            "error": "js_depth_limit",
            "message": format!("PATCH nesting depth limit (4) exceeded: {chain}")
        })
    }

    #[actix_web::test]
    async fn depth_limit_finite_chain_is_422() {
        // Finite and acyclic (D-11): without a limit this answers 200 "6".
        let pairs = [
            ("k1", "Deno.core.ops.op_rs3_patch('k2')"),
            ("k2", "Deno.core.ops.op_rs3_patch('k3')"),
            ("k3", "Deno.core.ops.op_rs3_patch('k4')"),
            ("k4", "Deno.core.ops.op_rs3_patch('k5')"),
            ("k5", "Deno.core.ops.op_rs3_patch('k6')"),
            ("k6", "6"),
        ];
        let resp = patch_seeded(&pairs, "k1").await;
        let body =
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_depth_limit").await;
        assert_eq!(body, depth_body("k1 -> k2 -> k3 -> k4 -> k5"));
    }

    #[actix_web::test]
    async fn depth_limit_allows_exactly_the_max_levels() {
        let pairs = [
            ("k1", "Deno.core.ops.op_rs3_patch('k2')"),
            ("k2", "Deno.core.ops.op_rs3_patch('k3')"),
            ("k3", "Deno.core.ops.op_rs3_patch('k4')"),
            ("k4", "4"),
        ];
        let resp = patch_seeded(&pairs, "k1").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""4""#)
        );
    }

    #[actix_web::test]
    async fn depth_limit_self_patch_is_422() {
        let state = test_state();
        state
            .store
            .insert("me".into(), r#"Deno.core.ops.op_rs3_patch("me")"#.into());
        state.store.insert("m".into(), "6*20".into());
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let resp = atest::call_service(&app, patch_req("me").to_request()).await;
        let body =
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_depth_limit").await;
        assert_eq!(body, depth_body("me -> me -> me -> me -> me"));
        // The server keeps serving after the stop.
        let (code, body) = send(&app, get_req("/").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""Welcome to rs3""#));
        let (code, body) = send(&app, patch_req("m").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
    }

    #[actix_web::test]
    async fn depth_limit_cycle_is_422() {
        let pairs = [
            ("a", "Deno.core.ops.op_rs3_patch('b')"),
            ("b", "Deno.core.ops.op_rs3_patch('a')"),
        ];
        let resp = patch_seeded(&pairs, "a").await;
        let body =
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_depth_limit").await;
        assert_eq!(body, depth_body("a -> b -> a -> b -> a"));
    }

    #[actix_web::test]
    async fn depth_limit_caught_is_still_422() {
        let pairs = [
            (
                "t",
                "try { Deno.core.ops.op_rs3_patch('me') } catch (e) {} 'ok'",
            ),
            ("me", "Deno.core.ops.op_rs3_patch('me')"),
        ];
        let resp = patch_seeded(&pairs, "t").await;
        let body =
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_depth_limit").await;
        assert_eq!(body, depth_body("t -> me -> me -> me -> me"));
    }

    #[actix_web::test]
    async fn depth_limit_is_repeatable_and_server_keeps_serving() {
        let state = seeded(&[("me", "Deno.core.ops.op_rs3_patch('me')"), ("m", "6*20")]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, first) = send(&app, patch_req("me").to_request()).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        let (code, second) = send(&app, patch_req("me").to_request()).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(first, second);
        let body: serde_json::Value = serde_json::from_slice(&first).expect("JSON error body");
        assert_eq!(body, depth_body("me -> me -> me -> me -> me"));
        let (code, body) = send(&app, get_req("/").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""Welcome to rs3""#));
        let (code, body) = send(&app, patch_req("m").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
    }

    /// A state seeded with `pairs` whose JS pool is a dedicated executor with
    /// `workers` workers and a `timeout_ms` execution limit.
    fn timeout_state(workers: usize, timeout_ms: u64, pairs: &[(&str, &str)]) -> AppState {
        let state = AppState {
            js: crate::js::dedicated_executor(crate::js::JsSettings {
                workers,
                queue_capacity: 16,
                timeout_ms,
                ..crate::js::JsSettings::default()
            }),
            ..test_state()
        };
        for (k, v) in pairs {
            state.store.insert((*k).to_owned(), (*v).to_owned());
        }
        state
    }

    /// A state seeded with `pairs` whose JS pool is a dedicated executor with
    /// one worker and a small heap limit.
    fn heap_state(pairs: &[(&str, &str)]) -> AppState {
        let state = AppState {
            js: crate::js::dedicated_executor(crate::js::JsSettings {
                workers: 1,
                queue_capacity: 16,
                heap_limit_bytes: crate::js::MIN_HEAP_LIMIT_BYTES,
                ..crate::js::JsSettings::default()
            }),
            ..test_state()
        };
        for (k, v) in pairs {
            state.store.insert((*k).to_owned(), (*v).to_owned());
        }
        state
    }

    /// A state seeded with `pairs` whose JS pool is a dedicated executor with
    /// `settings`.
    fn js_state(settings: crate::js::JsSettings, pairs: &[(&str, &str)]) -> AppState {
        let state = AppState {
            js: crate::js::dedicated_executor(settings),
            ..test_state()
        };
        for (k, v) in pairs {
            state.store.insert((*k).to_owned(), (*v).to_owned());
        }
        state
    }

    /// Wait, bounded, until `key` exists in the store of `state`.
    async fn wait_for_key(state: &AppState, key: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while state.store.get(key).is_err() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("key {key} never appeared"));
    }

    #[actix_web::test]
    async fn heap_limit_is_422_js_heap_limit_and_server_keeps_serving() {
        let limit = crate::js::MIN_HEAP_LIMIT_BYTES;
        let state = heap_state(&[
            (
                "grow",
                "Deno.core.ops.op_rs3_insert('{\"marker\":\"1\"}'); \
                 let a = []; while (true) a.push('x'.repeat(1 << 20))",
            ),
            ("m", "6*20"),
        ]);
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let resp = atest::call_service(&app, patch_req("grow").to_request()).await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_heap_limit").await;
        assert_eq!(
            body,
            serde_json::json!({
                "error": "js_heap_limit",
                "message": format!("script exceeded the {limit} byte heap limit")
            })
        );
        assert_eq!(state.store.get("marker"), Ok("1".to_owned()));
        let (code, body) = send(&app, patch_req("m").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
        let (code, body) = send(&app, get_req("/").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""Welcome to rs3""#));
    }

    #[actix_web::test]
    async fn heap_limit_in_nested_patch_stops_the_whole_job() {
        let state = heap_state(&[
            (
                "inner",
                "Deno.core.ops.op_rs3_insert('{\"inner_before\":\"1\"}'); \
                 let a = []; while (true) a.push('x'.repeat(1 << 20))",
            ),
            (
                "outer",
                "try { Deno.core.ops.op_rs3_patch('inner') } catch (e) {} \
                 Deno.core.ops.op_rs3_insert('{\"after\":\"1\"}'); 'done'",
            ),
        ]);
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let resp = atest::call_service(&app, patch_req("outer").to_request()).await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_heap_limit").await;
        assert_eq!(body["error"], "js_heap_limit");
        assert_eq!(state.store.get("inner_before"), Ok("1".to_owned()));
        assert!(state.store.get("after").is_err());
    }

    #[actix_web::test]
    async fn dropping_a_patch_future_cancels_the_running_script_and_the_queued_one() {
        use std::time::{Duration, Instant};

        let state = js_state(
            crate::js::JsSettings {
                workers: 1,
                queue_capacity: 1,
                timeout_ms: 5000,
                ..crate::js::JsSettings::default()
            },
            &[
                (
                    "running",
                    "Deno.core.ops.op_rs3_insert('{\"started\":\"1\"}'); \
                     const end = Date.now() + 2000; \
                     while (Date.now() < end) {} \
                     Deno.core.ops.op_rs3_insert('{\"finished\":\"1\"}'); 'ok'",
                ),
                (
                    "queued",
                    "Deno.core.ops.op_rs3_insert('{\"queued_ran\":\"1\"}'); 'q'",
                ),
                ("m", "6*20"),
            ],
        );
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        // The running request is dropped while the script runs; the queued
        // request is dropped while waiting in the single queue slot.
        let run = async {
            let job = atest::call_service(&app, patch_req("running").to_request());
            tokio::time::timeout(Duration::from_millis(200), job)
                .await
                .is_err()
        };
        let queued = async {
            wait_for_key(&state, "started").await;
            let job = atest::call_service(&app, patch_req("queued").to_request());
            tokio::time::timeout(Duration::from_millis(20), job)
                .await
                .is_err()
        };
        let (running_dropped, queued_dropped) = tokio::join!(run, queued);
        assert!(running_dropped, "the running request answered too early");
        assert!(queued_dropped, "the queued request answered too early");
        // The cancelled running job freed the worker before its 2 s loop ended.
        let deadline = Instant::now() + Duration::from_secs(1);
        let canary = loop {
            let (code, body) = tokio::time::timeout(
                Duration::from_secs(1),
                send(&app, patch_req("m").to_request()),
            )
            .await
            .expect("the worker stayed busy after cancellation");
            if code == StatusCode::SERVICE_UNAVAILABLE {
                // A cancelled job already in the queue still occupies its slot
                // until the worker takes and skips it.
                assert!(Instant::now() < deadline, "the queue stayed full");
                tokio::time::sleep(Duration::from_millis(5)).await;
                continue;
            }
            break (code, body);
        };
        assert_eq!(canary.0, StatusCode::OK);
        assert_eq!(canary.1, web::Bytes::from_static(br#""120""#));
        assert!(state.store.get("finished").is_err());
        assert!(state.store.get("queued_ran").is_err());
    }

    #[actix_web::test]
    async fn full_queue_answers_503_js_busy_immediately() {
        use std::time::{Duration, Instant};

        let state = js_state(
            crate::js::JsSettings {
                workers: 1,
                queue_capacity: 1,
                timeout_ms: 5000,
                ..crate::js::JsSettings::default()
            },
            &[
                (
                    "block",
                    "Deno.core.ops.op_rs3_insert('{\"started\":\"1\"}'); \
                     const end = Date.now() + 400; \
                     while (Date.now() < end) {} 'ok'",
                ),
                ("queued", "6*20"),
                (
                    "third",
                    "Deno.core.ops.op_rs3_insert('{\"third_ran\":\"1\"}'); 't'",
                ),
            ],
        );
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let blocking = async {
            let (code, body) = send(&app, patch_req("block").to_request()).await;
            (code, body)
        };
        let queued = async {
            wait_for_key(&state, "started").await;
            let (code, body) = send(&app, patch_req("queued").to_request()).await;
            (code, body)
        };
        let third = async {
            wait_for_key(&state, "started").await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let start = Instant::now();
            let resp = atest::call_service(&app, patch_req("third").to_request()).await;
            let code = resp.status();
            let body = atest::read_body(resp).await;
            (code, body, start.elapsed())
        };
        let (blocking, queued, (third_status, third_body, third_elapsed)) =
            tokio::join!(blocking, queued, third);
        assert_eq!(blocking.0, StatusCode::OK);
        assert_eq!(blocking.1, web::Bytes::from_static(br#""ok""#));
        assert_eq!(queued.0, StatusCode::OK);
        assert_eq!(queued.1, web::Bytes::from_static(br#""120""#));
        assert_eq!(third_status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            third_body,
            web::Bytes::from_static(br#"{"error":"js_busy","message":"the JS job queue is full"}"#)
        );
        assert!(
            third_elapsed < Duration::from_millis(300),
            "the refused request waited {third_elapsed:?}"
        );
        assert!(state.store.get("third_ran").is_err());
    }

    /// The exact `js_timeout` body for a `ms` limit.
    fn timeout_body(ms: u64) -> web::Bytes {
        web::Bytes::from(format!(
            r#"{{"error":"js_timeout","message":"script exceeded the {ms} ms execution limit"}}"#
        ))
    }

    #[actix_web::test]
    async fn timeout_bounded_busy_loop_is_504() {
        // Bounded (D-11): without a watchdog this answers 200 "undefined" after 1.5 s.
        let state = timeout_state(
            1,
            300,
            &[(
                "busy",
                "const end = Date.now() + 1500; while (Date.now() < end) {}",
            )],
        );
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let start = std::time::Instant::now();
        let resp = atest::call_service(&app, patch_req("busy").to_request()).await;
        let elapsed = start.elapsed();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .map(|v| v.as_bytes().to_vec()),
            Some(b"application/json".to_vec())
        );
        assert_eq!(atest::read_body(resp).await, timeout_body(300));
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "{elapsed:?}"
        );
    }

    #[actix_web::test]
    async fn timeout_infinite_loop_is_504_then_worker_serves_next() {
        let state = timeout_state(1, 300, &[("loop", "while(true){}"), ("ok", "1+1")]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let start = std::time::Instant::now();
        let resp = atest::call_service(&app, patch_req("loop").to_request()).await;
        let elapsed = start.elapsed();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .map(|v| v.as_bytes().to_vec()),
            Some(b"application/json".to_vec())
        );
        assert_eq!(atest::read_body(resp).await, timeout_body(300));
        assert!(
            elapsed >= std::time::Duration::from_millis(300)
                && elapsed < std::time::Duration::from_millis(1300),
            "{elapsed:?}"
        );
        // The one worker that timed out serves the next job.
        let (code, body) = send(&app, patch_req("ok").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""2""#));
    }

    #[actix_web::test]
    async fn timeout_does_not_block_other_requests() {
        use std::time::{Duration, Instant};
        let state = timeout_state(2, 1000, &[("loop", "while(true){}"), ("m", "6*20")]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let start = Instant::now();
        let looping = async {
            let (code, body) = send(&app, patch_req("loop").to_request()).await;
            (code, body, start.elapsed())
        };
        let others = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let (get_code, get_body) = send(&app, get_req("/").to_request()).await;
            let get_at = start.elapsed();
            let (m_code, m_body) = send(&app, patch_req("m").to_request()).await;
            (get_code, get_body, get_at, m_code, m_body, start.elapsed())
        };
        let ((loop_code, loop_body, loop_at), (get_code, get_body, get_at, m_code, m_body, m_at)) =
            tokio::join!(looping, others);
        assert_eq!(get_code, StatusCode::OK);
        assert_eq!(get_body, web::Bytes::from_static(br#""Welcome to rs3""#));
        assert_eq!(m_code, StatusCode::OK);
        assert_eq!(m_body, web::Bytes::from_static(br#""120""#));
        assert!(get_at < loop_at, "GET / at {get_at:?}, loop at {loop_at:?}");
        assert!(m_at < loop_at, "PATCH m at {m_at:?}, loop at {loop_at:?}");
        assert!(m_at < Duration::from_millis(1000), "PATCH m at {m_at:?}");
        assert_eq!(loop_code, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(loop_body, timeout_body(1000));
        assert!(
            loop_at >= Duration::from_millis(1000),
            "loop at {loop_at:?}"
        );
    }

    #[actix_web::test]
    async fn timeout_queued_patch_runs_once_the_worker_frees_up() {
        use std::time::{Duration, Instant};
        let state = timeout_state(1, 500, &[("loop", "while(true){}"), ("m", "6*20")]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let start = Instant::now();
        let looping = async {
            let (code, body) = send(&app, patch_req("loop").to_request()).await;
            (code, body, start.elapsed())
        };
        let queued = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let (code, body) = send(&app, patch_req("m").to_request()).await;
            (code, body, start.elapsed())
        };
        let both = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(looping, queued)
        });
        let ((loop_code, loop_body, loop_at), (m_code, m_body, m_at)) =
            both.await.expect("the requests never answered");
        assert_eq!(loop_code, StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(loop_body, timeout_body(500));
        // Queue wait is not counted against the queued PATCH's own timeout.
        assert_eq!(m_code, StatusCode::OK);
        assert_eq!(m_body, web::Bytes::from_static(br#""120""#));
        assert!(m_at >= loop_at, "PATCH m at {m_at:?}, loop at {loop_at:?}");
        assert!(m_at >= Duration::from_millis(500), "PATCH m at {m_at:?}");
    }

    #[actix_web::test]
    async fn timeout_nested_loop_is_504() {
        let state = timeout_state(
            1,
            300,
            &[
                ("outer", "Deno.core.ops.op_rs3_patch('loop')"),
                ("loop", "while(true){}"),
            ],
        );
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let resp = atest::call_service(&app, patch_req("outer").to_request()).await;
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(atest::read_body(resp).await, timeout_body(300));
    }

    #[actix_web::test]
    async fn test_patch_stringify_exception_is_422_js_error() {
        let src = "({ toString() { throw new Error('x') } })";
        let resp = patch_seeded(&[("t", src)], "t").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(
            body,
            serde_json::json!({"error": "js_error", "message": "Uncaught Error: x"})
        );
        let resp = patch_seeded(&[("n", "Object.create(null)")], "n").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.starts_with("Uncaught TypeError"), "{body}");
    }

    #[actix_web::test]
    async fn test_patch_symbol_result_is_200() {
        let resp = patch_seeded(&[("s", "Symbol('x')")], "s").await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = atest::read_body(resp).await;
        assert_eq!(body, web::Bytes::from_static(br#""Symbol(x)""#));
    }

    #[actix_web::test]
    async fn test_patch_syntax_error_is_422_js_error() {
        let resp = patch_seeded(&[("s", "let = ;")], "s").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.starts_with("Uncaught SyntaxError"), "{body}");
    }

    #[actix_web::test]
    async fn test_patch_non_error_throw_is_422_js_error() {
        let resp = patch_seeded(&[("n", r#"throw "plain""#)], "n").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught plain");
    }

    #[actix_web::test]
    async fn test_patch_uncaught_op_error_is_422_js_error() {
        let resp = patch_seeded(&[("g", r#"Deno.core.ops.op_rs3_get("nope")"#)], "g").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught Error: key not found: nope");
    }

    #[actix_web::test]
    async fn test_patch_op_panic_is_422_and_server_keeps_serving() {
        let state = test_state();
        state
            .store
            .insert("p".into(), r#"Deno.core.ops.op_panic("x")"#.into());
        state.store.insert("ok".into(), "1+1".into());
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let resp =
            atest::call_service(&app, atest::TestRequest::patch().uri("/key/p").to_request()).await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught Error: op is disabled");
        let resp = atest::call_service(&app, atest::TestRequest::get().uri("/").to_request()).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""Welcome to rs3""#)
        );
        let resp = atest::call_service(
            &app,
            atest::TestRequest::patch().uri("/key/ok").to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""2""#)
        );
    }

    #[actix_web::test]
    async fn test_patch_script_error_is_repeatable() {
        let state = test_state();
        state
            .store
            .insert("t".into(), r#"throw new Error("again")"#.into());
        state.store.insert("ok".into(), "40+2".into());
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let mut bodies = Vec::new();
        for _ in 0..2 {
            let resp =
                atest::call_service(&app, atest::TestRequest::patch().uri("/key/t").to_request())
                    .await;
            bodies
                .push(assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await);
        }
        assert_eq!(bodies[0], bodies[1]);
        let resp = atest::call_service(
            &app,
            atest::TestRequest::patch().uri("/key/ok").to_request(),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#""42""#)
        );
    }

    #[actix_web::test]
    async fn test_patch_error_message_keeps_non_ascii() {
        let resp = patch_seeded(&[("u", r#"throw new Error("ключ ✓")"#)], "u").await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught Error: ключ ✓");
    }

    #[actix_web::test]
    async fn test_patch_executor_down_is_500_internal() {
        let state = AppState {
            js: crate::js::executor::JsExecutor::closed(),
            ..test_state()
        };
        state.store.insert("k".into(), "1".into());
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let resp =
            atest::call_service(&app, atest::TestRequest::patch().uri("/key/k").to_request()).await;
        let body = assert_json_error(resp, StatusCode::INTERNAL_SERVER_ERROR, "internal").await;
        assert_eq!(
            body,
            serde_json::json!({"error": "internal", "message": "internal error"})
        );
        assert_eq!(state.store.get("k"), Ok("1".to_owned()));
    }

    #[actix_web::test]
    async fn test_internal_error_response_is_500_json() {
        use actix_web::ResponseError;
        let resp = ApiError::Internal.error_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            resp.headers()
                .get("content-type")
                .map(|v| v.as_bytes().to_vec()),
            Some(b"application/json".to_vec())
        );
        let bytes = actix_web::body::to_bytes(resp.into_body())
            .await
            .expect("error body");
        let body: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON error body");
        assert_eq!(
            body,
            serde_json::json!({"error": "internal", "message": "internal error"})
        );
    }

    const LIST_SCRIPT: &str = "Deno.core.ops.op_rs3_list().toString();";

    #[actix_web::test]
    async fn test_patch_is_ok() {
        let state = test_state();
        state.store.insert("code".into(), LIST_SCRIPT.into());
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let req = atest::TestRequest::patch().uri("/key/code").to_request();
        let resp = atest::call_service(&app, req).await;
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[actix_web::test]
    async fn test_patch_body_is_listing() {
        let state = test_state();
        state.store.insert("code_body".into(), LIST_SCRIPT.into());
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let patched = atest::call_and_read_body(
            &app,
            atest::TestRequest::patch()
                .uri("/key/code_body")
                .to_request(),
        )
        .await;
        let listing =
            atest::call_and_read_body(&app, atest::TestRequest::get().uri("/list").to_request())
                .await;
        assert_eq!(patched, listing);
    }

    const FAC_JS: &str = include_str!("../../requests/fac.js");
    const SUM_JS: &str = include_str!("../../requests/sum.js");
    const BIN_JS: &str = include_str!("../../requests/bin.js");
    const STORE_JS: &str = include_str!("../../requests/store.js");
    const TREE_BODY: &[u8] = br#""{\"value\":5,\"left\":{\"value\":3},\"right\":{\"value\":8}}""#;

    /// Send `req` to `app` and return the status code and the body bytes.
    async fn send<S, R>(app: &S, req: R) -> (StatusCode, web::Bytes)
    where
        S: actix_web::dev::Service<R, Response = ServiceResponse, Error = actix_web::Error>,
    {
        let resp = atest::call_service(app, req).await;
        let code = resp.status();
        (code, atest::read_body(resp).await)
    }

    /// A fresh state seeded with `pairs`.
    fn seeded(pairs: &[(&str, &str)]) -> AppState {
        let state = test_state();
        for (k, v) in pairs {
            state.store.insert((*k).to_owned(), (*v).to_owned());
        }
        state
    }

    fn patch_req(key: &str) -> atest::TestRequest {
        atest::TestRequest::patch().uri(&format!("/key/{key}"))
    }

    fn get_req(uri: &str) -> atest::TestRequest {
        atest::TestRequest::get().uri(uri)
    }

    #[actix_web::test]
    async fn fixture_fac_is_120() {
        let state = seeded(&[("num", "5"), ("fac", FAC_JS)]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, patch_req("fac").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
    }

    #[actix_web::test]
    async fn fixture_sum_is_10() {
        let state = seeded(&[("numbers", "1 2 3 4"), ("sum", SUM_JS)]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, patch_req("sum").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""10""#));
    }

    #[actix_web::test]
    async fn fixture_bin_is_tree_json() {
        let state = seeded(&[("tree", "5 3 8"), ("bin", BIN_JS)]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, patch_req("bin").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(TREE_BODY));
    }

    #[actix_web::test]
    async fn fixture_store_writes_res() {
        let state = seeded(&[("store", STORE_JS)]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, patch_req("store").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""{\"res\":\"1111\"}""#));
        let (code, body) = send(&app, get_req("/key/res").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""1111""#));
    }

    const FAC_TXT: &str = include_str!("../../requests/fac.txt");
    const SUM_TXT: &str = include_str!("../../requests/sum.txt");
    const BIN_TXT: &str = include_str!("../../requests/bin.txt");
    const STORE_TXT: &str = include_str!("../../requests/store.txt");

    /// `POST /insert` with a shipped requests/*.txt payload, as written.
    fn insert_txt_req(payload: &'static str) -> atest::TestRequest {
        atest::TestRequest::post()
            .insert_header(("Content-Type", "application/json"))
            .set_payload(payload)
            .uri("/insert")
    }

    /// Insert `payload` through `POST /insert` into a state seeded with
    /// `inputs`, then PATCH `key`; returns the app and the PATCH answer.
    async fn patch_txt_payload(
        inputs: &[(&str, &str)],
        payload: &'static str,
        key: &str,
    ) -> (StatusCode, web::Bytes, AppState) {
        let state = seeded(inputs);
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        let (code, body) = send(&app, insert_txt_req(payload).to_request()).await;
        assert_eq!(code, StatusCode::OK, "POST /insert {key}: {body:?}");
        let (code, body) = send(&app, patch_req(key).to_request()).await;
        (code, body, state)
    }

    #[actix_web::test]
    async fn txt_payload_fac_is_120() {
        let (code, body, _) = patch_txt_payload(&[("num", "5")], FAC_TXT, "fac").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
    }

    #[actix_web::test]
    async fn txt_payload_sum_is_10() {
        let (code, body, _) = patch_txt_payload(&[("numbers", "1 2 3 4")], SUM_TXT, "sum").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""10""#));
    }

    #[actix_web::test]
    async fn txt_payload_bin_is_tree_json() {
        let (code, body, _) = patch_txt_payload(&[("tree", "5 3 8")], BIN_TXT, "bin").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(TREE_BODY));
    }

    #[actix_web::test]
    async fn txt_payload_store_writes_res() {
        let (code, body, state) = patch_txt_payload(&[], STORE_TXT, "store").await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""{\"res\":\"1111\"}""#));
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, get_req("/key/res").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""1111""#));
    }

    #[actix_web::test]
    async fn fixtures_share_one_store_in_any_order() {
        // sum.js and bin.js both declare `numbers` and `arr` at top level; every
        // PATCH gets a fresh runtime, so they never collide.
        let state = seeded(&[
            ("numbers", "1 2 3 4"),
            ("tree", "5 3 8"),
            ("sum", SUM_JS),
            ("bin", BIN_JS),
        ]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let expected: [(&str, &[u8]); 3] =
            [("sum", br#""10""#), ("bin", TREE_BODY), ("sum", br#""10""#)];
        for (key, want) in expected {
            let (code, body) = send(&app, patch_req(key).to_request()).await;
            assert_eq!(code, StatusCode::OK, "PATCH {key}");
            assert_eq!(body, web::Bytes::from_static(want), "PATCH {key}");
        }
    }

    #[actix_web::test]
    async fn test_patch_listing_matches_list_with_escapes_and_order() {
        let state = seeded(&[
            ("b", "2"),
            ("a", "1"),
            ("B", "3"),
            ("q", r#"say "hi" \ bye"#),
            ("code", LIST_SCRIPT),
        ]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, patched) = send(&app, patch_req("code").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        let (code, listing) = send(&app, get_req("/list").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(patched, listing);
        assert!(
            listing.starts_with(br#""[{\"B\" : \"3\"}"#),
            "listing not in byte order: {listing:?}"
        );
        // The listing includes the script key itself.
        let text = std::str::from_utf8(&listing).expect("UTF-8 listing");
        assert!(text.contains(r#"{\"code\" : "#), "{text}");
    }

    #[actix_web::test]
    async fn test_patch_stringifies_completion_values() {
        let cases: [(&str, &str, &[u8]); 5] = [
            ("s1", "let a = 1;", br#""undefined""#),
            ("s2", "({a:1})", br#""[object Object]""#),
            ("s3", "Promise.resolve(1)", br#""1""#),
            ("s4", "''", br#""""#),
            ("s5", "", br#""undefined""#),
        ];
        let state = test_state();
        for (k, v, _) in cases {
            state.store.insert(k.to_owned(), v.to_owned());
        }
        let app = atest::init_service(App::new().configure(configure(state))).await;
        for (k, v, want) in cases {
            let (code, body) = send(&app, patch_req(k).to_request()).await;
            assert_eq!(code, StatusCode::OK, "script {v:?}");
            assert_eq!(body, web::Bytes::from_static(want), "script {v:?}");
        }
    }

    #[actix_web::test]
    async fn patch_resolves_promises_and_async_functions() {
        let state = seeded(&[
            ("p1", "Promise.resolve(6*20)"),
            ("p2", "(async () => 6 * 20)()"),
            ("p3", "Promise.resolve().then(() => 120)"),
            (
                "p4",
                "Promise.resolve().then(() => { \
                    Deno.core.ops.op_rs3_insert('{\"fromPromise\":\"yes\"}'); return 'done' })",
            ),
        ]);
        let app = atest::init_service(App::new().configure(configure(state.clone()))).await;
        for (key, want) in [("p1", "120"), ("p2", "120"), ("p3", "120"), ("p4", "done")] {
            let (code, body) = send(&app, patch_req(key).to_request()).await;
            assert_eq!(code, StatusCode::OK, "{key}");
            let got: String = serde_json::from_slice(&body).unwrap();
            assert_eq!(got, want, "{key}");
        }
        assert_eq!(state.store.get("fromPromise"), Ok("yes".to_owned()));
    }

    #[actix_web::test]
    async fn patch_rejected_and_unsettled_promises_are_422_js_error() {
        let state = seeded(&[
            ("reject", "Promise.reject(new Error('boom'))"),
            ("pending", "new Promise(() => {})"),
        ]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let resp = atest::call_service(&app, patch_req("reject").to_request()).await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught Error: boom");
        let resp = atest::call_service(&app, patch_req("pending").to_request()).await;
        let body = assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "js_error").await;
        assert_eq!(body["message"], "Uncaught Error: promise did not settle");
    }

    #[actix_web::test]
    async fn pending_promise_infinite_microtasks_is_still_504() {
        let state = timeout_state(
            1,
            300,
            &[("loop", "const f = () => Promise.resolve().then(f); f()")],
        );
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let start = std::time::Instant::now();
        let resp = atest::call_service(&app, patch_req("loop").to_request()).await;
        let elapsed = start.elapsed();
        assert_eq!(resp.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(atest::read_body(resp).await, timeout_body(300));
        assert!(
            elapsed < std::time::Duration::from_millis(1500),
            "{elapsed:?}"
        );
    }

    #[actix_web::test]
    async fn patch_exposes_the_rs3_facade_and_keeps_the_ops() {
        let state = seeded(&[
            ("k", "value"),
            ("nested", "rs3.get('k')"),
            (
                "facade",
                "rs3.insert({a: '1'}); rs3.insert({b: '2'}); rs3.delete('a')",
            ),
            ("list", "JSON.stringify(rs3.list())"),
            ("patch", "rs3.patch('nested')"),
            ("ops", "Deno.core.ops.op_rs3_get('k')"),
        ]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, patch_req("facade").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""1""#));
        let (code, body) = send(&app, patch_req("patch").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""value""#));
        let (code, body) = send(&app, patch_req("ops").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""value""#));
        let (code, body) = send(&app, patch_req("list").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        let got: String = serde_json::from_slice(&body).unwrap();
        let entries: serde_json::Value = serde_json::from_str(&got).unwrap();
        assert_eq!(entries.as_array().map(Vec::len), Some(7));
    }

    #[actix_web::test]
    async fn test_patch_get_delete_on_one_key_hit_their_own_handlers() {
        let state = seeded(&[("k", "6*20")]);
        let app = atest::init_service(App::new().configure(configure(state))).await;
        let (code, body) = send(&app, get_req("/key/k").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""6*20""#));
        let (code, body) = send(&app, patch_req("k").to_request()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""120""#));
        let (code, body) = send(
            &app,
            atest::TestRequest::delete().uri("/key/k").to_request(),
        )
        .await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, web::Bytes::from_static(br#""6*20""#));
        let resp =
            atest::call_service(&app, atest::TestRequest::patch().uri("/key/k").to_request()).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }
}
