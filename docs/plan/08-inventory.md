# 08 — Reference inventory (pre-consolidation)

Read-only snapshot of the three old checked-out repositories as of planning. These paths now live
under ignored `legacy/` after the first reorganization pass; this file remains a historical
reference for bootstrap decisions, not a target to preserve.

## Checkouts

| Old path | HEAD | Role | Size notes |
| --- | --- | --- | --- |
| `demo_lab/` | `e28f2f7` (merge PR #4; main already includes `feature/recording-engine-handoff`) | Electron app; source of Gegenschlag UI/app; includes `replay/` Rust viewer, `scripts/map-export/` Rust helper, vendored parser binaries, extensive docs/tests | `.git` ~31 MB |
| `FragLight/` | `8de9990` (v0.28.0) | Native Iced app + `core` + `sidecar` recording engine, helper scripts, `pixelhook`, UE project, promo site/docs/media | working tree ~333 MB; `.git` ~172 MB; docs ~52 MB; site ~56 MB |
| `Gegenschlag/` (old) | `73c770e` | Live economy/GSI/OBS/vision Rust workspace (6 workspace members + separate `scripts/ocr/probe` crate) | `.git` ~5 MB |

Current `demo_lab` pins match checked-out heads (`vendor/fraglight/PIN.json` = `8de9990`,
`vendor/gegenschlag/PIN.json` = `73c770e`). `demo_lab` release builds FragLight from a pinned
checkout and stages it + helper + replay; old Gegenschlag engine is not staged in the current
release.

## Build units / manifests today

- Cargo lockfiles/workspaces:
  - `FragLight/Cargo.toml` (root app + `core` + `sidecar`; app root workspace)
  - `FragLight/pixelhook/Cargo.toml` (separate workspace; Pixel world; dropping)
  - `FragLight/vendor/source2-demo/` (vendored crate; dropping with skins/voice)
  - `demo_lab/replay/Cargo.toml` (standalone; keep as replay crate)
  - `demo_lab/scripts/map-export/Cargo.toml` (standalone tool)
  - `Gegenschlag/Cargo.toml` (6-member workspace: gsi, core, capture, engine, vision-cli, vision-runtime)
  - `Gegenschlag/scripts/ocr/probe/Cargo.toml` (validation probe; references missing `../../../prior-art/ocr-rs`)
- JS lockfiles: `demo_lab/pnpm-lock.yaml` (pnpm 12.30.1), `FragLight/package-lock.json` (npm; delete).
- Python validation lock: `Gegenschlag/scripts/ocr/requirements.lock`.

## Rust crate notes (current)

- `Gegenschlag/crates/gegenschlag-core`: pure rules/economy/vision/parity (~38 files).
- `gegenschlag-gsi`: adapted `cs2-gsi` (MIT OR Apache-2.0; license files retained in crate).
- `gegenschlag-capture`: OBS websocket/capture/frame store (~8 files), some Windows-specific cfg.
- `gegenschlag-engine`: binary `gegenschlag-engine` + eval bins (~16 files), protocol/session/dispatch.
- `gegenschlag-vision-cli` (1 file), `gegenschlag-vision-runtime` (~8 files): model-free CLI/runtime
  seams; external OCR probe/model paths optional.
- Target: collapse all app engine code into one `crates/engine` crate with modules/bins; keep
  `scripts/ocr/probe` out of workspace.

- `FragLight/core` modules used by recording sidecar include `rec/*` (render, pov, ffmpeg, hlae,
  assets, host, planner/camera shared, etc.), `hud`, `music`/`steam`/`util` reachable pieces;
  `source2-demo` only in `skins.rs`/`voice.rs` (not reachable from sidecar). Sidecar root:
  `FragLight/sidecar` (`fraglight-engine`), Windows-only binary because `clipforge-core` is
  `cfg(windows)` dependency and core has unconditional Windows imports.
- `FragLight/src` root app is Iced UI (iced/rfd/glam/bytemuck/gltf/cpal/image/arboard/windows-sys);
  drop. `pixelhook` separate cdylib; drop with Pixel world. `ue/CS2Cine` Unreal scripts; archive/defer
  with bodycam/UE. `site/` and `docs/` promo/media; delete large videos, archive useful notes.

## Runtime external components (current DemoLab manifest, 14 entries)

`demo_lab/vendor/runtime-dependencies/PIN.json` currently tracks:

- `demoparser2`: bundled N-API parser, version 0.42.3 (upstream source contract commit `857808f`),
  Windows+Linux binaries, MIT. Target: upstream published package via pnpm/package; adapter.
- `fraglight-engine`: bundled sidecar, version 0.28.0 / commit `8de9990`, Windows target, MIT.
  Target: built from local recording crate; Windows bundle; protocol changes after trimming.
- `pov-hook`: patched HLAE POV DLL, SHA `3f4bbbef…`, Windows; used only `hud:"game"`. Target:
  experimental artifact, not production path.
- `hlae`: downloadable v2.193.2 official GitHub release, Windows, MIT. Target: central runtime
  download (official release).
- `ffmpeg`: downloadable FFmpeg-Builds `autobuild-2026-12-21-12-44` / `N-130505-g065ec55e1d`,
  Windows+Linux assets, GPLv3. Target: central runtime download.
- `recording-helper`: bundled Node `22.12.0` node.exe (~82 MB), `hud.cjs`, parser shim, Windows,
  optional. Target: remove standalone Node/duplicate parser if Electron-as-Node works; helper only
  Windows.
- `replay3d`: bundled `dust-replay`, version 0.1.0, Windows+Linux. Target: unified replay crate
  bundled both platforms.
- `geometry`: downloadable awpy-data release tag `2000955`, `geometry.zip` (~47 MB), Windows+Linux,
  optional/consent. Target: central runtime download.
- `gegenschlag-engine`: currently `delivery: external`, version 0.1.0 / commit `73c770e`, MIT,
  Windows+Linux expected. Target: built from local engine crate, bundled both platforms.
- `obs`: external probe, version `33.0.3`, GPL-2.0-or-later, optional. Target: central manager pinned
  portable/release artifact Windows+Ubuntu (verify Linux artifact format; current Gegenschlag docs
  note 33.0.3 Linux `.deb` Ubuntu 26.04 only, local validation used apt 32.1.0).
- `ocr-small`, `ocr-medium`: external OCR model files (PP-OCRv6 small/medium), Apache-2.0, optional;
  pinned hashes in old Gegenschlag PIN/MODEL_PINS.
- `ocr-mnn`: external MNN 3.6.1 runtime, optional/static stub.
- `cs2`: prerequisite, external probe (Steam/CS2 install), both platforms.

Other external/tooling (not in app runtime manifest):
- OBS (external GPL-2.0 process), Python OCR validation tooling (`requirements.txt/lock`,
  `scripts/ocr`, `ocr-probe`), Source2Viewer/VRF/CS2 install for radar/map extraction, Node toolchain
  for build/dev, Rust toolchain 1.100.1 pinned in old repos, pnpm 12.30.1, Electron 44.9.1,
  electron-builder 26.18.0.
- HLAE POV DLL built from HLAE `v2.193.2` + advancedfx PR #1174 + `clipforge-parts.patch`; only for
  `hud:"game"`; experimental.

## Existing workflows (to remove/merge into root)

- `demo_lab/.github/workflows`: `ci.yml`, `codeql.yml`, `dependency-review.yml`, `parser.yml`,
  `recording-engine.yml`, `release.yml` (Windows only), `replay.yml`, `upstream-watch.yml`.
- `FragLight/.github/workflows`: `ci.yml`, `pages.yml`, `release.yml`.
- `Gegenschlag/.github/workflows`: `ci.yml`, `release.yml`.

## Licenses/provenance to preserve

- `FragLight/LICENSE`: MIT, copyright BeanDx (fork modifications by k0valik); also HLAE/other notices
  under `res/pov`, `res/pixel`, etc. as applicable.
- Old `Gegenschlag`: MIT (k0valik); `NOTICE`, `THIRD-PARTY-NOTICES.md`; `gegenschlag-gsi`
  `LICENSE-MIT` + `LICENSE-APACHE` (adapted from `cs2-gsi`, MIT OR Apache-2.0).
- `demo_lab`: no LICENSE file found in current tree/history; fork of `Ze-Chr0ME/demo_lab`
  (upstream baseline commit noted `0e860b4`). Keep fork attribution/third-party notices and decide
  new project license.
- Third-party runtime licenses: demoparser2 MIT; Node MIT (if still used); HLAE MIT; FFmpeg GPLv3
  (runtime download; include notices); OBS GPL-2.0 (external separate process; notices); awpy-data
  MIT; OCR/MNN/OCR-rs Apache-2.0 etc.
- Old docs to archive selectively: `fork_docs`/ADRs/design notes/logs, `Gegenschlag/docs`,
  `FragLight` README/release notes maybe; delete promo videos/screenshots/site media as desired.
