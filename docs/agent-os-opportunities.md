# Agent-oriented OS stack: opportunities from t3os and Rust OS projects

**Status:** research memo / brainstorm, 2027-01-01. Input for future milestone proposals, not an
approved design.

**Question:** what opportunities open for rs3's long-term goal of giving agents a cheap, fully
working environment, if we consider t3os and the Rust OS projects Redox OS, Theseus, Tock,
Asterinas, Hermit and Hubris as parts of a full agent-oriented stack?

## TL;DR

- **t3os is the practical near-term node OS.** It is Ubuntu 26.04 Server with an autoinstall and
  first-boot layer plus agent-oriented defaults: passwordless `sudo`, per-agent private X screens
  (`t3os-space` and a desktop MCP server), browsers and dev tools, T3 Code/Claude/Codex/OpenCode,
  auto-restart/watchdogs, no sleep, `/tmp` on disk, and Tailscale/SSH. It is x86_64-only, alpha
  (0.0.9), and explicitly treats the machine as the sandbox. It is not a new kernel and has no
  snapshots/undo, backup or job manager.
- **rs3 complements t3os better than it competes with it.** rs3 already provides durable goals,
  a replicated journal/store, Raft, Reed-Solomon sealing, ACP sessions, local model inference and
  the coding loop; the M007 brief adds git-backed coding goals and read-only git over HTTP. Put
  together, t3os is the local execution/desktop box and rs3 is the durable, replicated state and
  scheduling layer across boxes.
- **The pure-Rust OS options are a layered menu, not one replacement.** Hermit is the best early
  experiment for cheap per-agent or per-model microVMs; Asterinas is the most realistic Rust-kernel
  Linux-ABI node OS; Redox is the long-term general Rust OS target; Theseus is long-term research
  for zero-copy/live-evolved services; Tock and Hubris are embedded/control-plane and hardware
  trust components, not agent runtimes.
- **The main blocker for a pure-Rust node is not the kernel; it is the software stack** — above
  all V8/`deno_core`, browsers and GPU drivers. A hybrid stack is the likely end state: Linux/t3os
  for the full tooling and desktop layer, Hermit/Asterinas for isolated workers, Tock/Hubris for
  hardware control, and rs3 as the durable agent state/scheduler layer across all of them.
- **Immediate next steps:** (1) make t3os a supported rs3 node profile (package/unit + cluster test
  + T3 Code ACP); (2) close t3os's gaps with rs3 features (workspace snapshots/undo via git-backed
  goals, job supervision, screen/session leases, external-action logging); (3) run time-boxed
  portability and efficiency spikes on Hermit and Asterinas, and isolate V8/browser work so the
  core can move.

## What t3os actually is

Facts checked in [pingdotgg/t3os](https://github.com/pingdotgg/t3os) on 2027-01-01:

- **Base:** Ubuntu 26.04 Server, installed offline from a generated per-owner USB image with an
  `autoinstall.yaml`, then a `late.sh` overlay and first-boot setup
  ([`stick/README.md`](https://github.com/pingdotgg/t3os/blob/main/stick/README.md)).
- **Purpose:** a headless, agent-owned PC. The README says "the machine is the sandbox"; the design
  argues that permission prompts protect little on a PC that holds only agent work
  ([`docs/why.md`](https://github.com/pingdotgg/t3os/blob/main/docs/why.md)).
- **Agent defaults:** passwordless `sudo`; no sleep; restart after crash or hang via hardware/
  network watchdogs; `/tmp` on disk; higher limits for watchers/files; separate XFS `/home` for
  projects/caches/worktrees and a separate T3 Code data volume; Git, ripgrep, fd, jq, tmux, SQLite
  and common dev toolchains; Chrome and Playwright Chromium; OpenSSH, Tailscale, TigerVNC.
- **Per-agent desktops:** `t3os-space` gives each agent session a private 1440x900 X display, mouse
  and keyboard, VNC-accessible, created by the desktop MCP server and ended 30 minutes after the
  session; apps on one screen are capped at 6 GB memory and 1 GB swap. Shells start without
  `DISPLAY` so a stuck X server does not freeze headless commands.
- **Agents installed:** Claude Code, Codex, OpenCode, T3 Code.
- **Known gaps (from the project's own docs):** alpha 0.0.9, x86_64 only (ARM not supported), no
  snapshots/undo, no backup, no job manager (agents' `nohup`/`&` servers start too early or never
  stop), no disk encryption, firewall trusts the local network, each browser screen gets a fresh
  profile, and agents have full control of the box.
- **What it is not:** a new kernel, a hardened multi-tenant isolation layer, or a distribution
  intended for humans looking at the screen.

## What rs3 already brings

- **Durable goals and journal:** committed records in a redb journal, resumable generation/script/
  coding goals, committed-token visibility, deterministic replay of scripts and coding steps
  (`src/journal.rs`, `src/goals.rs`, `src/code.rs`).
- **Replication and resilience:** Raft on 3 or 5 nodes, leases/fencing, goal reassignment after
  node loss, Reed-Solomon sealing and repair, shrinking 5 to 3 nodes after long silence
  (`src/raft/`, `src/seal.rs`).
- **Control surface and models:** ACP adapter for T3 Code sessions, local candle model inference,
  replay model, real-model tests (`src/acp.rs`, `src/sessions.rs`, `src/model.rs`).
- **Scheduling and local tools:** goal priority/budget, JS isolate pool with timeout/depth limits,
  TypeScript checker in wasm, deterministic sandbox for coding goals, git-backed repositories in the
  replicated store (M007 brief in `.planning/gsd2/M-git-backed-goals.md`).

## Opportunity map

### 1. rs3 as the durable state/control plane of a t3os fleet

- Ship rs3 in the t3os package layer or a t3os-compatible extension, with a systemd unit and a
  T3 Code ACP connection. A t3os box becomes a standard rs3 node without changing the agent's
  local tools or desktop experience.
- Put 3 to 5 t3os boxes in one rs3 cluster. T3 Code talks to the cluster as one agent; a goal
  survives a t3os reboot, crash or whole-box loss and is resumed on another box. t3os's
  watchdogs/auto-restart handle the local process; rs3 handles state, failover and replay.
- Schedule goals by priority/budget and place work near its workspace, model or GPU. A single T3
  Code session can observe/control work across the fleet.

### 2. Fill t3os's gaps with rs3 features

- **Undo/snapshots/backup:** t3os has none. Git-backed coding goals (M007) make every successful
  goal produce a commit stored in the replicated store and served over HTTP; extend this to
  workspace snapshots and restore points. rs3's RS-sealed state provides cross-box durability.
- **Job manager:** replace ad-hoc `nohup`/`&` servers with rs3 goals/leases and systemd scopes so
  long-running agent jobs are supervised, survived, reassigned or cancelled durably.
- **Screen and session lifecycle:** t3os creates a private screen per session; rs3 already owns
  sessions and turns. Bind an rs3 ACP session/goal to a t3os screen lease; on failover, the new
  owner gets a fresh screen while workspace state is restored from rs3.
- **External actions and audit:** rs3's rule — log the intent first, never blindly repeat an
  external action, record `unknown` if the node dies mid-action — fits clicks, typing, browser
  actions, installs and commits that t3os agents perform.
- **Persistent browser/workspace profiles:** where t3os starts a fresh browser profile per screen,
  a durable rs3-backed profile/state store could preserve logins/state safely (with explicit
  security boundaries).

### 3. Security and isolation boundaries

- t3os deliberately gives agents root on the box and keeps private user data off it. That works
  for one owner's dedicated fleet, but rs3's multi-goal scheduling on one box needs a tighter
  boundary between goals/tenants.
- Today rs3 isolates scripts in V8, coding runs in a sandbox and work in leases/fences. The next
  step is OS-level isolation per goal: a microVM/unikernel worker (Hermit) or a capability-based
  OS (Redox/Asterinas/Theseus). rs3's fencing and external-action log reduce the blast radius of
  a misbehaving agent.
- Hardware trust/control: Tock or Hubris can provide secure watchdogs, BMC/power/sensor control
  and attestation around an agent appliance, with hardware actions logged/fenced by rs3.

### 4. Cheap, efficient and ARM-capable agent boxes

- t3os requires x86_64 and at least 8 GB RAM; rs3 already supports Linux aarch64 and Windows
  x86_64. A minimal ARM node image (Ubuntu ARM or a Rust OS/microVM) with rs3 as the runtime
  could make agent boxes much cheaper.
- Pure-Rust OS/microkernel options could reduce idle memory/CPU and per-agent overhead, but the
  dominant costs are models, V8 and browsers. Measure before committing: idle RAM, agents per GB,
  model tokens/s, boot/recovery time, tool compatibility and driver coverage.
- Hermit microVMs are attractive for density: small, fast-booting and deterministic single-purpose
  workers; run one agent/model per microVM rather than relying on intra-OS isolation.

### 5. Edge and hardware-lab agents

- Tock (Cortex-M/RISC-V) and Hubris (embedded Rust with tasks/IPC/supervisor) cannot run agents or
  models, but can host sensors, actuators, secure boot, power control and watchdogs. Bridging
  their operations through rs3's logged external-action protocol would make an agent-controlled
  hardware lab auditable and safe to retry.

## OS option map

| Option | What it gives | Best role in an agent stack | Main blockers / horizon |
|---|---|---|---|
| **t3os** | Complete Ubuntu-based agent box: tools, browsers, private screens, T3 Code, autoinstall, fleet SSH/Tailscale | **Primary node OS now**; rs3 runs unchanged; fastest path to real deployment | Alpha, x86_64 only, Ubuntu hacks, shared kernel/home, no undo/job manager, weak multi-tenant isolation, Linux footprint |
| **Hermit OS** | Rust unikernel, single address space, paravirtualized x86_64/aarch64; small, fast boot, low overhead | MicroVM-per-agent or per-model worker; isolated coding/model worker under a t3os/KVM host | No process isolation; V8/GPU/browser portability unknown; needs a port; best near/mid-term spike |
| **Asterinas** | Rust framekernel implementing Linux ABI, aiming to run Linux apps/containers | Most realistic Rust-kernel replacement for a t3os-like node; Linux binaries such as rs3 could run with fewer changes | Young project; driver/GPU/ecosystem gaps; mid-term evaluation |
| **Redox OS** | Rust microkernel with userspace drivers, relibc and POSIX-like userspace | Long-term general agent workstation/node with memory safety and user-space drivers | Driver/GPU/browser/toolchain gaps; V8 port is a major project; long-term R&D |
| **Theseus OS** | Rust single-address-space OS with cells, zero-copy IPC and live evolution | Research vehicle for modular, live-upgradeable, zero-copy agent services | Very research-oriented; limited drivers/ecosystem; V8/LLM stack unrealistic soon; long-term R&D |
| **Tock** | Embedded Rust OS for Cortex-M/RISC-V with capsule isolation | Secure sensors/actuators, watchdogs, edge devices, secure boot/attestation | Cannot run agents/models; near-term for device/control-plane scenarios |
| **Hubris** | Oxide's embedded Rust OS with tasks, IPC and supervisor restarts | BMC/power/thermal/hardware control plane, attested hardware operations | Not a general compute OS; near/mid-term for custom appliance hardware |

**Rust-OS caveat:** rs3 uses `actix-web`, `tokio`, `redb`, `candle`, `wasmtime`, `deno_core`/V8
and native toolchains (Rust, Node, browsers). std/POSIX-ish kernels (Redox, Asterinas, Hermit)
can plausibly host most Rust code over time; `deno_core`/V8 is the largest portability risk because
it ships prebuilt native binaries and C++/JIT dependencies. The JS-engine replacement decision
already flagged in `docs/distributed-design.md` becomes a prerequisite for any pure-Rust OS
node, not just a separate later optimization.

## Candidate experiments

1. **rs3-on-t3os reference setup (short term).** Run t3os in a VM, install rs3 as a systemd
   service, connect T3 Code via ACP, run coding/script goals, and form a 3-node rs3 cluster from
   t3os boxes. Deliver a package-layer recipe and measure setup time and recovery.
2. **Close t3os gaps (short/mid term).** Workspace snapshots/undo backed by git-backed rs3 repos;
   rs3 goal supervision for background jobs; ACP session-to-t3os-screen leases; external-action
   logging for desktop/browser operations; test a goal failing over between two t3os boxes.
3. **Portability spike (mid term, time-boxed).** Try building a minimal rs3 core
   (`store`/`journal`/`raft`/`sessions` + `candle`/`wasmtime`) for Hermit and Asterinas; record
   blockers (V8, async/runtime, TLS/DNS, filesystem, model backend). Prototype splitting the V8/
   browser/checker worker into a Linux/t3os sidecar if the core cannot move yet.
4. **Efficiency matrix (mid term).** Benchmark t3os (Ubuntu), Hermit microVM, Asterinas, and later
   Redox on: idle RAM, agents per GB, model tokens/s, boot time, crash recovery, screen/browser
   overhead, and tool compatibility.
5. **Hardware trust bridge (long term).** Tock/Hubris controller plus rs3 external-action log for
   an agent-controlled sensor/actuator or power lab.

## Risks and open questions

- **t3os assumptions:** x86_64 only, alpha software and Ubuntu hacks; the "machine is the sandbox"
  model is incompatible with multiple untrusted goals on one box unless we add isolation.
- **Pure-Rust OS readiness:** drivers, GPU/compute acceleration, browsers, V8 and container/tool
  compatibility are years behind Linux. Expect a hybrid stack first.
- **Where does the boundary sit?** Should rs3 run one node per agent box, several isolated workers
  per box, or a microVM/unikernel per goal? This affects Raft membership, sealing and scheduling
  design.
- **Memory/CPU savings:** how much of the per-agent cost is OS overhead versus models, V8 and
  browsers? We need measurements before choosing a kernel for efficiency reasons.
- **Security:** passwordless root and shared home on t3os make compromise easy; rs3's external
  action log and git snapshots help recovery, but OS isolation and least-privilege agents matter
  for multi-agent deployments.

## Recommendation

1. **Now:** treat t3os as the reference "agent box" profile for rs3 and integrate: package/unit,
   cluster test, T3 Code ACP, screen/session leases, git-backed workspace snapshots, job
   supervision. This delivers immediate value without a new kernel.
2. **Keep rs3 portable:** isolate platform seams (runtime, sandbox, screen/desktop, storage,
   model, network) and route nondeterminism through logged ops so workers can move between OSes.
3. **Mid-term:** spike Hermit microVM workers and Asterinas as a Linux-ABI Rust kernel; evaluate
   the JS-engine replacement (Wasmtime/Boa/QuickJS vs V8) with memory/CPU portability in mind.
4. **Long-term:** Redox as the general Rust OS target, Theseus as research for zero-copy/modular
   services, Tock/Hubris for embedded hardware trust; expect a hybrid stack rather than one OS.

## Questions for the reviewer

- Are the t3os/rs3 integration opportunities and the OS comparisons factually fair, or are any
  project maturity/compatibility claims overstated?
- Which pure-Rust OS path is the best first bet for cheap agent workers (Hermit vs Asterinas vs
  Redox), and what concrete blockers would you test first?
- What important opportunities, failure modes or non-OS alternatives are missing from this memo?
- Is the recommended sequencing (t3os integration + portability seams + Hermit/Asterinas spikes)
  the right priority for rs3?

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
