# Third-party notices

Gegenschlag includes or downloads the following third-party components. Their full license texts
are included in the repository (`licenses/`, crate license files) and, where applicable, in the
built installer (`resources/`). Exact pinned versions, upstream URLs, sizes, SHA-256 hashes and
per-platform layouts live in one place: `resources/runtime-dependencies/manifest.json`.

## FFmpeg

- **Component:** FFmpeg `N-130505-g065ec55e1d` (FFmpeg-Builds `autobuild-2026-12-21-12-44`, Windows
  shared x64 / Linux static x64)
- **Source:** https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-12-21-12-44
  (linked from https://ffmpeg.org/download.html)
- **License:** GNU General Public License v3 (license text in `licenses/FFmpeg-LICENSE.txt`; the
  downloaded archive also carries `LICENSE.txt` beside the binary in the managed dependency folder)
- **Pin/runtime:** `resources/runtime-dependencies/manifest.json` records the exact release,
  per-platform URL, size, SHA-256 and layout. FFmpeg is **not bundled** in the installer and is not
  downloaded at build time; the Electron-main runtime dependency manager downloads the exact pinned
  archive only on explicit user Install/Update, verifies size/SHA-256 before extraction and installs
  into `<userData>/dependencies/ffmpeg`. No background/runtime self-update or upstream-latest lookup
  is performed.

## HLAE (AdvancedFX)

- **Component:** HLAE v2.193.2 portable (`hlae_2_193_2.zip`)
- **Source:** https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2
- **License:** MIT (license text in `licenses/HLAE-LICENSE.txt`; the downloaded archive also
  contains upstream third-party license files under `LICENSES/`)
- **Pin/runtime:** `resources/runtime-dependencies/manifest.json` records the exact version, official
  release URL, size and SHA-256. HLAE is **not bundled** in the installer and is not downloaded at
  build time; the Electron-main runtime dependency manager downloads the exact pinned archive only
  on explicit user Install/Update, verifies size/SHA-256 and atomically installs it into
  `<userData>/dependencies/hlae`. No upstream-latest lookup is performed. Production uses the
  official upstream HLAE release without a custom hook.

## OBS Studio

- **Component:** OBS Studio `33.0.3` (Windows x64 portable ZIP / Ubuntu 26.04 x86_64 `.deb`,
  obs-websocket `5.7.6`)
- **Source:** https://github.com/obsproject/obs-studio/releases/tag/33.0.3
- **License:** GNU General Public License v2.0 or later (`licenses/OBS-LICENSE.txt`). OBS is
  managed as a pinned external release and invoked as an external process; it is never linked into
  Gegenschlag and its code/assets are not bundled in app internals.
- **Pin/runtime:** `resources/runtime-dependencies/manifest.json` pins the per-platform official
  artifacts, sizes and SHA-256 hashes; the Electron-main manager downloads them only on explicit
  Install/Update into `<userData>/dependencies/obs`. Linux `.deb` extraction is managed locally and
  requires the target distribution's shared libraries.

## Recording engine (`fraglight-engine` sidecar)

- **Component:** Monorepo recording sidecar built from `crates/recording` (trimmed from the
  FragLight fork by k0valik; upstream BeanDx/FragLight v0.28.0, copyright BeanDx, MIT)
- **Source:** https://github.com/k0valik/Gegenschlag (`crates/recording`), forked from
  https://github.com/BeanDx/FragLight
- **License:** MIT (see `licenses/FragLight-LICENSE`, staged as
  `resources/recording-engine/LICENSE`)
- **Build/packaging:** CI builds `fraglight-engine` in the root Cargo workspace
  (`cargo build --release -p fraglight-engine`); `scripts/recording-engine.js` stages the local
  workspace binary into `build/recording-engine` with a `manifest.json` recording version, size and
  SHA-256. Electron-builder bundles it as `resources/recording-engine/fraglight-engine.exe`
  (Windows only). The binary is not committed or downloaded at runtime.
- **Notes:** The sidecar performs recording orchestration over stdio using explicit paths supplied
  by the app. It does not own external asset downloads or updates; the Electron-main runtime
  dependency manager is the single download/verify/install layer. Slice 5/6 features
  (`effects.v2`, `camera.v2`, `hud.none`) add no network or asset-download surface.

## Patched HLAE hook (`mirv_pov` / experimental artifact)

- **Component:** `AfxHookSource2.dll` built from HLAE `v2.193.2` (MIT) with the `mirv_pov` commits
  of https://github.com/advancedfx/advancedfx/pull/1174 applied, plus FragLight's
  `clipforge-parts.patch`.
- **Location:** kept only as an experimental, non-production artifact under
  `resources/experimental/pov-game-hud/` (`AfxHookSource2.dll`, `LICENSE-HLAE.txt`, `README.md`,
  `clipforge-parts.patch`). It is **not** in `resources/runtime-dependencies/manifest.json` and is
  not staged into production packages. Production uses official upstream HLAE releases.

## Node.js (recording helper)

- **Component:** Node.js `26.15.1` Windows x64 `node.exe` (official build)
- **Source:** https://nodejs.org/dist/v26.15.1/win-x64/node.exe
- **License:** MIT; the official `LICENSE` file (`licenses/Node-LICENSE`, shipped as
  `resources/recording-helper/LICENSE-NODE.txt`) also carries the notices for third-party
  components bundled into Node.js.
- **Pin:** `resources/runtime-dependencies/manifest.json` (recording-helper pin) records the exact
  URL, size (`100523336`) and SHA-256
  (`b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e`).
  `scripts/node-vendor.js` downloads and verifies it at build time into the gitignored
  `build/node/` cache (or verifies `NODE_EXE`); it is not committed and is never downloaded at app
  runtime.

## Recording helper (`crates/recording/scripts/hud.cjs` + upstream parser package)

- **Component:** local `crates/recording/scripts/hud.cjs` (trimmed FragLight recording helper,
  MIT, copyright BeanDx, fork modifications by k0valik)
- **Source:** https://github.com/k0valik/Gegenschlag (`crates/recording/scripts/hud.cjs`)
- **License:** MIT (see `licenses/FragLight-LICENSE`, shipped as
  `resources/recording-helper/LICENSE-FRAGLIGHT.txt`).
- **Pin/staging:** `resources/runtime-dependencies/manifest.json` pins the exact `hud.cjs` SHA-256
  (`4ac23b2d86bcdf913e84d1f585b143f642e3fb27ba588ed6f87231289571d67e`).
  `scripts/recording-helper.js` copies `hud.cjs` verbatim, copies the upstream
  `@laihoe/demoparser2` and platform package from the workspace `node_modules` (no vendored binary
  shim), copies the pinned Node.js executable and license files, and records all hashes in
  `manifest.json`; electron-builder bundles this as `resources/recording-helper/`. No helper file
  is downloaded at runtime.

## demoparser

- **Component:** `@laihoe/demoparser2` `0.42.0` upstream N-API package (Windows/Linux platform
  packages pinned in the root pnpm lockfile)
- **Source:** https://github.com/LaihoE/demoparser
- **License:** MIT (see `licenses/demoparser2-LICENSE`)

## Map collision geometry (awpy-data)

- **Component:** `geometry.zip` from `pnxenopoulos/awpy-data` release `2000955`
- **Source:** https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955
- **License:** MIT. Downloaded only on explicit optional user Install/Update into
  `<userData>/dependencies/geometry` after size/SHA-256 verification.

## OCR models / MNN runtime (optional vision tooling)

- **Component:** PP-OCRv6 small/medium `.mnn` models and charsets from `k0vaclanker/ocr-rs`
  (Apache-2.0), MNN `3.6.1` prebuilt runtime metadata (Apache-2.0). External/optional entries are
  recorded in `resources/runtime-dependencies/manifest.json`; validation-only tooling lives under
  `crates/engine/scripts/ocr/`.

## Electron and bundled dependencies

Electron and Chromium notices are included by electron-builder as `LICENSE.electron.txt` and
`LICENSES.chromium.html` beside the application executable. Production npm dependencies under
`node_modules/` retain their own license files in the packaged application. Gegenschlag engine
licenses/notices are copied from `crates/engine/LICENSE` and `crates/engine/NOTICE`.

## Maintainer-only map export helper (`tools/map-export/`, not bundled)

- **Component:** Gegenschlag original Rust helper source (`tools/map-export/`), build-time crates
  pinned in `tools/map-export/Cargo.toml` + `Cargo.lock`; not compiled into or shipped with the
  Gegenschlag installer/runtime.
- **Dependencies:** `heatel` 0.2.0 (https://github.com/alexstanovoy/heatel, MIT) and `serde_json`
  1.0.157 (https://github.com/serde-rs/json, MIT / Apache-2.0). Crates are fetched from crates.io
  at maintainer build time only and are not vendored in this repository.
- **Local assets:** The helper reads the maintainer's local CS2 map VPK read-only; no Valve map
  assets, exported `.glb` or `map.bin` files are redistributed in this repository.
