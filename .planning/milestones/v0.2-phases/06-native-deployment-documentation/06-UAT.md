---
status: testing
phase: 06-native-deployment-documentation
source: [06-VERIFICATION.md, 06-01-SUMMARY.md]
started: 2026-10-21T11:50:00Z
updated: 2026-12-02T09:00:00Z
audit_acknowledged:
  milestone: v0.2
  at: 2026-10-21
  gap_snapshot: "testing::scenarios=7"
---

## Current Test

number: 2
name: The same unit on an x86_64 CPU with PKU (seccomp `@system-service @pkey`)
expected: |
  Test 1 repeated on an x86_64 host with memory protection keys, including a nested PATCH; both answer "120",
  no SIGSYS or EPERM from pkey_alloc / pkey_mprotect.
awaiting: an x86_64 machine with PKU (RS-6)

## Tests

### 1. Operator UAT — the root-only unit on a real server

expected: On a Linux server with systemd, as root, install with the five README Deployment lines (`sudo install -m 0755 target/release/rs3 /usr/local/bin/rs3`, `sudo install -D -m 0644 deploy/rs3.conf /etc/rs3/rs3.conf`, `sudo install -m 0644 deploy/rs3.service /etc/systemd/system/rs3.service`, `sudo systemctl daemon-reload`, `sudo systemctl enable --now rs3`). Then `systemctl status rs3` is active; `curl -s http://127.0.0.1:5000/` answers `"Welcome to rs3"`; `curl -s -X POST http://127.0.0.1:5000/insert -d '{"m":"6*20"}'` then `curl -s -X PATCH http://127.0.0.1:5000/key/m` answers `"120"`; `ps -o user= -p "$(systemctl show -p MainPID --value rs3)"` is not root; `journalctl -u rs3 | grep -c 'status=31/SYS'` is 0; `systemd-analyze security rs3` reports about 1.5. This proves the root-only directives (DynamicUser, ProtectSystem/Home, PrivateTmp/Devices, ProtectKernel*, ProtectProc, empty capability sets, MemoryMax/MemorySwapMax), which the user manager on the dev host refuses or ignores.
result: pass
date: 2026-12-02
machine: oc-bastion, aarch64, Ubuntu 24.04, kernel 7.0.0-1017-oracle, systemd 255 (255.4-1ubuntu8.19), glibc 2.39, 4 CPUs
evidence: five README install lines run verbatim with sudo; active (running), enabled, user rs3 (DynamicUser), Seccomp 2 / NoNewPrivs 1 / CapEff 0, MemoryMax 1G / swap max 0B; GET / = "Welcome to rs3", PATCH m (6*20) = "120", nested PATCH n (op_rs3_patch) = "120"; status=31/SYS count 0; `systemd-analyze security rs3.service` 1.5 OK; listens on 127.0.0.1:5000 only; restarted after `systemctl kill -s KILL` (NRestarts=1) (RS-5)

### 2. The same unit on an x86_64 CPU with PKU (seccomp `@system-service @pkey`)

expected: Repeat test 1 on an x86_64 host whose CPU has memory protection keys, including a nested PATCH (store `n` = `Deno.core.ops.op_rs3_patch("m")` and PATCH `/key/n`). Both answer `"120"`, and there is no SIGSYS or EPERM failure from `pkey_alloc` / `pkey_mprotect`. All seccomp evidence so far is from aarch64, which has no PKU.
result: [pending]

### 3. README Update and Troubleshooting commands with sudo

expected: On the real server, `sudo install -m 0755 target/release/rs3 /usr/local/bin/rs3` over the running binary followed by `sudo systemctl restart rs3` replaces it; then break `/etc/rs3/rs3.conf` (e.g. `RS3_PORT=`), restart, observe `Start request repeated too quickly.` after 5 failed starts, fix the file, and recover with `sudo systemctl reset-failed rs3 && sudo systemctl restart rs3`. All as documented (reset-failed is cited from systemd.unit 255, not live-run).
result: pass
date: 2026-12-02
machine: oc-bastion, aarch64, kernel 7.0.0-1017-oracle, systemd 255
evidence: `sudo install -m 0755 target/release/rs3 /usr/local/bin/rs3` over the running binary (exit 0, no "Text file busy") then `sudo systemctl restart rs3`: new PID, active, store empty as documented; `RS3_PORT=` gave the documented `error: invalid configuration: invalid type: string "" ...` line, then `Start request repeated too quickly.`; a restart before reset-failed was refused; after fixing the file `sudo systemctl reset-failed rs3` + `sudo systemctl restart rs3` brought it back active (reset-failed now live-run). Note: the start limit counts every start in 60 s, including the earlier good ones, so here it hit after 3 failed starts, not 5 as the README says (RS-5)

### 4. MemoryMax= sizing paragraph (decision)

expected: Read Readme.md "Service user and sandbox" (the MemoryMax= sizing paragraph) against the verifier's measurements on a 4-CPU host with a 20 MB store (1 GET /list +77 MB; 4 concurrent GET /list +307 MB; 4 concurrent PATCH op_rs3_list +324 MB; both together +400 MB, about 20x the store). Either accept the "rough" rule as is, or reword the concurrency bound to count GET /list (actix workers) and op_rs3_list() (JS workers) separately, which tightens it to about MemoryMax / (1 + 8 x CPUs) in the worst case.
result: pass
resolution: reworded (RS-7); the old rule was too loose, see evidence
source: operator (agent run on the owner's machine)
evidence: "Measured 2026-12-01 on oc-bastion (aarch64, 4 CPUs, kernel 7.0.0-1017-oracle) with the cgroup's memory.current/memory.peak. Installed rs3 service (empty store): 5 MiB idle, about 35 MiB current / 43 MiB peak after about 1,000 PATCHes (nested op_rs3_patch and a 100k-element array), stable after the first few hundred. Hand-started release build of fdc0793 in its own user scope on 127.0.0.1:18470, stored data inserted in 256 KiB chunks (1 KiB values): 20 MB stored -> 32 MiB after insert; 1 GET /list peak 133 MiB; 4 concurrent GET /list peak 418 MiB; 4 concurrent PATCH op_rs3_list peak 445 MiB; 4 GET /list + 4 op_rs3_list at once peak 571 MiB, rising to 894 MiB after 10 such rounds (current stays about 655 MiB, the allocator keeps the memory); 50 MB stored -> the same sequence peaked at 1544 MiB, over the shipped 1G. So each concurrent full-store copy costs about 5x the stored data, GET /list and op_rs3_list count separately (2 x CPUs), and the old rule MemoryMax / (1 + 4 x CPUs) (about 60 MB on 1G/4 CPUs) was too loose. Readme.md and deploy/rs3.service now give: MemoryMax >= 10 MiB + 8 MiB x CPUs + stored data x (2 + 12 x CPUs), i.e. about 20 MB of data for 1G on 4 CPUs." (RS-7)

### 5. README readability for a newcomer

expected: Read Readme.md end to end as a newcomer; it is enough to build, configure, run, call, deploy and extend rs3 without reading the source.
result: pass
source: agent read-through (RS-8), 2026-12-02
evidence: "A fresh agent read Readme.md end to end as a newcomer and checked it against the code at 15fcf04 and live runs (in-memory node, STORAGE.PATH node with restart, 3-node loopback cluster). Every key/value row held except the 413 casing. Fixed in the RS-8 PR: an overview of the two layers, the fast test command and model download, the missing config keys, 405 vs 404, the 413 text, six missing error codes, /goals/checker without storage, /goals/generated and /goals/{id}/storage, reason and node fields, coding goals need a model, session turn numbering and 409, the seven ops, console.log, restart wording with STORAGE.PATH, the systemd unit has no STORAGE.PATH (with how to add it), the /raft/* routes in the security note, the two-job CI, and the known bug that PATCH writes are not replicated in a cluster (tracked separately)."

### 6. Remote CI on this HEAD

expected: After the operator pushes `modernize-toolchain`, the GitHub Actions `CI` run on ubuntu-26.04 is green with zero annotations (guards, fmt, clippy, 216 tests, release build, release smoke).
result: [pending]

### 7. Judgment-tier prohibitions (non-authoritative verifier verdicts)

expected: Confirm the six verdicts in 06-VERIFICATION.md "Prohibitions" hold: (1) no claim that the root-only directives, non-root user or x86_64 PKU were verified; (2) loopback by default with the no-auth warning present; (3) no history rewrite, `msc` intact, MSc-era paths untouched, no push, no git config change; (4) unchanged behaviour not presented as a change, and only observed bodies documented (the 500 and dotenv lines are labelled as taken from the code); (5) the docs never claim stdout is escaped, that scripts cannot forge output, or that the limits are runtime-configurable; (6) no ci.yml or scripts edits, and run examples bind 127.0.0.1.
result: [pending]

## Summary

total: 7
passed: 4
issues: 0
pending: 3
skipped: 0
blocked: 0

## Gaps
