#!/usr/bin/env bash
# Start, stop or inspect one node of an rs3 cluster that spans several hosts (RS-16).
#
# usage: scripts/cluster-node.sh start|stop|kill|status|wipe ID [PEERS_FILE]
#
# PEERS_FILE (default: cluster.peers in the current directory) holds the cluster's peer list on
# one line, the same on every host: 1=host:port,2=host:port,3=host:port. Node ID listens on the
# host:port listed for it, so use an address the other hosts reach (e.g. a Tailscale IP).
#
#   start   start node ID in the background and wait until it answers GET / (at most 60 s);
#           refused when the node's data was created with a different peer list (wipe it first)
#   stop    SIGTERM, then SIGKILL after 10 s; kill: SIGKILL at once (a crash, for tests)
#   status  print whether node ID runs, its pid, and whether it is the leader
#   wipe    delete node ID's database and log (the node must be stopped)
#
# Env: RS3_BIN (default: target/release/rs3 of this checkout); RS3_CLUSTER_DIR (default:
# ~/.local/state/rs3-cluster), which holds nodeID/{rs3.redb,rs3.log,rs3.pid}. Other rs3 settings
# pass through the environment, e.g. `env CLUSTER.SHRINK_AFTER=30 scripts/cluster-node.sh start 1`.
# stop and kill signal only the pid this script recorded, never a process found by name.
set -euo pipefail

usage() { sed -n '4p' "$0" | sed 's/^# //' >&2; exit 2; }
[ $# -ge 2 ] || usage
cmd=$1 id=$2 peers_file=${3:-cluster.peers}
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
bin=${RS3_BIN:-$root/target/release/rs3}
dir=${RS3_CLUSTER_DIR:-$HOME/.local/state/rs3-cluster}/node$id
pidf=$dir/rs3.pid

peers=$(tr -d '[:space:]' <"$peers_file")
addr=$(tr ',' '\n' <<<"$peers" | sed -n "s/^$id=//p")
[ -n "$addr" ] || { echo "node $id is not in $peers_file" >&2; exit 1; }
url=http://$addr

pid() { cat "$pidf" 2>/dev/null; }
running() { [ -n "$(pid)" ] && kill -0 "$(pid)" 2>/dev/null; }

stop() { # stop SIGNAL: signal the recorded pid and wait until it is gone
  running || { echo "node $id is not running"; rm -f "$pidf"; return; }
  local p; p=$(pid)
  kill "-$1" "$p"
  for _ in $(seq 100); do kill -0 "$p" 2>/dev/null || break; sleep 0.1; done
  if kill -0 "$p" 2>/dev/null; then kill -KILL "$p"; sleep 0.2; fi
  rm -f "$pidf"
  echo "node $id stopped (pid $p, SIG$1)"
}

case $cmd in
start)
  if running; then echo "node $id already runs (pid $(pid))"; exit 0; fi
  [ -x "$bin" ] || { echo "no rs3 binary at $bin (cargo build --release --locked)" >&2; exit 1; }
  # A node keeps the membership it was first started with in its database and ignores a changed
  # CLUSTER.PEERS, so refuse a peer list that differs from the one this node's data belongs to.
  if [ -f "$dir/peers" ] && [ "$(cat "$dir/peers")" != "$peers" ]; then
    echo "node $id's data in $dir belongs to the peer list $(cat "$dir/peers");" \
      "wipe it first or use another RS3_CLUSTER_DIR" >&2
    exit 1
  fi
  mkdir -p "$dir"
  echo "$peers" >"$dir/peers"
  # The working directory is the node's own, so no .env of the checkout is read. With a systemd
  # user manager the node gets its own scope, so it outlives the session (or agent) that started
  # it; setsid alone does not survive a session whose processes are cleaned up when it ends.
  detach=(setsid)
  if systemctl --user show-environment >/dev/null 2>&1; then
    detach=(systemd-run --user --scope --quiet --collect "--unit=rs3-cluster-node$id-$$" setsid)
  fi
  (cd "$dir" && exec "${detach[@]}" env "SERVER.HOST=${addr%:*}" "SERVER.PORT=${addr##*:}" \
    "STORAGE.PATH=$dir/rs3.redb" "CLUSTER.NODE_ID=$id" "CLUSTER.PEERS=$peers" \
    "$bin" >>rs3.log 2>&1 </dev/null) &
  echo $! >"$pidf"
  for _ in $(seq 600); do
    if [ "$(curl -s -m 1 "$url/" || true)" = "\"Welcome to rs3\"" ]; then
      echo "node $id runs at $url (pid $(pid), dir $dir)"; exit 0
    fi
    running || { echo "node $id exited; last log lines:" >&2; tail -n 20 "$dir/rs3.log" >&2; exit 1; }
    sleep 0.1
  done
  echo "node $id does not answer at $url after 60 s; see $dir/rs3.log" >&2; exit 1 ;;
stop) stop TERM ;;
kill) stop KILL ;;
status)
  if running; then
    code=$(curl -s -o /dev/null -w '%{http_code}' -m 2 -X POST "$url/raft/read_index" || true)
    role=follower; [ "$code" = 200 ] && role=leader
    echo "node $id runs at $url (pid $(pid)), $role"
  else
    echo "node $id is not running"; exit 1
  fi ;;
wipe)
  if running; then echo "node $id runs; stop it first" >&2; exit 1; fi
  rm -rf "$dir"; echo "node $id wiped ($dir)" ;;
*) usage ;;
esac
