# Milestone: JS runtime hardening

Read `AGENTS.md` and `docs/distributed-design.md` first. M007 (git-backed coding goals) is complete.
RS-27 proposal A was chosen automatically for M008 under the standing GSD auto-mode rule on
2027-01-01. The v0.2 limits (nesting depth 4, 5000 ms timeout) and the M005–M007 features must keep
working.

## Goal

A misbehaving script or a burst of PATCH requests can no longer abort or pin the JS pool:
- every script runtime has a bounded V8 heap limit, so one allocating script does not abort rs3;
- a client disconnect cancels its PATCH job, whether queued or running;
- a full job queue answers 503 `js_busy` immediately instead of making callers wait.

Every existing route, store op, script goal, replay and ACP behaviour keeps working.

## Facts to build on

- **Settings and stops.** `src/js/mod.rs` defines `JsSettings` (built in code, never from the
  environment): `workers` (available cores, at least 1), `queue_capacity` (workers × 16),
  `stack_bytes` (16 MiB), `max_patch_depth` (4), `timeout_ms` (5000). `JobState` is the job's one
  termination group and flag holder: every runtime level registers its `IsolateHandle` on creation
  and unregisters on drop; the per-worker watchdog calls `JobState::fire()`, which CASes `RUNNING`
  to `TIMED_OUT` and calls `terminate_execution()` on every registered isolate. `JobState::stopped()`
  makes ops stop touching the store: after a timeout ops return an empty string and write nothing;
  after a depth stop or host fault they throw. `classify()` is the one classification point; today
  its precedence (D-04) is host fault (500 `internal`) > timeout (504 `js_timeout`) > depth stop
  (422 `js_depth_limit`) > the script's own result.
- **Executor and queue.** `src/js/executor.rs` owns a bounded `tokio::sync::mpsc` channel with
  `queue_capacity` slots feeding `settings.workers` threads, each with a watchdog. `run_job()`
  currently `send().await`s when the queue is full, so callers wait; queue wait does not count toward
  the job's timeout. `execute`, `execute_in_cluster` (PATCH) and `execute_logged` (script goals) all
  go through `execute_with` -> `run_job`. Each worker runs jobs under `catch_unwind`.
- **Runtimes.** `src/js/runtime.rs::run_fresh` creates one fresh `JsRuntime` per level with
  `RuntimeOptions { extensions: vec![rs3_ext::init(ctx)], ..Default::default() }`. deno_core 0.413
  supports `create_params: Some(v8::Isolate::create_params().heap_limits(0, max))` and
  `JsRuntime::add_near_heap_limit_callback(|current, initial| usize)`. V8 invokes the callback when
  the heap approaches `max`. Calling `terminate_execution()` on the isolate marks the script as
  `Uncaught Error: execution terminated`; the callback **must** return a larger limit (deno_core's
  test returns `current_limit * 2`) or V8 aborts the process with `FatalProcessOutOfMemory`.
- **HTTP and errors.** `src/http/mod.rs::patch_key` awaits `state.js.execute...` on the actix
  worker. `src/http/error.rs` holds the JSON error contract `{"error","message"}` and all stable
  codes (`js_error` 422, `js_depth_limit` 422, `js_timeout` 504, `internal` 500, `js...`); every
  handler error maps through `ApiError`. actix-web 4.19 defaults to `h1_allow_half_closed(true)`, so
  a closed write side does not by itself cancel a pending handler future; HTTP/1 disconnect handling
  must be configured or tied to the connection (`HttpServer::h1_allow_half_closed(false)` plus a
  drop guard on the handler future is the small route, but the behavioural test is the requirement).
- **Script goals.** `src/goals.rs::run_script` builds an `OpLog`, calls `execute_logged` and maps
  `ExecError::Timeout` to `ScriptFailure::JsTimeout`; other non-host errors become
  `ScriptFailure::JsError` and fail the goal. A full queue is transient and must not fail a script
  goal permanently. Goals replay their logged ops; writes already committed before any stop stay
  (there are no transactions).
- **Tests and docs.** `src/http/mod.rs` has in-process handler tests with `test_state()`;
  `src/js/executor.rs` has `full_queue_makes_callers_wait` and timeout tests; `tests/common/mod.rs`
  starts real `rs3` processes; `tests/scripts.rs`, `tests/restart.rs` and `tests/cluster.rs` cover
  goals and replay; `scripts/ci-smoke.sh` exercises the release binary. `docs/js-ops.md` ("Sandbox
  and known limits", "Errors", "PATCH results") and `Readme.md` ("Limits", "Deployment") currently
  say heap exhaustion is not covered and that a full queue makes callers wait.
- **Crate rules.** `unsafe_code = "forbid"`, `unwrap_used`/`expect_used = "deny"`, released crates
  only, `--locked`, no new dependency is needed. Tests are behavioural and bounded by deadlines.

## Required behaviour

- **V8 heap limit (JSHD-01).**
  - `JsSettings` gains `heap_limit_bytes` (default 64 MiB, clamped to at least 8 MiB, set in code and
    not configurable from the environment).
  - Every runtime of every job — top-level and each nested `op_rs3_patch` level — is created with
    that heap limit and a near-heap-limit callback that stops the job and terminates its isolates.
    V8 must not abort the process when the limit is reached.
  - An allocating script stops and the PATCH answers `422` with error code `js_heap_limit` and the
    message `script exceeded the 67108864 byte heap limit` for the default limit (the message names
    the configured limit in bytes); the server process stays alive and the worker serves the next
    job. Other routes keep being answered meanwhile.
  - Writes made before the heap stop stay. A script goal that hits the heap limit fails with error
    `js_heap_limit` (durable, like `js_timeout`), not `js_error`
    (`ScriptFailure` gains the code).
  - Precedence becomes: host fault (500 `internal`) > timeout (504 `js_timeout`) > heap limit (422
    `js_heap_limit`) > depth limit (422 `js_depth_limit`) > the script's own error.
- **Client disconnect cancels a PATCH (JSHD-02).**
  - A `PATCH /key/{key}` whose client connection closes is cancelled whether its job is waiting in
    the queue (it must never start) or already running (its script and nested runtimes terminate
    promptly, without waiting for the 5000 ms timeout, and the worker becomes free for the next job).
  - A cancelled job touches nothing more: ops after the cancel write nothing and return an empty
    string (like a timeout), and writes committed before the cancel stay. Cancellation is not
    reported as a timeout or as a script error in the server log. No HTTP response is expected
    because the client is gone.
  - A connection that stays open but sends no further data is not a disconnect; an incomplete
    request is not run as a script.
  - Script goals are not tied to the HTTP client that created them and are not cancelled by it.
- **Bounded queue answers 503 (JSHD-03).**
  - When all workers are busy and `queue_capacity` jobs are already waiting, a new PATCH answers
    immediately `503` with error code `js_busy` and message `the JS job queue is full`, runs no
    script and writes nothing. It does not wait for room.
  - When the queue has room, a PATCH still waits in the queue and runs when a worker is free, as
    before; queue time still does not count toward its execution timeout.
  - A script goal never fails because the queue is full; it stays queued and runs once the queue has
    room (replaying its log normally). Queue capacity stays in `JsSettings` and in code.
- **Regression and docs (REG-01, DOCS-01).**
  - Existing HTTP routes, all seven ops, nesting depth limit, timeout, script goals and replay,
    cluster PATCH/script goals, sessions and ACP streaming behave unchanged.
  - `Readme.md` and `docs/js-ops.md` document the heap limit and `js_heap_limit`, disconnect
    cancellation and `js_busy`, and replace the "no heap limit yet" and "queue waits" statements.
    `deploy/rs3.service` and the deployment sizing notes stay accurate (the heap limit bounds each
    isolate; `MemoryMax=` still caps the whole service).
  - Existing gate: `bash scripts/quality.sh quick` passes, with CRAP at most 15 and coverage at
    least 90%; mutation testing of each changed Rust slice kills surviving mutants or removes
    unnecessary code.

## Acceptance tests

All are behavioural through the public HTTP or goal API; they start real `rs3` processes or use the
in-process HTTP app with a dedicated `JsSettings`, bound every wait with a deadline, and reuse the
helpers in `tests/common/`.

1. **Heap limit stops an allocating script.** On a node with the default settings, PATCH a script
   that allocates without bound (for example `let a = []; while (true) a.push('x'.repeat(1 << 20))`)
   after it inserts a marker. The response is 422 `js_heap_limit`; the marker written before the
   stop is readable; `GET /` and a normal PATCH still answer; the server process has the same PID
   and stays healthy.
2. **Heap limit in a nested runtime and in a script goal.** A PATCH whose nested `op_rs3_patch`
   allocates past the limit answers 422 `js_heap_limit` and kills the whole job. A script goal with
   the allocating script ends `failed` with error `js_heap_limit`; the next script goal still
   succeeds.
3. **Heap stops are not timeouts.** A script that hits the heap limit answers well before the 5000 ms
   timeout (or, with a dedicated short-timeout settings, with `js_heap_limit` rather than
   `js_timeout`), and a script that times out without exceeding the heap still answers
   `js_timeout`.
4. **Disconnect while running.** Open a raw TCP connection, send a header-complete
   `PATCH /key/{key}` for a script that inserts `started`, spins/waits for a few seconds and then
   inserts `finished`, and close the connection once `started` is visible. Within a bound much
   shorter than the 5 s timeout the worker serves another PATCH, and `finished` is never written.
5. **Disconnect while queued.** With one worker and a queue capacity of 1, occupy the worker with a
   long-running script, queue one PATCH, close a second PATCH's connection while it is waiting, then
   release the worker. The disconnected job never runs (its marker is absent) and the queued one
   does.
6. **Queue full answers 503.** With a dedicated executor of one worker and queue capacity 1, occupy
   the worker and fill the queue, then PATCH: the response is 503 with `{"error":"js_busy",...}`
   before the worker finishes, nothing is written, and the queued job runs after the worker frees.
   A script goal created while the queue is full does not fail and runs afterwards.
7. **Nothing else changes.** Existing JS ops/limits tests, script-goal replay and restart tests,
   cluster tests and ACP tests pass; `scripts/ci-smoke.sh` adds a heap-limit check that the process
   survives and still answers after 422 `js_heap_limit`.

## Out of scope

- A startup snapshot (JSHD-04): defer to a later slice unless it falls out for free; no snapshot
  requirement is in this milestone.
- Changing the JS engine, op set, config allowlist (no new environment variables), HTTP routes or
  error codes other than `js_heap_limit` and `js_busy`.
- Rollback/transactions for writes made before a stop; killing processes by name; changing
  `.github/workflows/ci.yml`; touching a running rs3 systemd service.

Prefer the smallest change. Split it into small slices, each with a behaviour you can demonstrate:

1. Heap limit setting, V8 create params, near-heap-limit stop, `js_heap_limit` error, goal failure
   code and tests.
2. Client-disconnect cancellation for queued and running PATCH jobs and tests.
3. Fail-fast bounded queue `js_busy`, script-goal retry, tests.
4. Docs, deployment notes, smoke check and full regression.
