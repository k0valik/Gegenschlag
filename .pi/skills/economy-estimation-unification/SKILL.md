---
name: economy-estimation-unification
description: >-
  Work on Gegenschlag's unified team+player economy estimator (ADR-010 / plan 15):
  expert mixture, deterministic joint posterior, causal kill/scoreboard evidence,
  scoreboard/band/posture contract, forecast integration, and the local semantic
  review/evaluation harness. Use when changing economy estimation/evidence/calibration/
  eval/review code, interpreting semantic review output, or folding GSI/OBS/OCR
  observations into the economy evidence path.
---

# Economy estimation unification & evaluation

## North star / epistemic boundary

The local corpus is **narrow** (tens of demos, small player/round count, partial real GSI/OBS
links). Do **not** treat it as a training dataset or claim calibrated empirical accuracy. Use it
for **semantic comparison, sanity checks, invariants and regression detection**:

- deterministic rules/ledger/accounting remain authoritative for rule facts;
- existing estimators/calibrations are provisional priors/experts — retain them, do not silently
  remove registrations or fixtures;
- the unified joint posterior is deterministic and explainable, not learned/adaptive by default;
- calibrations/fixtures are provisional unless a separate, explicitly requested validation/LODO
  task proves otherwise; do not overfit small subsets or present a fixture as truth.

When asked for a feature or bugfix, prefer the smallest targeted slice + tests. Avoid building a
rigorous validation/training platform unless explicitly requested.

## Read first

- `AGENTS.md` (hard rules, artifact/privacy/security constraints, repo conventions)
- `docs/adr/EXTENSIBLE-010-unified-player-and-team-economy-estimation.md`
- `docs/plan/15-economy-estimator-unification.md` (architecture, slices, follow-ups)
- `crates/engine/docs/protocol.md` (`economy.estimate`, `economyUnified`, forecast)
- `crates/engine/docs/unified-economy-eval-harness.md` (offline harness + semantic review pack)
- `docs/vision-hillclimb-log.md` and `GGSC_TODO.md` (current status / durable follow-ups)
- For evidence/killfeed/scoreboard semantics: EXTENSIBLE ADRs 001/003/005/006/007/009/010 and
  `crates/engine/docs/vision-runtime-integration.md`.

## Landed architecture map

### Unified core (`crates/engine/src/core/economy_estimation/unified/`)

- `contract.rs`: `UnifiedEconomyEstimate`, team/player rows, posture bands, coverage,
  conflicts/constraints, diagnostics, versions; `UNIFIED_CONTRACT_VERSION`.
- `assembler.rs`: deterministic baseline assembler/fallback; rules/direct facts/unknown slots.
- `band.rs`: band derivation, capability/posture policy, sample-derived posture helpers.
- `coherence.rs`: team↔player constraints, additive metrics, caps, sanity checks.
- `ensemble.rs`: deterministic context-weighted expert mixture (`unified-mixture`); retains all
  registered estimators and explicit-strategy bypass.
- `evidence.rs` / `evidence_factors.rs`: causal observation compiler, kill evidence factors
  (victim death/personal-save, weapon use, killer reward, assister exclusion, conflict/unknown).
- `calibration.rs`: unified band calibration policy (`UNIFIED_BAND_CALIBRATION_VERSION`,
  currently provisional).
- `segmentation_adapter.rs`: pure killfeed-segmentation rows → observation/evidence bridge.
- `joint/` (`constraints.rs`, `tests.rs`, `mod.rs`): deterministic seeded joint team+player
  posterior (`UNIFIED_JOINT_VERSION`), scoreboard bracket compiler/constraints, evidence once,
  hard projections, sample-derived bands/posture/unknown residuals, baseline fallback; public
  weighted roster samples via `assemble_unified_posterior_with_samples` (`JointPosteriorSample`).
- `forecast.rs`: converts joint samples into per-sample team/player point estimates
  (`build_joint_forecast_samples`); paired opposing-side samples stay index-paired for outcome
  context; unknown slots remain in team totals while player rows cover known/referenced slots.

### Live/offline integrations

- `crates/engine/src/economy_runtime.rs`: builds causal replay frames, ingests observation
  batches/ledger, computes `economyUnified`, feeds future forecasts/feedback. Default foundation
  estimates use the expert mixture/joint posterior; explicit strategy requests bypass.
- `crates/engine/src/protocol.rs` / `src/renderer/economy-shape-*.js` / `economy-live-*.js` /
  `economy-popout.*`: protocol + main/pop-out scoreboard UI consuming `economyUnified` provisional
  bands, confidence, unknown slots, unresolved identity rows, plus projected next-round scoreboard
  cards from forecast expected branches (`shapeForecastScoreboard`: per-player next cash/gear/
  buy-outlook/confidence + team forecast summaries; unknown forecast slots stay explicit in team
  totals). UI must not show ranges as exact balances or dump diagnostics in the compact pop-out.
- Forecast consumers (foundation/economy forecast paths) use unified joint team/player bands while
  keeping rules/outcome/interval models as versioned priors. Horizon-1 forecasts propagate weighted
  joint samples through deterministic scenario rules (`forecast_with_joint_samples`) with bounded
  deterministic systematic thinning (`JOINT_FORECAST_SAMPLE_BUDGET`); branch/expected team+player
  bands come from the same propagated sample set. Horizon >1 keeps the band-based path.

### Offline eval/review (`crates/engine/src/economy_eval/`)

- `model.rs`: GT fixture schema, causal freeze/completed observation frames, evidence regimes
  (`public`, `roster`, `roster_kda`, `killfeed`, `killfeed_kda`, `*_oracle`). Oracle regimes are
  evaluation-only and flagged.
- `predictions.rs`: prediction record schema (`unified-economy-eval-prediction-v1`),
  `BaselineRunner` with `--predictor baseline|unified-mixture|unified-joint`, event prep.
- `metrics.rs` / `report.rs`: additive metrics, slices, leave-out, comparison, JSON/CSV/summary.
- `calibration.rs`: aggregate-only calibration fixture derivation (`--calibration-out`).
- `review.rs`: **local semantic review harness** (`--review-out`): streams `rounds.jsonl`
  (`unified-economy-review-v1`) + deterministic `review.md`.
- `vision_prepass.rs`: **OCR-free deterministic vision seam** around killfeed Stage 1+2 and
  scoreboard pixel detector; compact `VisionPrepassSummary`; no OCR/models/image decode/IO.
- `self_test.rs`: synthetic/redacted `--self-test` (9 checks currently including semantic review
  and vision prepass helpers).
- CLI: `crates/engine/src/bin/unified_economy_eval.rs` (`unified-economy-eval`).
- Future OCR/OBS fold-in: `crates/engine/src/core/vision/killfeed_detector.rs`,
  `killfeed_segment.rs`, `killfeed_pipeline.rs`, `scoreboard_detector.rs`, `scoreboard.rs`,
  `vision_runtime/*`, `economy.observe`/`ObservationLedger`.

## Non-negotiable invariants

- **Determinism:** same inputs → byte-identical predictions/estimates (seeded joint samples,
  deterministic ordering/tie-breaks). Re-run twice in tests where relevant.
- **Joint coherence:** team additive metrics derive from the same joint sample slots as players
  (known + explicit latent unknown slots) — never an independent team estimate or naïve
  subtraction/fake named unknown row. Exact team priors/rules are hard constraints/projections,
  not narrow-Gaussian importance weights (that caused collapsed quantiles).
- **Direct facts win:** GSI/manual direct observations are preserved verbatim, not averaged with
  priors. Conflicts/unknowns are recorded, not silently overwritten.
- **Evidence applied once, causally:** do not average already-evidence-updated experts or apply
  same-round/OCR evidence twice. Future/current-round outcome or late recognition time must not
  leak into an earlier freeze decision. Scoreboard brackets collapse semantic duplicates across
  timestamps; freeze-end money/equip only (mid-round money is not post-buy fact); cumulative
  KDA/death deltas are monotonic constraints.
- **Kill semantics:** victim death only constrains personal save; weapon-at-kill is use evidence
  only; only resolved killer receives kill-reward effect; assisters never get reward; death does
  not zero team equipment; ambiguous/unresolved rewards remain unknown/conflict-withheld.
- **Roster/unknowns:** unresolved identities and unknown slots stay explicit; missing truth/
  observations/rows are scored/marked missing, never zero. Partial rosters do not use naive
  subtraction.
- **Retain estimators/calibrations:** changing default selection/mixture behavior is allowed;
  deleting or disabling existing strategies/fixtures/calibrations is not (unless explicitly
  requested and planned). Explicit `strategy` requests still bypass the mixture.
- **Truth caveats:** team GT totals may be sums of player truth (not independent proof);
  `actualTag`/posture references are rule-derived, not observed intent; `roundEndCash` truth can be
  `observed` (`endCashObserved`) or `rule_derived` (`endCash`) — keep them distinct in review;
  drops/recoveries have a GT coverage gap in current demos.

## Evaluation & semantic review workflow

This is intentionally lightweight: inspect per-round/team/player estimates side-by-side with
demo truth for gaps/bugs/omissions; do not build training/LODO gates by default.

```sh
# Targeted lib/unit tests
cargo test --locked -p gegenschlag-engine --lib economy_eval
cargo test --locked -p gegenschlag-engine --lib core::economy_estimation::unified

# Pure self-test (no raw data)
cargo run --locked -p gegenschlag-engine --bin unified-economy-eval -- --self-test

# Local semantic review pack (explicit local output under ignored eval/, or /tmp)
./target/debug/unified-economy-eval \
  --ground-truth-dir eval/gsi-analysis/full/ground-truth \
  --demos match730_... --limit 1 \
  --predictor unified-joint \
  --evidence-regimes roster_kda,scoreboard_money_oracle \
  --review-out eval/unified-economy-eval/review-run \
  --review-top 25
```

- `--review-out <dir>` writes `rounds.jsonl` + `review.md`. `--out` is optional when only review
  output is wanted; `--review-top <n>` controls detailed markdown records (`0` = all, default 25).
- Review records contain consolidated team/player predicted bands, truth values+basis,
  deltas/band coverage, identity status (`matched`/`missing`/`unresolved`/`extra`/`duplicate`),
  unknown slots, round context, and compact evidence counts/conflicts/unknowns/versions.
- `review.md` ranks records by a **heuristic severity score only for inspection ordering** — never
  cite it as an accuracy metric. Read the top discrepancies and compare numbers/context/inventory/
  tags/evidence notes to find estimation bugs, unmodeled mechanics, bad evidence, or acceptable
  prior misses.
- Optional training/LODO/calibration derivation (`--calibration-out`) exists but is not the default
  workflow; fixture remains provisional. Do not refit/tune weights on tiny subsets unless asked.
- External/shadow predictions can be fed with `--predictions <jsonl>` and reviewed the same way.
- Existing aggregate report/summary/metrics/classes CSVs remain deterministic; don't replace them.

### Interpreting review output / known noise

- `roundEndCash`/`nextPreBuyMoney` are truth-only at freeze-end; they are shown but not flagged
  missing unless a core/expected metric is missing. `roundEndCash` basis shows `observed` vs
  `rule_derived`.
- Freeze-end eval frames deliberately do not contain current-round kills/outcomes, so eval joint
  mode does not exercise same-round kill evidence; history/real replay lanes are separate.
- Existing review harness evaluates demo-derived regimes; real archived GSI/OBS/OCR ingestion into
  the same causal replay is follow-up. Do not claim real-source accuracy from synthetic/oracle
  regimes.
- `player_estimates: &[]` in `BaselineRunner` is intentional: the team estimate carries player
  rows consumed by the joint assembler.

## OCR / vision fold-in contract (leave space, don't trigger OCR)

- OCR/vision is an **evidence producer**, never a direct mutation of deterministic ledger/rules or
  estimator hard facts. Future observations must flow through the same causal observation/ledger/
  evidence compiler path used by live estimation and the semantic review evidence section.
- Keep raw OCR/extraction, filtered observations and ingested observations distinguishable;
  preserve capture time (not OCR completion time), frame id, round/moment, correlation quality,
  model/version/confidence, identity candidates/unresolved state.
- Normalize phase labels at adapter boundary (e.g. real `freezetime` → `freeze_end`) while keeping
  raw label in provenance; do not silently ignore real labels.
- Deterministic prepass seam exists in `economy_eval/vision_prepass.rs`:
  - `killfeed_prepass` runs existing Stage 1 detection + Stage 2 segmentation (roles separately,
    optional icon templates, empty templates allowed) without OCR.
  - `scoreboard_prepass` runs existing scoreboard pixel presence/layout detector without OCR.
  - `combine_prepass` wraps them with explicit no-OCR note.
  - Attach programmatically to `ReviewEvidence.visionPrepass` via
    `build_round_review_with_vision_prepass`; no OCR parsing/model loading/image decoding/network
    is triggered by the harness.
- Existing model-free `gegenschlag-vision` CLI stage commands (`killfeed-detect`,
  `killfeed-stage1-2`, `killfeed-segment`, `scoreboard-detect`, etc.) remain for deeper offline
  stage diagnostics; `gegenschlag-vision-runtime` model runs are separately security-gated and
  must not be auto-launched.
- Real captured archives live under gitignored `eval/gsi-captures/` + `demos/`; use
  `.pi/skills/save-match-captures/SKILL.md` for saving/correlating new captures. Never feed trimmed
  menu/loading/post-gameover screenshots into economy/vision; never commit raw names/IDs/artifacts.
- Timing quality (`outside_tolerance`/stale/boundary-ambiguous) should be an evaluation slice, not
  a blanket exclusion when wiring real sources.

## Classic pitfalls / regression focus

- Exact team total with narrow Gaussian weighting → importance degeneracy/collapsed quantiles. Use
  hard projection onto feasible non-pinned slots; keep direct facts pinned.
- Uniform sampling over an asymmetric conservative expert band inflates independent slot means
  far from the prior point; point-centered two-piece uniform sampling with probability clamps
  collapses posterior quantile bands. Use endpoint-weighted power tails with side probability
  chosen from exact segment means to preserve both the prior point mean and envelope spread;
  sanitize final bands for caps/point-inside-band. Partial-roster unknown metrics must also be
  projected into `pre = post + spent` without overriding exact half-start pre-buy rules.
- Team/player band coherence only checked at marginals: ensure joint sample sums/invariants are
  maintained by construction (tests cover team=sum, unknown slots, caps, half-start/OT resets,
  pre=post+spent, evidence-once, scoreboard bracket dedup/conflict/mid-round).
- Scoreboard brackets: semantic duplicates collapse even across timestamps; repeated frames are
  correlated observations, not independent votes.
- Kill evidence: assisters ≠ killers; death ≠ team equipment loss; unknown weapon class → reward
  distribution/unknown, do not force a class.
- Forecasts: unified joint bands seed the scenario forecaster and weighted joint samples propagate
  through the same deterministic rules for every supported horizon (bounded deterministic thinning
  — 32 samples for horizon 1, 16 for multi-round — paired opponent samples, each `horizonSteps`
  slice aggregated independently with branch prior intervals/calibration retained); band fallback
  remains for absent/incompatible samples; rules/outcome/interval remain versioned priors; keep
  existing legacy fields/snapshots additive.
- `economyUnified` UI: provisional ranges/bands, explicit unknown slots/provisional identity;
  keep compact popout free of diagnostics dumps.
- Calibration fixture: never hide sample counts or raw names; current fixture is aggregate-only
  provisional. Don't use same corpus as proof of real-world accuracy.

## Done state / documentation update

For a substantial unified-economy slice:

1. Run targeted tests (core unified, `economy_eval`, runtime/eval integration as relevant) +
   `unified-economy-eval --self-test`; for semantic harness changes run one small explicit
   `--review-out` trial under `/tmp` or ignored `eval/` and inspect top entries.
2. Keep `crates/engine/docs/protocol.md` updated for snapshot/protocol-visible changes;
   `crates/engine/docs/unified-economy-eval-harness.md` for harness/review changes;
   `docs/plan/15-economy-estimator-unification.md`, `GGSC_TODO.md` and
   `docs/vision-hillclimb-log.md` for durable status/follow-ups.
3. Do not commit `/demos/`, `*.dem`, `eval/`, raw GSI/OBS/OCR artifacts, player names/IDs, target/
   or node_modules artifacts. Never run expensive full-corpus/smoke/model evaluations
   automatically; select the smallest relevant check unless the user asks.

## Anti-patterns

- Treating small-corpus metrics/calibration as trained truth or overfitting fixtures.
- Replacing/deleting existing estimators/calibrations or legacy snapshot fields to “unify”.
- Averaging independently evidence-updated experts; double-counting observations/scoreboard rows.
- Naive team-minus-known-player residual/subtraction or zeroing missing rows/observations.
- Treating scoreboard mid-round cash as post-buy fact or cumulative scoreboard deltas as per-round
  kill assignments.
- Wiring OCR output directly into the deterministic ledger or triggering OCR/model downloads from
  the eval harness.
- Committing local review artifacts, raw captures, player names or calibration/data dumps.
