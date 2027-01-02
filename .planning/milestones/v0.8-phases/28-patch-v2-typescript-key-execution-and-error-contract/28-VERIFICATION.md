---
phase: 28-patch-v2-typescript-key-execution-and-error-contract
verified: 2027-01-02T05:45:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 28: `PATCH /v2/typescript/{key}` execution and error contract — Verification Report

**Phase Goal:** Clients can compile and run stored TypeScript over `PATCH /v2/typescript/{key}` with `typescript_error` diagnostics, existing JS PATCH limits and cluster semantics, and bearer-token protection.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `PATCH /v2/typescript/{key}` reads behind the read barrier, answers 404 `not_found` for a missing key, 422 JSON `typescript_error` with `<file>:<line>:<column> TS<code>: <text>` diagnostics before any JS job or write, and 200 `{"key","result"}` by running the emitted JavaScript through the existing PATCH path | ✓ VERIFIED | `src/http/v2.rs::patch_typescript_key` and `diagnostics_message`; `src/http/v2.rs::v2_typescript_patch_reports_result_diagnostics_and_missing_keys`; `tests/typescript.rs::type_and_syntax_diagnostics_answer_typescript_error_and_store_nothing` checks the exact message, multiple diagnostics and that the refused script did not run |
| 2 | The script sees the five store ops, `rs3` facade and `console`, has no new sandbox capabilities, and keeps Promise/async, cancellation, `js_error`, `js_depth_limit`, `js_heap_limit`, `js_timeout`, `js_busy`, key-chain depth counting and cluster read-barrier/Raft semantics, including after a leader kill | ✓ VERIFIED | `src/http/v2.rs::patch_typescript_key` reuses `run_patch`; `tests/typescript.rs::runtime_errors_missing_keys_and_promises_match_javascript_patch` and `typescript_depth_limit_counts_the_key_chain_as_javascript_patch_does`; `tests/cluster.rs::a_typescript_write_on_a_cluster_replicates_and_survives_a_leader_kill` |
| 3 | The route inherits bearer-token auth and request logging, refusal leaks no source or token, and `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `tests/auth.rs::every_route_requires_the_bearer_token_and_refused_writes_do_nothing` covers `PATCH /v2/typescript/probe`; route registered under the same middleware as `/v2`; mutation testing on `src/http/v2.rs` (4 caught) and `src/http/error.rs` (3 caught) |

**Score:** 3/3 truths verified
