#!/usr/bin/env bash
# Check a running rs3 cluster that spans several hosts (RS-16), over HTTP only.
#
# usage: scripts/cluster-check.sh [PEERS_FILE]   (default: cluster.peers; format as in cluster-node.sh)
#
# Run it from any host that reaches every node. It checks, and prints `ok` or `FAIL` for each:
#   1. which nodes answer GET / with "Welcome to rs3" (a JSON string); a node that does not is
#      reported `down` and left out of the later checks, which fail without a majority up.
#      Exactly one of the nodes that are up is the leader.
#   2. a key written through each node reads back through every node; then it is deleted
#   3. a script goal and a 2000-token generation goal created through different nodes finish,
#      and every node returns the same status and output for them
#   4. every node ends up holding a fragment of the generation goal's sealed output (skipped
#      while a node is down: sealing waits until every member is back)
# Every wait has a deadline. Exit status: the number of failed checks.
# Keys and goals are new on each run (keys start with rs16_<time>), so runs do not clash.
set -euo pipefail

peers=$(tr -d '[:space:]' <"${1:-cluster.peers}")
mapfile -t ids < <(tr ',' '\n' <<<"$peers" | cut -d= -f1)
mapfile -t urls < <(tr ',' '\n' <<<"$peers" | cut -d= -f2 | sed 's|^|http://|')
n=${#urls[@]}
run=rs16_$(date +%s)
failures=0
ok() { echo "ok   $*"; }
fail() { echo "FAIL $*"; failures=$((failures + 1)); }

# req METHOD URL [BODY]: prints "STATUS BODY"; status 000 when the node does not answer.
req() {
  local out
  out=$(curl -s -m 10 -w '\n%{http_code}' -X "$1" "$2" ${3:+--data-binary "$3"} 2>/dev/null) || true
  echo "${out##*$'\n'} ${out%$'\n'*}"
}

# until_ok SECONDS CMD...: rerun CMD every 0.5 s until it succeeds; fails after SECONDS.
until_ok() {
  local end=$((SECONDS + $1)); shift
  until "$@"; do [ $SECONDS -lt $end ] || return 1; sleep 0.5; done
}

leaders() {
  local i count=0
  for i in "${!urls[@]}"; do
    [ "$(req POST "${urls[i]}/raft/read_index" | cut -d' ' -f1)" = 200 ] && count=$((count + 1))
  done
  echo $count
}

# 1. which nodes are up, one leader among them
all=$n up_ids=() up_urls=()
for i in "${!urls[@]}"; do
  got=$(req GET "${urls[i]}/")
  if [ "$got" = "200 \"Welcome to rs3\"" ]; then
    ok "node ${ids[i]} answers at ${urls[i]}"; up_ids+=("${ids[i]}"); up_urls+=("${urls[i]}")
  else
    echo "down node ${ids[i]} at ${urls[i]}: $got"
  fi
done
ids=("${up_ids[@]}") urls=("${up_urls[@]}") n=${#up_urls[@]}
if [ $((2 * n)) -le "$all" ]; then fail "only $n of $all nodes up, no majority"; exit "$failures"; fi
one_leader() { [ "$(leaders)" = 1 ]; }
until_ok 30 one_leader && ok "exactly one leader" || fail "leaders: $(leaders), want 1"

# 2. write through each node, read through every node
for i in "${!urls[@]}"; do
  key=${run}_w${ids[i]} value=from${ids[i]}
  insert() { [ "$(req POST "${urls[i]}/insert" "{\"$key\":\"$value\"}" | cut -d' ' -f1)" = 200 ]; }
  if ! until_ok 30 insert; then fail "insert $key through node ${ids[i]}"; continue; fi
  before=$failures
  for j in "${!urls[@]}"; do
    got=$(req GET "${urls[j]}/key/$key")
    [ "$got" = "200 \"$value\"" ] || fail "$key through node ${ids[i]}, read through node ${ids[j]}: $got"
  done
  [ "$failures" = "$before" ] && ok "write through node ${ids[i]} reads back through all $n nodes"
  req DELETE "${urls[i]}/key/$key" >/dev/null
done

# 3. goals created through different nodes finish with the same result on every node
goal() { req POST "$1/goals" "$2" | sed -n 's/^201 {"id":\([0-9]*\)}$/\1/p'; }
same_done() { # same_done ID: every node answers the same done/failed body
  local id=$1 first="" i body
  for i in "${!urls[@]}"; do
    body=$(req GET "${urls[i]}/goals/$id")
    case $body in "200 "*'"status":"done"'* | "200 "*'"status":"failed"'*) ;; *) return 1 ;; esac
    body=$(sed 's/,"node":[0-9]*//' <<<"$body")
    [ -z "$first" ] && first=$body
    [ "$body" = "$first" ] || return 1
  done
}
req POST "${urls[0]}/insert" "{\"${run}_job\":\"6*7\"}" >/dev/null
script_id=$(goal "${urls[0]}" "{\"priority\":0,\"script\":\"${run}_job\"}")
gen_id=$(goal "${urls[n - 1]}" '{"priority":0,"budget":2000,"seed":11,"prompt":"rs16"}')
if [ -z "$script_id" ] || [ -z "$gen_id" ]; then
  fail "goal creation (script id '${script_id}', generation id '${gen_id}')"
else
  if until_ok 60 same_done "$script_id" &&
    [ "$(req GET "${urls[0]}/goals/$script_id" | grep -c '"output":"42"')" = 1 ]; then
    ok "script goal $script_id: output 42 on all $n nodes"
  else
    fail "script goal $script_id: $(req GET "${urls[0]}/goals/$script_id")"
  fi
  if until_ok 120 same_done "$gen_id" &&
    req GET "${urls[0]}/goals/$gen_id" | grep -q '"status":"done"'; then
    ok "generation goal $gen_id: identical 2000-token output on all $n nodes"
  else
    fail "generation goal $gen_id differs or did not finish"
  fi
fi
req DELETE "${urls[0]}/key/${run}_job" >/dev/null

# 4. the generation output is sealed: every node keeps a fragment
sealed() {
  local i
  for i in "${!urls[@]}"; do
    req GET "${urls[i]}/goals/$gen_id/storage" | grep -q '"holds":"fragment"' || return 1
  done
}
if [ "$n" != "$all" ]; then
  echo "skip sealing check: $((all - n)) node(s) down"
elif [ -n "$gen_id" ] && until_ok 120 sealed; then
  ok "goal $gen_id sealed: every node holds a fragment"
  for i in "${!urls[@]}"; do echo "     node ${ids[i]}: $(req GET "${urls[i]}/goals/$gen_id/storage")"; done
else
  fail "goal ${gen_id:-?} not sealed on every node within 120 s"
  for i in "${!urls[@]}"; do echo "     node ${ids[i]}: $(req GET "${urls[i]}/goals/$gen_id/storage")"; done
fi

echo "$failures failed"
exit "$failures"
