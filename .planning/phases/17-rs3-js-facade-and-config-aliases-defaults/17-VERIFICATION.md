---
phase: 17-rs3-js-facade-and-config-aliases-defaults
verified: 2027-01-01T17:20:00Z
status: passed
score: 3/3 must-haves verified
behavior_unverified: 0
---

# Phase 17: `rs3` JS facade and config aliases/defaults — Verification Report

**Phase Goal:** Scripts get a global `rs3` facade over the five store ops, and operators can use `SERVER__HOST`/`SERVER__PORT` aliases and rely on loopback defaults.
**Verified:** 2027-01-01
**Status:** passed

## Observable Truths

| # | Truth | Status | Evidence |
|---|-------|--------|----------|
| 1 | `rs3.get`, `rs3.delete`, `rs3.patch`, `rs3.list` and `rs3.insert` work in top-level, nested, logged and unlogged runtimes with the ops' errors, replay/depth/logging behaviour and quiet-stop empty results; `Deno.core.ops.op_rs3_*` stays available | ✓ VERIFIED | `src/js/runtime.rs::rs3_facade_wraps_the_store_ops`; `src/http/mod.rs::patch_exposes_the_rs3_facade_and_keeps_the_ops`; `tests/scripts.rs::a_script_goal_can_use_the_rs3_facade_and_promises` |
| 2 | `SERVER__HOST` and `SERVER__PORT` configure the server (case-insensitive) with dotenv/environment precedence; missing values default to `127.0.0.1:5000`; single-underscore names stay ignored and invalid values/malformed dotenv stay errors | ✓ VERIFIED | `src/config.rs::double_underscore_env_aliases_configure_server`, `env_alias_overrides_dotenv`, `dotenv_alias_is_not_mapped`, `missing_port_defaults_to_5000`, `missing_server_defaults_to_loopback_5000`, `underscore_names_are_not_mapped`, `invalid_port_is_error`, `malformed_dotenv_is_error_with_env_prefix`; `tests/ops.rs::server_env_aliases_configure_the_real_server` |
| 3 | `scripts/quality.sh quick` passes and changed-Rust mutants are killed | ✓ VERIFIED | `scripts/quality.sh quick` passed locally with 0 CRAP violations and >=90% line coverage; changed-Rust mutation testing completed |

**Score:** 3/3 truths verified
