# Requirements: rs3

**Defined:** 2027-01-01
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M008 it hardens the JS runtime against misbehaving scripts and request bursts.

## v1 Requirements

Requirements for milestone v0.4 (M008: JS runtime hardening), from the brief
`.planning/gsd2/M-js-runtime-hardening.md`. Each maps to exactly one roadmap phase.

### Heap limit

- [x] **JSHD-01**: Every script runtime (top-level and nested) has a V8 heap limit (default 64 MiB, clamped to at least 8 MiB, set in code); a script that exceeds it stops with 422 `js_heap_limit` and the server process survives, script goals fail with `js_heap_limit`, and precedence is host fault > timeout > heap limit > depth limit > script error

### Client disconnect

- [x] **JSHD-02**: A client disconnect cancels its PATCH job whether queued (never starts) or running (scripts and nested runtimes stop promptly and the worker is freed); writes committed before the stop stay, cancellation is not logged as timeout or script error, and script goals are unaffected

### Bounded queue

- [x] **JSHD-03**: A full JS queue answers 503 `js_busy` immediately without running a script or writing, a non-full queue still waits and runs, queue time does not count toward timeout, and script goals never fail for a full queue

### Delivery and regression

- [x] **SMOKE-01**: `scripts/ci-smoke.sh` checks that a heap-exhausting PATCH answers 422 `js_heap_limit` and the server process survives and still answers
- [x] **DOCS-01**: `Readme.md` and `docs/js-ops.md` document the heap limit and `js_heap_limit`, disconnect cancellation and `js_busy`, and the deployment sizing notes stay accurate
- [x] **REG-01**: Existing seven ops, depth limit, timeout, script goals and replay, cluster PATCH/script goals, sessions and ACP streaming behave unchanged

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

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

Explicitly excluded from M008. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Startup snapshot (JSHD-04) | Deferred; not needed for the three hardening behaviours |
| Changing the JS engine, op set, config allowlist, routes or error codes beyond `js_heap_limit` and `js_busy` | Out of the brief |
| Rollback/transactions for writes made before a stop | There are no transactions and writes before a stop stay by contract |
| Changing `.github/workflows/ci.yml`, killing by process name, touching a running rs3 service | Pinned workflow and standing safety rules |
| Operations/API evolution and VS Code access | Proposals B and C |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| JSHD-01 | Phase 12 | Complete |
| JSHD-02 | Phase 13 | Complete |
| JSHD-03 | Phase 14 | Complete |
| SMOKE-01 | Phase 15 | Complete |
| DOCS-01 | Phase 15 | Complete |
| REG-01 | Phase 15 | Complete |

**Coverage:**
- v1 requirements: 6 total
- Mapped to phases: 6
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-01*
*Last updated: 2027-01-01 after initial definition*
