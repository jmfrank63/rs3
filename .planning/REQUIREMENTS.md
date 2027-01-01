# Requirements: rs3

**Defined:** 2027-01-01
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M007 it adds durable git-backed coding goals.

## v1 Requirements

Requirements for milestone v0.3 (M007: git-backed coding goals), from the brief
`.planning/gsd2/M-git-backed-goals.md`. Each maps to exactly one roadmap phase.

### Commit and clone

- [x] **COMP-01**: A passing coding goal commits its final iteration files to `goal-{id}` before `CodeEnd`; other outcomes create no commit or repository
- [x] **COMP-02**: A commit id and object bytes depend only on the committed goal records, never the clock or node
- [x] **COMP-03**: `GET /goals/{id}` gains `commit` and `repository` for coding goals and changes nothing else

### Replicated store and HTTP serving

- [x] **STORE-01**: Repository objects and refs live in the replicated state machine and its snapshot image
- [x] **SERVE-01**: Read-only dumb HTTP routes serve `info/refs`, `HEAD` and loose objects, and answer probes as git expects
- [x] **SERVE-02**: A standard `git clone` of a passing goal checks out the files on one node
- [x] **SERVE-03**: Reads on a follower use a read barrier so a clone after `GET /goals/{id}` sees the commit
- [x] **SERVE-04**: The git route is read-only, rejects unknown repositories and unsafe paths, and answers `405` to writes

### External action

- [x] **ACT-01**: The goal stream records an intent before the repository action, pinning the repository name and commit id
- [x] **ACT-02**: The action is idempotent and the outcome is recorded before `CodeEnd`; fields become non-null only after the result
- [x] **ACT-03**: Restore or failover with an intent and no result never repeats a commit, stays resumable on storage failure, and fails with `commit_conflict` on a conflict

### Cluster, safety and delivery

- [x] **CLUST-01**: A commit replicates to every node, survives snapshot install and is part of catch-up
- [x] **CLUST-02**: A clone is identical through any node, after restart, failover and sealing
- [x] **SAFE-01**: Unsafe file names from the model are rejected as rule violations and fed back
- [x] **SMOKE-01**: `scripts/ci-smoke.sh` runs a passing coding goal and clones it on one and three nodes
- [x] **DOCS-01**: `Readme.md` and `docs/distributed-design.md` document git-backed goals and build step 8
- [x] **REG-01**: Text goals, script goals, sessions, ACP streaming and non-coding goals are unchanged

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-01**: A V8 heap limit so one allocating script cannot abort the node
- **JSHD-02**: Stop a script when the client disconnects
- **JSHD-03**: A bounded queue that answers `503` when full
- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-01**: Structured logging
- **OPS-02**: The `SERVER__HOST` alias
- **OPS-03**: Extra CI jobs
- **OPS-04**: Release profile tuning
- **APIV-01..03**: API evolution items

### VS Code access

- **FUT-02**: An extension that shows goals and sessions and starts coding goals

## Out of Scope

Explicitly excluded from M007. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Multi-commit history, branches, tags, pushes or any write protocol | The repository is read-only and has one root commit |
| Deleting or garbage-collecting repositories | Not needed for acceptance; defer |
| Authentication, TLS or private repositories | rs3 has no auth; separate operator concern |
| Changing the checker build, remote models, multi-file guests, tools beyond check and run | Out of the brief |
| Changing `.github/workflows/ci.yml` | Pinned by `scripts/ci-guards.sh` |
| Docker/libvirt nodes, growing membership, deleting `prototypes/iso-agents` | Out of the brief |
| JS runtime hardening, ops/API evolution, VS Code access | Proposals B and C |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| COMP-01 | Phase 7 | Complete |
| COMP-02 | Phase 7 | Complete |
| COMP-03 | Phase 7 | Complete |
| STORE-01 | Phase 7 | Complete |
| SERVE-01 | Phase 8 | Complete |
| SERVE-02 | Phase 8 | Complete |
| SERVE-03 | Phase 8 | Complete |
| ACT-01 | Phase 9 | Complete |
| ACT-02 | Phase 9 | Complete |
| ACT-03 | Phase 9 | Complete |
| CLUST-01 | Phase 10 | Complete |
| CLUST-02 | Phase 10 | Complete |
| SERVE-04 | Phase 10 | Complete |
| SAFE-01 | Phase 11 | Complete |
| SMOKE-01 | Phase 11 | Complete |
| DOCS-01 | Phase 11 | Complete |
| REG-01 | Phase 11 | Complete |

**Coverage:**
- v1 requirements: 17 total
- Mapped to phases: 17
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-01*
*Last updated: 2027-01-01 after initial definition*
