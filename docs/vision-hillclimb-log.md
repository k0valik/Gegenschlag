# Vision/OCR Hillclimb Workbook

**Status:** active experiment log (ongoing; not locked architecture).
**Last updated:** 2027-01-02 (ADR-010 joint posterior + evidence/scoreboard constraints + eval/calibration/forecast groundwork).
**Purpose:** keep the incremental vision/OCR hillclimbing run recoverable across agent
compactions/sessions — what was built, measured, rejected, and what comes next.

This is an **operational log**, not an ADR or schema. Architecture/edge-case reasoning lives in
[`docs/adr/README.md`](adr/README.md) (EXTENSIBLE-001..010), and the unified economy plan lives in
[`docs/plan/15-economy-estimator-unification.md`](plan/15-economy-estimator-unification.md). Keep
raw demos, captures, crops, player identifiers and eval outputs local/gitignored; only code,
docs, synthetic fixtures and aggregate metrics belong in git.

## Latest synthetic-vs-real GSI validation — 2027-01-01

- Generated the archived de_anubis demo into `/tmp/ggsc-anubis-synthetic-gsi/` with
  `scripts/generate-gsi-corpus.js` and compared it to the real captured session using the existing
  `scripts/correlate-gsi.js --strict` path.
- Result: **243/243 correlation facts matched, 0 skipped** (20/20 rounds for winners, round-win
  labels, scores, loss streaks, bomb events, player side/activity, phase sets and end-of-round match
  stats). A separate transition-level comparison matched all 70 public round/phase/score/bomb states
  and 751/751 public field values after aligning at live round 0.
- Confirmed expected fidelity limits rather than regressions: synthetic starts at round start (no
  warmup reconstruction), keeps the owner POV instead of simulating teammate spectating, omits ammo/
  status-effect fields, and uses demo-tick cadence rather than live receipt cadence. Closely spaced
  local death/utility events can differ at 2-second sampling boundaries.
- Fixed one real fidelity issue found by the comparison: synthetic weapon inventories now coalesce
  duplicate stacked grenade entries, matching real CS2 GSI's one-entry-per-weapon-identity shape.
  Raw payloads/captures and repository eval indexes were not modified.

## Professional HLTV corpus import — 2027-01-01

- Extracted three usable RAR archives under `demos/pro_hltv_demos/`: BLAST Rivals NaVi/Vitality BO5,
  IEM Atlanta NaVi/Vitality BO3, and IEM Rio Furia/Vitality BO3. A fourth archive was a zero-byte
  incomplete download and was skipped. The Rio Overpass map is split into p1/p2 source demos.
- Extended `scripts/generate-gsi-corpus.js` with `--source-kind pro-hltv`, recursive demo-folder
  discovery, collision-safe session IDs, and merge-into-existing-index behavior. Synthetic session
  metadata and index entries now carry `sourceKind`/`isProMatch`; incomplete source parts also carry
  `partialFragment`, first demo round, and missing-round metadata.
- Hardened reconstruction for pro-demo quirks: missing player-info tables fall back to a roster from
  death events; same-tick/spurious round endings are ignored; pro `round_end.round` completed-count
  offsets are accepted without assigning unrelated boundary events to the wrong round.
- Generated 9 pro sessions alongside the existing corpus: **27 total sessions / 31,871 payloads /
  539 reconstructed rounds**, all JSON-valid and explicitly flagged `pro-hltv`. Rio Overpass p1/p2
  remain separate partial fragments rather than being silently rewritten into a synthetic full match.

## BLOCKING GATE — capture/evaluation resolution (normalization implemented; fresh 1440p capture validation pending)

**Do not start ADR-011 (multi-frame row tracker) or any other new vision/OCR hillclimb work until this gate exits (fresh 1440p capture evaluated on the canonical baseline).**

- **Why the existing corpus is 1280×720:** OBS screenshots were requested with a default `imageWidth=1280`
  (`crates/engine/src/capture/config.rs` previously `DEFAULT_IMAGE_WIDTH = 1280` / the capture UI
  default `imageWidth: '1280'` in `src/renderer/economy-shape-capture.js`), so OBS downscaled the
  source frame to 1280×720. The 460-frame Stage 0 corpus and all current `1280×720` metrics are
  **downscaled capture artifacts**, not native 1080p/1440p evidence.
- **Capture default fixed:** OBS capture now defaults to **full source/desktop resolution**
  (`CaptureConfig.image_width = None`; UI `0` = full source), e.g. native 1440p on the owner's
  display. Explicit scaling remains configurable (`8..=4096` px); pre-fix persisted format-0
  `capture.json` resets its width to full source once. Remaining gate work is 1080p evaluation
  normalization + new 1440p capture validation, not the capture default.
- **Canonical evaluation baseline:** evaluation frames must be **1080p-equivalent** (1920×1080 for
  16:9). Capture must start from full-resolution source frames (do not request a 1280-wide
  screenshot); then normalize for evaluation:
  - 1440p (2560×1440) → downscale to 1080p;
  - 4K (3840×2160) → downscale to 1080p;
  - 720p (1280×720) → upscale to 1080p;
  - ultrawide → scale to 1080p-class preserving aspect ratio (no stretching; letterbox/pad as
    needed; exact padding policy to be fixed with the implementation).
- **Normalization implementation (done 2027-01-02):** canonical policy
  `cs2-evaluation-1080p-v1` is implemented in pure geometry Rust
  (`crates/engine/src/core/vision/resolution.rs`) and offline Pillow Python
  (`crates/engine/scripts/vision/frame_normalization.py`), with parity-tested plans and
  synthetic coverage for 720p/1080p/1440p/4K/ultrawide/4:3. Policy: uniform aspect-preserving
  fit into 1920×1080, centered, black padding (letterbox for ultrawide, pillarbox for 4:3; no
  stretching/cropping). `corpus_catalog.py --evaluation-resolution canonical-1080p` normalizes
  frames in memory before producing ROI crops and records per-frame source/canonical metadata;
  source mode remains the legacy-compatible default. 1280×720 sources are marked legacy in
  catalog metadata. Local real 1440p validation (2027-01-01 archived session
  `20270101T191837466Z-db36d7`, 264 frames, 2560×1440): canonical catalog emitted 264 1920×1080
  frames with zero legacy sources; killfeed detector ran (217 representatives, presence reps=84,
  OCR candidates=52) and scoreboard detector ran (14 candidates, 94.7% skipped) on the canonical
  crops. No raw names/IDs/labels committed.
- **New data:** the next capture session will be at **1440p**; use it to validate the full-resolution
  capture → 1080p normalization path and rebuild the evaluation baseline. Do not mix downscaled
  1280×720 corpus metrics with the new 1080p baseline. Old 1280×720 metrics remain historical/
  legacy even if normalized.
- **Explicitly out of scope for now:** colorblind modes, theme variations, and other resolutions
  outside the normalization policy above. Do not spend hillclimb time on those until reopened.
- **Exit condition for this gate:** full-resolution capture default/config fixed (done: full source
  resolution = desktop size), 1080p normalization implemented and tested at 1440p/4K/720p/ultrawide
  (done 2027-01-02), new 1440p capture evaluated on the canonical baseline, and the old 1280×720
  metrics clearly marked historical/legacy in reports. Only then start ADR-011.

## Working rules for this hillclimb

- Pre-MVP, incremental: build one stage, measure it on the local corpus/fixtures, codify the
  reusable script/tool, then move on. Do not implement the whole ADR architecture one-shot.
- External Claude/ChatGPT notes are directional blind-spot checklists, not architecture mandates;
  raw notes are intentionally not kept in the repo.
- Live/validation separation: deterministic economy ledger remains separate from noisy visual
  evidence; demo ground truth is for offline calibration only, never live future leakage.
- Local raw data: `demos/`, `eval/`, `prior-art/`, `legacy/`, `archive/`, `target/`,
  `node_modules/`, `screenshots/`, `build/`, `dist/` are gitignored and local-only.
- The old laptop (`192.168.0.44`, i5-3337U, 2C/4T, 5.6 GiB, Ubuntu 26.04, glibc 2.43, rustc
  1.100.1) is the pessimistic CPU validation/timing target. Local fast PC builds binaries; keep
  repos synced via git; raw eval outputs can move via `rsync` when needed.
- Don't look at/execute the quarantined `prior-art/ocr-rs-unvetted` checkout. The vetted copy is
  at `prior-art/ocr-rs` (commit `664a945...`, upstream `zibo-chen/ocr-rs`, models included).
- **Production/live sidecar convention:** normal operation processes frames/observations in memory
  and passes events/state over the engine protocol (stdio/socket/IPC); it must NOT create hundreds
  of JSONL/debug artifacts on users' PCs. JSONL/PNG/debug dumps are offline eval/parity tooling or
  explicit opt-in bounded local debug only (same rule as the OBS frame-retention TODO).
- No Valve-derived assets or derived template pixels in git. Icon extraction/cache outputs live in
  local ignored `eval/vision/icons*` and are regenerated from the installed CS2 VPK; committed
  code/schema/taxonomy/synthetic tests only. Raw player names/SteamIDs/crops/eval outputs also stay
  ignored/local.

## Environment / model facts

- OCR stack: PP-OCRv6 `tiny`/`small`/`medium` MNN models from upstream `zibo-chen/ocr-rs`
  commit `664a945953e46186b37203fa4902a20d60a32809`; probe crate
  `crates/engine/scripts/ocr/probe`; MNN 3.6.1 prebuilt via `mnn-runtime` 0.1.0.
- Security vetting report: `eval/security/ocr-vetting-20261230.md` (local, gitignored) —
  **SAFE WITH CONDITIONS**: upstream provenance confirmed byte-identical; no network/telemetry/
  process/obfuscation behavior found. Non-blocking conditions before shipping: use upstream
  `zibo-chen/ocr-rs` URLs instead of `k0vaclanker` aliases, decide pinned upstream `.mnn` vs
  reproducible regeneration, MNN build cache/prebuilt controls, add license/notice files.
- The old laptop passes quick + full golden validation; validate script pins/hashes verified.
- First run/bootstrapping details and model comparison live in
  `crates/engine/docs/ocr-inference-validation.md` (paths updated for monorepo).

## Current status snapshot — 2026-12-31

### Stage status at a glance

| Area | State | Key commits |
| --- | --- | --- |
| Stage 0 OCR bootstrap, path repair, security vetting, corpus, demo ground truth, benchmark | **Done** | `bc90e7b`, `6613430`, `42ce29a`, `7bcdf12`, `e762ce2`, `80a7625` |
| Stage 1A killfeed presence/change + row bands (Python + Rust port/parity) | **Done & verified** | `24ac222`, `3a13096` |
| Stage 2A local VPK/SVG icon extraction/normalization/cache (Python + Rust) | **Done & verified** | `fb6dfa0`, `44387d6`, `4a6dccb` |
| Stage 2A role/icon segmentation (Python + Rust) | **Done & verified** | `fb6dfa0`, `44387d6`, `4a6dccb` |
| Combined Stage 1→2 Rust pipeline + template provider seam + trace | **Done (eval/CLI), runtime capture wiring deferred** | `3a13096` |
| Stage 2B name-strip OCR/cache planner (Rust) + eval harness (Python) | **Implemented & real probe/planner validated (medium primary; small dropped)** | `dde6854`, `b1e64d3` |
| Stage 3 scoreboard pixel detector + parser + OCR scan (Python + Rust) | **Done & verified** | `cb2c9d4`, `98bcbaf`, `d312145`, `e775739`, `4e0bd8a` |
| Per-stage semantic eval / Rust parity / trace-replay harness | **Implemented for scoreboard, Stage 1/2 killfeed, OCR planner, icon extraction** | `4e0bd8a`, `c57ac4c`, `3a13096`, `4a6dccb` |
| Unified economy contract/assembler + causal kill evidence/factors + segmentation→evidence adapter | **Implemented additive slices; not live-wired** | `d819ae4`, `621280d`, `ee1ec83`, `5884bd9`, `7278d7d` |
| Economy unified eval/coherence/calibration harness | **In progress (parallel agent)** | pending |

### Measured results (local corpus; aggregate/semantic checks, not universal truth)

- **Local data:** 460 real **1280×720 (legacy downscaled)** frames from 2 capture sessions
  (inferno/nuke), 21 local demos (4 linked to capture sessions), 18 synthetic GSI sessions, 227
  segmented Stage 1 row strips. **Do not use this as the new evaluation baseline:** it was captured
  with OBS `imageWidth=1280` (see BLOCKING GATE above); rebuild on full-resolution 1080p-normalized
  frames (next session is 1440p). Corpus is small/single-resolution; metrics are sanity/semantic
  checks, not claims of universal accuracy or ground truth.
- **Stage 1A (Python & Rust):** 460 ROI crops; presence labels TP=49 FP=0 TN=66 FN=3
  (P=1.000, R=0.942, F1=0.970; high-confidence subset 1.000/1.000); row count exact 113/118,
  ±1 118/118; 66/66 candidate representatives, 84.5% avoidance; 227/227 candidate row strips.
  Rust port parity: **460/460 frames exact, 233/233 rows exact, 0 numeric/semantic/temporal
  mismatches**, deterministic repeat; fixed decimal half-boundary rounding bug. Rust eval ~13.4 ms/
  frame incl. spawn vs Python ~36.6 ms (debug single-image mode).
- **Stage 2 icons:** Python extractor 111 `.vsvg_c` templates (0 failures, 3 empty SVG
  placeholders skipped); taxonomy raw id vs semantic class (25 knife variants → `knife` class;
  shotguns distinct; modifiers/assist markers/death indicators separate; reward amounts null).
  Rust extraction/cache (VPK v1/v2 reader, SVG rasterizer, stored-deflate PNG writer) produces 111
  templates/888 PNGs, `icon-check` valid, taxonomy/class counts exact; Rust↔Python pixel parity
  **0 differing files/channels**, metadata diffs 0 (except extra Rust `cacheKey`/encoding/time).
  Cache keyed by game build/VPK SHA-256/extractor/normalizer/taxonomy/canonical height.
- **Stage 2 segmentation:** 227 rows: `normal_kill` 143, `assisted_kill` 75,
  `victim_only_environment` 6, `killer_only_incomplete` 2, `victim_only_unattributed` 1;
  roles killer 220 / assister 75 / victim 225; ambiguous 30; unknown icon 1; no real
  `assistCount==2` rows (multi-assister vector supported synthetically). Python self-tests 51;
  Rust core vs fresh Python reference **227/227 rows exact, 0 semantic/numeric/invariant
  mismatches**, deterministic repeat. Local combined Stage 1→2 smoke 8 frames / 11 rows exact
  with 107 matchable local templates (full 227-row combined CLI parity still a follow-up).
- **Stage 2B OCR planning/harness:** `killfeed_ocr_eval.py` self-test 37; `killfeed_ocr_adapter.py`
  self-test 22 (Stage 2 rows -> OCR contract, multi-assister vector `assister/assister2...`,
  name-strip paths/timestamps/unknowns preserved); Rust `killfeed_ocr` planner/cache/raw-OCR
  parser 23 tests; semantic harness 18 checks; local geometry match 504/504 strips, mock raw-cache
  replay 435 records / 0 pending. Real PP-OCRv6 recognition-only OCR ran on local ignored Stage 2
  name strips via the vetted laptop probe/models (medium primary):
  - 227 Stage 2 rows -> 520 role strips -> **29 visual name clusters**; cache hits 223 / misses 29 /
    ambiguous-skipped 268 / low-quality 0; **29 OCR calls, 0 errors** (94.42% representative
    reduction). Raw OCR/probe cache is content-addressed under `raw/<ocrKey>/`;
    `--reuse-ocr` rerun skipped OCR entirely (0 calls, 29 clusters). *(Historical Python prototype
    policy: ambiguous strips skipped OCR. Current Rust contract routes ambiguous strips to
    standalone OCR fallback without cluster assignment; see ADR-008/011 and change log.)*
  - Medium probe: 29 invocations, 0 errors, result_count {1:27, 0:1, 2:1}; total_elapsed_ms mean
    698.7 / p50 670.7 / p95 948.2 / max 1010.8; load_ms mean 174.1; peak RSS mean 319 MB / max
    325 MB; total probe elapsed ~20.3 s; full harness wall 112.5 s (old laptop; dominated by
    pure-Python Pillow/name-cluster preprocessing, not OCR). Small benchmark ran as secondary
    only (29 calls, 0 errors; small will be dropped in favor of medium).
  - Linked demo ground truth (local-only, partial coverage: 185/227 rows, 426 role entries, 425
    strips; approximate GSI-phase/demo-tick alignment + killfeed linger): medium OCR-called
    representatives 23 linked (12/23 exact NFC+casefold; 12/21 ok; CER mean 0.247); all 29
    representatives vs per-session roster exact 13/29 (44.8%), best-name CER mean 0.320; linked
    non-ambiguous cached strips 131/213 exact (61.5%), CER mean 0.298 (median 0). Cache quality
    limitation: 1 impure cluster / 15 member strips mismatched to majority expected name (false
    cross-name cache hits at default thresholds); ambiguous-skips and Stage 2 partial/ghost boxes
    dominate remaining errors. Metrics are small-corpus sanity, not universal accuracy.
  - Rust planner contract check with real probe JSONs (frame 1069 ROI, 3 role strips): Python and
    Rust OCR cache keys matched exactly (`medium-ocr-probe-mnn-4a700bb7acbee003`); 3 strips / 3
    pending tasks / buckets 96,128,256; raw text/confidence/flags/topCandidates/rawMeta preserved;
    raw-cache reuse 3/3 hits, 0 pending; repeat deterministic; role semantics intact and no
    resolution/economy keys emitted. No Rust code fix was needed for real probe JSON shapes.
  - Local ignored outputs/reports/raw cache under `eval/vision/killfeed-ocr/` (report.json,
    REPORT.md, HANDOVER.md, real-medium-v3, real-small-v2, real-medium-v3-reuse); no raw names,
    SteamIDs or crops committed. Follow-ups: name-cache threshold/purity calibration, broader
    corpus/resolution/language coverage, persistent OCR worker latency, full combined runtime
    temporal loop/capture integration.
- **Stage 3 scoreboard:** pixel detector Python labels 20/20 positive, 0 FP, 95.7% skip; Rust
  parity 0 presence/level/page/overlay mismatches, 460 crops 11,100 invariants/0 failures; parser
  medium OCR scan: 20/20 complete 10-row frames, 179/180 named rows resolved, team scores corrected
  on all 20 positives (medium default, small/tiny selectable; one frame-1357 OCR tradeoff).
- **Rust parity/trace harnesses:** `rust_parity.py`, `killfeed_parity.py`, `icon_extract_parity.py`,
  `killfeed_detect_parity.py`, `parity_trace.py`; versioned local-only trace bundle/replay
  skeleton with cached-OCR replay and tamper checks; Python is diagnostic reference, not oracle.
- **Economy scaffolding (not live-wired):** ADR-010 + plan 15; `unified/` contract/band/coherence/
  baseline assembler; causal evidence compiler + kill factors; fixture verification 18 demos /
  361 rounds / 2,673 kills found/fixed 3 reward/alias/side bugs, 0 reward/death mismatches;
  segmentation→evidence adapter parsed/ingested 227/227 real rows (all identity/side/reward stay
  unknown without OCR/roster/side overlays). Existing estimator behavior/ledger unchanged; the
  hard-selection `AdaptivePolicy` is still old live behavior until unified routing is implemented.
- **Production convention:** no JSONL/debug artifacts generated by normal live sidecar; harnesses
  write only to explicit ignored eval/tmp paths with bounded retention.

### Immediate remaining work

0. **BLOCKING GATE — capture/evaluation resolution first (before ADR-011 or any other hillclimb
   work):** full-source capture default fixed; canonical 1080p evaluation normalization implemented
   and synthetically tested for 1440p/4K/720p/ultrawide/4:3 with catalog canonical mode and legacy
   source metadata. Remaining: evaluate the new 1440p capture on the canonical baseline and keep
   old 1280×720 metrics marked legacy. Colorblind/theme/other resolutions are explicitly out of scope
   for now. See BLOCKING GATE above and ADR-011 prerequisite note. Do not start ADR-011 before this
   exit condition.
1. **Stage 2 real OCR validation (complete for bounded local corpus; follow-ups open):** real
   medium-tier recognition-only OCR + cache/accuracy measurement done via tracked adapter/harness;
   next: calibrate name-cluster false-hit/ambiguity thresholds, broader corpus/language coverage,
   persistent OCR worker measurement, and runtime temporal/capture integration. Small tier is
   dropped from the plan.
2. **Economy unified eval harness (in progress):** reusable/extensible team+player coherence,
   band/calibration, cache/resume harness for small corpus and scaling toward ~200 demos.
3. **Stage 2/vision runtime follow-ups:** full 227-row combined CLI parity, temporal state loop /
   capture/ROI resolution calibration, runtime provider key/cache lookup, general PNG/cache format
   compatibility if needed; no production UI/engine wiring yet.
4. **Unified economy next slices:** scoreboard snapshot/bracket constraints; wire compiled kill
   factors into joint/band posterior (currently diagnostics); shadow adapter/opt-in protocol;
   replace hard arm selection with soft mixture/joint posterior behind flag; offline calibration.
5. **Security/provenance before distribution:** upstream model URLs/notices, MNN/prebuilt/license
   follow-ups from vetting report; no hidden network/downloads.

---

## Stage 0 — foundations (complete)

Commits (newest at top in `git log`): `bc90e7b` (OCR path repair + security-gate notes/tests),
`6613430` (restored pinned probe Cargo.lock), `42ce29a` (demo ground-truth extractor),
`7bcdf12` (standalone probe `[workspace]` fix), `e762ce2` (corpus catalog/ROI crops).

### Track A — OCR validation bootstrap / path repair

- Fixed monorepo path resolution (`crates/engine/scripts/ocr`, `crates/engine/fixtures/vision`,
  repo-root `prior-art/`, `eval/`, `target/`), docs, and static `tests/ocr-paths.test.js`.
- Restored the historical `ocr-probe` `Cargo.lock` (`sha256 9d3174fb...`) that had been removed
  in `8e7beef` due to stale prior-art paths.
- Added `[workspace]` to the probe manifest because the generated probe lives under repo-root
  `eval/`, which otherwise makes Cargo think it is a monorepo workspace member.
- Laptop validation (`eval/ocr/results/` local/gitignored):
  - quick + screenshots: passed, 67 s total (58 s first Cargo rebuild, cached registry/MNN),
    golden cases `small_blank`, `small_killfeed_rgba`, `small_labels`; screenshot smoke 29/37/18
    tokens.
  - full: passed, 10 s warm; golden cases `medium_labels`, `small_blank`, `small_hud`,
    `small_killfeed_rgba`, `small_labels`.
  - sample timings (laptop, single runs, process-per-image): `small_labels` warm ~566 ms / peak
    ~163 MB; `small_hud` 720p ~1.48 s / ~179 MB; `medium_labels` crop ~2.99 s / ~410 MB.

### Track B — capture corpus catalog, ROI crops and no-OCR tags

Tool: `crates/engine/scripts/vision/corpus_catalog.py` (stdlib + Pillow, no OCR/network).
Local outputs: `eval/vision/corpus/` (gitignored, ~205 MB).

- 460 frames from 2 sessions (`b04244` inferno 160 frames, `e03e87` nuke 300 frames), all
  1280×720 JPEG, with capture/GSI correlation metadata and match-link/demo IDs. **Legacy
  downscaled corpus** — caused by OBS capture default `imageWidth=1280` (see BLOCKING GATE); do
  not use for the new 1080p baseline.
- Exact normalized killfeed/scoreboard ROI crops at source resolution: 460 killfeed + 460
  scoreboard PNGs (1280×720 killfeed box `871,37,409,184`; scoreboard `206,173,872,367`).
- Activity grouping: 427 groups/representatives (10 static groups covering 43 frames, 417
  activity singletons); representatives file for downstream passes.
- Scoreboard seed labels from visual contact-sheet review: 22 candidates (20 positive, 2 false
  positives): precision 0.909, recall 1.0, F1 0.952. Labels are seed annotations, not final
  truth; contact sheets remain under ignored `eval/vision/corpus/contact-sheets/`.
- Self-test: 50 deterministic synthetic checks pass (including targeted single-session merge).
- Incremental add/update path: `corpus_catalog.py --capture <sessionId>` processes only that
  capture session and merges records/groups/overview pages into the existing corpus output;
  unchanged session records and overview sheets are preserved. Full rebuild remains the default.
- Match-window capture trimming: `correlate-match-capture.py --trim-outside-frames` removes only
  out-of-match archived frames (main menu/loading, map-less/post-gameover waiting, other matches)
  and records `captureTrim` in `match-link.json`; every frame between match start and end is kept,
  including gaps between sparse GSI payloads. This is intentional so the economy engine/vision
  pipeline never receives menu/loading screenshots. Corpus indexing also filters by the
  match-link `matchWindow` if an older capture manifest was not physically trimmed.
- Performance pass (local 1056-frame QHD session, 2560×1440 JPEG q80): targeted merge took ~24 s
  with async crop saves (`compress_level=1` lossless PNG), JPEG draft thumbnail decode + threaded
  contact sheets, C-level scoreboard feature masks/histograms, duplicate-read removal, and cheap
  signature prechecks before full-res cluster diffs. All feature/candidate outputs were
  byte-identical to the pre-optimization run. Full rebuild still parses all sessions/frames.

### Track C — demo ground truth

Tools: `src/lib/visionGroundTruth.js`, `scripts/vision-demo-groundtruth.js`,
`tests/vision-groundtruth.test.js` (4 tests; synthetic parser via adapter seam).
Targeted `--demo <file>` parses only that demo (~1 s) and merges it into the existing index,
preserving unchanged demo outputs/metadata; no-arg runs still do a full parse of all demos.

Local outputs: `eval/vision/ground-truth/` (gitignored).

- Parsed 21/21 local demos, 0 errors, 0 health warnings, ~16.5 s total.
- 418 rounds, 3,108 kills, 200 `player_team` events; 26,765 parser-generated purchases, 25,120
  pickups, 120,545 equips, 8,360 snapshots. Snapshot tick props all observed; `item_drop` absent
  across all demos (recorded as schema gap, never fabricated); `bomb_abortdefuse` absent.
- Links 18 demos to synthetic GSI corpus sessions and 4 to capture links (including both split
  Inferno sessions → same demo). One capture session (`7aaa8e`) has no linked demo.

### Stage 1B — sustained OCR benchmark (old laptop)

Tool: `crates/engine/scripts/vision/ocr_sustained_bench.py` (stdlib; local/gitignored outputs
under `eval/vision/ocr-sustained/`). Command on laptop:
`python3 crates/engine/scripts/vision/ocr_sustained_bench.py --counts small=40,medium=10,tiny=8 --threads 2 --min-conf 0.15 --out-dir eval/vision/ocr-sustained`.

Pinned probe, no MNN overrides, 58/58 crops OK, 0 failures/timeouts, total 21.75 s; selection
spans both sessions, rounds, live/freezetime/over, scoreboard candidates, dark and static frames.

| tier | crops | wall total | rate | wall P50/P95 | infer P50/P95 | load mean | peak RSS |
|---|---:|---:|---:|---|---|---:|---:|
| small | 40 | 11.55 s | 208/min | 230/543 ms | 175/485 ms | 43 ms | 180 MB |
| medium | 10 | 9.52 s | 63/min | 730/1616 ms | 532/1412 ms | 175 ms | 346 MB |
| tiny | 8 | 0.57 s | 839/min | 56/128 ms | 38/108 ms | 10 ms | 41 MB |

- No sustained latency drift; early→late small -2.2%, medium -15%, tiny -1.9%.
- No RSS growth trend; per-invocation VmHWM varies with detected text-box count.
- Thermal: 49→70 °C, all throttle counters 0; CPU ~2.57 GHz mean; host memory stable.
- Caveat: probe runs one image per process, so wall includes process startup/image decode/model
  load. A persistent worker/name-strip path should be faster per crop; actual live pipeline is
  not intended to OCR every frame.

## Stage 1A — killfeed pixel detector/row segmentation (complete; Python + Rust)

Tool: `crates/engine/scripts/vision/killfeed_detector.py` (Pillow+stdlib, no OCR/network) +
committed Rust port `crates/engine/src/core/vision/killfeed_detector.rs` and combined pipeline
`killfeed_pipeline.rs` (`24ac222`, `3a13096`).

- Input: Stage-0 killfeed ROI crops; outputs per-frame presence/change score/confidence, row
  bands/fingerprints/signatures/quality, candidate groups and row-strip crops. Local ignored
  outputs under `eval/vision/killfeed-detector/` and parity reports under
  `eval/vision/killfeed-parity/detection-rust/`.
- Python corpus result: TP=49 FP=0 TN=66 FN=3 (P=1.000/R=0.942/F1=0.970; high-confidence
  subset 1.000), row count exact 113/118 (±1 118/118), 66 candidates (~84.5% avoidance),
  227 saved row strips, ~36.6 ms/frame on old validation CPU.
- Rust (`killfeed_detect_parity.py`, `gegenschlag-vision killfeed-detect`): **460/460 frames
  exact, 233/233 rows exact, 0 numeric/semantic/temporal mismatches**, deterministic repeat,
  fixed decimal rounding bug; ~13.4 ms/frame incl. process spawn in debug single-image mode.
- Combined Stage 1→2 CLI/pipeline (`killfeed-stage1-2`, `killfeed_pipeline.rs`): crops rows and
  feeds Rust Stage 2; local 8-frame/11-row smoke matched Python Stage 2 exactly with 107 local
  matchable templates. Runtime temporal state loop and full 227-row combined CLI parity remain
  follow-ups; pure temporal helpers are unit-tested/corpus-validated.
- Raw captures/row strips/eval outputs stay local/gitignored; no OCR/network in Stage 1A.

## Reusable commands

```bash
# Repo tests for OCR path/pin hygiene
node --test tests/ocr-paths.test.js

# Structure/parser tests
node --test tests/vision-groundtruth.test.js

# Corpus catalog / crops (local, no OCR)
python3 crates/engine/scripts/vision/corpus_catalog.py --self-test
# targeted one-session merge into existing index (normal post-match flow)
python3 crates/engine/scripts/vision/corpus_catalog.py --capture <sessionId>
# full rebuild (schema/ROI/extractor/parser change or explicit verification)
python3 crates/engine/scripts/vision/corpus_catalog.py

# Demo ground truth (local, no OCR)
node scripts/vision-demo-groundtruth.js --help
# targeted one-demo merge into existing index (normal post-match flow)
node scripts/vision-demo-groundtruth.js --demo demos/<match>.dem
# full rebuild (schema/parser/extractor change or explicit verification)
node scripts/vision-demo-groundtruth.js

# OCR validation (after security gate/acceptance; models + probe must be available)
crates/engine/scripts/ocr/validate-ocr.sh --quick --with-screenshots
crates/engine/scripts/ocr/validate-ocr.sh

# Sustained OCR benchmark (run on laptop; sync corpus crops/models own paths)
python3 crates/engine/scripts/vision/ocr_sustained_bench.py \
  --counts small=40,medium=10,tiny=8 --threads 2 --min-conf 0.15 \
  --out-dir eval/vision/ocr-sustained

# Stage 1A killfeed detector (Python; local ignored outputs)
python3 crates/engine/scripts/vision/killfeed_detector.py --self-test
python3 crates/engine/scripts/vision/killfeed_detector.py \
  --corpus eval/vision/corpus --output eval/vision/killfeed-detector \
  --save-row-strips --write-debug

# Stage 2 local icons/segmentation (Python; local ignored outputs)
python3 crates/engine/scripts/vision/extract_killfeed_icons.py --self-test
python3 crates/engine/scripts/vision/extract_killfeed_icons.py \
  --game-dir "/home/k0valik/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Global Offensive/game" \
  --output eval/vision/icons/cs2-2000955
python3 crates/engine/scripts/vision/killfeed_segment.py --self-test
python3 crates/engine/scripts/vision/killfeed_segment.py \
  --manifest eval/vision/icons/cs2-2000955/manifest.json \
  --rows-dir eval/vision/killfeed-detector/rows \
  --frames eval/vision/killfeed-detector/frames.jsonl \
  --source-frames eval/vision/corpus/frames.jsonl \
  --output eval/vision/killfeed-segmentation --write-debug --save-name-strips

# Stage 2B OCR adapter/harness (synthetic/self-test; real probe run on vetted laptop)
python3 crates/engine/scripts/vision/killfeed_ocr_adapter.py --self-test
python3 crates/engine/scripts/vision/killfeed_ocr_eval.py --self-test
# Real recognition-only medium OCR on the vetted laptop (after syncing scripts/rows/name-strips;
# raw outputs stay under ignored eval/vision/killfeed-ocr/):
#   python3 crates/engine/scripts/vision/killfeed_ocr_eval.py \
#     --segmentation eval/vision/killfeed-segmentation/rows.jsonl \
#     --out-dir eval/vision/killfeed-ocr/real-medium-v3 \
#     --probe eval/ocr/probe/target/release/ocr-probe \
#     --models-dir prior-art/ocr-rs/models --tier medium --threads 2 --min-conf 0.15 --timeout 120
#   ... same + --reuse-ocr  # rerun skips OCR (0 calls)
# Rust real-probe planner contract check: target/debug/gegenschlag-vision killfeed-ocr-plan with
# medium OCR key/models + real .probe.json payloads -> raw cache reuse verified (see local report).
# local-only analysis helper: eval/vision/killfeed-ocr/analyze_real_ocr.py (ignored)

# Stage 3 scoreboard detector/OCR scan
python3 crates/engine/scripts/vision/scoreboard_detector.py --self-test
python3 crates/engine/scripts/vision/scoreboard_scan.py --self-test

# Rust semantic parity/eval harnesses (local ignored outputs; Python is diagnostic not oracle)
python3 crates/engine/scripts/vision/rust_parity.py --self-test
python3 crates/engine/scripts/vision/killfeed_detect_parity.py --self-test
python3 crates/engine/scripts/vision/killfeed_parity.py --self-test
python3 crates/engine/scripts/vision/icon_extract_parity.py --self-test
python3 crates/engine/scripts/vision/parity_trace.py --self-test

# Rust library/CLI checks (targeted; local fast PC builds)
cargo test --locked -p gegenschlag-engine --lib core::vision
cargo test --locked -p gegenschlag-engine --test killfeed_detect_cli \
  --test killfeed_stage1_2_cli --test killfeed_segment_cli --test icon_extract_cli \
  --test killfeed_ocr_cli --test scoreboard_detect_cli --test vision_cli

# Rust CLI eval seams (raw pixels; see --help for JSON envelopes)
./target/debug/gegenschlag-vision scoreboard-detect --help
./target/debug/gegenschlag-vision killfeed-detect --help
./target/debug/gegenschlag-vision killfeed-segment --help
./target/debug/gegenschlag-vision killfeed-stage1-2 --help
./target/debug/gegenschlag-vision killfeed-ocr-plan --help
./target/debug/gegenschlag-vision icon-extract --help
./target/debug/gegenschlag-vision icon-cache-ensure --help
./target/debug/gegenschlag-vision icon-check --manifest eval/vision/icons/cs2-2000955/manifest.json --compact
```

## Local artifact map (gitignored)

- `eval/gsi-captures/` — raw capture sessions/frames + manifests + GSI payloads.
- `eval/gsi-corpus/` — synthetic GSI corpus sessions generated from real demos.
- `eval/vision/corpus/` — Stage 0 indexed frames, ROI crops, groups, reps, labels, contact sheets.
- `eval/vision/ground-truth/` — normalized demo ground truth + links/availability.
- `eval/vision/killfeed-detector/` — Stage 1A frames/rows/candidates/representatives, labels,
  row strips, debug overlays/contact sheets.
- `eval/vision/killfeed-segmentation/` — Stage 2 rows/summary/report/name-strips/debug contact
  sheets + local `HANDOVER.md`/`REPORT.md` (latest state/Rust port notes/remaining work).
- `eval/vision/icons/cs2-2000955/` and `eval/vision/icons-rust/` / `eval/vision/icons-cache/` —
  local-only Valve-derived icon templates/manifests/scales and Rust cache (never commit).
- `eval/vision/killfeed-ocr/` — Stage 2B OCR eval outputs/reports/name cache/raw OCR cache
  (real OCR run in progress).
- `eval/vision/killfeed-parity/`, `eval/vision/rust-parity/`, `eval/vision/rust-parity-fullframe/`,
  `eval/vision/icon-extract-parity/` — local semantic parity reports/debug/trace demo bundles.
- `eval/vision/ocr-sustained/` — Stage 1B benchmark summaries/raw outputs.
- `eval/enemy-economy/`, `eval/economy-foundation/`, `eval/gsi-analysis/` — local demo ground
  truth/observables/economy validation artifacts (economy).
- `eval/ocr/` — probe validation results/cache (laptop and local; raw ignored).
- `eval/security/` — vetting report/artifacts (local ignored).
- `demos/` — local real demos (21; keep local-only, never commit).
- `prior-art/` — ignored upstream clones/models (do not commit; quarantine unvetted checkouts);
  local `ValveResourceFormat` reference clone was refreshed from origin/master.
- Do not add live sidecar output directories: JSONL/debug artifacts are offline eval/parity only or
  explicit opt-in bounded local debug; normal runtime is in-memory/protocol events.

## Open-ended stages (proposed, not locked)

These are directional next-stage notes, not a one-shot implementation spec. Reorder/split/skip
based on measurements; each stage should expose a CLI/script and a local metrics report before
anything is wired into the app/runtime.

### Stage 1 — killfeed presence/change detector + row segmentation

After Stage 0 gives us crops and groups, start here even while OCR tuning is still ongoing.

Build a pure/offline stage:
`ROI image → presence/change score → row candidate bounds → optional text/name crop regions`

Start with:
- grayscale/downscaled ROI diff
- changed-pixel ratio
- horizontal row-band/occupancy detection
- row-shaped plate/border hints
- temporal consistency across grouped frames

Important separation:
- this stage determines **whether and where** killfeed rows exist;
- it does not do OCR;
- it should be independently measurable on cached crops and annotated samples.

Metrics to record on chosen corpus samples:
- number of raw frames skipped / groups collapsed
- killfeed presence precision/recall (conservative on recall; don't drop real kills)
- row count/band correctness on segments
- runtime/memory per batch

This is where we progressively cut 460 frames down to a small set of meaningful ROI/row
candidates. Future recordings can grow to thousands without changing the pipeline.

Current status: Stage 1A Python + Rust complete and verified (see snapshot above; `24ac222`,
`3a13096`); Stage 1B sustained OCR benchmark done (`80a7625`).

### Stage 2 — recognition-only name OCR + name-image cache

**Current status (2026-12-31):** Python VPK/SVG icon extraction/normalization/cache, Python
role segmentation + fixes, pure Rust Stage 2 segmentation, Rust VPK/SVG extraction/cache/
provider seam, combined Stage 1→2 Rust pipeline, Rust `killfeed_ocr` strip/cache/raw-OCR planner,
and Python OCR evaluation harness are implemented/verified and committed (`fb6dfa0`, `44387d6`,
`dde6854`, `b1e64d3`, `4a6dccb`, `3a13096`). Real PP-OCRv6 recognition run on actual local name
strips is in progress (vetted laptop probe); no real CER/exact-name accuracy claim yet. Remaining after
that: runtime temporal loop/capture/ROI calibration/full corpus combined parity and production
wiring. Original stage notes below are retained for context.

Once Track A and Stage 1 are ready:
- Crop individual name regions from candidate rows.
- Run PP-OCRv6 **small** first on name strips/ROIs; keep medium selectable.
- Preserve raw OCR text/confidence/bbox/model/tier/backend separately from player resolution.
- Start comparing against demo roster names and existing fixtures; measure CER/exact name accuracy.

Then implement the useful optimization from Claude's note, but carefully:
- Extract normalized text-pixel/name image from each killfeed name crop.
- Cluster recurring name appearances within a match using shape/luminance/template similarity,
  independent of color where possible.
- Store a cluster representative; run OCR only on a new cluster representative (or on demand for
  ambiguous/low-quality ones).
- Keep duplicate/near-identical names ambiguous; use roster/team/side/colour constraints.
- Build the cache from killfeed crops, not scoreboard crops (different rendering/layout).
- Do not force a fuzzy match if OCR is nonsense; preserving the little name image for UI display
  is valid.

This stage gives us the first real OCR accuracy/latency numbers on the actual 720p capture
frames, and likely makes OCR cost mostly irrelevant.

### Stage 3 — scoreboard scanning (parallel with Stage 2)

**Current status (2026-12-31):** implemented and verified in Python + Rust (`cb2c9d4`,
`98bcbaf`, `d312145`, `e775739`, `4e0bd8a`): pixel detector (20/20 positives, 0 FP), Rust port
semantic parity, refined token parser + medium-default OCR scan, synthetic fixture/CLI tests,
plus parity harness. Opportunistic-only caveat remains; production engine/UI wiring not done.
Original notes below retained.

Once Stage 0 has scoreboard labels/candidates:
- Crop scoreboard ROI.
- Use existing pure scoreboard parser/CLI (`core/vision/scoreboard`) on OCR tokens first; it
  already handles headers/tabs/rows/sides/cumulative stats reasonably.
- Measure:
  - scoreboard presence detection on frames
  - roster/name extraction when visible
  - money/K/D/A field accuracy on available scoreboard frames
- Keep this opportunistic: many sessions/frames will have zero or few scoreboard captures. Do
  not block killfeed/economy work on it.

### Stage 4 — normalization, identity, dedup, evidence, economy bridge

**Current status (2026-12-31):** partial economy-side scaffolding implemented without live wiring —
ADR-010/plan 15, unified contract/baseline/coherence (`d819ae4`), causal kill evidence compiler
(`621280d`), kill evidence factors + reward fixes verified against local demo ground truth
(`ee1ec83`, `5884bd9`), and direct segmentation→evidence adapter (`7278d7d`). Unified team+player
eval harness is in progress. Existing adaptive hard-arm selection is still old live behavior; the
unified estimator/evidence factors are diagnostics/scaffolding only and not yet mutating bands or
routed in production. See `docs/plan/15-economy-estimator-unification.md` for full plan/remaining
work (scoreboard brackets, joint ensemble/mixture prior, evidence→band wiring, shadow adapter).
Original notes below retained.

Use the normalizer/evidence/economy seam already in `core/vision/{killfeed,identity,evidence,provenance}.rs` and `vision_runtime/runner.rs` rather than inventing another pipeline.

Validate against demo ground truth:
- kill detection recall/precision per session/round
- duplicate event rate
- killer/victim identity accuracy
- weapon/icon fields later (VPK icon extraction is a separate, later prerequisite)
- round association errors around round end/linger
- unknown vs survived handling
- bridge into `economy.observe` / existing economy validation harness

Keep experiments cache-driven: store per-stage outputs (ROI crops, detection results, OCR JSON)
under `eval/vision/` and re-run only downstream stages when tweaking a threshold.

### Subagent batching / constraints

Start/keep parallel subagents where independent:

1. **OCR bootstrap/path repair agent** (Track A) — only `crates/engine/scripts/ocr`/docs/eval
   OCR paths; no full engine/runtime integration.
2. **Corpus catalog/crop/tag agent** (Track B) — no OCR/network; process local captures; build
   index + ROI crops + clusters + contact sheets.
3. **Demo ground-truth agent** (Track C) — existing parser seam only; write local normalized
   event datasets.

Then sequentially/parallel:
- Stage 1 detector agent depends on Track B.
- Stage 2 OCR/name-cache agent depends on Track A + Stage 1 (and benefits from Track C names).
- Stage 3 scoreboard agent depends on Track B + Track A (OCR) but can start with existing
  committed fixtures immediately.
- Stage 4 validation agent depends on Stages 1–3 and Track C.

Give subagents strict constraints:
- every subagent brief should name the relevant ADRs (`docs/adr/EXTENSIBLE-00x-...`) so it has the why/guardrails (e.g. roles/economy, unknown states, local-only/versioning, preprocessing/trace); ask it to re-check them before finalizing
- raw captures/demos/eval outputs stay local/gitignored
- committed tests/fixtures use synthetic/redacted data
- each stage must expose a CLI/script and metrics report; no UI integration until validated
- no full-pipeline reruns for threshold tweaks; reuse cached stage outputs
- no big-bang integration into Electron/engine runtime yet
- for pixel/vision stages, render/inspect debug overlays visually as a self-check where useful

### On PP-OCRv6, small vs medium, and Cyrillic

The key correction: **a recognizer's output character list is fixed by its final layer/training.**
Editing a dictionary file cannot add Cyrillic; at most you can filter/block unwanted output
characters during decoding. To add Cyrillic you need either:
- a separate Cyrillic recognizer loaded alongside v6, with its own charset; or
- a custom trained model with a combined charset.

For our region's names (European, Japanese/Chinese weeb names, Russian/Ukrainian, l33t/ASCII
drawings/Unicode), the practical plan is:

1. **Use PP-OCRv6 medium as the preferred default tier** (tiny/small/medium remain selectable
   via config/probe). The Stage 3 scoreboard scan found medium fixed small's raw name/numeric
   OCR errors with no net regressions, at ~4.1x probe latency and ~2.6x peak RSS on the old
   laptop; keep small as the fallback if a latency budget requires it.
2. **Use name-image clustering as the primary identity mechanism**, so OCR runs mostly once
   per new visual name rather than every frame.
3. Build a real name-crop/name-string dataset from linked demo rosters + captured crops:
   - local-only names from demos, plus synthetic l33t/Unicode/Japanese/Cyrillic rows rendered
     with the game font/fallback fonts eventually
   - committed fixtures stay synthetic/redacted.
4. Once that dataset exists, test whether community Cyrillic model + v6 dual-run is needed.
   Run both on new cluster representatives only; keep both readings and candidates. Do **not**
   choose purely by confidence — Latin-lookalike output from v6 can be high-confidence for
   Cyrillic names. Use script evidence, roster/alias constraints, and unresolved/ambiguous
   states.
5. Only if dual-model/name-cache still leaves too many unknown names, then consider training a
   combined custom recognizer from v6 small + missing Cyrillic/symbols on synthetic killfeed
   rows and real names, export ONNX→MNN, and compare before/after. Not first.

Also note: existing vetted OCR checkout includes PP-OCRv5 script models (e.g. Cyrillic/Korean)
as a possible later option, but those need their own pinning/validation and are not part of the
initial baseline.

### Rust-port parity and pipeline trace instrumentation (implemented foundation; OCR runtime trace hook pending)

**Current status (2026-12-31):** implemented in committed scripts/CLIs (`4e0bd8a`, `c57ac4c`,
`3a13096`, `4a6dccb`): `rust_parity.py`, `killfeed_parity.py`, `icon_extract_parity.py`,
`killfeed_detect_parity.py`, `parity_trace.py`; Rust CLI eval seams `scoreboard-detect`,
`killfeed-detect`, `killfeed-segment`, `killfeed-stage1-2`, `killfeed-ocr-plan`, `icon-extract`,
`icon-cache-ensure`, `icon-check`. Trace bundle/replay skeleton supports scoreboard detect,
Stage 1A frame detect, combined Stage 1→2, killfeed segmentation, OCR preprocessing/planning,
cached-OCR replay and tamper checks. Pending: external OCR raw stage/runtime trace wiring,
identity/economy trace stages, full production capture integration. Original design notes below
retained.

Do **not** wait for the OCR runtime to validate Python→Rust ports. Use two levels:

1. **Per-stage Rust semantic evaluation harness on real local fixtures (implement when each port
   lands, before moving on), with Python↔Rust diffing as a diagnostic (not an oracle).** Commit
   only the harness + synthetic/redacted tests; raw frames, crops and reports stay ignored under
   `eval/vision/...`. Evaluate Rust outputs semantically against fixture labels/expected geometry/
   structured invariants (presence/rejection on known frames, box/band quality, role/icon
   semantics, uncertainty, determinism). Compare against the Python reference to investigate
   differences, but do **not** blindly match Python: the Python prototype may contain bugs, and a
   Rust difference can be a Rust bug, a Python bug, or tolerable resampling/rounding drift. Fix
   genuine Rust bugs with regression tests; if Rust is semantically better, preserve and
   document the divergence instead of regressing to match buggy Python. Record aggregate
   metrics/reports and classify differences:
   - scoreboard detector: presence/level/page/overlay exact matches, score delta, panel/band
     geometry tolerance (already checked temporarily on 460 ROI crops: 0 presence/level/page/
     overlay mismatches, max score delta 0.003; make the harness reproducible/committed rather
     than ephemeral);
   - killfeed Stage 1 prepass + Stage 2 segmentation: presence/row-band IoU/row-count, role
     boxes (killer/assister/victim separate), icon class matches/unknowns; compare Rust vs Python
     against cached real row strips/ROI crops and synthetic tests;
   - parser/identity/evidence: feed identical OCR JSON/pixel-derived fixtures to Python/Rust
     references and compare structured outputs/warnings (raw text preserved, assister ≠ killer).
   Keep pixel decoding/image resampling out of the core port or validate boundary resampling
   explicitly; real local parity is separate from committed synthetic unit tests.
2. **End-to-end stage trace/debug dump when the OCR runtime is wired (opt-in/local only).** Add a
   diagnostic/eval CLI (`--trace-dir` or equivalent) that can dump, per captured frame/row:
   source frame/ROI hash + geometry → Stage 1 presence/change/row bands → Stage 2 role boxes +
   icon matches/classes/confidence + name-strip crops → OCR preprocessed-input metadata (size,
   format, preprocessing/model/tier/backend/version/hash) → raw OCR text/confidence/candidates →
   parser/identity/evidence/economy output. Inspect it on real screenshots/ROI crops and compare
   with the Python references. Keep it opt-in/bounded and local-only (no raw real names/crops in
   git, no heavy debug serialization in normal hot path); support replay from cached OCR so
   threshold/segmentation tweaks do not rerun the model. Normal production path still processes
   frames in memory.

The first level catches port mismatches early; the second catches contract/segmentation/OCR
integration bugs that only appear when stages are wired together. Both are needed; neither
replaces the other. Existing `gegenschlag-vision` / `gegenschlag-vision-runtime` CLIs should stay
thin composition roots for these stage dumps once OCR is available.

### Open questions / follow-ups

- **Stage 2 real OCR validation (completed medium pass; follow-ups):** tracked adapter +
  recognition-only medium OCR validated on the bounded 2-session local corpus with cached raw
  OCR, role semantics, linked demo/roster metrics and Rust planner contract check. Current Rust
  contract uses the conservative ambiguity-margin rule as the only behavior and routes
  name-cache-ambiguous strips to standalone OCR fallback (no cluster assignment; raw OCR
  preserved for identity/temporal resolution); no versioned policy switch or skip-ambiguous gate.
  Remaining: multi-frame row tracker (ADR-011), identity/alias resolution over fallback OCR,
  broader corpus/language coverage (CJK/Cyrillic/stylized names), persistent-worker latency/RSS
  measurement, and full runtime integration. Historical Python prototype reports with 268/520
  ambiguous-skipped strips reflect the old policy, not the Rust target.
- **Visions runtime follow-ups:** full 227-row combined Stage 1→2 CLI parity (only local
  11-row smoke done), temporal state loop, capture/ROI resolution/scale calibration, provider
  cache-key lookup/general cache-format support; no production UI/engine wiring yet.
- **Economy unified follow-ups:** sections 1–2 landed earlier (expert mixture, `economyUnified`
  scoreboard contract/UI, diagnostics-only kill evidence). 2027-01-02 follow-up landed the
  deterministic seeded joint team+player posterior wired into live `economyUnified`, one-pass
  kill-evidence + scoreboard-bracket update (duplicate collapse, monotonic KDA/death deltas,
  conflicts, mid-round money not post-buy), sample-derived bands/posture, explicit fallback,
  `unified-economy-eval --predictor unified-mixture|unified-joint`, provisional aggregate-only
  calibration fixture/derivation, and forecast consumption of unified joint bands. Remaining:
  full-corpus/LODO validation + honest fixture refit, vision/OCR calibrated likelihood/live
  bridge, optional smoothing/joint-sample forecast propagation, rollout gates/UI validation;
  existing estimators/fixtures remain provisional (not ground truth); ADR-010/plan 15 are
  authoritative.
- **Production artifact rule:** normal live sidecar must process in memory and not create
  JSONL/debug trees; only explicit opt-in local bounded debug/eval outputs.
- **Security/provenance follow-ups before distribution:** upstream model URLs/notices, model
  conversion policy, MNN prebuilt cache/license files (see vetting report); no hidden network.
- **Corpus coverage:** current pixel corpus is 2 sessions / 460 frames at 1280×720 only and is a
  legacy downscaled capture artifact (BLOCKING GATE). Rebuild evaluation on full-resolution
  capture normalized to 1080p (next session is 1440p); colorblind modes, themes and other
  resolutions are explicitly out of scope for now. Keep demo links/ground truth local for
  semantic validation (small-corpus sanity, not universal empirical truth).
- **Optional later ideas (not first):** small learned expert/reranker/decider model after unified
  estimator + clean causal dataset; keep deterministic rules/legal candidate constraints and
  local-only/no hidden network.

## Change log for this workbook

- 2026-12-30: created after Stage 0 completion + Stage 1B sustained benchmark; Stage 1A pending.
- 2026-12-30: appended open-ended Stage 1–4 roadmap, subagent batching constraints and PP-OCRv6 /
  Cyrillic plan.
- 2026-12-31: Stage 2B real OCR validation completed on the old laptop (vetted probe/models):
  added `killfeed_ocr_adapter.py` (Stage 2 rows -> OCR contract, multi-assister vector/unknowns),
  extended `killfeed_ocr_eval.py` (Stage 2 alias path, multi-assister strips, centroid/decision
  cache persistence, 0-call `--reuse-ocr`), ran medium on 227 rows/520 strips/29 clusters
  (29 OCR calls, 0 errors, 94.4% reduction; linked demo/roster metrics and 1 impure cache
  cluster documented), and verified real probe JSON through Rust `killfeed-ocr-plan` with
  matching OCR cache key + raw-cache reuse. Local ignored report/raw cache under
  `eval/vision/killfeed-ocr/`; small tier was benchmarked only as secondary and is being dropped.
- 2026-12-31: Stage 2B contract update — removed the versioned purity-policy switch and made the
  conservative ambiguity-margin rule the single Rust default; route name-cache-ambiguous strips
  to standalone OCR fallback tasks (no cluster assignment/reuse, raw OCR/candidates preserved)
  instead of skipping OCR; added multi-frame killfeed row tracker ADR-011. Quick medium benchmark
  on the vetted laptop (old skip policy vs conservative rule on same rows/probe): impure clusters
  1->0 / mismatched linked member strips 15->0, non-ambiguous linked exact 61.5%->66.9% (CER
  0.298->0.173), OCR calls 29->30 / reduction 94.42%->94.23%, ambiguous linked strips 212->247
  (deliberately left unresolved rather than force-merged). Old Python prototype still contains
  skip-ambiguous behavior; it is prototype/reference only, not the Rust contract.
- 2026-12-31: **Capture default fixed:** OBS capture now defaults to full source resolution
  (current desktop size, e.g. 1440p; `imageWidth: null`/UI `0`) with explicit `8..=4096` scaling
  still configurable; old persisted format-0 capture configs reset to full source. BLOCKING GATE
  remains for 1080p evaluation normalization/new 1440p session before ADR-011.
- 2026-12-31: **BLOCKING GATE recorded:** existing 460-frame corpus is 1280×720 because OBS
  `GetSourceScreenshot` defaulted to `imageWidth=1280` (`DEFAULT_IMAGE_WIDTH` in
  `capture/config.rs`, UI default `1280`), downscaling source captures. New evaluation baseline
  must be full-resolution OBS capture normalized to 1080p (1440p/4K downscale, 720p upscale,
  ultrawide scale preserving aspect ratio); next capture session is 1440p. Colorblind/theme and
  other resolutions are out of scope. Do not start ADR-011 or new hillclimb stages until capture
  default + 1080p normalization + re-evaluation are done.
- 2026-12-31: major vision/OCR/economy implementation push recorded — Stage 1A Python+Rust
  verified (`24ac222`, `3a13096`), Stage 2 icon extraction/segmentation Python+Rust
  (`fb6dfa0`, `44387d6`, `4a6dccb`), Stage 2B OCR planner/harness (`dde6854`, `b1e64d3`), Stage 3
  scoreboard detector/parser/OCR scan + Rust port (`cb2c9d4`, `98bcbaf`, `d312145`, `e775739`),
  semantic parity/trace harnesses (`4e0bd8a`, `c57ac4c`, `3a13096`), ADR-010/plan 15 + unified
  economy contract/evidence/factors/adapter (`397a564`, `3bc1595`, `d819ae4`, `621280d`,
  `ee1ec83`, `5884bd9`, `7278d7d`). This replaced stale pending-stage notes and added the current
  status snapshot, local artifact map, commands and remaining-work list. Real Stage 2 OCR eval and
  economy eval harness were still running at update time.
- 2027-01-01: unified economy groundwork (ADR-010 section 1): added deterministic
expert-mixture module and wired default live estimation/foundation through it (explicit
strategy requests unchanged); added `economyUnified` scoreboard contract to snapshots from
blended team/player experts + direct/ledger observations + rules; compiled active-round
ledger kill evidence into unified diagnostics; added core/runtime targeted tests.
Validation and iteration on the unified bands/evidence posterior/UI remain separate.
- 2027-01-01: unified economy section 2 (companion scoreboard UI): shaped
`economyUnified` in snapshot normalization, added shared companion scoreboard view model
(team ordering, readable posture, money/gear/spend ranges, player rows, provisional identity,
explicit unknown slots), rendered it on the main Economy page and compact always-on-top
pop-out with matching CSS, included unified summary in live-signature refresh deduping, and
added renderer/popout tests. Still provisional bands/diagnostics-only evidence; no
calibration/evaluation run.
- 2027-01-02: unified economy joint/evidence/calibration/forecast groundwork (ADR-010 /
  plan 15): added deterministic joint ensemble with explicit unknown slots and team=sum(player)
  samples; applied compiled kill evidence once (death/save, weapon use, killer reward only,
  assister exclusion/conflict withholding); added scoreboard bracket compiler/constraints
  (correlated duplicate collapse, cumulative KDA monotonicity/death delta, confidence-scaled
  freeze-end money/equip likelihoods, mid-round money ignored, conflicts); wired live
  foundation `economyUnified` and forecasts through joint posterior; added eval predictors
  baseline/unified-mixture/unified-joint and aggregate-only calibration fixture
  `unified-band-calibration-2026.01.1` (provisional, derived from a deterministic 12-demo
  local subset with sample counts, no raw names/IDs; all older expert/calibration fixtures
  untouched). Targeted Rust/renderer/self-test validation only; full validation/LODO refit
  remains separate.
- 2027-01-02: lightweight economy semantic review harness (not a training/validation platform):
  `unified-economy-eval --review-out <dir>` writes local per-round/team/player `rounds.jsonl`
  side-by-side with demo truth (bands/deltas/coverage, identity/roster status, round context,
  evidence/conflicts/unknowns/versions, observed-vs-rule-derived end-cash basis) plus deterministic
  top-discrepancy `review.md`; `--review-top` controls detail count. Added OCR-free deterministic
  vision prepass seam (`economy_eval/vision_prepass.rs`) around existing killfeed Stage 1+2 and
  scoreboard pixel detectors with optional `ReviewEvidence.visionPrepass` slot; no OCR/models/image
  decode triggered. Existing aggregate eval/calibration outputs unchanged; model-free self-test now
  9 checks including semantic review + vision prepass helpers.
- 2027-01-02: economy review bugfixes after 30-game semantic tally (10 + 20 other top-level demos,
  `roster_kda` + `scoreboard_money_oracle`): fixed skewed weighted-sample bands excluding the mean
  point, applied coherence cap/band sanitization to joint posterior outputs, replaced uniform
  prior-band joint sampling with point-centered bounded sampling (removed massive asymmetric-band
  inflation; 10-game team preBuy MAE 5829->2875, player postBuy MAE 1259->774), and projected
  latent unknown slots/team projections back into `pre=post+spent` coherence (20-game violation
  records 4->0 while preserving exact half-start pre-buy). Bumped joint estimator version to
  `unified-economy-joint-2026.01.2`; added regression tests. Remaining observed gaps: roster_kda
  undercoverage/large late-round outliers (team pre/post coverage ~0.65-0.77), oracle
  preBuy/spent still prior-limited (~$1.1k team MAE, low coverage), team buy-tag evidence not
  updated from direct money/equip, and no real GSI/OBS/OCR archive replay yet.
- 2027-01-02: follow-up joint review bugfix after tail/coverage tally: replaced the two-piece
  uniform point-centered sampler (whose probability clamp broke the mean anchor and collapsed
  posterior p10/p90 bands) with endpoint-weighted power tails whose side probability preserves
  the prior point mean while retaining conservative envelope spread; stopped recording inferred
  prior bands as `half_start_prebuy_rule_override` conflicts (only direct observations that
  contradict the exact half-start reset are conflicts). Bumped joint version to
  `unified-economy-joint-2026.01.3`; added regression tests. 10-game rerun: coverage rose from
  team pre/post/spent/equip 0.646/0.762/0.592/0.813 to 0.743/0.848/0.689/0.912 and player
  0.758/0.837/0.699/0.918 to 0.796/0.882/0.780/0.953 with 0 coherence violations and conflicts
  215->28; 20-game rerun: 0 coherence violations, coverage team 0.781/0.882/0.724/0.912 and
  player 0.806/0.898/0.803/0.962, conflicts 421->89. Remaining gaps remain prior/calibration
  issues (residual `roster_kda` high-cash bias, oracle pre/spent bias/undercoverage, stale team
  buy-tag evidence) rather than sampler/coherence bugs.
- 2027-01-02: projected next-round scoreboard UI wired to the horizon-1 joint-sample forecast:
  companion renders `Next-round estimated scoreboard` and compact popout renders
  `Projected scoreboard` from expected forecast branches, showing per-team next cash/gear/spend/
  readiness/win probability and per-player rows (next cash/gear bands, buy outlook/tag with
  probability where available, confidence/identity), while unknown roster slots stay explicitly
  noted as included in team totals with no fabricated player rows. Shared shaping lives in
  `economy-shape-companion.js`; targeted renderer/popout tests added (37 passing).
- 2027-01-02: ADR-010 horizon-1 joint-sample forecast propagation implemented: joint posterior
  exposes weighted roster samples (`assemble_unified_posterior_with_samples` /
  `JointPosteriorSample`); `unified/forecast.rs` converts them to exact current sample estimates
  (known players only, unknown slots remain in team totals); `RuleScenarioForecaster::forecast_with_joint_samples`
  runs deterministic scenario rules per sample with bounded deterministic systematic thinning
  (`JOINT_FORECAST_SAMPLE_BUDGET = 32`), aggregates branch/expected team+player bands/tags from the
  propagated sample distributions while retaining per-sample behavior-prior intervals and expected
  interval calibration, and falls back to the band path for missing samples or horizon >1. Live
  `compute_foundation` and `forecast_subjects` wire paired side samples. Tests cover determinism,
  causal future-history invariance, team-player point coherence, dispersion, unobserved-outcome
  branches and integration; no OCR involved.
- 2027-01-02: ADR-010 multi-round joint-sample forecast propagation implemented: all supported
  horizons now propagate weighted joint-posterior samples through deterministic scenario rules
  (bounded deterministic thinning: 32 samples for horizon 1, 16 for horizon >1); each
  `horizon_steps` slice aggregates branches/expected team+player bands/tags independently, terminal
  fields mirror the final step, and calibration/outcome/behavior models remain versioned priors.
  Band-path fallback is now only for absent/incompatible samples. `JOINT_SAMPLE_FORECAST_VERSION`
  bumped to `joint-sample-forecast-2026.01.2`. Tests cover multi-round determinism, step/branch
  mirroring, team-player coherence, expected branch provenance and runtime wiring. Companion and
  compact-popout projected scoreboards now label multi-round horizons explicitly (`Round N projected
  scoreboard`, `Multi-round (horizon H)` / `RN · HH`) with renderer/popout coverage (39 tests); no
  OCR involved.
- 2027-01-02: canonical capture-resolution evaluation normalization implemented (gate
  implementation side): pure Rust plan `core/vision/resolution.rs` (`cs2-evaluation-1080p-v1`)
  and Pillow offline helper/manifest CLI `scripts/vision/frame_normalization.py`; uniform
  aspect-preserving fit into 1920x1080 with centered black padding (16:9 fills, ultrawide
  letterboxed, 4:3 pillarboxed); parity-tested plans at 720p/1080p/1440p/4K/ultrawide/4:3 and
  deterministic pixel/output tests. `corpus_catalog.py --evaluation-resolution canonical-1080p`
  normalizes frames, maps ROI boxes into canonical coordinates, records source/canonical metadata
  and legacy 720p flags; source mode remains legacy-compatible. Fresh 1440p capture validation
  still pending; ADR-011 remains gated.
- 2027-01-02: corpus-wide (44 demo: 35 PUG + 9 pro HLTV) review fixes: added explicit
  `roster_complete` observation marker so complete active-roster snapshots shrink short-handed
  rosters, prune stale historical named rows, and stop forcing 5-slot team totals (eval-only
  regimes now report 0 extra rows / 0 unknown slots; extra rows also disqualify `rosterComplete`);
  pre-clamped joint posterior bands to player/team caps and stopped copying prior-only
  `clamped_to_cap` baseline conflicts; fixed GT extractor pairing of stray null `round_end` events
  before freeze_end in HLTV demos (pro ancient round 1 winner/no-phantom fix). Bumped joint version
  to `unified-economy-joint-2026.01.4`. Full final corpus run: all 44 = 3540 records, 0 coherence
  violations, 0 conflicts, 0 extra/unknown; team pre/post/spent/equip MAE 2562/2775/2859/1893
  (PUG 2496/2695/2803/1785; pro 2826/3092/3081/2324). Retained as explicit domain/data gaps:
  pro roster_kda equipment underprediction, roster_kda high-cash carry bias, freeze-observation
  pre/spend mismatch from post-freeze purchases, and team buy tags needing inventory/armor evidence.
