# Roadmap: rs3

## Milestones

- ✅ **v0.2 rs3 toolchain modernization**: Phases 1-6 (shipped 2026-10-21, override closeout with human UAT pending for phases 2 and 6). Archive: [milestones/v0.2-ROADMAP.md](milestones/v0.2-ROADMAP.md)
- ✅ **v0.3 M007 Git-backed coding goals**: Phases 7-11 (shipped 2027-01-01)
- ✅ **v0.4 M008 JS runtime hardening**: Phases 12-15 (shipped 2027-01-01)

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
