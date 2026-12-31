# Gegenschlag consolidation plan

Status: **planning / bootstrap** (2026-12-27).
Product name: **Gegenschlag**.
Owner/repository: `k0valik/Gegenschlag` (new empty repository; old repositories stay available as
reference/archive).

This plan replaces the three separately maintained repositories with one repository, one build graph,
one dependency policy, and one runtime dependency manager:

- `demo_lab` — the Electron application that becomes the Gegenschlag app.
- `FragLight` — source of the Windows-only HLAE/recording engine; its native UI is removed.
- `Gegenschlag` (old) — source of the live economy/GSI/capture/vision engine; its crates are
  collapsed into a single engine crate.

## Document map

| Document | Purpose |
| --- | --- |
| [`00-overview.md`](00-overview.md) | Goals, non-goals, target runtime shape and principles |
| [`01-decisions.md`](01-decisions.md) | Locked decisions and decision register |
| [`02-target-layout.md`](02-target-layout.md) | Target repository layout and crate boundaries |
| [`03-parser-and-replay.md`](03-parser-and-replay.md) | demoparser2 adapter, Node/NAPI policy, 3D replay consolidation |
| [`04-runtime-dependencies.md`](04-runtime-dependencies.md) | Runtime manifest and centralized dependency manager |
| [`05-platform-parity.md`](05-platform-parity.md) | Windows/Linux support matrix and parity work |
| [`06-ci-packaging-release.md`](06-ci-packaging-release.md) | Root CI, packaging, versioning and release flow |
| [`07-bootstrap-migration.md`](07-bootstrap-migration.md) | Phased bootstrap/consolidation checklist |
| [`08-inventory.md`](08-inventory.md) | Reference inventory of the current repos, binaries, workflows and licenses |
| [`09-open-questions.md`](09-open-questions.md) | Remaining decisions to settle as work progresses |
| [`10-storage-persistence.md`](10-storage-persistence.md) | Deferred ADRs: SQLite fact store, versioning, query model (post-MVP) |
| [`11-parser-capabilities.md`](11-parser-capabilities.md) | Exploratory parser capability map (JS demoparser2 vs Rust awpy) + Interesting Facts catalogue |
| [`12-persistence-inventory.md`](12-persistence-inventory.md) | Persistence/cache inventory + staged JSON→SQLite migration proposal (investigation) |
| [`12-3d-replay-prepass-findings.md`](12-3d-replay-prepass-findings.md) | 3D replay prepass root causes, fixes and remaining work |
| [`13-live-economy-companion.md`](13-live-economy-companion.md) | Live economy companion ADRs: noob-friendly companion UX, collapsed dev tooling, future suggestions/projections |
| [`14-egress-audit.md`](14-egress-audit.md) | Network egress audit: destinations, triggers, defaults, legacy features, hardening recommendations |
| [`15-economy-estimator-unification.md`](15-economy-estimator-unification.md) | Unified team+player economy estimator plan: expert convergence, joint constraints, evidence integration, calibration and migration |
| [Extensible ADRs](../adr/README.md) | Extensible ADRs for killfeed/scoreboard capture, match evidence, player identity and OCR-to-economy projection |
| [Vision/OCR hillclimb workbook](../vision-hillclimb-log.md) | Operational log for incremental OCR/vision experiments, measurements, commits and local artifacts |

## Working rules

1. **No double maintenance.** Once code/feature is migrated, remove the old copy from the build;
   old checkouts remain only as untouched reference material.
2. **No backward compatibility.** There is no production install base, no migration layer, and no
   compatibility shim for old settings, paths, pinned commits, or old app names.
3. **No vendored rebuild when an upstream release works.** Prefer pinned upstream release artifacts
   and packages. Keep a local patch seam where needed; document any actual patch.
4. **One release pins everything.** A Gegenschlag release pins its compile-time lockfiles and its
   runtime-download manifest. Friends receive a single prompt/workflow for pinned runtime binaries.
5. **Windows recording is the only platform exception.** Everything else targets Windows and Linux
   parity wherever it is normally feasible.
6. **Delete/archive before upgrading.** Do not spend time upgrading or porting code that is being
   removed.
