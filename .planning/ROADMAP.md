# Roadmap: rs3

## Milestones

- ✅ **v0.2 rs3 toolchain modernization**: Phases 1-6 (shipped 2026-10-21, override closeout with human UAT pending for phases 2 and 6). Archive: [milestones/v0.2-ROADMAP.md](milestones/v0.2-ROADMAP.md)
- ✅ **v0.3 M007 Git-backed coding goals**: Phases 7-11 (shipped 2027-01-01)
- ✅ **v0.4 M008 JS runtime hardening**: Phases 12-15 (shipped 2027-01-01)
- ✅ **v0.5 M009 API v2 and operations**: Phases 16-19 (shipped 2027-01-01)
- ✅ **v0.6 M010 Workspace snapshots and backup**: Phases 20-23 (shipped 2027-01-01)
- ✅ **v0.7 M011 Bearer-token access boundary**: Phases 24-26 (shipped 2027-01-02)
- ✅ **v0.8 M012 TypeScript execution via tsc-rs**: Phases 27-29 (shipped 2027-01-02)
- ✅ **v0.9 M013 TypeScript execution for durable script goals**: Phases 30-32 (shipped 2027-01-02)
- ✅ **v1.0 M014 Git-backed store history**: Phases 33-35 (shipped 2027-01-02)

## Phases

<details>
<summary>✅ v0.2 rs3 toolchain modernization (Phases 1-6) — SHIPPED 2026-10-21</summary>

- [x] Phase 1: Toolchain, Dependencies & Foundation (3/3 plans) — completed 2026-10-20
- [ ] Phase 2: HTTP API Port & Error Handling (3/3 plans) — executed 2026-10-20; human UAT pending (02-UAT items 2–3)
- [x] Phase 3: JavaScript Runtime Port (3/3 plans) — completed 2026-10-21
- [x] Phase 4: CI Gate on x86_64 (2/2 plans) — completed 2026-10-21
- [x] Phase 5: JS Execution Limits (3/3 plans) — completed 2026-10-21
- [ ] Phase 6: Native Deployment & Documentation (2/2 plans) — executed 2026-10-21; human UAT pending (06-UAT items 1–7)

</details>

### ✅ v0.3 M007 Git-backed coding goals (Shipped: 2027-01-01)

**Milestone Goal:** A coding goal that ends in `success` commits its files to a git repository kept in
rs3's replicated store and serves it read-only over HTTP so `git clone` works, with the commit
journaled as the first external action and never repeated on restart or failover.

- [x] Phase 7: Deterministic git commits and replicated repository storage — completed 2027-01-01
- [x] Phase 8: Read-only dumb HTTP serving and git clone on one node — completed 2027-01-01
- [x] Phase 9: Journaled commit intent and result — completed 2027-01-01
- [x] Phase 10: Cluster replication, failover, sealing and read-only enforcement — completed 2027-01-01
- [x] Phase 11: File-name safety, smoke, docs and regression checks — completed 2027-01-01

#### Phase 7: Deterministic git commits and replicated repository storage

**Goal**: A passing coding goal commits its final iteration files deterministically into a repository
in the replicated store, and `GET /goals/{id}` reports the commit and repository path.
**Depends on**: Phase 6 (v0.2 archive)
**Requirements**: [COMP-01, COMP-02, COMP-03, STORE-01]
**Success Criteria** (what must be TRUE):
  1. A passing coding goal ends `done` with `outcome: "success"`, a 40-hex `commit` and `repository: "/git/goal-<id>"`; non-success goals and non-coding goals are unchanged.
  2. Each passing goal gets one repository `goal-{id}` with one root commit on `refs/heads/main` holding the passing files, and two fresh nodes running the same goal produce the same commit id and object bytes.
  3. Repository objects and refs live in the replicated state machine and are included in its snapshot image.
  4. `GET /goals/{id}` exposes `commit: null` and `repository: null` until committed, and other routes, ACP updates and non-coding goals stay unchanged.
**Plans**: TBD

#### Phase 8: Read-only dumb HTTP serving and git clone on one node

**Goal**: A standard `git clone` of a committed goal works over HTTP on one node through read-only
dumb HTTP routes.
**Depends on**: Phase 7
**Requirements**: [SERVE-01, SERVE-02, SERVE-03]
**Success Criteria** (what must be TRUE):
  1. `GET /git/goal-{id}/info/refs` answers `<commit>\trefs/heads/main\n`, `HEAD` answers `ref: refs/heads/main\n`, and loose object paths return the zlib-compressed bytes or `404`.
  2. A real `git clone` checks out the passing files byte-equal to the model reply, with `rev-parse HEAD` equal to `commit`, one commit and a clean working tree.
  3. Git probes (`objects/info/packs`, `objects/info/alternates`) behave as git expects, unknown repositories answer `404`, and follower reads use a read barrier.
**Plans**: TBD

#### Phase 9: Journaled commit intent and result

**Goal**: The commit is recorded as an external action — intent first, idempotent action, then outcome —
so restart or failover never creates a second commit or silently moves a ref.
**Depends on**: Phase 8
**Requirements**: [ACT-01, ACT-02, ACT-03]
**Success Criteria** (what must be TRUE):
  1. The goal stream records an intent pinning the repository name and intended commit id before the action, and the action sets `refs/heads/main` idempotently.
  2. An outcome record is committed before `CodeEnd` with `success`, and `commit`/`repository` in `GET /goals/{id}` become non-null only after it.
  3. Crash or failover with an intent and no result produces a byte-identical result with exactly one commit, and a conflicting ref fails the goal with `commit_conflict` and no `success`.
**Plans**: TBD

#### Phase 10: Cluster replication, failover, sealing and read-only enforcement

**Goal**: Committed repositories replicate and stay cloneable through any node, after restart,
failover, snapshot catch-up and sealing, and the route rejects every write.
**Depends on**: Phase 9
**Requirements**: [CLUST-01, CLUST-02, SERVE-04]
**Success Criteria** (what must be TRUE):
  1. On a 5-node cluster a passing coding goal commits, clones identically through every node, survives the owner being killed mid-loop, and clones through a survivor after two nodes (including the leader) are killed.
  2. With `STORAGE.PATH` a passing goal survives `kill -9` and restart, a restarted or lagging node catches up and serves it, and a sealed goal stays cloneable.
  3. `POST`, `PUT` and `DELETE` under `/git/goal-{id}/...` answer `405` and change nothing; unknown repositories and unsafe paths answer `404`.
**Plans**: TBD

#### Phase 11: File-name safety, smoke, docs and regression checks

**Goal**: Unsafe file names cannot escape the repository, the release smoke and docs cover git-backed
goals, and all existing behaviour is unchanged.
**Depends on**: Phase 10
**Requirements**: [SAFE-01, SMOKE-01, DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. A reply with an empty, absolute or `..`/`.git` file name is rejected as a rule violation and fed back; the next safe reply commits and clones only the safe file.
  2. `scripts/ci-smoke.sh` runs one passing coding goal on a single node and on a 3-node release cluster, clones it with `git clone`, checks the file and commit id, and checks that a clone through another node matches.
  3. `Readme.md` documents coding-goal commits and `git clone`, `docs/distributed-design.md` records step 8, and text goals, script goals, sessions, ACP streaming and `session/load` replay pass unchanged.
**Plans**: TBD

### ✅ v0.4 M008 JS runtime hardening (Shipped: 2027-01-01)

**Milestone Goal:** A misbehaving script or a burst of PATCH requests can no longer abort or pin the
JS pool: every runtime has a V8 heap limit, a client disconnect cancels its PATCH job, and a full
job queue answers 503 `js_busy` immediately.

- [x] Phase 12: V8 heap limit and `js_heap_limit` — completed 2027-01-01
- [x] Phase 13: Client-disconnect cancellation of PATCH jobs — completed 2027-01-01
- [x] Phase 14: Fail-fast bounded queue and `js_busy` — completed 2027-01-01
- [x] Phase 15: Docs, release smoke and regression checks — completed 2027-01-01

#### Phase 12: V8 heap limit and `js_heap_limit`

**Goal**: Every script runtime is bounded by a V8 heap limit, so an allocating script stops with
422 `js_heap_limit` and the node survives.
**Depends on**: Phase 11 (v0.3 archive)
**Requirements**: [JSHD-01]
**Success Criteria** (what must be TRUE):
  1. `JsSettings` sets a default 64 MiB heap limit clamped to at least 8 MiB in code, and top-level and nested runtimes enforce it; an allocating PATCH answers 422 `js_heap_limit` naming the limit in bytes, the process keeps the same PID and the next PATCH works.
  2. Writes made before the heap stop stay readable; a script goal that hits the heap limit ends `failed` with `js_heap_limit`, and the next script goal still succeeds.
  3. Precedence is host fault > timeout > heap limit > depth limit > script error, proven by tests; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 13: Client-disconnect cancellation of PATCH jobs

**Goal**: A `PATCH /key/{key}` whose client connection closes stops promptly whether it is queued or
running, with no further store writes.
**Depends on**: Phase 12
**Requirements**: [JSHD-02]
**Success Criteria** (what must be TRUE):
  1. A raw TCP PATCH client disconnecting while a script is running frees the JS worker well before the 5000 ms timeout, and a marker the script would write after its loop never appears.
  2. A PATCH disconnected while queued never runs; a queued job whose client stays connected still runs once the worker frees.
  3. Cancellation is not logged as a timeout or script error, ops after cancellation touch nothing, script goals are unaffected, and normal open connections behave unchanged.
**Plans**: TBD

#### Phase 14: Fail-fast bounded queue and `js_busy`

**Goal**: A full JS queue answers 503 `js_busy` immediately instead of making callers wait, while a
non-full queue and script goals keep working.
**Depends on**: Phase 13
**Requirements**: [JSHD-03]
**Success Criteria** (what must be TRUE):
  1. With one worker and queue capacity 1 both occupied, a new PATCH answers 503 `{"error":"js_busy","message":"the JS job queue is full"}` promptly, runs no script and writes nothing; the queued job runs after the worker frees.
  2. A PATCH that fits in the queue still waits and runs, with queue time excluded from its 5000 ms timeout.
  3. A script goal created while the queue is full does not fail and runs once the queue has room.
**Plans**: TBD

#### Phase 15: Docs, release smoke and regression checks

**Goal**: Docs and the release smoke cover the new hardening behaviour and all existing behaviour is
unchanged.
**Depends on**: Phase 14
**Requirements**: [SMOKE-01, DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `scripts/ci-smoke.sh` runs a heap-exhausting PATCH, checks 422 `js_heap_limit`, and checks the release binary still answers afterwards.
  2. `Readme.md` and `docs/js-ops.md` document the heap limit and `js_heap_limit`, disconnect cancellation and `js_busy`, remove the stale "no heap limit yet" and "queue waits" statements, and keep deployment sizing notes accurate.
  3. Existing JS ops/limits, script goals and replay, cluster and ACP tests pass, and `scripts/quality.sh quick` passes.
**Plans**: TBD

### ✅ v0.5 M009 API v2 and operations (Shipped: 2027-01-01)

**Milestone Goal:** rs3 gets a clean `/v2` store API with plain JSON responses, Promise/async PATCH
results and an `rs3` JavaScript facade, plus structured JSON request logs, safe host/port defaults
with `SERVER__HOST`/`SERVER__PORT` aliases and a tuned release profile.

- [x] Phase 16: Versioned `/v2` API and Promise/async PATCH results — completed 2027-01-01
- [x] Phase 17: `rs3` JS facade and config aliases/defaults — completed 2027-01-01
- [x] Phase 18: Structured request logging and release profile tuning — completed 2027-01-01
- [x] Phase 19: Documentation and regression checks — completed 2027-01-01

#### Phase 16: Versioned `/v2` API and Promise/async PATCH results

**Goal**: Clients can use a `/v2` store API that returns plain JSON containers, and PATCH awaits a
returned Promise or `async` result under the existing job limits.
**Depends on**: Phase 15 (v0.4 archive)
**Requirements**: [APIV-01, APIV-02]
**Success Criteria** (what must be TRUE):
  1. `POST /v2/insert`, `GET /v2/list`, `GET`/`DELETE`/`PATCH /v2/key/{key}`, `GET /v2/` and `GET /v2/ip` return the documented JSON objects/arrays with legacy validation, errors, read barrier and cluster write path; legacy route bodies stay byte-identical.
  2. A PATCH returning `Promise.resolve(..)`, an `async` function or a promise chain resolves and stringifies its value in legacy and `/v2` routes; a `.then` op write happens once and replays for script goals.
  3. A rejected promise and a never-settling promise answer 422 `js_error` promptly; timeout, heap limit, depth limit, host fault and disconnect cancellation still win with the existing precedence; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 17: `rs3` JS facade and config aliases/defaults

**Goal**: Scripts get a global `rs3` facade over the five store ops, and operators can use
`SERVER__HOST`/`SERVER__PORT` aliases and rely on loopback defaults.
**Depends on**: Phase 16
**Requirements**: [APIV-03, OPS-02]
**Success Criteria** (what must be TRUE):
  1. `rs3.get`, `rs3.delete`, `rs3.patch`, `rs3.list` and `rs3.insert` work in top-level, nested, logged and unlogged runtimes with the same errors, quiet-stop empty results and replay/depth/logging behaviour as the ops; `Deno.core.ops.op_rs3_*` stays available.
  2. `SERVER__HOST` and `SERVER__PORT` (case-insensitive) configure the server, dotenv and environment precedence still work, host/port default to `127.0.0.1:5000` when omitted, single-underscore `SERVER_HOST`/`SERVER_PORT` remain invalid, and invalid values or malformed dotenv remain errors.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 18: Structured request logging and release profile tuning

**Goal**: Every HTTP request writes one structured JSON log line to stderr, and the release profile
uses thin LTO and strips symbols.
**Depends on**: Phase 17
**Requirements**: [OPS-01, OPS-04]
**Success Criteria** (what must be TRUE):
  1. A real server binary logs one parseable JSON line per request with `ts_ms`, `level`, `event`, `method`, `path`, `status` and `duration_ms` for v0, v2, goals, sessions, git and Raft routes; no bodies, headers or query strings appear; stdout stays banner-only and ACP stdout stays protocol-only.
  2. Concurrent requests produce intact JSON lines, and existing error lines on stderr still appear.
  3. `Cargo.toml` sets `lto = "thin"` and `strip = true`, `Cargo.lock` is unchanged, the release build with `--locked` and `scripts/ci-smoke.sh` pass.
**Plans**: TBD

#### Phase 19: Documentation and regression checks

**Goal**: Docs cover the new API, facade, config, logs and release profile, and all existing
behaviour remains unchanged.
**Depends on**: Phase 18
**Requirements**: [DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `Readme.md` documents `/v2`, the `rs3` facade, Promise results, `SERVER__HOST`/`SERVER__PORT` and defaults, the JSON request log line and the release profile; `docs/js-ops.md` documents the facade, Promise resolution and updated PATCH results and removes the stale "Promises are not awaited" statement.
  2. Existing v0 routes, seven ops, limits, script goals/replay, cluster, sessions and ACP tests pass; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

### ✅ v0.6 M010 Workspace snapshots and backup (Shipped: 2027-01-01)

**Milestone Goal:** rs3 keeps named workspace snapshots as git bundles in its replicated store, so
a workspace can be backed up, listed, downloaded, deleted and restored by cloning the downloaded
bundle, on one node and on a cluster.

- [x] Phase 20: Snapshot storage, commands and Raft image — completed 2027-01-01
- [x] Phase 21: `/v2/snapshots` HTTP API, validation and limits — completed 2027-01-01
- [x] Phase 22: Git restore, replication, failover and snapshot catch-up — completed 2027-01-01
- [x] Phase 23: Documentation and regression checks — completed 2027-01-01

#### Phase 20: Snapshot storage, commands and Raft image

**Goal**: Named snapshots are durable rows in replicated tables written through `Command` and carried
by the Raft state-machine image.
**Depends on**: Phase 19 (v0.5 archive)
**Requirements**: [SNAP-01]
**Success Criteria** (what must be TRUE):
  1. Snapshot rows hold the name, exact bundle bytes, size and lowercase-hex `blake3` checksum; storing identical bytes is idempotent, different bytes under a name are refused as `snapshot_exists`, and removing a missing snapshot is refused as `not_found`, leaving no write.
  2. Stores and removes apply atomically on a single node and through Raft in a cluster; the Raft `Image` carries the snapshot tables with a default for older images and `install_snapshot` restores them.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 21: `/v2/snapshots` HTTP API, validation and limits

**Goal**: Clients can upload, list, inspect, download and delete snapshots over `/v2/snapshots` with
validated names and bundles, a 512 KiB limit and the existing JSON error contract.
**Depends on**: Phase 20
**Requirements**: [SNAP-02]
**Success Criteria** (what must be TRUE):
  1. `PUT /v2/snapshots/{name}` stores a valid bundle and answers 200 metadata `{name,size,checksum}`; `GET /v2/snapshots` lists metadata sorted by name; `GET /v2/snapshots/{name}` returns metadata; `GET /v2/snapshots/{name}/bundle` returns the exact stored bytes; `DELETE` returns the removed metadata.
  2. Invalid names, empty/wrong-magic/headerless/truncated bundles and bodies over 524288 bytes answer 422 `invalid_input` and store nothing, a bundle at the limit is accepted, missing snapshots answer 404 `not_found`, a different bundle under an existing name answers 409 `snapshot_exists`, and no database answers 503 `unavailable`.
  3. Reads pass the read barrier and validation happens before any write or cluster proposal; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 22: Git restore, replication, failover and snapshot catch-up

**Goal**: Snapshots round-trip with real git, survive restarts, replicate through Raft, survive a
leader kill and reach a node restarted from an empty database.
**Depends on**: Phase 21
**Requirements**: [SNAP-03, SNAP-04]
**Success Criteria** (what must be TRUE):
  1. A real `git bundle create` upload and download is byte-identical, `git clone` of the downloaded bundle restores the same `HEAD`, file contents and clean status, and snapshots survive a server restart on the same `STORAGE.PATH`.
  2. On a cluster, an upload through any node is visible and downloadable on every node, `DELETE` removes it everywhere, killing the leader keeps reads and uploads working through survivors, and a node restarted with an empty database catches up from a Raft snapshot image and serves metadata and bytes.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 23: Documentation and regression checks

**Goal**: Docs cover the snapshot API and backup/restore flow, and all existing behaviour remains
unchanged.
**Depends on**: Phase 22
**Requirements**: [DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `Readme.md` documents the snapshot routes, name and bundle rules, the 512 KiB limit, metadata and errors and a `git bundle create` / `curl` / `git clone` backup/restore example; `docs/distributed-design.md` records snapshots as replicated full copies carried by Raft images.
  2. Existing v0 and `/v2` routes, JS ops/limits, git goals, goals/replay, cluster, sessions and ACP tests pass; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

### ✅ v0.7 M011 Bearer-token access boundary (Shipped: 2027-01-02)

**Milestone Goal:** rs3 gets an optional shared bearer token that protects every HTTP route,
authenticates Raft peer calls and fragment downloads, and is sent by `rs3 acp`, without changing
behaviour when the token is unset.

- [x] Phase 24: Token configuration and HTTP bearer boundary — completed 2027-01-02
- [x] Phase 25: Raft peer authentication and protected cluster — completed 2027-01-02
- [x] Phase 26: ACP token client, documentation and regression — completed 2027-01-02

#### Phase 24: Token configuration and HTTP bearer boundary

**Goal**: `AUTH.TOKEN` is an optional, validated, never-logged shared token, and when set every HTTP
route requires `Authorization: Bearer <token>` before any handler runs.
**Depends on**: Phase 23 (v0.6 archive)
**Requirements**: [AUTH-01, AUTH-02]
**Success Criteria** (what must be TRUE):
  1. Unset `AUTH.TOKEN` leaves every route and startup line unchanged; a set token must be 1–256 visible ASCII bytes or startup exits 1 naming `AUTH.TOKEN`, and the token never appears in logs, `Debug`, error bodies or command lines.
  2. With a token set, every route family answers 401 JSON `unauthorized` plus `WWW-Authenticate: Bearer` for a missing, non-Bearer or wrong header before any handler, write or JS job, and works with the correct header; the 401 request log line records status 401 without the token.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 25: Raft peer authentication and protected cluster

**Goal**: Raft peer RPCs and fragment downloads carry the token, so a cluster whose nodes share the
token works while unauthorised peer requests answer 401.
**Depends on**: Phase 24
**Requirements**: [AUTH-03]
**Success Criteria** (what must be TRUE):
  1. `/raft/append`, `/raft/vote`, `/raft/snapshot`, `/raft/forward` and `/raft/fragment/{stream}` require the bearer token and answer 401 to missing or wrong credentials, changing nothing.
  2. A 3-node cluster sharing `AUTH.TOKEN` elects a leader, replicates a store write and a goal, and keeps serving through survivors after the leader is killed; a node with a different token cannot join or serve.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 26: ACP token client, documentation and regression

**Goal**: `rs3 acp` authenticates to protected nodes, docs cover the access boundary, and all existing
behaviour stays unchanged when no token is configured.
**Depends on**: Phase 25
**Requirements**: [AUTH-04, DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `rs3 acp` reads and validates `AUTH.TOKEN`, sends `Authorization: Bearer <token>` on every node request, completes a session turn against a protected node, refuses with 401 on a wrong token and fails startup on an invalid token.
  2. `Readme.md` documents `AUTH.TOKEN`, the header, the 401 `unauthorized` body and `WWW-Authenticate` header, cluster and ACP use and the plaintext-HTTP warning; `docs/distributed-design.md` records the access boundary.
  3. Existing route, JS, snapshot, git, goal, session, cluster and ACP tests pass with the token unset; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

### ✅ v0.8 M012 TypeScript execution via tsc-rs (Shipped: 2027-01-02)

**Milestone Goal:** rs3 executes TypeScript stored in its key/value store through
`PATCH /v2/typescript/{key}`: the embedded tsc-rs checker type-checks and transpiles the stored
value, and the emitted JavaScript runs on the existing JS pool with the same store ops, `rs3`
facade, limits and cluster semantics as JavaScript PATCH.

- [x] Phase 27: TypeScript compilation through the embedded checker — completed 2027-01-02
- [x] Phase 28: `PATCH /v2/typescript/{key}` execution and error contract — completed 2027-01-02
- [x] Phase 29: Documentation and regression checks — completed 2027-01-02

#### Phase 27: TypeScript compilation through the embedded checker

**Goal**: The embedded tsc-rs checker compiles one stored TypeScript PATCH script under strict
ES2022 with script globals for `console` and the typed `rs3` facade, refusing execution on any
diagnostic.
**Depends on**: Phase 26 (v0.7 archive)
**Requirements**: [TS-01]
**Success Criteria** (what must be TRUE):
  1. Compiling one source reuses the held wasmtime checker, `CHECKER.RECYCLE_AFTER`, `CHECKER.PATH`, `CHECKER.CACHE`, `stats()` and the existing trap handling; clean sources emit JavaScript and any diagnostic returns sorted diagnostics without running anything.
  2. Script compilation uses only the `console` and typed `rs3` facade declarations, keeps `test`/`expect`/`assert` out of PATCH scripts, keeps coding-goal `check` unchanged, and maps a checker host fault to 500 `internal` without leaking host details.
  3. `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 28: `PATCH /v2/typescript/{key}` execution and error contract

**Goal**: Clients can compile and run stored TypeScript over `PATCH /v2/typescript/{key}` with
`typescript_error` diagnostics, existing JS PATCH limits and cluster semantics, and bearer-token
protection.
**Depends on**: Phase 27
**Requirements**: [TS-02, TS-03]
**Success Criteria** (what must be TRUE):
  1. `PATCH /v2/typescript/{key}` reads behind the read barrier, answers 404 `not_found` for a missing key, 422 JSON `typescript_error` with `<file>:<line>:<column> TS<code>: <text>` diagnostics before any JS job or write, and 200 `{"key","result"}` by running the emitted JavaScript through the existing PATCH path.
  2. The script sees the five store ops, `rs3` facade and `console`, has no new sandbox capabilities, and keeps Promise/async, cancellation, `js_error`, `js_depth_limit`, `js_heap_limit`, `js_timeout`, `js_busy`, key-chain depth counting and cluster read-barrier/Raft semantics, including after a leader kill.
  3. The route inherits bearer-token auth and request logging, refusal leaks no source or token, and `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 29: Documentation and regression checks

**Goal**: Docs cover TypeScript PATCH and all existing behaviour remains unchanged.
**Depends on**: Phase 28
**Requirements**: [DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `Readme.md` documents `PATCH /v2/typescript/{key}`, strict ES2022 script rules, typed globals, response shape and 404/422/401 errors including `typescript_error`; `docs/js-ops.md` explains TypeScript compilation with erased types and the same ops, facade, limits and sandbox.
  2. Existing v0 and `/v2` routes, JavaScript PATCH, JS ops/limits, snapshots, git goals, goals/replay, sessions, cluster sealing, ACP and auth tests pass unchanged; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

### ✅ v0.9 M013 TypeScript execution for durable script goals (Shipped: 2027-01-02)

**Milestone Goal:** rs3 runs a durable script goal written in TypeScript: `POST /goals` accepts a
TypeScript script body, compiles the stored value once at creation with the embedded tsc-rs
checker under the same strict ES2022 rules and script globals as `PATCH /v2/typescript/{key}`,
pins the emitted JavaScript in the goal start record, and runs it with the same durability,
replay, limits, cluster, failover and sealing behaviour as a JavaScript script goal.

- [x] Phase 30: TypeScript script-goal creation and diagnostics — completed 2027-01-02
- [x] Phase 31: Durable TypeScript script-goal execution — completed 2027-01-02
- [x] Phase 32: Documentation and regression checks — completed 2027-01-02

#### Phase 30: TypeScript script-goal creation and diagnostics

**Goal**: Clients can create a durable script goal from a stored TypeScript value through
`POST /goals` with the same diagnostics and read-barrier rules as `PATCH /v2/typescript/{key}`.
**Depends on**: Phase 29 (v0.8 archive)
**Requirements**: [TSG-01]
**Success Criteria** (what must be TRUE):
  1. `POST /goals` accepts `{"priority":<i64>,"typescript":"<key>"}` beside the existing bodies, rejects malformed bodies with 422 `invalid_input`, reads the stored value behind the read barrier, and answers 404 `not_found` for a missing key without creating a goal.
  2. A clean TypeScript value compiles with the embedded tsc-rs checker under the same strict ES2022 script and globals as `PATCH /v2/typescript/{key}`, answers 201 `{"id":n}`, and pins the emitted JavaScript in the goal start record; changing the key after creation changes nothing.
  3. Type or syntax diagnostics answer 422 JSON `typescript_error` with the same deterministic message as the PATCH route before any goal, JS job or write; a checker host fault answers 500 `internal`; the route inherits bearer-token auth and request logging; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 31: Durable TypeScript script-goal execution

**Goal**: A TypeScript script goal runs and survives exactly like a JavaScript script goal.
**Depends on**: Phase 30
**Requirements**: [TSG-02]
**Success Criteria** (what must be TRUE):
  1. The pinned emitted JavaScript runs on the existing JS pool with the same five store ops, `rs3` facade, `console`, logged time and random ops, Promise/async completion, depth/heap/timeout limits, queue and cancellation behaviour as a JavaScript script goal.
  2. With `STORAGE.PATH`, a TypeScript script goal survives `kill -9` and restart, applies each logged write once, and fails with `replay_diverged` when a logged op result changes; it reports `js_error`, `js_timeout` or `js_heap_limit` failures like script goals.
  3. On a cluster a TypeScript script goal created on a follower replicates through Raft, survives a leader kill and sealing, and its status and output stay readable; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 32: Documentation and regression checks

**Goal**: Docs cover TypeScript script goals and all existing behaviour remains unchanged.
**Depends on**: Phase 31
**Requirements**: [DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `Readme.md` documents the `typescript` goal body, its 404/422/401 answers, pinned JavaScript and shared script globals; `docs/js-ops.md` notes that TypeScript script goals compile to JavaScript with the same ops, facade, limits and sandbox.
  2. Existing v0 and `/v2` routes, JavaScript and TypeScript PATCH, JS ops/limits, snapshots, git goals, generation/script/coding goals, replay, sessions, cluster sealing, ACP and auth tests pass unchanged; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

### ✅ v1.0 M014 Git-backed store history (Shipped: 2027-01-02)

**Milestone Goal:** rs3 keeps a git-backed history of its key/value store: every committed
key/value write also appends one deterministic commit to a replicated read-only git repository
`store` with one percent-encoded file per key holding its raw value, served for `git clone` through the
existing `/git/store` dumb HTTP routes and replicated with the store through Raft, restart,
snapshot catch-up, failover and sealing.

- [x] Phase 33: Deterministic store commits on key/value writes — completed 2027-01-02
- [x] Phase 34: Read-only serving, cluster replication, restart and sealing — completed 2027-01-02
- [x] Phase 35: Documentation and regression checks — completed 2027-01-02

#### Phase 33: Deterministic store commits on key/value writes

**Goal**: Every successful durable key/value write also appends one deterministic commit to the
replicated `store` repository with one file per key holding its raw value.
**Depends on**: Phase 32 (v0.9 archive)
**Requirements**: [STR-01]
**Success Criteria** (what must be TRUE):
  1. A durable `Put` with at least one pair or a `Remove` updates the redb `kv` table and appends exactly one commit to repository `store` in the same transaction, with fixed author/committer `rs3 <rs3@localhost> 0 +0000`, fixed message, a root commit first and the previous head as parent later, and only the new objects added.
  2. The commit tree holds one file per key, named by the percent-encoded key bytes (letters, digits, `-` and `_` literal, other bytes `%XX` uppercase hex, empty key `%`), with the raw value bytes as content, sorted by file name; keys and values with quotes, backslashes, newlines, slashes and non-ASCII text round-trip; unchanged value blobs are reused; two fresh durable stores applying the same write sequence produce the same head id and object bytes.
  3. Failed, refused or invalid writes and empty insert batches add no commit and change neither the store nor the repository; the in-memory store is unchanged and has no repository; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 34: Read-only serving, cluster replication, restart and sealing

**Goal**: `/git/store` serves the store history read-only, and the history replicates and
survives restart, snapshot catch-up, failover and sealing together with the store contents.
**Depends on**: Phase 33
**Requirements**: [STR-02, STR-03]
**Success Criteria** (what must be TRUE):
  1. `GET /git/store/info/refs`, `GET /git/store/HEAD` and loose object paths answer from the existing route; a real `git clone http://<host>:<port>/git/store` checks out one file per current key with exact value bytes and shows one commit per successful write in order; POST/PUT/DELETE answer 405, unknown repositories/objects/unsafe paths answer 404, auth answers 401 with `WWW-Authenticate: Bearer` without the right token and 503 without `STORAGE.PATH`.
  2. On a cluster, writes on a follower and script goal writes replicate the same store head and object bytes to every node, a clone through another node matches after the read barrier, and a leader kill leaves the history cloneable.
  3. With `STORAGE.PATH`, a restart after `kill -9` keeps the history cloneable; a lagging node catching up from a Raft snapshot and a sealed goal keep the `store` tree and the store view consistent; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

#### Phase 35: Documentation and regression checks

**Goal**: Docs cover the git-backed store history and all existing behaviour remains unchanged.
**Depends on**: Phase 34
**Requirements**: [DOCS-01, REG-01]
**Success Criteria** (what must be TRUE):
  1. `Readme.md` documents repository `store`, `/git/store`, the percent-encoded per-key file naming and raw value content, deterministic commits and fixed identity, parent chain, one commit per successful write, empty/failed no-ops, a `git clone` example, read-only/auth/`STORAGE.PATH` rules and limits; `docs/distributed-design.md` records the git-backed store history decision and bounds.
  2. Existing v0 and `/v2` routes, JavaScript and TypeScript PATCH, JS ops/limits, snapshots, goal git repositories, generation/script/coding goals, replay, sessions, cluster sealing, ACP and auth tests pass unchanged; `scripts/quality.sh quick` passes and changed-Rust mutants are killed.
**Plans**: TBD

## Progress

| Phase | Milestone | Plans Complete | Status | Completed |
|-------|-----------|----------------|--------|-----------|
| 1. Toolchain, Dependencies & Foundation | v0.2 | 3/3 | Complete | 2026-10-20 |
| 2. HTTP API Port & Error Handling | v0.2 | 3/3 | Executed; human UAT pending | - |
| 3. JavaScript Runtime Port | v0.2 | 3/3 | Complete | 2026-10-21 |
| 4. CI Gate on x86_64 | v0.2 | 2/2 | Complete | 2026-10-21 |
| 5. JS Execution Limits | v0.2 | 3/3 | Complete | 2026-10-21 |
| 6. Native Deployment & Documentation | v0.2 | 2/2 | Executed; human UAT pending | - |
| 7. Deterministic git commits and replicated repository storage | v0.3 | 0/0 | Complete | 2027-01-01 |
| 8. Read-only dumb HTTP serving and git clone on one node | v0.3 | 0/0 | Complete | 2027-01-01 |
| 9. Journaled commit intent and result | v0.3 | 0/0 | Complete | 2027-01-01 |
| 10. Cluster replication, failover, sealing and read-only enforcement | v0.3 | 0/0 | Complete | 2027-01-01 |
| 11. File-name safety, smoke, docs and regression checks | v0.3 | 0/0 | Complete | 2027-01-01 |
| 12. V8 heap limit and `js_heap_limit` | v0.4 | 0/0 | Complete | 2027-01-01 |
| 13. Client-disconnect cancellation of PATCH jobs | v0.4 | 0/0 | Complete | 2027-01-01 |
| 14. Fail-fast bounded queue and `js_busy` | v0.4 | 0/0 | Complete | 2027-01-01 |
| 15. Docs, release smoke and regression checks | v0.4 | 0/0 | Complete | 2027-01-01 |
| 16. Versioned `/v2` API and Promise/async PATCH results | v0.5 | 0/0 | Complete | 2027-01-01 |
| 17. `rs3` JS facade and config aliases/defaults | v0.5 | 0/0 | Complete | 2027-01-01 |
| 18. Structured request logging and release profile tuning | v0.5 | 0/0 | Complete | 2027-01-01 |
| 19. Documentation and regression checks | v0.5 | 0/0 | Complete | 2027-01-01 |
| 20. Snapshot storage, commands and Raft image | v0.6 | 0/0 | Complete | 2027-01-01 |
| 21. `/v2/snapshots` HTTP API, validation and limits | v0.6 | 0/0 | Complete | 2027-01-01 |
| 22. Git restore, replication, failover and snapshot catch-up | v0.6 | 0/0 | Complete | 2027-01-01 |
| 23. Documentation and regression checks | v0.6 | 0/0 | Complete | 2027-01-01 |
| 24. Token configuration and HTTP bearer boundary | v0.7 | 0/0 | Complete | 2027-01-02 |
| 25. Raft peer authentication and protected cluster | v0.7 | 0/0 | Complete | 2027-01-02 |
| 26. ACP token client, documentation and regression | v0.7 | 0/0 | Complete | 2027-01-02 |
| 27. TypeScript compilation through the embedded checker | v0.8 | 0/0 | Complete | 2027-01-02 |
| 28. `PATCH /v2/typescript/{key}` execution and error contract | v0.8 | 0/0 | Complete | 2027-01-02 |
| 29. Documentation and regression checks | v0.8 | 0/0 | Complete | 2027-01-02 |
| 30. TypeScript script-goal creation and diagnostics | v0.9 | 0/0 | Complete | 2027-01-02 |
| 31. Durable TypeScript script-goal execution | v0.9 | 0/0 | Complete | 2027-01-02 |
| 32. Documentation and regression checks | v0.9 | 0/0 | Complete | 2027-01-02 |
| 33. Deterministic store commits on key/value writes | v1.0 | 0/0 | Complete | 2027-01-02 |
| 34. Read-only serving, cluster replication, restart and sealing | v1.0 | 0/0 | Complete | 2027-01-02 |
| 35. Documentation and regression checks | v1.0 | 0/0 | Complete | 2027-01-02 |
