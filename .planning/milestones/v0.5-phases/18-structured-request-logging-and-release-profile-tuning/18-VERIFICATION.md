---
phase: 18-structured-request-logging-and-release-profile-tuning
verified: 2027-01-01T17:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 18: Structured request logging and release profile tuning — Verification Report

**Phase Goal:** Every HTTP request writes one structured JSON log line to stderr, and the release profile uses thin LTO and strips symbols.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | A real server binary logs one parseable JSON line per request with `ts_ms`, `level`, `event`, `method`, `path`, `status` and `duration_ms` for routes, without bodies, headers or query strings; stdout stays banner-only and ACP stdout stays protocol-only | ✓ VERIFIED | `src/http/log.rs::request_log` wrapped in `src/main.rs`; `tests/ops.rs::a_request_writes_a_parseable_json_log_line_without_query`, `a_slow_request_logs_its_measured_duration` |
| 2 | Concurrent and error requests log intact JSON lines while existing error lines remain | ✓ VERIFIED | `tests/ops.rs` checks both `200` and `404` lines parse as JSON with expected fields; stderr writes use one locked `eprintln!` line; existing `error:` lines unchanged |
| 3 | `Cargo.toml` sets `lto = "thin"` and `strip = true`, `Cargo.lock` is unchanged, and the locked release build plus `scripts/ci-smoke.sh` pass | ✓ VERIFIED | `Cargo.toml` `[profile.release]`; `git diff` shows no `Cargo.lock` change; CI required check `real-model tests, release smoke (x86_64)` passed on PR #37 |

**Score:** 3/3 truths verified
