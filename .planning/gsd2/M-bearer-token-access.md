# Milestone: bearer-token access boundary

Read `AGENTS.md` and `docs/distributed-design.md` first. M010 (workspace snapshots and backup)
is complete. RS-35 proposal A was chosen automatically for M011 under the standing GSD
auto-mode rule on 2027-01-02. The legacy v0 and `/v2` HTTP routes, snapshots, JS ops, git
repositories, goals, sessions, cluster and ACP behaviour must keep working unchanged when no
token is configured. Tests use dummy tokens created in code; no real secrets or credentials
are needed for this milestone.

## Goal

rs3 gets an optional shared bearer-token boundary so a cluster or a single node can be exposed
beyond loopback without keeping its HTTP and Raft surfaces open to anyone on the network:

- an optional token is configured with `AUTH.TOKEN`; when unset, rs3 behaves exactly as before;
- every HTTP route (legacy, `/v2`, snapshots, git, goals, sessions, ACP and Raft) requires
  `Authorization: Bearer <token>` when the token is configured;
- Raft peer calls and fragment downloads carry the token, so a protected cluster works;
- `rs3 acp` reads `AUTH.TOKEN` and sends it to every node it talks to;
- the token is compared in constant time, validated at startup, never logged, and never
  echoed in an error body.

## Facts to build on

- **Configuration.** `src/config.rs` reads dotenv and environment into one lowercased map
  through `CONFIG_KEYS` and `merge_dotenv_env`; `Settings::from_map` is how unit tests build
  settings without the environment. Add a top-level `auth.token` key loaded into an
  `AuthSettings`/`AuthToken` type. Keep the token out of `Debug` output (redact it) and out of
  startup, request or error log lines. Unset means no authentication. An explicitly set token
  must be 1 to 256 visible ASCII bytes (`0x21..=0x7E`); anything else is a startup
  configuration error naming `AUTH.TOKEN`. Do not add a new dependency.
- **HTTP middleware.** `src/main.rs` builds `App::new().wrap(middleware::from_fn(rs3::http::log::request_log))`
  and configures `rs3::http::configure` plus the Raft routes. The auth middleware must wrap
  both the ordinary routes and the Raft routes, and run before every handler (so an
  unauthenticated write, PATCH or snapshot upload stores nothing and starts no work). Keep
  the request log seeing unauthorised requests with status 401. `src/http/error.rs::ApiError`
  renders the JSON contract `{"error","message"}`; add `unauthorized` with status 401, and
  answer `WWW-Authenticate: Bearer`. Parse `Authorization` as the scheme `Bearer` (case-
  insensitive scheme) plus the exact token; any other scheme, missing header, empty or wrong
  token is 401. Use a constant-time byte comparison.
- **Raft network and routes.** `src/raft/network.rs` posts JSON to `/raft/append`, `/raft/vote`,
  `/raft/snapshot` and `/raft/forward`, and fetches fragments with
  `GET /raft/fragment/{stream}`. Add the bearer header to every peer call and fragment fetch.
  Thread the token through the `Node`/`Network`/`Tuning` construction from the settings. The
  fragment fetch helper is shared with the sealing/assignment code. All `/raft/*` routes are
  under the same HTTP auth middleware in the binary.
- **ACP client.** `rs3 acp <url>...` in `src/acp.rs` builds one `reqwest::Client` and sends
  every JSON-RPC-backed HTTP call through `Nodes::attempt`. Read `AUTH.TOKEN` from the
  environment in `run`, validate it with the same rule, and add the bearer header once per
  request. Unset keeps the current behaviour. Do not put the token on the command line.
- **Logging.** `src/http/log.rs` logs method, path, status and duration only; never add
  headers or token values. `scripts/quality.sh quick` runs guards, fmt, clippy `-D warnings`,
  tests, line coverage at least 90% and CRAP at most 15. No `#[allow]`, `#[ignore]`,
  `#[expect]` or `rustfmt::skip`; `.github/workflows/ci.yml` is pinned.
- **Tests.** Unit tests can cover config parsing and the middleware; behavioural tests go
  through the real binary and public HTTP/ACP API. `tests/common/mod.rs` `Server` sends raw
  HTTP requests over TCP; add a way to send an `Authorization` header (and optionally derive
  it from `AUTH.TOKEN` in the server env so `Cluster::start_with` with a shared token works).
  `tests/common/acp.rs` drives the ACP stdio adapter. `tests/common/cluster.rs` starts real
  clusters (`Cluster::start_with` passes env to every node). Keep every wait bounded.

## Required behaviour

### AUTH-01: optional token configuration

- `AUTH.TOKEN` is read like the other dotted keys (case-insensitive, dotenv and environment,
  environment wins). Unset (the default) means no authentication and no change to any existing
  behaviour, route, body or error.
- An explicitly set token must be 1 to 256 visible ASCII bytes; empty, whitespace-containing,
  non-ASCII, control-character or over-long values fail startup with an `error:` line naming
  `AUTH.TOKEN` and exit 1.
- The token never appears in `Debug` representations, startup lines, request logs, error
  bodies or ACP stdio output, and is never passed on a command line.

### AUTH-02: HTTP bearer boundary

- With a token configured, every HTTP route requires `Authorization: Bearer <token>`. The
  scheme is matched case-insensitively; the token bytes must match exactly.
- Missing header, another scheme, an empty token or a wrong token answer 401 with
  `application/json` body `{"error":"unauthorized","message":"..."}` and the header
  `WWW-Authenticate: Bearer`. The same rule applies to legacy routes (`/`, `/ip`, `/insert`,
  `/list`, `/key/{key}`, `PATCH /key/{key}`), `/v2` routes, `/v2/snapshots`, `/git/*`,
  `/goals*`, `/sessions*` and `/raft/*`.
- Authentication runs before the handler: an unauthorised write, delete, PATCH, goal or
  snapshot upload changes nothing, starts no JS job and writes no database row. The request
  log line for a 401 still records method, path, status 401 and duration, with no token.
- With the correct token, every route family keeps its exact existing behaviour.

### AUTH-03: Raft peers and protected cluster

- Raft peer RPCs (`/raft/append`, `/raft/vote`, `/raft/snapshot`, `/raft/forward`) and
  `/raft/fragment/{stream}` downloads send the configured bearer token.
- A 3-node cluster whose nodes all set the same `AUTH.TOKEN` elects a leader, replicates a
  store write and a goal, and keeps serving through survivors after the leader is killed.
- A peer call or fragment request without the token or with a wrong token answers 401 and
  changes nothing; a node configured with a different token cannot join or serve the cluster.

### AUTH-04: ACP client token

- `rs3 acp` reads `AUTH.TOKEN` from its environment, validates it like the server and sends
  `Authorization: Bearer <token>` on every request to every node. An invalid value fails the
  adapter startup with an error before it speaks the protocol.
- Against a protected node or cluster, the ACP adapter completes initialize and a session
  turn; without or with a wrong token the node answers 401 and the adapter does not expose
  the store contents.

### DOCS-01: documentation

- `Readme.md` documents `AUTH.TOKEN` (sources, default off, validation), the
  `Authorization: Bearer` header, the 401 `unauthorized` JSON body and `WWW-Authenticate`
  header, that every route including Raft is protected, that all cluster nodes and the ACP
  adapter need the same token, and that HTTP traffic is still plaintext so TLS or a trusted
  private network is required; include a short configuration example.
- `docs/distributed-design.md` records the access boundary: all HTTP and Raft traffic shares
  one optional bearer token, compared in constant time and never logged; TLS, accounts and
  rotation are out of scope.

### REG-01: regression

- With `AUTH.TOKEN` unset, all existing v0 and `/v2` routes, JS ops and limits, snapshots,
  git goals, goals and replay, sessions, cluster sealing and ACP behaviour keep passing
  unchanged.
- `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
  mutant.

## Acceptance tests

All are behavioural and go through the public HTTP/ACP API with bounded waits:

1. Config: unset token starts normally; a valid token starts; empty, whitespace, non-ASCII
   and over-long tokens exit 1 naming `AUTH.TOKEN`; the token does not appear in startup or
   request logs.
2. Single node with a token: every route family without a header, with another scheme and
   with a wrong token answers 401 JSON `unauthorized` plus `WWW-Authenticate: Bearer`; a
   refused insert/PATCH/snapshot leaves the store and snapshot list unchanged; the correct
   token works for all route families.
3. Protected cluster: three nodes with one shared token elect a leader, replicate a write and
   a goal, and succeed after killing the leader; a direct `/raft/*` or fragment request
   without the token answers 401; a node with a different token is refused.
4. ACP: with `AUTH.TOKEN` set, the adapter initialises and runs a session against a protected
   node; with a wrong token the call is refused with 401; invalid token configuration fails
   startup.
5. `scripts/quality.sh quick` passes and changed-Rust mutation testing kills every viable
   mutant.

## Out of scope

| Feature | Reason |
|---|---|
| TLS or encryption | Separate work; documentation states the token travels over plaintext HTTP and needs a trusted network or proxy |
| Per-user accounts, roles or external identity providers | A single shared token is the minimal fleet precondition |
| Token rotation or multiple active tokens | Not needed for the first boundary |
| Changing the running systemd unit on oc-bastion | Running-server changes wait for the owner |
| Changing the store, snapshot, goal or cluster protocols | Only the access boundary is added |
| `OPS-03` extra CI jobs | `.github/workflows/ci.yml` is pinned by the repository guards |
