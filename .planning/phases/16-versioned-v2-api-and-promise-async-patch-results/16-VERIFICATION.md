---
phase: 16-versioned-v2-api-and-promise-async-patch-results
verified: 2027-01-01T17:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 16: Versioned `/v2` API and Promise/async PATCH results — Verification Report

**Phase Goal:** Clients can use a `/v2` store API that returns plain JSON containers, and PATCH awaits a returned Promise or `async` result under the existing job limits.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `GET /v2/`, `/v2/ip`, `/v2/list`, `/v2/key/{key}`, `POST /v2/insert`, `DELETE` and `PATCH /v2/key/{key}` return plain JSON objects/arrays, reuse legacy validation/errors, cluster proposals and the read barrier, and legacy bodies stay unchanged | ✓ VERIFIED | `src/http/v2.rs::v2_round_trip_returns_plain_json_containers`, `v2_index_ip_and_empty_list_are_plain_json`, `v2_patch_returns_a_plain_result_object`, `v2_errors_match_the_legacy_contract`, `v2_write_through_a_follower_is_visible_on_every_node`; existing legacy HTTP tests unchanged and passing |
| 2 | PATCH (legacy and `/v2`) resolves Promise/`async`/chained results to their stringified value; `.then` ops write once and replay for script goals | ✓ VERIFIED | `src/js/runtime.rs::promises_and_async_functions_resolve_to_their_value`, `a_promise_callback_can_write_to_the_store`; `src/http/mod.rs::patch_resolves_promises_and_async_functions`; `tests/scripts.rs::a_script_goal_can_use_the_rs3_facade_and_promises` |
| 3 | Rejections and never-settling promises answer 422 `js_error` promptly; timeout, heap limit, depth limit, host fault and disconnect cancellation keep their precedence | ✓ VERIFIED | `src/js/runtime.rs::rejected_and_unsettled_promises_are_script_errors`; `src/http/mod.rs::patch_rejected_and_unsettled_promises_are_422_js_error`, `pending_promise_infinite_microtasks_is_still_504` plus existing timeout/heap/depth/cancel tests; `scripts/quality.sh quick` passed and changed-Rust mutants were tested |

**Score:** 3/3 truths verified
