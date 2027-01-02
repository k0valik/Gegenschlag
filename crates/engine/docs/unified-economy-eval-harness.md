# Unified economy evaluation harness

Offline fixture/evaluation tooling for the unified team+player economy estimator
(EXTENSIBLE-010, `docs/plan/15-economy-estimator-unification.md` task C).

It is intentionally **not** a production/live path: the live sidecar never
calls this module, and no report/cache/prediction file is written unless an
explicit path is passed (`--out`, `--cache-dir`, `--predictions-out`). Outputs
normally live under the gitignored `eval/` tree. Raw demos, player names/IDs,
ground truth, predictions and reports stay local and are never committed.

Agent workflow/checklist for the unified estimator + evaluation harness:
[`../../../../.pi/skills/economy-estimation-unification/SKILL.md`](../../../../.pi/skills/economy-estimation-unification/SKILL.md).

> **Epistemic status:** current ground truth, expert models, fixtures and
> metrics are provisional sanity/regression signals, not accuracy truth. The
> harness reports sample sizes/slices and exposes logical coherence checks; do
> not overfit to the small local corpus.

## Module map

Pure core under `crates/engine/src/economy_eval/` (exported as
`gegenschlag_engine::economy_eval`):

| File                | Responsibility                                                                                                                                                                                                                                                    |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `corpus.rs`         | Local demo/GT discovery, deterministic demo selection (`--demos`, `--limit`), demo fingerprinting (size/mtime/optional SHA-256), cache index keyed by fingerprint + extractor/observable versions, and batched missing-GT extraction via the existing JS builder. |
| `model.rs`          | Ground-truth fixture schema (compatible with `validate-economy-corpus.js` and legacy enemy-economy GT caches), causal observation-frame builder, evidence regimes (`public`, `roster`, `roster_kda`, `killfeed`, `killfeed_kda`, `*_oracle`).                     |
| `predictions.rs`    | Unified prediction record schema, baseline runner (existing registered expert → unified assembler), truth/prediction → metric event preparation, coherence/impossibility checks.                                                                                  |
| `metrics.rs`        | Additive accumulators/summaries: numeric bands, classification/calibration, coverage, coherence, slices. Supports additive subtraction for leave-one-out folds.                                                                                                   |
| `harness.rs`        | Streaming orchestration by demo (bounded memory), overall + slice accumulators, leave-out folds, baseline comparison, report assembly.                                                                                                                            |
| `report.rs`         | Deterministic JSON report, CSV metrics/classes, human summary writers.                                                                                                                                                                                            |
| `review.rs`         | Compact per-round team/player semantic review records (`rounds.jsonl`) and deterministic discrepancy-ranked review pack (`review.md`), side-by-side with demo truth and evidence/provenance summaries.                                                            |
| `vision_prepass.rs` | OCR-free deterministic vision seam around existing killfeed Stage 1/2 and scoreboard detector cores; compact prepass summary types reserved for future OBS/OCR lanes (no OCR/model/image decode/IO in the helper).                                                |
| `self_test.rs`      | Synthetic/redacted self-tests (`--self-test`) requiring no raw data.                                                                                                                                                                                              |

Thin CLI: `crates/engine/src/bin/unified_economy_eval.rs` (binary
`unified-economy-eval`). Cache-aware extraction wrapper:
`crates/engine/scripts/economy-eval/extract_ground_truth_cli.mjs` (reuses
`extractDemoGroundTruth` exported from `scripts/validate-economy-corpus.js`).

## Commands

```sh
# Pure synthetic/redacted self-test (no raw data, no writes unless --out)
./target/debug/unified-economy-eval --self-test

# Read-only discovery/plan or validation
./target/debug/unified-economy-eval --dry-run --limit 5
./target/debug/unified-economy-eval --validate

# Evaluate current local ground-truth cache (explicit ignored output dir)
./target/debug/unified-economy-eval \
  --out eval/unified-economy-eval/full \
  --evidence-regimes roster_kda,killfeed,scoreboard_money_oracle \
  --leave-out map \
  --predictions-out eval/unified-economy-eval/full/predictions.jsonl

# Extract only selected missing demos into an explicit/cached GT dir
./target/debug/unified-economy-eval \
  --ground-truth-dir eval/economy-eval-cache/ground-truth \
  --demos match730_... \
  --out eval/unified-economy-eval/run \
  --extract-missing

# Evaluate external/shadow unified predictions without rerunning experts
./target/debug/unified-economy-eval \
  --out eval/unified-economy-eval/external \
  --predictions eval/unified-economy-eval/full/predictions.jsonl

# Local semantic review pack for one/few matches (estimates side-by-side demo truth)
./target/debug/unified-economy-eval \
  --ground-truth-dir eval/gsi-analysis/full/ground-truth \
  --demos match730_... --limit 1 \
  --predictor unified-joint --evidence-regimes roster_kda,scoreboard_money_oracle \
  --out eval/unified-economy-eval/review-run \
  --review-out eval/unified-economy-eval/review-run/review \
  --review-top 25

# Baseline comparison (compare two prediction streams on the same corpus)
./target/debug/unified-economy-eval \
  --out eval/unified-economy-eval/compare \
  --predictions <primary.jsonl> --baseline-predictions <baseline.jsonl>
```

Targeted tests:

```sh
cargo test --locked -p gegenschlag-engine --lib economy_eval
./target/debug/unified-economy-eval --self-test
```

Flags (see `--help` for the full list): `--demos-dir`, `--ground-truth-dir`,
`--corpus-index`, `--observables` (legacy JSONL detection), `--demos`,
`--limit`, `--evidence-regimes` (or `all`), `--expert`, `--particles`,
`--roster-size`, `--leave-out demo|map|session`, `--cache-dir`, `--no-cache`,
`--refresh-cache`, `--hash-demos`, `--extract-missing`, `--dry-run`,
`--validate`, `--predictions`, `--predictions-out`, `--baseline-predictions`,
`--review-out`, `--review-top`, `--calibration-out`, `--out`, `--json`, `--quiet`.
`--out` or `--review-out` satisfies the explicit-output requirement; both are
still optional in read-only `--dry-run`/`--validate`/`--self-test` modes.

## Data inputs and cache

Default ground-truth search order (under the repo root):

1. `eval/economy-eval-cache/ground-truth`
2. `eval/gsi-analysis/final/ground-truth` (present local cache)
3. `eval/enemy-economy/ground-truth`
4. `eval/economy-foundation/ground-truth`

If no `*.dem` files exist in the demos dir, cached GT fixtures are used
directly. When demo files exist, deterministic selection sorts by slug, applies
`--demos` substring filters (`demo`/slug/map) and `--limit`, then validates GT
against the source fingerprint.

Cache index (`<cache-dir>/cache-index.json`, default `<out>/cache`):

- Schema `economy-eval-cache-index-v1`, keyed by demo slug.
- Entry stores source fingerprint (`size` + `mtimeMs`, optional `sha256` when
  `--hash-demos` is passed), GT file name/size/mtime/SHA-256, map/session,
  round/player counts, extractor version (`economy-groundtruth-extractor-v1`)
  and observable derivation version (`economy-eval-causal-observables-2025.12.1`).
- A GT fixture is reused when its existing `index.json` metadata
  (`sourceSize`/`sourceMtimeMs`/optional `extractorVersion`) matches the local
  demo and the GT file exists, or when our cache-index entry matches and the GT
  file size matches. `--refresh-cache` ignores the cache index and rebuilds it;
  `--extract-missing` batches missing/stale demos through the Node wrapper in
  one process and then re-validates.
- Existing local GT caches remain authoritative fixtures where fingerprints
  match. Legacy `eval/enemy-economy/observables.jsonl` (or explicit
  `--observables`) is detected/reported in `inputs.legacyObservables`; the
  current harness derives equivalent causal frames directly from the cached GT
  (public/roster/KDA/kills/outcome/direct-oracle) so it runs on the current
  corpus without requiring that older file to exist. Adding a legacy-observable
  adapter is a natural extension point (see below).

## Causal observation regimes

Frames are built per `(demo, round, side, regime)` and per round have:

- `freeze`: strictly causal freeze-end frame — public context (map, score,
  loss streaks, half/OT, start money, POV perspective), roster identities
  (if regime), KDA-before snapshot (if regime), optional freeze-end money/equip
  rows only in `*_oracle` regimes. **No current-round kills/outcome/bomb events.**
- `completed`: clone of `freeze` plus round outcome/bomb events and (only when
  the regime includes killfeed history) kill observations. History passed to the
  estimator contains only completed frames from rounds `< current`.

Built-in regimes:

| Regime                             | Observable inputs                                                   | Notes                                                          |
| ---------------------------------- | ------------------------------------------------------------------- | -------------------------------------------------------------- |
| `public`                           | Public context only                                                 | No roster names/player rows → explicit unknown slots.          |
| `roster`                           | Public + roster identities                                          | Player rows exist, no KDA/money.                               |
| `roster_kda`                       | Public + roster + cumulative scoreboard KDA before round            | Default regime.                                                |
| `killfeed`                         | Public + roster + prior-round killfeed/outcomes in history          | No current-round kills in freeze.                              |
| `killfeed_kda`                     | Roster + KDA + killfeed history                                     |                                                                |
| `scoreboard_money_oracle`          | Roster + KDA + all-player freeze-end money/equip rows from truth    | **Evaluation-only oracle-like**, flagged `oracleRegime: true`. |
| `local_gsi_oracle`                 | Roster + KDA + POV player's freeze-end post-buy/equip as direct GSI | **Evaluation-only oracle-like**; only own side has direct row. |
| `killfeed_scoreboard_money_oracle` | Combined oracle + killfeed history                                  | Evaluation-only.                                               |

POV is resolved deterministically per demo from the synthetic corpus index
`localSteamId` when available, else lexicographically first identity. Slice
`povRelation` is `own`/`enemy` (or `neutral` if no POV) relative to the side
being evaluated. Oracle labels are never used as live defaults.

## Prediction record schema

One JSONL line per `(demo, round, side, regime)`:

```json
{
  "schema": "unified-economy-eval-prediction-v1",
  "demo": "<demo filename>",
  "demoSlug": "<slug>",
  "map": "de_dust2",
  "session": "synthetic-<slug>",
  "round": 1,
  "side": "CT",
  "phase": "freeze_end",
  "evidenceRegime": "roster_kda",
  "predictor": "unified-baseline:generic-rules",
  "expert": "generic-rules",
  "oracleRegime": false,
  "povRelation": "own",
  "unified": {/* full UnifiedEconomyEstimate contract */}
}
```

External/shadow adapters can emit this wrapper around the existing
`UnifiedEconomyEstimate` contract and be evaluated with `--predictions` without
running any expert. Minimal required fields: `demo` or `demoSlug`, `round`,
`side`, `unified` (with `team`/`players`/`posture`/`tags`/`coverage`/
`diagnostics`). Defaults fill phase, map/session and predictor from GT/cache
metadata.

## Semantic review pack (`--review-out <dir>`)

This is a lightweight inspection harness for a narrow local corpus, not a
training/validation platform. With an explicit `--review-out` directory the
harness streams:

- `rounds.jsonl` (`schema: unified-economy-review-v1`): one record per
  `(demo, round, side, evidence regime)` containing the consolidated team +
  player estimate side-by-side with demo truth: numeric bands/truth/deltas/
  band coverage, normalized buy tags and rule-derived posture references,
  identity/roster status (`matched`/`missing`/`unresolved`/`extra`/
  `duplicate`), explicit unknown slots, round context (score/winner/bomb/
  half-start), and compact evidence/provenance/diagnostics (sources,
  observation counts, direct facts, constraints, conflicts, unknowns,
  assumptions, versions).
- `review.md`: deterministic per-demo summary table plus the top
  `--review-top <n>` (default 25; `0` = all) discrepancy records ordered by a
  heuristic severity score (sums of absolute errors, band misses, missing/
  extra/unresolved rows, tag/posture mismatches). Severity is only for
  inspection ordering, not an accuracy metric or calibrated score.

Notes:

- Outputs are local-only and explicit-path only; they may contain player
  names/IDs and demo truth and must stay under gitignored `eval/`.
- `roundEndCash` truth records retain their basis: `observed` when
  `endCashObserved` exists, otherwise `rule_derived`; optional truth-only
  fields such as `roundEndCash`/`nextPreBuyMoney` are shown in the review but
  are not flagged as missing predictions unless a core/expected metric is
  missing.
- This pack intentionally has no aggregate accuracy gates, LODO fitting or
  calibration refit; use the existing report/CSV outputs for sanity metrics.
  The current calibration fixture remains provisional.
- **OCR/vision folding:** the review record evidence section already carries
  `sources`, `observations` (ingested/accepted/rejected/duplicates/kills/
  scoreboard/direct rows), conflicts, constraints and unknowns, so future GSI/
  OBS/OCR observations flowing through the same evidence/ledger path appear here
  without a new review format. `ReviewEvidence.visionPrepass` is an optional
  reserved slot for compact OCR-free deterministic prepass summaries
  (`vision_prepass.rs`): callers can exercise `killfeed_prepass` (Stage 1
  detector + Stage 2 segmentation) and `scoreboard_prepass` (scoreboard pixel
  detector) on validated raw RGB/gray buffers without running OCR or loading
  models, then attach the summary programmatically (or via a small future
  capture adapter). The pure helper does no image decoding, model loading,
  network or filesystem I/O; actual OCR parsing is not triggered by this
  harness. The existing model-free `gegenschlag-vision` CLI commands
  (`killfeed-detect`, `killfeed-stage1-2`, `killfeed-segment`,
  `scoreboard-detect`) remain available for deeper stage diagnostics.

## Report schema and metrics

`--out <dir>` writes deterministically (no timestamps/wall-clock values in
report files; repeated runs on identical inputs are byte-identical):

- `report.json` (`schema: unified-economy-eval-report-v1`)
- `summary.txt` (human summary)
- `metrics.csv` (flat numeric rows: overall + every slice)
- `classes.csv` (flat classification rows: overall + every slice)

Top-level report sections: `selection`, `versions`, `inputs`, `cache`,
`coverage`, `metrics` (`team`/`player`), `coherence`, `slices`, optional
`leaveOut`, optional `comparison`, optional `selfTest`.

### Numeric band metrics (`team`/`player`, per metric keyed `preBuyMoney`,

`postBuyMoney`, `spent`, `equipValue`, plus any extra truth-mappable metric)

Per slice and metric: `n`, `pointCount`, `pointMissing`, `pointAvailableRate`,
`bandCount`, `bandMissing`, `bandAvailableRate`, `invalidBand`, `mae`, `rmse`,
`bias` (prediction − truth), `medianAbsError`, `within` (`250/500/1000/2000`),
`intervalCoverage`, `meanIntervalWidth`, `nominalCoverageMean`,
`bandPointInsideRate`, `bandMidpointMae`, `intervalScoreMean` (proper interval
score using declared nominal coverage or 0.80), `calibrationByNominal`
(coverage/width per declared nominal bin), `quantileCoverage` (e.g. `p10_p90`
when quantiles are present), and `numericByActualTag` (overall only) breakdown
by ground-truth structural tag. Missing predictions are counted in `n` and
`pointMissing`/`bandMissing`, not scored as zero.

### Classification/calibration (`buyTag` and `posture`)

Truth structural tags come from GT `structureTag`/`actualTag`. Truth posture
is a **rule-derived reference** from true pre-buy cash using the same
`CapabilityThresholds`/price table as the baseline policy (`could_buy` ≥ half
template, `has_to_force` ≥ force template, else `cannot_buy`); it is a
provisional reference, not empirical ground truth.

Per slice/scope/kind: `n`, `evaluated`, `missing`, `missingRate`, `accuracy`,
`macroF1` (classes with truth support; missing predictions count as false
negatives), `brier`, `logLoss` (clip `1e-6`), `distScored`, `abstainRate`,
`unknownPredRate`, `selectiveN`, `selectiveAccuracy` (non-abstained),
`ece`, `confusion` (truth → predicted), `perClass` (support/predicted/tp/fp/fn/
precision/recall/f1), and 10 `calibrationBins` (mean confidence vs accuracy).

### Coverage and coherence/impossibility

- `coverage`: team-side records; player truth rows matched/missing;
  predicted unresolved/extra/duplicate rows; identity match/missing rates;
  unknown-slot totals + histogram; complete/partial roster record counts;
  conflicts/unknowns counts and rates; team/player posture abstain counts/rates.
  Truth players without matched predicted rows are counted missing and scored
  as missing (never as zero or a fake named row).
- `coherence`: violation record rate and counts by stable kind
  (`negative_bound`, `inverted_band`, `point_outside_band`, `cap_exceeded`,
  `non_finite`, `spent_exceeds_pre`, `post_exceeds_pre`,
  `pre_post_spent_mismatch`, `duplicate_player_rows`,
  `team_player_point_mismatch`, `team_player_band_disjoint`,
  `partial_roster_band_impossible`, `duplicate_record_key`).
  - Caps come from `RuleTable.money_cap` (player scale 1, team scale roster).
  - Point invariants use `$1.0` tolerance (`COHERENCE_POINT_TOLERANCE`).
  - Additive team↔player checks for every additive metric present on team:
    complete roster → point equality and band overlap; partial roster →
    only rule-impossible known-sum lower bound (`sumLow > teamHigh`), never
    naive subtraction/zeroing. Per-metric check counts are reported.
  - Duplicate predicted rows matching the same truth player are reported;
    duplicate prediction record keys are counted globally.
- Exact fractional mean-field pre-buy vs rounded oracle rows can produce
  `post_exceeds_pre`/`pre_post_spent_mismatch` around $1–2; this is surfaced
  rather than hidden by loosening the tolerance.

### Slices and leave-one-out hooks

Record-level slices: `side`, `evidenceRegime`, `map`, `session`,
`roundBucket` (`pistol`/`early`/`mid`/`late`/`ot`), `rosterCompleteness`
(`complete`/`partial`), `povRelation` (`own`/`enemy`/`neutral`), `demo`.
Each slice entry has the same shape as overall (`coverage`, `team`, `player`,
`coherence`).

`--leave-out demo|map|session` produces `leaveOut.folds` keyed by held-out
group using exact additive subtraction `overall - group`. Non-additive medians
are omitted/null on folds and duplicate keys are global-only; this is the hook
for later offline mixture-weight/calibration fitting (agent F) without
re-scoring raw predictions.

### Baseline comparison hook

`--baseline-predictions <file>` evaluates a second prediction stream on the
same ground truth, reports its overall `baseline` slice plus record-key overlap,
and computes metric deltas (`primary - baseline`) for core numeric MAE/bias/
coverage, buy-tag accuracy/Brier/ECE, and posture accuracy/Brier/ECE. Existing
experts can be selected individually with `--expert <id>` (registered ids
include `generic-rules`, `enemy-economy-particle`, `enemy-economy-intervals`,
`static-prior`); expensive particle runs are opt-in, not required.

## Extensibility

- **New metric**: add an accumulator/field in `metrics.rs` (`NumericAcc`,
  `ClassAcc`, `CoverageAcc`, `CoherenceAcc`, `MetricsAcc::summarize`) and, if
  needed, an event field in `RecordEvents`; slices/leave-out/comparison pick it
  up through `SliceReport`.
- **New truth metric**: extend `player_truth_metric`/`team_truth_metric` in
  `predictions.rs`; any prediction metric key present in the unified estimate
  is evaluated automatically when truth is mappable.
- **New evidence regime**: extend `RegimeSpec`, `parse_regime` and
  `build_round_frames` in `model.rs` (all regimes share the causal
  freeze/completed split; keep oracle-like regimes explicitly named/marked).
- **New observable source** (e.g. legacy `observables.jsonl`, real
  segmentation/evidence adapter): produce the same `RoundFrames`-equivalent
  causal observations or a `UnifiedEconomyEstimate` prediction record and feed
  them into `prepare_record_events`/`MetricsAcc`; no metric code changes needed.
- **New slice dimension**: add to `slice_dimensions()` and `slice_keys()` in
  `harness.rs`; accumulators update automatically.
- **New expert**: register it in the strategy registry; `--expert <id>` runs it
  through `BaselineRunner` and the unified assembler.
- **Evidence factors**: the unified assembler accepts an optional
  `EvidenceView` via `assemble_unified_baseline_with_evidence`. The current
  harness evaluates freeze-end predictions, where current-round kills/outcome
  are not yet causal, so it intentionally does not attach same-round kill
  evidence to freeze predictions; a future evidence-factor evaluation/ablation
  slice can call that assembler path with a causally-compiled view.

## Scaling / caching notes

- Ground truth is loaded one demo at a time; predictions JSONL is streamed
  line-by-line on input and streamed out only when requested. Memory is bounded
  by one GT doc + its frames + accumulators, not corpus size.
- Current local corpus (18 demos in `eval/gsi-analysis/final/ground-truth`,
  361 rounds): baseline run with 3 regimes (`roster_kda`, `killfeed`,
  `scoreboard_money_oracle`) evaluated 2,166 team-side records / 10,827 player
  truth rows in ~5–7s in a debug build; external re-evaluation of the 28 MB
  predictions JSONL took ~2–3s. Discovery/validation of 18 cached fixtures is
  sub-second; second run with cache reuse invokes 0 extractions.
- Scaling estimate to ~200 demos: GT discovery/validation is linear
  (~40 MB of GT JSON for 200 demos at current size); metric accumulation is
  linear and small; baseline expert cost is dominated by `RuleBaselineEstimator`
  replaying history per request (O(rounds²) per demo/side/regime), so expect
  roughly ~1 minute per regime for 200 demos in debug (fewer seconds per
  regime with one regime or release build). Cached predictions/JSONL can be
  re-evaluated without replaying experts, and cache index reuse skips
  extraction entirely on subsequent runs.

## Known limitations / findings

- Existing experts/ground truth/fixtures remain provisional; metrics are
  sanity/regression signals, not accuracy truth, and slices report `n`.
- Current baseline coherence audit surfaced two concrete artifacts in the
  existing `RuleBaselineEstimator` path: (a) when a team's roster shrinks, a
  leftover sim slot can keep a prior identity and produce duplicate player IDs
  in the unified rows (reported as `duplicate_player_rows`); (b) fractional
  mean-field pre-buy estimates can sit ~$1–2 away from observed/rounded
  post+spent with `scoreboard_money_oracle` (reported as
  `post_exceeds_pre`/`pre_post_spent_mismatch`). These are recorded as
  findings, not hidden or patched in the baseline.
- Legacy `observables.jsonl` is detected/reported but the harness currently
  derives causal observations from the cached GT documents; a dedicated
  legacy-observable adapter is a follow-up extension point.
- Leave-one-out folds use additive subtraction, so median absolute error is
  unavailable on folds; group/demo/map/session slice reports carry full
  metrics (including medians) for direct inspection.
- No truth calibration fixture is written by this harness; future agents can
  fit versioned aggregate-only weights/calibration using cached prediction
  JSONL + LODO hooks.
