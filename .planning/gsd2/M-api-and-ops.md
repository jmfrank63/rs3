# Milestone: API v2 and operations

Read `AGENTS.md` and `docs/distributed-design.md` first. M008 (JS runtime hardening) is
complete. RS-31 proposal A was chosen automatically for M009 under the standing GSD
auto-mode rule on 2027-01-01. The legacy v0 HTTP routes, the JS `Deno.core.ops.*`
syntax and all M005–M008 behaviour must keep working.

## Goal

rs3 gets a clean versioned store API, ergonomic JavaScript and configuration, structured
request logs and a tuned release profile, without changing the legacy HTTP contract:

- `PATCH` resolves a Promise or `async` script result instead of stringifying a Promise;
- a `/v2` store API returns ordinary JSON objects and arrays instead of double-encoded
  JSON strings;
- scripts can reach the five store ops through an `rs3` facade object;
- every HTTP request writes one structured JSON log line to stderr;
- `SERVER__HOST` and `SERVER__PORT` environment aliases work, and host/port have safe
  loopback defaults;
- the release profile uses thin LTO and strips symbols.

## Facts to build on

- **HTTP routes and state.** `src/http/mod.rs::configure` registers the routes and the
  shared `web::Data<AppState>`. `src/http/kv.rs` holds the store handlers; writes go
  through `apply` (Raft `propose` when clustered, direct store otherwise), and reads
  call `read_barrier` first. `src/http/error.rs::ApiError` maps every failure to the
  JSON contract `{"error","message"}` with stable codes and statuses. Reuse those
  handlers' validation and barrier logic for `/v2`; do not duplicate the codecs in
  `src/store/legacy.rs`.
- **Legacy wire format.** `POST /insert` echoes `legacy::format_insert_echo` (JSON text)
  through `HttpResponse::json(String)`, so the client receives a JSON string containing
  JSON text. `GET /list` does the same with `legacy::format_list`. `GET /ip` answers
  `"{'IP' : '<host>'}"`, and `GET`/`DELETE`/`PATCH /key/{key}` answer JSON strings.
  Those responses stay byte-identical.
- **JS execution.** `src/js/runtime.rs::run_fresh` creates one fresh `JsRuntime` per
  script, runs `source` with `execute_script`, reads the completion value and calls
  `stringify`. It handles a thrown exception, syntax error, uncaught op error and a
  throwing `toString` as `ExecError::Script`. `ExecCtx` carries the job's shared
  `JobState` with timeout, heap-limit, depth-stop, cancellation and host-fault flags;
  ops check those flags through `live_ctx`. `JobState::stopped()` decides whether a
  stop is logged. The worker thread runs with a tokio current-thread runtime entered.
- **Promises in V8.** deno_core 0.413 sets `MicrotasksPolicy::Explicit` and pumps
  microtasks during execution and event-loop work. A returned `v8::Promise` exposes
  its state (`Pending`, `Fulfilled`, `Rejected`) and result value; a scope can run
  `perform_microtask_checkpoint`. The rs3 ops are synchronous and there are no timers
  or async ops, so any promise that can settle does so through microtasks. A promise
  still pending after the microtask queue is drained can never settle and must not
  hang. The existing timeout/cancellation watchdog must still interrupt a microtask
  loop, and heap/depth/host-fault precedence must not change.
- **Store ops.** `src/js/ops.rs` defines the five store ops `op_rs3_list`,
  `op_rs3_get`, `op_rs3_insert`, `op_rs3_delete`, `op_rs3_patch` and the replay ops
  `op_rs3_now`, `op_rs3_random`. They take and return strings; errors are JavaScript
  exceptions; after a quiet stop (timeout, heap limit or cancellation) they return an
  empty string and touch nothing. `docs/js-ops.md` is their contract. A prelude for
  every runtime can define the facade without changing any op; `NATIVE_PRELUDE` is
  only installed for logged jobs, so the facade must be installed separately (top
  level and nested runtimes alike). CI guard (f) in `scripts/ci-guards.sh` forbids
  un-prefixed `rs3_*` op names in `src/` and `requests/`.
- **Configuration.** `src/config.rs::merge_dotenv_env` lowercases every pair, keeps
  only the keys in `CONFIG_KEYS` and gives environment entries precedence over the
  dotenv source. `ServerSettings { host, port }` is required today, and its unit tests
  include missing-host/missing-port errors and a test that single-underscore names are
  not mapped (`SERVER_HOST` stays invalid; the alias is the double underscore
  `SERVER__HOST`). `Settings::from_map` builds through the `config` environment
  source. Invalid values and malformed dotenv files must still be errors.
- **Logging.** There is no logging framework; error paths use `eprintln!`. The HTTP
  app is built in `src/main.rs` with `App::new().configure(cfg.clone())` (plus the
  Raft routes when clustered). `actix-web` 4.19 provides middleware; no new dependency
  is needed. `tests/common/mod.rs::Server` redirects stderr to `rs3-<port>.log`, and
  stdout carries only the startup banner. Request logs must not include bodies,
  headers or query strings.
- **Release profile.** `Cargo.toml` has dev-package optimization overrides and
  denies `unwrap_used`/`expect_used`. `.github/workflows/ci.yml` is pinned by
  `scripts/ci-guards.sh` and must not be edited. CI's `model` job builds the release
  binary and runs `scripts/ci-smoke.sh`, so the tuned profile must pass that gate.
- **Gates.** `bash scripts/quality.sh quick` runs guards, fmt, clippy `-D warnings`,
  tests with at least 90% line coverage and CRAP at most 15. Mutation testing of the
  changed Rust files must kill every surviving mutant. No `#[allow]`, `#[ignore]`,
  `#[expect]` or `rustfmt::skip` is allowed.

## Required behaviour

### APIV-01: versioned store API

Add a `/v2` store API with ordinary JSON bodies. Legacy routes stay unchanged:

| Route | Request | Success body (application/json) |
|---|---|---|
| `GET /v2/` | — | `{"message":"Welcome to rs3"}` |
| `GET /v2/ip` | — | `{"ip":"<configured host>"}` |
| `POST /v2/insert` | same JSON object of string values as `/insert` | the inserted JSON object, e.g. `{"a":"1"}`, in body order |
| `GET /v2/list` | — | array of `{"key":"...","value":"..."}` sorted by key |
| `GET /v2/key/{key}` | — | `{"key":"<key>","value":"<value>"}` |
| `DELETE /v2/key/{key}` | — | `{"key":"<key>","value":"<removed value>"}` |
| `PATCH /v2/key/{key}` | — | `{"key":"<key>","result":"<String(completion value)>"}` |

- Validation, payload-size limit, error codes, statuses and error bodies match the
  legacy routes. A missing key is 404 `not_found`; a bad insert is 400 `malformed_json`
  or 422 `invalid_input`; JS and cluster failures keep their existing codes.
- `/v2` writes use the same cluster proposal path and `/v2` reads call the same read
  barrier, so replication, quorum errors and follower reads behave like v0 routes.
- Responses are real JSON containers: parsing the response body yields the shown
  object or array directly, never a JSON string containing JSON text.

### APIV-02: Promise and async PATCH results

- `PATCH` (legacy and `/v2`) resolves a completion value that is a Promise, including
  the result of an `async` function. On fulfilment the resolved value is stringified
  with the existing `String(value)` rules and returned as usual.
- On rejection the PATCH answers 422 `js_error` with the same `Uncaught ...` message
  shape as an uncaught throw of the rejection reason.
- A promise that is still pending after the microtask queue is drained answers 422
  `js_error` promptly and never hangs.
- Microtasks run under the existing job limits: timeout, heap limit, depth limit,
  client cancellation, host-fault precedence and quiet-stop logging behaviour all
  still hold. Store writes in `.then` callbacks happen once and are journaled/replayed
  like synchronous ops for script goals.
- Plain non-Promise completion values behave exactly as before.

### APIV-03: JavaScript `rs3` facade

Every script runtime (top-level and nested, logged and unlogged) gets a global `rs3`
object wrapping the five store ops:

- `rs3.get(key)` and `rs3.delete(key)` have the same arguments, return values and
  errors as `op_rs3_get` and `op_rs3_delete`.
- `rs3.patch(key)` behaves like `op_rs3_patch`, including depth and review/stop rules.
- `rs3.list()` returns the parsed array from `op_rs3_list`; `rs3.insert(object)`
  serializes a plain object of string values and returns the parsed echo object (an
  already serialized JSON string is also accepted). If the underlying op returns the
  empty string of a quiet stop, the facade returns the empty string and writes nothing.
- The existing `Deno.core.ops.op_rs3_*` names stay available and unchanged. The facade
  uses the same ops, so cluster commits, replay logs, depth stops, timeouts, heap
  limits and cancellation behave identically.

### OPS-01: structured request logging

- Every HTTP request handled by the server writes one compact JSON object per line to
  stderr, e.g.
  `{"ts_ms":1767270000000,"level":"info","event":"http_request","method":"GET","path":"/v2/list","status":200,"duration_ms":1}`.
- `ts_ms` is Unix epoch milliseconds, `status` the HTTP status code and `duration_ms`
  the elapsed handling time. `path` is the request path without query. No bodies,
  headers, query strings or client addresses are logged.
- Logging applies to all routes (v0, v2, goals, sessions, git, Raft) and never writes
  to stdout or changes a response. ACP mode keeps stdout protocol-only.
- Existing error lines on stderr remain; a request log line must be valid JSON on its
  own line even when concurrent requests complete together.

### OPS-02: environment aliases and defaults

- `SERVER__HOST` and `SERVER__PORT` are accepted environment aliases for
  `SERVER.HOST` and `SERVER.PORT` (case-insensitive). The dotted names and the
  aliases feed the same two settings; the dotenv file keeps accepting dotted names.
  Single-underscore `SERVER_HOST`/`SERVER_PORT` stay invalid.
- When neither source gives host or port, the defaults are host `127.0.0.1` and port
  `5000`. An explicit value always wins, including across dotenv and environment.
- Invalid values (`SERVER.PORT=abc`, out of range, empty port) are still configuration
  errors. Malformed dotenv handling is unchanged.

### OPS-04: release profile tuning

- `Cargo.toml` adds a `[profile.release]` with thin LTO and symbol stripping (for
  example `lto = "thin"` and `strip = true`). `Cargo.lock` stays unchanged and the
  debug/test profiles are not slowed further.
- The release binary still builds with `--locked` and passes `scripts/ci-smoke.sh`.

### DOCS-01: documentation

- `Readme.md` documents the `/v2` routes, the `rs3` JS facade, Promise results,
  `SERVER__HOST`/`SERVER__PORT` and the defaults, the structured request log line and
  the release profile.
- `docs/js-ops.md` documents the facade, Promise resolution and the updated PATCH
  result table, including the replacement of the old "Promises are not awaited"
  statement.

### REG-01: regression

- Legacy routes keep their exact success and error bodies except that a Promise
  completion value now resolves (APIV-02). Existing scripts with plain values, the
  seven ops, limits, script goals/replay, cluster, sessions and ACP keep working.
- `scripts/quality.sh quick` passes and the changed Rust mutants are killed.

## Acceptance tests

All are behavioural and go through the public HTTP/JS API with bounded waits:

1. `/v2` insert/get/list/delete/patch round-trip with values needing JSON escaping,
   non-ASCII text and an empty store; legacy routes return their previous exact bodies.
2. `/v2` rejects a bad insert and a missing key like the legacy routes; a clustered
   `/v2` write read through another node is visible after the write.
3. `Promise.resolve(6*20)`, an `async` function, a promise chain and a `.then` callback
   that writes to the store all return the resolved value; a rejected promise and a
   never-settling promise answer 422 `js_error`; timeout, depth limit, heap limit and
   client-disconnect cancellation still work with a pending promise.
4. The `rs3` facade works in a top-level PATCH, a nested PATCH and a script goal, and
   `Deno.core.ops.op_rs3_*` still works beside it.
5. A real server binary handles a request and writes a parseable JSON request log line
   with the expected method, path, status and duration; stdout has no log lines.
6. Settings with only `SERVER__HOST`/`SERVER__PORT`, with no server settings at all,
   and with dotenv plus environment precedence produce the documented host and port;
   invalid and single-underscore inputs fail.
7. `cargo build --release --locked` and `bash scripts/ci-smoke.sh` still pass with the
   tuned profile.

## Out of scope

| Feature | Reason |
|---|---|
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned and agent rules forbid editing it |
| Startup snapshot (`JSHD-04`) | Deferred; riskier deno_core/V8 integration |
| VS Code access (`FUT-02`) | Proposal C of RS-27; no tracker requirement selected |
| Changing legacy v0 response bodies | Backwards compatibility requirement |
| Authentication, TLS or new server dependencies | Not in this milestone |
| Changing the JS op set, limits, goal kinds, cluster protocol or ACP | Out of scope |
