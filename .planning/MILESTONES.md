# Milestones

## v1.0 M014 Git-backed store history (Shipped: 2027-01-02)

**Delivered:** rs3 keeps a git-backed history of its key/value store: every committed key/value
write also appends one deterministic commit to a replicated read-only git repository `store` with
one percent-encoded file per key holding its raw value, served for `git clone` through the
existing `/git/store` dumb HTTP routes and replicated with the store through Raft, restart,
snapshot catch-up, failover and sealing.

**Phases completed:** 3 phases (33–35), 5 requirements.

**Key accomplishments:**
- **Deterministic store commits:** `Store::apply_in` updates the redb `kv` table and appends the
  `store` commit in the same transaction; `src/git.rs` parses the previous tree to reuse
  unchanged blob ids, percent-encodes keys into safe flat file names, and keeps fixed
  author/committer `rs3 <rs3@localhost> 0 +0000`, fixed message `store update` and parent
  chaining; empty inserts and failed or refused writes add no commit, and the in-memory store is
  unchanged.
- **Replicated serving and survival:** the `git_objects`/`git_refs` rows travel in the Raft
  state-machine image (objects base64-encoded for compact snapshots); the existing read-only
  `/git/{repo}` routes serve `/git/store` with the read barrier, 405 writes, 404 unknown/unsafe
  paths, bearer-token auth and 503 without `STORAGE.PATH`; a real `git clone` shows the full
  linear history, and the history survives restart, snapshot install, a leader kill and sealing.
- **Docs and regression:** `Readme.md` and `docs/distributed-design.md` document the repository,
  per-key file naming, commit layout, clone example and limits; existing routes, JavaScript ops
  and limits, snapshots, goal repositories, goals/replay, sessions, cluster, ACP and auth stay
  unchanged.

**Requirements:** 5/5 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, single-node real-git
tests, cluster replication/failover/snapshot tests, CI required checks). Changed-Rust mutation
testing covered the snapshot decoder and store apply changes; the remaining `src/git.rs` mutation
run is recorded in STATE.md as follow-up. No human UAT pending.

---

## v0.9 M013 TypeScript execution for durable script goals (Shipped: 2027-01-02)

**Delivered:** rs3 runs a durable script goal written in TypeScript: `POST /goals` accepts
`{"priority":<i64>,"typescript":"<key>"}`, reads the stored value behind the read barrier, compiles
it once at creation with the embedded tsc-rs checker under the same strict ES2022 rules and script
globals (`console` and the typed `rs3` facade) as `PATCH /v2/typescript/{key}`, pins the emitted
JavaScript in `Record::ScriptStart`, and runs it with the same durability, replay, limits, cluster,
failover and sealing behaviour as a JavaScript script goal.

**Phases completed:** 3 phases (30–32), 4 requirements.

**Key accomplishments:**
- **Goal creation and diagnostics:** `POST /goals` accepts the `typescript` body beside the existing
  generation, script and coding bodies; `src/http/mod.rs::compile_typescript` is shared with
  `PATCH /v2/typescript/{key}`, so diagnostics answer the same deterministic 422 `typescript_error`
  message, a checker host fault answers 500 `internal`, a missing key answers 404 `not_found`, and
  nothing is created, run or written on refusal.
- **Pinned durable execution:** the clean compile pins the emitted JavaScript in the goal's start
  record at creation, so changing or deleting the key after creation changes nothing; the goal runs
  through the existing script-goal worker with the same ops, facade, logged time/random, limits,
  cancellation, restart replay, exactly-once writes, cluster replication, leader-kill failover and
  sealing.
- **Docs and regression:** `Readme.md` and `docs/js-ops.md` document the `typescript` goal body,
  answers, pinned JavaScript and shared script globals; existing routes, JavaScript and TypeScript
  PATCH, JS ops/limits, snapshots, git goals, generation/script/coding goals, replay, sessions,
  cluster, sealing, ACP and auth stay unchanged.

**Requirements:** 4/4 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, 47 in-process goal route
tests, rewrite/replay and cluster integration tests, CI required checks). Changed-Rust mutation
testing killed every viable mutant (17 caught, 0 missed). No human UAT pending.

---

## v0.8 M012 TypeScript execution via tsc-rs (Shipped: 2027-01-02)

**Delivered:** rs3 executes TypeScript stored in its key/value store through
`PATCH /v2/typescript/{key}`: the embedded tsc-rs checker type-checks and transpiles the stored value
under strict ES2022 with script globals for `console` and the typed `rs3` facade, and the emitted
JavaScript runs on the existing JS pool with the same ops, limits and cluster semantics as
JavaScript PATCH.

**Phases completed:** 3 phases (27–29), 5 requirements.

**Key accomplishments:**
- **TypeScript compilation:** `src/checker.rs::compile` reuses the held tsc-rs wasmtime checker,
  recycling, stats and trap handling with a separate `checker/script-globals.d.ts` declaring only
  `console` and the typed `rs3` facade, keeping coding-goal `test`/`expect`/`assert` globals
  unchanged and returning sorted diagnostics or emitted JavaScript.
- **Route and error contract:** `PATCH /v2/typescript/{key}` reads behind the read barrier, answers
  404 `not_found` for a missing key, 422 JSON `typescript_error` with
  `<file>:<line>:<column> TS<code>: <text>` diagnostics before any JS job or write, and 200
  `{"key","result"}` by running the emitted JavaScript through the existing PATCH path; checker
  host faults become 500 `internal`, and the route inherits bearer-token auth and request logging.
- **Runtime parity and cluster:** the compiled script sees the five store ops, `rs3` facade and
  `console` with no new sandbox capabilities; Promise/async, cancellation, `js_error`,
  `js_depth_limit`, `js_heap_limit`, `js_timeout` and `js_busy` behave as for JavaScript PATCH,
  key-chain depth counts the TypeScript key as level 1, and cluster writes commit through Raft and
  survive a leader kill.
- **Docs and regression:** `Readme.md` and `docs/js-ops.md` document the route, strict ES2022 script
  rules, typed globals, response shape and errors; existing routes, JS ops/limits, snapshots, git
  goals, goals/replay, sessions, cluster, sealing, ACP and auth stay unchanged.

**Requirements:** 5/5 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, new in-process route test,
behavioural integration tests, CI required checks). Changed-Rust mutation testing killed every
viable mutant (checker 13 caught/2 unviable, route 4 caught, error mapping 3 caught). No human UAT
pending.

---

## v0.7 M011 Bearer-token access boundary (Shipped: 2027-01-02)

**Delivered:** rs3 has an optional shared bearer token (`AUTH.TOKEN`) that protects every HTTP
route and `/raft/*`, authenticates Raft peer calls, leader forwards and fragment downloads, and is
sent by the `rs3 acp` client, while unset behaviour stays exactly as before.

**Phases completed:** 3 phases (24–26), 6 requirements.

**Key accomplishments:**
- **Token configuration and HTTP boundary:** `AUTH.TOKEN` validates 1–256 visible ASCII bytes,
  stays hidden from logs and `Debug`, and every HTTP route answers 401 JSON `unauthorized` with
  `WWW-Authenticate: Bearer` before any handler or write when the header is missing or wrong; the
  comparison is constant time and the scheme is case-insensitive.
- **Raft peer authentication:** peer RPCs, leader forwards and fragment downloads carry the token,
  so a 3-node cluster sharing the token elects, replicates, seals and fails over while unauthorised
  `/raft/*` requests answer 401.
- **ACP client, docs and regression:** `rs3 acp` reads and validates `AUTH.TOKEN` and sends it to
  every node; `Readme.md`, `docs/distributed-design.md` and `docs/agent-os-opportunities.md`
  document the boundary and its plaintext-HTTP warning; the existing suite stays green with no token.

**Requirements:** 6/6 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, changed-Rust mutation
testing, CI required checks). No human UAT pending.

---

## v0.6 M010 Workspace snapshots and backup (Shipped: 2027-01-01)

**Delivered:** rs3 keeps named git-bundle workspace snapshots in its replicated store: upload, list,
metadata, exact-byte download and delete under `/v2/snapshots`, validation of names and bundle headers
with a 512 KiB limit, Raft replication and snapshot-image catch-up, and restore by cloning a downloaded
bundle.

**Phases completed:** 4 phases (20–23), 6 requirements.

**Key accomplishments:**
- **Durable snapshot storage:** `src/snapshots.rs` stores metadata and exact bundle bytes in replicated
  redb tables through `Command::PutSnapshot` and `Command::RemoveSnapshot`, with idempotent identical
  stores, `snapshot_exists` conflicts, `not_found` removals, base64 command encoding and carry-over in
  the Raft state-machine `Image`.
- **HTTP API and validation:** `/v2/snapshots` upload, sorted list, metadata, download and delete with
  read barrier, safe name rules, git bundle header/blank-line/pack validation, the 512 KiB limit and the
  404/409/422/503 error contract; requests without `STORAGE.PATH` answer 503 `unavailable`.
- **Restore and cluster:** real `git bundle create` upload/download is byte-identical and `git clone`
  restores the repository; snapshots survive restart, replicate through every node, survive a leader
  kill and arrive on a node restarted from an empty database directory via a Raft snapshot image.
- **Docs and regression:** `Readme.md` and `docs/distributed-design.md` document the snapshot API,
  backup/restore flow and replicated full-copy semantics; existing routes, JS ops, git goals, goals,
  cluster, sessions and ACP stay green.

**Requirements:** 6/6 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, CI required checks).
Mutation testing: targeted runs caught every tested mutant (`src/http/error.rs` 3/3, first 16 snapshot
mutants); the full changed-Rust run is recorded as a blocker in `STATE.md`. No human UAT pending.

---

## v0.5 M009 API v2 and operations (Shipped: 2027-01-01)

**Delivered:** rs3 has a `/v2` store API with plain JSON responses, PATCH awaits returned
Promises and `async` results, every runtime has an `rs3` JavaScript facade, every HTTP request
writes one structured JSON log line to stderr, host/port have safe loopback defaults with
`SERVER__HOST`/`SERVER__PORT` aliases, and the release profile uses thin LTO and strips symbols.

**Phases completed:** 4 phases (16–19), 8 requirements.

**Key accomplishments:**
- **Versioned API and Promises:** `/v2/` routes return ordinary JSON objects and arrays while
  legacy v0 bodies stay unchanged; validation, error codes, cluster proposals and the read
  barrier are reused. PATCH resolves Promise/`async` values, turns rejections into 422
  `js_error`, fails never-settling promises promptly, and keeps timeout/heap/depth/cancel
  precedence.
- **Facade and configuration:** every top-level, nested, logged and unlogged runtime gets a
  frozen global `rs3` object (`get`, `delete`, `patch`, `list`, `insert`) over the five store
  ops, while `Deno.core.ops.op_rs3_*` stays available. `SERVER__HOST`/`SERVER__PORT` work as
  environment aliases and missing host/port default to `127.0.0.1:5000`.
- **Logging and release:** each HTTP request writes one JSON line on stderr (`ts_ms`, `level`,
  `event`, `method`, `path`, `status`, `duration_ms`) without bodies, headers or query strings;
  the release profile uses thin LTO and strips symbols.
- **Docs and regression:** `Readme.md` and `docs/js-ops.md` document the new API, facade,
  Promise results, configuration, logs and release profile; existing ops, limits, script
  goals/replay, cluster, sessions and ACP tests stay green.

**Requirements:** 8/8 v1 requirements checked off.

**Closeout:** Automated verification passed (`scripts/quality.sh quick`, changed-Rust mutation
testing, CI required checks). No human UAT pending.

---

## v0.4 M008 JS runtime hardening (Shipped: 2027-01-01)

**Delivered:** A misbehaving script or a burst of PATCH requests no longer aborts or pins the JS
pool: every runtime has a 64 MiB V8 heap limit, client disconnects cancel queued or running PATCH
jobs, and a full queue answers 503 `js_busy` immediately.

**Phases completed:** 4 phases (12–15), 6 requirements.

**Key accomplishments:**
- **Heap limit:** `JsSettings::heap_limit_bytes` (default 64 MiB, clamped to at least 8 MiB) is set
  in `RuntimeOptions.create_params` with a near-heap-limit callback that stops the job; an allocating
  PATCH answers 422 `js_heap_limit` and the node survives; script goals fail with `js_heap_limit`;
  precedence is host fault > timeout > heap limit > depth limit > script error.
- **Disconnect cancellation:** a drop guard cancels queued or running PATCH jobs when the client
  connection closes (`h1_allow_half_closed(false)` on the HTTP server); queued jobs never start,
  running scripts terminate promptly and the worker is freed; writes before the stop stay.
- **Bounded queue:** a full `queue_capacity` queue refuses new PATCHes immediately with 503
  `js_busy`; non-full queues still wait with queue time excluded from timeout; script goals wait for
  room and never fail for a full queue.
- **Docs, smoke and regression:** `Readme.md`, `docs/js-ops.md`, `deploy/rs3.service` and
  `scripts/ci-smoke.sh` updated; existing JS ops, limits, script goals/replay, cluster and ACP
  behaviour unchanged.

**Requirements:** 6/6 v1 requirements checked off.

**Closeout:** Automated verification passed (`quality.sh quick`, tests and mutation checks). No
human UAT pending.

---

## v0.3 M007 git-backed coding goals (Shipped: 2027-01-01)

**Delivered:** A passing coding goal commits its files to a deterministic read-only git repository in
rs3's replicated store and serves it over HTTP for `git clone`, with journaled intent/result records,
conflict handling, cluster replication/failover/sealing and smoke/docs coverage.

**Phases completed:** 5 phases (7–11), 17 requirements.

**Key accomplishments:**
- **Deterministic git writer:** `src/git.rs` builds blobs, trees and a root commit with fixed
  author/committer `rs3 <rs3@localhost> 0 +0000` and epoch 0, using pure-Rust SHA-1 and zlib; the
  same goal on two fresh nodes yields the same commit id and object bytes.
- **Replicated repository store:** repository objects and refs live in redb tables included in the
  Raft snapshot image, and `Command::CommitRepo` writes objects and sets `refs/heads/main`
  idempotently, refusing a conflicting ref.
- **Journaled external action:** coding goals record `CommitIntent` then `CommitResult` around the
  action and `CodeEnd`; `GET /goals/{id}` reports `commit` and `repository` only after the result,
  and a conflicting ref ends `failed` with `commit_conflict`. Crashes after intent or after action
  resume byte-identically with one commit.
- **Read-only dumb HTTP:** `GET /git/goal-{id}/info/refs`, `/HEAD` and `/objects/{xx}/{yyyy...}`
  serve the repository behind the cluster read barrier; writes answer 405, unknown repositories and
  unsafe paths 404, and real `git clone` works through every node, after restart, failover and
  sealing.
- **Safety and delivery:** unsafe file names (empty, absolute, `..`, `.git`) are rejected as rule
  violations and fed back; `tests/git.rs`, cluster failover tests, `scripts/ci-smoke.sh` clone checks,
  `Readme.md` and `docs/distributed-design.md` step 8 cover the feature.

**Requirements:** 17/17 v1 requirements checked off.

**Closeout:** Automated verification passed (`quality.sh quick`, CI required checks, git and cluster
tests). No human UAT pending.

---

## v0.2 rs3 toolchain modernization (Shipped: 2026-10-21)

**Delivered:** rs3 moved from Rust 1.56 / edition 2018 on git and beta dependencies to Rust 1.99.1 / edition 2024 on released crates only. Every HTTP route and the JS-executes-against-the-store behaviour still work. It gained JSON errors, hard limits for runaway scripts, an x86_64 CI gate and native deployment with an example hardened systemd unit.

**Phases completed:** 6 phases, 16 plans, 42 tasks

**Key accomplishments:**
- **Toolchain and dependencies:** Rust 1.99.1 / edition 2024 with only released crates (deno_core 0.412, actix-web 4.17, papaya 0.2.5, config 0.15 + dotenvy). The crate is a `lib.rs` plus a thin `main.rs`, and startup errors exit 1 instead of panicking.
- **Injected state:** one `AppState { store, Arc<Settings> }`, built once in `main` and shared through `web::Data` and per-job `OpState`. There is no global store left, and every test builds its own state and config in code.
- **HTTP errors:** a JSON error contract replaces the panics.
  - A missing key answers 404 `not_found`.
  - A bad insert answers 400 `malformed_json` or 422 `invalid_input` and writes nothing.
  - A script failure answers 422 `js_error`, and a host fault 500 `internal`.
  - `/list` is sorted by key and escaped with serde_json.
- **JS engine:** five `#[op2]` ops (`Deno.core.ops.op_rs3_*`) in one `extension!`, running on a bounded `rs3-js-*` pool off the actix workers with a reentrant nested PATCH. The four MSc samples run as fixtures.
- **JS limits:** runaway scripts are stopped.
  - The depth limit (default 4) answers 422 `js_depth_limit` with the key chain.
  - The timeout (5000 ms, per-worker watchdog) answers 504 `js_timeout`.
  - Other requests keep being answered meanwhile, as proven by the release smoke on the protected V8 platform.
- **CI, deployment and docs:**
  - CI: one x86_64 `ubuntu-26.04` job running the guards, fmt, clippy `-D warnings`, 216 tests, the release build and the release smoke. It is green remotely with 0 annotations.
  - Deployment: Docker replaced by `cargo build --release --locked` and `deploy/rs3.service` (exposure 1.5).
  - Docs: `Readme.md` rewritten and replayed byte for byte against the release binary (130 checks), under the MIT license.

**Stats:**
- Git range: `97b29ed` (chore: add project config) → `7bee227` (docs: audit milestone v0.2), 261 commits on top of `main`'s merge base `0807b95`
- Outside `.planning`: 58 files changed, 9,230 insertions(+), 3,310 deletions(-)
- About 5,600 lines of Rust in 13 files under `src/`, with 216 tests
- Timeline: 2026-10-20 → 2026-10-21 (2 days)

**Closeout:** `override_closeout`. Not all phases are verified: phases 02 and 06 are `human_needed`, and every automated must-have of both is met (02 20/20, 06 42/43).

Known verification overrides: 4 newly acknowledged, 0 carried forward from a prior close (see STATE.md Deferred Items).
- uat_gaps: 02-UAT.md (items 2–3, the live dotenv-file checks) and 06-UAT.md (items 1–7):
  - the real-server unit run;
  - x86_64 PKU under seccomp;
  - the sudo update and troubleshooting commands;
  - the `MemoryMax=` sizing wording;
  - README readability;
  - remote CI on the final HEAD;
  - the judgment-tier prohibitions.
- verification_gaps: 02-VERIFICATION.md and 06-VERIFICATION.md, both `human_needed`.

**Requirements:** 47/47 v1 requirements checked off. The audit counts 46 satisfied and 1 partial: DEPL-03, whose root-only unit behaviour awaits a real server. See `milestones/v0.2-REQUIREMENTS.md` (Outcomes) and `milestones/v0.2-MILESTONE-AUDIT.md`.

**Archives:** `milestones/v0.2-ROADMAP.md`, `milestones/v0.2-REQUIREMENTS.md`, `milestones/v0.2-MILESTONE-AUDIT.md`, `milestones/v0.2-phases/`

---
