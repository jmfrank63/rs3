# Distributed agent design

rs3 becomes a 3 to 5 node cluster that presents itself as one database and one agent, and keeps working when
2 of 5 nodes are lost. Nodes are simulated: Docker for daily failover tests, libvirt VMs for power-loss tests.

## Decisions

- **One agent, many goals.** The agent runs several goals in parallel. Each goal has a priority, a budget and a
  graph of tasks. All nodes do useful work, so there are no idle standbys. Scripts run near their data.
- **Consistency over availability.** In a partition the majority keeps working. The minority stops committing,
  and its leases expire. Raft orders the work. It does not do the work.
- **No retries.** Committed tokens are never generated again. A stream stores the prompt, model and tokenizer
  hashes, sampler settings, token IDs and generator state, and restoring it rebuilds the model's context. Hosted
  models cannot do this, so agents use local models.
- **Clients only see committed tokens.** A crash can only lose tokens no client has seen.
- **Scripts are replayed.** An isolate cannot be moved. Every op result is logged, and a new node re-runs the
  script against those results. This costs CPU but no tokens, and repeats no writes. Scripts must be deterministic,
  so time and randomness come through logged ops.
- **External actions are never blindly repeated.** The intent is logged first. If a node dies during the action,
  the outcome is `unknown` and is checked or escalated.
- **Fencing.** A writer names the sequence and lease it holds. A stale writer is refused.

## Redundancy

New data must be stored as full copies. RS(3,2) cannot protect it on its own: with `n=5, k=3`, the rule
`Qw + Qr - n >= k` forces quorums of 4, which tolerates only one failure.

1. New tokens and task results are copied through Raft and committed once 3 nodes hold them.
2. Sealed segments are encoded as RS(3,2). Full copies are removed only after all 5 fragments are confirmed on
   separate nodes. Every fragment has a checksum.

With 3 nodes left, the cluster shrinks its membership to 3 and re-encodes as RS(2,1), so it can survive one more
failure after that finishes. The shrink happens once two nodes have been silent for `CLUSTER.SHRINK_AFTER` seconds
(default 600). It is suspicion-based, because no timeout tells slow from dead, and permanent in this version: a
node that was only unreachable cannot rejoin, and the cluster stays at 3 members with one tolerated failure.

## Workspace snapshots

A workspace snapshot is a named git bundle stored in the replicated state machine. `Command::PutSnapshot` and
`Command::RemoveSnapshot` write the snapshot metadata and exact bundle bytes in one redb transaction; the rows travel
in Raft log entries and in the state-machine snapshot image, so every node holds a full copy. They are not
Reed-Solomon fragments: a leader kill keeps them readable through the survivors, and a node that catches up from a
Raft snapshot receives them with the rest of the state. Clients upload with `PUT /v2/snapshots/{name}` and restore
by downloading `/bundle` and running `git clone`. Names, the bundle header and the 512 KiB limit are validated
before a command is proposed.

## Git-backed store history

Every committed key/value change is also recorded as a commit in the replicated git repository
`store`. The commit and the `kv` change commit in the same redb transaction: the tree holds one
file per key, named by the percent-encoded key bytes with the raw value bytes as content, sorted
by file name, with fixed author and committer `rs3 <rs3@localhost> 0 +0000` and the fixed
message `store update`, chained from the previous `store` head. Failed or refused writes and an
empty insert add no commit; unchanged value blobs are reused from the `git_objects` table rather
than recompressed. The loose objects and the `store` ref live in the same replicated
`git_objects` / `git_refs` tables as the goal repositories, travel in Raft state-machine
snapshots and are served read-only by the dumb HTTP `/git/store` routes behind the read barrier.
redb remains the live store and journal; history is never pruned, and only `refs/heads/main`
moves.

## Access boundary

`AUTH.TOKEN` configures one optional shared bearer token of 1 to 256 visible ASCII bytes; unset keeps
the server open exactly as before. When set, every HTTP route — legacy, `/v2`, snapshots, git, goals,
sessions, ACP and `/raft/*` — requires `Authorization: Bearer <token>` and otherwise answers 401 JSON
`unauthorized` with `WWW-Authenticate: Bearer` before any handler or write. The token is compared in
constant time, validated at startup and never logged. Raft peer calls, fragment downloads and the
`rs3 acp` client send it, so every node of a protected cluster and the adapter must share the same
token. TLS, per-user accounts and token rotation are out of scope; the token travels over plaintext
HTTP and needs a trusted private network or a TLS proxy.

## Request deadline and no quorum

Every clustered write and read barrier runs under one deadline of about 3 s (`REQUEST_DEADLINE`, D024). Inside
it a request retries, after a pause of about 40 ms, only failures known to be before commit: no known leader, a
refused connection to the cached leader, and a leader that cannot reach a quorum. When the deadline expires, or
the last such failure persists, the node answers `503 {"error":"no_quorum"}`, which differs from `unavailable`
(no leader known yet). Only `no_quorum` is certain: nothing that answered it is visible after recovery.

An isolated leader never steps down in openraft 0.9, so the leader confirms its quorum before it appends. That
check-then-append is a documented race: a quorum lost between the check and the append leaves an entry in the
leader's log that commits once the quorum returns. A write whose outcome is unknown in this way answers
`503 {"error":"outcome_unknown"}`, never `no_quorum`. That happens when the deadline expires after the append
was handed to Raft, and when a forward to the leader was sent and gets no answer (timeout or lost connection).
`outcome_unknown` is never retried inside the deadline: the entry may commit later, so the client checks the
store before it retries. A refused connection to the leader is known to be before the append, so it stays
`no_quorum`.

## Node loss and reassignment

The leader treats a node as lost after about 1 s without a reply to its heartbeats, and it checks every 100 ms.
After an election the new leader therefore reassigns a lost node's goals within about 1 s of silence plus one
100 ms tick. It gives each such goal to the least-loaded live node with an `Assign` command that is a
compare-and-set on the goal's lease token: it carries the token it read and commits only if that is still the
current token, so two reassignments cannot both win.

A node that returns, or is un-paused with SIGCONT, runs nothing it lost. The new `Assign` raised the token, so
the old owner's commits are refused as fenced when they are applied, whatever the node believes about itself, and
its worker stops without an error. If the old owner proposes a `Claim` for the goal, it is refused as
`not_owner`. A paused old leader cannot commit its proposals either, because it holds an older term.

## Five nodes

A 5-node cluster has quorum 3, so it tolerates 2 lost nodes, including the leader: writes continue and every
goal finishes byte-identical. With 3 nodes down the 2 survivors answer `503 no_quorum` within the deadline and
commit nothing; once one node returns, work completes. Goals spread over live nodes, so 5 or more goals run on
at least 3 nodes at once.

## Build order

1. Durable log and store on one node. **Done:** `src/journal.rs`, `src/store/mod.rs`.
2. Scheduler and resumable agent on one node, using a deterministic fake model. **Done:** `src/goals.rs`, `src/lease.rs`, `src/model.rs`, `src/http/goals.rs`.
3. Raft on 3 nodes with several workers, then 5. **Done:** `CLUSTER.NODE_ID` and `CLUSTER.PEERS` start a cluster; `tests/cluster.rs` covers 3 and 5 nodes, and `scripts/ci-smoke.sh` kills the leader of a 3-node release cluster.
4. Reed-Solomon sealing and repair. **Done:** `src/seal.rs`, `src/raft/seal.rs`, `src/raft/assign.rs` (shrink to the 3 live voters and RS(2,1) re-encode, after the configurable CLUSTER.SHRINK_AFTER); `tests/sealing.rs` covers acceptance 1-7, and `scripts/ci-smoke.sh` seals a goal on a 5-node release cluster and reads it after two kills.
5. T3 Code provider adapter. **Done:** `src/acp.rs`, `src/sessions.rs`, `tests/acp.rs`, the `acp_` tests in `tests/cluster.rs`, and the ACP section of `scripts/ci-smoke.sh`. T3 Code is the control surface: `rs3` owns agent state and failover.
6. Real model. **Done:** `src/model.rs`, `src/goals.rs`, `src/lease.rs` (Decline), `src/acp.rs`, `tests/model.rs`, `tests/restore.rs`, `tests/cluster.rs` (module `real_model`), `tests/acp_model.rs` and the real-model section of `scripts/ci-smoke.sh`.
7. Coding loop as a durable goal. **Done:** `src/code.rs`, `src/checker.rs`, `src/sandbox.rs`, `src/goals.rs` (step_code), `tests/code.rs`, `tests/code_model.rs`, `tests/acp_code.rs`, the coding tests in `tests/cluster.rs` and the coding section of `scripts/ci-smoke.sh`.
8. Git-backed coding goals. **Done:** `src/git.rs`, `src/http/git.rs`, `Command::CommitRepo` in `src/store/command.rs`, the commit records in `src/journal.rs`, `tests/git.rs`, the git tests in `tests/cluster.rs` and the git section of `scripts/ci-smoke.sh`.

JavaScript engine replacement (V8, Boa, Wasmtime) is a separate later decision. Keep it behind a small interface.

## Model step

- The live generation is rebuilt from the prompt tokens plus the committed tokens, so any node can resume it.
- The prompt is prefilled once and each later token is fed alone (D061), so a restore takes the same numerical path.
- Position `i` is sampled from `blake3(seed‖i)` with a fixed thread pool (D062), so the same seed gives the same text.
- A node declines a goal on an engine or hash mismatch (D063); it does not claim it.
- Sessions use ChatML history with think text stripped.

## Coding-loop prototype

`prototypes/iso-agents/` is the TypeScript prototype of the coding loop, imported from
[jmfrank63/iso-agents](https://github.com/jmfrank63/iso-agents) at `eaf4b4c` without its GSD tooling and planning
files. It runs one agent in a Cloudflare workerd isolate: the model writes TypeScript, tsc-rs (built to WebAssembly)
type-checks it, a QuickJS sandbox runs it, and the errors go back to the model until the code passes. State is held in
memory only. `src/typecheck-wasm/ts_rust.wasm` is the only copy of its build of an unpublished tsc-rs fork; see
`prototypes/iso-agents/docs/ts-rust-wasm.md`.

rs3 now runs this loop as a durable goal with every iteration journaled (build-order step 7). The prototype stays as a reference.
CI does not build or test it. Delete the prototype or keep only its benchmarks when it is no longer needed.
