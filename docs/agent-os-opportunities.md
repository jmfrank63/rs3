# Agent-oriented OS stack: opportunities from t3os and Rust OS projects

**Status:** research memo / brainstorm, 2027-01-01. Input for future milestone proposals, not an
approved design. Revised after a second-opinion review from GLM-5.4 Max (see
[Second-opinion review](#second-opinion-review)).

**Question:** what opportunities open for rs3's long-term goal of giving agents a cheap, fully
working environment, if we consider t3os and the Rust OS projects Redox OS, Theseus, Tock,
Asterinas, Hermit and Hubris as parts of a full agent-oriented stack?

## TL;DR

- **t3os is the practical near-term node OS, but it is young and volatile.** It is Ubuntu 26.04
  Server with an autoinstall and first-boot layer plus agent-oriented defaults: passwordless
  `sudo`, per-agent private X screens (`t3os-space` and a desktop MCP server), browsers and dev
  tools, T3 Code/Claude/Codex/OpenCode, watchdogs, no sleep, `/tmp` on disk, and Tailscale/SSH. It
  is x86_64-only, alpha 0.0.9, created 2026-12-21 (nine releases in 11 days), and explicitly treats
  the machine as the sandbox. It is not a new kernel and has no snapshots/undo, backup or job
  manager.
- **rs3 complements t3os better than it competes with it.** rs3 ships durable goals, a replicated
  journal/store, Raft, Reed-Solomon sealing, ACP sessions, local model inference and the coding
  loop. The M007 brief plans git-backed coding goals and read-only git over HTTP; it is not
  implemented yet. Put together, t3os is the local execution/desktop box and rs3 can be the
  durable, replicated state and scheduling layer across boxes — **after** rs3's network surface is
  protected (it has no authentication, no TLS, and binds `127.0.0.1` by default).
- **The pure-Rust OS options are a layered menu, not one replacement.** Asterinas is the best first
  experiment because it implements the Linux ABI and can run the existing rs3 binary; Hermit is a
  possible microVM worker only if density needs justify its Tier-3 toolchain limits; Redox is the
  long-term general Rust OS target; Theseus is long-term research (its own book makes no safety or
  isolation guarantee); Tock and Hubris are embedded/control-plane components, not agent runtimes.
- **The main blocker for a pure-Rust node is not the kernel; it is the software stack** — above
  all V8/`deno_core`, browsers, C dependencies (`onig_sys` via `tokenizers`) and GPU drivers. A
  hybrid stack is the likely end state: Linux/t3os for the full tooling and desktop layer,
  Asterinas/Hermit (or lightweight VM isolation) for isolated workers, Tock/Hubris if needed for
  hardware control, and rs3 as the durable agent state/scheduler layer across them.
- **Isolation and cheaper nodes do not have to wait for a new OS.** systemd `DynamicUser`,
  bubblewrap, gVisor or Firecracker microVMs can isolate agents today; a minimal ARM Linux rs3
  node profile is a simpler path to cheap boxes than a new kernel.
- **Immediate next steps:** (1) make t3os a supported rs3 node profile (package/unit + cluster test
  + T3 Code ACP) with tailnet-only or authenticated traffic; (2) route agent actions through rs3
  where durability/audit is wanted (M007 alone is a read-only commit per goal, not a general
  workspace snapshot); (3) run a time-boxed Asterinas spike with the unchanged binary and a
  one-day t3os-vs-minimal-Linux efficiency comparison before considering Hermit or Redox.

## What t3os actually is

Facts checked in [pingdotgg/t3os](https://github.com/pingdotgg/t3os) on 2027-01-01:

- **Base:** Ubuntu 26.04 Server, installed from a generated per-owner USB image with an
  `autoinstall.yaml`, then a `late.sh` overlay and first-boot setup
  ([`stick/README.md`](https://github.com/pingdotgg/t3os/blob/main/stick/README.md)). Only the
  Ubuntu installer is offline; first boot needs DHCP and internet (so many VPS providers do not
  work) and downloads current agent installers and packages.
- **Purpose:** a headless, agent-owned PC. The README says "the machine is the sandbox"; the design
  argues that permission prompts protect little on a PC that holds only agent work
  ([`docs/why.md`](https://github.com/pingdotgg/t3os/blob/main/docs/why.md)).
- **Agent defaults:** passwordless `sudo`; no sleep; automatic restart after a crash or hang;
  `/tmp` on disk; higher limits for watchers/files; separate XFS `/home` for
  projects/caches/worktrees and a separate T3 Code data volume; Git, ripgrep, fd, jq, tmux, SQLite
  and common dev toolchains; Chrome and Playwright Chromium; OpenSSH, Tailscale, TigerVNC.
- **Per-agent desktops:** `t3os-space` gives each agent session a private 1440x900 X display, mouse
  and keyboard, VNC-accessible, created by the desktop MCP server and ended 30 minutes after the
  session; apps on one screen are capped at 6 GB memory and 1 GB swap. Shells start without
  `DISPLAY` so a stuck X server does not freeze headless commands.
- **Agents installed:** Claude Code, Codex, OpenCode, T3 Code.
- **Updates and lifecycle:** updates are agent-applied, not a script; there is no rollback. The
  project is 11 days old at version 0.0.9, with nine releases; treat it as a moving target and
  integrate at one narrow point (for example a systemd unit/package layer).
- **Known gaps (from the project's own docs and the review):** x86_64 only (ARM not supported);
  no snapshots/undo; no backup; no job manager (agents' `nohup`/`&` servers start too early or
  never stop); one disk only; no Docker (though rs3's tests use local processes); no disk
  encryption; firewall trusts the local network/tailnet; Tailscale keys expire after 180 days; each
  browser screen gets a fresh profile; every box set up from the same computer shares an SSH host
  key; agents have full control of the box. The USB/ISO build files hold secrets and host keys and
  must stay private.

## What rs3 brings

**Shipped today:**

- **Durable goals and journal:** committed records in a redb journal, resumable generation/script/
  coding goals, committed-token visibility, deterministic replay of scripts and coding steps
  (`src/journal.rs`, `src/goals.rs`, `src/code.rs`).
- **Replication and resilience:** Raft on 3 or 5 nodes, leases/fencing, goal reassignment after
  node loss, Reed-Solomon sealing and repair, shrinking 5 to 3 nodes after long silence
  (`src/raft/`, `src/seal.rs`).
- **Control surface and models:** ACP adapter for T3 Code sessions, local candle model inference,
  replay model, real-model tests (`src/acp.rs`, `src/sessions.rs`, `src/model.rs`).
- **Scheduling and local tools:** goal priority/budget, JS isolate pool with timeout/depth limits,
  TypeScript checker in wasm, deterministic sandbox for coding goals.

**Planned / not shipped yet:**

- **Git-backed coding goals and read-only git over HTTP:** the M007 brief exists
  (`.planning/gsd2/M-git-backed-goals.md`) but `src/` has no `/git` routes yet. M007 would produce
  one read-only root commit per passing coding goal — useful for artifacts, **not** a general
  workspace snapshot/undo system.
- **ARM and Windows:** builds and tests were run manually on Windows and aarch64 (RS-6/RS-15/
  RS-17), but CI (`.github/workflows/ci.yml`) runs only on x86_64 Ubuntu; there is no CI job for
  ARM/Windows.

**Important caveats:**

- **No network security:** the HTTP and Raft surfaces still have no TLS and no per-user accounts,
  and the default bind is `127.0.0.1`. M011 adds an optional shared bearer token (`AUTH.TOKEN`)
  across HTTP, Raft and the ACP client, but TLS, accounts and token rotation stay out of scope. On a
  t3os box every agent has root, and the firewall trusts the LAN/tailnet. A multi-box rs3 cluster
  therefore needs a token, tailnet-only deployment or TLS before any fleet-wide rollout; fencing
  and the action log protect against stale owners, not attackers.
- **C dependencies exist:** rs3 already depends on C code (`onig_sys` via `tokenizers`) and the
  prebuilt `v8` crate, which matters for non-Linux targets.

## Opportunity map

### 1. rs3 as the durable state/control plane of a t3os fleet

- Ship rs3 in the t3os package layer or a t3os-compatible extension, with a systemd unit and a
  T3 Code ACP connection. A t3os box becomes a standard rs3 node without changing the agent's
  local tools or desktop experience.
- Put 3 to 5 t3os boxes in one rs3 cluster. T3 Code talks to the cluster as one agent; a goal
  survives a t3os reboot, crash or whole-box loss and is resumed on another box.
- **Precondition:** start with tailnet-only/SSH-forwarded/loopback access or add authentication/
  TLS and per-node boundaries first. One compromised agent box with root would otherwise expose
  the whole cluster's state. Consider one-node-per-box or isolated workers until this is solved.
- Schedule goals by priority/budget and place work near its workspace, model or GPU. A single T3
  Code session can observe/control work across the fleet.

### 2. Fill t3os's gaps with rs3 features

These benefits apply **only to work routed through rs3**; Claude Code/Codex/OpenCode sessions
running directly on t3os remain non-durable and unaudited unless their actions are routed as a
tool layer through rs3.

- **Undo/snapshots/backup:** t3os has none. M007's read-only commit per coding goal is a start;
  for general workspace durability consider uploaded `git bundle` files and filesystem snapshots
  in addition to git-backed goals. rs3's RS-sealed state provides cross-box durability.
- **Job manager:** replace ad-hoc `nohup`/`&` servers with rs3 goals/leases and systemd scopes so
  long-running agent jobs are supervised, survived, reassigned or cancelled durably.
- **Screen and session lifecycle:** t3os creates a private screen per session; rs3 already owns
  sessions and turns. Bind an rs3 ACP session/goal to a t3os screen lease; on failover, the new
  owner gets a fresh screen while workspace state is restored from rs3.
- **External actions and audit:** rs3's rule — log the intent first, never blindly repeat an
  external action, record `unknown` if the node dies mid-action — fits clicks, typing, browser
  actions, installs and commits that t3os agents perform.
- **Persistent browser/workspace profiles:** where t3os starts a fresh browser profile per screen,
  a durable rs3-backed profile/state store could preserve state safely (with explicit security
  boundaries).

### 3. Security and isolation boundaries

- t3os deliberately gives agents root on the box and keeps private user data off it. That works
  for one owner's dedicated fleet, but rs3's multi-goal scheduling on one box needs a tighter
  boundary between goals/tenants.
- **Isolation needs no OS port:** systemd `DynamicUser`, bubblewrap, gVisor or Firecracker
  microVMs isolate V8 and Chrome workloads today. rs3 already isolates scripts in V8, coding runs
  in a sandbox and work in leases/fences; OS-level isolation per goal is still the next step.
- Pure-Rust OS/microkernel options (Redox, Asterinas, eventually Theseus) could provide capability
  isolation and memory safety later. Note that Theseus's own book explicitly offers "no guarantee
  of safety, protection, or isolation"; treat it as research, not a security boundary.
- Hardware trust/control: Tock or Hubris may provide embedded watchdogs, BMC/power/sensor control
  and attestation (not verified as shipped features); their operations could be logged/fenced by
  rs3's external-action protocol.

### 4. Cheap, efficient and ARM-capable agent boxes

- t3os requires x86_64 and at least 8 GB RAM; rs3 already supports Linux aarch64 and Windows
  x86_64. Two node profiles may be enough: a full desktop/dev t3os box and a minimal ARM Linux
  rs3 box for cheap agent workers, with no OS research needed.
- Pure-Rust OS/microkernel options could reduce idle memory/CPU, but the dominant costs are
  models, V8 and browsers. Measure before committing: idle RAM, agents per GB, model tokens/s,
  boot/recovery time, tool compatibility and driver coverage.
- Hermit microVMs are attractive for density, but one model per microVM defeats density because
  the model is the largest memory consumer; use them for isolated coding/tool workers where that
  makes sense, not for every goal.

### 5. Edge and hardware-lab agents

- Tock (Cortex-M/RISC-V) and Hubris (embedded Rust with tasks/IPC/supervisor) cannot run agents or
  models, but can host sensors, actuators, secure boot, power control and watchdogs. Bridging
  their operations through rs3's logged external-action protocol would make an agent-controlled
  hardware lab auditable and safe to retry. Treat them as a watchlist item for now.

## OS option map

| Option | What it gives | Best role in an agent stack | Main blockers / horizon |
|---|---|---|---|
| **t3os** | Complete Ubuntu-based agent box: tools, browsers, private screens, T3 Code, autoinstall, fleet SSH/Tailscale | **Primary node OS now**; rs3 runs unchanged; fastest path to real deployment | 11 days old, alpha, x86_64 only, nine releases in 11 days, Ubuntu hacks, shared kernel/home, no undo/job manager, weak multi-tenant isolation, Linux footprint |
| **Asterinas** | Rust framekernel implementing Linux ABI (0.19.0, Oct 2026; 240+ syscalls, experimental NixOS userspace, self-hosting, documented Kata Containers guest role) | **First Rust-OS spike:** run the unchanged rs3 binary in an Asterinas VM as an isolated worker/guest kernel | Young project; driver/GPU/ecosystem gaps; not a drop-in t3os node replacement yet; mid-term evaluation |
| **Hermit OS** | Rust unikernel, single address space, paravirtualized x86_64/aarch64; small, fast boot, low overhead | MicroVM-per-agent or per-model/tool worker if density needs justify it | Tier-3 target needing nightly `build-std`; cannot run the Rust test suite; rustc docs say C and Rust are not yet supported together (rs3 has `onig_sys`/V8); networking performance concerns (single source); V8/browser portability unknown; spike only after Asterinas |
| **Redox OS** | Rust microkernel with userspace drivers, relibc and POSIX-like userspace; x86_64 Tier 2; Node.js/V8 has built on it since Feb 2026 | Long-term general agent workstation/node with memory safety and user-space drivers | Driver/GPU/browser/toolchain gaps; Redox bans LLM-generated contributions, so agent-written rs3 fixes could not go upstream; still long-term R&D |
| **Theseus OS** | Rust single-address-space OS with cells, zero-copy IPC and live evolution | Research vehicle for modular, live-upgradeable, zero-copy agent services | Own book disclaims safety/protection/isolation guarantees; limited drivers/ecosystem; V8/LLM stack unrealistic soon; long-term R&D |
| **Tock** | Embedded Rust OS for Cortex-M/RISC-V with capsule isolation | Secure sensors/actuators, watchdogs, edge devices (secure boot/attestation not verified as shipped) | Cannot run agents/models; watchlist for device/control-plane scenarios |
| **Hubris** | Oxide's embedded Rust OS with tasks, IPC and supervisor restarts | BMC/power/thermal/hardware control plane, hardware operations (attestation not verified as shipped) | Not a general compute OS; watchlist for custom appliance hardware |

**Rust-OS caveat:** rs3 uses `actix-web`, `tokio`, `redb`, `candle`, `wasmtime`, `deno_core`/V8
and native toolchains (Rust, Node, browsers). std/POSIX-ish kernels (Redox, Asterinas, Hermit)
can plausibly host most Rust code over time; `deno_core`/V8 remains the largest portability risk
because it ships prebuilt native binaries and C++/JIT dependencies. Asterinas runs the Linux ABI,
so the existing binary is the easiest path; Hermit lacks C/Rust co-support today due to the C
`onig_sys`/V8 stack. `denoland/v8x` (drop-in engine replacement for `rusty_v8`) and `j8` (a Rust
rewrite of V8) exist but their readiness is unverified. The JS-engine replacement decision
flagged in `docs/distributed-design.md` becomes a prerequisite for non-Linux-ABI pure-Rust OS
targets, not just a later optimization.

## Candidate experiments

1. **rs3-on-t3os reference setup (short term).** Run t3os in a VM, install rs3 as a systemd
   service, connect T3 Code via ACP, run coding/script goals, and form a 3-node rs3 cluster from
   t3os boxes over a tailnet or with TLS/auth in front. Deliver a package-layer recipe and measure
   setup time and recovery.
2. **Close t3os gaps for rs3-routed work (short/mid term).** Workspace snapshots/undo via git
   bundles/filesystem snapshots plus git-backed rs3 repos; rs3 goal supervision for background
   jobs; ACP session-to-t3os-screen leases; external-action logging for desktop/browser
   operations; test a goal failing over between two t3os boxes.
3. **Asterinas spike first (mid term, time-boxed).** Run the unchanged rs3 release binary on
   Asterinas NixOS in a VM; verify HTTP, redb, Raft, V8 and candle work or list blockers. Try
   Hermit only if a density need appears, and prototype splitting the V8/checker/browser worker
   into a Linux/t3os sidecar if the core cannot move yet.
4. **One-day efficiency matrix (mid term).** Compare t3os (Ubuntu) with a minimal Debian/Linux
   rs3 node profile on: idle RAM, agents per GB, model tokens/s, boot time, crash recovery,
   screen/browser overhead, and tool compatibility. Defer Redox benchmark work until the Linux/
   Asterinas baseline shows OS overhead is material.
5. **Watchlist (long term).** Track Redox, Theseus, Tock and Hubris with one-line status checks;
   only promote them to experiments when a concrete need appears (for example V8/Node on Redox
   maturing, or a hardware-control requirement).

## Risks and open questions

- **t3os assumptions:** 11 days old, x86_64 only, alpha software and Ubuntu hacks; no rollback;
  update mechanism relies on an agent; shared SSH host key across boxes set up from one computer;
  Tailscale keys expire. Integrate at a single stable seam.
- **Replication widens the blast radius:** every t3os agent has root, the firewall trusts the
  LAN/tailnet, and rs3 accepts unauthenticated/unencrypted traffic by default. One rooted box can
  affect the whole cluster unless authentication/TLS or strict network isolation comes first.
- **Hosted-model agent work stays fragile:** rs3's durability model assumes local/replayable
  models and logged ops; Claude/Codex/OpenCode sessions using hosted models are not automatically
  durable or audited. Routing their actions as tools through rs3 is required for that promise.
- **Pure-Rust OS readiness:** Hermit targets are Tier-3 with nightly `build-std` and no C+Rust
  co-support; Redox bans LLM-generated contributions; Theseus disclaims isolation; Tock/Hubris are
  embedded. Expect a hybrid stack, not one pure-Rust OS for everything.
- **Where does the boundary sit?** One rs3 node per agent box, several isolated workers per box,
  or a microVM/unikernel per goal? This affects Raft membership, sealing and scheduling design.
- **Memory/CPU savings:** how much of per-agent cost is OS overhead versus Chrome, V8 and models?
  Measure before choosing a kernel for efficiency reasons.
- **M007 scope:** a read-only commit per passing goal is not a general workspace snapshot; plan
  additional snapshot/bundle support if t3os undo/backup is a requirement.

## Recommendation

1. **Now:** treat t3os as the reference "agent box" profile for rs3 and integrate at a single
   stable seam (package/systemd unit + cluster test + T3 Code ACP), with tailnet-only or
   authenticated rs3 traffic before any multi-box fleet. Add screen/session leases,
   git-bundle/workspace snapshots and rs3 job supervision for work routed through rs3.
2. **Keep rs3 portable:** isolate platform seams (runtime, sandbox, screen/desktop, storage,
   model, network) and route nondeterminism through logged ops so workers can move between OSes.
3. **Mid-term:** run the Asterinas unchanged-binary spike first, benchmark a minimal ARM/Linux
   node profile against t3os, and evaluate the JS-engine replacement (`v8x`, `j8`, Wasmtime,
   Boa/QuickJS vs V8) with memory/CPU and portability in mind. Try Hermit only if density needs
   justify it.
4. **Long-term:** keep Redox, Theseus, Tock and Hubris on a watchlist; no Rust-OS work should be
   scheduled before the t3os integration, auth boundary and JS-engine decision. Expect a hybrid
   stack rather than one OS.

## Questions for the owner

1. Is rs3 on t3os meant to make hosted-model agent work durable (which requires a tool layer that
   routes actions through rs3), or to add a durable local-model goal runner and a replicated
   artifact store?
2. Are all the owner's boxes equally trusted, or are goals mutually untrusted? The second case
   needs authenticated peers and per-goal isolation before any fleet.
3. Does any Rust-OS work deserve scheduling before the JS-engine decision, given that Asterinas
   runs the existing binary and Hermit cannot yet host rs3's C dependencies?

## Second-opinion review

Independent review by **GLM-5.4 Max** (2027-01-01), requested via T3, before this revision:

- **Verdict:** the memo is sound and suitably cautious on the Rust-OS side; the "layered menu,
  hybrid end state" framing and "measure before committing" hold up. It was weak on t3os's
  volatility, rs3's own missing network security, and the hosted-vs-local model durability
  mismatch; mid-term OS spikes are larger than their likely payoff.
- **Corrections folded into this revision:** t3os age/update/no-rollback, first-boot DHCP and
  unchecked agent downloads, watchdog nuance, missing gaps (one disk, no Docker, expiring
  Tailscale keys, shared SSH host key); split shipped vs planned rs3 features (M007 not shipped;
  CI only x86_64 Ubuntu); rs3 no auth/TLS and default loopback bind; existing C dependencies;
  Hermit Tier-3/`build-std`/no C+Rust co-support and networking caveats; Asterinas 0.19.0/Kata
  guest role; Redox Node/V8 build and LLM-contribution ban; Theseus disclaimer; Tock/Hubris
  attestation unverified; `v8x`/`j8`; isolation without an OS port; two Linux node profiles;
  one-model-per-microVM density caveat; M007 scope as read-only commit not workspace snapshot.
- **Sequencing advice adopted:** require authenticated/tailnet-only rs3 traffic before any
  multi-box cluster; try Asterinas first and Hermit only if density needs appear; shrink the
  efficiency matrix to a one-day t3os-vs-minimal-Linux comparison; move Theseus, Tock and Hubris
  to a watchlist.
- **Reviewer's questions for the owner** are captured above under "Questions for the owner".

## Sources

- [t3os repository](https://github.com/pingdotgg/t3os) and its
  [`docs/why.md`](https://github.com/pingdotgg/t3os/blob/main/docs/why.md),
  [`stick/README.md`](https://github.com/pingdotgg/t3os/blob/main/stick/README.md),
  [`docs/daily-use.md`](https://github.com/pingdotgg/t3os/blob/main/docs/daily-use.md).
- rs3: [`docs/distributed-design.md`](distributed-design.md), [`Readme.md`](../Readme.md),
  [`.planning/gsd2/M-git-backed-goals.md`](../.planning/gsd2/M-git-backed-goals.md).
- Project sites: [Redox OS](https://www.redox-os.org/),
  [Hermit](https://hermit-os.org/), [Asterinas](https://asterinas.github.io/),
  [Theseus](https://www.theseus-os.com/), [Tock](https://www.tockos.org/),
  [Hubris](https://github.com/oxidecomputer/hubris).
- V8 alternatives noted by the reviewer: [denoland/v8x](https://github.com/denoland/v8x),
  [j8](https://github.com/j8-project/j8) (readiness unverified).
