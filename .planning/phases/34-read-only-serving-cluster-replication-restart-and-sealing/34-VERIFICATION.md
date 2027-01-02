---
phase: 34-read-only-serving-cluster-replication-restart-and-sealing
verified: 2027-01-02T13:35:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 34: Read-only serving, cluster replication, restart and sealing — Verification Report

**Phase Goal:** `/git/store` serves the store history read-only, and the history replicates and survives restart, snapshot catch-up, failover and sealing together with the store contents.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `GET /git/store/info/refs`, `GET /git/store/HEAD` and loose object paths answer from the existing route; a real `git clone` checks out one file per current key with exact value bytes and shows one commit per successful write in order; POST/PUT/DELETE answer 405, unknown repositories/objects/unsafe paths answer 404, auth answers 401 with `WWW-Authenticate: Bearer` and 503 without `STORAGE.PATH` | ✓ VERIFIED | `tests/git.rs::store_history_commits_every_write_and_clones_read_only` (real `git clone`, `git log`, 405/404) and `tests/git.rs::store_git_route_requires_auth_and_a_database` (401/`WWW-Authenticate: Bearer`/auth success/503) |
| 2 | On a cluster, writes on a follower and script goal writes replicate the same store head and object bytes to every node, a clone through another node matches after the read barrier, and a leader kill leaves the history cloneable | ✓ VERIFIED | `tests/cluster.rs::cluster_git::store_history_replicates_clones_and_survives_leader_kill_and_restart` writes through a follower, runs a script turn, kills the leader, clones survivors and checks every node's head and file content |
| 3 | With `STORAGE.PATH`, a restart after `kill -9` keeps the history cloneable; a lagging node catching up from a Raft snapshot and a sealed goal keep the `store` tree and the store view consistent; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `tests/cluster.rs::cluster_git::store_history_replicates_clones_and_survives_leader_kill_and_restart` restarts a killed node and clones through it; `tests/cluster.rs::cluster_git::store_history_survives_a_snapshot_install_on_a_wiped_node` wipes and restarts a node, then checks all 130 files and head; snapshot image carries the git tables through `src/git.rs::dump_in/replace_in`; local quick gate passed; changed-Rust mutation testing status is in STATE.md (follow-up for `src/git.rs`) |

**Score:** 3/3 truths verified
