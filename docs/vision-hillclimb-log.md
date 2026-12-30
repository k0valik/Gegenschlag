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

## Open questions / next steps after Stage 1

- Finish/review Stage 1A: verify visual overlays, presence/row metrics, choose conservative
  trigger policy; keep raw crops for row strips.
- Stage 2: icon/template + name-strip extraction on candidate rows, recognition-only PP-OCRv6
  small first (medium/tiny comparison on actual name strips), raw OCR vs player resolution,
  name-image clustering/cache to reduce OCR calls.
- Stage 3: scoreboard parsing using seed labels/candidate crops; keep opportunistic.
- Stage 4: identity/normalization/dedup/evidence/economy bridge against demo ground truth.
- Security/provenance follow-ups before packaging/distribution (see vetting report): upstream
  source URLs/notices, model conversion policy, MNN prebuilt cache/license files.
- Revisit stage metrics with more real capture sessions once available; current pixel corpus is
  only 2 sessions/460 frames (one map half + one map segment).

## Change log for this workbook

- 2026-12-30: created after Stage 0 completion + Stage 1B sustained benchmark; Stage 1A pending.
