# Gegenschlag TODO tracker

Track tasks, follow-ups and TODO items here instead of editing `AGENTS.md`.
The old `legacy/demo_lab/fork_docs/TODO.md` is historical reference; its still-relevant open items
are consolidated here so the current backlog lives in one place.

## Steam GC / recent-match downloads

- Retain the `steamgc` worker: native Steam ID retrieval is the chosen identity path. Do not
  re-open the "drop GC" option.
- It currently lives in `src/lib/matches.js` (GC mode) and `src/lib/gcWorker.js`, using `koffi` to
  load CS2's `steam_api64.dll`, speaking to the CS2 Game Coordinator for `RecentUserGames` and
  downloading the `.dem` + `.info` files into the local CS2 replays folder.
- Post-match use: validate `reservation.account_ids` from real `RecentUserGames` responses as an
  authoritative roster/reconciliation source alongside demo parsing.
- Live roster use: use SteamID64 retrieval through a native Steam worker (attach to the running
  Steam client library for Coplay, or a live GC request if `9154` answers). Do **not** initialize a
  second AppID-730 session from CS2's `steam_api64.dll` while CS2 is active — use the Steam-client
  library path for coexistence. Coplay remains useful for recovering SteamIDs for **all**
  participants, including friends/teammates: GSI local-party confirmation is incomplete, so do not
  assume GSI alone gives every teammate's ID. Resolve known friend/party IDs explicitly (Steam
  friends list, saved IDs, GSI facts, Coplay) to subtract them, group Coplay candidates by
  map-start/timestamp proximity, and keep a confidence-rated match roster ledger.
- OCR/name-level matching is **not** an identity source: names cannot reliably join to SteamID64
  and the feature requires SteamIDs for profile lookups. Do not add OCR name-matching to this path.

## Player behavior / roster enrichment (planned)

- [x] Promote post-match behavior analysis into a dedicated top-level Review screen: unify the
      existing Integrity facts (snaps without mouse, hidden wall tracking, wall hits, pre-aim/contact),
      Aim mechanics, the scoreboard Behaviour lens, and local-pool baseline into a per-player
      behavior dossier with progressive loading (Behaviour/Aim/baseline render while the tick pass
      runs). Wording cleanup and the Review → Highlights pipeline are tracked in the items below.
- [ ] Remove repetitive negative disclaimer framing from Review and evidence UI: drop repeated
      “not proof”, “leads to look into, not proof”, “not an automatic accusation”, “not a guarantee”
      and similar disclaimers from headlines, annotations, tooltips, caveats and locale strings.
      Prefer concise factual labels, normal threshold/rule explanations and confidence/context; do
      not restate disclaimers at every annotation. Audit `review-page.js`, `integrity-ui.js`,
      `community-baseline.js`, `match-stats.js` and `en-hu.json`.
- [ ] Cross-surface suspicious-moment pipeline (Review → Highlights / Clip recording): Review is
      currently one selected match + one player. Surface collected Behaviour/Aim/Integrity/local-pool
      evidence tags in the Highlights / Clip recording page through a tag sidebar/filter set,
      including a visually distinct colored “Sus highlights” bucket/group. Sus moment entries should
      be piped into the highlight creation/export funnel and open the exact round/moment window in
      3D replay for quick checking/flagging, while keeping the per-match/per-player dossier path.
- [ ] Calibrate the provisional prior-art aim/integrity thresholds (pre-visibility aim, snap
      convergence, first-tick landing, sub-100 ms damage, isolated snaps, pre-aimed cover contacts,
      irregular kill context) against a real local corpus and review false positives; consider
      extending Profile Overview tiles and per-weapon baseline evidence once calibrated. Keep
      evidence contextual and factual; threshold/confidence explanations should be concise.
- [ ] Optional external player metadata enrichment once a SteamID64 is known (Leetify, CSstats,
      Steam profile): verify acceptable public endpoints/ToS/rate limits first; add Electron-main
      provider adapters with explicit user action/opt-in, caching/TTL, provenance and timestamps,
      and clear unknown/error states. No hidden network calls or automatic uploads.
- [ ] Optional community/pro aggregator extractor to augment known/pro baseline values: keep the
      local pooled-demo baseline as default, explicit/local-only, and never use hidden network calls.
- [ ] During-match Economy view: display enemy players from the native SteamID roster ledger
      (Coplay/GC plus explicit local-party/friend IDs; GSI is authoritative for IDs it exposes but
      may be incomplete). Once the full roster and local-party IDs are resolved, derive
      `enemy = full roster - local party`; otherwise keep unresolved entries labeled. Reconcile
      live entries with post-match GC/demo identities.
- [ ] Validate whether GC `reservation.account_ids` provides an exact post-match roster from a real
      `RecentUserGames` response.

## Economy engine / foundation follow-ups

- [ ] Wire real vision/OCR observation bridge/provider into `economy.observe` runtime (interfaces
      and stub payloads exist today).
- [ ] Wire OCR scoreboard observations into team economy reconstruction and `economy.plan`
      (Stage 1: confirmed cash rows + inferred/unknown teammate inventory; see
      `crates/engine/docs/team-economy-planner.md`).
- [ ] Implement Stage 3 player-aware recipient/donor priority model (`PlayerPriorityModel`:
      weapon-specific performance/role/survival history) and Stage 4 empirical calibration of
      planner scenario assumptions/scoring from demo/GSI corpus outcomes.
- [ ] Extend planner context with opponent economy and scoreline/match-point/half-last-round
      importance; keep deterministic explanations and incomplete-information caveats.
- [x] Wire `economy.plan` results into the live companion UI/popout with feature gating, partial-
      coverage display and fallback to snapshot suggestion/rules projections.
      Done: `economyLive:plan` service/IPC/preload seam + shared `economy-shape-companion.js` view
      model used by the main Economy page and compact pop-out.
- [ ] Feed saved-session replay/ledger into post-match smoothing automatically (currently only
      sample/custom JSON preview is wired).
- [ ] Add an explicit scenario/horizon editor for caller-supplied branches.
- [ ] Verify strict real-engine smoke coverage (calibrated `horizonSteps`, planted branches,
      player-aware `economy.smooth`) against the pinned release binary and Windows/CS2 runtime.

- [x] ADR-010 unified economy core follow-up (2027-01-02): deterministic seeded joint
      team+player posterior wired into live `economyUnified`; kill evidence and scoreboard
      brackets update the joint belief once (death/save, weapon-use-only, killer-only reward,
      duplicate bracket collapse, KDA monotonicity/death delta, conflicts, mid-round money not
      post-buy); sample-derived bands/posture; eval predictors
      `baseline|unified-mixture|unified-joint`; forecast consumes unified joint bands; provisional
      aggregate-only calibration fixture; horizon-1 forecast sample propagation (weighted joint
      samples -> deterministic scenario branches, bounded deterministic thinning, team/player
      coherence); multi-round horizon >1 joint-sample propagation across each `horizonSteps` slice
      (2027-01-02). Remaining: full-corpus/LODO validation + fixture refit, vision/OCR calibrated
      likelihoods/live bridge, optional joint smoothing, short-handed/bot roster-rule calibration,
      rollout gates.
- [x] Lightweight unified economy semantic review harness (2027-01-02): `unified-economy-eval
      --review-out <dir>` streams per-demo/round/side/regime team+player estimates side-by-side demo
      truth (`rounds.jsonl`) plus deterministic top-discrepancy `review.md` for agent/human semantic
      inspection (no training/validation gate); added OCR-free deterministic vision prepass seam
      (`killfeed_prepass`/`scoreboard_prepass`/`combine_prepass`) and optional `visionPrepass` review
      evidence slot for future OBS/OCR lanes without triggering OCR. Remaining: fold real archived
      GSI/OBS/OCR observations and deterministic frame adapters into the same lane.

## Economy live GSI capture / persistence

- [ ] Tune and document production GSI cfg timing/delta behavior: heartbeat, timeout, buffer/throttle,
      CS2 `previously`/`added` change blocks, and the cost of observer/allplayers sections. Capture
      meaningful state changes without flooding storage or processing; keep the broad all-sections
      profile as an explicit debug/testing mode.
- [ ] Bound GSI session persistence for normal/friend installs: do not keep unbounded raw
      `payloads.ndjson` files (session retention is currently unlimited by default and the debug
      profile can grow to hundreds of MB). Define dev/debug vs normal retention; add default
      session/age/byte caps, background pruning or compression, and a clear/usage UI. Prefer
      persisting compact derived facts (meta/events/selected snapshots) for normal users and keep
      full raw GSI capture opt-in for calibration/debugging.
- [ ] Trim the persisted GSI fields/sections after collecting real live payloads; drop unused or
      observer-only sections from production storage/config while retaining the raw capture opt-in
      for future model work.
- [x] Separate OBS raw frame disk persistence from normal runtime: raw screenshot persistence is
      deliberately keyed off non-empty `RUST_LOG` (debug launch) with a bounded default
      `maxFrames: 6000`; normal launches refuse `capture.start` with `CAPTURE_DEBUG_MODE_REQUIRED`
      and write no raw frames. Revisit timed/transition capture frequency and implement the planned
      in-memory OCR/vision frame-processing path separately before enabling unattended normal-mode
      OBS capture.
- [x] Investigate CS2 Linux Quit freezes reported while the Gegenschlag app/GSI listener was
      running (observed 2026-12-29 and 2026-12-30). Read-only `/proc`/`eu-stack`/`gdb` diagnostics on
      the second frozen process showed CS2's main thread blocked in `pthread_join` waiting for its
      own `SDLAudioC42` thread, which was stuck in PulseAudio `pa_threaded_mainloop_wait`; there was
      no connection to GSI port `3791`, and killing Electron/sidecar did not unstick CS2. WirePlumber
      logged Bluetooth transport failures (`bluez5.native connect(): Connection refused`,
      `bluez_input_internal` errors) during both sessions while CS2 had a capture stream on a
      Bluetooth headset; the host also uses a known-flaky CSR/Barrot-clone dongle. The sidecar has
      no audio/Bluetooth integration and managed OBS capture only opens a PipeWire screen-capture
      stream (no audio sources). No GSI listener/config change is indicated; treat this as a
      CS2/SDL3/PulseAudio Bluetooth device/profile shutdown deadlock. Optional future A/B: run one
      session with the app fully closed, or avoid Bluetooth profile changes during play / use
      non-BT audio for CS2 if it recurs.
- [x] Detect match/game start from GSI and optionally auto-start/auto-stop OBS capture per
      [ADR-012](docs/adr/EXTENSIBLE-012-opt-in-gsi-driven-obs-capture-lifecycle.md): implemented
      sidecar pure lifecycle + `CaptureStatus.auto`, persistent `autoStart` (default off) /
      `autoStopGraceMs` (8000 ms), Economy top-pill toggle/status and capture settings entry.
      Warmup/live starts (live marked partial), gameover grace, map-removal/menu shortening,
      stale/max-duration guards, rematch reset, manual-capture non-ownership, manual-stop match
      suppression, bounded retry backoff and per-session `capture/lifecycle.json` metadata are
      covered by unit/integration tests. GSI ingestion/logging stays independent and always on;
      raw persistence remains debug-only (`RUST_LOG`) until the in-memory frame/OCR path exists.
      OBS pre-warm while armed is deferred/optional (first-frame phase + partial-start recorded).

## Synthetic GSI corpus from demos + economy validation (planned agent pass)

Goal: stop waiting for live matches to build an economy-evaluation corpus. Reconstruct synthetic GSI
payload streams from real CS2 demos, validate the reconstruction against the captured real session,
then use the resulting corpus to check economy estimation logic and drive the companion UI/UX pass.

- Local real demo source (read directly, do not duplicate all demos into the repo):
  `/home/k0valik/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/replays/`
  (currently 18 `.dem` files, ~3.47 GiB). The latest dust2 demo is also archived locally under
  `demos/match730_003862422159674572850_1176476364_445.dem` (gitignored).
- Real captured reference pair: `eval/gsi-captures/20261229T210545709Z-e05664/` (payloads/events/meta
  from the same dust2 match) and the matching demo above.
- Synthetic fixture outputs belong under gitignored `eval/gsi-corpus/`; do not commit raw demos or
  large synthetic payloads. Reusable generator/correlation scripts and focused tests belong in the
  repo after coordinator review.

- [x] Agent 1: build a demo→synthetic-GSI generator/correlation script using the canonical
      `src/lib/parserAdapter.js`/`demoparser2` seam and the real captured payload schema. Reconstruct
      map/round/team/round_wins/phase/bomb/player fields and event transitions possible from demo
      events/ticks; label synthetic output clearly. Run it against the archived dust2 match and
      produce a diff/correlation report vs the real captured payloads (round transitions, scores,
      winners, bomb events, player/side/activity, fidelity limits such as live timing/deltas).
      Generate similar fixture directories for the available real demos in the Steam replay folder,
      without modifying or copying the original demos.
      Done: `src/lib/syntheticGsi.js`, `src/lib/gsiCorrelation.js`,
      `scripts/generate-gsi-corpus.js`, `scripts/correlate-gsi.js`, `tests/synthetic-gsi.test.js`;
      generated 18/18 demos under gitignored `eval/gsi-corpus/` (18,551 payloads / 361 rounds, maps
      dust2/inferno/nuke/ancient/cobblestone/anubis/overpass/cache). Archived dust2 real-capture
      correlation: 274/279 facts matched; mismatches are final-gameover loss-streak counter and
      live-only chat/menu activity not reconstructible from demos. Cadence configurable
      (`--sample-seconds`, default 2s); synthetic provenance/limitations recorded in `synthetic.json`.
- [x] Import the downloaded professional HLTV demo archives and extend the synthetic corpus.
      Three usable RAR archives yielded 9 demos (three series; Overpass split into p1/p2); a fourth
      archive was empty and skipped. Extracted under `demos/pro_hltv_demos/` with a local manifest.
      Generator now supports `--source-kind pro-hltv`, merges new sessions into the existing index,
      recurses demo folders, avoids same-basename fixture collisions, reconstructs a roster from death
      events when player-info is absent, and handles pro-demo round-number offsets/boundary gaps
      conservatively. Corpus now has 27 sessions / 31,871 payloads / 539 reconstructed rounds; all 9
      pro sessions carry `sourceKind: pro-hltv` and `isProMatch: true`. Split/incomplete source parts
      are marked `partialFragment` with round/missing-round metadata.
- [x] Agent 2: run economy estimate/forecast/observe/smooth/replay logic against the synthetic
      corpus and the real captured session; identify wrong assumptions, calibration/threshold
      problems, missing data paths, and edge cases; propose/implement targeted fixes with regression
      tests and a findings summary.
      Done: `scripts/validate-economy-corpus.js` + `tests/economy-validation-harness.test.js`
      (ground-truth extraction via `parserAdapter`, replay, raw + ledger-enriched smoothing, live
      estimate/forecast/observe through the real engine; report under gitignored
      `eval/gsi-analysis/full/economy-validation-report.json`). Fixed normalized round semantics
      for real CS2 `map.round` (completed-round count), gameover final-round recording, session
      split bug at round 2, last-live pre-income ledger base, dropped historical live player
      observations/over-payload post-income contamination in causal frames, player-subject legacy
      arm fallback, suicide/world kills rejected by observation ingestion, anonymous-roster
      killfeed enemy deaths/awards in the particle estimator, planter/defuser bonus attribution and
      double-counted keyed deaths in generic-rules history, knife/model-alias kill awards
      (`knife_*`, `hkp2000`, `bizon`, `worldent`), and late post-end bomb detonation precedence in
      ledger income. Follow-ups: recalibrate adaptive policy/behavior/smoothing conformal fixtures
      on the wider local corpus (live adaptive picks `static-prior`/interval/particle arms with
      higher error than `generic-rules` in several contexts; raw-GSI smoothing still excludes
      unobserved kill awards/CT bonus causing ~-$1.5k/team-round income bias while ledger-enriched
      sessions reach 703/722 synthetic + 46/46 real exact income; interval coverage under nominal
      in places); decide whether smoothing should use a transparent expected-income prior;
      support short-handed rosters (<5) and add optional kill timing to normalized observations for
      timeout-zero/post-end kill edge cases.
- [x] Agent 3 / visual enhancer: economy companion UI/UX usability pass using real/synthetic
      scenarios and the new `economy.plan` backend. Main Economy page and compact pop-out now share
      `economy-shape-companion.js` product view model (enemy buy threat, own posture, drops, outlook,
      estimates/forecast, confidence/coverage, status pills); live updates auto-refresh
      plan/estimate/forecast with debounce+signature dedupe; fallback stays explicit when planner or
      team coverage is partial; Config/Developer panels are closed by default. Verification:
      `tests/economy-live-renderer.test.js` focus tests, `scripts/economy-popout-smoke.js`, fixture
      screenshots under `docs/screenshots/economy-companion/` (generator
      `scripts/screenshots-economy-companion.js`, synthetic fixtures only). Remaining: OCR enemy
      economy feed, Stage 3/4 planner calibration and real Windows/CS2 validation.

## Economy companion UI/UX rework (planned; ADR-E)

Product direction recorded in `docs/plan/13-live-economy-companion.md` (D-031): the most prominent
live-economy surface is a **plain-language, noob-friendly in-match companion for friends**, not the
current developer/protocol dashboard. Live suggestions/projections will keep growing, so the UI
needs a product hierarchy rather than accumulating debug panels.

- [x] Make the primary live surface a noob-friendly companion: plain-language enemy buy threat,
      own recommended posture, drops, next-round outlook, live estimates/forecast, concise
      confidence/coverage context; raw knobs/protocol are no longer the default experience.
- [x] Push developer/diagnostic controls (raw protocol/snapshot, session/replay/smoothing tools,
      GSI/OBS config, capture/debug knobs, manual override tooling) into closed-by-default
      Config/Developer panels at the bottom; controls remain rendered/accessible for maintainers.
- [x] Plan and add live guidance features incrementally: `economy.plan` posture/drop decisions and
      projections wired; explainable context/manual correction preserved. Player-aware Stage 3/4
      calibration and OCR enemy economy remain tracked in Economy engine follow-ups.
- [x] Review visual polish and shared concepts across the main Economy page and compact popout;
      shared `EconomyShape.buildCompanionView` drives both; top status pills (sidecar/GSI/OBS/live
      tracking) and concise EN/HU labels added; screenshots in `docs/screenshots/economy-companion/`.
- [x] Keep engine protocol/debug surfaces intact; product view model layered on top. `economy.plan`
      (`economy-buy-planner`) wired through service/IPC/preload/renderer with partial-coverage and
      fallback when unavailable; developer manual actions remain explicit.

Remaining follow-ups: OCR/scoreboard enemy-economy observations for non-prior enemy buy reads,
Stage 3 player-aware recipient/donor priorities, Stage 4 empirical calibration of planner weights,
explicit scenario branch editor, and Windows/CS2 live validation. Raw GSI/session debug capture
remains separate and opt-in.

## Highlights / clip preview follow-ups

- [x] Optional batch “Generate previews” for queued highlights: implemented in the Highlights queue
      using each queued clip's first/active selected preset (matching the row Preview button) with
      background chunking, progress and cancel. The cache keys include highlight identity + effective
      preset fingerprint + preview schema/clip-timing fingerprint, and is a bounded in-memory session
      LRU (20 entries / ~48 MB); no disk persistence, so previews regenerate after restart. Cancelling,
      preset edits and queue clears stop pending work while completed previews stay cached; queued
      Preview opens reuse cached plans/prepared scenes/radar context.
- [x] Review the upgraded Clip Preview visually in Electron on real demos/maps and tune synthetic
      blockout fallback/occlusion if needed before considering the in-app preview complete.
      Rebalanced the modal (large 2D pane, summary/warnings beneath), added cached AWMH geometry
      fallback/grounding/contact shadows, on-screen map/round/player/preset/camera/callout context,
      and a focused headless capture script (`scripts/screenshots-clip-preview.js`, sample shots in
      `docs/screenshots/clip-preview/`).

## Highlights / review calibration (deferred)

- [ ] Add configurable highlight scoring weights/thresholds (`highlightRanking.js` `CONFIG`),
      preserving existing signals and adding high-value missing ones. Do not retune without real
      review feedback.
- [ ] Build a local review/false-positive feedback loop (`keep` / `maybe` / `skip` / `duplicate` /
      `bad_detection` + missed) and calibrate defaults on real friendly demos when review access is
      available. Current scoring is useful enough to leave unchanged meanwhile.

## Linux OBS capture follow-up (Wayland / PipeWire + preflight)

Context from the 2026-12-29 live KDE Wayland debugging session:

- The managed OBS 33.0.3 Ubuntu 26.04 `.deb` extract under
  `~/.config/Gegenschlag/dependencies/obs/usr/local/...` failed with exit 127 until the missing Ubuntu
  packages were installed (`libmbedtls21`, `libmbedx509-7`, `libluajit-5.1-2`, `libsrt1.5-openssl`,
  `libqrcodegencpp1`) and the extracted library/module paths were supplied to OBS. The live-match
  wrapper `eval/obs-wrapper.sh` was removed; `capture.json.obsExecutable` is null again. Do not
  bring the wrapper back or commit machine-specific paths; fix launch and preflight in the engine.
- On Wayland, OBS rejected the Linux default `xshm_input_v2` and only advertised
  `pipewire-screen-capture-source`. The engine's `CreateInput` created that source with empty
  settings, so OBS never obtained a portal-selected monitor/stream (`RestoreToken` empty). OBS's
  websocket worked, but every `GetSourceScreenshot` returned code 702 (`Failed to render screenshot`)
  and the UI emitted repeated failure toasts. OBS also logged a host portal registration error
  (`Connection already associated with an application ID`). No OBS frames were saved.
- `capture.json` currently keeps `sourceKind: "pipewire-screen-capture-source"` from the manual
  Wayland selection; once automatic selection is implemented, let it derive/reset from platform.

- [x] Detect the extracted OBS prefix in the engine Linux launch plan and inject
      `LD_LIBRARY_PATH`, `OBS_PLUGINS_PATH`, `OBS_PLUGINS_DATA_PATH`, and `OBS_DATA_PATH` when those
      directories exist; add unit coverage and keep system OBS/Windows plans unchanged.
- [ ] Add Linux OBS runtime preflight: detect missing shared libraries (e.g. via loader/`ldd`-style
      check or `.deb` dependency metadata) before spawning OBS and surface one clear missing-package
      message/command instead of exit 127; document the one-time Ubuntu prerequisites and upstream
      `.deb` dependency caveat (see `docs/plan/04-runtime-dependencies.md`). Decide whether to keep
      requiring distro packages or move to a more self-contained Linux OBS artifact if upstream
      offers one.
- [ ] Make display-source selection platform-aware: detect Wayland (`XDG_SESSION_TYPE=wayland` /
      `WAYLAND_DISPLAY`) and prefer `pipewire-screen-capture-source`, keep `xshm_input_v2` for X11,
      and drive UI/config options from OBS's actual `GetInputKindList` display kinds with explicit
      user override retained.
- [ ] Implement proper Wayland PipeWire portal flow: trigger/show OBS UI or source properties
      (e.g. `OpenInputPropertiesDialog` if supported) for interactive monitor selection, persist the
      isolated scene's `RestoreToken` for later sessions, and investigate/fix the portal app-ID
      registration error (`Connection already associated with an application ID`). Do not assume
      non-interactive `SetInputSettings` can select a Wayland monitor.
- [ ] Replace screenshot-error spam with an explicit capture state machine (`starting` /
      `needs_screen_selection` / `waiting_for_source` / `capturing`): classify OBS 702 as
      source-not-ready, emit one actionable warning (with UI guidance), back off/retry until frames
      render, and resume automatically; stop/cleanup OBS cleanly on cancel.
- [ ] Validate collaboratively on the real KDE Wayland desktop (requires user live session; cannot
      be proven headlessly): start capture with no wrapper and no manual `obsExecutable`, select the
      monitor in the portal prompt, confirm `sessions/<id>/capture/frames` + manifest are written and
      correlate with GSI payloads/demo, then restart and verify saved selection/restore token works
      or prompts clearly. Keep Windows and X11 regression tests.
- [ ] Final cleanup after validation: reset machine-specific `capture.json` overrides (`sourceKind`
      back to auto), verify docs/economy capture instructions, and ensure no local wrapper/artifact
      is required or committed.

## Runtime dependency manager remaining

- [ ] Finalize component runtime artifacts/pins/consumption for OBS (Windows portable + usable
      Linux artifact/fallback), FFmpeg-Linux, and OCR models/MNN. Verify which pinned Linux OBS
      package is portable or support `.deb`/system fallback; keep external-process isolation.
      Managed `.deb` extraction places regular files under `dependencies/obs/usr/local/...`, but the
      official Ubuntu 26.04 OBS `.deb` still depends on Ubuntu system libraries (Qt6, FFmpeg,
      mbedtls, etc.) and its extracted `libobs`/plugin library directory is not added to the managed
      launch environment; add preflight detection/guidance or a self-contained Linux artifact.
- [ ] Complete real geometry download/Windows validation and packaged Windows hello/binary
      validation for the engine/replay/recording helper stack.
- [ ] Add an explicit external OBS path chooser/preflight path.
- [ ] Retire duplicated authoring sub-pin files and complete the generic-downloader threat review
      plus manual Windows validation (update/tamper/offline/busy/rollback/OBS/engine).
- [ ] When wiring the economy engine / OCR vision runtime: move OCR models and MNN into the managed
      runtime-download manifest—pin Hugging Face model repos/revisions/files with exact size/SHA-256
      and licenses, pin platform-specific MNN engine runtime artifacts (Windows + Linux), replace the
      external/stub entries with consent-gated managed downloads/status/preflight, and update
      probe/version/configuration paths.
- [ ] Optional simplification: evaluate Electron-as-Node for the recording helper instead of
      staging a separate pinned Node executable.

## Migration / release closeout

- [x] Rebrand remaining visible `DemoLab` strings/titles (window title, top bar, onboarding, Windows
      launcher filename) to `Gegenschlag`.
- [ ] Verify current GitHub Actions CI/CodeQL/OSV/Dependabot runs are green and resolve open
      findings (including the current moderate Dependabot alert).
- [ ] Run the single compile-time dependency/toolchain bump pass (Rust crates/toolchain, npm,
      Electron/electron-builder, runtime manifest pins) and lock; verify `cargo tree -d` /
      `pnpm why`.
- [ ] Finalize the Linux release package + Windows/Linux parity audit, and run a fresh packaging
      dry-run/smoke for Windows NSIS + Linux AppImage after the parser/rebranding/UI changes.
- [ ] Tie prebuilt `dust-replay` binaries into root CI/Cargo release packaging for Windows + Linux
      and ship them with the installer/artifacts so normal users never need cargo. Keep the source
      build only as a dev fallback; update Dependency Center (“First-party 3D replay viewer”) and
      Matches → Replay → 3D player to use the packaged/verified binary, and verify clean-install
      launch on both platforms.
- [ ] Validate the Windows installer and Linux package runtime behavior; archive old repos and
      publish the new `k0valik/Gegenschlag` release.
- [ ] Configure GitHub Pages on `k0valik/Gegenschlag` from `main` `/docs` so
      `https://k0valik.github.io/Gegenschlag/` and `.../Gegenschlag/share/` serve the share pages;
      decide whether old `demo_lab` share links need a redirect.
- [ ] Decide retained `steamStorage`/inventory/investments scope (Windows guards vs Linux storage
      scan support); archive/remove the stack if it is no longer in scope.

## Retained features (keep working)

- [ ] Regression-check retained inherited features during migration/cleanup: Steam storage login,
      inventory/investments/marketplaces, player comparison, Steam GC/Community download,
      training/scenarios, gallery/sharing, HLTV, 3D viewer, and themes. Do not iterate/redesign them
      unless they block core work or have a security issue.

## 3D replay viewer follow-ups (real-CS2 testing)

- [ ] Finish real-CS2 world rendering validation on Linux/installed CS2: the white-ground/missing-wall
      screenshots (`docs/screenshots/3d-replay-missing-world*.png`, actually Inferno) were caused by
      `surface()` dropping `csgo_environment[_blend]`/`csgo_simple_2way_blend` materials
      (`g_tColor1`/`g_tColor2`/`g_tColorA/B`); prepass fixed base/layer2 selection and bumped mesh
      cache to v6, restoring Inferno/Ancient/Cache/Overpass geometry (see
      `docs/plan/12-3d-replay-prepass-findings.md`). Remaining: three-layer/height blend fidelity,
      glass/water/black surfaces, per-map lighting/exposure/smoke calibration and full-install GPU
      frame validation before treating textured playback as complete.
- [ ] Fix 3D game-audio quality: sounds are harsh, screeching and nearly unbearable; audit
      sound-event resolution, decoded sample format/rate/resampling/channel layout, volume
      normalization/clipping, cue selection/dedup and spatial mixing. Add mute/volume controls and
      validate against real demos on Linux/Windows.
- [ ] Make Cinema/clean mode exit discoverable: clicking the top-right Cinema button (or pressing
      `H`) hides the HUD and all controls with no visible exit or keybinding hint. Add an explicit
      Exit/Show-controls affordance while clean, an `Esc`/`H` hint, and a visible shortcut help
      overlay so users can recover without closing the viewer.

## Windows / real-runtime validation

- [ ] Validate the real Steam login/storage flow on Windows (and Linux-guarded storage behavior)
      with current dependencies; keep tests/mocks green in the meantime.
- [ ] Build/run a Windows validation harness (real Windows host or container) that parses local
      demos and outputs inspectable normalized `demo-data`/analysis facts.
- [ ] Real Windows + CS2 validation: Electron app, real GSI/Economy engine, OBS capture, HLAE/CS2 +
      FFmpeg recording, clip library/optional metadata export workflow.
- [ ] Verify packaged Windows parser/recording-helper/HUD flows and friendly demo corpus parsing on
      Windows, including the upstream parser package and recording-helper layout.
- [ ] Verify 4D camera presets / post-kill cinematics on Windows/HLAE: orbit/pan/zoom/chase, seek
      behavior, geometry clearance, HUD/spec-lock restore.
- [ ] Complete-install 3D replay validation on Windows/GPU: textured playback, radar/HUD/sky-cube
      assets, per-map lighting/effects calibration, and packaged binary launch.

## Recording / replay / optional features (deferred)

- [ ] Additional optional `mirv_*`/look options via sidecar: night/sky, dolly-zoom, baked shake,
      tail path, and job-level `stretch`. SourceMVM-level follow/attach and render-pass/lens/event
      FX remain do-not-build-now.
- [ ] Decide the single central demoparser endpoint: keep `crates/recording/scripts/hud.cjs` as a
      Node helper vs port HUD/keys to Rust/precompute frames in Electron. Long-term goal: one parser
      implementation/endpoint.
- [ ] Focused spike: replace replay `awpy` with demoparser Rust/shared pre-parsed data; align
      map/geometry/clip-preview formats and keep Linux replay features/build working.
- [x] Generic map descriptor fallback for maps outside the embedded 18-map table: `descriptor_for`
      parses `resource/overviews/<map>.txt` from `pak01` (radar transform/lower threshold/bombsites)
      and degrades missing radar transforms without markers; verified on `de_cbble` (still not
      supported: community-addon/workshop VPK locations).
- [x] App-level `de_cbble` support: bundled 1024 px radar image + overview transform (`maps.json`),
      `Cobblestone` labels in renderer/handoff/auto-process, map theme, share-page radar/label,
      `replay3d` launcher map entry, and geometry manifest required `de_cbble.mesh`; verified
      against real CS2 files and a local `de_cbble` demo (positions inside overview bounds).
      Remaining: launcher still gates maps outside the table, native viewer generic title still
      derives `Cbble`, and community/workshop map packages still need explicit location support.
- [ ] Optional later: evaluate ReShade, bodycam/UE, and the experimental `hud:"game"` POV artifact.
- [ ] Optional headless-core + browser-UI split only if Linux/Docker/LAN review remains worth it.
- [ ] Optional further composition-root cleanup (registrar wiring/service factory split) and page
      render-skip only with explicit invalidation tests.

## Storage / persistence (deferred post-MVP)

Decision recorded in `docs/plan/10-storage-persistence.md` and D-025/D-026. **Do not start schema or
migration work until the MVP and the canonical fact inventory exist.** Pre-MVP hygiene: keep
extraction passes separable/versioned, record newly collected facts, avoid new JSON artifact
families, don't build Interesting Facts on hardcoded precomputed stats.

- [ ] **Persistence inventory prerequisite** (ADR-S14): first-pass inventory + staged JSON→SQLite
      migration proposal drafted in `docs/plan/12-persistence-inventory.md` (covers demo-data
      artifacts, userData root/subdir stores, engine `gegenschlag/` sessions+configs+capture,
      Chromium partitions/localStorage, output-dir library/clips, CS2-installed configs, replay OS
      cache, dependency state, and explicit keep/never-migrate lists). Before implementation:
      re-verify the list against code, confirm SQL vs JSON/file candidates, and follow the staged
      plan (Stage 0 prerequisites → DB skeleton → core/events flip → remaining passes/derived →
      annotations/analytics → cleanup/freeze). Do not design tables before this exists.
- [ ] **Parser capability map prerequisite** (ADR-S15): first draft exists in
      `docs/plan/11-parser-capabilities.md` (JS `@laihoe/demoparser2@0.42.3` API/events/tick props
      vs Rust `awpy =3.7.0` datasets incl. rounds/game-rules, reconstructed blinds, round economy,
      item events, chat, projectiles, PlayerState, PlayerStats, geometry/visibility/nav;
      `crates/recording/scripts/hud.cjs` uses demoparser2). Still to do: rerun/extend
      `scripts/audit-parser-contract.js` and `tests/fixtures/parser-contract/demoparser-contract.json`
      against the current local corpus to make the capability map reproducible, reconcile the
      corpus-dependent availability (`player_blind` is 0 rows on the legacy 12-demo ESL corpus but
      63–202/match on the current 10-demo demo_lab corpus and 115 rows from `parseEvent` on one
      demo; `listGameEvents` reports 49 events and omits parser-generated round events), and add the
      fact-source table (fact → provider JS/Rust → pass → derivable after demo delete). Demo source
      scope is official CS2 GOTV, FACEIT and HLTV downloads only (D-030); build the validation
      corpus from those sources, do not chase exotic/regional demo formats.
      Decide one canonical provider per fact and do not extract the same fact twice with different
      rules; decide which tick-derived summary facts are worth precomputing for deleted demos.
- [ ] Build the **fact inventory** at MVP: list every fact/field extraction produces per pass
      (core/events/rounds/moves/snapshots/integrity/aim) and what future cross-match statistics
      could need from them; use it to derive the canonical fact set (the irreversible commitment
      once demos are deleted). Account for self-blinds (`victim == thrower`) in flash facts.
- [ ] Write the canonical fact schema in one home (`src/lib/db/`, Electron-main-owned SQLite via
      `node:sqlite`, WAL, single writer, foreign_keys on; JSON for config/manifests/query defs;
      binaries stay files; no Protobuf; keep `crates/engine/src/store.rs` on NDJSON/JSON). Include
      `src/lib/db/README.md` (how to change storage, change matrix), `fact-inventory.md`,
      `baseline.sql`, `passes.js` registry, ingest/repos/queries layout, and the schema-ownership
      rules (metrics/analysis never touch schema; no DDL or SQL outside the db layer; renderer
      never sees SQL).
- [ ] Implement the pre-release schema lifecycle: `SCHEMA_PHASE = 'pre-release'` (schema mismatch
      = delete/recreate DB from `baseline.sql`, no migration files kept); flip to `'frozen'` at
      first release with `migrations/0001_init.sql`, append-only numbered migrations, schema
      snapshot test and previous-schema upgrade test. Add CI guardrails (no DDL/SQL outside
      `src/lib/db/`, snapshot match, every pass registered, guard max 1 reset path).
- [ ] First vertical slice: `demos`/`players`/`rounds`/`flash_events` (one row per flash×blinded
      player) with transactional idempotent ingest keyed on content fingerprint, read path
      replacing the JSON flash read, and a demo-delete gate with per-pass extraction-version
      completeness report. Old-version facts must stay readable after deletion.
- [ ] Migrate kills/damage/grenades/bomb/round economy; move cross-match aggregates (profile,
      lobby, weapons, community baseline, heat) off JSON scans; remove the JSON/SQL dual path for
      ingested demos.
- [ ] Implement the Interesting Facts query builder on a metric/dimension registry (declarative
      JSON query definitions compiled to parameterized SQL in main; no raw SQL from renderer).
      Start from the candidate catalogue in `docs/plan/11-parser-capabilities.md`, reviewed and
      prioritised with the friend group; separate event-only metrics (E/J) from tick-derived (T)
      and awpy-only (A) metrics so the UI only offers metrics the canonical extractor supports.
- [ ] Decide open questions in `10-storage-persistence.md`: canonical fact set, snapshots storage,
      auto vs user-confirmed demo deletion, shareable/exportable `.sqlite` bundle for the friend
      group, where cached aggregations live, mixed-version corpus display/query behavior, team
      convention ('T'/'CT' vs 2/3), position/column conventions, demo retention default/UX (keep
      demos unless user deletes) and self-blind/team_relation handling.
- [ ] When implementing, update the `AGENTS.md` no-migrations hard rule (allow numbered DB schema
      migrations from first release; no pre-release-format migration).

## Performance validation

- [ ] Validate remaining Theme gallery live SVG pattern/logo-filter paint/recalc spikes on real
      GPU/Windows before changing visuals; check offscreen intrinsic-size estimates/scrollbar
      adjustments and optional `tasklist`/env idle impact.
- [ ] Windows performance validation: startup/first paint/theme switch, idle env polling/`tasklist`
      spawns, and RSS on a real Windows desktop host (current measurements are Linux/Xvfb).
- [ ] Revisit fonts only if desired (explicitly deferred by user direction).

## Privacy / egress hardening

- [x] Default settings: `downloads.auto: false` (no automatic Steam Community/Valve GC checks or demo
      downloads unless enabled); `updates.autoCheck: true` + `updates.autoDownload: false` (GitHub
      release check/pill stays, automatic download/install/install-on-quit is opt-in only).
- [x] Updater hardening: exact GitHub repo release asset URL prefix + release page validation,
      allowlisted manual redirects, `createElectronFetch` (no cookies), explicit Download/Restart
      required by default.
- [x] Demo download hardening: HTTPS-only Valve replay host allowlist for initial URLs and redirects.
- [x] Trim third-party skin/market providers (`prices.csgotrader.app`, `api.skinport.com`, unpinned
      ByMykel catalogue fetch); keep cached local reads and official Steam public inventory/market
      lookups working without forced sign-in; disable automatic background Steam Market sales scrape.
- [x] Remove background uploads from `utility:save`/`utility:addImage`; remove Clips page-open
      gallery auto-sync/shorten; add explicit Update page / Make short link actions; move catbox
      userhash to Electron `safeStorage`.
- [x] Navigation/external-link/CSP hardening for Steam/HLTV windows, shell/app links, renderer CSP and
      official Steam avatar/inventory image host validation; `tests/egress-policy.test.js` guard.
- [ ] Follow-up: remove stale `k0vaclanker/*` runtime manifest origins/OCR metadata, document/verify
      signature metadata, add UI to clear site-capture/HLTV partitions and revisit Steam session
      cookie retention; replace old-repo share-page references (separate workstream).

## Maintenance / security

- [ ] Let Renovate/Dependabot handle routine bumps; verify dependency PRs pass `pnpm run check` +
      audit before merging.
- [ ] Re-scan the repository/security posture after major changes (the original repo-vet
      assessment expired 2026-12-29).
- [ ] Optional if the repo becomes public: add an explicit security policy (`SECURITY.md`) and
      confirm whether any public-facing policy beyond the existing MIT license is needed.
