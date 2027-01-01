---
phase: 13-client-disconnect-cancellation-of-patch-jobs
verified: 2027-01-01T13:05:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 13: Client-disconnect cancellation of PATCH jobs — Verification Report

**Phase Goal:** A `PATCH /key/{key}` whose client connection closes stops promptly whether it is queued or running, with no further store writes.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | A raw TCP PATCH client disconnecting while a script runs frees the JS worker well before the 5000 ms timeout; a marker the script would write after its loop never appears | ✓ VERIFIED | `tests/scripts.rs::a_disconnected_patch_client_stops_the_script_and_frees_the_worker` (HTTP/1 half-closed disabled in `src/main.rs`); `src/http/mod.rs::dropping_a_patch_future_cancels_the_running_script_and_the_queued_one` |
| 2 | A PATCH disconnected while queued never runs; a queued job whose client stays connected still runs once the worker frees | ✓ VERIFIED | `src/js/executor.rs::dropping_a_queued_job_future_cancels_it_before_it_runs`; `src/http/mod.rs::dropping_a_patch_future_cancels_the_running_script_and_the_queued_one`; existing `timeout_queued_patch_runs_once_the_worker_frees_up` |
| 3 | Cancellation is not logged as timeout or script error, ops after cancellation touch nothing, script goals are unaffected, normal connections behave unchanged | ✓ VERIFIED | `JobState::cancelled` gates `stopped`/`quietly_stopped` and `live_ctx`; cancellation test checks no post-cancel writes; full existing goals/ACP tests pass |

**Score:** 3/3 truths verified
