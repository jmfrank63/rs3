---
gsd_state_version: "1.0"
milestone: v1.0
milestone_name: M014 Git-backed store history
status: Milestone v1.0 complete
last_updated: "2027-01-02T13:35:00.000Z"
last_activity: 2027-01-02
progress:
  total_phases: 3
  completed_phases: 3
  total_plans: 0
  completed_plans: 0
  percent: 100
---

# Project State

## Project Reference

See: .planning/PROJECT.md (updated 2027-01-02)

**Core value:** rs3 builds, tests and lints cleanly on current stable Rust (edition 2024) with only released dependencies, while every existing HTTP route and the JS-executes-against-the-store behaviour keep working with the same semantics.
**Current focus:** Milestone v1.0 M014 complete; next: `/gsd-new-milestone` for the following milestone.

## Current Position

Phase: Milestone v1.0 complete
Plan: —
Status: Awaiting next milestone
Last activity: 2027-01-02 — Milestone v1.0 completed (phases 33–35, 5 requirements)

## Performance Metrics

**Velocity:**
- Total plans completed: 11
- Average duration: -
- Total execution time: 0.0 hours

**By Phase:**

| Phase | Plans | Total | Avg/Plan |
|-------|-------|-------|----------|
| 1 | 3 | - | - |
| 5 | 3 | - | - |
| 3 | 3 | - | - |
| 4 | 2 | - | - |

**Recent Trend:**
- Last 5 plans: -
- Trend: -

*Updated after each plan completion*
**Per-Plan Metrics:**

| Plan | Duration | Tasks | Files |
|------|----------|-------|-------|
| Phase 02 P01 | 5 min | 2 tasks | 6 files |
| Phase 02 P02 | 5 min | 2 tasks | 3 files |
| Phase 02 P03 | 5 min | 3 tasks | 6 files |
| Phase 03 P01 | 9 min | 3 tasks | 10 files |
| Phase 03 P02 | 3 min | 3 tasks | 12 files |
| Phase 03 P03 | 6 min | 3 tasks | 8 files |
| Phase 04 P01 | 5 min | 2 tasks | 6 files |
| Phase 04 P02 | 2 min | 2 tasks | 2 files |
| Phase 05 P01 | 8 min | 3 tasks | 6 files |
| Phase 05 P02 | 11 min | 3 tasks | 13 files |
| Phase 05 P03 | 8 min | 3 tasks | 9 files |
| Phase 06 P01 | 11 min | 3 tasks | 20 files |
| Phase 06 P02 | 11 min | 3 tasks | 4 files |

## Accumulated Context

### Decisions

The full decision log is in the PROJECT.md Key Decisions table. The per-phase v0.2 decisions are archived in `milestones/v0.2-phases/*/*-SUMMARY.md` (key-decisions) and in this file's git history (`ebebbf8`).

Decisions carried into the next milestone:

- Released crates only. rs3 stays a single crate, with the store and config injected (no globals).
- The JSON error contract `{"error","message"}` uses stable codes; outcomes are decided by reason, never by message text.
- The JS limits are set in code (depth 4, timeout 5000 ms, heap limit 64 MiB) and clamped.
- Normal builds use the protected V8 platform; the unprotected platform is for tests only.
- Deployment is native on one Linux server under systemd, with no container images.
- M007 adds `src/git.rs` and `src/http/git.rs`: deterministic git objects in replicated redb
  tables included in the Raft snapshot image, a read-only dumb HTTP route behind the read barrier,
  and journaled commit intent/result records with an idempotent `Command::CommitRepo`.
- M008 adds a V8 heap limit per runtime (`js_heap_limit`), client-disconnect cancellation for PATCH
  jobs, and a fail-fast queue that answers 503 `js_busy` while script goals retry.
- M009 adds a `/v2` store API with plain JSON containers, Promise/async PATCH results, an `rs3`
  JavaScript facade, structured JSON request logs, `SERVER__HOST`/`SERVER__PORT` aliases with
  loopback defaults, and a thin-LTO stripped release profile.
- M010 adds named workspace snapshots stored as git bundles in replicated redb tables, `/v2/snapshots`
  upload/list/metadata/download/delete routes with name and bundle validation and a 512 KiB limit,
  Raft replication and snapshot-image catch-up, and restore by cloning a downloaded bundle.
- M011 adds an optional shared bearer token (`AUTH.TOKEN`) protecting every HTTP and Raft route,
  peer RPCs and fragment downloads, and the `rs3 acp` client, with 401 `unauthorized` answers and
  unchanged behaviour when unset.
- M012 adds `PATCH /v2/typescript/{key}`: the stored value is compiled by the embedded tsc-rs
  checker with script globals (`console` and the `rs3` facade) and the emitted JavaScript runs on
  the existing JS pool; diagnostics answer 422 `typescript_error`.
- M013 adds a `typescript` body to `POST /goals`: the stored value is compiled once at creation
  with the same checker and script globals, and the emitted JavaScript is pinned in the goal start
  record and runs as a durable script goal.
- M014 adds a deterministic replicated git history of the key/value store: every durable key/value
  write appends a commit to repository `store` with one percent-encoded file per key holding its
  raw value, served read-only through `/git/store`.

### Pending Todos

None.

### Blockers/Concerns

- **[M014 → mutation gate]** The quick gate and CI required checks passed. Mutation runs tested the snapshot decoder (18 mutants: 17 caught, the missed `+` arm is now covered by an added test vector) and the store apply changes (the two surviving filter-only mutants are caught by the full `tests/git.rs` history test). The `src/git.rs` changed-Rust mutation run is still to do: each mutant relinks the test binary for about 30 s, longer than the remaining scheduled window. Finish it with `bash scripts/quality.sh mutants b97fbab --file src/git.rs`.
- **[M010 → mutation gate]** The quick gate and CI required checks passed, and targeted mutation runs caught every tested mutant (`src/http/error.rs` 3/3 and the first 16 snapshot mutants). The full changed-Rust mutation run is still to do: each mutant rebuilt the test binary for about 60 s, longer than the remaining scheduled window. Run `bash scripts/quality.sh mutants HEAD` (split with `--file` and `--cargo-arg=--lib`) to finish it.

### Blockers/Concerns

- **[v0.2 → operator]** These checks need a real server and are tracked in 06-UAT items 1-3:
  - the root-only systemd directives;
  - the non-root service user;
  - x86_64 PKU under the seccomp filter.

  06-UAT items 4-7 also wait on the operator: the `MemoryMax=` sizing wording, README readability, remote CI on the final HEAD after the push, and the judgment-tier prohibitions.
- **[v0.2 → operator]** 02-UAT items 2 and 3, the live dotenv-file checks, are still pending. Agents never create or name the dotenv file.
- **[Merge]** `LICENSE` lives on `main` (9d1596b) and arrives when `modernize-toolchain` is merged. Until then the README's and `Cargo.toml`'s license references dangle.
- **[Env]** `/tmp` is about 96% full. Keep `target/` under the project directory, because a debug build with V8 is about 2.6 GB.

### Roadmap Evolution

- Phase 6 edited: re-scoped from Docker Image & Documentation to Native Deployment & Documentation (user decision 2026-10-21); edited fields: title, goal, requirements (DOCK-01..03 dropped; DEPL-01..03 and DOCS-04 added), success_criteria, notes

## Deferred Verification

| Phase | State | Resume |
|-------|-------|--------|
| 02 | verification_deferred_human | `.planning/milestones/v0.2-phases/02-http-api-port-error-handling/02-UAT.md` (items 2-3) |
| 06 | verification_deferred_human | `.planning/milestones/v0.2-phases/06-native-deployment-documentation/06-UAT.md` (items 1-7) |

Both were acknowledged at the v0.2 close (an override closeout; see Deferred Items). The phase directories now live in `milestones/v0.2-phases/`. Record the operator's results in those UAT files. A changed UAT or VERIFICATION file lifts the acknowledgement, so the item resurfaces at the next `audit-open`.

- **Phases 01-05** were re-verified against the final tree on 2026-10-21 (98295d6): 01 passed 45/45, 02 human_needed 20/20, 03 passed 26/26, 04 passed 29/29, 05 passed 38/38.
- **Phase 02** has all automated must-haves met. Operator UAT items 1 and 4 pass; items 2 and 3, the live dotenv-file checks, are pending.
- **Phase 06** was verified 42/43; the remaining must-have is the root-only half of SC-3. Seven human items are pending in 06-UAT.md. Security shows threats_open 0, VALIDATION is nyquist-compliant, and the code review ledger has 0 open findings.

## Deferred Items

Items acknowledged and deferred at milestone close, most recent first:

| Category | Item | Status | Deferred At | Milestone |
|----------|------|--------|-------------|-----------|
| uat_gaps | 02/02-UAT.md | testing (2 pending: items 2-3, live dotenv-file checks) | 2026-10-21 | v0.2 |
| uat_gaps | 06/06-UAT.md | testing (7 pending: items 1-7, real-server unit, x86_64 PKU, sudo commands, MemoryMax wording, README readability, remote CI on HEAD, prohibitions) | 2026-10-21 | v0.2 |
| verification_gaps | 02/02-VERIFICATION.md | human_needed | 2026-10-21 | v0.2 |
| verification_gaps | 06/06-VERIFICATION.md | human_needed | 2026-10-21 | v0.2 |

## Session Continuity

Last session: 2027-01-02T13:35:00.000Z
Stopped at: Milestone v1.0 M014 complete; next: /gsd-new-milestone
Resume file: None

## Operator Next Steps

- Start the next milestone with /gsd-new-milestone
