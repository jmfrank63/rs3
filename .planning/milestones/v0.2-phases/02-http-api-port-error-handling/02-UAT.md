---
status: complete
phase: 02-http-api-port-error-handling
source: [02-VERIFICATION.md]
started: 2026-10-20T19:35:00Z
updated: 2026-12-01T19:07:13Z
audit_acknowledged:
  milestone: v0.2
  at: 2026-10-21
  gap_snapshot: "testing::scenarios=2"
---

## Current Test

[testing complete]

## Tests

### 1. Malformed dotenv file stops startup (live binary)

expected: In an empty directory under /home/t3code, create a .env with `SERVER.HOST=127.0.0.1` and the broken line `SERVER.PORT 5000`, then run `env -i PATH="$PATH" /home/t3code/rs3/Projects/rs3/target/debug/rs3` from it. Expect exit code 1, exactly one stderr line starting `error: invalid configuration: .env: Error parsing line:`, no startup banner, no panic.
result: pass
source: operator
evidence: "Operator run reported 2026-10-21: binary under `env -i` in a directory whose .env contained the broken line `SERVER.PORT 5000`. Output was exactly one line, `error: invalid configuration: .env: Error parsing line: 'SERVER.PORT 5000', error at line index: 12`, exit 1, no banner, no panic."

### 2. Valid dotenv file with stray keys configures /ip

expected: Use a .env with `SERVER.HOST=127.0.0.1`, `SERVER.PORT=18469`, `SERVER=x` and `OTHER=1`. Run the binary under `env -i PATH="$PATH"`, then `curl -s http://127.0.0.1:18469/ip`. Expect 200 with body `"{'IP' : '127.0.0.1'}"`.
result: pass
source: operator (agent run on the owner's machine)
evidence: "Live run 2026-12-01T19:07Z on oc-bastion (aarch64, kernel 7.0.0-1017-oracle, 4 CPUs), debug binary built from 70ce732 (src identical to main fdc0793), in a fresh temp directory, as a separate process on 127.0.0.1:18469 (not the installed rs3 service). The .env held SERVER.HOST=127.0.0.1, SERVER.PORT=18469, SERVER=x and OTHER=1. `env -i PATH=\"$PATH\" rs3` printed the in-memory STORAGE.PATH warning and `Starting Http server at host address: 127.0.0.1, with port: 18469!`; `curl -s http://127.0.0.1:18469/ip` answered HTTP 200 with body `\"{'IP' : '127.0.0.1'}\"`. The stray keys SERVER and OTHER did not break configuration. SIGTERM ended it with exit 0." (RS-9)

### 3. Process env overrides the dotenv file

expected: Use the same file but with the host line `SERVER.HOST=10.255.255.1`. Start with `env -i PATH="$PATH" SERVER.HOST=127.0.0.1 .../rs3` and curl /ip on the file's port. /ip reports 127.0.0.1 (the environment wins over the file).
result: pass
source: operator (agent run on the owner's machine)
evidence: "Same run, machine and binary as test 2. With the .env host line changed to SERVER.HOST=10.255.255.1, `env -i PATH=\"$PATH\" SERVER.HOST=127.0.0.1 rs3` started on 127.0.0.1:18469 and `curl -s http://127.0.0.1:18469/ip` answered HTTP 200 with `\"{'IP' : '127.0.0.1'}\"`, so the process environment wins over the file. Control: the same .env without the override exits 1 with `error: cannot bind 10.255.255.1:18469: Cannot assign requested address (os error 99)`, which proves the file host was otherwise used." (RS-9)

### 4. No gate-greening by suppression (test-tier prohibition, all three plans)

expected: Review `git diff 0928a96..HEAD -- src Cargo.toml clippy.toml`. Expect no suppression attributes, unwrap_used/expect_used still at deny, exactly two #[ignore] (http::tests::test_patch_is_ok and test_patch_body_is_listing), and the legacy goldens intact. The verifier's grep at this commit found the tree clean. Phase 4 adds a wired CI grep for this (operator directive from Phase 1 UAT).
result: pass
source: operator + automated
evidence: "Covered on the current tree by the operator's re-run reported 2026-10-21 under 03-UAT item 1 (no allow/expect/cfg_attr/#[ignore] in src/), and by guards (a) and (c) in scripts/ci-guards.sh, which wire this check into CI (green in run 39527188207 at 40afeb7; src, Cargo.toml and scripts are unchanged since). A re-run of the grep on 2026-10-21 found 0 hits, and unwrap_used/expect_used are still deny. The two PATCH #[ignore]s this item allowed were removed in Phase 3, so none remain."

## Summary

total: 4
passed: 4
issues: 0
pending: 0
skipped: 0
blocked: 0

## Gaps
