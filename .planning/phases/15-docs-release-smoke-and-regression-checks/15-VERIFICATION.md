---
phase: 15-docs-release-smoke-and-regression-checks
verified: 2027-01-01T13:05:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 15: Docs, release smoke and regression checks — Verification Report

**Phase Goal:** Docs and the release smoke cover the new hardening behaviour and all existing behaviour is unchanged.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `scripts/ci-smoke.sh` runs a heap-exhausting PATCH, checks 422 `js_heap_limit`, and checks the release binary still answers afterwards | ✓ VERIFIED | Heap check section in `scripts/ci-smoke.sh` after the timeout block; `bash -n scripts/ci-smoke.sh` |
| 2 | `Readme.md` and `docs/js-ops.md` document the heap limit and `js_heap_limit`, disconnect cancellation and `js_busy`; stale "no heap limit yet"/"queue waits" statements removed; deployment sizing notes accurate | ✓ VERIFIED | `Readme.md` Errors, Limits, Deployment; `docs/js-ops.md` Errors, PATCH results, Runtime model, Sandbox and known limits; `deploy/rs3.service` comment |
| 3 | Existing JS ops/limits, script goals and replay, cluster and ACP tests pass, and `scripts/quality.sh quick` passes | ✓ VERIFIED | Full library test suite (all unit tests), `tests/scripts.rs`, `scripts/quality.sh quick` |

**Score:** 3/3 truths verified
