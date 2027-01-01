---
phase: 14-fail-fast-bounded-queue-and-js-busy
verified: 2027-01-01T13:05:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 14: Fail-fast bounded queue and `js_busy` — Verification Report

**Phase Goal:** A full JS queue answers 503 `js_busy` immediately instead of making callers wait, while a non-full queue and script goals keep working.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | With one worker and queue capacity 1 both occupied, a new PATCH answers 503 `{"error":"js_busy","message":"the JS job queue is full"}` promptly, runs no script and writes nothing; the queued job runs after the worker frees | ✓ VERIFIED | `src/http/mod.rs::full_queue_answers_503_js_busy_immediately`; `src/js/executor.rs::full_queue_answers_busy_and_a_waiter_is_admitted` |
| 2 | A PATCH that fits in the queue still waits and runs, with queue time excluded from its 5000 ms timeout | ✓ VERIFIED | Existing `src/http/mod.rs::timeout_queued_patch_runs_once_the_worker_frees_up`; `full_queue_answers_busy_and_a_waiter_is_admitted` |
| 3 | A script goal created while the queue is full does not fail and runs once the queue has room | ✓ VERIFIED | `src/goals.rs::a_script_goal_waits_for_room_when_the_js_queue_is_full` |

**Score:** 3/3 truths verified
