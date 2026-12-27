# 02 — Target repository layout

The root of the new repository is the current workspace (`Gegenschlag-proj` during bootstrap; rename the
folder/remote to `Gegenschlag` when convenient). The old checkouts were moved to ignored `legacy/`
(`legacy/FragLight`, `legacy/demo_lab`, `legacy/Gegenschlag-engine`) and are reference material only.

## Proposed tree (names can be adjusted during bootstrap)

```text
Gegenschlag/
├── Cargo.toml                    # single workspace (all Rust crates)
├── Cargo.lock                    # single lockfile
├── rust-toolchain.toml           # one pinned toolchain
├── package.json                  # single Electron app package
├── pnpm-lock.yaml                # single JS lockfile
├── pnpm-workspace.yaml           # policy/catalog only if multiple JS packages emerge
├── src/                          # Electron main/preload/renderer/workers (from demo_lab)
├── tests/                        # JS tests + fixtures/contracts
├── scripts/                      # app/build/dev scripts (trimmed)
├── build/                        # icons/build resources
├── crates/
│   ├── engine/                   # old Gegenschlag workspace collapsed into one crate
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── main.rs           # gegenschlag-engine
│   │       ├── protocol.rs
│   │       ├── rules/            # economy, ledger, loadout, suggestions, calibration
│   │       ├── gsi/              # adapted cs2-gsi (attribution/license notices kept)
│   │       ├── capture/          # OBS websocket/capture, managed launch plans
│   │       ├── vision/           # model-free vision/identity/evidence types + CLI helpers
│   │       └── bin/              # vision CLI/runtime, eval tools as needed
│   ├── recording/                # trimmed FragLight recording engine + sidecar binary
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs            # pure protocol/camera/planner modules testable on Linux
│   │       ├── main.rs           # fraglight-engine sidecar (Windows-only runtime)
│   │       └── ...               # HLAE/CS2/render/HUD/effects/ffmpeg orchestration
│   └── replay/                   # unified 3D replay/preview crate (or keep top-level `replay/`)
├── resources/                    # app/replay/recording resources that must ship
│   ├── icons/
│   └── experimental/
│       └── pov-game-hud/         # optional later: patched DLL + patch + README, not wired
├── tools/
│   └── map-export/               # workspace member or explicitly excluded helper
│   └── ocr-validation/           # optional archived validation harness if retained
├── archive/                      # useful old docs/logs/notes; no large videos/promo media
├── docs/                         # project docs (this plan, future ADRs/manuals)
├── legacy/                       # ignored old checkouts during transition (or keep outside repo)
└── .github/workflows/            # root workflows only
```

### Why these boundaries

- **`crates/engine`**: all economy/GSI/capture/vision code is pure Rust and small enough to navigate as
  modules. One crate, optional Cargo features for capture/vision if useful, multiple `[[bin]]` targets.
  The `gegenschlag-gsi` adapted code keeps its `LICENSE-MIT`/`LICENSE-APACHE` and provenance note.
- **`crates/recording`**: one crate, not `core` + `sidecar` + app. Pure protocol/camera/planner modules
  can be unit-tested on Linux; the recording binary/core is `cfg(windows)`/Windows-targeted because
  HLAE/CS2 recording is Windows-only. It contains only the recording subset, not UI/skins/voice/music.
- **`crates/replay`**: separate because it pulls eframe/glow/audio/graphics dependencies and builds a
  standalone binary; it is the single 3D viewer/preview crate. Start from `demo_lab/replay`. Keep
  `map-export` as a tool crate/bin, not part of the app runtime.
- **Electron app** stays JS at root (`src/`, `tests/`, `scripts/`), minimizing churn vs. moving to
  `apps/desktop/`. If a shared JS package (parser adapter/helper scripts) is extracted, add a pnpm
  workspace package and use catalogs for shared versions.

## Root Cargo workspace rules

- Every Rust crate package lives in the root workspace; remove nested `[workspace]` declarations
  (`pixelhook` goes away with Pixel world; `vendor/source2-demo` is removed; `replay`, `map-export`,
  and old engine members become workspace members or explicitly excluded tools).
- One `Cargo.lock`, one `rust-toolchain.toml`, one release profile (or documented per-package
  `[profile.release.package.*]` overrides if `replay` genuinely needs different optimization).
- Shared dependency versions live in `[workspace.dependencies]`, inherited with `.workspace = true`.
  Exact pins after the dependency bump; `cargo tree -d` tracks unavoidable transitive duplicates.
- `scripts/ocr/probe` currently references a missing external path and has old pins; it is not part of
  the app workspace. Archive or move to optional tools with explicit instructions.

## Old checkouts during transition

The old repos are kept present under git-ignored `legacy/` (`legacy/FragLight`, `legacy/demo_lab`,
`legacy/Gegenschlag-engine`), out of the new build graph. Rename the old `Gegenschlag` folder to avoid
confusion with the new product. Never make the new repo depend on files under `legacy/`.
