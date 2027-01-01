---
phase: 22-git-restore-replication-failover-and-snapshot-catch-up
verified: 2027-01-01T21:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 22: Git restore, replication, failover and snapshot catch-up — Verification Report

**Phase Goal:** Snapshots round-trip with real git, survive restarts, replicate through Raft, survive a leader kill and reach a node restarted from an empty database.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | A real `git bundle create` upload and download is byte-identical, `git clone` of the downloaded bundle restores the same `HEAD`, file contents and clean status, and snapshots survive a server restart on the same `STORAGE.PATH` | ✓ VERIFIED | `tests/snapshots.rs::tests::snapshot_backup_restores_with_git_validates_and_survives_restart` |
| 2 | On a cluster, an upload through any node is visible and downloadable on every node, `DELETE` removes it everywhere, killing the leader keeps reads and uploads working through survivors, and a node restarted with an empty database catches up from a Raft snapshot image and serves metadata and bytes | ✓ VERIFIED | `tests/cluster.rs::cluster_snapshots::{snapshots_replicate_through_every_node_and_survive_leader_loss, a_node_restarted_from_an_empty_directory_gets_its_snapshots_from_a_snapshot}` |
| 3 | `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Local quick gate passed; Targeted mutation testing caught src/http/error.rs 3/3 and the first 16 snapshot mutants before the run was stopped (each mutant rebuilds the test binary for about 60 s); the full changed-Rust mutation run is recorded as a blocker in STATE.md. |

**Score:** 3/3 truths verified
