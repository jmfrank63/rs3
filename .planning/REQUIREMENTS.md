# Requirements: rs3

**Defined:** 2027-01-01
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M010 it adds named workspace snapshots backed by git bundles in the replicated store, with validation, limits, Raft replication and clone restore.

## v1 Requirements

Requirements for milestone v0.6 (M010: Workspace snapshots and backup), from the brief
`.planning/gsd2/M-workspace-snapshots.md`. Each maps to exactly one roadmap phase.

### Snapshot storage

- [x] **SNAP-01**: Named snapshots live in replicated redb tables as data in `Command` (store and remove), hold the exact bundle bytes, size and lowercase-hex `blake3` checksum, store identical bytes idempotently, refuse different bytes as `snapshot_exists` and a missing removal as `not_found`, go through Raft when clustered, and are carried by the Raft state-machine `Image` and `install_snapshot`

### HTTP API and restore

- [x] **SNAP-02**: `/v2/snapshots` serves `PUT` (raw git bundle), sorted `GET` list, `GET` metadata, `GET .../bundle` exact bytes and `DELETE` metadata with read barrier, validates names, git bundle headers and the 512 KiB limit (422 `invalid_input`), answers 404 `not_found`, 409 `snapshot_exists` and 503 `unavailable` without a database, and validates before any write or proposal
- [x] **SNAP-03**: A real `git bundle create` upload/download round-trips byte-identically, `git clone` of the downloaded bundle restores the same `HEAD`, files and clean tree, and snapshots survive a server restart on the same `STORAGE.PATH`

### Cluster replication

- [x] **SNAP-04**: On a cluster, an upload through any node is visible and downloadable on every node behind the read barrier, survives a leader kill with uploads possible through survivors, and reaches a node restarted from an empty database directory via a Raft snapshot image

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` documents the snapshot routes, name/bundle rules, 512 KiB limit, metadata and errors and a backup/restore example; `docs/distributed-design.md` records snapshots as full replicated copies carried by Raft images
- [x] **REG-01**: Existing v0 and `/v2` store routes, JS ops/limits, git goal repositories, goals/replay, sessions, cluster and ACP keep working, `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store

## Out of Scope

Explicitly excluded from M010. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| TLS, authentication or new server dependencies | Not in this milestone |
| Filesystem or disk snapshots, or restoring files directly onto the server disk | Git bundles are the backup unit; restore is a client-side `git clone` |
| Arbitrary non-bundle blob upload | Snapshots are validated git bundles |
| Git push or write access under `/git` | The git route stays read-only |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |
| Changing the v2 store API, JS op set, goal kinds, cluster protocol or ACP | Out of scope of the brief |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| SNAP-01 | Phase 20 | Complete |
| SNAP-02 | Phase 21 | Complete |
| SNAP-03 | Phase 22 | Complete |
| SNAP-04 | Phase 22 | Complete |
| DOCS-01 | Phase 23 | Complete |
| REG-01 | Phase 23 | Complete |

**Coverage:**
- v1 requirements: 6 total
- Mapped to phases: 6
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-01*
*Last updated: 2027-01-01 after initial definition*
