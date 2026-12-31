# Vision/OCR Hillclimb Workbook

**Status:** active experiment log (ongoing; not locked architecture).
**Purpose:** keep the incremental vision/OCR hillclimbing run recoverable across agent
compactions/sessions — what was built, measured, rejected, and what comes next.

This is an **operational log**, not an ADR or schema. Architecture/edge-case reasoning lives in
[`docs/adr/README.md`](adr/README.md) (EXTENSIBLE-001..009). Keep raw demos, captures, crops,
player identifiers and eval outputs local/gitignored; only code, docs, synthetic fixtures and
aggregate metrics belong in git.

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
  1280×720 JPEG, with capture/GSI correlation metadata and match-link/demo IDs.
- Exact normalized killfeed/scoreboard ROI crops at source resolution: 460 killfeed + 460
  scoreboard PNGs (1280×720 killfeed box `871,37,409,184`; scoreboard `206,173,872,367`).
- Activity grouping: 427 groups/representatives (10 static groups covering 43 frames, 417
  activity singletons); representatives file for downstream passes.
- Scoreboard seed labels from visual contact-sheet review: 22 candidates (20 positive, 2 false
  positives): precision 0.909, recall 1.0, F1 0.952. Labels are seed annotations, not final
  truth; contact sheets remain under ignored `eval/vision/corpus/contact-sheets/`.
- Self-test: 37 deterministic synthetic checks pass.

### Track C — demo ground truth

Tools: `src/lib/visionGroundTruth.js`, `scripts/vision-demo-groundtruth.js`,
`tests/vision-groundtruth.test.js` (3 tests; synthetic parser via adapter seam).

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

## Stage 1A — killfeed pixel detector/row segmentation (in progress at last update)

Scope (delegated subagent, no OCR/network):
- Input: 460 Stage-0 killfeed ROI crops + `frames.jsonl`/`representatives.jsonl`, plus optional
  demo context; output under ignored `eval/vision/killfeed-detector/`.
- Goals: cheap presence/change score, row-band/row-candidate segmentation with fingerprints,
  row strip crops for Stage 2, visual seed labels and evaluation (presence precision/recall,
  row-count accuracy, frame reduction), deterministic `--self-test`.
- Extra self-check instruction: render debug overlays/contact sheets (presence/change/row
  bounds drawn) and visually inspect them against real crops before reporting.
- Status: awaiting completion result; record outcome/metrics here when done.

## Reusable commands

```bash
# Repo tests for OCR path/pin hygiene
node --test tests/ocr-paths.test.js

# Structure/parser tests
node --test tests/vision-groundtruth.test.js

# Corpus catalog / crops (local, no OCR)
python3 crates/engine/scripts/vision/corpus_catalog.py
python3 crates/engine/scripts/vision/corpus_catalog.py --self-test

# Demo ground truth (local, no OCR)
node scripts/vision-demo-groundtruth.js
node scripts/vision-demo-groundtruth.js --help

# OCR validation (after security gate/acceptance; models + probe must be available)
crates/engine/scripts/ocr/validate-ocr.sh --quick --with-screenshots
crates/engine/scripts/ocr/validate-ocr.sh

# Sustained OCR benchmark (run on laptop; sync corpus crops/models own paths)
python3 crates/engine/scripts/vision/ocr_sustained_bench.py \
  --counts small=40,medium=10,tiny=8 --threads 2 --min-conf 0.15 \
  --out-dir eval/vision/ocr-sustained
```

## Local artifact map (gitignored)

- `eval/gsi-captures/` — raw capture sessions/frames + manifests + GSI payloads.
- `eval/gsi-corpus/` — synthetic GSI corpus sessions generated from real demos.
- `eval/vision/corpus/` — Stage 0 indexed frames, ROI crops, groups, reps, labels, contact sheets.
- `eval/vision/ground-truth/` — normalized demo ground truth + links/availability.
- `eval/vision/killfeed-detector/` — Stage 1A outputs (pending).
- `eval/vision/ocr-sustained/` — Stage 1B benchmark summaries/raw outputs.
- `eval/ocr/` — probe validation results/cache (laptop and local; raw ignored).
- `eval/security/` — vetting report/artifacts (local ignored).
- `demos/` — local real demos (21; keep local-only, never commit).
- `prior-art/` — ignored upstream clones/models (do not commit; quarantine unvetted checkouts).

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

Current status: Stage 1A detector/segmenter subagent in progress; Stage 1B sustained OCR
benchmark done (`80a7625`, see above).

### Stage 2 — recognition-only name OCR + name-image cache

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

Use the normalizer/evidence/economy seam already in `core/vision/{killfeed,identity,evidence,provenance}.rs`
and `vision_runtime/runner.rs` rather than inventing another pipeline.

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

### Rust-port parity and pipeline trace instrumentation (planned)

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

- Finish/review Stage 1A: verify visual overlays, presence/row metrics, choose conservative
  trigger policy; keep raw crops for row strips.
- Security/provenance follow-ups before packaging/distribution (see vetting report): upstream
  source URLs/notices, model conversion policy, MNN prebuilt cache/license files.
- Revisit stage metrics with more real capture sessions once available; current pixel corpus is
  only 2 sessions/460 frames (one map half + one map segment).
- Decide when a fourth/next capture session is worth recording for resolution/HUD/name-script
  coverage; keep demo ground truth linked for validation.

## Change log for this workbook

- 2026-12-30: created after Stage 0 completion + Stage 1B sustained benchmark; Stage 1A pending.
- 2026-12-30: appended open-ended Stage 1–4 roadmap, subagent batching constraints and PP-OCRv6 /
  Cyrillic plan.
