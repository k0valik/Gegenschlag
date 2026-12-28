# 07 — Bootstrap / migration plan

All old code is non-production and changeable with no compatibility obligations. Each phase should
leave a buildable/testable checkpoint where practical. Delete/archive before upgrading dependencies.

## Current bootstrap status (file moves started)

- Old checkouts moved to ignored `legacy/` (`legacy/FragLight`, `legacy/demo_lab`, `legacy/Gegenschlag-engine`).
- Electron app base (`src/`, `tests/`, `scripts/`, `replay/`, `build/`, configs/manifests) copied to root;
  old docs/vendor/readmes/workflows archived under `archive/`; large promo media left in `legacy/`.
- `crates/engine` created by copying the old economy workspace modules into one crate (`src/core`,
  `src/gsi`, `src/capture`, `src/vision_runtime`, engine binary modules/bins/tests); old crate import
  paths mechanically rewired to `gegenschlag_engine::...`/`crate::<module>::...`; fixtures/contracts/
  docs/scripts/licenses copied under `crates/engine/`.
- `crates/recording` created from the trimmed FragLight recording core + sidecar sources; dropped
  skins/voice/`source2-demo`/UI/site/pixel assets; helper scripts and `assets/PINS.json` moved with it;
  POV `game` hook/patch archived as `resources/experimental/pov-game-hud/`; bodycam/UE archived under
  `archive/fraglight/`.
- `replay/` copied to root as a workspace member; nested lock/toolchain archived; `tools/map-export`
  contains `map-export` + `slim-map.cjs`; retired cross-repo pin scripts/tests archived.
- Root `Cargo.toml` workspace, `rust-toolchain.toml`, `Cargo.lock`, `AGENTS.md`, `GGSC_TODO.md`,
  `.gitignore`, licenses and metadata created/copied. Parallel agents completed parser adapter
  migration, recording trim, and the centralized runtime dependency manager/manifest.
- Local verification passed: workspace `cargo fmt --check`, `cargo clippy --workspace --all-targets
  --locked -- -D warnings`, `cargo test --workspace --locked`, JS `pnpm run lint`,
  `pnpm run format:check`, and `pnpm run test`. Root CI workflows added
  (`.github/workflows/ci-js.yml`, `ci-rust.yml`). Push/GitHub Actions verification is next.
- Migration UI/runtime verification harness added: `pnpm run smoke:ui` (isolated headless Electron
  dependency/onboarding dialogs, economy fixture/popout, main pages), `pnpm run smoke:local`
  (full local CS2 replay corpus validation + real Electron parse/UI check), and
  `pnpm run smoke:engine` (live GSI/economy engine smoke). `scripts/smoke-gegenschlag.js` paths
  rewired to the workspace binary/fixture layout.
- Parser pin bumped `@laihoe/demoparser2` 0.42.0 → 0.42.3 after UI verification showed the
  published 0.42.0 npm binary rejecting current CS2 (patch 14202) GOTV demos; 0.42.3 parses the full
  17-demo local corpus healthy. Rebranding cleanup (visible DemoLab naming/title strings) remains.

## Phase 0 — Decisions and reference inventory (current)

- Planning docs written under `docs/plan/`.
- Remaining decisions tracked in `09-open-questions.md` (e.g. `steamGc` drop, `steamStorage`).

## Phase 1 — New repo skeleton (fresh history)

1. Prepare root at `/home/k0valik/projects/Gegenschlag-proj` (rename to `Gegenschlag`/repository
   remote when convenient). Initialize a fresh git repository (no history merge).
2. Move old checkouts into an ignored `legacy/` folder (or keep outside the new repo root):
   `legacy/FragLight`, `legacy/demo_lab`, `legacy/Gegenschlag-engine` (rename old `Gegenschlag`
   folder to avoid confusion). Keep old repos untouched separately.
3. Copy the current `demo_lab` working tree (main) as the app base into the new root, excluding
   `.git`, nested `vendor/` pins/helpers that will be replaced, old workflows, promo/docs not needed.
   Do not copy history.
4. Create `archive/` and move useful historical docs/logs/notes there; drop large promo videos/media
   and obsolete inherited docs that no longer apply. Keep required licenses/notices.
5. Establish:
   - root `Cargo.toml` workspace + `Cargo.lock` + `rust-toolchain.toml`
   - root `package.json` + `pnpm-lock.yaml` (pnpm only; delete npm lockfile from FragLight)
   - root `.github/workflows/` with initial Windows+Linux JS/Rust check jobs
   - `.gitignore` ignoring build outputs, `legacy/`, local demos/eval dirs, `node_modules`, targets.
6. Rebrand app identity in copied Electron code: `Gegenschlag`, owner `k0valik`, new appId/productName/
   userData path, remove old `cs2-demolab` migration/updater links.

## Phase 2 — Trim and collapse into target shape

1. **Remove cross-repo glue first:** old subfolder workflows; `vendor/fraglight`, `vendor/gegenschlag`,
   `vendor/recording-assets`, `vendor/recording-helper`, `vendor/node`, `vendor/demoparser2` pin trees;
   `scripts/check-cross-repo-contracts.js`, `check-fraglight-contract.js`, `check-release-pins.js`,
   `sync-gegenschlag-protocol.js` mirror checks, `check-upstream-dependencies.js` (replace later).
   Keep behavior-level protocol/parser fixture tests.
2. **Trim FragLight to recording crate:**
   - copy needed `sidecar/` + minimal `core/` recording modules into `crates/recording` (one crate,
     pure lib modules + Windows binary); remove `iced` UI root, `pixelhook`, `ue/`, `site/`, installer,
     promo docs, fonts/assets not needed.
   - remove skins/voice/demo rewriting/`source2-demo`, `fixdemo`, music, Pixel world, voice masks/
     preview. Keep POV/camera/effects/HUD/ffmpeg/HLAE orchestration and needed helper scripts/assets.
   - move POV `game` hook/patch/README to `resources/experimental/pov-game-hud/` as optional artifact;
     production contract uses official HLAE; strip `game` mode/POV dependency from default manifest.
   - decide ReShade/bodycam/UE later; archive their source.
3. **Collapse old Gegenschlag to `crates/engine`:** merge six workspace crates into one crate with
   modules + bins; preserve GSI licenses/attribution; drop/move `scripts/ocr/probe`; remove nested
   Cargo workspace/lockfiles across the repo.
4. **Replay:** move `demo_lab/replay` to workspace member `crates/replay` (or keep path `replay/`);
   integrate into root Cargo workspace; keep Linux apt deps in CI; defer scene3d merge/awpy replacement.
5. **App cleanups:** remove dropped Features/UI/code paths and tests referencing removed pin scripts;
   remove old updater/migration code; decide/remove `steamGc`/`koffi` per open decision; clean
   runtime dependency old assets manager modules to be replaced.

## Phase 3 — Centralize dependencies and runtime manager

1. Implement one runtime manifest (new schema under e.g. `resources/runtime-dependencies/manifest.json`
   or generated into app) + one Electron-main dependency manager: local probe/version check, manifest
   diff, prompt/UI, pinned origin download, size/SHA verification, safe extraction, atomic install to
   centralized userData dependencies dir, persisted state, error/offline handling.
2. Remove recording sidecar asset download/update code and old Electron asset bridge/IPC; pass
   resolved paths to sidecars. Update sidecar protocol/contracts/tests accordingly.
3. Switch js parser to pinned upstream `@laihoe/demoparser2` Windows/Linux packages (remove vendored
   binary build workflow/bytes); keep adapter seam/tests. Run Electron-as-Node helper spike; if passes,
   remove standalone `node.exe`/duplicate parser staging.
4. Add manifest entries: HLAE (Windows official release), FFmpeg (win/linux), geometry (win/linux),
   OBS (win/linux managed pinned release—validate Linux artifact format), optional OCR/MNN; keep
   experimental POV/manifest entries out of production path.
5. Make release workflow embed/validate manifest and write staged binary/provenance records.

## Phase 4 — Parser adapter and helper migration

1. Extend `parserAdapter.js` to own all demoparser2 raw names/fields; migrate six direct caller
   modules (`rounds`, `track`, `integrity`, `killMoves`, `playerMeta`, `drillStats`) and any worker paths.
2. Share one parser package/adapter with remaining recording helper scripts; test `hud`/`match`/`keys`
   flows in packaged Windows build.
3. Later: evaluate porting helper scripts to Rust and/or replacing replay `awpy` with demoparser/shared
   parsed data (dedicated spike/subagent), preserving replay features and Linux build.

## Phase 5 — 3D replay/preview consolidation

1. Focused pass over FragLight `scene3d.rs`/`src/s3d`/preview vs `crates/replay`: port useful missing
   capabilities into the unified crate; remove duplicate 3D code from archive/build.
2. Align map/geometry/clip-preview formats and Linux packaging; verify preview/highlight viewing on
   Linux release.
3. Optional later: ReShade, bodycam/UE evaluation, `hud:"game"` POV artifact revisit, OCR runtime
   integration.

## Phase 6 — Single dependency/toolchain bump, packaging and release

1. Bump all surviving Rust crates/toolchain, npm packages, Electron/electron-builder, and external
   manifest pins once; fix breakage; run `cargo tree -d`/`pnpm why`; lock everything.
2. Finalize Windows NSIS and Linux package (AppImage or chosen) builds in root CI; smoke test app,
   engine hello/protocol, recording hello/record smoke on Windows, replay launch, parser loading.
3. Clean app identity/rebranding/notices/docs; archive old repos; publish first new Gegenschlag release.

## Phase checklist quick reference

- [x] docs/decisions approved/updated
- [x] fresh repo initialized (git); old checkouts moved/ignored; archive created
- [x] root Cargo workspace created (+ root pnpm project copied); nested member lockfiles archived
- [x] FragLight trimmed to recording crate; source2-demo/skins/voice/music/pixel/ReShade/UI removed
- [x] POV `game` artifact archived outside production path
- [x] engine crates collapsed to one crate (tests passing locally)
- [x] replay workspace member builds on Linux locally (Windows build still needs CI verification)
- [x] retired cross-repo pin scripts/workflows moved to ignored archive; active rewiring done
- [x] central runtime manifest + manager implemented; sidecar downloads removed
- [x] upstream demoparser package + adapter migration; Electron-as-Node helper still future work
- [ ] Linux release package + parity audit done
- [ ] single dependency bump pass done (compile-time deps remain pinned as migrated)
- [ ] Windows installer + Linux package built/smoke-tested
- [ ] old repos archived; new `k0valik/Gegenschlag` release published
- [ ] initial CI workflows pushed and verified on GitHub Actions
