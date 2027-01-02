---
phase: 27-typescript-compilation-through-the-embedded-checker
verified: 2027-01-02T05:45:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 27: TypeScript compilation through the embedded checker — Verification Report

**Phase Goal:** The embedded tsc-rs checker compiles one stored TypeScript PATCH script under strict ES2022 with script globals for `console` and the typed `rs3` facade, refusing execution on any diagnostic.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Compiling one source reuses the held wasmtime checker, `CHECKER.RECYCLE_AFTER`, `CHECKER.PATH`, `CHECKER.CACHE`, `stats()` and the existing trap handling; clean sources emit JavaScript and any diagnostic returns sorted diagnostics without running anything | ✓ VERIFIED | `src/checker.rs::compile` and `check_project`; `src/http/v2.rs::v2_typescript_patch_reports_result_diagnostics_and_missing_keys`; `tests/typescript.rs::type_and_syntax_diagnostics_answer_typescript_error_and_store_nothing` and `a_typescript_script_compiles_and_runs_with_the_typed_facade_and_store_ops` |
| 2 | Script compilation uses only the `console` and typed `rs3` facade declarations, keeps `test`/`expect`/`assert` out of PATCH scripts, keeps coding-goal `check` unchanged, and maps a checker host fault to 500 `internal` without leaking host details | ✓ VERIFIED | `checker/script-globals.d.ts`; `tests/typescript.rs::type_and_syntax_diagnostics_answer_typescript_error_and_store_nothing` covers a guest helper as TS2304; `src/checker.rs::a_non_typescript_or_reserved_path_is_refused` covers both globals paths and coding-goal tests stay green |
| 3 | `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Local quick gate passed (guards, fmt, clippy, tests, ≥90% line coverage, CRAP ≤15); mutation testing on `src/checker.rs` caught all viable mutants (13 caught, 2 unviable) |

**Score:** 3/3 truths verified
