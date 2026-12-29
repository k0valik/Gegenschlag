# 03 — Parser adapter, Node/NAPI, and 3D replay

## Current parser landscape

| Stack | Where | Disposition |
| --- | --- | --- |
| `demoparser2` (N-API Node addon) | Electron app (`src/lib/parser.js` + `parserAdapter.js`), FragLight helper scripts (`hud.cjs`, `cine.cjs`, `cam.cjs`, `info.cjs`, `parse.cjs`, `scene.cjs`, `bodycam.cjs`, …) | **Canonical** parser; one upstream package + adapter seam |
| `source2-demo` (Rust crate, vendored) | FragLight `core/src/skins.rs`, `core/src/voice.rs` | **Drop** with skins/voice/demo rewriting |
| `awpy` (Rust crate) | `demo_lab/replay` 3D viewer | **Temporary holdout**; focused later replacement/feed migration |

Current adapter state in DemoLab: `parserAdapter.js` normalizes the header and forwards
`parseEvents`/`parseTicks`/`parsePlayerInfo`; modules still requiring raw `./parser`:
`rounds.js`, `track.js`, `integrity.js`, `killMoves.js`, `playerMeta.js`, `drillStats.js`.
(`demo.js`, `parseWorker.js`, `highlightSnapshots.js`, `realDemoValidation.js`,
`recordingAnchors.js` already use the adapter.)

## Target parser architecture

```text
upstream @laihoe/demoparser2 release (win + linux N-API packages, pinned)
        │
        ▼
src/lib/parser.js (platform loader; one copy; no vendored rebuild by default)
        │
        ▼
src/lib/parserAdapter.js (the only module knowing demoparser2 names/fields/types)
   ├── normalized header / parser identity
   ├── typed/normalized event + tick extraction for every pass
   └── explicit patch/compatibility seam if upstream changes
        │
        ├── Electron main/workers/analysis modules (all JS callers)
        └── optional recording helper JS scripts (shared package/adapter)
```

### Demo source scope

Supported demo sources are **official CS2 matchmaking (Valve GOTV)**, **FACEIT**, and **HLTV**
(hltv.org, mainly for validation/cross-checking) — decision D-030. Other/exotic regional platform
demo formats are not a requirement; do not add parser compatibility branches or fixtures for them.
Optional events/props may still differ by source and CS2 patch within scope; track availability per
source in the contract fixture/audit (see `11-parser-capabilities.md`).

### Policies

- **D-007:** Consume upstream published `@laihoe/demoparser2` packages for Windows and Linux; stop
  vendoring/building our own `.node` binaries in the default path. Pin the exact package version in
  the root pnpm lockfile/release. Keep a documented local patch seam only if an upstream bug forces a
  temporary patch.
- Keep parser contract/health artifacts (`parseHealth.js`, parser contract fixtures/audit scripts,
  fixture tests) as regression guards when bumping upstream.
- Migrate all six direct `./parser` callers behind `parserAdapter.js`; add any normalization they
  need to the adapter instead of leaking raw event/field names.
- Recording helper scripts that stay JS should use the same platform parser package (and ideally the
  same adapter module) rather than a second staged copy of the binary.

### Node runtime / `node.exe` question

Two separate things are often conflated:

1. **Node runtime** (`node.exe`, 82 MB staged for the recording helper). Electron already ships Node;
   `matches.js` demonstrates spawning `process.execPath` with `ELECTRON_RUN_AS_NODE=1`.
2. **Native parser addon** (`demoparser2*.node`). Still needed by any JS caller. Moving callers to
   `parserAdapter` makes the implementation swappable and gives one package copy, but the adapter is
   not itself a parser replacement.

Plan:
- Spike `ELECTRON_RUN_AS_NODE=1` as the helper runtime: verify N-API addon loading under Electron's
  Node ABI, argument/env propagation through the Rust recording sidecar to the child process, and
  packaged-resource paths. If successful, delete standalone `node.exe` and the duplicate parser copy
  from the helper stage.
- Optional later simplification: port sidecar helper scripts (`hud.cjs`, `cine.cjs`, `cam.cjs`,
  `info.cjs`, `parse.cjs`, etc.) to Rust (using demoparser Rust API or data extracted by the app),
  removing Node from the recording path altogether. Keep `fixdemo`/demo rewriting dropped.
- **TODO — single central demoparser endpoint:** after trimming, the recording sidecar still
  spawns a Node helper child process for `hud.cjs` (`hud: "match"` / `keys`) using the same
  `@laihoe/demoparser2` package as Electron. Rewrite that last helper path so either (a) Electron
  precomputes/passes the HUD/keys frame data, or (b) the sidecar uses the demoparser Rust crate
  directly. Goal: one parser implementation and one parsing endpoint, no second runtime consumer.

## Demo modification / skins

- Fully drop demo-file rewriting, skin swapping, `skincat`, `source2-demo`, and `fixdemo` in the
  recording path. HLAE records the original demo file read-only.
- `scripts/slim-map.cjs` is used by DemoLab's map-export workflow and is not a skin parser; keep only
  if the map-export/preview workflow still uses it, in a tools location.

## 3D replay / preview consolidation

There are two 3D/preview efforts today:
- `demo_lab/replay` (`dust-replay`): standalone Rust viewer (eframe/glow), Windows + Linux, map-generic
  loading, HUD, models/animations, smoke/grenades/impacts, audio, geometry/lighting caches, CI.
- FragLight `core/src/scene3d.rs` + `src/s3d` + related preview/camera/map code: native 3D preview
  with `map.bin`/mesh formats, camera planning semantics, models/weapons. Most of the iced UI around
  it goes away with FragLight's UI.

Decision **D-009**: one unified 3D replay/preview crate based on `demo_lab/replay`, because it is
already cross-platform and closer to the replay use case.
- Later focused pass (subagent-friendly): compare FragLight scene3d/preview capabilities and port only
  missing useful pieces into the unified crate; do not maintain two 3D implementations.
- Align map/geometry/preview formats: `map-export`, `slim-map.cjs` → S3D2/`map.bin`, `heatel`, awpy-data
  geometry, and clip preview should share one geometry/scene/camera layer where practical.
- Highlight preview on Linux: JS clip preview (`clipPreview*` / SVG blockout) and 3D replay binary must
  both work in the Linux package; don't rely on Windows-only map caches.
- Progress after the focused port pass: FragLight's geometry-aware camera candidate/clearance/
  occlusion planning is now in `crates/recording/src/camera.rs` (+ `geometry.rs` AWMH mesh
  reader), using the existing cached `geometryPath` `.mesh` and falling back to POV when no clear
  placement exists. `dust-replay` now has `--start`/`--end`/`--round` highlight/round window
  playback, optional `--plan` JSON/HLAE-XML planned-camera preview, and an orbit/focus free camera.
  Prepass follow-up (see `12-3d-replay-prepass-findings.md`): generic map descriptors now parse
  `resource/overviews/<map>.txt` from `pak01_dir.vpk` (radar transform/lower threshold/bombsites)
  with marker-free degradation when absent; `surface()` now maps newer `csgo_environment[_blend]`
  and `csgo_simple_2way_blend` texture keys (`g_tColor1`/`g_tColor2`/`g_tColorA/B`), restoring the
  world geometry that had silently disappeared on Inferno/Ancient/Cache/Overpass; skybox prefab
  array origins are accepted. Multi-layer blend fidelity, glass/water, per-map lighting and
  Windows GPU validation remain for the main fix pass.

### `awpy` in `replay/`

`awpy` is used for more than events: segment decoding, send-table queries, tick property filters,
player state/stats inputs, projectiles/fires, events, snapshots, smoke network. Options for later:

1. Port the needed demo reading to the demoparser Rust crate/source (if its API exposes needed data).
2. Feed the viewer a compact pre-parsed replay cache produced by the shared parser/Electron layer
   (similar in spirit to the existing 2D track cache), and remove `awpy` from the viewer.
3. Keep `awpy` temporarily if neither is practical yet.

Why `awpy` was chosen: the viewer was vendored from upstream `feat/3d-replay`; it needs deep
low-level demo reading (send tables, per-tick entity/property segment decoding, player state,
projectiles/fires/smoke network, snapshots) rather than only high-level stats events. `demoparser2`'s
N-API addon is also a Node binding, while the replay binary is Rust. A replacement is therefore a real
spike/port, not a drop-in import.

Do not start this migration until the monorepo and other parser callers are on the adapter; keep
`awpy` pinned and isolated until a parity/validation spike proves the replacement.

## Experimental POV `hud:"game"` artifact

- `hud: "game"` is the only feature requiring the patched `AfxHookSource2.dll` (HLAE v2.193.2 +
  advancedfx PR #1174 + `clipforge-parts.patch`).
- Production path uses official HLAE releases; keep the patched DLL/patch/README as an archived
  experimental artifact (`resources/experimental/pov-game-hud/` or similar) without wiring it into the
  default contract/runtime manifest. Revisit after core consolidation; if revived, document HLAE
  re-patch/verify procedure and keep it optional.
