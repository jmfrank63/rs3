#!/usr/bin/env bash
# Release-binary smoke for CI and local use (D-06). Exercises the production (protected)
# V8 platform path: target/release/rs3 is built without dev-dependency features.
# Env: CI_SMOKE_ROOT (default: this script's parent directory), RS3_BIN (default
# target/release/rs3), RS3_SMOKE_PORT (default: a free 127.0.0.1 port).
#
# Asserts, each with the exact status code and the exact body bytes:
#   GET /                   -> 200 "Welcome to rs3"
#   POST /insert m, boom    -> 200  (m = 6*20, boom = throw new Error("boom"))
#   PATCH /key/m            -> 200 "120"  (stored script run in V8)
#   PATCH /key/boom         -> 422 {"error":"js_error","message":"Uncaught Error: boom"}
#   GET / after JS error    -> 200 "Welcome to rs3", and the server process is still alive
#   POST /insert me, loop   -> 200  (me patches itself, loop = while(true){})
#   PATCH /key/me           -> 422 {"error":"js_depth_limit","message":"PATCH nesting depth limit (4)
#                              exceeded: me -> me -> me -> me -> me"}  (one line in the real body)
#   PATCH /key/loop         -> sent in the background; while it runs:
#     GET /                 -> 200 "Welcome to rs3"
#     PATCH /key/m          -> 200 "120" before the loop answers (only when nproc >= 2, because
#                              the pool has one JS worker per core; skipped with a note otherwise)
#   PATCH /key/loop         -> 504 {"error":"js_timeout","message":"script exceeded the 5000 ms
#                              execution limit"}, at least 4900 ms and under 6500 ms after it was sent,
#                              answered by the watchdog: the server log holds the worker's line
#                              'error: js timeout in "loop" after 5000 ms' and no backstop line
#                              ('JS worker did not reply')
#   PATCH /key/m            -> 200 "120" after the timeout, and the server process is still alive
#   POST /insert grow       -> 200 (grow inserts marker then allocates in V8)
#   PATCH /key/grow         -> 422 {"error":"js_heap_limit","message":"script exceeded the 67108864
#                              byte heap limit"}, the marker survives and the server process is alive
# Then, on a stored database (generation seeds 11 and 22 with budget 2000, a 40-pass script goal
# `job` that appends to `trail` and bumps `count`; CI_SMOKE_SPIN tunes its JIT-proof spin):
#   reference run           -> both generation outputs, which differ
#   3 x kill -9 and restart -> status 137, goal ids still exist, no committed progress shrinks, each
#                              generation output is a prefix of its reference, trail is 0,1,...,n-1,
#   after the last restart  -> all three goals done; generation output equals the reference byte for
#                              byte (2000 words); script output and count are 40; trail is exact
# Then, on a fresh 3-node cluster, `rs3 acp` drives initialize, session/new and one session/prompt
#   while the leader is kill -9'd after the first chunk: JSON-RPC 2.0 lines only, at least one chunk
#   after the kill, stopReason max_tokens, one turn in GET /sessions/{id}, and the streamed text equals
#   that turn's goal output byte for byte.
#   coding goal (replayed type-error then fix reply): on one node it ends success; on a fresh
#     3-node cluster the leader is killed after the first iteration commits, and the GET body
#     after failover equals the single-node body byte for byte (success, 2 iterations).
#     A passing goal's git repository is cloned with the real git CLI on one node and through
#     two cluster nodes; the file and commit id match.
# The release binary uses the default JS limits: nesting depth 4, a 5000 ms timeout and a 64 MiB
# heap limit. They are set in code; there is no environment knob, so the timeout check waits
# about 5 s. The release
# binary and the debug test builds run the same unprotected V8 platform, so no build depends on
# memory protection keys (PKU). The backstop answers the
# same 504 body at about 7000 ms (timeout + 2 s grace) when the watchdog fails to terminate the
# script, so the window ends below it, and the log must show that the worker itself returned
# the timed-out job (it writes its timeout line only then), which proves that worker was freed.
# A server that dies fails the smoke with its exit status, whether it dies during startup or
# during a request. V8 isolates are created lazily on the JS workers, so a crash shows up at
# the first script execution (PATCH /key/m), not at startup: look for "server died (status 139)".
set -euo pipefail
ROOT="${CI_SMOKE_ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
cd "$ROOT"
BIN="${RS3_BIN:-target/release/rs3}"
PORT="${RS3_SMOKE_PORT:-$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')}"
BASE="http://127.0.0.1:${PORT}"
LOG="$(mktemp)"
LOOP_OUT="$(mktemp)"
DIR="$(mktemp -d)"
PID=""
LOOP_PID=""
CPIDS=()

# stop_server: SIGTERM, then SIGKILL after 5 s, so a hung graceful shutdown cannot block the job.
stop_server() {
  local i
  [[ -n "$PID" ]] || return 0
  kill "$PID" 2>/dev/null || true
  for i in $(seq 1 50); do kill -0 "$PID" 2>/dev/null || break; sleep 0.1; done
  kill -9 "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
  PID=""
}

# cleanup: stop the server. A still-running background request (LOOP_PID) is killed and reaped first.
cleanup() {
  if [[ -n "$LOOP_PID" ]]; then
    kill "$LOOP_PID" 2>/dev/null || true
    wait "$LOOP_PID" 2>/dev/null || true
  fi
  stop_server
  local p
  for p in ${CPIDS[@]+"${CPIDS[@]}"}; do kill -9 "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; done
  rm -rf "$LOG" "$LOOP_OUT" "$DIR"
}
trap cleanup EXIT

# status_msg STATUS: "(status N)", plus a hint for 139 (SIGSEGV).
status_msg() {
  printf '(status %s)' "$1"
  if (( $1 == 139 )); then printf '; SIGSEGV: the server process crashed'; fi
}

# server_exit_note: if the server process has exited, reap it and set NOTE to its exit status,
# else set NOTE to "". Runs in the main shell (wait only works there). A crashing server may
# still be exiting when curl sees the dropped connection, so allow it up to 2 s.
server_exit_note() {
  NOTE=""
  [[ -n "$PID" ]] || return 0
  local st=0 i
  for i in $(seq 1 20); do kill -0 "$PID" 2>/dev/null || break; sleep 0.1; done
  if ! kill -0 "$PID" 2>/dev/null; then
    wait "$PID" || st=$?
    PID=""
    NOTE="; server died $(status_msg "$st")"
  fi
}

# fail MSG: report MSG (plus the server's exit status if it died), dump the log, exit 1.
fail() {
  server_exit_note
  echo "ci-smoke: FAIL: $*${NOTE}" >&2
  echo "--- server log ---" >&2
  cat "$LOG" >&2 || true
  exit 1
}

[[ -x "$BIN" ]] || fail "$BIN missing; run cargo build --release --locked first"
if (exec 3<>"/dev/tcp/127.0.0.1/${PORT}") 2>/dev/null; then fail "port ${PORT} already in use"; fi

# start_server [NAME=VALUE...]: start the server in the background (PID), appending to LOG, and wait
# until GET / answers. Config only through the process environment, inline here and never in the
# workflow. Bash cannot export dotted names, so use env; env -i also keeps the run hermetic.
# Readiness: GET / never touches V8, so a V8 crash normally surfaces at the first PATCH instead
# (see server_exit_note, which every failure runs). A server that dies during startup fails.
start_server() {
  local ready=0 deadline status
  env -i PATH="$PATH" SERVER.HOST=127.0.0.1 SERVER.PORT="$PORT" "$@" "$BIN" >>"$LOG" 2>&1 &
  PID=$!
  deadline=$((SECONDS + 30))
  while (( SECONDS < deadline )); do
    if ! kill -0 "$PID" 2>/dev/null; then
      status=0; wait "$PID" || status=$?
      PID=""
      fail "server exited during startup $(status_msg "$status")"
    fi
    if body=$(curl -s --fail --max-time 2 "$BASE/"); then ready=1; break; fi
    sleep 0.1
  done
  (( ready )) || fail "server not ready on ${BASE} after 30s"
  [[ "$body" == '"Welcome to rs3"' ]] || fail "GET / body: ${body}"
  echo "ci-smoke: ok   GET / -> \"Welcome to rs3\""
}

start_server

# req METHOD PATH [BODY]: one request; sets CODE (last output line) and BODY (the rest).
req() {
  local out
  local -a data=()
  if (( $# > 2 )); then data=(--data-binary "$3"); fi
  out=$(curl -sS --max-time 30 -w $'\n%{http_code}' -X "$1" ${data[@]+"${data[@]}"} "$BASE$2") \
    || fail "$1 $2: transport error"
  CODE="${out##*$'\n'}"
  BODY="${out%$'\n'*}"
}

req POST /insert '{"m":"6*20","boom":"throw new Error(\"boom\")"}'
[[ "$CODE" == "200" ]] || fail "POST /insert -> ${CODE} ${BODY}"
echo "ci-smoke: ok   POST /insert -> 200"

req PATCH /key/m
[[ "$CODE" == "200" && "$BODY" == '"120"' ]] || fail "PATCH /key/m -> ${CODE} ${BODY}"
echo "ci-smoke: ok   PATCH /key/m -> 200 \"120\""

req PATCH /key/boom
[[ "$CODE" == "422" && "$BODY" == '{"error":"js_error","message":"Uncaught Error: boom"}' ]] \
  || fail "PATCH /key/boom -> ${CODE} ${BODY}"
echo "ci-smoke: ok   PATCH /key/boom -> 422 js_error"

req GET /
[[ "$CODE" == "200" && "$BODY" == '"Welcome to rs3"' ]] || fail "GET / after JS error -> ${CODE} ${BODY}"
kill -0 "$PID" 2>/dev/null || fail "server died after JS error"
echo "ci-smoke: ok   GET / after JS error -> 200, server alive"

# Depth limit (default 4): a key that patches itself is stopped at the fifth level.
req POST /insert '{"me":"Deno.core.ops.op_rs3_patch(\"me\")","loop":"while(true){}"}'
[[ "$CODE" == "200" ]] || fail "POST /insert me, loop -> ${CODE} ${BODY}"
echo "ci-smoke: ok   POST /insert me, loop -> 200"

req PATCH /key/me
[[ "$CODE" == "422" && "$BODY" == '{"error":"js_depth_limit","message":"PATCH nesting depth limit (4) exceeded: me -> me -> me -> me -> me"}' ]] \
  || fail "PATCH /key/me -> ${CODE} ${BODY}"
echo "ci-smoke: ok   PATCH /key/me -> 422 js_depth_limit"

# Timeout (default 5000 ms): a never-ending script runs in the background while other
# requests are answered. Its output (body, newline, status code) lands in LOOP_OUT.
curl -sS --max-time 30 -w $'\n%{http_code}' -X PATCH "$BASE/key/loop" >"$LOOP_OUT" &
LOOP_PID=$!
LOOP_START=$(date +%s%3N)
sleep 0.5

req GET /
[[ "$CODE" == "200" && "$BODY" == '"Welcome to rs3"' ]] || fail "GET / during a runaway PATCH -> ${CODE} ${BODY}"
echo "ci-smoke: ok   GET / during a runaway PATCH -> 200"

CPUS=$(nproc)
if (( CPUS >= 2 )); then
  req PATCH /key/m
  [[ "$CODE" == "200" && "$BODY" == '"120"' ]] || fail "PATCH /key/m during a runaway PATCH -> ${CODE} ${BODY}"
  # The loop must still be running: its curl has not exited and has written nothing yet.
  kill -0 "$LOOP_PID" 2>/dev/null && [[ ! -s "$LOOP_OUT" ]] \
    || fail "PATCH /key/loop answered before PATCH /key/m: $(cat "$LOOP_OUT")"
  echo "ci-smoke: ok   PATCH /key/m during a runaway PATCH -> 200 \"120\""
else
  echo "ci-smoke: skip PATCH /key/m during a runaway PATCH (nproc ${CPUS})"
fi

loop_rc=0
wait "$LOOP_PID" || loop_rc=$?
LOOP_MS=$(( $(date +%s%3N) - LOOP_START ))
LOOP_PID=""
(( loop_rc == 0 )) || fail "PATCH /key/loop: transport error (curl status ${loop_rc})"
loop_raw=$(cat "$LOOP_OUT")
LOOP_CODE="${loop_raw##*$'\n'}"
LOOP_BODY="${loop_raw%$'\n'*}"
[[ "$LOOP_CODE" == "504" && "$LOOP_BODY" == '{"error":"js_timeout","message":"script exceeded the 5000 ms execution limit"}' ]] \
  || fail "PATCH /key/loop -> ${LOOP_CODE} ${LOOP_BODY} after ${LOOP_MS} ms"
(( LOOP_MS >= 4900 && LOOP_MS < 6500 )) \
  || fail "PATCH /key/loop -> 504 after ${LOOP_MS} ms (expected 4900 to 6499 ms; about 7000 ms means the backstop answered, not the watchdog)"
# The worker writes its timeout line only once the terminated job returned, before it replies.
grep -qF 'error: js timeout in "loop" after 5000 ms' "$LOG" \
  || fail "PATCH /key/loop -> 504, but the worker did not log the timeout: the watchdog did not terminate the script"
if grep -qF 'JS worker did not reply' "$LOG"; then
  fail "the backstop answered PATCH /key/loop; the watchdog did not terminate the script"
fi
echo "ci-smoke: ok   PATCH /key/loop -> 504 js_timeout after ${LOOP_MS} ms, terminated by the watchdog"

req PATCH /key/m
[[ "$CODE" == "200" && "$BODY" == '"120"' ]] || fail "PATCH /key/m after the timeout -> ${CODE} ${BODY}"
kill -0 "$PID" 2>/dev/null || fail "server died after the timeout"
echo "ci-smoke: ok   PATCH /key/m after the timeout -> 200 \"120\", server alive"

# Heap limit (default 64 MiB): an allocating script stops with 422 js_heap_limit, writes
# committed before the stop stay, and the server process survives and serves the next request.
GROW='Deno.core.ops.op_rs3_insert("{\"marker\":\"1\"}"); let a=[]; while(true) a.push("x".repeat(1<<20))'
req POST /insert "$(python3 -I -c 'import json,sys; print(json.dumps({"grow": sys.argv[1]}))' "$GROW")"
[[ "$CODE" == "200" ]] || fail "POST /insert grow -> ${CODE} ${BODY}"
echo "ci-smoke: ok   POST /insert grow -> 200"

req PATCH /key/grow
[[ "$CODE" == "422" && "$BODY" == '{"error":"js_heap_limit","message":"script exceeded the 67108864 byte heap limit"}' ]] \
  || fail "PATCH /key/grow -> ${CODE} ${BODY}"
kill -0 "$PID" 2>/dev/null || fail "server died after the heap limit"
req GET /key/marker
[[ "$CODE" == "200" && "$BODY" == '"1"' ]] || fail "GET /key/marker after heap limit -> ${CODE} ${BODY}"
req GET /
[[ "$CODE" == "200" && "$BODY" == '"Welcome to rs3"' ]] || fail "GET / after heap limit -> ${CODE} ${BODY}"
req PATCH /key/m
[[ "$CODE" == "200" && "$BODY" == '"120"' ]] || fail "PATCH /key/m after heap limit -> ${CODE} ${BODY}"
echo "ci-smoke: ok   PATCH /key/grow -> 422 js_heap_limit, writes kept, server alive"

# ---- Goals through kill -9 (release binary, protected V8 platform) ----
SPIN="${CI_SMOKE_SPIN:-10000000}"
ITERS=40
BUDGET=2000
SCRIPT="const get=(k)=>Deno.core.ops.op_rs3_get(k);const insert=(o)=>Deno.core.ops.op_rs3_insert(JSON.stringify(o));let x=0;for(let i=0;i<${ITERS};i++){const n=Number(get('count'));const t=get('trail');insert({count:String(n+1),trail:t+i+','});for(let s=0;s<${SPIN};s++)x=(x*31+s)|0;}x===0.5?'x':get('count')"

# jf JSON FIELD: print a top-level field of a JSON document (no jq).
jf() { python3 -I -c 'import json,sys; v=json.loads(sys.argv[1])[sys.argv[2]]; print(v if isinstance(v,str) else json.dumps(v))' "$1" "$2"; }

# goal ID: print the goal JSON, or fail.
goal() {
  req GET "/goals/$1"
  [[ "$CODE" == "200" ]] || fail "GET /goals/$1 -> ${CODE} ${BODY}"
  printf '%s' "$BODY"
}

# new_goal JSON: create a goal and print its id.
new_goal() {
  req POST /goals "$1"
  [[ "$CODE" == "201" ]] || fail "POST /goals $1 -> ${CODE} ${BODY}"
  jf "$BODY" id
}

# wait_done ID: poll to done under a 30 s deadline; fail with the JSON if failed. Prints the goal JSON.
wait_done() {
  local g st dl=$((SECONDS + 30))
  while (( SECONDS < dl )); do
    g=$(goal "$1"); st=$(jf "$g" status)
    [[ "$st" != "failed" ]] || fail "goal $1 failed: ${g}"
    if [[ "$st" == "done" ]]; then printf '%s' "$g"; return 0; fi
    sleep 0.1
  done
  fail "goal $1 not done after 30s: $(goal "$1")"
}

# Phase 1: reference outputs, from a fast uninterrupted server.
stop_server
start_server STORAGE.PATH="$DIR/ref.db" MODEL.TOKENS_PER_SECOND=1000000
REF11=$(jf "$(wait_done "$(new_goal "{\"priority\":0,\"budget\":${BUDGET},\"seed\":11,\"prompt\":\"p\"}")")" output)
REF22=$(jf "$(wait_done "$(new_goal "{\"priority\":0,\"budget\":${BUDGET},\"seed\":22,\"prompt\":\"p\"}")")" output)
[[ -n "$REF11" && "$REF11" != "$REF22" ]] || fail "reference outputs for seeds 11 and 22 must be non-empty and differ"
stop_server
echo "ci-smoke: ok   reference generation outputs differ by seed"

# Phase 2: two generation goals and a script goal run at once and are killed 3 times.
start_server STORAGE.PATH="$DIR/rs3.db" MODEL.TOKENS_PER_SECOND=500 SCHEDULER.WORKERS=3
req POST /insert "$(python3 -I -c 'import json,sys; print(json.dumps({"count":"0","trail":"","job":sys.argv[1]}))' "$SCRIPT")"
[[ "$CODE" == "200" ]] || fail "POST /insert count, trail, job -> ${CODE} ${BODY}"
G1=$(new_goal "{\"priority\":0,\"budget\":${BUDGET},\"seed\":11,\"prompt\":\"p\"}")
G2=$(new_goal "{\"priority\":0,\"budget\":${BUDGET},\"seed\":22,\"prompt\":\"p\"}")
GS=$(new_goal '{"priority":0,"script":"job"}')

# observe: sets O1, O2 (generation outputs) and TRAIL after checking them against the references
# and the exact write sequence, and N (trail entries); the script and generation goals must not be done.
observe() {
  local g1 g2 gs
  g1=$(goal "$G1"); g2=$(goal "$G2"); gs=$(goal "$GS")
  O1=$(jf "$g1" output); O2=$(jf "$g2" output)
  [[ "$REF11" == "$O1"* ]] || fail "goal $G1 output is not a prefix of its reference: ${g1}"
  [[ "$REF22" == "$O2"* ]] || fail "goal $G2 output is not a prefix of its reference: ${g2}"
  req GET /key/trail; [[ "$CODE" == "200" ]] || fail "GET /key/trail -> ${CODE} ${BODY}"

  TRAIL="${BODY#\"}"; TRAIL="${TRAIL%\"}"
  N=$(grep -o ',' <<<"$TRAIL" | wc -l)
  [[ "$TRAIL" == "$(python3 -I -c 'import sys; print("".join(f"{i}," for i in range(int(sys.argv[1]))),end="")' "$N")" ]] \
    || fail "trail is not 0,1,...,n-1, : ${TRAIL}"
  for g in "$g1" "$g2" "$gs"; do
    [[ "$(jf "$g" status)" != "failed" ]] || fail "a goal failed: ${g}"
  done
  OBS_STATUS="$(jf "$g1" status) $(jf "$g2" status) $(jf "$gs" status)"
}

L1=0; L2=0; LN=0
for round in 1 2 3; do
  dl=$((SECONDS + 30))
  while :; do
    observe
    if (( ${#O1} > L1 && ${#O2} > L2 && N > LN )); then break; fi
    (( SECONDS < dl )) || fail "round ${round}: goals did not advance (generation ${#O1}/${#O2} > ${L1}/${L2}, trail ${N} > ${LN})"
    sleep 0.05
  done
  if (( round == 3 )) && [[ "$OBS_STATUS" == *done* ]]; then fail "a goal finished before the last kill (${OBS_STATUS})"; fi
  L1=${#O1}; L2=${#O2}; LN=$N
  kill -0 "$PID" 2>/dev/null || fail "server died before kill ${round}"
  kill -9 "$PID"
  st=0; { wait "$PID"; } 2>/dev/null || st=$?
  PID=""
  (( st == 137 )) || fail "kill ${round}: expected status 137, got $(status_msg "$st")"
  start_server STORAGE.PATH="$DIR/rs3.db" MODEL.TOKENS_PER_SECOND=500 SCHEDULER.WORKERS=3
  for id in "$G1" "$G2" "$GS"; do goal "$id" >/dev/null; done
  observe
  (( ${#O1} >= L1 && ${#O2} >= L2 && N >= LN )) || fail "kill ${round}: committed progress shrank (${#O1}/${#O2}/${N} < ${L1}/${L2}/${LN})"
  echo "ci-smoke: ok   kill -9 ${round}: restarted, goals intact, progress kept (${#O1}/${#O2} chars, ${N} writes)"
done

# Phase 3: everything finishes with the exact outputs and exactly-once writes.
D1=$(wait_done "$G1"); D2=$(wait_done "$G2"); DS=$(wait_done "$GS")
[[ "$(jf "$D1" output)" == "$REF11" ]] || fail "goal $G1 output differs from its reference: ${D1}"
[[ "$(jf "$D2" output)" == "$REF22" ]] || fail "goal $G2 output differs from its reference: ${D2}"
WORDS=$(wc -w <<<"$REF11")
(( WORDS == BUDGET )) || fail "generation output has ${WORDS} words, expected ${BUDGET}"
echo "ci-smoke: ok   generation goals equal their references byte for byte (${BUDGET} words)"
[[ "$(jf "$DS" output)" == "$ITERS" ]] || fail "script goal output: ${DS}"
req GET /key/count; [[ "$CODE" == "200" && "$BODY" == "\"${ITERS}\"" ]] || fail "count -> ${CODE} ${BODY}"
req GET /key/trail
[[ "$BODY" == "\"$(python3 -I -c 'import sys; print("".join(f"{i}," for i in range(int(sys.argv[1]))),end="")' "$ITERS")\"" ]] \
  || fail "trail after the script finished: ${BODY}"
echo "ci-smoke: ok   script goal wrote each of ${ITERS} entries exactly once through 3 kills"

# ---- 3-node release cluster with a leader kill ----
stop_server
CITERS=5
CBUDGET=2000
CSCRIPT="const get=(k)=>Deno.core.ops.op_rs3_get(k);const insert=(o)=>Deno.core.ops.op_rs3_insert(JSON.stringify(o));for(let i=0;i<${CITERS};i++){const n=Number(get('count'));const t=get('trail');insert({count:String(n+1),trail:t+i+','});const e=Date.now()+1000;while(Date.now()<e){}}get('count')"
CDIR="$DIR"
CRATE=200
# cnodes N: allocate N free ports into CPORTS and build PEERS for an N-node cluster.
cnodes() {
  CPORTS=($(python3 -I -c 'import socket,sys; ss=[socket.socket() for _ in range(int(sys.argv[1]))]
for s in ss: s.bind(("127.0.0.1", 0))
print(*[s.getsockname()[1] for s in ss])' "$1"))
  PEERS=""
  local i
  for i in "${!CPORTS[@]}"; do PEERS+="${PEERS:+,}$((i + 1))=127.0.0.1:${CPORTS[$i]}"; done
}
cnodes 3

# cstart I [NAME=VALUE...]: start cluster node I (0-based) in the background, with extra env; its pid
# goes to CPIDS[I].
cstart() {
  local i=$1
  shift
  env -i PATH="$PATH" SERVER.HOST=127.0.0.1 SERVER.PORT="${CPORTS[$i]}" CLUSTER.NODE_ID=$((i + 1)) \
    CLUSTER.PEERS="$PEERS" STORAGE.PATH="$CDIR/node$((i + 1)).db" MODEL.TOKENS_PER_SECOND="$CRATE" \
    "$@" "$BIN" >>"$LOG" 2>&1 &
  CPIDS[$i]=$!
}

# creq I METHOD PATH [BODY]: one request to cluster node I; sets CODE and BODY.
creq() {
  local out i=$1
  shift
  local -a data=()
  if (( $# > 2 )); then data=(--data-binary "$3"); fi
  out=$(curl -sS --max-time 30 -w $'\n%{http_code}' -X "$1" ${data[@]+"${data[@]}"} "http://127.0.0.1:${CPORTS[$i]}$2") \
    || { CODE=000; BODY="transport error"; return 0; }
  CODE="${out##*$'\n'}"
  BODY="${out%$'\n'*}"
}

# cwhen I METHOD PATH [BODY]: creq until the cluster answers (not 503), under a 60 s deadline.
cwhen() {
  local dl=$((SECONDS + 60)) i=$1
  while :; do
    creq "$@"
    [[ "$CODE" != 503 && "$CODE" != 000 ]] && return 0
    (( SECONDS < dl )) || fail "node $((i + 1)) $2 $3 unavailable: ${CODE} ${BODY}"
    sleep 0.2
  done
}

# cleader [EXCLUDE]: print the index of the node that leads (read_index answers 200), 60 s deadline.
cleader() {
  local dl=$((SECONDS + 60)) i
  while (( SECONDS < dl )); do
    for i in "${!CPORTS[@]}"; do
      [[ "$i" != "${1:-}" ]] || continue
      creq "$i" POST /raft/read_index
      if [[ "$CODE" == 200 ]]; then echo "$i"; return 0; fi
    done
    sleep 0.2
  done
  fail "no cluster leader within 60 s"
}

# cwait_done I ID [SECONDS]: poll goal ID through node I to done under a deadline (default 60 s).
# Prints its JSON.
cwait_done() {
  local dl=$((SECONDS + ${3:-60})) st
  while (( SECONDS < dl )); do
    cwhen "$1" GET "/goals/$2"
    [[ "$CODE" == 200 ]] || fail "GET /goals/$2 -> ${CODE} ${BODY}"
    st=$(jf "$BODY" status)
    [[ "$st" != "failed" ]] || fail "cluster goal $2 failed: ${BODY}"
    if [[ "$st" == "done" ]]; then printf '%s' "$BODY"; return 0; fi
    sleep 0.2
  done
  fail "cluster goal $2 not done after ${3:-60}s: ${BODY}"
}

for i in "${!CPORTS[@]}"; do cstart "$i"; done
cwhen 0 POST /insert "$(python3 -I -c 'import json,sys; print(json.dumps({"count":"0","trail":"","job":sys.argv[1]}))' "$CSCRIPT")"
[[ "$CODE" == 200 ]] || fail "cluster POST /insert -> ${CODE} ${BODY}"
LEADER=$(cleader)
echo "ci-smoke: ok   3-node cluster up, leader is node $((LEADER + 1))"
cwhen 0 POST /goals "{\"priority\":0,\"budget\":${CBUDGET},\"seed\":11,\"prompt\":\"p\"}"
[[ "$CODE" == 201 ]] || fail "cluster POST /goals generation -> ${CODE} ${BODY}"
CG=$(jf "$BODY" id)
cwhen 1 POST /goals '{"priority":0,"script":"job"}'
[[ "$CODE" == 201 ]] || fail "cluster POST /goals script -> ${CODE} ${BODY}"
CS=$(jf "$BODY" id)

# Wait until the script has written once and the generation goal has output, then kill the leader.
dl=$((SECONDS + 60))
while :; do
  cwhen 0 GET /key/count; CNT="$BODY"
  cwhen 0 GET "/goals/$CG"; GOUT=$(jf "$BODY" output)
  [[ "$CNT" != '"0"' && -n "$GOUT" ]] && break
  (( SECONDS < dl )) || fail "cluster goals did not start (count ${CNT})"
  sleep 0.2
done
kill -9 "${CPIDS[$LEADER]}"
wait "${CPIDS[$LEADER]}" 2>/dev/null || true
CPIDS[$LEADER]=""
LIVE=$(( (LEADER + 1) % ${#CPORTS[@]} ))
NEWLEADER=$(cleader "$LEADER")
echo "ci-smoke: ok   killed leader node $((LEADER + 1)) (kill -9); new leader is node $((NEWLEADER + 1))"

CD1=$(cwait_done "$LIVE" "$CG"); CDS=$(cwait_done "$LIVE" "$CS")
[[ "$(jf "$CD1" output)" == "$REF11" ]] || fail "cluster generation output differs from the single-node reference: ${CD1}"
[[ "$(jf "$CDS" output)" == "$CITERS" ]] || fail "cluster script goal output: ${CDS}"
TRAIL5="$(python3 -I -c 'import sys; print("".join(f"{i}," for i in range(int(sys.argv[1]))),end="")' "$CITERS")"
for i in "${!CPORTS[@]}"; do
  [[ "$i" != "$LEADER" ]] || continue
  cwhen "$i" GET /key/count; [[ "$BODY" == "\"${CITERS}\"" ]] || fail "node $((i + 1)) count -> ${CODE} ${BODY}"
  cwhen "$i" GET /key/trail; [[ "$BODY" == "\"${TRAIL5}\"" ]] || fail "node $((i + 1)) trail -> ${CODE} ${BODY}"
done
echo "ci-smoke: ok   cluster generation goal equals the reference; script wrote each of ${CITERS} entries exactly once after the leader kill"

# Stop the 3-node survivors before the 5-node cluster starts.
for i in "${!CPIDS[@]}"; do
  [[ -z "${CPIDS[$i]}" ]] || { kill -9 "${CPIDS[$i]}" 2>/dev/null || true; wait "${CPIDS[$i]}" 2>/dev/null || true; }
done
CPIDS=()

# ---- ACP adapter on a fresh 3-node cluster, leader killed mid-turn ----
CDIR="$DIR/acp"
mkdir -p "$CDIR"
cnodes 3
for i in "${!CPORTS[@]}"; do cstart "$i"; done
LEADER=$(cleader)
ACPURLS=()
for p in "${CPORTS[@]}"; do ACPURLS+=("http://127.0.0.1:${p}"); done
ACPOUT=$(timeout 120 python3 -I - "$BIN" "${CPIDS[$LEADER]}" "$LOG" "${ACPURLS[@]}" <<'PY'
import json, os, subprocess, sys
binary, leader, log, urls = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4:]
with open(log, "ab") as err:
    adapter = subprocess.Popen([binary, "acp", *urls], stdin=subprocess.PIPE,
                               stdout=subprocess.PIPE, stderr=err)
def send(i, method, params):
    adapter.stdin.write((json.dumps({"jsonrpc": "2.0", "id": i, "method": method, "params": params}) + "\n").encode())
    adapter.stdin.flush()
chunks, after_kill, killed = [], 0, False
def read_until(i):
    global after_kill, killed
    for line in adapter.stdout:
        m = json.loads(line)
        assert m.get("jsonrpc") == "2.0", line
        if m.get("method") == "session/update":
            u = m["params"]["update"]
            if u["sessionUpdate"] == "agent_message_chunk":
                chunks.append(u["content"]["text"])
                if killed:
                    after_kill += 1
                else:
                    os.kill(leader, 9)
                    killed = True
        elif m.get("id") == i:
            assert "error" not in m, line
            return m["result"]
    raise SystemExit("adapter closed stdout before answering %d" % i)
try:
    send(1, "initialize", {"protocolVersion": 1})
    read_until(1)
    send(2, "session/new", {"cwd": "/", "mcpServers": []})
    session = read_until(2)["sessionId"]
    send(3, "session/prompt", {"sessionId": session, "prompt": [{"type": "text", "text": "p"}]})
    result = read_until(3)
    assert killed and after_kill >= 1, "leader kill did not fall inside the turn"
    assert result["stopReason"] == "max_tokens", result
    print(json.dumps({"session": session, "text": "".join(chunks)}))
finally:
    adapter.stdin.close()
    adapter.wait(timeout=10)
PY
) || fail "ACP turn through a leader kill failed (adapter stderr is in ${LOG})"
wait "${CPIDS[$LEADER]}" 2>/dev/null || true
CPIDS[$LEADER]=""
SURV=$(( (LEADER + 1) % 3 ))
ASESS=$(jf "$ACPOUT" session)
cwhen "$SURV" GET "/sessions/${ASESS}"
[[ "$CODE" == 200 ]] || fail "GET /sessions/${ASESS} -> ${CODE} ${BODY}"
[[ "$(python3 -I -c 'import json,sys; print(len(json.loads(sys.argv[1])["turns"]))' "$BODY")" == 1 ]] || fail "session ${ASESS} should hold exactly one turn: ${BODY}"
AGOAL=$(python3 -I -c 'import json,sys; print(json.loads(sys.argv[1])["turns"][0]["goal"])' "$BODY")
[[ "$(jf "$(cwait_done "$SURV" "$AGOAL")" output)" == "$(jf "$ACPOUT" text)" ]] || fail "ACP text differs from goal ${AGOAL} output: ${ACPOUT}"
echo "ci-smoke: ok   ACP turn on 3 nodes: leader node $((LEADER + 1)) killed mid-turn, max_tokens, streamed text equals goal ${AGOAL} output"
for i in "${!CPIDS[@]}"; do
  [[ -z "${CPIDS[$i]}" ]] || { kill -9 "${CPIDS[$i]}" 2>/dev/null || true; wait "${CPIDS[$i]}" 2>/dev/null || true; }
done
CPIDS=()

# ---- coding goal on a fresh 3-node cluster, leader killed mid-loop, equals a single-node run ----
# Replay replies: a type error first, then a correct add with a passing test (as tests/code.rs).
CODEREPLIES="$DIR/code-replies.json"
GOODFILE="$DIR/code-good.ts"
python3 -I - "$CODEREPLIES" "$GOODFILE" <<'PY'
import json, sys
def reply(src): return json.dumps({"explanation": "x", "files": {"a.ts": src}})
bad = 'const n: number = "s";\ntest("t", () => { expect(1).toEqual(1); });'
good = 'function add(a: number, b: number): number { return a + b; }\ntest("adds", () => { expect(add(1, 2)).toEqual(3); });'
open(sys.argv[1], "w").write(json.dumps([reply(bad), reply(good)]))
open(sys.argv[2], "w").write(good)
PY
CODEGOAL='{"kind":"code","task":"write add","spec":"add two numbers","max_iterations":3}'
# Slow replay so the kill lands inside the loop.
CODEENV=(MODEL.REPLIES="$CODEREPLIES" MODEL.TOKENS_PER_SECOND=20)

# Reference: one node, uninterrupted.
start_server STORAGE.PATH="$DIR/code-ref.db" "${CODEENV[@]}"
req POST /goals "$CODEGOAL"
[[ "$CODE" == 201 ]] || fail "coding reference POST /goals -> ${CODE} ${BODY}"
CRID=$(jf "$BODY" id)
dl=$((SECONDS + 60))
while :; do
  CREF=$(goal "$CRID")
  [[ "$(jf "$CREF" status)" != done ]] || break
  (( SECONDS < dl )) || fail "coding reference goal not done after 60s: ${CREF}"
  sleep 0.2
done
[[ "$(jf "$CREF" outcome)" == success ]] || fail "coding reference outcome: ${CREF}"
REFREPO=$(jf "$CREF" repository)
REFCOMMIT=$(jf "$CREF" commit)
git clone -q "http://127.0.0.1:${PORT}${REFREPO}" "$DIR/code-ref-clone" || fail "coding reference git clone failed"
cmp -s "$DIR/code-ref-clone/a.ts" "$GOODFILE" || fail "coding reference clone file differs"
[[ "$(git -C "$DIR/code-ref-clone" rev-parse HEAD)" == "$REFCOMMIT" ]] || fail "coding reference clone commit differs: $(git -C "$DIR/code-ref-clone" rev-parse HEAD) vs ${REFCOMMIT}"
[[ "$(git -C "$DIR/code-ref-clone" rev-list --count HEAD)" == 1 ]] || fail "coding reference clone has more than one commit"
[[ -z "$(git -C "$DIR/code-ref-clone" status --porcelain)" ]] || fail "coding reference clone is dirty"
stop_server
echo "ci-smoke: ok   coding goal on one node: success after a type error and a fix; git clone checked out a.ts at ${REFCOMMIT}"

CDIR="$DIR/code"
mkdir -p "$CDIR"
cnodes 3
for i in "${!CPORTS[@]}"; do cstart "$i" "${CODEENV[@]}"; done
LEADER=$(cleader)
cwhen 0 POST /goals "$CODEGOAL"
[[ "$CODE" == 201 ]] || fail "coding cluster POST /goals -> ${CODE} ${BODY}"
CCID=$(jf "$BODY" id)
# Wait until the first iteration is committed and the goal is not done, then kill the node running
# it. Its record of who runs the goal must change, which proves another node finished the loop.
dl=$((SECONDS + 60))
while :; do
  cwhen 0 GET "/goals/$CCID"
  [[ "$(jf "$BODY" status)" != done ]] || fail "coding goal finished before the kill: ${BODY}"
  [[ "$(jf "$BODY" iterations)" != "[]" ]] && break
  (( SECONDS < dl )) || fail "coding goal committed no iteration after 60s: ${BODY}"
  sleep 0.05
done
COWNER=$(jf "$BODY" node)
[[ "$COWNER" =~ ^[1-3]$ ]] || fail "coding goal has no running node: ${BODY}"
VICTIM=$((COWNER - 1))
kill -9 "${CPIDS[$VICTIM]}"
wait "${CPIDS[$VICTIM]}" 2>/dev/null || true
CPIDS[$VICTIM]=""
LIVE=$(( (VICTIM + 1) % 3 ))
NEWLEADER=$(cleader "$VICTIM")
CCDONE=$(cwait_done "$LIVE" "$CCID")
[[ "$(jf "$CCDONE" node)" != "$COWNER" ]] || fail "coding goal was not taken over from killed node ${COWNER}: ${CCDONE}"
# The cluster body also names the serving node; every other byte must match.
CCSAME=$(python3 -I -c 'import json,sys; d=json.loads(sys.argv[1]); d.pop("node", None); print(json.dumps(d))' "$CCDONE")
[[ "$CCSAME" == "$(python3 -I -c 'import json,sys; print(json.dumps(json.loads(sys.argv[1])))' "$CREF")" ]] || fail "coding goal body after the leader kill differs from the single-node run: ${CCDONE} vs ${CREF}"
[[ "$(jf "$CCDONE" outcome)" == success ]] || fail "coding cluster outcome: ${CCDONE}"
[[ "$(python3 -I -c 'import json,sys; print(len(json.loads(sys.argv[1])["iterations"]))' "$CCDONE")" == 2 ]] || fail "coding goal should have 2 iterations: ${CCDONE}"
echo "ci-smoke: ok   coding goal on 3 nodes: its node ${COWNER} killed mid-loop (leader was node $((LEADER + 1)), now node $((NEWLEADER + 1))), finished on node $(jf "$CCDONE" node), 2 iterations, success, GET body equals the single-node run"
CCREPO=$(jf "$CCDONE" repository)
CCCOMMIT=$(jf "$CCDONE" commit)
NODE_A=$LIVE
NODE_B=$(( (VICTIM + 2) % 3 ))
git clone -q "http://127.0.0.1:${CPORTS[$NODE_A]}${CCREPO}" "$DIR/code-cluster-a" || fail "coding cluster git clone through node $((NODE_A + 1)) failed"
git clone -q "http://127.0.0.1:${CPORTS[$NODE_B]}${CCREPO}" "$DIR/code-cluster-b" || fail "coding cluster git clone through node $((NODE_B + 1)) failed"
cmp -s "$DIR/code-cluster-a/a.ts" "$GOODFILE" || fail "coding cluster clone file differs"
cmp -s "$DIR/code-cluster-a/a.ts" "$DIR/code-cluster-b/a.ts" || fail "coding cluster clones through two nodes differ"
for c in "$DIR/code-cluster-a" "$DIR/code-cluster-b"; do
  [[ "$(git -C "$c" rev-parse HEAD)" == "$CCCOMMIT" ]] || fail "coding cluster clone commit differs: $(git -C "$c" rev-parse HEAD) vs ${CCCOMMIT}"
done
echo "ci-smoke: ok   coding goal clone through nodes $((NODE_A + 1)) and $((NODE_B + 1)) matches: a.ts at ${CCCOMMIT}"
for i in "${!CPIDS[@]}"; do
  [[ -z "${CPIDS[$i]}" ]] || { kill -9 "${CPIDS[$i]}" 2>/dev/null || true; wait "${CPIDS[$i]}" 2>/dev/null || true; }
done
CPIDS=()

# ---- 5-node release cluster: seal, kill two, read ----
CDIR="$DIR/five"
mkdir -p "$CDIR"
cnodes 5
for i in "${!CPORTS[@]}"; do cstart "$i"; done
LEADER=$(cleader)
echo "ci-smoke: ok   5-node cluster up, leader is node $((LEADER + 1))"
cwhen 0 POST /goals "{\"priority\":0,\"budget\":${CBUDGET},\"seed\":11,\"prompt\":\"p\"}"
[[ "$CODE" == 201 ]] || fail "5-node POST /goals -> ${CODE} ${BODY}"
FG=$(jf "$BODY" id)
[[ "$(jf "$(cwait_done 0 "$FG")" output)" == "$REF11" ]] || fail "5-node goal output differs from the reference"
for i in "${!CPORTS[@]}"; do
  dl=$((SECONDS + 60))
  while :; do
    creq "$i" GET "/goals/$FG/storage"
    if [[ "$CODE" == 200 && "$(jf "$BODY" holds)" == fragment && "$(jf "$BODY" data)" == 3 && "$(jf "$BODY" parity)" == 2 ]]; then break; fi
    (( SECONDS < dl )) || fail "node $((i + 1)) GET /goals/$FG/storage -> ${CODE} ${BODY}, expected an RS(3,2) fragment"
    sleep 0.2
  done
done
echo "ci-smoke: ok   goal sealed: RS(3,2) fragment on every node, no full copy"

# Kill -9 the leader and one follower; 3 of 5 voters stay a quorum.
LEADER=$(cleader)
OTHER=$(( (LEADER + 1) % 5 ))
for k in "$LEADER" "$OTHER"; do
  kill -9 "${CPIDS[$k]}"
  wait "${CPIDS[$k]}" 2>/dev/null || true
  CPIDS[$k]=""
done
cleader >/dev/null
for i in "${!CPORTS[@]}"; do
  [[ "$i" != "$LEADER" && "$i" != "$OTHER" ]] || continue
  cwhen "$i" GET "/goals/$FG"
  [[ "$CODE" == 200 ]] || fail "node $((i + 1)) GET /goals/$FG -> ${CODE} ${BODY}"
  [[ "$(jf "$BODY" output)" == "$REF11" ]] || fail "node $((i + 1)) sealed output differs from the reference: ${BODY:0:200}"
done
echo "ci-smoke: ok   after kill -9 of nodes $((LEADER + 1)) and $((OTHER + 1)) every survivor serves the sealed output equal to the reference"

# ---- real model: 3-node leader kill equals a single-node run ----
# fetch_model NAME URL SHA: download into the model directory unless a file with that sha256 is there.
# Keep the pinned URLs and hashes below in sync with tests/common/model.rs.
MODEL_DIR="${RS3_MODEL_DIR:-$HOME/.cache/rs3/models}"
fetch_model() {
  local f="$MODEL_DIR/$1" got
  mkdir -p "$MODEL_DIR"
  got=$(sha256sum "$f" 2>/dev/null | cut -d' ' -f1 || true)
  if [[ "$got" != "$3" ]]; then
    curl -fL -o "$f.part" "$2" || fail "$1: download from $2 failed"
    got=$(sha256sum "$f.part" | cut -d' ' -f1)
    [[ "$got" == "$3" ]] || fail "$1: sha256 expected $3, got $got"
    mv "$f.part" "$f"
  fi
  echo "ci-smoke: ok   model file $1 present, sha256 $3"
}
fetch_model Qwen3-0.6B-Q8_0.gguf \
  https://huggingface.co/Qwen/Qwen3-0.6B-GGUF/resolve/23749fefcc72300e3a2ad315e1317431b06b590a/Qwen3-0.6B-Q8_0.gguf \
  9465e63a22add5354d9bb4b99e90117043c7124007664907259bd16d043bb031
fetch_model tokenizer.json \
  https://huggingface.co/Qwen/Qwen3-0.6B/resolve/c1899de289a04d12100db370d81485cdf75e47ca/tokenizer.json \
  aeb13307a71acd8fe81861d94ad54ab689df773318809eed3cbe794b4492dae4
MGGUF="$(cd "$MODEL_DIR" && pwd)/Qwen3-0.6B-Q8_0.gguf"
MTOK="$(cd "$MODEL_DIR" && pwd)/tokenizer.json"
MENV=(MODEL.PATH="$MGGUF" MODEL.TOKENIZER="$MTOK" MODEL.THREADS=2)
MGOAL='{"priority":0,"budget":40,"seed":7,"prompt":"What is the capital of France? /no_think"}'
MSTART=$SECONDS

# Reference: one node, uninterrupted.
start_server STORAGE.PATH="$DIR/model-ref.db" "${MENV[@]}"
req POST /goals "$MGOAL"
[[ "$CODE" == 201 ]] || fail "real-model reference POST /goals -> ${CODE} ${BODY}"
MID=$(jf "$BODY" id)
dl=$((SECONDS + 240))
while :; do
  g=$(goal "$MID"); st=$(jf "$g" status)
  [[ "$st" != failed ]] || fail "real-model reference goal failed: ${g}"
  [[ "$st" != done ]] || break
  (( SECONDS < dl )) || fail "real-model reference goal not done after 240s: ${g}"
  sleep 0.5
done
MREF=$(jf "$g" output)
[[ -n "$MREF" ]] || fail "real-model reference output is empty: ${g}"
stop_server
echo "ci-smoke: ok   real-model reference run on one node: ${#MREF} chars"

# Cluster: kill -9 the leader while the goal has output but is not done.
CDIR="$DIR/model"
mkdir -p "$CDIR"
cnodes 3
for i in "${!CPORTS[@]}"; do cstart "$i" "${MENV[@]}"; done
LEADER=$(cleader)
cwhen 0 POST /goals "$MGOAL"
[[ "$CODE" == 201 ]] || fail "real-model cluster POST /goals -> ${CODE} ${BODY}"
MCID=$(jf "$BODY" id)
dl=$((SECONDS + 240))
while :; do
  cwhen 0 GET "/goals/$MCID"
  [[ "$(jf "$BODY" status)" != failed ]] || fail "real-model cluster goal failed: ${BODY}"
  [[ "$(jf "$BODY" status)" != done ]] || fail "real-model goal finished before the leader kill: ${BODY}"
  [[ -z "$(jf "$BODY" output)" ]] || break
  (( SECONDS < dl )) || fail "real-model cluster goal produced no output after 240s: ${BODY}"
  sleep 0.1
done
kill -9 "${CPIDS[$LEADER]}"
wait "${CPIDS[$LEADER]}" 2>/dev/null || true
CPIDS[$LEADER]=""
LIVE=$(( (LEADER + 1) % 3 ))
NEWLEADER=$(cleader "$LEADER")
echo "ci-smoke: ok   real-model goal running; killed leader node $((LEADER + 1)) (kill -9); new leader is node $((NEWLEADER + 1))"
MOUT=$(jf "$(cwait_done "$LIVE" "$MCID" 240)" output)
[[ "$MOUT" == "$MREF" ]] || fail "real-model cluster output differs from the single-node reference: cluster ${MOUT} / reference ${MREF}"
echo "ci-smoke: ok   real-model cluster output equals the single-node reference byte for byte ($((SECONDS - MSTART)) s for the model section)"
for i in "${!CPIDS[@]}"; do
  [[ -z "${CPIDS[$i]}" ]] || { kill -9 "${CPIDS[$i]}" 2>/dev/null || true; wait "${CPIDS[$i]}" 2>/dev/null || true; }
done
CPIDS=()

# ---- real-model coding goal: two fresh single nodes, side by side ----
# Seed 4 with 5 iterations and a 1024-token budget was found by scanning seeds 1..7: Qwen3-0.6B
# writes add(a, b) with a passing test in 2 iterations. The debug build needs minutes for this, so
# it runs here on the release binary and not in cargo test.
KGOAL='{"kind":"code","task":"Implement the function add.","spec":"add(a: number, b: number): number returns the sum of a and b","max_iterations":5,"seed":4,"budget":1024}'
KSTART=$SECONDS
cnodes 2
for i in 0 1; do
  env -i PATH="$PATH" SERVER.HOST=127.0.0.1 SERVER.PORT="${CPORTS[$i]}" STORAGE.PATH="$DIR/code-model-$i.db" \
    "${MENV[@]}" "$BIN" >>"$LOG" 2>&1 &
  CPIDS[$i]=$!
done
KIDS=()
for i in 0 1; do
  cwhen "$i" POST /goals "$KGOAL"
  [[ "$CODE" == 201 ]] || fail "real-model coding POST /goals on node $i -> ${CODE} ${BODY}"
  KIDS[$i]=$(jf "$BODY" id)
done
KBODY=()
dl=$((SECONDS + 600))
for i in 0 1; do
  while :; do
    creq "$i" GET "/goals/${KIDS[$i]}"
    [[ "$(jf "$BODY" status)" != failed ]] || fail "real-model coding goal failed on node $i: ${BODY}"
    [[ "$(jf "$BODY" status)" != done ]] || break
    (( SECONDS < dl )) || fail "real-model coding goal not done after 600s on node $i: ${BODY}"
    sleep 1
  done
  KBODY[$i]=$BODY
done
[[ "${KBODY[0]}" == "${KBODY[1]}" ]] || fail "real-model coding goal differs between two fresh nodes: ${KBODY[0]} vs ${KBODY[1]}"
[[ "$(jf "${KBODY[0]}" outcome)" == success ]] || fail "real-model coding goal outcome: ${KBODY[0]}"
KTESTS=$(python3 -I -c 'import json,sys; t=json.loads(sys.argv[1])["iterations"][-1]["tests"]; print(len(t) if t and all(x["passed"] for x in t) else 0)' "${KBODY[0]}")
(( KTESTS > 0 )) || fail "real-model coding goal's last iteration has no passing tests: ${KBODY[0]}"
echo "ci-smoke: ok   real-model coding goal: success with ${KTESTS} passing test(s), identical GET body on two fresh nodes ($((SECONDS - KSTART)) s)"
for i in "${!CPIDS[@]}"; do
  [[ -z "${CPIDS[$i]}" ]] || { kill -9 "${CPIDS[$i]}" 2>/dev/null || true; wait "${CPIDS[$i]}" 2>/dev/null || true; }
done
CPIDS=()

echo "ci-smoke: OK (${BIN}, port ${PORT})"
