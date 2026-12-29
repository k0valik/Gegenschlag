# Gegenschlag

Personal/friend-group Counter-Strike 2 desktop application: demo analysis, highlight discovery,
preview/replay, optional live economy/GSI/OBS support, and Windows-only HLAE highlight recording.

This repository is being consolidated from three old repositories into one monorepo. The current
tree is in bootstrap/reorganization phase; see [`docs/plan/README.md`](docs/plan/README.md) for the
architecture, decisions, migration phases, and open questions.

- App: Electron UI from the old `demo_lab` codebase (rebranded to Gegenschlag).
- Rust workspace: `crates/engine`, `crates/recording` (Windows recording), `replay/` (3D viewer),
  `tools/map-export`.
- Old checkouts (`FragLight`, `demo_lab`, old `Gegenschlag`) are kept locally under ignored
  `legacy/` as reference material only.

## Run the current Electron app

The app runs from source with the root `package.json`:

```bash
pnpm install --frozen-lockfile
pnpm start
```

- **Electron binary:** pnpm does not install Electron's binary during `pnpm install` in this repo.
  `pnpm start` downloads it automatically on the first run; to fetch it explicitly first:
  `node node_modules/electron/install.js`. (`electron-builder` downloads its own copy for packaging.)
- **Windows:** `Start Gegenschlag.bat` is a convenience launcher that installs `node_modules` and
  Electron on first use (`pnpm start` is the canonical command).
- **Linux sandbox note:** in restricted/unprivileged environments Electron may abort with a
  `chrome-sandbox` SUID error. For local development use `pnpm exec electron . --no-sandbox` (not for
  packaged builds).
- **First launch:** the in-app setup dialog offers required/optional pinned runtime downloads
  (FFmpeg, HLAE/recording assets, geometry, OBS, OCR models). Nothing is downloaded automatically;
  components are installed under `<userData>/dependencies` only after explicit selection. Demo
  folders are auto-detected from the local Steam/CS2 installation; add/override folders in Settings.
  Dev-only overrides: `DEMOLAB_USERDATA=<dir>`, `DEMOLAB_DEMO_DIR=<dir>`.
- **Rust components (sidecars/replay/economy):** build them when needed with
  `cargo build --locked --workspace --release` (or target one package, e.g.
  `cargo build --locked --release -p gegenschlag-engine`). The Windows-only recording crate can be
  built on Windows; Linux packages include the economy engine and 3D replay binaries, but not the
  Windows-only recording sidecar or recording helper.
- **3D replay viewer from source:** `cargo build --locked --release -p dust-replay` and run
  `target/release/dust-replay[.exe]`, or use `pnpm run replay:shots` for headless screenshots.

## Verification and smoke checks

```bash
pnpm run check          # lint + format:check + JS tests
pnpm run smoke:ui       # headless Electron UI smoke: dependency dialogs, economy fixture/popout, main pages
pnpm run smoke:local    # opt-in real local corpus + real Electron UI check against detected CS2 replays
pnpm run smoke:engine   # live economy/GSI engine smoke (uses target/release or target/debug engine)
```

- `smoke:ui` writes screenshots and `evidence.json` under `screenshots/ui-smoke/` (override with
  `-- --out <dir>`). It uses an isolated empty CS2/demo state, so it stays fast and deterministic
  even when a real CS2 install is present. On Linux without a display it wraps Xvfb.
- `smoke:local` defaults to the detected Steam/CS2 `game/csgo/replays` folder (or pass
  `-- --demo-dir <dir>`); it validates full analysis, recording-job handoff, 2D track and clip
  preview for every `.dem`, then runs real Electron screenshots and confirms every demo parses
  healthy with no recorded failures. Demo files and caches stay local/gitignored.
- `smoke:engine` builds are not implicit: build `gegenschlag-engine` first if no binary exists under
  `target/`.
- `pnpm run screenshots -- --direct --pages overview,matches,settings` remains available for manual
  visual inspection; `--help` lists all pages/options.
- **Clip Preview visual check:** `node scripts/screenshots-clip-preview.js --demos <replays-folder>
  --seed-userdata <app-userData>` opens the real Clip Preview modal in headless Electron and saves
  full-modal captures to `docs/screenshots/clip-preview/` (default presets `pov-only,victim-pov`;
  override with `--presets`). `--seed-userdata` copies cached demo-data and links the local AWMH
  geometry cache (`dependencies/geometry/<map>.mesh`) read-only into an isolated userData folder;
  `--geometry <folder>` can point at a geometry cache explicitly. Intermediate captures and logs
  stay under the gitignored `screenshots/clip-preview-pass/` folder.
