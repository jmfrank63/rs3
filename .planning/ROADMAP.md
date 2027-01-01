# Roadmap: rs3

## Milestones

- ✅ **v0.2 rs3 toolchain modernization**: Phases 1-6 (shipped 2026-10-21, override closeout with human UAT pending for phases 2 and 6). Archive: [milestones/v0.2-ROADMAP.md](milestones/v0.2-ROADMAP.md)
- ✅ **v0.3 M007 Git-backed coding goals**: Phases 7-11 (shipped 2027-01-01)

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
