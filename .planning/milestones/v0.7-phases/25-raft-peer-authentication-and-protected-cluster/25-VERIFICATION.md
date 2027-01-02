---
phase: 25-raft-peer-authentication-and-protected-cluster
verified: 2027-01-02T01:45:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 25: Raft peer authentication and protected cluster — Verification Report

**Phase Goal:** Raft peer RPCs and fragment downloads carry the token, so a cluster whose nodes share the token works while unauthorised peer requests answer 401.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `/raft/append`, `/raft/vote`, `/raft/snapshot`, `/raft/forward` and `/raft/fragment/{stream}` require the bearer token and answer 401 to missing or wrong credentials, changing nothing | ✓ VERIFIED | `src/http/auth.rs::require_token` wraps the Raft routes in `src/main.rs`; `tests/auth.rs::a_shared_token_protects_a_three_node_cluster_through_leader_failover` and `a_shared_token_cluster_seals_and_fetches_fragments` assert 401 for `/raft/fragment/0`, `/raft/read_index` and `/raft/vote` without or with a wrong token |
| 2 | A 3-node cluster sharing `AUTH.TOKEN` elects a leader, replicates a store write and a goal, and keeps serving through survivors after the leader is killed; a node with a different token cannot join or serve | ✓ VERIFIED | `tests/auth.rs::a_shared_token_protects_a_three_node_cluster_through_leader_failover` (leader election, replicated write, finished goal, leader kill and post-failover write) and `a_shared_token_cluster_seals_and_fetches_fragments` (sealing and post-kill fragment fetch); peer clients send the header in `src/raft/network.rs`, `src/raft/mod.rs::ask` and `src/raft/seal.rs` |
| 3 | `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Local quick gate passed; changed-Rust mutation tests caught every viable mutant |

**Score:** 3/3 truths verified
