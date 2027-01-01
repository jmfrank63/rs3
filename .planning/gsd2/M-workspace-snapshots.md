# Milestone: workspace snapshots and backup

Read `AGENTS.md` and `docs/distributed-design.md` first. M009 (API v2 and operations) is
complete. RS-33 proposal A was chosen automatically for M010 under the standing GSD
auto-mode rule on 2027-01-01. The legacy v0 routes, the `/v2` store routes, the JS ops,
git repositories, goals, sessions, cluster and ACP behaviour must keep working.

## Goal

rs3 can keep named workspace snapshots as git bundles in its replicated store, so a
workspace can be backed up, listed, downloaded, deleted and restored by cloning the
downloaded bundle, on one node and on a cluster:

- `PUT /v2/snapshots/{name}` stores a git bundle under a validated name;
- `GET /v2/snapshots` lists snapshot metadata sorted by name;
- `GET /v2/snapshots/{name}` returns one snapshot's metadata;
- `GET /v2/snapshots/{name}/bundle` downloads the stored bundle byte for byte;
- `DELETE /v2/snapshots/{name}` removes a snapshot and returns its metadata;
- a downloaded bundle restores with `git clone`, and snapshots replicate through Raft,
  pass the read barrier, survive a leader kill and arrive on a node from a Raft snapshot.

## Facts to build on

- **Durable tables and snapshots.** `src/git.rs` keeps its replicated tables in the
  node's redb database (`git_objects`, `git_refs`), with `Image`, `dump_in` and `replace_in`
  used by `src/raft/state_machine.rs`. `journal::dump_table` returns an empty vector when a
  table does not exist, so an old database without the new tables opens cleanly. The Raft
  state machine `Image` serialises every table; add the snapshot tables there with
  `#[serde(default)]` so an older image still loads and `install_snapshot` restores them.
- **Commands and single-node writes.** Every durable change is a `Command` in
  `src/store/command.rs::apply_in`; clustered writes reach it through
  `raft::Node::propose` and `state_machine::apply`, while single-node code such as
  `src/goals.rs` applies the same `Command` functions in a redb write transaction. A
  clustered `Refused` response leaves no write behind. `Goals` owns the shared database and
  the cluster handle, and already exposes database reads (`git_head`, `git_object`) to the
  git HTTP route; reuse that seam for snapshot answers.
- **Read barrier and no database.** `src/http/kv.rs::read_barrier` waits for the cluster
  read barrier and `blocking_failed` maps a dead blocking pool to 500. Routes that need the
  durable database answer 503 when the server has no database; the snapshot routes must do
  the same.
- **HTTP error contract.** `src/http/error.rs::ApiError` maps failures to
  `{"error","message"}` JSON with stable codes and statuses: `not_found` 404,
  `malformed_json` 400, `invalid_input` 422 and `unavailable` 503 are already used. New
  errors must fit that contract. Routes live in `src/http/v2.rs` or a sibling module
  registered by `http::configure`.
- **Request bodies and Raft payloads.** Handlers read `web::Bytes`; actix's default JSON
  body limit is 2 MiB. A Raft command travels as JSON over HTTP to peers, and a byte array
  in JSON can take four characters per byte, so keep stored bundle bytes compact or the
  limit small enough that a snapshot command stays well inside 2 MiB.
- **Logging and tests.** Every request already logs one JSON line on stderr. A cluster test
  uses `tests/common/cluster.rs` (`Cluster::start_with`, `CLUSTER.SNAPSHOT_EVERY` is 50 so
  a test reaches a Raft snapshot with few writes); real git CLI tests live in
  `tests/git.rs` with `git` run under `HOME` set to the temp directory. `tests/common` has
  text request helpers only; snapshot tests upload and download binary bundle bytes, so add
  a binary request helper there if needed.
- **Gates.** `bash scripts/quality.sh quick` runs guards, fmt, clippy `-D warnings`, tests
  with at least 90% line coverage and CRAP at most 15. Mutation testing of the changed Rust
  files must kill every surviving mutant. No `#[allow]`, `#[ignore]`, `#[expect]` or
  `rustfmt::skip` is allowed, and `.github/workflows/ci.yml` is pinned.

## Required behaviour

### SNAP-01: durable snapshot storage and replication

- Snapshots live in redb tables in the same database as the store and goals, so they are
  part of the replicated state machine and of its snapshot image.
- A snapshot record holds its name, the exact bundle bytes, the byte size and a
  `blake3` checksum rendered as lowercase hex. Listing and metadata derive from these
  stored rows.
- The commands are data in `Command`: storing a snapshot and removing a snapshot. Applying
  a store of the same name with identical bytes is idempotent and returns the metadata; a
  different bundle under an existing name is refused with the new error code
  `snapshot_exists` and writes nothing. Removing an absent snapshot is refused as
  `not_found` and writes nothing.
- Storing and removing go through Raft when clustered and through one redb write
  transaction on a single node; a store and its metadata commit atomically or not at all.
- Raft `Image` carries the snapshot metadata and bundle tables, with a default for older
  images, and `install_snapshot` replaces them with the received image.

### SNAP-02: `/v2/snapshots` HTTP API, names, bundles and limits

The routes answer `application/json` unless noted, reuse the existing error contract and
call the read barrier before every read:

| Route | Request | Success body |
|---|---|---|
| `PUT /v2/snapshots/{name}` | raw git bundle bytes as the body | 200 `{"name":"...","size":n,"checksum":"<hex>"}` |
| `GET /v2/snapshots` | — | 200 JSON array of those metadata objects sorted by name |
| `GET /v2/snapshots/{name}` | — | 200 metadata object |
| `GET /v2/snapshots/{name}/bundle` | — | 200 `application/octet-stream` with the exact stored bytes |
| `DELETE /v2/snapshots/{name}` | — | 200 metadata object of the removed snapshot |

- **Names:** a name is 1 to 64 characters of ASCII letters, digits, `-`, `_` and `.`, and
  starts with an ASCII letter or digit. Any name with `/`, whitespace, percent escapes,
  unicode or another character, or longer than 64, answers 422 `invalid_input` naming the
  rule and stores nothing.
- **Bundles:** the body must be a non-empty git bundle whose first line is
  `# v2 git bundle` or `# v1 git bundle`, followed by a header with at least one line
  starting with a 40-character lowercase hex object id and a space, then a blank line and
  the pack data. An empty body, wrong magic, missing header entry, missing blank line, or a
  body larger than the limit answers 422 `invalid_input` with a message naming the reason
  and stores nothing.
- **Size limit:** a bundle larger than 512 KiB (`524288` bytes) answers 422 `invalid_input`
  naming the limit. A bundle at the limit is accepted.
- **Errors:** a missing snapshot on `GET`, `GET .../bundle` or `DELETE` answers 404
  `not_found`; storing different bytes under an existing name answers 409
  `snapshot_exists`; re-storing identical bytes answers 200 with the same metadata. A
  server without a database answers 503 `unavailable`. Validation happens before any
  write or cluster proposal.
- **Metadata:** the object has exactly `name` (string), `size` (byte count as a number) and
  `checksum` (the lowercase hex blake3 of the stored bytes). Download returns the stored
  bytes unchanged, including arbitrary non-UTF-8 pack bytes.

### SNAP-03: restore with git and restart durability

- `git bundle create` from a real repository uploaded through `PUT` and downloaded through
  `GET .../bundle` yields identical bytes, and `git clone` from the downloaded file
  restores the repository with the same `HEAD` commit, file contents and clean working
  tree.
- Stopping the server with `STORAGE.PATH` and starting it again on the same database keeps
  every snapshot, its metadata and its download bytes, and survives an overwrite with a
  different name.

### SNAP-04: cluster replication, failover and snapshot catch-up

- A snapshot uploaded through any cluster node is visible through every node, passes the
  read barrier immediately after the write, and downloads identically; deleting it removes
  it on every node.
- Killing the leader keeps stored snapshots readable and uploads possible through the
  survivors, and the new leader serves the same metadata and bundle bytes.
- A node restarted with an empty database directory catches up from a Raft snapshot image
  (after the log was purged) and serves the snapshot metadata and bundle bytes.

### DOCS-01: documentation

- `Readme.md` documents the snapshot routes, name and bundle rules, the 512 KiB limit,
  checksum and metadata shape, the 409/404/503 errors, and a backup/restore example using
  `git bundle create`, `curl`, `curl` download and `git clone`.
- `docs/distributed-design.md` records that workspace snapshots are full replicated copies
  in the state machine, carried by Raft images and kept through failover.

### REG-01: regression

- Existing v0 and `/v2` store routes, JS ops and limits, git goal repositories, goals and
  script replay, sessions, cluster and ACP behaviour keep passing unchanged.
- `scripts/quality.sh quick` passes and the changed Rust mutants are killed.

## Acceptance tests

All are behavioural and go through the public HTTP/git API with bounded waits:

1. On a single durable node, store a bundle, list it, fetch its metadata, download the
   exact bytes, store identical bytes again, reject different bytes with 409
   `snapshot_exists`, and delete it; the metadata has the documented fields and checksum.
2. Invalid names (empty, dot, traversal, slash, unicode, overlong), empty, wrong-magic,
   headerless and truncated bundles, and an oversized bundle answer 422 `invalid_input`
   and store nothing; a bundle at the 512 KiB limit is accepted.
3. Missing snapshots answer 404 `not_found`; a node without `STORAGE.PATH` answers 503
   `unavailable`; snapshots remain after a server restart.
4. A real `git bundle create` upload, download byte equality, and `git clone` of the
   downloaded bundle reproduce `HEAD`, files and a clean status.
5. On a 3-node cluster, upload through a follower, read the metadata and bundle from every
   node, kill the leader and still upload/read/delete through survivors; restart a node
   from an empty database directory after a Raft snapshot and read the snapshot there.
6. `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
   mutant.

## Out of scope

| Feature | Reason |
|---|---|
| TLS, authentication or new server dependencies | Not in this milestone |
| Filesystem or disk snapshots, or restoring files directly onto the server disk | Git bundles are the backup unit; restore is a client-side `git clone` |
| Arbitrary non-bundle blob upload | Snapshots are validated git bundles |
| Git push or write access under `/git` | The git route stays read-only |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned and agent rules forbid editing it |
| Changing the v2 store API, JS op set, goal kinds, cluster protocol or ACP | Out of scope of the brief |
