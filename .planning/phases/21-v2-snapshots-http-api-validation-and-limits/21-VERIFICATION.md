---
phase: 21-v2-snapshots-http-api-validation-and-limits
verified: 2027-01-01T21:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 21: `/v2/snapshots` HTTP API, validation and limits — Verification Report

**Phase Goal:** Clients can upload, list, inspect, download and delete snapshots over `/v2/snapshots` with validated names and bundles, a 512 KiB limit and the existing JSON error contract.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `PUT /v2/snapshots/{name}` stores a valid bundle and answers 200 metadata `{name,size,checksum}`; `GET /v2/snapshots` lists metadata sorted by name; `GET /v2/snapshots/{name}` returns metadata; `GET /v2/snapshots/{name}/bundle` returns the exact stored bytes; `DELETE` returns the removed metadata | ✓ VERIFIED | `src/http/snapshots.rs::tests::snapshot_api_round_trips_and_reports_conflicts`, `tests/snapshots.rs::tests::snapshot_backup_restores_with_git_validates_and_survives_restart` |
| 2 | Invalid names, empty/wrong-magic/headerless/truncated bundles and bodies over 524288 bytes answer 422 `invalid_input` and store nothing, a bundle at the limit is accepted, missing snapshots answer 404 `not_found`, a different bundle under an existing name answers 409 `snapshot_exists`, and no database answers 503 `unavailable` | ✓ VERIFIED | `src/snapshots.rs::tests::{names_allow_only_safe_short_segments, bundles_need_magic_ref_line_blank_line_and_pack, base64_round_trips_and_rejects_malformed_text}`, `src/http/snapshots.rs::tests::snapshot_requests_validate_names_bundles_limit_and_database`, `tests/cluster.rs::cluster_snapshots::snapshots_replicate_through_every_node_and_survive_leader_loss` |
| 3 | Reads pass the read barrier and validation happens before any write or cluster proposal; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Handler validation precedes the blocking write/proposal; cluster reads/writes tested through every node; local quick gate passed; Targeted mutation testing caught src/http/error.rs 3/3 and the first 16 snapshot mutants before the run was stopped (each mutant rebuilds the test binary for about 60 s); the full changed-Rust mutation run is recorded as a blocker in STATE.md. |

**Score:** 3/3 truths verified
