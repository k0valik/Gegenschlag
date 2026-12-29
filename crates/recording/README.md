# fraglight-engine (trimmed recording crate)

Headless FragLight recording engine and sidecar for Gegenschlag. It keeps the recording subset of
FragLight (HLAE/CS2 orchestration, camera planner/inserts, preset effects, HUD frames, FFmpeg
assembly) and drops the inherited GUI, skins/demo rewriting, voice masks/preview, music, Pixel
world, ReShade/Mega quality and sidecar-owned asset downloads/updates.

The package is one workspace member with:

- library `fraglight_engine` (`src/lib.rs`): pure protocol/camera/planner/preset modules testable
  on Linux and Windows, plus the recording/HUD modules (`rec`, `hud`). The HLAE/CS2 recording
  runtime itself is Windows-only.
- binary `fraglight-engine` (`src/main.rs`): stdin/stdout JSON sidecar.

## Build and tests

```sh
cargo check -p fraglight-engine
cargo test -p fraglight-engine
cargo test -p fraglight-engine --lib   # pure modules + engine cfg/planner tests (Linux OK)
node --test crates/recording/scripts/hud.test.cjs
```

`scripts/hud.test.cjs` runs stub-parser contract tests without npm install, a demo or a parser
binary. Optional real-demo smoke: `FRAGLIGHT_TEST_DEMO=/path/demo.dem node --test
scripts/hud.test.cjs`, or `node scripts/hud-smoke.cjs --demo /path/demo.dem [--steamid ID --start
TICK --end TICK]`.

## Scope

Kept:

- POV targeting (`spec_player`, `mirv_script_spec_lock` pre/start/restore commands).
- Camera presets/anchors, single/legacy and bounded multi-phase camera planning, generated HLAE
  `mirv_campath` XML and per-insert speed.
- Geometry-aware camera placement when `cameraAnchors.geometryPath` points at a readable cached
  awpy-data AWMH `.mesh`: FragLight-style victim/shooter/shoulder candidates (MIT, copyright
  BeanDx), map clearance/roominess, line-of-sight and player-body occlusion checks, deterministic
  `mirv_campath` output and POV fallback when no clear placement exists. Missing/invalid geometry
  keeps the previous path with `geometryUsed: false` and a warning; no download or file write is
  performed.
- Preset effects: `slowmo`, `damage`, `xray`, `hud`, `keys`, `camVictim`, `replayMark`,
  `killFlash`/`flashColor`, `hsZoom`, `editFx`, `fov`, `potato`, `motionBlur`, `viewmodelFov`.
- HUD modes `full`, `killfeed`, `match`, `keys`, `none` (clean plate), plus experimental `game`
  only when the patched `mirv_pov` hook is explicitly supplied and passes the `assets/PINS.json`
  SHA-256 check. Production recording uses official upstream HLAE.
- HLAE/CS2 orchestration, forward-only pass planner, `keepRaw`, deterministic `parts/part_NN.mp4`,
  FFmpeg post-processing and reel/montage assembly.
- Helper scripts under `scripts/` (`hud.cjs`, `cine.cjs`, `cam.cjs`, `info.cjs`, `parse.cjs`,
  `scene.cjs`, `hud-smoke.cjs`, `hud.test.cjs`) for the Electron app/recording helper.

Dropped/retired:

- Voice masks, voice-chat preview, replay voice masks, `voiceTail`/roster and `voice`/`tail`
  request fields; music/tracks/lyrics/beat effects; Pixel world, sky/Terraria/night effects;
  ReShade/Cinematic RTX and Mega quality/double-resolution recording; skins, demo rewriting,
  `source2-demo`, `fixdemo`; FragLight native UI/site/promo and legacy/archive/settings/steam
  modules.
- Sidecar asset management: no `assets` feature, no `assets.check`/`assets.update`, no HTTP client
  dependency, no download/update code. Electron's central dependency manager installs runtime
  assets and passes explicit paths in each request. Only a local-only `assets.status` remains for
  POV-hook/local-path status.
- The patched POV DLL and patch live as an archived experimental artifact under
  `resources/experimental/pov-game-hud/`; `assets/PINS.json` retains its hash for local
  verification and never downloads anything.
- ReShade/bodycam/UE source belongs to the archive (`archive/fraglight/`), not this crate.

## No hidden network / explicit paths

The recording path (`record.start`, `record.cancel`, `shutdown`) never downloads, updates or calls
network code. Requests carry explicit paths:

- `hlae.exe` and `hlae.dir` (folder validated; `ffmpeg/ffmpeg.ini` is written with
  `[Ffmpeg]\r\nPath=<ffmpeg.path>\r\n`);
- `ffmpeg.path`;
- `cs2.dir` (`<dir>/game/bin/win64/cs2.exe`) and optional `csgoDir` (`<dir>/game/csgo` default);
- optional `node.path` / `node.parserDir` for HUD/key helper scripts.

Demos inside `csgoDir` are passed relative to `playdemo`; demos outside are hardlinked/copied into
`csgoDir/demolab_tmp/<sanitized-name>-<hash>.dem` for the run and removed on terminal cleanup (only
files/links created by the sidecar). A static test in `main.rs` asserts the sidecar and
record-reachable modules contain no `ureq`/`reqwest`/HTTP/download/asset-update tokens and that
child processes in the record path isolate stdout from the protocol stream.

`assets.status` is the only remaining asset method. It is local-only and accepts optional
`assetsDir`, `hlaeDir`, `ffmpegPath` strings to report local path usability plus
`pov: { available, path?, warning? }`. `assets.check` and `assets.update` are retired and return
`unknown_method`.

## Protocol v1

Newline-delimited JSON: requests on stdin, responses/events on stdout, diagnostics on stderr.
Stdout is protocol-only. Unknown methods return `unknown_method`; invalid schemas return
`invalid_request`.

`hello`:

```json
{
  "protocol": 1,
  "engine": "fraglight-sidecar",
  "version": "0.28.0",
  "features": ["record", "autoStart", "pov-target", "effects.v2", "camera.v2", "hud.none"]
}
```

Methods:

- `hello` — handshake/features.
- `record.start` — validate `RecordingRequest`, prepare work dir/demo links/HUD frames, start async
  render. Returns `{runId}` immediately, or `busy` / `start_failed` / `invalid_request`.
- `record.cancel` (`{runId?}`) — idempotent cancel; emits `record.cancelled` for an active run.
- `assets.status` — local-only path/POV status described above.
- `shutdown` — stop active render, clean private temp links, exit.

Events: `record.log`, `record.progress` (`progress` 0..1, `step`, `clipIndex`), `record.warning`,
`record.error`, `record.cancelled`, and exactly one terminal event (`record.done` / `record.error` /
`record.cancelled`). `record.done` carries request-flat `clips` entries
`{jobId, clipId, index, file, camera?, pass?, splitReason?}` and deduplicated `warnings`.

### `RecordingRequest`

CamelCase JSON: `runId`, `workDir`, `hlae {exe, dir, width, height, fps}`, `ffmpeg {path}`, `cs2
{dir, csgoDir?}`, optional `node {path?, parserDir?}`, `options` (`autoStart`, `closeRunningCs2`,
`keepRaw`, `hud`, `xray`, `fov`, `setupCommands`, `startKey`), and `jobs[]`. Each job has `id`,
`demoPath`, optional `tickrate` (only 64 supported), `player` (`steamid?`, `name?`, `slot?`,
`accountId?`) and `clips[]` (`id`, `round`, `startTick`, `endTick`, `killTicks?`, `kills?`, `hits?`,
`shotTicks?`, `preset?`, `cameraAnchors?`).

Dropped fields (`roster`, `endsRound`, `respawn`, `nextStart`, `tailSecs`, `voice`, `replayVoice`,
`voiceTail`, `fixDemo`, `music`, `track`, `pixel`, `reshade`, `ultra`, etc.) are ignored if an old
client sends them; they are never mapped to engine commands.

Mapping highlights: preset effects become per-clip `fx` overrides; `hud:"none"` sets `Clip.clean`;
the forward-only pass planner reorders/splits same-demo clips while keeping request-flat `partIndex`
and result association; `parts/part_NN.mp4` names stay deterministic. `fixDemo` is gone and the
sidecar never modifies demo files.

### Presets and HUD

`clip.preset.effects` is whitelisted and deterministic: unknown keys/invalid values are stripped.
Supported effects map to `Clip.fx`: `slowmo`, `damage`, `xray`, `hud`, `keys`, `camVictim`
(`clip.cine`), `replayMark`, `killFlash`/`flashColor` (`pink|white|gold`), `hsZoom`, `editFx`,
`fov` (integer 60..120), `potato`, `motionBlur` (`off|smooth|cinematic`), `viewmodelFov` (rounded
and clamped 54..68). `clip.preset.camera` is parsed separately (never leaks into effects): modes
`orbit`, `pan`, `zoom`, `static`, `chase`; bounded fields/defaults plus optional 1..3 `phases`.
Invalid/missing camera data falls soft to POV with warnings; camera insert XML is written to the
CS2 cfg dir.

HUD modes:

- `full` — game HUD as in demo.
- `killfeed` — killfeed only.
- `match` / `keys` — helper frames from `scripts/hud.cjs` into `workDir/.clipforge_tmp/.../hud_N`;
  missing/failed helper falls back to `full` HUD and disables keys with a warning.
- `none` — clean plate (`cl_drawhud 0`, no HUD frames, preserved through camera insert restores).
- `game` — experimental patched `mirv_pov` hook; requires a local hook matching `assets/PINS.json`
  (dev artifact under `resources/experimental/pov-game-hud/`). Missing/mismatched hook warns and
  falls back to `full`; production uses official HLAE.

### Result camera metadata

Clips with a resolved camera preset add optional `camera` metadata (`mode`, `used`, `anchor`,
`anchorTick`, `target`, `role`, `window`, `fov`, `distance`, `height`, `orbitDeg`, `yawOffsetDeg`,
`panDeg`, `easing`, `speed`, `pushIn`, `take`, `fallback`, `geometryUsed`, `planHash`, `warnings`,
and optional `phases[]` for explicit multi-phase presets). Fallbacks keep `used:false`,
`fallback:true`, `take:"pov"`, no insert, and surface warnings through `record.warning` and
`record.done.warnings`.

## Tests

Unit tests live beside the code (`camera.rs`, `planner.rs`, `preset.rs`, `protocol.rs`,
`hud.rs`, `rec/render.rs`, `rec/pov.rs`, `rec/hlae.rs`, `rec/crash.rs`, `main.rs`, `prep.rs`,
`request.rs`, `assets.rs`) and cover the pure parser/planner/camera determinism, cfg/ffmpeg
generation, preset effects, HUD clean-plate/game fallbacks, inserts/passes/keepRaw, camera
fail-soft and warning surfaces, POV hash verification, local-only status, and the static
no-network/no-download guard. Linux CI can run the full crate test suite (including engine cfg
tests that don't launch HLAE/CS2) plus `scripts/hud.test.cjs`.
