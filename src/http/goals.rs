//! Goal routes: `POST /goals` creates a generation goal, or a script goal that
//! runs the script stored under a key (pinned at creation), and `GET /goals/{id}`
//! reports its status and committed output, and `DELETE /goals/{id}` cancels it
//! durably and answers the same way, and `GET /goals/{id}/storage` says what this node holds of
//! it. All answer 503 `goals_unavailable`
//! when the server runs without a database.
use actix_web::{HttpResponse, delete, get, post, web};
use serde::Deserialize;

use super::compile_typescript;
use super::error::ApiError;
use super::kv::{blocking_failed, read_barrier};
use crate::goals::{
    CodeSpec, DEFAULT_CODE_BUDGET, DEFAULT_ITERATIONS, GoalSpec, GoalStatus, Goals, Holds,
};
use crate::journal::JournalError;
use crate::state::AppState;
use crate::store::StoreError;

/// Register the goal routes. The shared `AppState` is registered by `http::configure`.
pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(create)
        .service(generated)
        .service(checker_stats)
        .service(get_goal)
        .service(cancel_goal)
        .service(storage);
}

/// What a client sends to create a goal: generation fields, or a script key.
#[derive(Deserialize)]
#[serde(untagged)]
enum NewGoal {
    Code(CodeGoal),
    Generation(Generation),
    Script(ScriptGoal),
    TypeScript(TypeScriptGoal),
}

/// A coding goal: the ported write, check, run, fix loop on the node's canned replies.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeGoal {
    #[serde(rename = "kind")]
    _kind: CodeKind,
    #[serde(default)]
    priority: i64,
    task: String,
    #[serde(default)]
    spec: String,
    #[serde(default = "default_iterations")]
    max_iterations: u32,
    #[serde(default)]
    seed: u64,
    #[serde(default = "default_code_budget")]
    budget: u64,
}

impl CodeGoal {
    /// The goal's priority and spec, or why the request is invalid.
    fn spec(self) -> Result<(i64, CodeSpec), StoreError> {
        if self.task.is_empty() || self.max_iterations < 1 || self.budget < 1 {
            return Err(StoreError::InvalidInput(
                "task must not be empty; max_iterations and budget must be at least 1".into(),
            ));
        }
        let spec = CodeSpec {
            task: self.task,
            spec: self.spec,
            max_iterations: self.max_iterations,
            budget: self.budget,
            seed: self.seed,
        };
        Ok((self.priority, spec))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum CodeKind {
    Code,
}

fn default_iterations() -> u32 {
    DEFAULT_ITERATIONS
}

fn default_code_budget() -> u64 {
    DEFAULT_CODE_BUDGET
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Generation {
    priority: i64,
    budget: i64,
    seed: u64,
    prompt: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScriptGoal {
    priority: i64,
    script: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypeScriptGoal {
    priority: i64,
    typescript: String,
}

pub(super) fn goals(state: &AppState) -> Result<Goals, ApiError> {
    state.goals.clone().ok_or(ApiError::GoalsUnavailable)
}

/// Parse a request body as UTF-8 JSON of type `T`: bad UTF-8 or JSON is `malformed_json`, JSON of
/// the wrong shape is `invalid_input` naming `what`.
pub(super) fn parse_body<T: serde::de::DeserializeOwned>(
    body: &[u8],
    what: &str,
) -> Result<T, StoreError> {
    let text = std::str::from_utf8(body)
        .map_err(|e| StoreError::MalformedJson(format!("body is not valid UTF-8: {e}")))?;
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| StoreError::MalformedJson(e.to_string()))?;
    serde_json::from_value(value)
        .map_err(|e| StoreError::InvalidInput(format!("invalid {what}: {e}")))
}

/// `POST /goals` creates a goal and answers 201 `{"id":n}` once it is durable.
/// Invalid UTF-8 or JSON answers 400 `malformed_json`; JSON of the wrong shape
/// or a budget below 1 answers 422 `invalid_input`.
#[post("/goals")]
async fn create(state: web::Data<AppState>, body: web::Bytes) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    let new: NewGoal = parse_body(&body, "goal")?;
    let id = match new {
        NewGoal::Code(g) => create_code(goals, g).await?,
        NewGoal::Generation(g) => create_generation(goals, g).await?,
        NewGoal::Script(g) => create_script(&state, goals, g).await?,
        NewGoal::TypeScript(g) => create_typescript(&state, goals, g).await?,
    };
    Ok(HttpResponse::Created().json(serde_json::json!({ "id": id })))
}

async fn create_code(goals: Goals, g: CodeGoal) -> Result<u64, ApiError> {
    let (priority, spec) = g.spec()?;
    let budget = spec.budget;
    web::block(move || {
        let start = goals.code_start(spec).map_err(StoreError::InvalidInput)?;
        Ok::<_, ApiError>(goals.create_from(priority, budget, &start)?)
    })
    .await
    .map_err(blocking_failed)?
}

async fn create_generation(goals: Goals, g: Generation) -> Result<u64, ApiError> {
    let budget = u64::try_from(g.budget)
        .ok()
        .filter(|b| *b >= 1)
        .ok_or_else(|| StoreError::InvalidInput("budget must be at least 1".into()))?;
    let spec = GoalSpec {
        priority: g.priority,
        budget,
        seed: g.seed,
        prompt: g.prompt,
    };
    web::block(move || {
        let start = goals
            .start_record(&spec)
            .map_err(StoreError::InvalidInput)?;
        Ok::<_, ApiError>(goals.create_from(spec.priority, budget, &start)?)
    })
    .await
    .map_err(blocking_failed)?
}

async fn create_script(state: &AppState, goals: Goals, g: ScriptGoal) -> Result<u64, ApiError> {
    read_barrier(state).await?;
    let source = state.store.get(&g.script)?;
    create_script_goal(goals, g.priority, g.script, source).await
}

async fn create_typescript(
    state: &AppState,
    goals: Goals,
    g: TypeScriptGoal,
) -> Result<u64, ApiError> {
    read_barrier(state).await?;
    let source = state.store.get(&g.typescript)?;
    let script = compile_typescript(&source)?;
    create_script_goal(goals, g.priority, g.typescript, script).await
}

async fn create_script_goal(
    goals: Goals,
    priority: i64,
    name: String,
    source: String,
) -> Result<u64, ApiError> {
    web::block(move || Ok::<_, ApiError>(goals.create_script(priority, name, source)?))
        .await
        .map_err(blocking_failed)?
}

/// Run `act` on goal `path` off the async threads and answer 200
/// `{status, output, error}` (plus `node` in a cluster); an id that is not a goal answers 404 `not_found`.
async fn goal_status(
    state: web::Data<AppState>,
    path: web::Path<String>,
    act: fn(&Goals, u64) -> Result<Option<GoalStatus>, JournalError>,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    read_barrier(&state).await?;
    let raw = path.into_inner();
    let id: u64 = raw
        .parse()
        .map_err(|_| ApiError::GoalNotFound(raw.clone()))?;
    let status = web::block(move || act(&goals, id))
        .await
        .map_err(blocking_failed)??
        .ok_or(ApiError::GoalNotFound(raw))?;
    let mut body = serde_json::json!({
        "status": status.status,
        "output": status.output,
        "error": status.error,
    });
    if let (Some(code), Some(body)) = (status.code, body.as_object_mut()) {
        body.extend(code.as_object().cloned().unwrap_or_default());
    }
    if let Some(reason) = status.reason {
        body["reason"] = reason.into();
    }
    if state.cluster.is_some() {
        body["node"] = status.node.into();
    }
    Ok(HttpResponse::Ok().json(body))
}

/// `GET /goals/checker` answers 200 `{"instances":n,"checks":m}`: the checker instances this node
/// has created and the checks it has run since it started.
#[get("/goals/checker")]
async fn checker_stats() -> HttpResponse {
    let (instances, checks) = crate::checker::stats();
    HttpResponse::Ok().json(serde_json::json!({ "instances": instances, "checks": checks }))
}

/// `GET /goals/generated` answers 200 `{"generated":n}`: the tokens this node sampled since it started.
#[get("/goals/generated")]
async fn generated(state: web::Data<AppState>) -> Result<HttpResponse, ApiError> {
    let n = goals(&state)?.generated_tokens();
    Ok(HttpResponse::Ok().json(serde_json::json!({ "generated": n })))
}

/// `GET /goals/{id}` answers 200 `{status, output, error}` (plus `node`, the owner or null, in a
/// cluster, after the read barrier), or 404 `not_found`.
#[get("/goals/{id}")]
async fn get_goal(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    goal_status(state, path, Goals::status).await
}

/// `DELETE /goals/{id}` durably cancels the goal and answers like GET; a goal
/// that already ended keeps its status, and the committed output stays readable.
#[delete("/goals/{id}")]
async fn cancel_goal(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    goal_status(state, path, Goals::cancel).await
}

/// `GET /goals/{id}/storage` says what this node holds of a known goal: `{"holds":"full"}` while it
/// has the records, `{"holds":"fragment","index","len","data","parity"}` once only its fragment of
/// the sealed stream is left, `{"holds":"none"}` when that fragment is lost; else 404 `not_found`.
#[get("/goals/{id}/storage")]
async fn storage(
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, ApiError> {
    let goals = goals(&state)?;
    read_barrier(&state).await?;
    let raw = path.into_inner();
    let id: u64 = raw
        .parse()
        .map_err(|_| ApiError::GoalNotFound(raw.clone()))?;
    let holds = web::block(move || goals.holds(id))
        .await
        .map_err(blocking_failed)??
        .ok_or(ApiError::GoalNotFound(raw))?;
    Ok(HttpResponse::Ok().json(match holds {
        Holds::Full => serde_json::json!({ "holds": "full" }),
        Holds::None => serde_json::json!({ "holds": "none" }),
        Holds::Fragment {
            index,
            len,
            data,
            parity,
        } => serde_json::json!({
            "holds": "fragment", "index": index, "len": len, "data": data, "parity": parity
        }),
    }))
}

#[cfg(test)]
mod tests {
    use std::num::{NonZeroU32, NonZeroUsize};
    use std::time::{Duration, Instant};

    use actix_web::{App, dev::ServiceResponse, http::StatusCode, test as atest, web};
    use redb::{Database, ReadableTable, TableDefinition};
    use serde_json::{Value, json};

    use crate::goals::Goals;
    use crate::http::tests::assert_json_error;
    use crate::model::Engine;
    use crate::state::{AppState, test_state};
    use crate::storage::{TempDir, open};
    use crate::store::Store;

    const HEADS: TableDefinition<u64, &[u8]> = TableDefinition::new("journal_heads");
    const RECORDS: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("journal_records");

    struct Fixture {
        _dir: TempDir,
        db: std::sync::Arc<Database>,
        state: AppState,
    }

    /// A durable state; `workers` of `None` leaves goals queued.
    fn fixture(rate: u32, workers: Option<usize>) -> Fixture {
        fixture_on(rate, workers, None)
    }

    fn fixture_on(rate: u32, workers: Option<usize>, engine: Option<Engine>) -> Fixture {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let goals = Goals::open(db.clone(), NonZeroU32::new(rate).unwrap()).unwrap();
        let store = Store::durable(db.clone()).unwrap();
        goals.enable_scripts(store.clone(), crate::js::test_executor());
        if let Some(engine) = engine {
            goals.set_engine(engine);
        }
        if let Some(n) = workers {
            goals.start_workers(NonZeroUsize::new(n).unwrap());
        }
        let base = test_state();
        let state = AppState {
            goals: Some(goals),
            ..AppState::new(store, (*base.settings).clone(), base.js.clone())
        };
        Fixture {
            _dir: dir,
            db,
            state,
        }
    }

    /// One request against a fresh service built on `state`.
    async fn call(state: &AppState, req: atest::TestRequest) -> ServiceResponse {
        let app =
            atest::init_service(App::new().configure(crate::http::configure(state.clone()))).await;
        atest::call_service(&app, req.to_request()).await
    }

    fn goal_body(budget: i64) -> Value {
        json!({"priority": 0, "budget": budget, "seed": 7, "prompt": "hi"})
    }

    fn get_request(id: impl std::fmt::Display) -> atest::TestRequest {
        atest::TestRequest::get().uri(&format!("/goals/{id}"))
    }

    fn delete_request(id: impl std::fmt::Display) -> atest::TestRequest {
        atest::TestRequest::delete().uri(&format!("/goals/{id}"))
    }

    async fn delete(state: &AppState, id: u64) -> Value {
        let resp = call(state, delete_request(id)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        atest::read_body_json(resp).await
    }

    async fn create(state: &AppState, body: &Value) -> u64 {
        let req = atest::TestRequest::post()
            .uri("/goals")
            .set_payload(body.to_string());
        let resp = call(state, req).await;
        assert_eq!(resp.status(), StatusCode::CREATED);
        let body: Value = atest::read_body_json(resp).await;
        body["id"].as_u64().unwrap()
    }

    async fn get(state: &AppState, id: u64) -> Value {
        let resp = call(state, get_request(id)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        atest::read_body_json(resp).await
    }

    async fn wait_for(state: &AppState, id: u64, status: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let goal = get(state, id).await;
            if goal["status"] == status {
                return goal;
            }
            assert!(
                Instant::now() < deadline,
                "goal {id} never reached {status}: {goal}"
            );
            actix_web::rt::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn tokens(goal: &Value) -> usize {
        goal["output"].as_str().unwrap().split_whitespace().count()
    }

    const VALID: &str = r#"{"priority":0,"budget":1,"seed":1,"prompt":"p"}"#;

    fn post(body: impl Into<web::Bytes>) -> atest::TestRequest {
        atest::TestRequest::post().uri("/goals").set_payload(body)
    }

    async fn internal_error_body(resp: ServiceResponse) {
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#"{"error":"internal","message":"internal error"}"#)
        );
    }

    #[actix_web::test]
    async fn a_created_goal_finishes_with_exactly_its_budget() {
        let f = fixture(1_000_000, Some(2));
        let id = create(&f.state, &goal_body(21)).await;
        let goal = wait_for(&f.state, id, "done").await;
        assert_eq!(tokens(&goal), 21);
        assert_eq!(goal["error"], Value::Null);
    }

    #[actix_web::test]
    async fn generated_reports_the_tokens_this_node_sampled() {
        let f = fixture(1_000_000, Some(2));
        let id = create(&f.state, &goal_body(5)).await;
        wait_for(&f.state, id, "done").await;
        let resp = call(&f.state, atest::TestRequest::get().uri("/goals/generated")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = atest::read_body_json(resp).await;
        assert_eq!(body, serde_json::json!({"generated": 5}));
    }

    #[actix_web::test]
    async fn generated_answers_503_without_a_database() {
        let resp = call(
            &test_state(),
            atest::TestRequest::get().uri("/goals/generated"),
        )
        .await;
        assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "goals_unavailable").await;
    }

    #[actix_web::test]
    async fn one_worker_finishes_two_goals() {
        let f = fixture(1_000_000, Some(1));
        let a = create(&f.state, &goal_body(10)).await;
        let b = create(&f.state, &goal_body(12)).await;
        assert_eq!(tokens(&wait_for(&f.state, a, "done").await), 10);
        assert_eq!(tokens(&wait_for(&f.state, b, "done").await), 12);
    }

    #[actix_web::test]
    async fn a_goal_is_queued_without_workers() {
        let f = fixture(1_000_000, None);
        let id = create(&f.state, &goal_body(5)).await;
        assert_eq!(
            get(&f.state, id).await,
            json!({"status": "queued", "output": "", "error": null})
        );
    }

    #[actix_web::test]
    async fn a_slow_goal_is_seen_running() {
        let f = fixture(10, Some(1));
        let id = create(&f.state, &goal_body(16)).await;
        wait_for(&f.state, id, "running").await;
        wait_for(&f.state, id, "done").await;
    }

    #[actix_web::test]
    async fn bad_bodies_are_rejected() {
        let f = fixture(1_000_000, None);
        let resp = call(&f.state, post("not json")).await;
        assert_json_error(resp, StatusCode::BAD_REQUEST, "malformed_json").await;
        let resp = call(&f.state, post(web::Bytes::from_static(&[0xff, 0xfe]))).await;
        assert_json_error(resp, StatusCode::BAD_REQUEST, "malformed_json").await;
        for body in [
            r#"{"priority":0,"budget":0,"seed":1,"prompt":"p"}"#,
            r#"{"priority":0,"budget":-3,"seed":1,"prompt":"p"}"#,
            r#"{"priority":0,"seed":1,"prompt":"p"}"#,
            r#"{"priority":0,"budget":"5","seed":1,"prompt":"p"}"#,
            r#"[1,2]"#,
        ] {
            let resp = call(&f.state, post(body)).await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        // None of them created a goal.
        let resp = call(&f.state, get_request(1)).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn deleting_a_queued_goal_cancels_it() {
        let f = fixture(1_000_000, None);
        let id = create(&f.state, &goal_body(3)).await;
        let want = json!({"status": "cancelled", "output": "", "error": null});
        assert_eq!(delete(&f.state, id).await, want);
        assert_eq!(get(&f.state, id).await, want);
        assert_eq!(delete(&f.state, id).await, want);
    }

    #[actix_web::test]
    async fn deleting_a_running_goal_keeps_its_committed_output() {
        let f = fixture(80, Some(1));
        let id = create(&f.state, &goal_body(100)).await;
        wait_for(&f.state, id, "running").await;
        let cancelled = delete(&f.state, id).await;
        assert_eq!(cancelled["status"], "cancelled");
        assert!(tokens(&cancelled) < 100);
        actix_web::rt::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(get(&f.state, id).await, cancelled);
    }

    #[actix_web::test]
    async fn deleting_a_done_goal_leaves_it_done() {
        let f = fixture(1_000_000, Some(1));
        let id = create(&f.state, &goal_body(2)).await;
        let done = wait_for(&f.state, id, "done").await;
        assert_eq!(delete(&f.state, id).await, done);
    }

    #[actix_web::test]
    async fn deleting_a_script_goal_answers_cancelled_with_null_output() {
        let f = fixture(1_000_000, None);
        put(&f.state, "job", "1").await;
        let id = create(&f.state, &script_body("job")).await;
        assert_eq!(
            delete(&f.state, id).await,
            json!({"status": "cancelled", "output": null, "error": null})
        );
    }

    #[actix_web::test]
    async fn unknown_and_malformed_ids_are_json_404s() {
        let f = fixture(1_000_000, None);
        for id in ["42", "abc", "99999999999999999999999"] {
            for req in [get_request(id), delete_request(id)] {
                let resp = call(&f.state, req).await;
                let body = assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
                assert_eq!(body["message"], format!("goal not found: {id}"));
            }
        }
    }

    #[actix_web::test]
    async fn without_a_database_all_routes_answer_503() {
        let state = test_state();
        for req in [post(VALID), get_request(1), delete_request(1)] {
            let resp = call(&state, req).await;
            assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "goals_unavailable").await;
        }
    }

    #[actix_web::test]
    async fn a_broken_journal_answers_500_without_host_details() {
        let f = fixture(1_000_000, None);
        let txn = f.db.begin_write().unwrap();
        txn.delete_table(HEADS).unwrap();
        txn.open_table(TableDefinition::<&str, &str>::new("journal_heads"))
            .unwrap();
        txn.commit().unwrap();
        for req in [post(VALID), get_request(1), delete_request(1)] {
            internal_error_body(call(&f.state, req).await).await;
        }
    }

    #[actix_web::test]
    async fn a_goal_with_a_corrupt_stream_is_failed_with_no_output() {
        let f = fixture(1_000_000, None);
        let id = create(&f.state, &goal_body(5)).await;
        let txn = f.db.begin_write().unwrap();
        {
            let mut table = txn.open_table(RECORDS).unwrap();
            let mut bytes = table.get((id, 0)).unwrap().unwrap().value().to_vec();
            let last = bytes.len() - 1;
            bytes[last] ^= 1;
            table.insert((id, 0), bytes.as_slice()).unwrap();
        }
        txn.commit().unwrap();
        assert_eq!(
            get(&f.state, id).await,
            json!({"status": "failed", "output": null, "error": "journal_corrupt"})
        );
    }

    #[actix_web::test]
    async fn the_configured_rate_paces_the_tokens() {
        let slow = fixture(100, Some(1));
        let start = Instant::now();
        let id = create(&slow.state, &goal_body(16)).await;
        wait_for(&slow.state, id, "done").await;
        assert!(
            start.elapsed() >= Duration::from_millis(150),
            "16 tokens at 100/s took {:?}",
            start.elapsed()
        );

        let fast = fixture(100_000, Some(1));
        let start = Instant::now();
        let id = create(&fast.state, &goal_body(16)).await;
        wait_for(&fast.state, id, "done").await;
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    async fn put(state: &AppState, key: &str, value: &str) {
        let req = atest::TestRequest::post()
            .uri("/insert")
            .set_payload(json!({ key: value }).to_string());
        assert_eq!(call(state, req).await.status(), StatusCode::OK);
    }

    fn script_body(key: &str) -> Value {
        json!({"priority": 0, "script": key})
    }

    fn typescript_body(key: &str) -> Value {
        json!({"priority": 0, "typescript": key})
    }

    #[actix_web::test]
    async fn a_script_goal_runs_the_stored_script_and_reports_its_output() {
        let f = fixture(1_000_000, Some(1));
        put(
            &f.state,
            "job",
            r#"Deno.core.ops.op_rs3_insert('{"a":"x"}'); Deno.core.ops.op_rs3_get('a') + '!'"#,
        )
        .await;
        let id = create(&f.state, &script_body("job")).await;
        let goal = wait_for(&f.state, id, "done").await;
        assert_eq!(
            goal,
            json!({"status": "done", "output": "x!", "error": null})
        );
        assert_eq!(f.state.store.get("a").unwrap(), "x");
    }

    #[actix_web::test]
    async fn a_missing_script_key_is_404_and_creates_no_goal() {
        let f = fixture(1_000_000, None);
        let resp = call(&f.state, post(script_body("nope").to_string())).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        let resp = call(&f.state, get_request(1)).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn bodies_fitting_neither_goal_shape_are_rejected() {
        let f = fixture(1_000_000, None);
        put(&f.state, "job", "1").await;
        for body in [
            r#"{"priority":0,"budget":1,"seed":1,"prompt":"p","script":"job"}"#,
            r#"{"priority":0,"budget":1,"script":"job"}"#,
            r#"{"priority":0,"script":5}"#,
            r#"{"script":"job"}"#,
            r#"{"priority":0,"script":"job","extra":1}"#,
        ] {
            let resp = call(&f.state, post(body)).await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        let resp = call(&f.state, get_request(1)).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    fn storage_request(id: impl std::fmt::Display) -> atest::TestRequest {
        atest::TestRequest::get().uri(&format!("/goals/{id}/storage"))
    }

    #[actix_web::test]
    async fn a_known_goal_holds_a_full_copy_even_after_it_ended() {
        let f = fixture(1_000_000, None);
        let id = create(&f.state, &goal_body(5)).await;
        let resp = call(&f.state, storage_request(id)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#"{"holds":"full"}"#)
        );
        delete(&f.state, id).await;
        let resp = call(&f.state, storage_request(id)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            atest::read_body(resp).await,
            web::Bytes::from_static(br#"{"holds":"full"}"#)
        );
    }

    #[actix_web::test]
    async fn storage_of_an_unknown_goal_is_not_found() {
        let f = fixture(1_000_000, None);
        for id in ["999", "abc"] {
            let resp = call(&f.state, storage_request(id)).await;
            assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        }
    }

    #[actix_web::test]
    async fn storage_answers_503_without_a_database() {
        let resp = call(&test_state(), storage_request(1)).await;
        assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "goals_unavailable").await;
    }

    #[actix_web::test]
    async fn script_goals_answer_503_without_a_database() {
        let resp = call(&test_state(), post(script_body("job").to_string())).await;
        assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "goals_unavailable").await;
    }

    #[actix_web::test]
    async fn changing_the_script_key_after_creation_changes_nothing() {
        let f = fixture(1_000_000, None);
        put(&f.state, "job", "'old'").await;
        let id = create(&f.state, &script_body("job")).await;
        put(&f.state, "job", "'new'").await;
        f.state
            .goals
            .as_ref()
            .unwrap()
            .start_workers(NonZeroUsize::new(1).unwrap());
        assert_eq!(wait_for(&f.state, id, "done").await["output"], "old");
    }

    #[actix_web::test]
    async fn two_script_goals_get_distinct_ids() {
        let f = fixture(1_000_000, Some(1));
        put(&f.state, "job", "'ok'").await;
        let first = create(&f.state, &script_body("job")).await;
        let second = create(&f.state, &script_body("job")).await;
        assert_ne!(first, second);
    }

    #[actix_web::test]
    async fn a_failing_script_reports_failed_with_js_error_and_no_output() {
        let f = fixture(1_000_000, Some(1));
        put(&f.state, "job", "throw new Error('boom')").await;
        let id = create(&f.state, &script_body("job")).await;
        assert_eq!(
            wait_for(&f.state, id, "failed").await,
            json!({"status": "failed", "output": null, "error": "js_error"})
        );
    }

    #[actix_web::test]
    async fn a_typescript_script_goal_compiles_runs_and_writes() {
        let f = fixture(1_000_000, Some(1));
        put(
            &f.state,
            "job",
            r#"interface Point { x: number }
               const p: Point = { x: 6 };
               rs3.insert({ typed: "ok" });
               `${p.x * 20}` as string"#,
        )
        .await;
        let id = create(&f.state, &typescript_body("job")).await;
        let goal = wait_for(&f.state, id, "done").await;
        assert_eq!(
            goal,
            json!({"status": "done", "output": "120", "error": null})
        );
        assert_eq!(f.state.store.get("typed").unwrap(), "ok");
    }

    #[actix_web::test]
    async fn a_missing_typescript_key_is_404_and_creates_no_goal() {
        let f = fixture(1_000_000, None);
        let resp = call(&f.state, post(typescript_body("nope").to_string())).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        let resp = call(&f.state, get_request(1)).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn typescript_bodies_that_do_not_fit_are_rejected() {
        let f = fixture(1_000_000, None);
        put(&f.state, "job", "1").await;
        for body in [
            r#"{"priority":0,"script":"job","typescript":"job"}"#,
            r#"{"priority":0,"typescript":5}"#,
            r#"{"typescript":"job"}"#,
            r#"{"priority":0,"typescript":"job","extra":1}"#,
        ] {
            let resp = call(&f.state, post(body)).await;
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        let resp = call(&f.state, get_request(1)).await;
        assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
    }

    #[actix_web::test]
    async fn typescript_diagnostics_match_the_patch_route_and_create_nothing() {
        let f = fixture(1_000_000, Some(1));
        for (key, source) in [
            (
                "bad-type",
                r#"rs3.insert({ ran: "1" }); const x: number = "a"; x"#,
            ),
            ("bad-syntax", "const = ;"),
        ] {
            put(&f.state, key, source).await;
            let resp = call(&f.state, post(typescript_body(key).to_string())).await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{key}");
            let goal_error: Value = atest::read_body_json(resp).await;
            assert_eq!(goal_error["error"], "typescript_error", "{key}");

            let req = atest::TestRequest::patch().uri(&format!("/v2/typescript/{key}"));
            let resp = call(&f.state, req).await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{key}");
            let patch_error: Value = atest::read_body_json(resp).await;
            assert_eq!(goal_error, patch_error, "{key}");

            assert!(f.state.store.get("ran").is_err(), "{key} ran");
            let resp = call(&f.state, get_request(1)).await;
            assert_json_error(resp, StatusCode::NOT_FOUND, "not_found").await;
        }
    }

    #[actix_web::test]
    async fn changing_or_deleting_the_typescript_key_after_creation_changes_nothing() {
        let f = fixture(1_000_000, None);
        put(&f.state, "job", r#"const x: string = "old"; x"#).await;
        let old = create(&f.state, &typescript_body("job")).await;
        put(&f.state, "job", r#"const x: string = "new"; x"#).await;
        let new = create(&f.state, &typescript_body("job")).await;
        let req = atest::TestRequest::delete().uri("/key/job");
        assert_eq!(call(&f.state, req).await.status(), StatusCode::OK);
        f.state
            .goals
            .as_ref()
            .unwrap()
            .start_workers(NonZeroUsize::new(1).unwrap());
        assert_eq!(wait_for(&f.state, old, "done").await["output"], "old");
        assert_eq!(wait_for(&f.state, new, "done").await["output"], "new");
    }

    #[actix_web::test]
    async fn a_failing_typescript_script_goal_reports_js_error_and_no_output() {
        let f = fixture(1_000_000, Some(1));
        put(
            &f.state,
            "job",
            r#"const n: number = 1; throw new Error("boom")"#,
        )
        .await;
        let id = create(&f.state, &typescript_body("job")).await;
        assert_eq!(
            wait_for(&f.state, id, "failed").await,
            json!({"status": "failed", "output": null, "error": "js_error"})
        );
    }

    #[actix_web::test]
    async fn single_node_json_has_no_node_key() {
        let f = fixture(1_000_000, None);
        let id = create(&f.state, &goal_body(3)).await;
        let goal = get(&f.state, id).await;
        let mut keys: Vec<&String> = goal.as_object().unwrap().keys().collect();
        keys.sort();
        assert_eq!(keys, ["error", "output", "status"]);
    }

    #[actix_web::test]
    async fn a_cluster_node_that_cannot_reach_raft_answers_503_unavailable() {
        let dir = TempDir::new();
        let db = open(&dir.path().join("db")).unwrap();
        let store = Store::durable(db.clone()).unwrap();
        let goals =
            Goals::open_in_cluster(db, NonZeroU32::new(1_000_000).unwrap(), 1, &store).unwrap();
        let base = test_state();
        let state = AppState {
            goals: Some(goals),
            ..AppState::new(store, (*base.settings).clone(), base.js.clone())
        };
        let resp = call(&state, post(VALID)).await;
        assert_json_error(resp, StatusCode::SERVICE_UNAVAILABLE, "unavailable").await;
    }

    mod cluster {
        use std::time::{Duration, Instant};

        use serde_json::{Value, json};

        use crate::raft::testing::Cluster;

        async fn call(method: reqwest::Method, addr: &str, path: &str, body: &str) -> (u16, Value) {
            let resp = reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .unwrap()
                .request(method, format!("http://{addr}{path}"))
                .body(body.to_owned())
                .send()
                .await
                .unwrap();
            let status = resp.status().as_u16();
            (status, resp.json().await.unwrap())
        }

        #[actix_web::test]
        async fn a_goal_created_on_one_node_is_seen_on_every_node_with_its_owner() {
            let cluster = Cluster::start(3, 3).await;
            cluster.leader().await;
            cluster.assign();
            let body = r#"{"priority":0,"budget":2,"seed":1,"prompt":"p"}"#;
            let (status, made) =
                call(reqwest::Method::POST, &cluster.addrs[0], "/goals", body).await;
            assert_eq!(status, 201);
            let path = format!("/goals/{}", made["id"]);
            let deadline = Instant::now() + Duration::from_secs(20);
            for addr in &cluster.addrs {
                loop {
                    let (status, goal) = call(reqwest::Method::GET, addr, &path, "").await;
                    assert_eq!(status, 200, "{addr}");
                    if goal["node"].is_u64() {
                        break;
                    }
                    assert!(Instant::now() < deadline, "{addr} never showed an owner");
                    actix_web::rt::time::sleep(Duration::from_millis(20)).await;
                }
            }
            cluster.stop().await;
        }

        #[actix_web::test]
        async fn an_unassigned_goal_shows_a_null_node_and_cancel_ends_it_everywhere() {
            let cluster = Cluster::start(3, 3).await;
            cluster.leader().await;
            let body = r#"{"priority":0,"budget":2,"seed":1,"prompt":"p"}"#;
            let (_, made) = call(reqwest::Method::POST, &cluster.addrs[1], "/goals", body).await;
            let path = format!("/goals/{}", made["id"]);
            let (_, goal) = call(reqwest::Method::GET, &cluster.addrs[2], &path, "").await;
            assert_eq!(goal["node"], Value::Null);
            let (status, gone) = call(reqwest::Method::DELETE, &cluster.addrs[2], &path, "").await;
            assert_eq!((status, &gone["status"]), (200, &json!("cancelled")));
            let (_, seen) = call(reqwest::Method::GET, &cluster.addrs[0], &path, "").await;
            assert_eq!(seen["status"], "cancelled");
            cluster.stop().await;
        }

        #[actix_web::test]
        async fn a_script_goal_is_created_in_a_cluster() {
            let cluster = Cluster::start(3, 3).await;
            cluster.leader().await;
            let addr = &cluster.addrs[0];
            call(reqwest::Method::POST, addr, "/insert", r#"{"job":"1"}"#).await;
            let (status, created) = call(
                reqwest::Method::POST,
                addr,
                "/goals",
                r#"{"priority":0,"script":"job"}"#,
            )
            .await;
            assert_eq!((status, &created["id"]), (201, &json!(1)));
            let (status, _) = call(reqwest::Method::GET, addr, "/goals/1", "").await;
            assert_eq!(status, 200);
            cluster.stop().await;
        }

        #[actix_web::test]
        async fn a_node_without_a_leader_answers_goal_reads_503() {
            let cluster = Cluster::start(3, 1).await;
            let (status, err) = call(reqwest::Method::GET, &cluster.addrs[0], "/goals/1", "").await;
            assert_eq!((status, &err["error"]), (503, &json!("no_quorum")));
            cluster.stop().await;
        }

        #[actix_web::test]
        async fn a_coding_goal_commits_its_repository_in_a_cluster() {
            use crate::model::Engine;
            let cluster = Cluster::start(3, 3).await;
            cluster.leader().await;
            let passing = json!({
                "explanation": "x",
                "files": {"a.ts": "function add(a: number, b: number): number { return a + b; }\ntest(\"adds\", () => { expect(add(1, 2)).toEqual(3); });"}
            })
            .to_string();
            for goals in &cluster.goals {
                goals.set_engine(Engine::Replay {
                    replies: std::sync::Arc::new(vec![passing.clone()]),
                    hash: "h".into(),
                });
            }
            cluster.work();
            cluster.assign();
            let body = r#"{"kind":"code","task":"write add","spec":"add","max_iterations":2,"budget":2048}"#;
            let (status, made) =
                call(reqwest::Method::POST, &cluster.addrs[0], "/goals", body).await;
            assert_eq!(status, 201);
            let id = made["id"].as_u64().unwrap();
            let path = format!("/goals/{id}");
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                let (status, goal) = call(reqwest::Method::GET, &cluster.addrs[0], &path, "").await;
                assert_eq!(status, 200);
                if goal["status"] == "done" {
                    assert_eq!(goal["outcome"], "success", "{goal}");
                    assert_eq!(goal["repository"], format!("/git/goal-{id}"));
                    assert!(goal["commit"].is_string(), "{goal}");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "coding goal did not finish: {goal}"
                );
                actix_web::rt::time::sleep(Duration::from_millis(20)).await;
            }
            cluster.stop().await;
        }
    }

    const PASSING: &str = "function add(a: number, b: number): number { return a + b; }\n\
        test(\"adds\", () => { expect(add(1, 2)).toEqual(3); });";
    const TYPE_ERROR: &str = "const n: number = \"s\";\ntest(\"t\", () => {});";
    const CORRECTIVE: &str = "respond with ONLY valid JSON";
    const FAILING: &str = "test(\"adds\", () => { expect(1).toEqual(2); });";

    fn reply(source: &str) -> String {
        json!({"explanation": "x", "files": {"a.ts": source}}).to_string()
    }

    fn code_fixture(replies: Vec<String>) -> Fixture {
        let engine = Engine::Replay {
            replies: std::sync::Arc::new(replies),
            hash: "h".into(),
        };
        fixture_on(1_000_000, Some(1), Some(engine))
    }

    fn code_body(max_iterations: u32) -> Value {
        json!({"kind": "code", "task": "add", "spec": "s", "max_iterations": max_iterations})
    }

    /// Run a coding goal on `replies` to its end.
    async fn code_goal(replies: Vec<String>, body: Value) -> Value {
        let f = code_fixture(replies);
        let id = create(&f.state, &body).await;
        wait_for(&f.state, id, "done").await
    }

    #[actix_web::test]
    async fn a_type_error_is_fed_back_and_the_fix_succeeds() {
        let goal = code_goal(vec![reply(TYPE_ERROR), reply(PASSING)], code_body(3)).await;
        assert_eq!(goal["outcome"], "success", "{goal}");
        let its = goal["iterations"].as_array().unwrap();
        assert_eq!(its.len(), 2);
        assert_eq!(its[0]["tests"], json!([]));
        assert!(its[0]["feedback"].as_str().unwrap().contains("TS2322:"));
        assert!(its[1]["prompt"].as_str().unwrap().contains("TS2322:"));
        assert_eq!(its[1]["tests"][0]["name"], "adds");
        assert_eq!(its[1]["files"]["a.ts"], PASSING);
        // Only a retry after a malformed reply carries the corrective turn.
        assert!(
            its.iter()
                .all(|i| !i["prompt"].as_str().unwrap().contains(CORRECTIVE))
        );
        assert!(!its[0]["prompt"].as_str().unwrap().contains("TS2322"));
    }

    #[actix_web::test]
    async fn the_defaults_allow_a_fix_and_a_minimal_budget_is_accepted() {
        let body = json!({"kind": "code", "task": "add"});
        let goal = code_goal(vec![reply(TYPE_ERROR), reply(PASSING)], body).await;
        assert_eq!(goal["outcome"], "success", "{goal}");
        let f = code_fixture(vec![]);
        let tight = json!({"kind": "code", "task": "t", "max_iterations": 1, "budget": 1});
        let first = create(&f.state, &tight).await;
        let second = create(&f.state, &tight).await;
        assert_ne!(first, second);
    }

    #[actix_web::test]
    async fn a_failing_test_is_fed_back_until_the_iterations_run_out() {
        let goal = code_goal(vec![reply(FAILING), reply(PASSING)], code_body(1)).await;
        assert_eq!(goal["outcome"], "max_iterations", "{goal}");
        let feedback = goal["iterations"][0]["feedback"].as_str().unwrap();
        assert!(feedback.contains("FAILED test \"adds\""), "{feedback}");
    }

    #[actix_web::test]
    async fn a_malformed_reply_gets_one_corrective_retry() {
        let goal = code_goal(vec!["oops".into(), reply(PASSING)], code_body(1)).await;
        assert_eq!(goal["outcome"], "success", "{goal}");
        assert_eq!(goal["iterations"][0]["attempts"], 2);
        assert!(
            goal["iterations"][0]["prompt"]
                .as_str()
                .unwrap()
                .contains(CORRECTIVE)
        );
        let twice = vec!["oops".into(), "no".into(), reply(PASSING)];
        let goal = code_goal(twice, code_body(3)).await;
        assert_eq!(goal["outcome"], "llm_malformed", "{goal}");
    }

    #[actix_web::test]
    async fn a_rule_breaking_reply_heals_through_feedback() {
        let replies = vec![reply("import x from 'y';"), reply(PASSING)];
        let goal = code_goal(replies, code_body(3)).await;
        assert_eq!(goal["outcome"], "success", "{goal}");
        assert!(
            goal["iterations"][0]["feedback"]
                .as_str()
                .unwrap()
                .contains("import")
        );
    }

    #[actix_web::test]
    async fn exhausted_replies_end_llm_error_even_after_a_reply_cut_at_the_budget() {
        let goal = code_goal(vec![reply(TYPE_ERROR)], code_body(3)).await;
        assert_eq!(goal["outcome"], "llm_error", "{goal}");
        let body = json!({"kind": "code", "task": "t", "max_iterations": 1, "budget": 20});
        let goal = code_goal(vec![reply(PASSING)], body).await;
        assert_eq!(goal["outcome"], "llm_error", "{goal}");
        assert_eq!(goal["iterations"][0]["reply"].as_str().unwrap().len(), 20);
    }

    #[actix_web::test]
    async fn a_cancelled_coding_goal_shows_no_outcome() {
        let f = fixture_on(
            1_000_000,
            None,
            Some(Engine::Replay {
                replies: std::sync::Arc::new(vec![]),
                hash: "h".into(),
            }),
        );
        let id = create(&f.state, &code_body(2)).await;
        let goal = delete(&f.state, id).await;
        assert_eq!(goal["status"], "cancelled");
        assert_eq!(goal["outcome"], Value::Null);
        assert_eq!(goal["iterations"], json!([]));
    }

    #[actix_web::test]
    async fn invalid_coding_goals_are_refused_and_need_replies() {
        let f = code_fixture(vec![]);
        for body in [
            json!({"kind": "code", "max_iterations": 2}),
            json!({"kind": "code", "task": "", "max_iterations": 2}),
            json!({"kind": "code", "task": "t", "max_iterations": 0}),
            json!({"kind": "code", "task": "t", "budget": 0}),
            json!({"kind": "text", "task": "t"}),
        ] {
            let resp = call(&f.state, post(body.to_string())).await;
            assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert_json_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "invalid_input").await;
        }
        let plain = fixture(1_000_000, None);
        let resp = call(&plain.state, post(code_body(2).to_string())).await;
        assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
}
