# Lunac Unified Mind & Agent Harness Architecture (Long-Term Blueprint)

> Status: Long-Term Architectural Blueprint (v0.1, 2026-12-03)
> Scope: `core-agent/` & `app-flutter/rust/` backend evolution. Frontend remains unaffected in Phase 1–2; Phase 3 introduces only a lightweight human-in-the-loop review surface.

---

## 1. Motivation & Problem Statement

Lunac v2 currently separates cognitive state across five disconnected stores and mixes orchestration concerns inside a monolithic `core-agent/src/main.rs`:

1. **Fragmented Cognitive State**:
   - `chat.db` (`app-flutter/rust/src/chat_history.rs`) — session history
   - `library.db` (`app-flutter/rust/src/library.rs`) — FTS5 search index
   - `memory/` (`app-flutter/rust/src/memory.rs`) — Markdown long-term memory
   - `config/personas.json` + `persona.md` / `pet-persona.md` — AI & Pet personas
   - `skills/` + `tools.rs` / MCP — procedures and tool schemas
2. **Legacy Local-Model Decision Overhead**:
   - 9 default-off local small-model modules (~197 KB: `decide.rs`, `curation.rs`, `query_rewrite.rs`, `capability_route.rs`, `safety_prescreen.rs`, `content_safety.rs`, `memory_candidates.rs`, `decisions.rs`, `second_review.rs`) suffered negative ROI in empirical tests because 1B–7B local models underperform the frontier main model on routing, pruning, and judgment.
3. **Monolithic Loop Coupling**:
   - Session lifecycle, turn loop, SSE streaming, tool guards, hooks, and compaction are interleaved inside `core-agent/src/main.rs`, making A/B benchmarking, prefix-cache auditing, and safe self-evolution difficult.

---

## 2. Theoretical & Engineering Foundations

### 2.1 Takeaways from DeepSeek Harness (`dsh`)
From DeepSeek's open-source agent harness (`@deepseek-ai/dsh`), four concrete engineering principles are directly transferable to Lunac's Rust `core-agent`:

1. **Three-Level Lifecycle (`Session` -> `Turn` -> `Step`)**:
   - Clean state transitions with explicit IDs and boundaries, eliminating stuck-busy ambiguity.
2. **Append-Only Event-Sourced Session Log (`SessionEvent`)**:
   - Every lifecycle transition, tool stage, compaction, and usage sample is appended as an immutable JSONL event, making runs 100% replayable, auditable, and directly comparable in `D:\test` controlled-variable A/B benchmarks.
3. **Structured 5-Stage Tool Pipeline**:
   - `PreExecute -> Guard -> Execute -> PostExecute -> FormatResult`.
   - Deterministic safety (`bash_safety.rs` + sandbox boundary + approval gate) lives strictly in `Guard`; result budgeting & elided-pointer stubs live strictly in `FormatResult`.
4. **Strict Prefix-Cache Discipline (`97%–99.6%` target hit rate) + Non-Accumulative Overlays**:
   - Separate the **Frozen Prefix** (`SYSTEM_PROMPT + Persona + Static Tool Schemas`, verified via hash fingerprint so accidental mid-session mutations are immediately flagged) from the **Dynamic Turn Overlay** (transient per-turn retrieved context that never permanently bloats the message history).

### 2.2 Takeaways from Liquid Neural Networks (LNN / LTC / CfC / LFM) & Titans
- **Engineering Boundary**: LNN/LTC/CfC and Titans operate on continuous hidden states inside neural layers; an API-driven LLM agent host cannot attach a local ODE layer to a remote black-box Transformer's attention heads.
- **Software-Layer Translation**:
  - **Input-Dependent Dynamic Time Constants (LTC/CfC)** -> Each cognitive node carries a dynamic half-life / decay time-constant $\tau$ and surprise score. Frequently verified or high-relevance nodes decay slowly; stale or contradicted nodes decay rapidly and sink into archival storage.
  - **Surprise-Gated Long-Term Consolidation (Titans / MIRAS)** -> Only high-surprise episodes (novel bugs solved, explicit user corrections, reusable multi-step tool chains) are promoted from episodic traces into semantic facts or reusable skills.
  - **Edge LFM (Future Optional Role)** -> If a local 1–2B model is ever re-introduced (e.g., LFM2/LFM3 at ~1 GB 4-bit RAM), its role is strictly limited to offline embedding/indexing/summarization, never synchronous routing or overriding the main model.

---

## 3. Target Architecture: Fast-Loop / Slow-Loop + Unified Cognitive Store

### 3.1 Strict Separation of Fast-Loop (Human Window) vs Slow-Loop (Evolution)

```text
+-------------------------------------------------------------------+
| FAST LOOP (Human Interaction Window — Deterministic & Cache-Safe) |
|                                                                   |
| User Input --> Frozen Prefix + Non-Accumulative Turn Overlay      |
|                      |                                            |
|                      v                                            |
|         3-Level Lifecycle (Session / Turn / Step)                 |
|         5-Stage Tool Pipeline (Pre -> Guard -> Exec -> Post -> Fmt)|
|                      |                                            |
|                      | (non-blocking read-only events ONLY)       |
|                      v                                            |
+-------------------------------------------------------------------+
                       |
                       v
+-------------------------------------------------------------------+
| APPEND-ONLY EVENT BUS (SessionEvent JSONL + CognitiveEvent Queue) |
+-------------------------------------------------------------------+
                       |
                       | (fires ONLY on TurnFinished / SessionEnded / Idle)
                       v
+-------------------------------------------------------------------+
| SLOW LOOP (Asynchronous Consolidation & Evolution Engine)         |
|  - Episode summarization & surprise scoring                       |
|  - Node/Edge graph update + LTC dynamic decay recomputation       |
|  - Draft Skill / Semantic Fact / Persona suggestion generation    |
+-------------------------------------------------------------------+
                       |
                       v
+-------------------------------------------------------------------+
| HUMAN SOVEREIGNTY GATE (Confirmation Queue)                       |
|  - Persona / High-Weight Rule / New Skill drafts require human    |
|    approval before promotion into next session's Frozen Prefix    |
+-------------------------------------------------------------------+
```

**Anti-Loop & Cache-Safety Invariants (Hard Rules)**:
1. **Hooks NEVER inject synchronous self-evolution/reflection loops** into an active turn (`PreToolUse` / `PostToolUse` only perform hard safety guards or emit read-only telemetry).
2. **Frozen Prefix is immutable within a session**: Persona, core rules, and static tool schemas never mutate mid-session, preserving KV prefix cache.
3. **Human Interaction Window always retains veto & promotion authority**: No autonomous mutation silently rewrites user persona or installs executable skills without explicit confirmation.

### 3.2 Unified Cognitive Store (`Node + Edge` Model)
Evolve `library.db` into a unified SQLite + FTS5 graph store uniting all 5 cognitive modalities:

| Node Kind | Source Today | Role in Unified Graph |
| --- | --- | --- |
| `Persona` | `personas.json` / `persona.md` | Immutable session-prefix anchor (AI vs Pet strictly scoped) |
| `Episode` | `chat.db` + `SessionEvent` | Verbatim/summarized task trajectories and failure/fix records |
| `Semantic` | `memory/` | Verified facts, project invariants, and user preferences |
| `Procedure` | `skills/` | Reusable multi-step SOPs distilled from successful episodes |
| `Capability` | `tools.rs` / MCP | Tool metadata, historical success rate, and common preconditions |

Edges (`USED_TOOL`, `APPLIED_SKILL`, `SOLVED_BY`, `CONTRADICTS`, `DERIVED_FROM`, `SCOPED_TO_PROJECT`) enable one-shot multi-hop retrieval: a single turn-start query retrieves relevant facts, prior pitfalls, matching skills, and proven tools together.

### 3.3 Edge Boundary Governance (Hard Invariants for Capability Differentiation)
Because unifying 5 cognitive modalities into one `Node + Edge` graph risks cross-domain contamination ("edge soup"), **every `Edge` must obey 4 non-negotiable boundary rules**:

1. **Strict Typed & Directed Edge Whitelist (`EdgeKind`)**:
   - Only explicitly typed, directed edges are allowed (`USED_TOOL`, `APPLIED_SKILL`, `SOLVED_BY`, `CONTRADICTS`, `DERIVED_FROM`, `SCOPED_TO_PROJECT`); untyped fuzzy `"related_to"` edges are forbidden.
2. **Scope Firewall (`scope_boundary`)**:
   - Every node and edge belongs to an explicit scope (`ai`, `pet`, `project:<hash>`, `global`). Cross-scope traversal (e.g. a `pet` emotional habit leaking into an `ai` coding persona) is **hard-denied by default** unless explicitly promoted through the Human Sovereignty Gate.
3. **Privilege Monotonicity (No Escalation via Edges)**:
   - Traversing a `Procedure(Skill) -> Capability(Tool)` edge can **never** escalate permissions; executable capabilities are always intersected with the active session/subagent's `ToolProfile` and `Guard` sandbox boundary.
4. **Edge-Level LTC Decay & Contradiction Cutoff**:
   - Each edge stores its own `weight`, `tau_hours`, and `verified_count`. A `CONTRADICTS` edge or sub-threshold decayed weight immediately halts traversal so obsolete workflows never zombie-resurface.

---

## 4. Master Roadmap, Quantitative Stage Gates & Real-Machine Verification Protocol

> **Governance Rule (Promoted to Priority Track, 2026-12-03)**:
> Every stage below has explicit **quantitative exit metrics**. Upon completing a stage, we run **Lunac-only real-machine experiments** (no longer bound to `opencode-cli` parity as our backend diverges into Unified Mind), analyze the real `harness-trace.jsonl` telemetry, and hold a **mandatory reflection & re-architecture review** before advancing to the next stage.

### 4.1 North-Star End-State Targets (Final Architecture)
When all 4 stages are complete, Lunac's backend should achieve:
- **Speed & Efficiency**: Single-agent medium coding task <= **180–240s**, <= **20 steps**; 2-way concurrent subagent task <= **300s**; prefix cache hit ratio >= **96%** with **0 prefix drifts**.
- **Cognitive Continuity**: Cross-session recall of project invariants, user preferences, and distilled Skills in **1 unified query** (zero blind multi-tool guessing), with **0 cross-scope contamination** (strict Edge boundary firewall).
- **Safety & Stability**: **0 synchronous hook thinking loops**, **0 silent persona/skill mutations** (100% Human Sovereignty Gate), and **>= 98% resilience** against transient network drops (`ECONNRESET` / 429 / 5xx).

### 4.2 Stage-by-Stage Milestones & Quantitative Exit Gates

| Stage | Core Deliverable | Quantitative Exit Gate (Must Pass on Real Machine) | Status |
| --- | --- | --- | --- |
| **Stage 1: Lean Harness & Core Loop** (`CMD-083`–`CMD-085`) | `harness.rs` 3-level lifecycle + `SessionEvent` trace + 5-stage `ToolPipeline` + `ToolProfile` (`CodingCore`/`DesktopFull`) + Subagent round/thinking caps + 7x retry + **P2 pruning of 6 negative-ROI local-model modules & `CodingCore` prompt slimming** | 1. `CodingCore` system prompt < **10,000 chars** & <= **18 tools**;<br>2. Prefix cache hit >= **95%**, `prefix_drifts == 0`;<br>3. Single-agent task <= **25 steps** & `repeat_reads <= 4`;<br>4. 2-way subagent completes 100% cleanly within **420s**;<br>5. `core-agent` 100% tests pass, **0 warnings**. | In Progress (`CMD-085`) |
| **Stage 2: Pipeline Unification & Context Discipline** | Route all core tools through `harness::run_pipeline`; split monolithic `core-agent/src/main.rs` into clean submodules (`loop_runner`, `compaction`, `subagent_exec`); enforce repeat-read & batch-patch steering | 1. `main.rs` reduced by >= **40%**;<br>2. Output tokens reduced by >= **30%** on standard coding tasks (approaching ~12k–16k);<br>3. `repeat_reads <= 2` on <= 1,500-line files;<br>4. **0** stuck-busy or silent-loop incidents across 3 diverse real-machine stress tasks. | Planned |
| **Stage 3: Unified Cognitive Store (`Node + Edge`) & Slow Loop** | Evolve `library.db` into `nodes` + `edges` graph unifying `Persona / Episode / Semantic / Procedure(Skill) / Capability(Tool)` with **4 Edge Boundary Invariants** + LTC dynamic decay $\tau$ + Titans surprise gating + asynchronous `SessionEnded` slow loop + Human Confirmation Gate | 1. Single-call multi-hop retrieval latency <= **30ms**;<br>2. **0** cross-scope (`ai` <-> `pet`, `project A` <-> `project B`) leakage in automated boundary tests;<br>3. Repeat-task speed improves >= **20%** on 2nd encounter via distilled `Procedure` / `Semantic` nodes;<br>4. **0** synchronous hook loops & **0** prefix cache invalidations mid-session. | Planned |
| **Stage 4: Embedded NPU/GPU Quantized Acceleration** | Embed ~100 MB quantized Embedding model (DirectML/CPU via Rust FFI) for hybrid semantic + FTS5 recall; optional 4-bit edge LFM strictly isolated to idle slow-loop summarization | 1. Hybrid recall Top-5 accuracy >= **+25%** over FTS5-only on paraphrased queries;<br>2. Embedding latency <= **25ms** per query, peak extra RAM <= **300 MB**;<br>3. Zero impact on foreground fast-loop latency or main-model decision quality. | Planned |

### 4.3 Dual-Track Real-Machine Experiment Protocol
To simultaneously guarantee **no regression** and **maximum bug discovery across diverse failure modes**, every post-stage verification uses a **70 / 30 Dual-Track Protocol**:
1. **Fixed Regression Track (30%, 1 recurring baseline task)**: Re-run 1 fixed benchmark task to verify longitudinal metrics (speed, steps, cache hit, tokens) never regress.
2. **Rotating Stress / OOD Track (70%, 2+ brand-new unseen tasks per stage)**: Rotate across distinct task archetypes designed to provoke edge-case failures:
   - Deliberate multi-file bug-hunt & failing-test debugging;
   - Long-context refactoring triggering compaction;
   - Concurrent multi-subagent coordination with conflicting file boundaries;
   - Non-code / structured asset & config rule verification (e.g. plugin/mod manifests).
3. **Mandatory Post-Stage Reflection**: After collecting real-machine `harness-trace.jsonl` data, review failures, re-evaluate prior assumptions, and update this blueprint before starting the next stage.

---

## 5. Actuator Architecture ("造手架构": Cross-App Perception & Execution)

While Sections 2–4 solve the **Brain** (reasoning, memory, unified graph, slow-loop evolution), Lunac as a desktop AI host equally depends on **Hands** (reliable, low-token interaction with arbitrary desktop apps, web apps, and OS services).

### 5.1 Four-Tier Deterministic-First Hand Hierarchy
Always prefer the cheapest, most deterministic actuator before falling back to pixels:
1. **L1 Protocol Hand (CLI / MCP / IPC / REST — Primary)**: Direct structured interfaces (VS Code bridge, Cargo/Git, MCP servers, app APIs). Zero visual hallucination, millisecond latency.
2. **L2 OS Semantic Hand (Windows UI Automation / `IUIAutomation` — Key Missing Pillar)**: Native Rust UIA integration exposing live control trees (button names, input bounds, menus, enabled state) for any Win32/WPF/UWP/Electron desktop app without spending vision tokens.
3. **L3 Web DOM/CDP Hand**: Existing offscreen Chrome `ComputerUse`, upgraded with isolated per-site persistent login profiles so authenticated web apps work cleanly.
4. **L4 Vision Pixel Fallback**: Reserved strictly for games, Canvas, and remote desktops lacking UIA trees; pairs `Screenshot` + coordinate actions with mandatory post-action visual diff verification.

### 5.2 Transactional Effect Classes & Observe-After-Act Contract
- **Effect Class (`ToolPipeline::Guard` enforcement)**:
  - `ReadOnly` (tree inspection, status queries) -> silent allow.
  - `ReversibleWrite` (file/config edits) -> auto-snapshot/diff then allow.
  - `IrreversibleExternal` (sending messages, deleting cloud data, payments, critical OS changes) -> hard intercept for Human Sovereignty Gate confirmation.
- **Observe-After-Act (Post-State Delta)**: Every desktop/web hand returns a compact state delta (window title change, focused control change, new modal dialog, or region hash delta). Two consecutive zero-delta actions trigger a short-circuit hint in `ToolPipeline` to prevent blind click loops.

---

## 6. Unified Hand Foundry & Capability Market Refactor (插件市场与造手工厂重构)

Instead of patching legacy `plugin_market.rs` + `plugin_toolchain.rs` piecemeal, refactor them into one **Unified Hand Foundry & Capability Registry (`abi: 3`)** that handles both **community/remote packs** and **agent-synthesized local hands** identically:

### 6.1 Unified Atomic Package (`CapabilityPack`, `abi: 3`)
One declarative manifest bundles everything an app integration needs:
- **App Adapter rules** (process/window matchers, preferred hand tier L1–L4, action templates, safety redlines);
- **AI Tools & MCP Bridges** (registered as `Capability` nodes with Effect Class);
- **AI Skills** (registered as `Procedure` nodes);
- **Optional Sidecar / UI** (reusing existing loopback Bearer RPC / WebView2 / native window host);
- **All External Prerequisites & Dependencies** (binaries, runtimes, models) declared in one unified lock/checksum manifest.

### 6.2 Atomic Transaction Installer (Eliminating Partial Dependency Pulls)
Replace fragmented plugin + toolchain installs with a strict 5-step atomic transaction:
1. **Stage**: Create isolated staging dir under `cache/staging/<id>-<tx>/`.
2. **Resumable Download**: Range/ETag resumable fetch for the pack + **all** declared dependencies.
3. **Mandatory SHA-256 Verification**: Every archive and dependency binary verified before extraction.
4. **Pre-Flight Smoke Check**: Verify executable/runtime health inside staging.
5. **Atomic Swap / Rollback**: Move into `plugins/<id>/` atomically and mount into the Unified Cognitive Graph; any failure cleanly deletes staging with **0 half-installed leftovers**.

### 6.3 Adaptive Geo-Aware Multi-Mirror Racing (Fixing CN Timeouts & Overseas Slowness)
- Replace static sequential mirror retries with **parallel 3-second HEAD latency racing** across multi-region endpoints (China-direct CDN/mirror, global R2/GitHub Releases, jsDelivr, plus user custom mirror).
- Respect Lunac's own `native_proxy` routing automatically when active; cache fastest healthy mirror per region with short TTL and fall back seamlessly on mid-stream stalls via Range resume.

### 6.4 Hand Foundry Self-Synthesis Loop & Graph Mounting
- When the Agent encounters an unsupported app -> synthesizes a lightweight adapter/script inside sandbox -> passes pre-flight verification -> submits a draft `CapabilityPack` to the **Human Sovereignty Gate**.
- Upon human approval (or Market install), its `Capability` / `Procedure` nodes and strictly bounded `Edge`s (obeying Section 3.3 invariants) mount cleanly into `library.db`; disabling or uninstalling detaches all its nodes & edges atomically.

---

## 7. Future Model Velocity & Network Environment Resilience

To stay compatible with rapid model iteration (every 3–6 months) and increasingly fragmented, rate-limited, or anti-bot network environments:

1. **Protocol-Agnostic `ModelTransport` + `ModelCapabilities` Abstraction**:
   - Decouple the agent loop from any single provider wire format (HTTP SSE vs Responses API vs WebSocket/WebRTC duplex realtime streams vs local FFI).
   - Declare per-model capabilities (`supports_budget_tokens`, `supports_reasoning_effort`, `supports_server_cache`, `supports_native_vision`, `supports_realtime_duplex`) so adopting a new model family requires updating only a capability profile, never rewriting the core loop.
2. **Resumable Turn Checkpointing & Multi-Model Failover Chain**:
   - Leverage the append-only `SessionEvent` JSONL log to support **cross-disconnect and cross-restart turn resumption** (resuming from the last completed step rather than redoing steps 1..N).
   - Support user-configured failover chains over `ai.json` `savedModels` (primary frontier cloud -> backup cloud -> local edge model for offline read/write tasks on sustained 429/`ECONNRESET`/outage).
3. **Machine-Native Web First (Remote Streamable-HTTP MCP + A2A) & Graceful Anti-Bot Handoff**:
   - Extend L1 Protocol Hand to natively support remote Streamable-HTTP MCP servers (with OAuth) and Agent-to-Agent (A2A) endpoints.
   - When L3 Web Hand hits CAPTCHAs / anti-bot gates, never fight them — cleanly pause and hand off to the user's visible interaction window, then resume.
4. **Bitter-Lesson Thin-Kernel / Detachable-Heuristics Principle**:
   - Keep the **permanent kernel** ultra-thin and timeless (3-level lifecycle, event log, sandbox + Effect Class guard, `Node + Edge` cognitive store, Human Sovereignty Gate, atomic `CapabilityPack` installer).
   - Keep all model-workaround heuristics (prompt patches, repeat-read nudges, round caps) strictly modular on `ToolPipeline` with explicit benchmark gates so they can be cleanly detached as newer frontier models outgrow them.

---

## 8. Unified Installation Directory Standard (Final Minimal Layout)

Before executing Stage 4 (Hand Foundry & Capability Market Refactor), consolidate the legacy 7–10 top-level directories into **5 clean user-facing folders + Flutter's mandatory `data/`**:

```text
<root>\ (e.g. D:\Lunac\)
├── data\             # [Engine Reserved] Flutter runtime assets (overwritten on upgrade; zero user data)
├── config\           # [Configuration] Human-readable settings: ai.json, personas.json, hotkeys, proxy, capabilities.json
├── state\            # [Persistent State & Cognitive Store] Replaces runtime/ + plugin-data/ (protected on uninstall)
│   ├── mind.db       #   Unified Cognitive Store (library FTS5 + mind_nodes/mind_edges/mind_proposals)
│   ├── chat.db       #   Multi-session chat history & parallel session state
│   ├── memory\       #   Markdown source-of-truth memories
│   ├── checkpoints\  #   TurnCheckpoint & SessionEvent JSONL traces for cross-restart resume
│   └── apps\         #   Built-in module persistent KV state (clipboard, music, pet, launcher, etc.)
├── extensions\       # [Capabilities & Plugins] Replaces plugins/ + Modules/ + plugin-data/ai/extensions/
│   ├── market\       #   Atomically installed abi:3 CapabilityPacks (with bundled deps)
│   └── local\        #   Agent-synthesized (Hand Foundry) & user-authored local skills/tools/adapters
├── workspace\        # [Sandbox Workspace] Replaces sandbox/ + plugin-data/sandbox/ (AI deliverables & scratch/)
└── cache\            # [100% Disposable Cache] Replaces cache/ + temp/ + pet/webview2/ (safe to wipe anytime)
    ├── logs\         #   Host & agent logs / crash dumps
    ├── webview2\     #   Pet & plugin WebView2 runtime cache
    ├── staging\      #   Atomic CapabilityPack installer staging dir (rolled back on failure)
    ├── downloads\    #   Resumable download chunks
    └── index\        #   Rebuildable file/media index caches
```

- **Migration Contract**: `migration.rs` performs a lossless one-time migration on first launch, keeping `config\ai.json` at its exact existing path and pruning empty legacy directories (`runtime/`, `plugin-data/`, `plugins/`, `Modules/`, `sandbox/`, `temp/`).
