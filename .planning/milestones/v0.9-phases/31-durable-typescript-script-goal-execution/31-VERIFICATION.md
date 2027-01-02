---
phase: 31-durable-typescript-script-goal-execution
verified: 2027-01-02T09:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 31: Durable TypeScript script-goal execution — Verification Report

**Phase Goal:** A TypeScript script goal runs and survives exactly like a JavaScript script goal.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | The pinned emitted JavaScript runs on the existing JS pool with the same five store ops, `rs3` facade, `console`, logged time and random ops, Promise/async completion, depth/heap/timeout limits, queue and cancellation behaviour as a JavaScript script goal | ✓ VERIFIED | `create_typescript` passes the emitted JavaScript to `Goals::create_script`, so execution uses `Goals::run_script`, the op log, replay, `JsExecutor` limits and the existing sandbox; `src/http/goals.rs::a_typescript_script_goal_compiles_runs_and_writes`; existing script-goal tests in `src/goals.rs` and `tests/scripts.rs` stay green |
| 2 | With `STORAGE.PATH`, a TypeScript script goal survives `kill -9` and restart, applies each logged write once, and fails with `replay_diverged` when a logged op result changes; it reports `js_error`, `js_timeout` or `js_heap_limit` failures like script goals | ✓ VERIFIED | `tests/scripts.rs::a_typescript_script_goal_replays_across_a_restart_and_writes_once` kills and restarts the binary mid-run and checks each write once; `src/http/goals.rs::a_failing_typescript_script_goal_reports_js_error_and_no_output`; existing replay-diverged, timeout and heap tests cover the shared worker path |
| 3 | On a cluster a TypeScript script goal created on a follower replicates through Raft, survives a leader kill and sealing, and its status and output stay readable; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `tests/cluster.rs::a_typescript_script_goal_created_on_a_follower_survives_a_leader_kill`; existing cluster failover and sealing tests; local quick gate; changed-Rust mutation run caught 17/17 mutants |

**Score:** 3/3 truths verified
