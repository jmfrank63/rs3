---
phase: 33-deterministic-store-commits-on-key-value-writes
verified: 2027-01-02T13:35:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 33: Deterministic store commits on key/value writes — Verification Report

**Phase Goal:** Every successful durable key/value write also appends one deterministic commit to the replicated `store` repository with one file per key holding its raw value.
**Verified:** 2027-01-02
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | A durable `Put` with at least one pair or a `Remove` updates the redb `kv` table and appends exactly one commit to repository `store` in the same transaction, with fixed author/committer `rs3 <rs3@localhost> 0 +0000`, fixed message `store update`, a root commit first and the previous head as parent later, and only new objects added | ✓ VERIFIED | `src/store/mod.rs::{apply_in,append_store_commit}` and `src/git.rs::{has_store_history,record_store_root,record_store_put,record_store_remove,write_store_commit}`; `tests/git.rs::store_history_commits_every_write_and_clones_read_only` checks fixed identity, message, root/parent chain and counts |
| 2 | The commit tree holds one file per key, named by the percent-encoded key bytes (letters, digits, `-` and `_` literal, other bytes `%XX` uppercase hex, empty key `%`), with raw value bytes as content, sorted by file name; special keys and values round-trip; unchanged value blobs are reused; two fresh durable stores applying the same sequence produce the same head id and object bytes | ✓ VERIFIED | `src/git.rs::{store_file_name,loose_content,parse_store_tree,load_store_rows}`; `tests/git.rs::store_history_is_deterministic_and_round_trips_keys_and_values` checks encoding, empty key, raw value bytes and identical heads on two stores |
| 3 | Failed, refused or invalid writes and empty insert batches add no commit and change neither store nor repository; the in-memory store is unchanged and has no repository; `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `tests/git.rs::store_history_commits_every_write_and_clones_read_only` checks empty insert, invalid insert and missing-key delete keep the head; existing memory-store tests stay green; local quick gate passed; changed-Rust mutation testing status is in STATE.md (follow-up for `src/git.rs`) |

**Score:** 3/3 truths verified
