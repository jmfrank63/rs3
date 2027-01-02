---
phase: 30-typescript-script-goal-creation-and-diagnostics
verified: 2027-01-02T09:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 30: TypeScript script-goal creation and diagnostics — Verification Report

**Phase Goal:** Clients can create a durable script goal from a stored TypeScript value through `POST /goals` with the same diagnostics and read-barrier rules as `PATCH /v2/typescript/{key}`.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `POST /goals` accepts `{"priority":<i64>,"typescript":"<key>"}` beside the existing bodies, rejects malformed bodies with 422 `invalid_input`, reads the stored value behind the read barrier, and answers 404 `not_found` for a missing key without creating a goal | ✓ VERIFIED | `src/http/goals.rs::{NewGoal,TypeScriptGoal,create,create_typescript,create_script_goal}`; `src/http/goals.rs::a_missing_typescript_key_is_404_and_creates_no_goal`; `src/http/goals.rs::typescript_bodies_that_do_not_fit_are_rejected` |
| 2 | A clean TypeScript value compiles with the embedded tsc-rs checker under the same strict ES2022 script and globals as `PATCH /v2/typescript/{key}`, answers 201 `{"id":n}`, and pins the emitted JavaScript in the goal start record; changing the key after creation changes nothing | ✓ VERIFIED | `src/http/mod.rs::compile_typescript` is shared by `src/http/v2.rs::patch_typescript_key` and `create_typescript`; `src/http/goals.rs::a_typescript_script_goal_compiles_runs_and_writes`; `src/http/goals.rs::changing_or_deleting_the_typescript_key_after_creation_changes_nothing` |
| 3 | Type or syntax diagnostics answer 422 JSON `typescript_error` with the same deterministic message as the PATCH route before any goal, JS job or write; a checker host fault answers 500 `internal`; the route inherits bearer-token auth and request logging; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `src/http/goals.rs::typescript_diagnostics_match_the_patch_route_and_create_nothing`; `tests/typescript.rs::a_broken_checker_module_answers_500_internal_for_patch_and_goal`; `tests/auth.rs::every_route_requires_the_bearer_token_and_refused_writes_do_nothing`; local quick gate; changed-Rust mutation run caught 17/17 mutants |

**Score:** 3/3 truths verified
