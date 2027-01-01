---
phase: 12-v8-heap-limit-and-js-heap-limit
verified: 2027-01-01T13:05:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 12: V8 heap limit and `js_heap_limit` — Verification Report

**Phase Goal:** Every script runtime is bounded by a V8 heap limit, so an allocating script stops with 422 `js_heap_limit` and the node survives.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | The default 64 MiB heap limit is set in code, clamped to at least 8 MiB, applied to top-level and nested runtimes; an allocating PATCH answers 422 `js_heap_limit` naming the limit in bytes, the process survives and the next PATCH works | ✓ VERIFIED | `src/js/executor.rs::heap_limit_is_clamped_to_the_minimum`, `heap_limit_stops_an_allocating_script_and_worker_serves_next_job`, `heap_limit_in_a_nested_runtime_stops_the_whole_job`; `src/http/mod.rs::heap_limit_is_422_js_heap_limit_and_server_keeps_serving`, `heap_limit_in_nested_patch_stops_the_whole_job`; `tests/scripts.rs::a_heap_exhausting_patch_is_422_and_the_node_survives` |
| 2 | Writes before the heap stop stay; a script goal that hits the heap limit fails with `js_heap_limit` and the next goal succeeds | ✓ VERIFIED | `src/http/mod.rs::heap_limit_is_422_js_heap_limit_and_server_keeps_serving` (marker kept); `src/goals.rs::a_script_that_exceeds_the_heap_limit_fails_with_js_heap_limit`; `src/journal.rs` code test |
| 3 | Precedence is host fault > timeout > heap limit > depth limit > script error | ✓ VERIFIED | `src/js/executor.rs::classify_precedence_with_heap_limit` plus existing classify precedence tests |

**Score:** 3/3 truths verified
