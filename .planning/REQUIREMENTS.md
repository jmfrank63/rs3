# Requirements: rs3

**Defined:** 2027-01-02
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M014 it adds a deterministic replicated git history of the key/value store served read-only at `/git/store`.

## v1 Requirements

Requirements for milestone v1.0 (M014: Git-backed store history), from the brief
`.planning/gsd2/M-git-backed-store.md`. Each maps to exactly one roadmap phase.

### Store commits

- [x] **STR-01**: Every successful durable key/value write (`Command::Put` that writes at least one pair or `Command::Remove`) updates the redb `kv` table and appends one commit to repository `store` in the same transaction; the commit tree holds one file per key, named by the percent-encoded key bytes (letters, digits, `-` and `_` literal, other bytes `%XX` uppercase hex, empty key `%`), with the raw value bytes as content, sorted by file name, fixed author/committer `rs3 <rs3@localhost> 0 +0000` and fixed message, a root commit first and the previous head as parent later, unchanged value blobs reused; failed, refused or empty writes add no commit; the in-memory store is unchanged and has no repository

### Replication and serving

- [x] **STR-02**: The store history replicates through Raft with the store, every node produces the same head id and object bytes for the same write sequence, and the history survives `kill -9` restart with `STORAGE.PATH`, a Raft snapshot install/catch-up, leader-kill failover and sealing; a write that answers 503 adds no commit
- [x] **STR-03**: The existing read-only `/git/{repo}` routes serve repository `store`: `info/refs`, `HEAD` and loose object paths work, a real `git clone http://<host>:<port>/git/store` checks out one file per current key with exact value bytes and shows the full linear history, reads wait for the read barrier, writes answer 405, unknown/unsafe paths answer 404, `AUTH.TOKEN` protects the route with 401/`WWW-Authenticate: Bearer`, and no `STORAGE.PATH` answers 503 `goals_unavailable`

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` documents the `store` repository, `/git/store`, the percent-encoded per-key file naming and raw value content, deterministic commits and identity, parent chain, one commit per successful write, no-op empty/failed writes, a `git clone` example, read-only/auth/`STORAGE.PATH` rules and limits; `docs/distributed-design.md` records the git-backed store history decision and bounds
- [x] **REG-01**: Existing v0 and `/v2` routes, JavaScript and TypeScript PATCH, JS ops/limits, snapshots, goal git repositories, generation, script and coding goals, replay, sessions, cluster sealing, ACP and auth keep their exact behaviour; `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store

## Out of Scope

Explicitly excluded from M014. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Replacing redb or the journal as the live store | The store stays in memory with the redb `kv` table as durable storage; git is the replicated history |
| Pruning or garbage-collecting old commits and objects | Keeps the full history cloneable; limits are documented |
| Branches, tags or moving refs other than `refs/heads/main` | The repository is a linear history |
| Smart HTTP upload-pack or git push | The existing dumb HTTP route is read-only |
| Changing goal repository layout or `/git/goal-{id}` behaviour | Backwards compatibility |
| Changing legacy, `/v2` or script/goal semantics | The git history is additive |
| Configurable repository name or file naming scheme | Fixed `store` repository and percent-encoded file names keep commit ids deterministic and keys safe |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| STR-01 | Phase 33 | Complete |
| STR-02 | Phase 34 | Complete |
| STR-03 | Phase 34 | Complete |
| DOCS-01 | Phase 35 | Complete |
| REG-01 | Phase 35 | Complete |

**Coverage:**
- v1 requirements: 5 total
- Mapped to phases: 5
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-02*
*Last updated: 2027-01-02 after completing milestone v1.0 M014*
