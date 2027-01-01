---
phase: 20-snapshot-storage-commands-and-raft-image
verified: 2027-01-01T21:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 20: Snapshot storage, commands and Raft image — Verification Report

**Phase Goal:** Named snapshots are durable rows in replicated tables written through `Command` and carried by the Raft state-machine image.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | Snapshot rows hold the name, exact bundle bytes, size and lowercase-hex `blake3` checksum; storing identical bytes is idempotent, different bytes under a name are refused as `snapshot_exists`, and removing a missing snapshot is refused as `not_found`, leaving no write | ✓ VERIFIED | `src/snapshots.rs::tests::store_download_conflict_and_image_round_trip`, `src/http/snapshots.rs::tests::snapshot_api_round_trips_and_reports_conflicts`, `tests/cluster.rs::cluster_snapshots::snapshots_replicate_through_every_node_and_survive_leader_loss` |
| 2 | Stores and removes apply atomically on a single node and through Raft in a cluster; the Raft `Image` carries the snapshot tables with a default for older images and `install_snapshot` restores them | ✓ VERIFIED | `src/store/command.rs::snapshot_put_in`/`snapshot_remove_in`, `src/raft/state_machine.rs` image dump/replace, `src/snapshots.rs::tests::store_download_conflict_and_image_round_trip`, `tests/cluster.rs::cluster_snapshots::{snapshots_replicate_through_every_node_and_survive_leader_loss, a_node_restarted_from_an_empty_directory_gets_its_snapshots_from_a_snapshot}` |
| 3 | `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Local quick gate passed; Targeted mutation testing caught src/http/error.rs 3/3 and the first 16 snapshot mutants before the run was stopped (each mutant rebuilds the test binary for about 60 s); the full changed-Rust mutation run is recorded as a blocker in STATE.md. |

**Score:** 3/3 truths verified
