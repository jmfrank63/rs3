# rs3

rs3 is a small Rust key/value store. An actix-web HTTP server keeps string
key/value pairs in memory, or also in a database file when `STORAGE.PATH` is
set, and `PATCH /key/{key}` runs the stored
value as JavaScript in an embedded V8 (deno_core), whose ops call back into the
store. It started as a 2021 Birkbeck MSc Computer Science project and now
builds on Rust 1.99.1 / edition 2024.

rs3 has two layers. The basic layer is the key/value store with
`PATCH /key/{key}` JavaScript (HTTP API, JavaScript ops, Limits). With
`STORAGE.PATH` set, rs3 also keeps its data on disk and runs durable
background jobs: goals, which generate text with a built-in or real model, run
a stored script, or run a write-check-fix coding loop. It also provides
sessions for the T3 Code (ACP) adapter, and with `CLUSTER.*` set, a 3- or
5-node Raft cluster. The design is in
[docs/distributed-design.md](docs/distributed-design.md).

The original 2021 MSc version, including its multi-container deployment setup,
is preserved at git tag `msc` (including its `Vagrantfile`). `aws/` and
`experiments/` belong to that 2021 setup and are not maintained for the
current version.

## Requirements

- **Rust 1.99.1**, pinned in `rust-toolchain.toml` together with `rustfmt` and
  `clippy`. With rustup installed, the first `cargo` command in the repo
  installs the pinned toolchain automatically. The crate uses edition 2024 and
  declares `rust-version = "1.99"`.
- **Linux with glibc**, on x86_64 or aarch64, or **Windows** on x86_64 (native MSVC
  build, see [Windows](#windows)).
- **Network on the first build.** The `v8` crate's build script downloads the
  V8 prebuilt static library for your target from the denoland/rusty_v8
  GitHub releases (about 36–37 MiB compressed). It needs network access plus
  `curl` or `python3`. The library is downloaded once per profile (debug and
  release), so the first build of each profile is slow.
- **Offline or mirrored builds:** set `RUSTY_V8_ARCHIVE` (a path or URL to the
  `.a.gz` file) or `RUSTY_V8_MIRROR` (a base URL that replaces the GitHub
  releases URL).
- **Disk:** `target/` needs several GB: 2.5–4 GB for a debug build with tests,
  about 1 GB for a release build.

### Windows

rs3 builds and runs natively on Windows (`x86_64-pc-windows-msvc`), without WSL. It needs
rustup and the MSVC C++ build tools with a Windows SDK (Visual Studio or its Build Tools,
"Desktop development with C++"). The same `cargo` commands work; the binary is
`target\release\rs3.exe`. Tested on 2026-12-02 (RS-15): build, clippy, all unit and
integration tests and the real-model tests pass.

- **Line endings:** `.gitattributes` keeps the files the build embeds, and the shell scripts,
  LF on checkout. A CRLF copy would change the TypeScript checker's hash, and nodes with
  different hashes decline each other's coding goals.
- **Tests that need Unix signals** (SIGTERM, SIGSTOP/SIGCONT) or `sh` and `/proc` are compiled
  on Unix only: five tests in `tests/restart.rs`, `tests/goals.rs`, `tests/cluster.rs` and
  `tests/sealing.rs`.
- **Stopping:** Windows has no SIGTERM. Ctrl-C stops rs3 gracefully; a service manager's stop
  is a hard kill, which rs3 survives like `kill -9` (goals resume after the restart).
- **Firewall:** a node bound to a non-loopback address needs an inbound rule for its port.
- **Linker warning LNK4098** (mixed C runtimes, from the V8 prebuilt) is harmless. Building
  with `RUSTFLAGS="-C target-feature=+crt-static"` links without it and needs no Visual C++
  redistributable on the target machine.

## Quick start

```sh
git clone https://github.com/jmfrank63/rs3
cd rs3
cargo build --release --locked
env SERVER.HOST=127.0.0.1 SERVER.PORT=5000 cargo run --release --locked
```

The server prints this line once it is listening:

```text
Starting Http server at host address: 127.0.0.1, with port: 5000!
```

In a second terminal:

```sh
curl -s http://127.0.0.1:5000/
cargo test --locked -- --skip real_model
```

The curl command prints `"Welcome to rs3"`. The server also prints
`warning: STORAGE.PATH is not set; data is kept in memory only` on stderr; set
`STORAGE.PATH=data.redb` to keep data and to enable goals and sessions.

`cargo test --locked -- --skip real_model` runs the fast tests. A plain
`cargo test --locked` also runs the real-model tests, which first download the
pinned Qwen3-0.6B files (several hundred MB, needs `curl`) into
`RS3_MODEL_DIR` (default `~/.cache/rs3/models`).

`SERVER.HOST` is not a valid shell variable name, so a bare
`SERVER.HOST=127.0.0.1 SERVER.PORT=5000 cargo run` is not an assignment: bash
tries to run it as a command and reports `command not found` (exit 127).
`env` passes the dotted names to the program instead. The environment aliases
`SERVER__HOST` and `SERVER__PORT` work as plain shell assignments:
`SERVER__HOST=127.0.0.1 SERVER__PORT=5000 cargo run --release --locked`. With
neither setting, rs3 listens on `127.0.0.1:5000`.

Alternatively, copy `env.example` (`SERVER.HOST=localhost`,
`SERVER.PORT=5000`) to a dotenv file named `.env` in the repo root and run
`cargo run --release --locked` without `env`.

## Configuration

rs3 reads these settings: `SERVER.HOST`, `SERVER.PORT`, `STORAGE.PATH`, `SCHEDULER.WORKERS`
(default 2, how many goals run at once), `MODEL.TOKENS_PER_SECOND` (default 1000, the speed
of the built-in deterministic fake model), `MODEL.PATH`, `MODEL.TOKENIZER` and `MODEL.THREADS`
(default 4). `MODEL.PATH` (a GGUF file) and `MODEL.TOKENIZER` (a `tokenizer.json`) must be set
together, or startup fails with `MODEL.PATH and MODEL.TOKENIZER must be set together`; without them the
fake model stays the default. The numeric settings must be positive integers. See Real model below.
`CHECKER.RECYCLE_AFTER` (default 50) is how many checks one TypeScript checker instance serves
before a fresh one replaces it. `CHECKER.CACHE` is the directory where the compiled checker is kept
(default: wasmtime's per-user cache directory), so only the first start on a machine pays the
seconds of compiling; a missing, damaged or stale cache is compiled again and never stops the node.
`CHECKER.PATH` names an alternative checker module (a file) that replaces the embedded one; its hash
differs, so nodes with different modules decline each other's coding goals, and an unreadable file stops
startup. `MODEL.REPLIES` is a JSON file holding a list of strings: the k-th model call gets reply k, and
running out ends a coding goal `llm_error`. It stands in for the model and is refused together with
`MODEL.PATH`.
`AUTH.TOKEN` is an optional shared bearer token of 1 to 256 visible ASCII characters (no spaces);
an invalid value stops startup with an `error:` line naming `AUTH.TOKEN`. Unset means no
authentication. See Authentication below.
The names are
case-insensitive (`SERVER.HOST`, `server.host` and `Server.Port` all work).
The dotenv file and dotted environment names use the dot; single-underscore
names such as `SERVER_HOST` and `SERVER_PORT` are ignored. In the environment,
`SERVER__HOST` and `SERVER__PORT` are aliases for `SERVER.HOST` and
`SERVER.PORT`. `CLUSTER.SNAPSHOT_EVERY` (default 10000, must be positive) is
how many log entries a node applies between snapshots. Every other variable is
ignored by the server. Separately, `rs3 acp` reads `ACP_UNAVAILABLE_TIMEOUT` and `AUTH.TOKEN`,
the tests and the smoke script read `RS3_MODEL_DIR`, and the build reads
`RUSTY_V8_ARCHIVE`/`RUSTY_V8_MIRROR`.

- **Sources:** the process environment, and a dotenv file (`.env`) in the
  working directory or the nearest parent directory that has one. The
  environment wins over the file. A missing file is ignored.
- **Defaults:** the server host defaults to `127.0.0.1` and the port to `5000`
  when neither the environment nor the dotenv file sets them; an explicit
  value in either source wins (the environment over the dotenv file). The
  other settings have defaults too.
- **Storage:** `STORAGE.PATH` is the database file. It is created when missing,
  but its directory must exist. A write is answered only after it is flushed to
  disk, and the data is loaded again at the next start. Without this setting,
  rs3 prints a warning and keeps its data in memory only, so a restart empties it.
- **Cluster:** `CLUSTER.NODE_ID` (this node's id) and `CLUSTER.PEERS`
  (`1=host:port,2=host:port,3=host:port`, every node including this one) turn on cluster mode.
  Set both or neither. The id must appear in the list, ids must be unique, and the list needs an
  odd number of nodes. Cluster mode requires `STORAGE.PATH`. With no cluster settings, rs3 runs as
  a single node. `scripts/ci-smoke.sh` starts a 3-node cluster from the release binary, kills the
  leader, and checks that a generation goal and a script goal still finish.
  `CLUSTER.SHRINK_AFTER` (seconds, default 600, must be positive) is how long two of five nodes may
  stay silent before the leader drops them from the voters, so the survivors seal as RS(2,1).
  Shrinking is suspicion-based, because no timeout tells a slow node from a dead one, and it is
  permanent in this version: a shrunk cluster has three members and tolerates one failure. Keep the
  value well above any outage you want to ride out.
  `CLUSTER.HEARTBEAT_MS` (default 50, must be positive) is how often the leader sends heartbeats.
  A follower that hears none for 3 to 6 heartbeats starts an election, a node gives up opening a
  connection to a peer after 6 heartbeats, and no call to a peer waits longer than 40 heartbeats.
  The leader waits one heartbeat for a peer to take one append of log entries and 4 heartbeats
  for one snapshot chunk. A request waits up to 60 heartbeats (3 s by default) for a leader and a
  quorum. The leader moves a peer's goals elsewhere after 80 heartbeats without an answer.
  `CLUSTER.MAX_PAYLOAD_ENTRIES` (default 300, must be positive) is the most log entries one append
  carries. The defaults suit a local network. Across a wide-area network, set both on every node:
  the heartbeat to at least the round-trip time between the nodes, and few enough entries that one
  append crosses the link within a heartbeat, e.g. 500 and 20 for a 150–600 ms path that carries
  about 25 KB/s. Otherwise a follower that fell behind never catches up. A larger heartbeat makes a
  failover slower.
  **PATCH in cluster mode:** `PATCH /key/{key}` runs the script on the node
  that receives it. That node first waits until it has applied every write
  committed before the request, as `GET /key` does. The script's
  `op_rs3_insert` and `op_rs3_delete` commit through the cluster, as
  `POST /insert` does, so every node sees them. When the cluster cannot
  answer, the op throws `Error: unavailable: <reason>`. Writes made before
  that stay, as with any script error.
- **Authentication:** `AUTH.TOKEN` sets one optional shared bearer token.
  When it is set, every HTTP route (legacy, `/v2`, snapshots, git, goals,
  sessions, ACP and `/raft/*`) requires `Authorization: Bearer <token>`.
  A missing header, another scheme or a wrong token answers 401 with
  `{"error":"unauthorized","message":"missing or invalid bearer token"}`,
  content type `application/json` and the header `WWW-Authenticate: Bearer`,
  before any handler runs or any write happens. The scheme is matched
  case-insensitively, the token is compared in constant time and it is never
  logged or echoed. All cluster nodes must set the same token; Raft peer calls
  and fragment downloads carry it, and `rs3 acp` reads `AUTH.TOKEN` from its
  environment and sends it to every node. The token travels over plaintext
  HTTP, so use a trusted private network or a TLS reverse proxy in front; TLS,
  per-user accounts and token rotation are not built in.

  ```sh
  env AUTH.TOKEN='replace-with-a-long-random-token' cargo run --release --locked
  curl -H 'Authorization: Bearer replace-with-a-long-random-token' \
    http://127.0.0.1:5000/v2/list
  ```
- **A broken dotenv file stops startup.** A line that does not parse, a file
  that starts with a UTF-8 byte order mark (BOM) or an unreadable file gives a
  line that starts with `error: invalid configuration: .env: ` and exit 1.
  This rule is taken from `src/config.rs` and its tests
  (`bom_prefixed_dotenv_is_error`), not from a live run.

Every startup failure is a single `error:` line on stderr followed by exit 1.
With no server settings (or only ignored names such as `SERVER_HOST`), rs3
starts on the default `127.0.0.1:5000`; `SERVER__HOST` and `SERVER__PORT` are
accepted aliases. These are the error lines the release binary prints (with
port 5000 standing in for the port used):

| Input | stderr line (exit 1) |
|-------|----------------------|
| `SERVER.PORT=abc` | ``error: invalid configuration: invalid type: string "abc", expected an integer for key `server.port` in the environment`` |
| `SERVER.PORT=70000` | ``error: invalid configuration: invalid type: 64-bit unsigned integer `70000`, expected an unsigned 16 bit integer for key `server.port` `` |
| `SERVER.PORT=` (empty) | ``error: invalid configuration: invalid type: string "", expected an integer for key `server.port` in the environment`` |
| `AUTH.TOKEN=` (empty) or a token with spaces, non-ASCII, control characters or over 256 bytes | `error: invalid configuration: AUTH.TOKEN must be 1 to 256 visible ASCII characters` |
| `SERVER.HOST=` (empty) | `error: cannot bind :5000: failed to lookup address information: Name or service not known` |
| `STORAGE.PATH` in a missing directory, or held open by another process | `error: cannot open storage: <path>: <cause>` |
| port already in use | `error: cannot bind 127.0.0.1:5000: Address already in use (os error 98)` |
| port 80 as an unprivileged user | `error: cannot bind 127.0.0.1:80: Permission denied (os error 13)` |

The port 80 line assumes the Linux default
`net.ipv4.ip_unprivileged_port_start=1024`.

The banner `Starting Http server at host address: <host>, with port: <port>!`
is printed only after the port is bound, so it means the server is up.
SIGTERM shuts the server down gracefully with exit 0.

The JavaScript limits are not configuration; see [Limits](#limits).

## Request logs

Every HTTP request writes one compact JSON line to stderr, for example:

```json
{"ts_ms":1767270000000,"level":"info","event":"http_request","method":"GET","path":"/v2/list","status":200,"duration_ms":1}
```

`ts_ms` is Unix epoch milliseconds, `status` is the HTTP status code and
`duration_ms` is the handling time. `path` is the request path without the
query string; request bodies, headers, query strings and client addresses are
never logged. Logs apply to every route (legacy, `/v2`, goals, sessions, git
and Raft) and never write to stdout, so the ACP protocol stream stays clean.
Existing `error:` lines on stderr remain.

## HTTP API

Every success body of the key/value routes (`/`, `/ip`, `/insert`,
`/key/{key}`, `/list`) is a JSON string (the legacy envelope kept from 2021)
with `content-type: application/json`; the goal and session routes answer
JSON objects. The examples run one after the other on a
fresh server:

```sh
curl -s -X POST http://127.0.0.1:5000/insert -d '{"greeting":"hello","m":"6*20"}'
curl -s http://127.0.0.1:5000/key/greeting
curl -s http://127.0.0.1:5000/list
curl -s -X PATCH http://127.0.0.1:5000/key/m
curl -s -X DELETE http://127.0.0.1:5000/key/greeting
```

| Method and path | Request body | Status | Response body (exact) |
|-----------------|--------------|--------|-----------------------|
| `GET /` | — | 200 | `"Welcome to rs3"` |
| `GET /ip` | — | 200 | `"{'IP' : '127.0.0.1'}"` (the configured host) |
| `POST /insert` | `{"greeting":"hello","m":"6*20"}` | 200 | `"{\"greeting\":\"hello\",\"m\":\"6*20\"}"` |
| `GET /key/greeting` | — | 200 | `"hello"` |
| `GET /list` | — | 200 | `"[{\"greeting\" : \"hello\"},{\"m\" : \"6*20\"}]"` |
| `GET /list` (empty store) | — | 200 | `"[]"` |
| `PATCH /key/m` | — | 200 | `"120"` (the value `6*20` run as JavaScript) |
| `DELETE /key/greeting` | — | 200 | `"hello"` (the removed value) |

`GET /list` sorts the entries by key in byte order, so uppercase keys come
before lowercase ones, and JSON-escapes keys and values inside the legacy
`{\"key\" : \"value\"}` envelope. After inserting `{"q":"say \"hi\"\nnext"}`,
the list above reads:

```text
"[{\"greeting\" : \"hello\"},{\"m\" : \"6*20\"},{\"q\" : \"say \\\"hi\\\"\\nnext\"}]"
```

`POST /insert` takes a JSON object whose values are all strings and inserts
every pair. The answer echoes the pairs in request-body order, while
`GET /list` is sorted. Re-inserting an existing key replaces its value, `{}`
inserts nothing, and a rejected body inserts nothing. Continuing on a store
that holds `m`:

| Request | Status | Response body (exact) |
|---------|--------|-----------------------|
| `POST /insert` `{"b":"1","a":"2","B":"3"}` | 200 | `"{\"b\":\"1\",\"a\":\"2\",\"B\":\"3\"}"` |
| `GET /list` | 200 | `"[{\"B\" : \"3\"},{\"a\" : \"2\"},{\"b\" : \"1\"},{\"m\" : \"6*20\"}]"` |
| `POST /insert` `{"a":"9"}`, then `GET /key/a` | 200 | `"9"` |
| `POST /insert` `{}` | 200 | `"{}"` |

Two request rules are unchanged since 2021: any Content-Type is accepted, and
a body over 262144 bytes (256 KiB) gets 413 with the plain-text body
`Payload reached size limit` (exactly 262144 bytes is accepted). The body must
be UTF-8; a charset parameter is ignored.

### Versioned `/v2` API

The `/v2` store routes answer ordinary JSON objects and arrays instead of the
legacy double-encoded string envelopes. Validation, the 256 KiB body limit,
error codes and statuses, cluster proposals and the read barrier are the same
as on the legacy routes. Legacy routes keep their exact responses.

| Method and path | Request body | Status | Response body |
|-----------------|--------------|--------|---------------|
| `GET /v2/` | — | 200 | `{"message":"Welcome to rs3"}` |
| `GET /v2/ip` | — | 200 | `{"ip":"127.0.0.1"}` |
| `POST /v2/insert` | `{"a":"1","b":"2"}` | 200 | `{"a":"1","b":"2"}` (the inserted object in body order) |
| `GET /v2/list` | — | 200 | `[{"key":"a","value":"1"},{"key":"b","value":"2"}]` (sorted by key) |
| `GET /v2/key/a` | — | 200 | `{"key":"a","value":"1"}` |
| `DELETE /v2/key/a` | — | 200 | `{"key":"a","value":"1"}` (the removed value) |
| `PATCH /v2/key/m` | — | 200 | `{"key":"m","result":"120"}` (`result` is `String(value)`) |
| `PATCH /v2/typescript/k` | — | 200 | `{"key":"k","result":"120"}` (the stored value is TypeScript) |

### TypeScript PATCH

`PATCH /v2/typescript/{key}` reads the stored value as one strict ES2022
TypeScript script, compiles it to JavaScript with the embedded tsc-rs checker
(the same checker coding goals use) and runs the emitted JavaScript on the JS
pool. It shares the five store ops, the `rs3` facade and all limits with
`PATCH /v2/key/{key}`; TypeScript-specific syntax (type annotations,
interfaces, type aliases, enums, generics and `as` assertions) is erased
before execution. A script is one classic script file: imports, exports and ES
modules are not supported, and there is no Node API, `fetch`, filesystem or
network access. The typed globals are `console` and the `rs3` facade; raw
`Deno.core.ops.op_rs3_*` calls stay available at run time but are not
declared.

```sh
curl -s -X POST http://127.0.0.1:5000/v2/insert -d '{"typed":"const n: number = 6 * 20; n"}'
curl -s -X PATCH http://127.0.0.1:5000/v2/typescript/typed
```

The second command prints `{"key":"typed","result":"120"}`. Type or syntax
diagnostics answer 422 `typescript_error` before any JS job runs or any write
happens; a missing key answers 404 `not_found`, and runtime errors, Promises,
timeouts, heap limits, depth limits, the queue and cluster commits behave
exactly as on `PATCH /v2/key/{key}`. With `AUTH.TOKEN` set, the route requires
the same bearer token as every other route. The same compiler and typed script
globals are used by a TypeScript script goal (`POST /goals` with
`{"priority":0,"typescript":"key"}`); its emitted JavaScript is pinned at
creation and runs as a durable script goal.

Errors have the same `{"error","message"}` bodies and statuses as the legacy
routes, for example `404 {"error":"not_found","message":"key not found: a"}`.

### Errors

Errors from rs3 have `content-type: application/json` and the body
`{"error":"<code>","message":"<detail>"}`:

| Status | `error` | Cause | Response body (exact) |
|--------|---------|-------|-----------------------|
| 400 | `malformed_json` | `POST /insert` with `{"a"` | `{"error":"malformed_json","message":"malformed JSON: EOF while parsing an object at line 1 column 4"}` |
| 400 | `malformed_json` | `POST /insert` with an empty body | `{"error":"malformed_json","message":"malformed JSON: EOF while parsing a value at line 1 column 0"}` |
| 404 | `not_found` | `GET`, `DELETE` or `PATCH /key/greeting` when the key does not exist (also on an empty store), or a missing snapshot | `{"error":"not_found","message":"key not found: greeting"}` |
| 422 | `invalid_input` | `POST /insert` with `[1]` | `{"error":"invalid_input","message":"invalid input: insert body must be a JSON object"}` |
| 422 | `invalid_input` | `POST /insert` with `{"a":1}` | `{"error":"invalid_input","message":"invalid input: value for key a must be a string"}` |
| 422 | `js_error` | PATCH of `throw new Error("boom")` | `{"error":"js_error","message":"Uncaught Error: boom"}` |
| 422 | `typescript_error` | PATCH `/v2/typescript/k` with the stored value `const x: number = "a";` | `{"error":"typescript_error","message":"typescript error: /guest.ts:1:7 TS2322: Type 'string' is not assignable to type 'number'."}` |
| 422 | `js_error` | PATCH of `let a = ;` | `{"error":"js_error","message":"Uncaught SyntaxError: Unexpected token ';'"}` |
| 422 | `js_depth_limit` | PATCH of `me` = `Deno.core.ops.op_rs3_patch("me")` | `{"error":"js_depth_limit","message":"PATCH nesting depth limit (4) exceeded: me -> me -> me -> me -> me"}` |
| 422 | `js_heap_limit` | PATCH of an allocating script `let a = []; while (true) a.push("x".repeat(1 << 20))` | `{"error":"js_heap_limit","message":"script exceeded the 67108864 byte heap limit"}` |
| 504 | `js_timeout` | PATCH of `while(true){}` (answered after about 5 s) | `{"error":"js_timeout","message":"script exceeded the 5000 ms execution limit"}` |
| 503 | `js_busy` | PATCH while every JS worker is busy and the queue is full | `{"error":"js_busy","message":"the JS job queue is full"}` |
| 500 | `internal` | a fault in the JS host (taken from the code; it cannot be triggered on demand) | `{"error":"internal","message":"internal error"}` |
| 409 | `turn_conflict` | `POST /sessions/{id}/turns` that skips a turn number or changes a recorded prompt | `{"error":"turn_conflict","message":"turn does not follow the session or its prompt differs from the recorded one"}` |
| 409 | `snapshot_exists` | `PUT /v2/snapshots/work` with different bytes under an existing name | `{"error":"snapshot_exists","message":"snapshot already exists: work"}` |
| 503 | `goals_unavailable` | a goal or session route without `STORAGE.PATH` | `{"error":"goals_unavailable","message":"goals need a database; set STORAGE.PATH"}` |
| 503 | `unavailable` | cluster: the write could not be committed or confirmed; also a snapshot route without `STORAGE.PATH` | message `unavailable` |
| 503 | `no_quorum` | cluster: no leader or majority answered in time | message `no quorum` |
| 503 | `outcome_unknown` | cluster: a write was handed on and not answered; it may still commit, so check before retrying | message `outcome unknown` |
| 503 | `fragments_unavailable` | cluster: a sealed goal's output could not be rebuilt from enough fragments | message `fragments unavailable` |

Two answers come from actix-web itself, not from rs3:

| Status | Cause | Response |
|--------|-------|----------|
| 413 | request body over 262144 bytes (2 MiB on `/v2/snapshots/{name}`, whose own 512 KiB limit is checked by rs3) | `Payload reached size limit`, `content-type: text/plain; charset=utf-8` |
| 404 | unknown path (`GET /nope`) | empty body |
| 405 | known path, wrong method (`POST /`, `PUT /key/x`) | empty body, with an `allow` header listing the methods |

What a PATCH script can do, and the limits that produce 422 `js_depth_limit`,
422 `js_heap_limit`, 504 `js_timeout` and 503 `js_busy`, are described in the
JavaScript ops and Limits sections.

## Workspace snapshots

Workspace snapshots keep named git bundles in rs3's replicated store (`STORAGE.PATH` is
required; without it the snapshot routes answer 503 `unavailable`). They are full copies in
the state machine, replicated through Raft and carried in the Raft snapshot image, so a
snapshot survives restart, a leader kill and a node that catches up from a snapshot.

| Method and path | Request body | Status | Response body |
|-----------------|--------------|--------|---------------|
| `PUT /v2/snapshots/{name}` | raw git bundle | 200 | `{"name":"work","size":1234,"checksum":"<64 lowercase hex>"}` |
| `GET /v2/snapshots` | — | 200 | JSON array of those metadata objects, sorted by name |
| `GET /v2/snapshots/{name}` | — | 200 | metadata object |
| `GET /v2/snapshots/{name}/bundle` | — | 200 | the exact stored bundle bytes (`application/octet-stream`) |
| `DELETE /v2/snapshots/{name}` | — | 200 | metadata object of the removed snapshot |

A name is 1 to 64 characters of ASCII letters, digits, `.`, `_` and `-`, starting with a
letter or digit. The body must be a git bundle of at most 524288 bytes (512 KiB): its first
line is `# v2 git bundle` or `# v1 git bundle`, followed by at least one header line that
starts with a 40-character lowercase hex object id and a space, a blank line and non-empty
pack data. The metadata carries the byte `size` and the lowercase hex `blake3` `checksum`.
Storing identical bytes again is idempotent (200 with the same metadata); storing different
bytes under an existing name answers 409 `snapshot_exists`; an invalid name or bundle or a
body over the limit answers 422 `invalid_input`; a missing snapshot answers 404
`not_found`. Reads use the read barrier, and validation runs before any write or proposal.

Back up and restore a workspace with the git CLI:

```sh
git bundle create work.bundle --all
curl -s -X PUT --data-binary @work.bundle http://127.0.0.1:5000/v2/snapshots/work
curl -s http://127.0.0.1:5000/v2/snapshots
curl -s -o work.bundle http://127.0.0.1:5000/v2/snapshots/work/bundle
git clone work.bundle restored
```

## Git-backed store history

With `STORAGE.PATH` set, rs3 keeps a git history of the key/value store in the replicated
repository `store`. Every successful durable key/value write — an insert batch with at least one
pair or a delete, whether direct, from a script, from the journal or through Raft — updates the
store and appends one commit to `store` in the same transaction. An empty insert, a rejected
write and a delete of a missing key add no commit; an in-memory store (no `STORAGE.PATH`) has no
repository.

Each commit's tree holds one file per key, named by the percent-encoded key bytes: ASCII letters,
digits, `-` and `_` stay literal, every other byte becomes `%XX` (uppercase hex), and the empty
key is named `%`. The file content is the raw value bytes, so `git show HEAD:job` prints the value
of key `job` and `git show 'HEAD:../evil'` becomes `git show HEAD:%2E%2E%2Fevil`. Tree entries are
sorted by file name. The author and committer are fixed at `rs3 <rs3@localhost> 0 +0000` and the
commit message is `store update`. The first commit is a root commit and each later commit names
the previous `store` head as its parent on `refs/heads/main`; only new objects are added and
unchanged value blobs are reused, so large values do not make each commit grow with the whole
store and the whole history stays cloneable. The commit id and object bytes depend only on the
parent and the resulting store content, so every node of a cluster produces the same history.

The existing read-only dumb HTTP git routes serve the repository at `/git/store`
(`/git/store/info/refs`, `/git/store/HEAD` and `/git/store/objects/{xx}/{yyyy...}`), behind the
read barrier on a cluster. A standard clone works:

```sh
git clone http://127.0.0.1:5000/git/store store-history
cd store-history
git log --oneline
git ls-tree --name-only HEAD
git show HEAD:job
```

`POST`, `PUT` and `DELETE` under `/git/store` answer `405`, unknown repositories and unsafe
paths answer `404`, and with `AUTH.TOKEN` set the route requires `Authorization: Bearer <token>`
like every other route. The history replicates through Raft and survives restart, Raft snapshot
catch-up, a leader kill and sealing together with the store. There is no pruning or garbage
collection of old commits, only `refs/heads/main` moves (no branches, tags or push), and redb
remains the live store. Goal repositories `/git/goal-{id}` are unchanged.

## Goals

A goal is a job that rs3 runs in the background and that survives a crash. It needs
`STORAGE.PATH`; without it every goals route except `GET /goals/checker` answers 503
`{"error":"goals_unavailable","message":"goals need a database; set STORAGE.PATH"}`.
Up to `SCHEDULER.WORKERS` goals run at once, the highest `priority` first.

**`GET /goals/checker`** answers 200 `{"instances":n,"checks":m}`: the TypeScript checker instances
this node has created and the checks it has run since it started. Recycling (`CHECKER.RECYCLE_AFTER`)
and a trapped check each add an instance.

**`POST /goals`** answers 201 `{"id":1}` once the goal is durable. The body selects the kind:

```sh
# generation: the built-in deterministic model writes `budget` numbers from `seed` and `prompt`
curl -X POST localhost:5000/goals -d '{"priority":0,"budget":50,"seed":7,"prompt":"hello"}'
# script: runs the script stored under key `job` (its text is pinned at creation)
curl -X POST localhost:5000/goals -d '{"priority":0,"script":"job"}'
# TypeScript script: compiles the stored value at creation and runs the emitted JavaScript
curl -X POST localhost:5000/goals -d '{"priority":0,"typescript":"job"}'
```

`budget` must be at least 1 (otherwise 422 `{"error":"invalid_input","message":"invalid input: budget must be at least 1"}`).
A script key that does not exist answers 404 `not_found`; any other body shape answers 422 `invalid_input`.
A script goal runs the script like `PATCH /key/{key}` does, so it uses the same ops.
A TypeScript script goal reads the stored value behind the read barrier and compiles it once
at creation with the same strict ES2022 rules and typed script globals (`console` and the `rs3`
facade) as `PATCH /v2/typescript/{key}`; the emitted JavaScript is pinned in the goal's start
record and runs as a durable script goal with the same replay, limits, cluster, failover and
sealing behaviour. A missing key answers 404 `not_found`, and type or syntax diagnostics answer
422 `typescript_error` with the same message as the TypeScript PATCH route before any goal is
created, any JS job runs or anything is written; changing or deleting the key after creation
changes nothing.

**`GET /goals/{id}`** answers 200 `{"status":...,"output":...,"error":...}`. An unknown or
non-numeric id answers 404 `{"error":"not_found","message":"goal not found: 99"}`.

```
{"status":"done","output":"4075222287 1663024617 3986190089 ...","error":null}   # generation, shortened
{"status":"done","output":"{\"count\":\"1\"}","error":null}                      # script: its result
{"status":"failed","output":null,"error":"js_error"}                             # script that threw
```

A finished generation goal also returns `reason`: `budget` when it used all of `budget` tokens, or (real model
only) `eos` when the model ended the text. In a cluster, `GET /goals/{id}` also returns `node`, the id of the node
that owns the goal (or `null`).

`status` is one of `queued`, `running`, `paused`, `done`, `failed` or `cancelled`. `output` is what is
committed so far, so a running generation goal shows a growing prefix. `paused` means a worker
was taken away from the goal and it waits to resume. When `status` is `failed`, `error` is
`journal_corrupt` (the goal's log failed its checksum), `replay_diverged` (the script did not repeat what the
log recorded), `js_error`, `js_timeout`, `js_heap_limit` or `storage_failure` (a worker hit a storage error; the goal resumes on the
next start).

**`GET /goals/generated`** answers 200 `{"generated":n}`, the tokens this node has sampled since it started.
**`GET /goals/{id}/storage`** answers what this node holds of a goal's output: `{"holds":"full"}`,
`{"holds":"fragment","index":…,"len":…,"data":…,"parity":…}` once only its share of the sealed output is left,
or `{"holds":"none"}`.

**`DELETE /goals/{id}`** cancels the goal durably and answers 200 with the same JSON as GET. It is idempotent:
a second DELETE, or a DELETE of a goal that already ended, answers the same and keeps the status. The output committed
before the cancel stays readable:

```
{"status":"cancelled","output":"3582316009 2537275175 ...","error":null}
```

**Guarantee.** After `kill -9` and a restart, every goal resumes: generation goals produce the same
output as an uninterrupted run, and each write a script goal makes to the store is applied once.
`scripts/ci-smoke.sh` tests this on the release binary. Power loss is not covered by these tests.
A script must be repeatable from its log: `Date.now()`, `new Date()`, `Math.random()` and
`Intl.DateTimeFormat` with no date are not (use `op_rs3_now()` and `op_rs3_random()` instead),
and a script that uses them fails visibly with `replay_diverged` instead of giving a different result.

## Real model

Set `MODEL.PATH` and `MODEL.TOKENIZER` and generation goals run Qwen3-0.6B (Q8_0) instead of the fake model.
The smoke test pins these files:

- `Qwen3-0.6B-Q8_0.gguf`: `https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/23749fefcc72300e3a2ad315e1317431b06b590a/Qwen3-0.6B-Q8_0.gguf`, sha256 `9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031`
- `tokenizer.json`: `https://huggingface.co/Qwen/Qwen3-0.6B/resolve/c1899de289a04d12100db370d81485cdf75e47ca/tokenizer.json`, sha256 `aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4`

```
mkdir -p models && cd models
curl -fLO https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/23749fefcc72300e3a2ad315e1317431b06b590a/Qwen3-0.6B-Q8_0.gguf
curl -fLO https://huggingface.co/Qwen/Qwen3-0.6B/resolve/c1899de289a04d12100db370d81485cdf75e47ca/tokenizer.json
sha256sum Qwen3-0.6B-Q8_0.gguf tokenizer.json   # compare with the values above
cd ..
env SERVER.HOST=127.0.0.1 SERVER.PORT=5000 STORAGE.PATH=data.redb \
  MODEL.PATH=models/Qwen3-0.6B-Q8_0.gguf MODEL.TOKENIZER=models/tokenizer.json MODEL.THREADS=4 \
  cargo run --release --locked
curl -X POST localhost:5000/goals -d '{"priority":0,"budget":64,"seed":1,"prompt":"Say hello. /no_think"}'
```

With the real model, `reason` can also be `eos` (see Goals). The context is capped at 4096 tokens (history, prompt and budget together);
a turn over the cap is refused. For the same model file, seed and host, the output is the same after a crash,
a failover or a rerun. A node whose model file differs from the one a goal was started with declines it; if only
that node is left, the goal stays queued. `scripts/ci-smoke.sh` runs a real-model goal on a 3-node cluster, kills
the leader, and compares with a one-node run. It downloads into `RS3_MODEL_DIR` (default `~/.cache/rs3/models`),
or reuses the files there.

## Coding goals

A coding goal runs the write, type-check, run, fix loop as a durable goal, with every iteration journaled.
POST `/goals` with `{"kind":"code","task":"...","spec":"...","max_iterations":5,"seed":0,"budget":2048}`.
Only `kind` and `task` are required (`task` must not be empty); `spec` defaults to empty, `max_iterations` to 5,
`seed` to 0, `budget` (tokens per model call) to 2048, and `priority` to 0. `max_iterations` and `budget` must be at
least 1, or the answer is 422 `invalid_input`. A node with neither `MODEL.REPLIES` nor `MODEL.PATH` refuses
coding goals with 422 `invalid input: coding goals need MODEL.REPLIES or MODEL.PATH`.

`GET /goals/{id}` returns `status`, `outcome` once the goal is done, and `iterations[]`. Each iteration has `prompt`,
`reply`, `replies`, `files`, `diagnostics` (type errors), `checked`, `tests`, `logs`, `run` (`status` and `error`) and
`feedback` (what the model is told next). The outcome is `success`, `max_iterations`, `llm_malformed` (a reply that
is not usable JSON files, after one corrective retry) or `llm_error` (no reply available, for example the
`MODEL.REPLIES` list ran out, or the context overflowed).

The code runs in a deterministic sandbox: a fixed clock, a `Math.random` seeded from the goal's `seed`, and a
5 second timeout. A node whose checker hash differs from the goal's declines it. The loop survives a failover
like any other goal.

A goal that ends `success` commits its files to a read-only git repository `goal-{id}` kept in rs3's replicated
store, and serves it over HTTP for `git clone http://<host>:<port>/git/goal-{id}`. The repository has one root
commit on `refs/heads/main` holding the passing files (mode `100644`), with fixed author and committer
`rs3 <rs3@localhost> 0 +0000` and a deterministic message, so two fresh nodes running the same goal produce the same
commit id and object bytes. `GET /goals/{id}` gains `commit` (40 lowercase hex digits) and `repository`
(`"/git/goal-<id>"`), both `null` until the commit result is committed; a goal that does not pass has no repository.
The commit is the first external action: its intent is journaled before the idempotent action, then the outcome, so a
restart or failover never creates a second commit; a conflicting ref ends the goal `failed` with error
`commit_conflict`. Unsafe file names (empty, absolute, or with `..` or `.git` components) are rejected as rule
violations and fed back to the model. The dumb HTTP routes are `GET /git/goal-{id}/info/refs`, `/HEAD` and
`/objects/{xx}/{yyyy...}`; methods other than GET/HEAD answer `405`, and unknown repositories and unsafe paths answer
`404`. The repository survives restart, failover and sealing of the goal's journal stream.

With `MODEL.REPLIES` the goal runs on canned replies. With the real model (see above), the recorded seed 4,
5 iterations and budget 1024 take `add(a: number, b: number): number` to `success`, with the same GET body on two
fresh nodes (the real-model coding section of `scripts/ci-smoke.sh`, on the release binary; a debug build needs minutes):

```
curl -X POST localhost:5000/goals -d '{"kind":"code","task":"Implement the function add.","spec":"add(a: number, b: number): number returns the sum of a and b","max_iterations":5,"seed":4,"budget":1024}'
```

In T3 Code (ACP), `/code <task>` followed by a newline and the spec starts a coding goal. This works on nodes
that run `MODEL.REPLIES`. `scripts/ci-smoke.sh` runs a replayed coding goal on a 3-node release cluster, kills the leader
mid-loop, matches a single-node run and clones the goal's repository through two nodes and on one node.

## T3 Code (ACP)

`rs3 acp <url> [<url> ...]` is an Agent Client Protocol adapter that speaks JSON-RPC over stdin and stdout.
In T3 Code, set the "Local ACP command" to the binary followed by every node URL:

```
rs3 acp http://10.0.0.1:5000 http://10.0.0.2:5000 http://10.0.0.3:5000
```

The adapter holds no state of its own. Sessions and turns live in the cluster, so they survive an adapter
restart: `session/load` replays them. Each prompt becomes a turn that runs as a goal, and a node failure
mid-turn does not repeat or lose work. When no node answers, the adapter waits up to
`ACP_UNAVAILABLE_TIMEOUT` seconds (default 300) and then answers `-32001`; the goal is kept.

With the real model, text inside `<think>...</think>` goes out as `agent_thought_chunk` and the rest as
`agent_message_chunk`. Add `/no_think` to a prompt to make Qwen3 skip thinking. A turn that ends with the model's
end token stops with `end_turn`; one that uses its whole budget stops with `max_tokens`. Later turns see earlier
ones as ChatML history with the think text removed. A `/code` turn is left out of that history.

A prompt that starts with `/run <key>` runs the script stored under `<key>` as one turn, with each write applied
once. The adapter advertises `/run` as a command.

| Code | Meaning |
|------|---------|
| -32700 | parse error |
| -32600 | invalid request |
| -32601 | method not found |
| -32602 | invalid params |
| -32603 | internal error |
| -32000 | the goal failed; `data.error` is its code, such as `js_error` |
| -32001 | `cluster_unavailable`: no quorum within the timeout |
| -32002 | `turn_in_flight`: the session already has a running turn |
| -32003 | `unknown_script`: `/run` named a key that does not exist |

The adapter calls these routes, which you can also use directly. All answer 503 `goals_unavailable` without `STORAGE.PATH`.

- **`POST /sessions`** answers 201 `{"id":n}` once the session is durable.
- **`POST /sessions/{id}/turns`** with `{"turn":n,"prompt":"..."}` answers 201 `{"goal":n}`. Turns are numbered
  from 0, one after the other. Resending a recorded turn with the same prompt answers the same goal. A turn that
  skips a number or changes a recorded prompt answers 409 `turn_conflict`, and an unknown session answers 404
  `not_found`. A prompt starting `/run <key>` starts a script goal; a missing key answers 404 `not_found`
  (`script not found: /run <key>`).
- **`GET /sessions/{id}`** answers 200 `{"turns":[{"prompt":...,"goal":...}]}`, or 404.

## JavaScript ops

`PATCH /key/{key}` runs the value stored under `key` as a JavaScript script on
deno_core 0.413 (an embedded V8). The script runs on a dedicated JS worker
thread, never on an HTTP worker. It reaches the store through seven ops on
`Deno.core.ops`, for example `Deno.core.ops.op_rs3_get("k")`. There is no
bootstrap call.

| Op | Argument | Returns |
|----|----------|---------|
| `Deno.core.ops.op_rs3_list()` | none | the inner `GET /list` text, such as `[{"k" : "v"}]`, sorted by key; `[]` on an empty store |
| `Deno.core.ops.op_rs3_get(key)` | the key | its value |
| `Deno.core.ops.op_rs3_insert(json)` | a JSON object with string values, as a string (use `JSON.stringify(obj)`) | the compact echo, such as `{"k":"v"}` |
| `Deno.core.ops.op_rs3_delete(key)` | the key | the value it held |
| `Deno.core.ops.op_rs3_patch(key)` | the key | `String(result)` of that key's script, run in a fresh nested runtime |
| `Deno.core.ops.op_rs3_now()` | none | the current time in milliseconds since the Unix epoch, as a decimal string; a script goal gets the same value again when it is replayed |
| `Deno.core.ops.op_rs3_random()` | none | a random 64-bit unsigned integer as a decimal string; a script goal gets the same value again when it is replayed |

Op errors are ordinary JavaScript exceptions that a script can catch. A
missing key throws an `Error` with the message `key not found: <key>`; bad
input (malformed or wrongly shaped insert JSON, an object or symbol where a
string is expected) throws a `TypeError`. For example, the script
`try { Deno.core.ops.op_rs3_get("nope") } catch (e) { e.message }` answers
`"key not found: nope"`, and an uncaught op error answers 422 `js_error`.

### Migrating 2021 scripts

The 2021 version ran on a pre-release deno_core with a bootstrap call and
`Deno.core.opSync`. Neither exists any more:

| 2021 | Now |
|------|-----|
| `Deno.core.ops();` | delete the statement |
| `Deno.core.opSync("rs3_list", "")` | `Deno.core.ops.op_rs3_list()` |
| `Deno.core.opSync("rs3_get", key)` | `Deno.core.ops.op_rs3_get(key)` |
| `Deno.core.opSync("rs3_insert", json)` | `Deno.core.ops.op_rs3_insert(json)` |
| `Deno.core.opSync("rs3_delete", key)` | `Deno.core.ops.op_rs3_delete(key)` |
| `Deno.core.opSync("rs3_patch", key)` | `Deno.core.ops.op_rs3_patch(key)` |

A stored 2021 script now fails at the first legacy call. PATCH of
`Deno.core.ops();` and of `Deno.core.opSync("rs3_list", "")` answers:

```text
422 {"error":"js_error","message":"Uncaught TypeError: Deno.core.ops is not a function"}
422 {"error":"js_error","message":"Uncaught TypeError: Deno.core.opSync is not a function"}
```

### Worked example

`requests/fac.txt` stores the factorial script from `requests/fac.js` under
the key `fac`; the script reads its input with
`Deno.core.ops.op_rs3_get("num")`. From the repo root, against a running
server:

```sh
curl -s -X POST http://127.0.0.1:5000/insert -d '{"num":"5"}'
curl -s -X POST http://127.0.0.1:5000/insert -d @requests/fac.txt
curl -s -X PATCH http://127.0.0.1:5000/key/fac
```

The three commands print:

```text
"{\"num\":\"5\"}"
"{\"fac\":\"function factorial(n) { if (n === 0) { return 1; }return n * factorial(n - 1); }let num = Number(Deno.core.ops.op_rs3_get(\\\"num\\\").toString());factorial(num);\"}"
"120"
```

### Results

A successful PATCH answers 200 with the JSON string of `String(result)`,
where `result` is the resolved value of the script's last expression statement
(on `/v2` the body is `{"key":"<key>","result":"<String(result)>"}`):

| Script | Response body |
|--------|---------------|
| `6*20` | `"120"` |
| `let a=1;` | `"undefined"` |
| `({a:1})` | `"[object Object]"` |
| `Promise.resolve(1)` | `"1"` |
| `(async () => 6*20)()` | `"120"` |
| `0.1+0.2` | `"0.30000000000000004"` |

A returned Promise (including an `async` function's result) is awaited through
the microtask queue. A fulfilled value is stringified like a plain value; a
rejection answers 422 `js_error` with the `Uncaught ...` message of the
reason; a promise still pending after the microtask queue drains answers 422
`js_error` with the message `Uncaught Error: promise did not settle` and never
hangs. Timeout, heap, depth, cancellation and host-fault rules still apply, and
`.then` callbacks may call ops (script goals replay those ops like any other).

### The `rs3` JavaScript facade

Every runtime also gets a global frozen `rs3` object wrapping the five store
ops:

| Call | Returns |
|------|---------|
| `rs3.get(key)` | the value, like `op_rs3_get` |
| `rs3.delete(key)` | the old value, like `op_rs3_delete` |
| `rs3.patch(key)` | the nested script's result, like `op_rs3_patch` |
| `rs3.list()` | the parsed array from `op_rs3_list` |
| `rs3.insert(obj)` | serializes a plain object of string values (or takes JSON text) and returns the parsed echo object |

The methods keep the ops' errors, depth stops, logging/replay, cluster commits
and quiet-stop behaviour; after a timeout, heap stop or cancellation `list`
and `insert` return the empty string the ops return. The
`Deno.core.ops.op_rs3_*` names stay available unchanged.

### Output

`Deno.core.print(text)` writes `text` unchanged to the server's stdout, so a
script can print lines that look like rs3's own output.
`Deno.core.print(text, true)` writes an escaped line prefixed with
`js stderr: ` to stderr; `Deno.core.print("x\ny", true)` gives
`js stderr: "x\ny"`. `console.log(..)` also works and writes to the
server's stdout. Scripts are untrusted, and so is everything they print.

The full op contract (argument coercion, nested PATCH, error classes, stored
scripts after upgrading) is in [docs/js-ops.md](docs/js-ops.md).

## Limits

- **Nesting depth limit: 4**, counting the PATCHed key, so a script may nest
  `op_rs3_patch` three times. A chain of 4 scripts answers normally (`k1`
  patches `k2`, which patches `k3`, which patches `k4` = `"leaf"`, answers
  `"leaf"`); the call that would start a 5th is refused, and the PATCH answers
  422 `js_depth_limit` with the key chain:
  `{"error":"js_depth_limit","message":"PATCH nesting depth limit (4) exceeded: j1 -> j2 -> j3 -> j4 -> j5"}`.
  Sibling `op_rs3_patch` calls at the same level are not counted: a script
  that calls `op_rs3_patch` ten times in a loop and ends with `"done"` answers
  `"done"`.
- **Execution timeout: 5000 ms**, counted from the moment a JS worker picks
  the request up (time waiting in the queue does not count). The script,
  nested scripts included, is terminated and the PATCH answers 504
  `js_timeout`. If the stall is inside the host rather than in JavaScript, a
  backstop answers the same 504 2 s later.
- **V8 heap limit: 64 MiB per runtime** (`heap_limit_bytes` in `JsSettings`,
  clamped to at least 8 MiB). Every runtime of a PATCH chain (nested scripts
  included) and of a script goal is created with this limit. A script that
  allocates past it is stopped; every later op returns an empty string and
  writes nothing, and the PATCH answers 422 `js_heap_limit` with the message
  `script exceeded the 67108864 byte heap limit` (the configured byte count).
  The server process survives and the worker serves the next request. Store
  writes made before the stop stay. A script goal that hits the heap limit
  ends `failed` with error `js_heap_limit`.
- **Bounded queue: 503 `js_busy`.** The JS pool has `queue_capacity` queue
  slots (16 per worker by default). When all workers are busy and the queue
  is full, a new PATCH answers 503
  `{"error":"js_busy","message":"the JS job queue is full"}` immediately,
  runs no script and writes nothing; when the queue has room, the request
  waits and runs once a worker is free. Script goals share the JS workers
  and wait for room rather than failing.
- **Client disconnect.** If the client closes its connection while a PATCH
  is queued, the job never starts; if the script is running, it and its
  nested runtimes are terminated promptly (without waiting for the 5 s
  timeout) and the worker becomes free for the next request. Every later op
  returns an empty string and writes nothing. Cancellation is not logged as
  a timeout or script error. Script goals are not tied to the client that
  created them and are not cancelled.
- These stops are hard, even when the script catches the error. They are set
  in code (`JsSettings`) and cannot be configured at runtime.
- None of these stops rolls back writes. A script that inserts `w2` with
  `op_rs3_insert` and then loops forever answers 504, and `GET /key/w2`
  afterwards answers `"kept"`.
- Other routes keep being answered while a script runs. Other PATCH requests
  run while a JS worker is free (there is one per available CPU); otherwise
  they wait in the queue while it has room. Script goals run on the same JS
  workers, so up to `SCHEDULER.WORKERS` running script goals take workers
  away from PATCH requests.
- Without `STORAGE.PATH` the store lives in memory, so every restart
  (including systemd's restart after a crash) starts with an empty store. With
  `STORAGE.PATH`, the data is loaded again at the next start.

## Behaviour changes

Compared with the 2021 version (git tag `msc`):

- **`/list` is sorted and escaped.** Entries are sorted by key in byte order,
  and keys and values are JSON-escaped; the `" : "` spacing is kept. The `,]`
  quirk is gone (2021 listed entries in hash order, unescaped, and stripped
  every `,]`, which corrupted values containing it).
- **A missing key answers 404.** `GET`, `DELETE` and `PATCH /key/{key}` give
  404 `not_found` JSON, also on an empty store (2021 answered `"[]"` on an
  empty store and panicked otherwise).
- **`POST /insert` validates.** A body that is not JSON answers 400
  `malformed_json`, and one that is not an object of strings answers 422
  `invalid_input`; nothing is inserted (2021 panicked, possibly after
  inserting some pairs).
- **The ops are renamed** `rs3_*` → `op_rs3_*` and called as
  `Deno.core.ops.op_rs3_*(...)`, with no `Deno.core.ops()` bootstrap and no
  `opSync`. A missing key throws a catchable `Error`, and bad input a
  `TypeError` (2021 crashed the server).
- **PATCH errors have status codes:** 422 `js_error`, 422 `js_depth_limit`,
  422 `js_heap_limit`, 504 `js_timeout`, 503 `js_busy` or 500 `internal`
  (2021 panicked on a script error).
- **`/v2` store routes answer plain JSON containers** (`/v2/list` returns an
  array, not a JSON string containing JSON text), and PATCH resolves returned
  Promises (see HTTP API and JavaScript ops).
- **The depth limit, timeout, heap limit, disconnect cancellation and
  fail-fast queue are new** (see Limits).
- **Configuration is strict.** A malformed or BOM-prefixed dotenv file stops
  startup, and only the documented dotted keys (`SERVER.*`, `STORAGE.PATH`,
  `SCHEDULER.*`, `MODEL.*`, `CHECKER.*`, `CLUSTER.*`) are read (2021 ignored
  dotenv errors and merged every environment variable).
- **Startup reports errors cleanly.** The banner prints only after a
  successful bind, and a startup failure is one `error:` line with exit 1
  (2021 printed the banner before binding and panicked on errors).

## Deployment

This section runs rs3 on one Linux server with systemd, using the two example
files in `deploy/`: the unit `deploy/rs3.service` and its environment file
`deploy/rs3.conf`.

### Build

```sh
cargo build --release --locked
```

This produces `target/release/rs3`. The binary dynamically links only libc,
libm and libgcc_s; V8 is linked in statically. Build on the server, or on a
machine with the same or an older glibc. The release binary built on aarch64
(glibc 2.39) requires `GLIBC_2.34` at most; the x86_64 floor has not been
measured. The release profile in `Cargo.toml` uses thin LTO and strips
symbols.

### Install

```sh
sudo install -m 0755 target/release/rs3 /usr/local/bin/rs3
sudo install -D -m 0644 deploy/rs3.conf /etc/rs3/rs3.conf
sudo install -m 0644 deploy/rs3.service /etc/systemd/system/rs3.service
sudo systemctl daemon-reload
sudo systemctl enable --now rs3
```

### Configuration under systemd

The shipped unit passes only `SERVER.HOST` and `SERVER.PORT`, because systemd
ignores variable names that contain a dot. So `/etc/rs3/rs3.conf` holds `RS3_HOST` and
`RS3_PORT`, and the unit's `ExecStart` passes them to rs3 through env(1) as
`SERVER.HOST` and `SERVER.PORT`. Edit them there, then run
`sudo systemctl restart rs3`. Under the unit the working directory is `/`, so
rs3 reads no dotenv (`.env`) file unless one exists at `/`. The environment
wins over the values in such a file, but a malformed or unreadable `/.env`
still stops startup.

Because the unit sets no `STORAGE.PATH`, rs3 keeps its data in memory only:
every restart empties it, and the goal and session routes (and so the T3 Code
adapter) answer 503. To keep data, add `StateDirectory=rs3` to `[Service]` and
add `STORAGE.PATH=/var/lib/rs3/rs3.redb` to the `env` arguments in
`ExecStart` (not tested on a server yet). Other settings (`SCHEDULER.WORKERS`,
`MODEL.*`, `CLUSTER.*`, `AUTH.TOKEN`) also have dotted names, so pass them the
same way (for example `RS3_AUTH_TOKEN` in `/etc/rs3/rs3.conf` and
`AUTH.TOKEN=${RS3_AUTH_TOKEN}` in `ExecStart`).

### Service user and sandbox

`DynamicUser=yes` gives rs3 a transient unprivileged `rs3` user (an existing
static `rs3` user is reused), so no useradd step is needed. The service has no
capabilities, so the port must be 1024 or above. For a lower port, set
`CapabilityBoundingSet=` and `AmbientCapabilities=` to `CAP_NET_BIND_SERVICE`.

The sandbox directives are listed in the unit. Never add the memory
write-execute ban (`MemoryDenyWriteExecute=yes`): V8's JIT needs writable and
executable memory, and rs3 crashes at the first PATCH. The filter has no
`@pkey` group: rs3 runs V8's unprotected platform and must not depend on
memory protection keys (PKU) or any other feature only some x86_64 CPUs have,
so a `pkey_*` call fails with `EPERM`.

`MemoryMax=1G` together with `MemorySwapMax=0` still caps the whole service.
Each V8 runtime now has a 64 MiB heap limit (see Limits), but a PATCH chain can
nest up to 4 runtimes, every JS worker runs its own isolates, and store list
copies add memory, so the service still needs the cap. `MemorySwapMax=0`
matters on a host with swap: without it, rs3 would be swapped out past the cap
instead of killed. Reaching the cap kills rs3 inside its own cgroup instead of
other services on the host, and rs3 restarts with an empty store.

Size the value to the server. Memory use grows with the number of CPUs (rs3
runs one actix worker and one JS worker per CPU) and with the stored data:

- **Base:** about 10 MiB plus 8 MiB per CPU once every JS worker has run
  scripts (measured: 3 MiB idle, 33–43 MiB on 4 CPUs after hundreds of
  nested PATCHes with an empty store).
- **Stored data:** about 1.5× its size (keys plus values).
- **Script heaps:** each live runtime can hold up to 64 MiB; one PATCH can
  nest up to 4 runtimes, so a busy JS worker can hold up to 256 MiB in script
  heaps. A single allocating script now stops at its heap limit before
  reaching `MemoryMax=`.
- **Copies of the whole store:** each `GET /list` and each `op_rs3_list()`
  that runs at the same time briefly needs about 5× the stored data. Up to
  one of each per CPU can run at once, so the worst case is 2 × CPUs copies.
  The allocator keeps most of that memory after the burst instead of giving
  it back to the system, so one busy moment sets the level for the rest of
  the process's life.

Rule of thumb:

```text
MemoryMax ≥ 10 MiB + 8 MiB × CPUs + stored data × (2 + 12 × CPUs) + script heaps
```

Turned around, keep the stored data below
(MemoryMax − 10 MiB − 8 MiB × CPUs) / (2 + 12 × CPUs). With the shipped 1G on
a 4-CPU server that is about 20 MB. A release build on 4 CPUs with 20 MB stored
peaked at 894 MiB under repeated rounds of 4 `GET /list` plus 4
`op_rs3_list()` at once, and at 1.5 GiB (over the cap) with 50 MB stored. If
the clients never list the whole store, only the base and the 1.5× apply.
On a 64-CPU server the base alone is over 500 MiB, so raise `MemoryMax=`
there. Check the real use with
`systemctl show -p MemoryCurrent -p MemoryPeak rs3`.

### Check

```sh
systemctl status rs3
curl -s http://127.0.0.1:5000/
journalctl -u rs3
```

The curl command prints `"Welcome to rs3"`.

### Update

Rebuild, then re-install the binary with the same command as above:

```sh
sudo install -m 0755 target/release/rs3 /usr/local/bin/rs3
sudo systemctl restart rs3
```

`install` replaces the file, so it works while rs3 is running; `cp` fails with
"Text file busy". A restart empties the store when no `STORAGE.PATH` is set (the shipped unit sets none).

If `deploy/rs3.service` changed, re-install it and run
`sudo systemctl daemon-reload` before the restart. Do not re-install
`rs3.conf` over your edited copy.

### Security note

rs3 has an optional shared bearer token (`AUTH.TOKEN`). Without it, anyone who
can reach the port can store data and run JavaScript. Keep the loopback default
(`RS3_HOST=127.0.0.1`), or set `AUTH.TOKEN` and put something you control in
front of it, such as a reverse proxy with TLS. TLS is not built in, and the
token itself crosses plaintext HTTP; per-user accounts and token rotation are
not built in either.

Loopback is not private. Every local user and process can still reach rs3
on `127.0.0.1`, even behind a reverse proxy, and so can web pages open in a
browser on the same machine: `POST /insert` accepts any Content-Type, and rs3
does not check the `Host` header. Run rs3 only on a host where you trust all
of them. The unit has commented-out `IPAddressDeny=`/`IPAddressAllow=` lines
that keep it loopback-only even if `RS3_HOST` changes; a reverse proxy on the
same host still connects over loopback.

In cluster mode the nodes talk to each other over the same port through
`/raft/*` routes (`append`, `vote`, `snapshot`, `forward`, `read_index`,
`fragment/{id}`). These routes use the same bearer boundary: without
`AUTH.TOKEN` anyone who can reach a node's port can take part in the cluster's
protocol, and with it every node must set the same token. Keep the peers on a
private network either way.

### Troubleshooting

The unit uses `Type=exec`, so `systemctl enable --now rs3` reports success as
soon as `/usr/bin/env` has started, even when rs3 then exits on bad
configuration or a busy port. The check is `systemctl status rs3` plus the
curl from the Check step.

On a startup failure rs3 writes a single `error:` line, tagged `rs3`, and
exits 1. `journalctl -u rs3` shows it. For example, an empty `RS3_PORT=`
gives:

```text
rs3[<pid>]: error: invalid configuration: invalid type: string "", expected an integer for key `server.port` in the environment
```

If `/etc/rs3/rs3.conf` is missing, systemd itself logs:

```text
Failed to load environment files: No such file or directory
```

After 5 starts within 60 s the unit stops retrying, logs the line below
and stays failed. systemd counts every start in that window, not only the
failed ones, so a restart or two just before can make it give up after
fewer failures:

```text
Start request repeated too quickly.
```

Fix the file, then flush the restart counter and start rs3 again:

```sh
sudo systemctl reset-failed rs3
sudo systemctl restart rs3
```

The systemd.unit documentation (systemd 255) says: "systemctl reset-failed
will cause the restart rate counter for a service to be flushed".

A crash (for example an OOM kill at `MemoryMax=`, while a single script now
stops at its 64 MiB heap limit) restarts rs3 after 2 s (with an empty store, unless `STORAGE.PATH` is set). Repeated crashes
hit the same start limit. Because any client can trigger such a crash, a
client that crashes rs3 about six times within 60 s takes it down until an
operator runs the two commands above.

## Development

These are the checks CI runs, in the order a contributor runs them locally
(`scripts/check-workflow.py` runs inside `scripts/ci-guards.sh` as guard (g)):

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked -- --skip real_model
cargo test --locked -- real_model
cargo build --release --locked
bash scripts/ci-guards.sh
bash scripts/ci-smoke.sh
```

`scripts/ci-smoke.sh` needs the release build first: it starts
`target/release/rs3` on a free loopback port and drives it with curl. It also runs
generation and script goals through three `kill -9` restarts and checks that their
output is identical and every write is applied once.

Also run the guard self-test locally; CI does not run it:

```sh
bash scripts/test-ci-guards.sh
```

CI in `.github/workflows/ci.yml` runs two parallel jobs on GitHub's
`ubuntu-26.04` x86_64 runner. `ci` runs the repo guards, `cargo fmt --check`,
clippy and the tests except the real-model ones (`-- --skip real_model`).
`model` runs the real-model tests (`-- real_model`), the release build and the
release smoke. The release smoke runs the same unprotected V8 platform as the
tests and the binary, so no build depends on memory protection keys (PKU).
The guards reject lint suppression, ignored tests, legacy op syntax, a direct
V8 platform selection and a second v8 in the dependency graph.
`scripts/check-workflow.py`
pins the workflow to its canonical lines, so change both together.

## License

rs3 is released under the MIT license; see `LICENSE`.
