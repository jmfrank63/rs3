# Milestone: TypeScript execution for durable script goals

Read `AGENTS.md` and `docs/distributed-design.md` first. M012 (TypeScript execution via tsc-rs)
is complete. RS-39 proposal A was chosen automatically for M013 under the standing GSD
auto-mode rule on 2027-01-02. The legacy v0 routes, the `/v2` routes, the TypeScript PATCH
route, the JavaScript ops, snapshots, git repositories, generation and coding goals, sessions,
cluster, ACP and authentication behaviour must keep working unchanged. Tests use dummy values
and local data only; no real secrets or credentials are needed for this milestone.

## Goal

rs3 can run a durable script goal written in TypeScript: `POST /goals` compiles the stored
TypeScript value with the embedded tsc-rs checker once at creation and pins the emitted
JavaScript in the goal's start record, so the goal runs, replays, fails over and seals exactly
like a JavaScript script goal.

- `POST /goals` accepts `{"priority":0,"typescript":"key"}` beside the existing generation,
  script and coding goal bodies;
- the stored value is read behind the cluster read barrier and compiled under the same strict
  ES2022 script rules and script globals (`console` and the typed `rs3` facade) as
  `PATCH /v2/typescript/{key}`;
- a missing key answers 404 `not_found`, and type or syntax diagnostics answer 422
  `typescript_error` with the same deterministic message as the PATCH route; no goal is
  created, no JS job runs and nothing is written;
- a valid TypeScript script goal has the same ops, facade, logged time and random ops,
  limits, cancellation, restart replay, exactly-once writes, cluster replication, failover and
  sealing as a JavaScript script goal;
- changing or deleting the key after creation changes nothing.

## Facts to build on

- **Goal creation.** `src/http/goals.rs` defines `NewGoal` as an untagged enum of `CodeGoal`,
  `Generation` and `ScriptGoal` and parses the body with `parse_body`. A script goal requires
  `priority` and `script` (both `deny_unknown_fields`), awaits `read_barrier(&state).await?`,
  reads `state.store.get(&g.script)?` and calls `goals.create_script(priority, key, source)`
  in `web::block`. `ApiError` maps `StoreError::NotFound` to 404 `not_found` and invalid
  bodies to 422 `invalid_input` through `parse_body`; `goals_unavailable` is answered first
  when there is no database.
- **TypeScript compilation.** `src/checker.rs` exposes `compile(source: &str) ->
  Result<CompileResult, CheckerError>` with `CompileResult::Js(String)` and
  `CompileResult::Diagnostics(Vec<Diagnostic>)`. `src/http/v2.rs` formats diagnostics as
  `typescript error: <file>:<line>:<column> TS<code>: <text>` joined by `; ` and maps a
  `CheckerError` to a logged host fault and 500 `internal`; `ApiError::TypeScriptError`
  answers 422 JSON `typescript_error`. Reuse that formatting and error mapping instead of
  duplicating rules.
- **Durable script goals.** `Goals::create_script(priority, name, source)` writes a
  `Record::ScriptStart { name, source }` through `insert_goal`, so `source` is pinned at
  creation and replicated through `Command::CreateGoal` in a cluster. Workers run it through
  `Goals::run_script` with the existing op log and replay, `JsExecutor` limits, journaled
  `Date`/`Math.random` ops, lease/fencing and sealing. The start record is already the durable
  source of truth for script goals; pinning the emitted JavaScript there requires no new
  record kind or store command.
- **Runtime parity.** `PATCH /v2/typescript/{key}` already compiles to JavaScript and runs the
  emitted script through the same JS pool, ops, `rs3` facade, timeouts, heap limit, depth
  limit, queue, cancellation and read-barrier/Raft rules as JavaScript PATCH. The worker path
  for script goals is shared, so a TypeScript script goal inherits those rules once the emitted
  JavaScript reaches `ScriptStart`.
- **Request logging and auth.** Every HTTP route, including `POST /goals`, inherits the
  optional bearer-token middleware and the structured request log. TypeScript source and
  diagnostics must not be added to logs beyond the existing error response body.

## Required behaviour

### TSG-01: create a TypeScript script goal

- `POST /goals` accepts `{"priority":<i64>,"typescript":"<key>"}` in addition to the existing
  generation, script and coding bodies. Unknown fields, missing `priority` or `typescript`, or
  a non-string key follow the existing 422 `invalid_input` rules for malformed goal bodies.
- The request reads the stored value behind the cluster read barrier. A missing key answers
  404 `not_found` and creates no goal. Compilation uses the same strict ES2022 rules and
  script globals (`console`, typed `rs3` facade, no test globals) as
  `PATCH /v2/typescript/{key}`.
- Type or syntax diagnostics answer 422 JSON `typescript_error` with the same deterministic
  message as the PATCH route (`typescript error: <file>:<line>:<column> TS<code>: <text>`
  joined by `; `), create no goal, start no JS job and write nothing. A checker host fault is
  logged and answers 500 `internal` without leaking host details.
- A clean compile answers 201 `{"id":n}` and pins the emitted JavaScript in
  `Record::ScriptStart` at creation, with the goal key as the script name. The stored
  TypeScript source is never executed directly.

### TSG-02: durable TypeScript script-goal execution

- The pinned emitted JavaScript runs on the existing JS pool with the same five store ops,
  `rs3` facade, `console`, Promise/async completion, depth limit, heap limit, timeout, queue
  and cancellation behaviour as a JavaScript script goal.
- The goal is a normal durable script goal: `GET /goals/{id}` reports its status, output and
  error; `DELETE /goals/{id}` cancels it durably; a crash or `kill -9` and restart resumes
  from the op log and applies each logged store write exactly once; a diverging replay fails
  with `replay_diverged`; a client can create it on a follower and its writes replicate through
  Raft so it survives a leader kill; a failed goal reports the existing `js_error`,
  `js_timeout` or `js_heap_limit` error code.
- Changing or deleting the stored key after creation changes nothing about the queued or
  running goal. On a cluster, the compiled goal is created through Raft and its emitted
  JavaScript is the same on every node.
- The `Date` and `Math.random` replacements are the existing logged ops for script goals, so a
  TypeScript script goal using them still replays byte-identically and fails visibly with
  `replay_diverged` if it uses a non-logged counterpart.

### DOCS-01: documentation

- `Readme.md` documents the `typescript` goal body beside the script goal body in the Goals
  section, including the 404 `not_found` and 422 `typescript_error` answers, that the
  compiled JavaScript is pinned at creation, and that the script globals match the TypeScript
  PATCH route; the TypeScript PATCH section notes that script goals can use TypeScript too.
- `docs/js-ops.md` notes that TypeScript script goals compile with the same rules and then
  run with the same ops, facade, limits and sandbox as JavaScript script goals.
- Existing generation, script and coding goal documentation, the v0 and `/v2` routes, and all
  other sections stay accurate.

### REG-01: regression

- The legacy routes, `/v2` JavaScript and TypeScript PATCH, JS ops and limits, snapshots, git
  repositories, generation, script and coding goals, replay, sessions, cluster sealing and
  ACP keep their exact existing behaviour; no existing request shape changes meaning.
- `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
  mutant.

## Acceptance tests

All are behavioural and go through the public HTTP API with bounded waits:

1. A stored TypeScript script with annotations, an interface and a typed `rs3` facade call
   creates a goal with 201, ends `done` with the expected output and store writes, and a
   plain JavaScript `script` goal keeps working unchanged.
2. A missing key answers 404 `not_found` and creates no goal; type and syntax errors answer
   422 `typescript_error` with the same message format as `PATCH /v2/typescript/{key}`,
   start no JS job and write nothing; a TypeScript goal that throws at run time fails with
   `js_error` and no output.
3. The goal's emitted JavaScript is pinned at creation: changing or deleting the key after
   creation changes nothing; `js_timeout`, `js_heap_limit`, cancellation and queue behaviour
   match script goals.
4. With `STORAGE.PATH`, the goal survives `kill -9` and restart and applies each logged write
   once; changing a logged op's result fails the goal with `replay_diverged`.
5. On a cluster, create the goal on a follower, its writes replicate to every node and stay
   readable after the leader is killed; the goal survives failover and sealing.
6. With `AUTH.TOKEN` set, `POST /goals` answers 401 `unauthorized` and
   `WWW-Authenticate: Bearer` without the right token, and the existing routes keep their
   authentication behaviour.
7. `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
   mutant.

## Out of scope

| Feature | Reason |
|---|---|
| Imports, exports or ES modules in script goals | Script goals run one classic script; modules need a loader and path policy |
| Node APIs, `fetch`, filesystem or network access | The PATCH sandbox has no such capabilities and keeps them off |
| Changing legacy or `/v2` JavaScript PATCH or TypeScript PATCH semantics | Backwards compatibility; the TypeScript goal body is additive |
| TypeScript in generation goals or coding-goal model replies | Generation goals produce tokens; coding goals keep their own checker contract |
| Exposing checker configuration or custom tsconfig | Fixed strict ES2022 keeps checks deterministic; no new configuration surface |
| Recompiling on every worker attempt | The emitted JavaScript is pinned at creation for deterministic replay |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards |
