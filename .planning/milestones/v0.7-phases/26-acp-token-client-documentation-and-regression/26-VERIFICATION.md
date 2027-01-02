---
phase: 26-acp-token-client-documentation-and-regression
verified: 2027-01-02T01:45:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 26: ACP token client, documentation and regression — Verification Report

**Phase Goal:** `rs3 acp` authenticates to protected nodes, docs cover the access boundary, and all existing behaviour stays unchanged when no token is configured.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `rs3 acp` reads and validates `AUTH.TOKEN`, sends `Authorization: Bearer <token>` on every node request, completes a session turn against a protected node, refuses with 401 on a wrong token and fails startup on an invalid token | ✓ VERIFIED | `src/acp.rs::run` and `Nodes::attempt`; `tests/auth.rs::the_acp_client_sends_the_token_and_fails_on_an_invalid_one` |
| 2 | `Readme.md` documents `AUTH.TOKEN`, the header, the 401 `unauthorized` body and `WWW-Authenticate` header, cluster and ACP use and the plaintext-HTTP warning; `docs/distributed-design.md` records the access boundary | ✓ VERIFIED | `Readme.md` Configuration, Authentication, Security note and systemd sections; `docs/distributed-design.md` Access boundary; `docs/agent-os-opportunities.md` caveat updated; `deploy/rs3.conf` note |
| 3 | Existing route, JS, snapshot, git, goal, session, cluster and ACP tests pass with the token unset; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | Full existing test suite green in the local quick gate and required CI checks; changed-Rust mutation tests caught every viable mutant |

**Score:** 3/3 truths verified
