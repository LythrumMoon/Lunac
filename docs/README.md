# Lunac v3 Documentation Index

All historical Tauri v1, Flutter v2, and dated sprint logs have been pruned from `docs/` (preserved in Git history). Only the active core documents remain:

| File | Purpose | When to Read |
|---|---|---|
| [`COMMANDER-PLAYBOOK.md`](./COMMANDER-PLAYBOOK.md) | **Commander × Worker Governance & Runtime Verification Playbook**: Brain/worker boundaries, anti-regression rules (single-owner state, DWM safety, BOM-free manifests), and mandatory runtime smoke checklist | Start of every new conversation & before delegating to worker |
| [`LUNAC-V3-SPEC.md`](./LUNAC-V3-SPEC.md) | **Master Specification & Engineering Handbook**: v3 architecture, CMD-091 5-bucket layout, UI specs (Launcher / AI / Music / Tuning), build/test/OpenCode commands, and active backlog | Start of every new conversation |
| [`forbidden.md`](./forbidden.md) | **Hard Redlines (Highest Priority)**: Non-negotiable security, UI, frontend, backend, and credential rules | Before any code change |
| [`CC-WORKSPACE-STRUCTURE.md`](./CC-WORKSPACE-STRUCTURE.md) | **Shared workspace map**: `D:\cc` top-level layout, project/toolchain/asset/backup ownership, Git backup nodes, path changes and rollback | Before moving files or changing toolchain paths |
| [`AGENT-HARDENING-BACKLOG.md`](./AGENT-HARDENING-BACKLOG.md) | **Agent Hardening & Music Loudness Backlog (P0–P2)**: Deterministic closure gates (`quality_gates.rs`), L1/L2 runtime smoke, music loudness & tuning decoupling, pre-write contract, early-stop & monolith slicing | When tracking or executing P0–P2 hardening milestones |
| [`AGENT-EXCELLENCE-ROADMAP.md`](./AGENT-EXCELLENCE-ROADMAP.md) | **Agent Excellence & Backend Evolution Roadmap**: Context folding, self-review gates, silent-swallow checks, worktree isolation, and reliability milestones | Before starting or delegating any agent/backend optimization |
| [`PHASE8-PERCEPTION-LEARNING-HARDWARE-ROADMAP.md`](./PHASE8-PERCEPTION-LEARNING-HARDWARE-ROADMAP.md) | **Phase 8 Perception, Learning & Hardware Roadmap**: Long-term perception, learning loop, and hardware integration plan | When planning Phase 8 features |
| [`unified-mind-architecture.md`](./unified-mind-architecture.md) | **Next-Gen Cognitive & Hands Blueprint**: `Node + Edge` cognitive graph, fast/slow loops, CapabilityPack `abi: 3`, and Stage 1-5 gates | When working on `mind.db`, memory, self-bootstrap, or skills/packs |
| [`gemini-command.md`](./gemini-command.md) | Brain -> Sub-Agent governance ledger (read-only protected) | Reference only |
| [`parse-minidump.ps1`](./parse-minidump.ps1) | Windows minidump inspection helper script | Crash forensics |
