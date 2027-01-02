# Requirements: rs3

**Defined:** 2027-01-02
**Core Value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies — while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics. For M012 it adds TypeScript PATCH through the embedded tsc-rs checker with the same ops, facade, limits and cluster semantics as JavaScript PATCH.

## v1 Requirements

Requirements for milestone v0.8 (M012: TypeScript execution via tsc-rs), from the brief
`.planning/gsd2/M-typescript-execution.md`. Each maps to exactly one roadmap phase.

### TypeScript compilation

- [x] **TS-01**: The embedded tsc-rs checker compiles one stored TypeScript PATCH script under strict ES2022 with script globals for `console` and the typed `rs3` facade; clean sources emit JavaScript, any diagnostic refuses execution with sorted diagnostics, host faults stay internal, and the held checker, recycling, stats and coding-loop globals stay unchanged

### HTTP route and runtime

- [x] **TS-02**: `PATCH /v2/typescript/{key}` reads the stored value behind the read barrier, compiles it, answers 404 `not_found` for a missing key, 422 JSON `typescript_error` with `<file>:<line>:<column> TS<code>: <text>` diagnostics before any JS job or write, and 200 `{"key","result"}` by running the emitted JavaScript through the existing PATCH path; the route inherits bearer-token auth and request logging
- [x] **TS-03**: The compiled script has runtime parity with JavaScript PATCH: the five store ops, `rs3` facade and `console`, no new sandbox capabilities, Promise/async resolution, cancellation, `js_error`, `js_depth_limit`, `js_heap_limit`, `js_timeout` and `js_busy` behaviour and precedence, PATCH key-chain depth counting, cluster read barrier and Raft-replicated writes that survive a leader kill

### Documentation and regression

- [x] **DOCS-01**: `Readme.md` documents the route, strict ES2022 script rules, typed globals (`console` and the `rs3` facade), response shape and 404/422/401 errors including `typescript_error`; `docs/js-ops.md` explains TypeScript compilation to JavaScript with erased types and the same ops, facade, limits and sandbox
- [x] **REG-01**: Existing v0 and `/v2` routes, JavaScript PATCH, JS ops/limits, snapshots, git goals, goals/replay, sessions, cluster sealing, ACP and auth keep their exact behaviour; `scripts/quality.sh quick` passes and changed-Rust mutants are killed

## v2 Requirements

Deferred to a later milestone; tracked in `.planning/PROJECT.md` and the RS tracker.

### JS runtime hardening

- **JSHD-04**: A startup snapshot if it fits a later slice

### Operations and API evolution

- **OPS-03**: Extra CI jobs, blocked because `.github/workflows/ci.yml` is pinned and agent rules forbid editing it
- **FUT-02**: VS Code / LSP-style access to the store
- **FUT-01**: Store trait with a git-backed storage backend

## Out of Scope

Explicitly excluded from M012. Documented to prevent scope creep.

| Feature | Reason |
|---------|--------|
| Imports, exports or ES modules in PATCH scripts | PATCH runs one classic script; modules need a loader and path policy |
| Node APIs, `fetch`, filesystem or network access | The PATCH sandbox has no such capabilities and keeps them off |
| Changing legacy `/key/{key}` or `/v2/key/{key}` JavaScript PATCH semantics | Backwards compatibility; the TypeScript route is additive |
| TypeScript in script goals | Goals use their own coding loop and checker contract |
| Exposing checker configuration or custom tsconfig | Fixed strict ES2022 keeps checks deterministic; no new configuration surface |
| Type declarations for every raw `Deno.core` op or test globals | Script globals cover `console` and the `rs3` facade; raw ops stay available at run time |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards and the agent rules forbid editing it |

## Traceability

Which phases cover which requirements. Updated during roadmap creation.

| Requirement | Phase | Status |
|-------------|-------|--------|
| TS-01 | Phase 27 | Complete |
| TS-02 | Phase 28 | Complete |
| TS-03 | Phase 28 | Complete |
| DOCS-01 | Phase 29 | Complete |
| REG-01 | Phase 29 | Complete |

**Coverage:**
- v1 requirements: 5 total
- Mapped to phases: 5
- Unmapped: 0 ✓

---
*Requirements defined: 2027-01-02*
*Last updated: 2027-01-02 after completing milestone v0.8 M012*
