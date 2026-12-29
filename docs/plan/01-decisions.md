# 01 — Decisions

Status values: **LOCKED** (agreed), **PROPOSED** (recommended, confirm before implementing),
**DEFERRED** (revisit later).

## Feature scope (FragLight / recording)

- **D-001 (LOCKED)** Keep recording capabilities: POV targeting, camera planner/inserts, preset
  effects, HUD rendering/modes, HLAE/CS2 orchestration, FFmpeg assembly.
- **D-002 (LOCKED)** Drop from the default recording stack: voice masks, voice-chat preview, skins,
  skin/demo rewriting, music, Pixel world, `source2-demo`.
  - `source2-demo`, `skins.rs`, `skins_legacy.rs`, `skincat.rs`, `voice.rs`, `job.rs`, `fixdemo.cjs`
    and related assets can be removed when the trimmed recording crate is created.
  - Demo files are never modified. `fixDemo`/`fixdemo.cjs` stays off/removed.
- **D-003 (LOCKED)** `hud: "game"` + the patched POV hook (`res/pov/AfxHookSource2.dll`,
  `clipforge-parts.patch`) are **not on the production path**. Keep them as an experimental artifact
  for later evaluation; production uses official upstream HLAE releases without a custom hook.
  - Revisit later: whether the in-game HUD benefit is worth maintaining a patched DLL across HLAE
    updates. Do not make normal HLAE updates depend on rebuilding this artifact.
- **D-004 (DEFERRED)** ReShade and bodycam/UE are nice-to-have later features. Keep their source in
  the archive for a future evaluation; do not block bootstrap/trimming on them.
  - ReShade is relatively isolated (`core/src/rec/reshade.rs`) but needs optional DLL/effect assets
    and request plumbing; bodycam/UE is more involved (scripts, Unreal project, extra assets).
- **D-005 (LOCKED)** Remove FragLight's native UI/root app, its site/promo docs/installer, and the
  inherited Tauri/updater/service UI pieces not needed by the recording engine. Keep only the
  recording engine/sidecar code, needed helper scripts/assets, and tests that still apply.

## Platform scope

- **D-006 (LOCKED)** Support Windows and Linux for everything except HLAE recording.
  - Linux is a real gaming/release target (owner games on Linux), not only a validation host.
  - Highlight viewing, analysis, 2D replay, 3D replay, preview, economy/GSI, OBS capture where
    feasible, parser features, and Linux FFmpeg handling must work in the Linux release.
  - Recording/HLAE remains Windows-only and is capability-gated on Linux.
  - Audit remaining Windows-only paths (see `05-platform-parity.md`); `steamGc` candidate below.

## Parsing / 3D replay

- **D-007 (LOCKED)** `demoparser2` is the canonical demo parser. The JS `parserAdapter` is the only
  seam that knows its raw fields/events/types. All JS callers migrate through it.
  - Consume upstream's published `@laihoe/demoparser2` Windows/Linux packages (pinned) instead of
    building/vendoring our own `.node` binaries, unless a local patch is genuinely needed later.
  - Keep parser contract/health tests and a documented patch seam.
- **D-008 (LOCKED)** Keep a small recording helper path initially if needed, but avoid a standalone
  Node runtime: test running helper scripts with Electron's embedded Node
  (`ELECTRON_RUN_AS_NODE=1`, via `process.execPath`) and one shared N-API parser package instead of
  bundled `node.exe` + duplicated parser binary. Longer-term, port helper scripts to Rust/sidecar if
  it removes the Node dependency cleanly.
- **D-009 (LOCKED)** One 3D replay/preview crate, based on `demo_lab/replay` (`dust-replay`), which
  already builds and works on Linux and Windows. A later focused pass ports useful FragLight
  `scene3d`/preview capabilities into it and removes duplication.
- **D-010 (DEFERRED)** `replay/` still uses `awpy` today. Replacing it with demoparser data is a
  focused post-bootstrap migration/spike; do not delete `awpy` before parity is proven. Preferred
  direction: one canonical parser and a shared replay data source.

## Architecture / code organization

- **D-011 (LOCKED)** Do not rewrite the Electron/DemoLab app in Rust now. Keep Electron for the UI and
  app lifecycle; keep Rust for heavy engines (replay, recording, economy/GSI/OBS, optional parser
  tooling). The monorepo allows gradual internal changes later without an upfront rewrite.
- **D-012 (LOCKED)** Collapse the old Gegenschlag workspace into **one engine crate** with modules and
  binary targets (plus optional features if useful), rather than preserving 6–7 crates.
  - Keep separate crates only for genuinely different build targets/constraints: `engine`,
    `recording` (Windows-only HLAE), `replay` (3D/eframe), optional tools.
  - `scripts/ocr/probe` is validation-only and depends on a missing external `prior-art/ocr-rs`
    path; archive or move to optional tooling, not the app workspace.
- **D-013 (LOCKED)** One Cargo workspace with one `Cargo.lock`; one root pnpm package/lockfile.
  Remove nested workspaces and duplicated manifests/lockfiles for workspace members.
- **D-014 (LOCKED)** Fresh repository and clean install:
  - Do not merge old git histories; archive useful docs/logs under an `archive/` folder, drop large
    promo media/videos.
  - No user-data/settings migration; no old app paths/updaters; new identity `Gegenschlag`.

## Dependencies and distribution

- **D-015 (LOCKED)** Dependency policy: prefer upstream published releases/packages over building/
  vendoring our own copies. A Gegenschlag release pins the exact versions it was vetted against; the
  next release deliberately bumps pins. No floating `latest` lookups.
  - Compile-time dependencies: one Cargo workspace dependency table + one `Cargo.lock`, one pnpm
    lockfile.
  - Runtime binaries/assets: one embedded release manifest + one Electron-main dependency manager.
- **D-016 (LOCKED)** Runtime dependency downloading/updating moves to a single layer in the Electron
  app (manifest-driven check/download/verify/atomic install). Sidecars must not own download/update
  logic; the recording sidecar's asset-management network methods are removed/retired. Sidecars
  receive explicit paths.
- **D-017 (LOCKED)** One installer/portable package per OS, not a literal single-file executable.
  Sidecars/replay are built from the monorepo and staged in the package. Friends do not install
  toolchains or compile crates.
- **D-018 (LOCKED)** Do not bundle HLAE/FFmpeg/OBS/OCR models/etc. in the installer unless a specific
  feature truly requires it. Download pinned versions through the central manager. Keep required
  license notices (FFmpeg GPLv3, OBS GPL-2.0 external process, HLAE MIT, OCR/Apache, etc.).
- **D-019 (LOCKED)** OBS Studio is managed by the central downloader as a pinned release per platform
  (Windows + Linux/Ubuntu), invoked externally (never linked; no OBS code/assets bundled beyond the
  verified upstream artifact). Note Linux packaging caveat in `04-runtime-dependencies.md`.
- **D-020 (LOCKED)** **Pinned runtime artifact policy**: when a new Gegenschlag release is built, it
  embeds the manifest of vetted runtime versions. On first run/update, the app compares installed
  state to the manifest and prompts only for changed components; matching components are untouched.
  All downloads are origin-restricted, size/SHA-256 verified and atomically installed into one
  centralized app data directory.

## Candidate removals / open decisions

- **D-021 (LOCKED)** Keep the Steam **GC** “recent official matches” feature on the Windows path
  (`matches.js` GC mode + `gcWorker.js` + `koffi`/`steam_api64.dll`). Do not drop `koffi` while GC
  is retained. Investigate whether the same flow can work on Linux in [`../../GGSC_TODO.md`](../../GGSC_TODO.md).
- **D-022 (OPEN)** `steamStorage` / inventory/investments/marketplace features: retained inherited
  features currently; investigate cross-platform feasibility or explicitly gate/trim later.
- **D-023 (OPEN)** App updater: currently Windows-only and tied to old repo/URLs. Prefer disabling
  self-update for both platforms initially (release download/manual update) or replacing with one
  cross-platform mechanism later.
- **D-024 (OPEN)** Project license/attribution header: keep all existing third-party licenses and
  notices (FragLight MIT/BeanDx, old Gegenschlag MIT/k0vaclanker, `gegenschlag-gsi` MIT/Apache,
  demoparser MIT, HLAE MIT, FFmpeg GPLv3 notice, OBS GPL-2.0 notice, Node MIT, etc.). Choose an
  explicit license for the new repository before external distribution.

## Storage / persistence (deferred)

- **D-025 (DEFERRED)** Replace the JSON/NDJSON filesystem-as-database for parsed demo facts with a
  single Electron-main-owned SQLite database (`node:sqlite`, no native addon), keeping JSON for
  config/manifests/query definitions and files for opaque binaries (`track.bin`, screenshots,
  video). No Protobuf as internal persistence. Do not move the Rust engine session store
  (`crates/engine/src/store.rs`) to SQLite. See [`10-storage-persistence.md`](10-storage-persistence.md)
  for the full ADR set (fact grain, versioning, delete gate, query model, target shape, schema
  ownership/governance, pre-release disposable-schema vs frozen+migrations lifecycle, fact table
  conventions, ingestion/lifecycle, testing/CI guardrails).
- **D-026 (DEFERRED)** Timing: **do not start schema work or migrations until the MVP is complete**
  and the full set of collected facts is known. Defining a relational schema during active
  extraction discovery would force continuous migrations and lock agents into a bad schema. Keep
  pre-MVP hygiene only (separable versioned extraction passes, record newly collected facts, no new
  JSON artifact families, no JSON/SQL dual path). Implementing D-025 means amending the `AGENTS.md`
  no-migrations rule to allow numbered DB schema migrations from first release. Once implemented,
  the DB schema is disposable pre-release (edit `baseline.sql`, reset on version mismatch) and
  frozen+migration-driven only at first release; metrics/analysis never change the schema.
- **D-027 (DEFERRED)** Demo files stay the optional lossless source archive: keep demos by default
  (disk permitting), make deletion explicit/user-confirmed, and treat SQLite as the query/analytics
  layer whose facts survive demo deletion. Measured extraction is ~1–2% of demo size (~2–3 MB facts
  + ~2 MB track vs ~203 MB `.dem` avg), so storing facts is cheap; re-parsing demos per cross-match
  query is not viable. See ADR-S13.
- **D-028 (DEFERRED)** Pre-implementation prerequisites for D-025: (a) persistence/caching inventory
  (`docs/plan/12-persistence-inventory.md`, ADR-S14; first pass + staged migration proposal drafted)
  and (b) parser capability map + canonical fact inventory from the existing contract probe/audit,
  with the JS and Rust parser stacks documented (ADR-S15; first draft in
  `docs/plan/11-parser-capabilities.md`). Do not design tables before both exist.
- **D-029 (DEFERRED)** Use **one** SQLite database file (`gegenschlag.sqlite3`) for app-owned
  canonical facts/analytics with logical schema domains inside it, not multiple domain databases.
  Split only for a different process owner or a disjoint disposable/rebuildable cache, if a concrete
  need appears. See ADR-S16 in `10-storage-persistence.md`.
- **D-030 (LOCKED)** **Demo source scope:** official CS2 matchmaking (Valve GOTV), FACEIT, and HLTV
  downloads (hltv.org, for validation/cross-checking). Exotic/regional platform demo formats are
  not a requirement; do not spend parser/fixture/schema effort supporting them or adding
  compatibility branches. Optional event/prop availability can still vary by source and CS2 patch
  within scope; record it per source in the parser capability map / contract audit.

## Live economy companion

- **D-031 (LOCKED direction)** The most prominent live-economy surface is a **noob-friendly in-match
  companion for friends**, not the current developer/protocol dashboard: plain-language state and
to-do guidance, with future partially automated buy/force suggestions, drop targets, projections and
  scenario outlooks. Keep raw protocol/debug/session/config knobs available but demote them to the
  bottom or collapsed Config/Developer panels. Guidance is advisory, local-only and
  confidence-contextual, with manual overrides preserved. See
  [`13-live-economy-companion.md`](13-live-economy-companion.md) (ADR-E01..E04).
