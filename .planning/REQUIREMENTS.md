# Requirements: rs3

**Defined:** 2027-01-02
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M013 it adds TypeScript script goals compiled once at creation with the embedded tsc-rs checker and run as durable JavaScript script goals with the same ops, facade, limits, replay and cluster semantics.

## v1 Requirements

Requirements for milestone v0.9 (M013: TypeScript execution for durable script goals), from the brief
`.planning/gsd2/M-typescript-goals.md`. Each maps to exactly one roadmap phase.

### TypeScript goal creation

- [x] **TSG-01**: `POST /goals` accepts `{"priority":<i64>,"typescript":"<key>"}` beside the existing bodies, reads the stored value behind the read barrier, answers 404 `not_found` for a missing key and 422 JSON `typescript_error` with the same deterministic diagnostics as `PATCH /v2/typescript/{key}` before any goal, JS job or write, maps a checker host fault to 500 `internal`, and on a clean compile answers 201 and pins the emitted JavaScript in `Record::ScriptStart`

### Durable execution

- [x] **TSG-02**: A valid TypeScript script goal runs the pinned emitted JavaScript on the existing JS pool with the same five store ops, `rs3` facade, `console`, logged time and random ops, limits, cancellation, restart replay, exactly-once writes, cluster replication, leader-kill failover and sealing as a JavaScript script goal; changing or deleting the key after creation changes nothing

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` documents the `typescript` goal body, its 404/422/401 answers, pinned JavaScript and shared script globals; `docs/js-ops.md` explains TypeScript script goals compile to JavaScript with the same ops, facade, limits and sandbox
- [x] **REG-01**: Existing v0 and `/v2` routes, JavaScript and TypeScript PATCH, JS ops/limits, snapshots, git repositories, generation, script and coding goals, replay, sessions, cluster sealing, ACP and auth keep their exact behaviour; `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store
- **FUT-01**: Store trait with a git-backed storage backend

## Out of Scope

Explicitly excluded from M013. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Imports, exports or ES modules in script goals | Script goals run one classic script; modules need a loader and path policy |
| Node APIs, `fetch`, filesystem or network access | The script sandbox has no such capabilities and keeps them off |
| Changing legacy or `/v2` JavaScript PATCH or TypeScript PATCH semantics | Backwards compatibility; the TypeScript goal body is additive |
| TypeScript in generation goals or coding-goal model replies | Generation goals produce tokens; coding goals keep their own checker contract |
| Recompiling on every worker attempt | The emitted JavaScript is pinned at creation for deterministic replay |
| Exposing checker configuration or custom tsconfig | Fixed strict ES2022 keeps checks deterministic; no new configuration surface |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| TSG-01 | Phase 30 | Complete |
| TSG-02 | Phase 31 | Complete |
| DOCS-01 | Phase 32 | Complete |
| REG-01 | Phase 32 | Complete |

**Coverage:**
- v1 requirements: 4 total
- Mapped to phases: 4
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-02*
*Last updated: 2027-01-02 after completing milestone v0.9 M013*
