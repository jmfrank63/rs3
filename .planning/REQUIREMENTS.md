# Requirements: rs3

**Defined:** 2027-01-02
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M011 it adds an optional shared bearer-token access boundary across HTTP, Raft and the ACP client.

## v1 Requirements

Requirements for milestone v0.7 (M011: Bearer-token access boundary), from the brief
`.planning/gsd2/M-bearer-token-access.md`. Each maps to exactly one roadmap phase.

### Token configuration and HTTP boundary

- [x] **AUTH-01**: `AUTH.TOKEN` is an optional shared token read like the other dotted keys; unset keeps every existing behaviour unchanged, a set token must be 1–256 visible ASCII bytes or startup fails naming `AUTH.TOKEN`, and the token never appears in logs, `Debug`, error bodies or command lines
- [x] **AUTH-02**: With a token set, every HTTP route (legacy, `/v2`, snapshots, git, goals, sessions, ACP and Raft) requires `Authorization: Bearer <token>` and otherwise answers 401 JSON `unauthorized` with `WWW-Authenticate: Bearer` before any handler, write or JS job; the correct token keeps the exact existing behaviour

### Cluster and client

- [x] **AUTH-03**: Raft peer RPCs and fragment downloads send the bearer token, `/raft/*` requires it, and a cluster whose nodes share the token elects, replicates, snapshots, seals and fails over; missing or wrong tokens answer 401 and change nothing
- [x] **AUTH-04**: `rs3 acp` reads and validates `AUTH.TOKEN`, sends the bearer header on every node request, and works against a protected node or cluster; an invalid token fails startup and a missing or wrong one is refused with 401

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` documents `AUTH.TOKEN` sources, default off, validation, the `Authorization: Bearer` header, the 401 `unauthorized` JSON body and `WWW-Authenticate` header, cluster and ACP use and the plaintext-HTTP warning; `docs/distributed-design.md` records the access boundary
- [x] **REG-01**: With `AUTH.TOKEN` unset, existing v0 and `/v2` routes, JS ops/limits, snapshots, git goals, goals/replay, sessions, cluster sealing and ACP keep working unchanged, `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store

## Out of Scope

Explicitly excluded from M011. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| TLS or encryption | Separate work; the token travels over plaintext HTTP and needs a trusted network or proxy |
| Per-user accounts, roles or external identity providers | A single shared token is the minimal fleet precondition |
| Token rotation or multiple active tokens | Not needed for the first boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| Changing the store, snapshot, goal or cluster protocols | Only the access boundary is added |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| AUTH-01 | Phase 24 | Complete |
| AUTH-02 | Phase 24 | Complete |
| AUTH-03 | Phase 25 | Complete |
| AUTH-04 | Phase 26 | Complete |
| DOCS-01 | Phase 26 | Complete |
| REG-01 | Phase 26 | Complete |

**Coverage:**
- v1 requirements: 6 total
- Mapped to phases: 6
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-02*
*Last updated: 2027-01-02 after completing milestone v0.7 M011*
