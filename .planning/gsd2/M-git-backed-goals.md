# Milestone: Git-backed coding goals

Read `AGENTS.md` and `docs/distributed-design.md` first. Steps 1 to 7 of the build order are done. Step 7
made coding goals durable: a goal writes TypeScript, type-checks it, runs it, and feeds errors back until the
tests pass, with every step journaled and replayed on restore or failover. RS-12 proposal A was approved by
the owner on 2026-12-31. The RS-11 fix already merged on 2026-12-05.

## Goal

A coding goal that ends in `success` commits its files to a git repository that rs3 keeps in its replicated
store, and rs3 serves that repository read-only over HTTP so `git clone` works. The commit follows the
external-action rule: its intent is journaled first, then the action happens, then the outcome is journaled;
a crash or failover between those steps never creates a second commit. A goal that does not pass creates no
repository. Every existing route, goal kind, script and ACP behaviour keeps working.

## Facts to build on

- **Coding loop.** `src/code.rs` holds the loop (`fold`, `view`, `Outcome`); `Goals::step_code` in
  `src/goals.rs` is the worker step; records live in `Record` in `src/journal.rs`, append through
  `Command::Append` under the goal's fence, and `CodeEnd` ends a stream (`ends_stream`). The final
  iteration's `files` are the passing files; today a passing goal appends `CodeEnd { outcome: "success" }`
  immediately. `GET /goals/{id}` merges the fields `code::view` returns into the top level
  (`src/http/goals.rs`), so new coding-goal fields belong in `view`/`GoalStatus`. ACP replay in
  `src/acp.rs` renders iterations; keep it unchanged.
- **Replicated state.** `Command` in `src/store/command.rs` is applied by `src/raft/state_machine.rs` to
  redb on every node; the snapshot `Image` holds kv, goals, journal, leases and sessions, and
  `install_snapshot` replaces them all. Repository data must be replicated and must be part of the
  snapshot image, or a lagging or restarted node misses it. Do not put git objects under KV keys: `/list`
  and `/key/{key}` expose every KV entry. Reads that must be fresh on a follower go through
  `kv::read_barrier`.
- **Durability and sealing.** With `STORAGE.PATH` the state machine is in `redb`; a finished goal's
  journal stream is later sealed with Reed-Solomon and its full copy dropped. A repository must stay
  cloneable after restart, failover and sealing of the goal.
- **Git format.** An object id is the SHA-1 of `<type> <size>\0<content>`; a loose object is the
  zlib-compressed content under `objects/ab/cdef...`. A tree lists `<mode> <name>\0<20-byte oid>` entries
  sorted by name; a commit has `tree`, `author`, `committer` and a message. Git 2.56 is installed on the
  development machine and CI runner, but the server must not shell out to `git`; tests and clients may.
- **Read-only HTTP.** `git clone` first asks for `/info/refs?service=git-upload-pack`; if the response is
  a plain `<oid>\t<ref>\n` listing without the smart-service header, git falls back to dumb HTTP and
  fetches `HEAD` and each loose object with GET. Dumb HTTP needs no pack generation, which keeps the
  implementation small. Routes live in `src/http/mod.rs`.
- **Crate rules.** `unsafe_code = "forbid"`, `unwrap_used`/`expect_used = "deny"`, released crates only,
  `--locked`, no C/C++ dependency (builds run on Linux x86_64, ARM and Windows; see RS-6). A minimal
  pure-Rust git writer needs SHA-1 and zlib; `miniz_oxide` is already in the lockfile. Reuse the smallest
  option; do not add a large crate if a small writer is shorter. The test helpers are in
  `tests/common/mod.rs` and `tests/common/cluster.rs`.

## Required behaviour

- **Commit on success.**
  - When the loop's last check and test run pass, the goal commits the final iteration's files before
    `CodeEnd`. A goal ending in `max_iterations`, `llm_error`, `llm_malformed` or cancelled has no commit
    and no repository.
  - Each passing coding goal gets one repository named `goal-{id}` with one root commit on
    `refs/heads/main`, containing the iteration's files at their names (mode `100644`). The repository
    holds no other commits or branches.
  - The commit id and object bytes depend only on the committed goal records (task, goal id, files, seed),
    never on the clock or the node: fixed author and committer (`rs3 <rs3@localhost>`, epoch `0 +0000`)
    and a deterministic message. Two fresh nodes running the same goal produce the same commit id.
  - File names from the model are untrusted: a name that is empty, absolute, or has a `..` or `.git`
    component is rejected as a rule violation and fed back to the model, like other sandbox rule
    violations, so no tree entry escapes the repository.
  - For a coding goal, `GET /goals/{id}` gains `commit` (40 lowercase hex digits, or `null` until the
    commit is committed) and `repository` (`"/git/goal-{id}"`, or `null`). Other fields, ACP updates and
    non-coding goals are unchanged.
- **The commit as the first external action.**
  - The goal stream records an intent before the action: the intent pins the repository name and intended
    commit id (and everything needed to repeat or check it). Only after the intent is committed does the
    node write the repository.
  - The action writes the objects and sets `refs/heads/main` to the intended id in the replicated store,
    idempotently: it sets the ref only when it is absent or already the intended id and never moves it to
    another commit.
  - After the action is confirmed, the stream records the outcome with the commit id, then `CodeEnd` with
    `success`. `commit` and `repository` in `GET /goals/{id}` become non-null only after that result
    record is committed.
  - On restore or failover with an intent and no result, the new owner checks the repository. If the ref
    already names the intended commit it records the result without repeating the action; if the ref is
    absent it performs the same deterministic action once and records the result. It never appends a
    second intent, overwrites a different ref, or creates a second commit. A storage failure leaves the
    goal resumable from the intent; a conflict with a different commit leaves the goal failed with error
    `commit_conflict` and no `success`.
- **Replicated store and HTTP serving.**
  - Repository objects and refs live in the replicated state machine (its own tables or commands, included
    in snapshots) so every node sees the commit once committed and a restarted or lagging node catches up.
  - `GET /git/goal-{id}/info/refs` answers `200` text/plain with `<commit>\trefs/heads/main\n`.
  - `GET /git/goal-{id}/HEAD` answers `200` text/plain with `ref: refs/heads/main\n`.
  - `GET /git/goal-{id}/objects/{xx}/{yyyy...}` answers `200` with the zlib-compressed loose object bytes
    for that id, or `404` when absent.
  - Other dumb-HTTP probes (`objects/info/packs`, `objects/info/alternates`) answer `404` or an empty
    `200` as git expects; an unknown repository answers `404`.
  - The route is read-only: methods other than GET/HEAD answer `405` and change nothing. Reads through a
    follower use a read barrier, so a clone right after `GET /goals/{id}` reports the commit sees it on
    any node.
  - A standard `git clone http://<host>:<port>/git/goal-<id>` works and checks out the files; the clone is
    identical through any node, after restart, after failover and after the goal is sealed.

## Acceptance tests

All are behavioural. They start real `rs3` processes and run the real `git` CLI, bound every wait with a
deadline, and reuse the helpers in `tests/common/`.

1. **Commit and clone.** On one node with replayed replies (a type error, then a passing test), the goal
   ends `done` with `outcome: "success"`, a 40-hex `commit` and `repository: "/git/goal-<id>"`.
   `git clone` of that path checks out `a.ts` byte-equal to the passing reply; `git rev-parse HEAD` equals
   `commit`, `git rev-list --count HEAD` is 1 and `git status --porcelain` is empty.
2. **No commit without success.** Goals ending in `max_iterations`, `llm_malformed` and `cancelled` have
   `commit: null` and `repository: null`; cloning their path answers 404 and no ref exists.
3. **Determinism.** The same coding goal on two fresh nodes gives the same `commit` id and byte-identical
   cloned files and git object bytes.
4. **External action is not repeated.** Crash the node after the intent is committed and before the
   action, and again after the action and before the result record (use a test-only failure injection
   point, since the timing window is tiny). After restart the goal ends `done` byte-identically to an
   uninterrupted run, and the repository has exactly one commit with the same id.
5. **Restart and cluster failover.** With `STORAGE.PATH`, a passing goal survives `kill -9` and restart
   and stays cloneable. On 5 nodes, a passing coding goal commits, clones identically through every node,
   and the owner is killed mid-loop; another node finishes it byte-identically. With two nodes killed
   (including the leader), clone works through a survivor, and a restarted node catches up and serves it.
   Once the goal is sealed, clone still works.
6. **Read-only route.** `POST`, `PUT` and `DELETE` under `/git/goal-<id>/...` answer `405` and change
   nothing; an unknown repository and an unsafe path answer `404`.
7. **Unsafe file name.** A reply whose file name escapes the repository (for example `../x.ts` or
   `/x.ts`) is rejected and fed back as a rule violation; the safe next reply succeeds and the clone
   contains only the safe file.
8. **Nothing else changes.** Text goals, script goals, sessions, ACP streaming and `session/load` replay
   pass unchanged; a coding goal's existing `outcome` and `iterations` fields stay the same.

`scripts/ci-smoke.sh` also runs one passing coding goal on a single node and on a 3-node release cluster,
clones it with `git clone`, checks the file and commit id, and checks that a clone through another node
matches. Document coding-goal commits and `git clone` in `Readme.md`, and add step 8 to
`docs/distributed-design.md`. Do not edit `.github/workflows/ci.yml`.

## Out of scope

- JS runtime hardening (V8 heap limit, disconnect cancel, bounded queue) and VS Code access — proposals B
  and C.
- Multi-commit history, branches, tags, pushes or any write protocol; the repository is read-only and has
  one root commit.
- Deleting or garbage-collecting repositories; authentication, TLS or private repositories.
- Changing the checker build, remote models, multi-file guests, tools beyond check and run.
- Changes to `ci.yml`, Docker/libvirt nodes, growing membership, or deleting `prototypes/iso-agents`.

Prefer the shortest design that satisfies these tests, and split it into small slices, each with a
behaviour you can demonstrate. A suggested order:

1. Git object/tree/commit writer, deterministic commit, repository storage in the replicated state
   machine, commit records and `commit`/`repository` in `GET /goals/{id}`.
2. Read-only dumb HTTP routes and a real `git clone` test on one node.
3. Intent/result records and no-repetition on restart and failover.
4. Cluster replication, snapshot catch-up, sealing and read-only/error cases.
5. File-name safety rule, smoke test, docs and existing-test check.
