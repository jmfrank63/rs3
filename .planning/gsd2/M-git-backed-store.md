# Milestone: Git-backed store history

Read `AGENTS.md` and `docs/distributed-design.md` first. M013 (TypeScript execution for durable
script goals) is complete. RS-41 proposal A was chosen automatically for M014 under the standing
GSD auto-mode rule on 2027-01-02. The legacy v0 routes, the `/v2` routes, the TypeScript PATCH
route, JavaScript and TypeScript script goals, JavaScript ops, snapshots, goal repositories,
generation and coding goals, sessions, cluster, ACP and authentication behaviour must keep
working unchanged. Tests use local data only; no real secrets or credentials are needed for this
milestone.

## Goal

rs3 keeps a git-backed history of its key/value store: every committed key/value write (an insert
batch or a delete, whether direct, from a script, from a journal replay or through Raft) also
appends one deterministic commit to a replicated read-only git repository `store`, so the full
state history is cloneable over the existing `/git/store` dumb HTTP routes.

- each durable key/value write updates the store and the `store` repository in the same redb
  transaction, so a failed or refused write leaves no commit behind;
- a commit's tree holds one file per key, named by the percent-encoded key bytes (letters, digits,
  `-` and `_` stay literal, other bytes become `%XX` uppercase hex, the empty key is `%`), with
  the raw value bytes as content; unchanged value blobs are reused; the author and committer are
  fixed and the commit message is fixed;
- the commit id and object bytes depend only on the parent commit and the resulting store
  content, so every node of a cluster produces the same history;
- `git clone http://<host>:<port>/git/store` works through the existing read-only dumb HTTP git
  routes, with the read barrier, 405 on writes, 404 on unknown repositories and the optional
  bearer token protecting the route;
- the repository replicates through Raft, survives restart, Raft snapshot catch-up, a leader
  kill and sealing together with the store contents.

## Facts to build on

- **One key/value apply path.** `src/store/mod.rs::Store::apply_in` applies `Command::Put` and
  `Command::Remove` to the redb `kv` table inside a write transaction. `Store::run` calls it for
  single-node HTTP writes and single-node script ops (`insert_all_with` / `remove_with`), and
  `src/store/command.rs::apply_in` calls it for the Raft state machine and for `Command::ScriptOp`
  writes (`script_op_in`). A durable write commits the whole redb transaction atomically, and a
  failed or refused command drops the transaction, so a commit written in the same transaction
  stays consistent with the `kv` table.
- **Replicated git repository storage.** `src/git.rs` already has the two redb tables
  `git_objects` (key `"{repository}/{object-id}"`, value is the zlib-compressed loose object)
  and `git_refs` (key is the repository name, value is the commit id on `refs/heads/main`).
  `Builder` builds deterministic blobs, trees and a commit with fixed `AUTHOR`
  `rs3 <rs3@localhost> 0 +0000`. `git::build` is the goal-repository builder; `git::write_in`
  writes objects and sets a ref idempotently (refusing a conflicting existing ref), while
  `git::head` / `git::object` read them. `git::dump_in` / `git::replace_in` are already part of
  the Raft state-machine `Image` in `src/raft/state_machine.rs`, so installing a snapshot keeps
  the store contents and the git tables together; a pending store commit must reuse those tables
  and the same object format.
- **Read-only git HTTP.** `src/http/git.rs` serves `GET`/`HEAD` `/git/{repo}/{tail:.*}` for
  `info/refs`, `HEAD` and `objects/{xx}/{yyyy...}` from `Goals::git_head` / `Goals::git_object`,
  behind `read_barrier`, with `405` for other methods, `404` for unknown repositories and unsafe
  paths, and the shared bearer-token middleware and request log; it needs `STORAGE.PATH`
  (`goals_unavailable` otherwise). The repository name `store` therefore works through the same
  route once the `store` rows are in the `git_objects` and `git_refs` tables.
- **History in memory vs disk.** An in-memory `Store::new()` has no database and no repository;
  the store history lives only when the store is durable (`STORAGE.PATH`). An existing database
  written before this milestone has no `store` ref yet; the first new committed key/value write
  appends the first root commit holding the full current state.
- **Determinism and ordering.** The `kv` table iterates sorted by key, and tree entries are sorted
  by file name. `Store::apply_in` is called in commit order under the store write lock or the
  Raft apply loop, so reading the current `store` head in the same transaction as the kv write
  gives one deterministic parent per write. `Command::Put` with no entries is an existing no-op
  and must not add a commit. Checking the existing `git_objects` rows before compressing a value
  avoids rewriting unchanged value blobs on every commit, so large values do not make each write
  grow quadratically.

## Required behaviour

### STR-01: deterministic store commits on committed key/value writes

- On a durable store, every successful `Command::Put` that writes at least one pair and every
  successful `Command::Remove` updates the `kv` table and appends exactly one commit to the
  repository `store` in the same redb transaction. A failed, rejected or refused write (invalid
  body, missing key on delete, failed hook, fenced script op) changes neither the `kv` table nor
  the repository; an empty insert batch also adds no commit.
- The commit tree holds one file per key, named by the percent-encoded key bytes (letters,
  digits, `-` and `_` stay literal, every other byte becomes `%XX` uppercase hex, and the empty
  key is `%`), with the raw value bytes as content; tree entries are sorted by file name. Keys
  and values with quotes, backslashes, newlines, slashes, non-ASCII text or an empty key are
  safe flat file names and round-trip exactly through `git show`.
- The commit uses the fixed author and committer `rs3 <rs3@localhost> 0 +0000` and a fixed
  message; the first commit is a root commit and each later commit names the previous `store`
  head as its parent on `refs/heads/main`. Only the new commit's objects are added; earlier
  objects stay so the whole history remains cloneable.
- The commit id and object bytes depend only on the parent commit and the resulting store
  content, so two fresh durable stores applying the same sequence of writes produce the same
  head ids and object bytes; unchanged value blobs are not recompressed or rewritten on later
  commits. The in-memory store keeps its current behaviour and has no repository; a newly
  durable store with existing entries appends its current state as the root commit on its first
  write.

### STR-02: replication, durability, failover and sealing

- On a cluster, key/value writes committed through Raft (direct inserts and deletes, and writes
  made by script goals) apply the same command on every node and every node ends with the same
  `store` head and object bytes; a commit started on a follower replicates and is visible through
  any node after the read barrier.
- The store history survives `kill -9` and restart with `STORAGE.PATH`, survives a Raft snapshot
  installed by a lagging or catching-up node (kv contents and git tables move together in the
  state-machine image), and stays cloneable after a leader kill and after sealing of the goal
  streams. A write that answers `503` because it did not commit adds no commit.
- The tree of the `store` head and the `GET /list` / `GET /key` view agree after every write,
  including clustered failover, restart and snapshot catch-up.

### STR-03: read-only serving through `/git/store`

- The existing `/git/{repo}/{tail:.*}` routes serve the repository `store`:
  `GET /git/store/info/refs` answers `<head>\trefs/heads/main\n`, `GET /git/store/HEAD` answers
  `ref: refs/heads/main\n`, and loose object paths return the stored zlib-compressed bytes.
- A real `git clone http://<host>:<port>/git/store` succeeds and checks out one file per current
  store key with the exact value bytes; `git log` lists one commit per committed write in order
  with the fixed author, message and parent chain, and a clone works through any node of a
  cluster.
- `POST`, `PUT` and `DELETE` under `/git/store/...` answer `405` with `Allow: GET, HEAD` and
  change nothing; unknown repositories, objects and unsafe paths answer `404`; with
  `AUTH.TOKEN` set a missing or wrong token answers `401 unauthorized` with `WWW-Authenticate:
  Bearer` and the right token serves the repository; without `STORAGE.PATH` the route answers
  `503 goals_unavailable`.
- Existing goal repositories `/git/goal-{id}` keep their exact existing behaviour and remain
  isolated from the `store` repository.

### DOCS-01: documentation

- `Readme.md` documents the git-backed store history: the repository name `store`, `/git/store`,
  the percent-encoded per-key file naming and raw value content, deterministic commits with fixed
  identity and message, the root/parent chain, one commit per successful write, the no-op
  behaviour of empty inserts and failed writes, a `git clone` example and the
  read-only/auth/`STORAGE.PATH` rules.
- `docs/distributed-design.md` records the git-backed store history decision and bounds
  (replicated loose objects in the state-machine image, no pruning, redb stays the live store).
- Existing goals, snapshots, goal repositories and API documentation stay accurate.

### REG-01: regression

- The legacy routes, `/v2` JavaScript and TypeScript PATCH, JS ops and limits, snapshots,
  generation, script and coding goals, replay, sessions, goal git repositories, cluster sealing,
  ACP and auth keep their exact existing behaviour; no existing request shape changes meaning.
- `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable mutant.

## Acceptance tests

All are behavioural and go through the public HTTP API or real git commands with bounded waits:

1. On a durable single node, inserts, overwrites and deletes through the public HTTP routes make
   `info/refs` advance; a real `git clone http://.../git/store` checks out files matching the
   current keys and values, and `git log` shows one commit per write in order with the fixed
   author, message and parent chain; an empty insert, an invalid insert and a delete of a missing
   key add no commit.
2. Two fresh durable stores applying the same write sequence produce the same commit ids and
   object bytes; keys and values with quotes, slashes, non-ASCII text and an empty key get safe
   file names and round-trip exactly through `git show`; unchanged value blobs are reused.
3. On a cluster, a write on a follower and a script goal's write replicate the same head to every
   node, a clone through another node matches, a leader kill leaves the history cloneable, and
   snapshot catch-up and sealing keep the `store` tree and the store view consistent; with
   `STORAGE.PATH`, a restart after `kill -9` keeps the history cloneable.
4. `/git/store` answers 405 on writes, 404 on unknown repositories/objects/unsafe paths, 401 with
   `WWW-Authenticate: Bearer` for a missing or wrong token when `AUTH.TOKEN` is set, serves the
   repository with the right token, and answers 503 without `STORAGE.PATH`.
5. `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable mutant.

## Out of scope

| Feature | Reason |
|---|---|
| Replacing redb or the journal as the live store | The store stays in memory with the redb `kv` table as durable storage; git is the replicated history |
| Pruning or garbage-collecting old commits and objects | Keeps the full history cloneable; limits are documented |
| Branches, tags or moving refs other than `refs/heads/main` | The repository is a linear history |
| Smart HTTP upload-pack or git push | The existing dumb HTTP route is read-only |
| Changing challenge/goal repository layout or `/git/goal-{id}` behaviour | Backwards compatibility |
| Changing legacy, `/v2` or script/goal semantics | The git history is additive |
| Configurable repository name or file naming scheme | Fixed `store` repository and percent-encoded file names keep commit ids deterministic and keys safe |
| TLS, per-user accounts or token rotation | Out of scope of the access boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards |
