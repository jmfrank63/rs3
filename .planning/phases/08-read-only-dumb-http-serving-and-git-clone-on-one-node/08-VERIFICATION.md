---
phase: 08-read-only-dumb-http-serving-and-git-clone-on-one-node
verified: 2027-01-01T09:35:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 8: Read-only dumb HTTP serving and git clone on one node — Verification Report

**Phase Goal:** A standard `git clone` of a committed goal works over HTTP on one node through read-only dumb HTTP routes.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `info/refs`, `HEAD` and loose object routes answer as git expects | ✓ VERIFIED | `tests/git.rs` clone and route tests; `src/http/git.rs` unit tests |
| 2 | Real `git clone` checks out files with matching commit and clean tree | ✓ VERIFIED | `tests/git.rs::git_clone_checks_out_a_passing_goal_read_only` |
| 3 | Probes and unknown repositories answer 404; follower reads use a read barrier | ✓ VERIFIED | `tests/git.rs` 404 test; `src/http/git.rs` handler calls `read_barrier` |

**Score:** 3/3 truths verified
