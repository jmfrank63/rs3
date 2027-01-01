# Requirements: rs3

**Defined:** 2027-01-01
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M009 it adds a versioned store API, Promise results, a JS facade, structured logs, safe config defaults and a tuned release profile.

## v1 Requirements

Requirements for milestone v0.5 (M009: API v2 and operations), from the brief
`.planning/gsd2/M-api-and-ops.md`. Each maps to exactly one roadmap phase.

### Versioned API and Promises

- [x] **APIV-01**: A `/v2` store API returns ordinary JSON objects and arrays (`GET /v2/`, `/v2/ip`, `/v2/list`, `/v2/key/{key}`, `POST /v2/insert`, `DELETE` and `PATCH /v2/key/{key}`), reuses validation/barriers/cluster proposals and keeps legacy route bodies byte-identical
- [x] **APIV-02**: `PATCH` (legacy and `/v2`) resolves a returned Promise or `async` result to its stringified value, reports a rejection as 422 `js_error`, fails a promise still pending after microtasks with 422 `js_error` without hanging, and keeps timeout, heap, depth, cancellation and replay behaviour

### Facade and configuration

- [x] **APIV-03**: Every runtime (top-level, nested, logged and unlogged) has a global `rs3` facade wrapping the five store ops (`get`, `delete`, `patch`, `list`, `insert`), supports plain-object inserts and quiet-stop empty results, and leaves `Deno.core.ops.op_rs3_*` unchanged

- [x] **OPS-02**: `SERVER__HOST` and `SERVER__PORT` are accepted environment aliases for the dotted keys, host/port default to `127.0.0.1:5000`, explicit values win, single-underscore names stay invalid, and invalid values or malformed dotenv remain errors

### Logging and release

- [x] **OPS-01**: Every HTTP request writes one compact JSON line to stderr with `ts_ms`, `level`, `event`, `method`, `path`, `status` and `duration_ms`, without bodies, headers or query strings, and stdout stays unchanged

- [x] **OPS-04**: `Cargo.toml` has a release profile with thin LTO and symbol stripping, `Cargo.lock` is unchanged, and the release binary builds with `--locked` and passes `scripts/ci-smoke.sh`

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` and `docs/js-ops.md` document `/v2`, the `rs3` facade, Promise/async results, `SERVER__HOST`/`SERVER__PORT` defaults, the JSON request log line and the release profile
- [x] **REG-01**: Legacy routes keep their exact responses except resolved Promise results, existing ops/limits/script goals/replay/cluster/sessions/ACP keep working, `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store
- **Workspace snapshots**: Git bundle upload, download and restore for backups, from the agent-OS memo (RS-28)

## Out of Scope

Explicitly excluded from M009. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |
| Startup snapshot (`JSHD-04`) | Deferred; riskier deno_core/V8 integration |
| VS Code access (`FUT-02`) | Not selected for this milestone |
| Changing legacy v0 response bodies | Backwards compatibility requirement |
| Authentication, TLS or new server dependencies | Not in this milestone |
| Changing the JS op set, limits, goal kinds, cluster protocol or ACP | Out of the scope of the brief |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| APIV-01 | Phase 16 | Complete |
| APIV-02 | Phase 16 | Complete |
| APIV-03 | Phase 17 | Complete |
| OPS-02 | Phase 17 | Complete |
| OPS-01 | Phase 18 | Complete |
| OPS-04 | Phase 18 | Complete |
| DOCS-01 | Phase 19 | Complete |
| REG-01 | Phase 19 | Complete |

**Coverage:**
- v1 requirements: 8 total
- Mapped to phases: 8
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-01*
*Last updated: 2027-01-01 after initial definition*
