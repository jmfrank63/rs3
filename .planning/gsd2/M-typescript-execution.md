# Milestone: TypeScript execution via tsc-rs

Read `AGENTS.md` and `docs/distributed-design.md` first. M011 (bearer-token access boundary)
is complete. RS-37 proposal A was chosen automatically for M012 under the standing GSD
auto-mode rule on 2027-01-02. The legacy v0 routes, the `/v2` routes, the JS ops, snapshots,
git repositories, goals, sessions, cluster, ACP and authentication behaviour must keep
working unchanged. Tests use dummy values and local data only; no real secrets or
credentials are needed for this milestone.

## Goal

rs3 can execute TypeScript stored in its key/value store through a new
`PATCH /v2/typescript/{key}` route: the embedded tsc-rs checker type-checks and transpiles
the stored source, and the emitted JavaScript runs on the existing JS pool with the same
store ops, `rs3` facade, limits and cluster semantics as JavaScript PATCH.

- `PATCH /v2/typescript/{key}` reads the stored value, compiles it as one strict ES2022
  TypeScript script, executes the emitted JavaScript and answers `{"key":...,"result":...}`;
- type and syntax errors answer 422 JSON `typescript_error` naming the diagnostic, before
  any JS job runs or any write happens;
- the running script sees the five store ops, the typed `rs3` facade and `console`, with the
  same Promise/async, depth, timeout, heap, queue and cancellation behaviour as JavaScript
  PATCH;
- reads use the cluster read barrier and writes commit through Raft, exactly like
  `PATCH /v2/key/{key}`;
- `Readme.md` and `docs/js-ops.md` document the route, the available typed globals and the
  error contract; no new dependency is added.

## Facts to build on

- **The embedded checker.** `src/checker.rs` already hosts `checker/ts_rust.wasm` through
  wasmtime, with strict ES2022 (`checker/tsconfig.json`: `strict: true`, `target: "es2022"`,
  `lib: ["es2022"]`), a held instance with recycling (`CHECKER.RECYCLE_AFTER`), a stable
  `hash()`, and `stats()`. `check(files)` types `files` (`.ts` paths relative to `/app`)
  and returns `CheckOutput { diagnostics, js }`, where `js` is the concatenation of the
  emitted `.js` files. `CheckOutput` is already JSON-serialisable and diagnostics are
  sorted deterministically by `(file, line, column)`. A trap on a fresh instance is reported
  as the `(program)` diagnostic `checker trapped`.
- **Script globals.** `check` always adds `checker/guest-globals.d.ts`, which declares the
  coding-loop test helpers (`test`, `expect`, `assert`) that do not exist in the bare PATCH
  runtime. The new route must type-check against the globals that really exist in a PATCH
  runtime: `console` (log/info/warn/error/debug) and the `rs3` facade installed by
  `src/js/runtime.rs` (`list`, `get`, `insert`, `delete`, `patch`). Add a separate globals
  file for script execution instead of changing the coding-loop globals, and keep the
  existing `check` behaviour for coding goals unchanged.
- **The caller path of a PATCH.** `src/http/mod.rs::run_patch` runs a stored source string
  through `state.js.execute` (single node) or `state.js.execute_in_cluster` (cluster) with
  the existing `JsExecutor`, which owns the worker pool, watchdog, cancellation, queue and
  `JobState` classification. `PATCH /key/{key}` and `PATCH /v2/key/{key}` read the value
  after `kv::read_barrier(&state)`, call `run_patch`, and map `ExecError` to the stable HTTP
  contract in `src/http/error.rs` (`js_error` 422, `js_depth_limit` 422, `js_heap_limit`
  422, `js_timeout` 504, `js_busy` 503, `internal` 500). Reuse that path after compiling
  instead of building a second executor or a new sandbox.
- **Routing and auth.** `src/http/v2.rs::configure` registers the `/v2` store routes;
  `src/http/mod.rs::configure` includes the module. Routes added there inherit the
  `require_token` middleware and the request log automatically. The route handler must
  follow the same JSON error contract and not leak checker host details; log host faults
  to stderr and answer the generic `internal` error.
- **Compiler errors and runtime errors are different.** `CheckerError` is a host fault
  (compile, instantiate, trap, bad output, bad file); normal type and syntax problems arrive
  as `Diagnostic`s inside `CheckOutput`. A type/syntax diagnostic must answer 422
  `typescript_error`, not `js_error`; an exception thrown by the emitted JavaScript at run
  time stays `js_error` with the existing message rules.
- **Gates and tests.** `bash scripts/quality.sh quick` runs the repo guards, `cargo fmt
  --check`, clippy with warnings as errors, tests, at least 90% line coverage and CRAP at
  most 15. No `#[allow]`, `#[expect]`, `#[ignore]` or `rustfmt::skip`; `.github/workflows/ci.yml`
  is pinned. Behavioural tests go through the public HTTP API; `tests/common/mod.rs` starts
  the real binary and `tests/common/cluster.rs` starts real clusters, with bounded waits.
  Coding-goal checker tests live in `src/checker.rs`; existing `/v2` HTTP tests live in
  `src/http/v2.rs`.

## Required behaviour

### TS-01: compile stored TypeScript with the embedded checker

- Add a small public compile entry point in `src/checker.rs` for one script source, reusing
  the held wasmtime instance, `CHECKER.RECYCLE_AFTER`, `CHECKER.PATH`, `CHECKER.CACHE`,
  `stats()` and the existing trap handling. Each compile counts as one check and keeps the
  coding-loop `check` path unchanged.
- The script is type-checked as one file, named `guest.ts` under the existing project root,
  with the existing strict ES2022 compiler options and a script globals declaration:
  `console` and the frozen `rs3` facade with its five methods (`list`, `get`, `insert`,
  `delete`, `patch`) and matching parameter/return types. No `test`, `expect` or `assert`
  declarations are visible to PATCH scripts.
- A clean source emits JavaScript with the TypeScript syntax removed (type annotations,
  interfaces, type aliases, enums, generic parameters and `as` assertions work through
  tsc-rs). The emitted JavaScript is what runs; the TypeScript source is never executed
  directly.
- Any diagnostic (type error, syntax error, unknown name) refuses execution, writes
  nothing, starts no JS job and returns the diagnostics in the same deterministic order as
  `check`. A source that is not valid UTF-8 cannot arrive through the store (store values
  are strings).
- A `CheckerError` (host fault) never becomes `typescript_error`; it is logged without
  exposing host details to the client and answers 500 `internal`.
- No new dependency and no new wasm module; the existing checker hash and embedded
  `ts_rust.wasm` are reused.

### TS-02: `PATCH /v2/typescript/{key}` route

- `PATCH /v2/typescript/{key}` reads the stored value after the cluster read barrier.
  A missing key answers 404 JSON `not_found` before compilation or any JS job.
- Compile the stored value as TypeScript. If diagnostics exist, answer 422 JSON
  `{"error":"typescript_error","message":"..."}` where the message begins
  `typescript error: ` and lists each diagnostic as
  `<file>:<line>:<column> TS<code>: <text>`, joined by `; ` in sorted order. No JS job
  runs and the store is unchanged.
- If compilation succeeds, run the emitted JavaScript through the existing PATCH path and
  answer 200 `{"key":"<key>","result":"<String(completion value)>"}` exactly like
  `PATCH /v2/key/{key}`. Type annotations must not change the stored value or any other
  key.
- The route is protected by `AUTH.TOKEN` exactly like every other route: with a token set,
  a missing or wrong `Authorization: Bearer <token>` answers 401 JSON `unauthorized` with
  `WWW-Authenticate: Bearer` before reading, compiling or running anything; the correct
  token behaves normally.
- JSON error bodies use `content-type: application/json`; the request log line records the
  route and status without source contents.

### TS-03: runtime parity, limits, cluster and the facade

- The compiled script runs on the existing JS pool with the same five store ops and the
  same `rs3` facade, so `rs3.get`, `rs3.insert`, `rs3.delete`, `rs3.list`, `rs3.patch`,
  `console.log(..)` and the raw `Deno.core.ops.op_rs3_*` ops behave as in JavaScript PATCH.
  No Node APIs, `fetch`, filesystem or network access exist; no new sandbox capability is
  added.
- Promise and `async` results resolve to their fulfilment value; rejections and unsettled
  promises answer 422 `js_error`; throws answer 422 `js_error` with the existing message
  rules. Cancellation, `js_timeout` (504), `js_heap_limit` (422), `js_depth_limit` (422)
  and `js_busy` (503) keep their existing statuses, bodies and precedence.
- The PATCH chain counts a `/v2/typescript/{key}` PATCH as level 1, named by its key, and
  nested `rs3.patch` / `op_rs3_patch` calls on JavaScript keys as later levels; the depth
  error names the key chain exactly as for JavaScript PATCH. Sibling nested patches follow
  the existing rules.
- On a cluster, a TypeScript PATCH reads behind the read barrier and its writes commit
  through Raft so they replicate to every node and survive a leader kill; a follower reads
  through the barrier as for any other route.

### DOCS-01: documentation

- `Readme.md` documents `PATCH /v2/typescript/{key}` in the `/v2` API table and a short
  section: the stored value is TypeScript, strict ES2022, one script file with no imports
  or exports, the `rs3` facade and `console` are typed and available, the response shape,
  and the 404/422/401 error cases including `typescript_error` in the error table.
- `docs/js-ops.md` explains that TypeScript PATCH compiles to JavaScript with the same
  `rs3` facade and ops, the same limits and the same sandbox, and that types are erased
  before execution.
- Existing JS PATCH, legacy v0, `/v2`, snapshots, git goals, goals/replay, sessions,
  cluster, sealing, ACP and auth documentation stays accurate.

### REG-01: regression

- The legacy routes, `/v2` JavaScript PATCH, JS ops and limits, snapshots, git
  repositories, goals and replay, sessions, cluster sealing and ACP keep their exact
  existing behaviour; no existing route changes method, status or body.
- `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
  mutant.

## Acceptance tests

All are behavioural and go through the public HTTP API with bounded waits:

1. A stored TypeScript value with annotations, an interface, an enum and a typed `rs3`
   facade call compiles, executes, returns the expected `{"key","result"}` and writes to
   the store; a plain JavaScript value still patches through `/v2/key/{key}` unchanged.
2. A type error and a syntax error each answer 422 `typescript_error` with the diagnostic
   code and position, start no JS job and leave the store unchanged; a missing key answers
   404 `not_found`; a script that throws at run time answers 422 `js_error`.
3. Promise/async results, `js_timeout`, `js_heap_limit`, `js_depth_limit` (including a
   TypeScript key calling `rs3.patch` into a JavaScript chain), `js_busy` and client
   cancellation behave as for JavaScript PATCH; `console.log` output goes to stdout as
   before.
4. With `AUTH.TOKEN` set, the new route answers 401 `unauthorized` and
   `WWW-Authenticate: Bearer` without the right bearer token and works with it.
5. On a cluster, a write from a TypeScript PATCH on a follower commits through Raft,
   replicates to the other nodes and stays readable after the leader is killed.
6. `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
   mutant.

## Out of scope

| Feature | Reason |
|---|---|
| Imports, exports or ES modules in PATCH scripts | PATCH runs one classic script; modules need a loader and path policy |
| Node APIs, `fetch`, filesystem or network access | The PATCH sandbox has no such capabilities and keeps them off |
| Changing legacy `/key/{key}` or `/v2/key/{key}` JavaScript PATCH semantics | Backwards compatibility; the TypeScript route is additive |
| TypeScript in script goals | Goals use their own coding loop and checker contract |
| Exposing checker configuration or custom tsconfig | Fixed strict ES2022 keeps checks deterministic; no new configuration surface |
| Type declarations for every raw `Deno.core` op or test globals | Script globals cover `console` and the `rs3` facade; raw ops stay available at run time |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards |
