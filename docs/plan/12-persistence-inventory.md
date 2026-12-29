# 12 — Persistence inventory and JSON→SQLite migration proposal

Status: **investigation / proposal** (2026-12-29). Companion to `10-storage-persistence.md` (ADRs,
especially S14/S16) and `11-parser-capabilities.md`. This is the ADR-S14 first-pass inventory plus a
staged migration sketch to recall when the actual work starts. Paths/owners come from code reading
(`src/`, `crates/engine`, `crates/recording`, `replay/`, renderer); nothing was executed or measured
for this pass and some engine/replay paths may be simplified. Re-verify before implementing.

## Why this exists

Earlier notes covered the obvious `demo-data` JSON artifacts and engine sessions. A full scan shows
persistence is spread across considerably more places than that: Electron userData root files,
subdirectories, Chromium partitions/localStorage, the CS2 game directory, the output/videos
directory, an OS cache directory for replay, and the separate engine data dir. Most of them are
**not** SQLite candidates; the inventory below classifies them so the migration does not
accidentally swallow settings, auth sessions, external caches or binary media.

## Inventory

Legend — Kind: **CFG** user settings/config · **FACT** canonical facts · **DERIVED** recomputable
analysis/cache · **TTL** external/TTL cache · **BIN** binary artifact · **LOG** append-only/log ·
**AUTH** credential/session. Candidate home: **SQL** = SQLite candidate; **JSON** = keep JSON;
**FILE** = keep file on disk; **DROP** = remove/replace; **—** = out of scope/not ours.

### A. `<userData>/demo-data/` (owner: `src/lib/store.js`, consumers below)

| Store | Kind | Rebuildable | Candidate | Notes |
| --- | --- | --- | --- | --- |
| `index.json` (path\|size\|mtime → id) | DERIVED | rescan files / fingerprints | SQL | `DemoStore.idOf`; file lookup cache |
| `names.json` (demo id → custom name) | CFG/annotation | no | SQL | `DemoStore.name/setName`; user data, must survive demo deletion |
| `failures.json` | DERIVED | reparse | SQL | keyed version+parser (`setFailure/failure`) |
| `health.json` | DERIVED | reparse | SQL | parse-health diagnostics (`setHealth/health`) |
| `derived.json` (profile/pos/aim/lobby/weapon/drill summaries) | DERIVED | recompute from facts | SQL or on-demand | `derived(key, version)`/`setDerived`; versioned cache |
| `<id>.json` (core: map/players/rounds/kills) | FACT | reparse demo | SQL | `readCore/write`; DS-version gated |
| `<id>.events.json` (damage/shots/throws/blinds/grenades/bomb/bulletDamage/fireBullets) | FACT | reparse demo | SQL | `readEvents`, `store.write` |
| `<id>.rounds.json` (money/loadouts/callouts) | FACT | reparse demo | SQL | `roundsFile`, `ROUNDS_VERSION` |
| `<id>.moves.json` | FACT/DERIVED | reparse demo | SQL | `movesFile`, `MOVES_VERSION` |
| `<id>.snapshots.json` | FACT/DERIVED | reparse demo | SQL or JSON payload | `snapshotsFile`, `SNAPSHOT_VERSION`; kill-tick state for highlights |
| `<id>.integrity.json` (aim/visibility facts) | FACT/DERIVED | reparse (+geometry) | SQL or versioned artifact | `integrityFile`, `INTEGRITY_VERSION` |
| `<id>.aim.json` (aim mechanics) | FACT/DERIVED | reparse (+geometry) | SQL or versioned artifact | `aimFile`, `AIM_VERSION` |
| `<id>.meta.json` (player meta/ranks) | FACT/cache | reparse | SQL | `metaFile`, `META_VERSION` |
| `<id>.track.bin` (2D replay positions/grenades/shots/bomb) | BIN | rebuild from demo | FILE | keep binary; DB stores path/metadata; `trackFile` |
| legacy `demo-cache/` | — | — | DROP/removed | already scheduled removal in DemoStore constructor |

Writers/readers to trace: `src/lib/store.js`, `src/lib/demo.js` (`extractDemo`), `src/lib/parseWorker.js`,
`src/lib/demoService.js` (ingest, lazy passes, derived caches, scan/list), `src/lib/demoIpc.js`,
`src/lib/autoProcess.js`, `src/lib/trainingService.js` (`derived` for drill angles),
`src/lib/communityBaseline.js` (pooled derived content), `src/lib/clipPreviewRender.js`,
`src/lib/recordingIpc.js`, `scripts/smoke-local.js`, and tests `tests/{auto-process,demo-ipc,
demo-service,parse-health,recording-*,store-events-cache,training-service}*.test.js` plus renderer
consumers (`src/renderer/{clip-preview,highlights,recording-director}.js`).

### B. `<userData>` root files

| Store | Owner | Kind | Rebuildable | Candidate | Notes |
| --- | --- | --- | --- | --- | --- |
| `settings.json` | `src/lib/settings.js` | CFG | defaults | JSON | app settings; user-edited |
| `matches.json` | `src/lib/matches.js` (MatchDownloader `stateFile`) | DERIVED/TTL | re-query Steam GC | JSON | recent-match download state |
| `match-stacks.json` | `src/lib/matchStacks.js` | annotation | no | SQL | friend-group stack per demo content id; match-linked, prime candidate with facts |
| `economy-popout.json` | `src/lib/economyPopout.js` | CFG | no | JSON | popout bounds/display/alwaysOnTop |
| `camera-presets.json` | `src/lib/recordingPresets.js` | CFG | built-ins in code | JSON | custom recording presets, versioned by `PRESET_VERSION` |
| `steam-client.json` | `src/lib/steamClient.js` | AUTH | re-login | JSON (0600) | `safeStorage`-encrypted refresh token; **do not** put plaintext in SQLite; keep encrypted blob/mode |
| `hltv.json` | `src/lib/hltv.js` | TTL | re-fetch HLTV | JSON | pro stats cache |
| `gallery.json` | `src/lib/gallery.js` | TTL/config | re-upload/refresh | JSON | remote gallery links/items |
| `investments.json` (+ `investments.before-merge.json` backup) | `src/lib/investments.js` | user data | no | JSON (maybe SQL later) | investment purchases; `investments.before-merge.json` is one-off backup |
| `gegenschlag.log` | `src/main.js` | LOG | — | FILE | diagnostics log |
| `perf-main.json` | `src/lib/perfLog.js` | LOG | — | FILE/JSON | only with `DEMOLAB_PERF=1` |

### C. `<userData>` subdirectories

| Path | Owner | Kind | Rebuildable | Candidate | Notes |
| --- | --- | --- | --- | --- | --- |
| `avatars/` (`index.json`, image files) | `src/lib/avatars.js` | TTL + BIN | re-fetch Steam profile | JSON + FILE | 7-day refresh / 1-day failure retry |
| `inventory/` (`inv-<steamid>.json`, `storage-<steamid>.json`, `catalogue.json`, `prices-<source>.json`, `rates.json`, `history-<steamid>.json`, `market/<hash>.json`, `img/`) | `src/lib/inventory.js` (+`itemNames.js`) | TTL/cache + BIN | re-fetch Steam/market | JSON + FILE | external market data; don't migrate |
| `theme-art/` | `src/lib/themeArt.js` | TTL/BIN | re-extract from CS2 VPK | FILE | cached theme images keyed by CRC |
| `utility/` (`lineups.json`, `images/`, `codes.json`, `scenario-codes.json`) | `src/lib/utility.js` (+`utilityIpc.js`/`trainingIpc.js`) | annotation + BIN | no (user lineups) | SQL or JSON + FILE | lineups are structured/match-related; images stay files; `codes.json`/`scenario-codes.json` are short-link caches |
| `training/` (`history.json`, `binds.json`, `scenarios.json`, `sessions/<id>.json`, `demos/<id>.dem` up to 30) | `src/lib/trainingService.js`, `scenarios.js`, `training.js`, `drillStats.js` | user data/DERIVED + BIN | partly (demos from sessions) | JSON/SQL mix + FILE | history/sessions join analytics candidates later; scenarios/binds config; demos binary/retention |
| `maps3d/<map>/map.bin` | `src/lib/clipPreviewMap.js` / `previewIpc.js` | BIN cache | regenerate via map-export | FILE | local 3D preview geometry; no network fallback |
| `dependencies/` (`records.json`, `preferences.json`, `manifest-seen.json`, component dirs `hlae/`, `ffmpeg/`, `recording-helper/`, `gegenschlag/`, `replay3d/`, `parser/`, `geometry/`, `obs/`; per-install `.demolab-install.json`) | `src/lib/runtimeDependencyStore.js`, `runtimeDependencyDownload.js`, `runtimeDependencyProbe.js`, `runtimePaths.js` | CFG/state + BIN | re-check/re-download | JSON + FILE | runtime dependency state; keep out of SQLite |
| `updates/` | `src/lib/updater.js` | BIN | re-download | FILE | downloaded installers |
| `site-captures/` (`*.json`) | `src/lib/siteCapture.js` via `appIpc.js` | TTL/debug snapshot | recapture | JSON/FILE | marketplace site capture results |
| `Partitions/` (`persist:steamcommunity`, `persist:hltv`, `persist:site-csfloat`, `persist:site-skinport`); plus Chromium profile dirs (`Cache`, `Code Cache`, `Cookies`, `Local Storage`, `Preferences`, ...) | Electron / `community.js`, `hltv.js`, `siteCapture.js` | AUTH/— | re-login | — | Chromium-managed; do not migrate |

Renderer `localStorage` keys (inside Chromium Local Storage): `theme`, `replayMode`, `investFee`.
These are app prefs living in Chromium storage; candidate to move into `settings.json`/SQLite later
or leave as-is (small UI prefs, not analytics).

### D. `<userData>/gegenschlag/` — live engine data dir (`crates/engine`, `gegenschlagService.js`)

Owner: Rust engine; Electron passes `--data-dir <userData>/gegenschlag`. Per ADR-S02 stays
NDJSON/JSON/files, **not** migrated in this project.

- `gsi.json` (GSI listener config incl token, 0600), `vision.json` (vision local runtime config).
- `sessions/<session-id>/`: `meta.json`, `payloads.ndjson`, `observations.ndjson`, `events.ndjson`,
  `overrides.json`, `adaptive_policy.json`, `latest.json`.
- `sessions/<session-id>/capture/`: `manifest.json` (+ `manifest.json.invalid.<ts>` quarantine),
  `frames/frame-XXXXXXXX.png`.
- Possibly managed OBS isolated config under the data dir (`obs/config/obs-studio/...` on Linux).
- Session retention prunes older sessions (`prune_sessions`).

### E. Output directory (`settings.outputDir`, default `Videos/CS2 Clips`) and CS2 game dir

| Path | Owner | Kind | Candidate | Notes |
| --- | --- | --- | --- | --- |
| `<outputDir>/demolab-library.json` (`clipmaker-library.json` legacy rename) | `src/lib/library.js` | metadata | JSON (maybe SQL mirror later) | clips/montages library; lives next to media so it remains portable |
| `<outputDir>/.thumbs/*.jpg`, `Shared/*.mp4`, `Montages/*.mp4`, recorded clips, `_raw/<runId>` | `clipsIpc.js`, `recordingRun.js` | BIN | FILE | media/thumbnails/raw retention |
| `.fraglight-work/run-*` | `recordingRun.js` | temp | FILE/tmp | work dirs (default under outputDir or tmp) |
| `<chosen folder>/editor-handoff.{json,csv,md,html}` | `src/lib/editorHandoffWriter.js` | export | FILE | user-requested export, not app state |
| `<csgo>/cfg/gamestate_integration_demolab.cfg` | `src/lib/training.js` | installed config | FILE | CS2 reads at start; regenerated |
| `<csgo>/scripts/ai/demolab/*.kv3` | `src/lib/botBrains.js` | installed config | FILE | training bot scripts |
| `<hlaeDir>/ffmpeg/ffmpeg.ini` | `src/lib/hlaeSession.js` / recording prep | installed config | FILE | points HLAE at FFmpeg |

### F. OS-level / external cache

- **Replay cache** (`replay/src/map.rs::cache_dir`): `DUST_REPLAY_CACHE_DIR` or OS cache dir for
  `DustReplay` (`ProjectDirs::cache_dir`, e.g. Linux `~/.cache/dustreplay`): `<map>-mesh.lz4` mesh
  caches, `hud2-<hash>.bin` HUD asset caches. Disposable binary cache; not userData/DB. Consider
  moving under `userData/dependencies/replay3d` later only for cleanup/uninstall, not required.
- **Temp dirs**: `os.tmpdir()/demolab-*` (gallery, lineups), `.fraglight-work`, recording work
  dirs — transient, not migrated.
- **Dev/eval outputs**: `eval/`, `screenshots/`, `docs/screenshots`, `scripts/*` outputs,
  `DEMOLAB_SCREENSHOT`/`DEMOLAB_SHOTS` paths — git-ignored dev artifacts, not app persistence.

### G. Shipped read-only data (NOT persistence; do not migrate)

`src/locales/en-hu.json`, `src/data/scenarios.json`, `src/data/benchmarks.json`,
`src/renderer/radar/maps.json`, `resources/runtime-dependencies/manifest.json`,
`crates/engine/contracts/demolab-contract.json`, `crates/engine/fixtures/**`,
`crates/recording/assets/PINS.json`, `tests/fixtures/**`, `tools/`/`replay` embedded map tables.
They are bundled reference/config assets, not user state.

## What is and is not a SQLite candidate

**SQLite (strong candidates):** canonical demo facts and pass artifacts (`demo-data` core/events/
rounds/moves/snapshots/integrity/aim/meta), demo names/failures/health, ingestion file index,
`derived.json` (or recompute), match stacks (match-linked user annotation), query definitions and
Interesting Facts outputs, and *later* match-linked annotations such as utility lineups or training
history/sessions if they join analytics. Report which are SQL vs kept files/JSON at schema-design
time (snapshots/aim/integrity may stay versioned JSON payload columns or artifacts; track stays
binary).

**Keep JSON/files:** settings, camera presets, economy popout, encrypted `steam-client.json`,
`matches.json`, `hltv.json`, `gallery.json`, avatars, inventory/investments caches, theme-art,
dependencies state and markers, updates, site captures, training config/binds/scenarios,
editor handoffs, output library JSON (next to media), CS2-installed configs, HLAE ini, replay caches,
logs, Chromium partitions/localStorage, and the whole engine `gegenschlag/` NDJSON session store.

**Never migrate:** credentials/cookies/auth partitions, Chromium internals, temp files, media
bytes, and the live engine NDJSON logs (unless a later explicit decision pulls derived live facts
into SQLite via the protocol).

## Staged migration proposal (when the work starts)

Pre-release rules from `10-storage-persistence.md`: no JSON→SQL data migration, no dual read/write
path left behind, schema is disposable pre-release (`baseline.sql` + dev reset), frozen only at
first release. Old per-domain code is removed at the end of each stage, not kept indefinitely.

### Stage 0 — Prerequisites (no schema work yet)

- Finish/verify this inventory and `11-parser-capabilities.md` against the local corpus; decide the
  canonical fact set/providers (JS demoparser2 vs Rust awpy) and which tick-derived summaries are
  worth persisting for demo deletion.
- Confirm deletion/retention policy (D-027: keep demos by default; explicit delete gate).
- Decide which stores are genuinely SQLite vs JSON/file from the table above; write the fact
  inventory (`fact-inventory.md`).
- Exit: schema baseline can be designed without guessing; no migration code written.

### Stage 1 — DB skeleton (no behavior change)

- Add `src/lib/db/`: `connection.js` (`node:sqlite`, WAL, `busy_timeout`, `foreign_keys=ON`,
  `SCHEMA_PHASE='pre-release'` dev reset, `PRAGMA user_version`), `schema/baseline.sql`,
  `schema/migrations/` (empty until frozen), `passes.js`, `fact-inventory.md`,
  `ingest/`, `repos/`, `queries/registry.js`, tests with `:memory:` DB.
- No consumer wired; DB opened by Electron main only in a testable module; no renderer SQL.
- Exit: migrations/dev reset/schema tests green; `src/lib/db/README.md` documents change matrix.

### Stage 2 — Demo canonical facts (core + events) read/write flip

- Touch: `src/lib/store.js` → replaced/wrapped by db repos or a compatibility facade with the same
  method names initially (so services change in one place); `src/lib/demo.js` extraction output
  remains unchanged; `src/lib/demoService.js` ingest (`store.write`, `readCore`, `readEvents`,
  failure/health/name/idOf, scan) → inserts into `demos`, `demo_players`, `players`, `rounds`,
  `kills` + event fact tables in one transaction per pass; `src/lib/demoIpc.js` reads from repos;
  `src/lib/autoProcess.js`, `src/lib/trainingService.js` (`derived`/angles), `communityBaseline`
  consumers via demoService; tests updated.
- Remove JSON artifacts for core/events/identity/health/failure/names once parity is checked.
  Keep dev-only parity script (reads old JSON fixture + DB in tests) not a runtime dual path.
- Exit: app runs with SQLite as the only authority for core/events facts; scan list works even
  when JSON artifacts are absent; health/failure gating unchanged.

### Stage 3 — Remaining demo passes + derived caches

- Move `rounds`, `moves`, `snapshots`, `integrity`, `aim`, `meta` from `readExtra` JSON files into
  fact/derived tables or JSON payloads per pass, each with its `demo_passes` version/completeness;
  keep `track.bin` binary but key it from DB (`demo_id`); remove `readExtra`/`*File()` usage.
- Replace `derived.json` with SQL aggregation or disposable derived tables; version keys remain
  (`PROFILE_VERSION`, etc.); remove `JsonFile` and the old DemoStore only after callers migrate.
- Touch: `demoService.js`, `demoIpc.js`, `trainingService.js`, `communityBaseline.js`,
  `clipPreviewRender.js`, `recordingIpc.js`, `parseWorker.js`, `scripts/smoke-local.js`, tests.
- Exit: `demo-data/*.json` no longer created; only `track.bin` (or relocated binary) remains;
  delete/forget removes DB rows and artifacts coherently; completeness report works.

### Stage 4 — Match-linked annotations and cross-match analytics

- Migrate `match-stacks.json` → SQLite annotation table (joins to `demos`); optionally utility
  lineups and training sessions/history later after their schemas are justified.
- Add Interesting Facts metric/dimension registry (`queries/registry.js`), semantic IPC, and UI;
  only offer event-only facts initially, add derived summaries when tick passes exist.
- Add demo-delete gate UI/report based on `demo_passes`.
- Exit: friend-group queries run from SQLite; saved query definitions stored (JSON or DB).

### Stage 5 — Cleanup, backup, export, frozen schema

- Remove legacy JSON store code, dead cache files/keys, update docs/README/TODO; keep JSON stores
  explicitly listed in the inventory as permanent.
- Add backup/export (`VACUUM INTO` / shareable fact DB), WAL/checkpoint handling, corruption/dev
  recovery UX.
- Flip `SCHEMA_PHASE='frozen'`, materialize `0001_init.sql`, add snapshot + previous-schema upgrade
  tests. Only now do numbered migrations start.
- Exit: single-writer SQLite path stable; test/smoke suite and parity checks pass; no remaining
  ambiguity about which store lives where.

### Out of migration scope (explicitly keep)

Engine NDJSON session/capture store (`crates/engine/src/store.rs`, `capture/store.rs`,
`gsi_runtime.rs`, `vision_runtime/config.rs`), replay OS cache (`replay/src/world/cache.rs`,
`hudinfo.rs`, `map.rs`), Chromium partitions/localStorage, dependency/update state, avatars/
inventory/HLTV/theme-art/site caches, media/output files, CS2-installed configs.

## Risks / things to re-check at implementation time

- Fact schema cannot be closed until the capability map/fact inventory is verified (Stage 0).
- Snapshots/integrity/aim artifacts are bigger/nested JSON; decide per artifact whether typed
  tables, JSON payload column, or retained file is best; `track.bin` and geometry must not leak
  into SQLite.
- Demo deletion + mixed extraction versions: `demo_passes` completeness and per-pass replace
  semantics must be tested before deleting any `.dem`.
- `trainingService` caches (`derived.json` for drill angles), `communityBaseline` pooled facts and
  `clipPreviewRender`/`recordingIpc` reads are easy to miss when replacing `DemoStore`; grep for
  every `DemoStore`/`readExtra`/`derived(` call site and update tests (`store-events-cache`,
  `demo-service`, `demo-ipc`, `training-service`, `auto-process`, recording tests).
- Don't let the migration create a second source of truth during development; use disposable dev
  resets and parity tests, not permanent dual writes.
