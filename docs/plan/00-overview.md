# 00 — Overview

## Product

**Gegenschlag** is a personal/friend-group desktop application for Counter-Strike 2 demo analysis,
highlight discovery, preview/replay, optional live economy/GSI/OBS support, and (on Windows) HLAE-based
highlight recording.

It is not a public platform. Optimize for ease of modification, low maintenance overhead,
reproducibility, and a clean friend-facing install/release flow rather than hypothetical third-party
API compatibility.

## Target runtime shape

```text
Gegenschlag app (Electron main/preload/renderer/workers)
│
├── Rust engine sidecar (`engine`, stdio NDJSON)
│     GSI listener, economy/economy-eval, OBS capture, vision/OCR runtime seams
│
├── Rust recording sidecar (`recording`, stdio NDJSON; Windows only)
│     HLAE/CS2 orchestration, POV/camera, HUD frames, preset effects, FFmpeg
│     Optional experimental artifact: patched POV DLL for hud:"game"
│
├── Rust 3D replay/preview binary (`replay`, both platforms)
│     Unified 3D viewer/preview crate, possibly extended with FragLight scene/preview pieces
│
├── JS demo parser seam (`parserAdapter` → demoparser2 N-API package)
│     One adapter owns demoparser2 types/fields; all app callers migrate behind it
│
└── Central runtime dependency manager (Electron main)
      Pinned external binaries: HLAE, FFmpeg, awpy-data geometry, OBS, OCR/MNN, etc.
      Verify/download/install into one app data directory; sidecars receive explicit paths
```

The app ships as **one installer/portable package per OS** (Windows installer, Linux AppImage; exact
formats to be finalized). Sidecars and the app are built from the single monorepo and staged into the
package. Optional external tools/assets are downloaded at runtime from vetted, release-pinned upstream
releases into a centralized app-data directory — friends do not install Rust/Cargo/Node toolchains.

## Goals

- One repository and one build graph: one Cargo workspace, one root pnpm package/lockfile.
- One centralized version policy for compile-time dependencies and one release manifest for
  runtime-downloaded binaries.
- Linux and Windows parity for all features except HLAE recording (and Windows-specific experiments).
- One canonical demo-parsing seam (`demoparser2` via adapter); remove the other parser stacks where
  possible and isolate the last holdout (3D replay `awpy`) for a focused migration.
- One unified 3D replay/preview crate based on the existing Linux-capable `demo_lab/replay` viewer.
- Collapse the old economy engine's crate sprawl into one `engine` crate with modules and binary targets.
- Trim FragLight to the recording functionality that is actually wanted; drop its native UI and
  unwanted features.
- Clean rebrand to **Gegenschlag**, clean new install paths, no migration/backward-compatibility code.
- Fresh git repository; preserve useful old docs/logs in an archive folder and drop large promo media.

## Non-goals

- Rewriting the Electron application (DemoLab UI/features) in Rust as part of consolidation.
- Linux recording/HLAE support.
- Skin swapping, demo-file rewriting, voice-chat preview/masks, music, Pixel world in the default
  recording path.
- Maintaining old pin/contract/mirror automation between separate repositories.
- Public extension API stability or third-party compatibility contracts.
- Preserving existing user data, settings, cache paths, or old release identities.

## Data and identity (new clean install)

- App/package name: `Gegenschlag`; owner/github namespace `k0valik`.
- New Electron appId/productName/artifact names/userData directory; old `cs2-demolab` paths are not
  migrated or reused.
- Runtime managed dependency directory lives under the new Electron userData directory (per platform):
  single location for downloaded binaries/assets and their records/state.
- Old checkouts remain available under the workspace (eventually moved into an ignored `legacy/`
  reference folder) and are never built by the new repo.
