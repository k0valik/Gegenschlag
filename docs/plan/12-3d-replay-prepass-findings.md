# 12 — 3D replay prepass findings (`dust-replay`)

Status: prepass complete (2026-12-29), no commit; branch `feat/dust-replay-prepass`. This records
the root causes found while investigating missing world geometry and multi-map fallback, what was
fixed, and what remains for the later substantial `dust-replay` fix pass.

## Root causes found

### 1. Missing world geometry on newer maps (`surface()` texture key mismatch)

The evidence screenshots (`docs/screenshots/3d-replay-missing-world*.png`) are from **de_inferno**
(not Dust II): the radar shape is Inferno and the HUD title/tick is from a real Inferno demo.

`replay/src/world.rs` `surface()` resolved base color, detail and second-layer textures only from
the legacy `g_tColor` / `g_tLayer1Color` / `g_tLayer2Color` / `g_tNormal*` parameter names used by
`csgo_lightmappedgeneric.vfx`. Current maps' world meshes also use:

- `csgo_environment.vfx` / `csgo_environment_blend.vfx`: `g_tColor1` / `g_tColor2` (and in some
  maps `g_tColor3`), `g_tNormal1`, `g_tHeight*`, `g_tSharedColorOverlay`;
- `csgo_simple_2way_blend.vfx`: `g_tColorA` / `g_tColorB`, `g_tNormalA`, `g_tMask`.

For every such material `surface()` returned `Ok(None)`, and `Geometry::add()` silently skipped the
draw call. `--check-map` still reported `0 fallback materials`, hiding the loss: Inferno decoded
1,446,854 triangles (only props/foliage), while the map model data contains ~8.4M triangles.
Ancient decoded 1.63M vs ~8.0M and Cache 0.48M vs ~3.1M. Props/foliage use `g_tColor` and survived,
so characters, props, foliage and skybox appeared floating over a white/sky background.

**Fix:** `surface_from_material()` now maps the environment/2way-blend texture keys
(`BASE_TEXTURES`, `LAYER2_TEXTURES`, `DETAIL_TEXTURES`, `MODULATION_TEXTURES`) and enables the
second layer for `environment_blend` / `2way_blend` / `3layer` shaders without requiring `F_LAYERS`.
The mesh cache version was bumped to `v6` (`replay/src/world/cache.rs`) so stale v5 caches cannot
keep the missing geometry. Verified decoded triangles: Inferno 8,383,060, Ancient 8,019,948,
Cache 3,110,652, Overpass 3,829,279 (up from 2,478,414), plus Dust II regression unchanged.

### 2. Dust2-only map gate / fully generic map support

`replay/src/map.rs::descriptor()` only accepted the embedded 18-map table. Demos for installed
maps outside it (e.g. `de_cbble`, available in the local corpus and CS2 install) failed immediately
with `Unsupported map ...`.

**Fix:** `MapDescriptor.radar` is now `Option<RadarOverview>`; `descriptor_for(dir, raw)` resolves
any valid map identifier and, outside the embedded table, parses
`resource/overviews/<map>.txt` from `pak01_dir.vpk`: `pos_x`, `pos_y`, `scale`,
`verticalsections.lower.AltitudeMax` and `bombA/B_x/y` (mapped to 900p radar-panel coordinates).
Missing overview metadata degrades to world/lighting/skybox playback with no radar transform
markers. Embedded maps still use their checked-in transform; maps with empty static bombsite
entries now pick up overview bomb sites when a game folder is supplied. `Demo::resolve_map_name`,
CLI `locate()` and `--check-map` were split so the game folder is found by map name first, then the
game-aware descriptor is built. `de_cbble` now passes `--check-map` and renders textured world +
radar in a headless screenshot.

### 3. Skybox prefab `origin` array

`replay/src/world/skybox.rs::camera()` only accepted `origin` as a space-separated string. The
Cobble skybox prefab stores `origin = [x, y, z]`, so it logged `Using sky texture alone ... Missing
sky origin` and skipped the 3D skyline mesh. It now accepts both strings and numeric arrays; the
Cobble skybox decodes 72,748 triangles.

## FragLight comparison (read-only reference)

- FragLight `core/src/scene3d.rs` + `scripts/slim-map.cjs` produce a `map.bin` by invoking the
  Source 2 Viewer CLI and Node; that bridge is explicitly out of scope and visually inferior (no
  in-engine materials/lightmaps). Nothing there is needed for `dust-replay`'s direct VPK/world
  loader.
- FragLight's useful generic pieces already ported earlier (geometry-aware camera candidate /
  clearance / occlusion planning, orbit/focus camera, tick windows, plan preview) needed no
  additional port in this prepass.
- FragLight's `demo_map()` is a 4 KB demo-header string heuristic; `dust-replay` already uses the
  real parser header plus stricter map-name normalization.
- FragLight's `safe_map`, `find_glb`, serializer/scene JS bridges, weapon export and audio export
  are tied to its `clipforge` cache/Node pipeline and not useful here. Existing `dust-replay`
  audio/SFX was left untouched.

## Remaining issues / recommended focus for the next fix agent

1. **Material blend fidelity:** `surface_from_material()` now selects base/layer2/detail but does
   not reproduce CS2's three-layer parallax/height blend (`g_tColor3`/`g_tHeight*`) or shared color
   overlay (`g_tSharedColorOverlay`); some Inferno/Cobble surfaces still render dark/black or
   approximate (e.g. some doors/window recesses), and `csgo_glass.vfx` / `csgo_water_fancy.vfx` /
   `csgo_black_unlit.vfx` are still skipped. Validate per-map material parameters/tint/alpha and
   consider a diagnostic count for intentionally skipped draw calls.
2. **Per-map lighting/exposure/smoke:** `Lighting::read()` still applies the Dust II-calibrated
   `exposure *= 1.51`, downlight / smoke sun-depth constants and exposure scales; per-map
   lightmap/color-correction/sky-gain calibration needs GPU frame validation (Inferno exposure
   1.417, sky gain 2.0, etc.).
3. **Generic descriptor coverage:** overview parsing supports official `resource/overviews/<map>.txt`
   and radar texture candidates `_radar_psd`/`_radar_tga`. Community addon packages
   (`game/csgo_community_addons/<map>/<map>_dir.vpk`) and workshop packages are not found by
   `locate()`; `--check-map`/`--list-maps` only list the embedded table. Generic titles are derived
   from identifiers (`de_cbble` -> `Cbble`, not localized). App-level `de_cbble` metadata/radar/labels
   and asset wiring were added separately after this prepass; the viewer's generic title fallback is
   unchanged.
4. **Still-untested surfaces:** headless llvmpipe screenshots verified Dust II, Inferno and Cobble
   at one tick; real GPU/Windows, per-map lighting/effects, audio quality, Cinema exit affordance
   and packaged binary launch remain open TODOs.

## Verification performed

- `CARGO_TARGET_DIR=/home/k0valik/projects/Gegenschlag-proj/target cargo test -p dust-replay --locked`
- `cargo fmt --check` / `cargo clippy -p dust-replay --locked` (targeted prepass checks)
- `--check-map` against local CS2 + `/tmp/replay-prep-cache-v6` for `de_inferno`, `de_ancient`,
  `de_cache`, `de_overpass`, `de_nuke`, `de_anubis`, `de_mirage`, `de_cbble`, `de_dust2`.
- Headless Xvfb/llvmpipe captures via `scripts/replay-shots.js` (repo-local gitignored outputs):
  `screenshots/replay-prep-inferno/shot_10000.png`, `screenshots/replay-prep-cbble*/shot_10000.png`,
  `screenshots/replay-prep-dust2/shot_10000.png`; logs/manifests next to them.
