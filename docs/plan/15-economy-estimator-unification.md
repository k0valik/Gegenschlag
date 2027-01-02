# 15 — Unified team + player economy estimator (implementation plan)

Status: **core unified estimator slices implemented; offline validation/iteration ongoing**
(2027-01-02; foundational commits `d819ae4`, `621280d`, `ee1ec83`, `5884bd9`, `7278d7d`;
expert mixture/UI/joint/eval work landed 2027-01-01/02). The deterministic seeded joint
team+player posterior, single causal evidence/scoreboard-bracket update, aggregate calibration
fixture, offline joint predictor and joint-sample forecast propagation for all supported horizons
are implemented; full corpus/LODO validation, vision/OCR likelihood calibration and online/local
adaptation remain follow-ups. This plan implements the direction in
[EXTENSIBLE-010](../adr/EXTENSIBLE-010-unified-player-and-team-economy-estimation.md) (updated
commit `3bc1595`) and [`docs/plan/13-live-economy-companion.md`](13-live-economy-companion.md)
without deleting the existing estimators or locking a wire schema. A narrow, testable first slice
(versioned scoreboard-like unified contract, deterministic baseline assembler, team/player
coherence constraints and targeted tests) is implemented under
`crates/engine/src/core/economy_estimation/unified/`; see §2.5/§2.6 and §6.1. Protocol/UI
integration exists for live `economyUnified`/forecast; vision/OCR producer bridge, full
empirical validation and optional smoothing/adaptive rollout remain deferred.

Operational agent checklist/workflow: [`../../.pi/skills/economy-estimation-unification/SKILL.md`](../../.pi/skills/economy-estimation-unification/SKILL.md)
(core architecture, invariants, semantic review harness, OCR/vision fold-in contract, validation
and pitfalls).

Related documents:

- ADRs: [001](../adr/EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
  [003](../adr/EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
  [005](../adr/EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md),
  [006](../adr/EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md),
  [007](../adr/EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md),
  [009](../adr/EXTENSIBLE-009-killfeed-followup-event-lifecycle-economy-and-future-sources.md),
  [010](../adr/EXTENSIBLE-010-unified-player-and-team-economy-estimation.md).
- Existing estimator documentation:
  [`crates/engine/docs/economy-estimation-foundation.md`](../../crates/engine/docs/economy-estimation-foundation.md),
  [`economy-estimation-iteration2.md`](../../crates/engine/docs/economy-estimation-iteration2.md)
  through
  [`economy-estimation-iteration5.md`](../../crates/engine/docs/economy-estimation-iteration5.md),
  [`enemy-economy-estimation.md`](../../crates/engine/docs/enemy-economy-estimation.md),
  [`enemy-economy-research-handoff.md`](../../crates/engine/docs/enemy-economy-research-handoff.md),
  [`team-economy-planner.md`](../../crates/engine/docs/team-economy-planner.md),
  [`rules.md`](../../crates/engine/docs/rules.md).
- Vision/OCR context: [`docs/vision-hillclimb-log.md`](../vision-hillclimb-log.md),
  [`crates/engine/docs/ocr-inference-validation.md`](../../crates/engine/docs/ocr-inference-validation.md).
- Fixture/script READMEs:
  [`fixtures/economy-foundation/README.md`](../../crates/engine/fixtures/economy-foundation/README.md),
  [`fixtures/enemy-economy/README.md`](../../crates/engine/fixtures/enemy-economy/README.md),
  [`scripts/economy-foundation/README.md`](../../crates/engine/scripts/economy-foundation/README.md),
  [`scripts/enemy-economy/README.md`](../../crates/engine/scripts/enemy-economy/README.md).

> **Epistemic clarification (2026-12-31, per ADR-010 update `3bc1595`).** **Nothing currently
> written in the economy engine is ground truth in its current form.** Existing algorithms,
> fixtures, thresholds, calibrations and documented metrics are **provisional heuristics/build
> artifacts**; retaining them means *not blindly deleting useful work*, not freezing them. They may
> be refactored, improved, recombined or replaced piecemeal. Do not treat docs/fixtures/small-
> sample numbers as universal truth, and do not treat current behavior as required to preserve.
> The larger local corpus (demos, synthetic GSI, captures) is useful for semantic review and small
> sanity/regression checks, but it is **not definitive empirical ground truth** and is not something
> to overfit to. Reason logically about the problem/invariants first; use the corpus to sanity-check
> semantics and regressions, not to declare accuracy truth. Even deterministic rules/tables are
> versioned code that can contain errors and must remain testable/correctable; they remain the
> authoritative layer for accounting/rule consequences because accounting needs explicit versioned
> rules, not because they are empirically infallible.
>
> **Concrete product/UI target.** The economy sidecar should feel like a **scoreboard: one row per
> player**, showing the approximate estimated money band each player could have (plus
> readiness/equipment/tag context where derived), from deterministic scoreboard/killfeed/GSI/
> previous-round-outcome/round-lifecycle evidence, together with confidence/unknown and a coherent
> team summary. Per-player rows are the primary visualization/interaction target; unresolved/
> unknown players stay explicit and are never merged into a fake named row.

---

## 0. Executive summary

1. **There is not one estimator today.** The engine has a deterministic accounting layer
   (`ledger`/`rules`/`economy`/`team_economy`/`buy_planner`), a legacy enemy particle/interval/static
   estimator (`enemy_economy`), a generic foundation with rules baseline, observation ledger,
   contextual bandit arm selector and online behavior overlay (`economy_estimation`), a scenario
   forecaster + outcome model, and a post-match smoother. Many of these encode overlapping
   behavior/rules logic and consume slightly different evidence; the generic foundation presents
   one arm per subject, while the particle estimator already carries a joint per-side particle state
   that is not exposed as a coherent team+player posterior.
2. **Keep existing algorithms as provisional experts, but change their role.** Deterministic
   rules/facts stay the authoritative accounting/constraint layer (as versioned, testable code —
   not infallible truth). Existing estimators/calibrations become **provisional experts / priors /
   proposals / bounds / offline evaluators**, open to piecemeal refactor/replacement rather than
   frozen. A new unified facade produces one joint team+player posterior. Evidence is compiled and
   applied **once** to that posterior; experts are not independently layered as post-evidence
   posteriors (which would double count shared evidence).
3. **Recommended initial representation:** a **deterministic, seeded joint ensemble (particle /
   scenario state)** over each side's active roster plus explicit unknown/unresolved slots, with
   shared team latent factors, where the team metric is a derived sum of the same sample's player
   states. Expert models (existing particle, generic rules mean-field, rule intervals, static prior,
   smoothing) form a **context-conditioned mixture prior/proposal**; a single observation-likelihood
   + hard-constraint update incorporates causal evidence (GSI/manual/killfeed/scoreboard/OCR).
   Fallback to deterministic rules/interval bounds is explicit when the ensemble cannot run or is
   under-evidenced.
4. **Scoreboard-like rows, bands, not false exactness.** The product contract is a **scoreboard-like
   list of one row per player** (approximate money/equipment/readiness bands, confidence/
   identity/unknown, posture) plus a coherent team summary. At-a-glance labels are a separate,
   versioned policy over the joint posterior (capability/affordability vs predicted buy intent
   kept distinct) with explicit `unknown`/abstain and confidence/coverage. Provisional labels:
   `could_buy` / `has_to_force` / `cannot_buy` / `unknown` (raw capability/buy-tag/loadout
   distributions and numeric bands stay available in diagnostics). The narrow implemented contract
   in §2.5 already follows this row-oriented shape.
5. **Key empirical warning:** the current adaptive bandit selects arms per subject on coarse
   contexts, was fitted on the same small 12-demo aggregate corpus, and the validation report already
   shows it selecting worse-than-`generic-rules` arms in several live contexts; its online feedback
   path is barely exercised (`observeUpdates: 0` in `validate-economy-corpus.js` runs). Treat existing
   calibrations as **bounded priors**, not ground truth. Do not ship arm-selection as the product
   default; use offline-evaluated context-conditioned mixture weights with shrinkage/fallback.
6. **Vision evidence is not integrated yet.** The vision layer produces real killfeed claims
   (killer/assister/victim/weapon/modifiers), scoreboard detections/rows, OCR candidates, identity
   clusters and timing context, but the normalized observation adapter currently drops some of that
   richness (assists, modifiers, raw/field confidence, timestamps/windows), observations have no
   per-claim causal timestamp/phase, and the live engine has no automatic OCR bridge. The plan
   extends the evidence layer before wiring it into the unified estimator.
7. **Narrow starting stage implemented (not production-wired):** versioned unified contract +
   deterministic baseline assembler + interval team/player coherence/conflict layer + 15 targeted
   tests under `core/economy_estimation/unified/`; no existing estimator/ledger behavior was
   changed, no protocol/UI/vision changes, no new calibration fixtures. See §2.5 for exact files,
   behavior and limitations; remaining work is in §6/§7.

---

## 1. Critique / current-state map

### 1.1 What exists, what it computes, and how it can be reused

All numbers and "strengths" below describe what the current provisional implementations/prototypes
happened to produce on old local corpora; they are **sanity references, not ground truth** and do
not establish that those algorithms/calibrations should be kept intact.

| Area / modules | What it actually computes | Evidence consumed | Strengths (provisional) | Weaknesses / pitfalls | Proposed reuse role |
| --- | --- | --- | --- | --- | --- |
| **Deterministic rules & ledger** — `core/rules.rs`, `core/economy.rs`, `core/ledger.rs`, `core/team_economy.rs`, `core/buy_planner.rs`, `docs/rules.md` | Versioned CS2 rules (`cs2-2025.12`): half/OT resets, income/loss ladder, objective/elimination/timeout-zero, kill awards, teamkill/world, caps ($16k/player), planter/defuser/T-defused/CT bonus, buy templates/affordability, deterministic per-round ledger/projection, `TeamEconomyState` reconstruction with `Confirmed/Inferred/Unknown` confidence, deterministic buy/drop planner. | Observed public outcomes, bomb state, local/observed player state, manual facts, optional kills/scoreboard fields where adapters exist. | Versioned, explainable deterministic accounting/constraint baseline; a historical 12-demo sanity check reproduced 2,225/2,230 income transitions (99.78%) — a signal to inspect, not empirical proof; deterministic fallback and rule constraints; `TeamEconomyState` preserves explicit unknown/conflict; `buy_planner` is the existing deterministic decision layer. | Rules are not a state estimator (hidden spend/cash/deaths); `team_economy` state and foundation `EconomyEstimate` are separate, uncoupled views; raw-GSI income omits kill awards/CT bonus (~$1.5k/team-round bias in validation); drops/donations are modeled structurally but not with probabilistic recovery; equip-value semantics are learned/observed, not naïve price sums; some economy-rule edge cases (late bomb ticks, timeout-zero semantics) required recent fixes and must be protected by tests. | **Authoritative accounting/fact layer and constraint generator.** Never replaced or overwritten by probabilistic estimators. Its confirmed/observed state and rule consequences feed hard constraints and observed facts; the unified estimator returns inferred posterior/bands. Planner consumes deterministic facts + inferred bands with provenance. |
| **Legacy enemy particle estimator** — `core/enemy_economy/estimator.rs`, `behavior.rs`, `types.rs`, `interval.rs`; `behaviors-2025.12.json` fixture | Stateful SMC over 5 enemy player slots + latent team tag. At freeze end: simulate purchases from calibrated behavior CART/linear+residual models; assimilate scoreboard money/equip via ensemble square-root Kalman-style measurement update (confidence-scaled sigma), direct/spectated GSI; at next round commit previous outcome/kills/deaths/awards via calibrated death patterns when unobserved; gear carry + killfeed weapon floor for surviving killers; team/player posterior means/quantiles/tags. Rule-interval variant is deterministic min/max arithmetic; static prior is bucket prior. | Public round context, local stats deltas, roster/KDA deltas, killfeed kills/weapons, scoreboard money/equip rows, spectated enemy direct rows, manual overrides. | Lower MAE than the other arms on the old 12-demo aggregate sanity check (e.g. reported killfeed team pre ~$3.0k; noisy money pre ~$1.4k; per-player post ~$1.0k / ~$0.4k with noisy money) — a historical/proxy signal only, not ground truth; real sequential uncertainty; joint ensemble across slots already exists internally; deterministic seeded replay; LODO on that same corpus was modest. | Fixed `TEAM_SIZE=5` in code; partial/short-handed rosters modeled as anonymous padded slots rather than latent active count; behavior priors fitted on 12 demos (domain shift to friend group); spend model linear/residual with known high-cash nonlinear bias; no explicit drop/recovery/weapon-ownership distribution beyond a survivor gear floor; death outcomes sampled from calibrated patterns when killfeed missing; scoreboard rows assumed post-buy/freeze moment and per-row confidence only, no per-field/staleness timing; killfeed weapon-at-kill not modeled as full possession/recovery; interval conformal calibration only applied to team-level targets, not per-player intervals; stateful API means replaying history from scratch per request in the adapter; duplicates several rules/kill/behavior computations also implemented in `strategies.rs`. | **Backbone state/transition expert and joint-proposal source.** Extend its state with explicit roster/identity, per-player weapon/possession/recovery hypotheses, team latent factors, and evidence likelihoods; retain the old strategy id for diagnostics/ablation. Its interval/static variants remain experts/fallbacks. |
| **Generic foundation strategies** — `core/economy_estimation/strategies.rs` (`RuleBaselineEstimator`, `LegacyEconomyEstimator`, registry), `estimates.rs`, `subjects.rs` | Generic subject model (`OwnTeam`/`EnemyTeam`/side/player/local player); `RuleBaselineEstimator` replays history with deterministic mean-field `BVal` intervals per 5 slots using the same behavior fixture, aligns roster, applies direct/scoreboard rows, emits team+identified-player `NumericEstimate`/`CategoricalEstimate`; `LegacyEconomyEstimator` adapts particle/interval/static as generic strategies; registry/factories and protocol `economy.estimate`/`economy.forecast`. | Normalized observation snapshots, manual overrides, history frames, optional overlay. | Single subject contract, provenance/basis/unknowns/versions, both sides/roles, supports simple deterministic fallback and diagnostics; `generic-rules` is transparent and had lower MAE in some documented slices (still only a small-corpus sanity signal); good adapter seam for legacy experts. | Mean-field interval arithmetic ignores correlations (very wide intervals; e.g. rule intervals ~$60k cash width); point model biased on high-cash CT save behavior; team totals sum all 5 anonymous slots while player output only includes identified slots (no coherent team∩player consistency); behavior/rules logic duplicated from particle estimator and can drift; `LegacyEconomyEstimator` advertises team support but some legacy modes have no player support and `estimate_subjects` falls back to `generic-rules` per subject; recomputes history on every request. | **Deterministic mean-field / interval expert and universal fallback.** Keep as a transparent expert and constraint validator; make it emit a common proposal or fallback contract. |
| **Observation ingestion/ledger & evidence reconciliation** — `core/economy_estimation/observations.rs`, `core/evidence.rs`, `core/identity.rs`, `core/provenance.rs`, `core/vision/*` | `ObservationLedger` stores per-round normalized snapshots (public, roster, player states, scoreboard rows, deduped kills, bomb events, outcome, mentions); conflicts recorded (GSI > manual > vision > inferred); `evidence.rs` buffers kill claims with dead-killer/duplicate/side/GHI-anchor/death-delta rejection and scoreboard cross-validation; vision modules implement killfeed extraction, scoreboard detector/extraction/OCR parsers, icon templates/matching, name clustering, timing/ROI extraction. | Normalized batches, vision batches, manual overrides, raw GSI/ledger in runtime adapters. | Good invariants: append/recompute, provenance, conflicts, conservative identity, explicit unknowns, rejection audit; rich vision prototypes/harnesses exist (killfeed segmentation, scoreboard parsing, OCR/icon parity). | `KillObservation`/`ScoreboardRowObservation` lack causal observation timestamps/event windows/phase (`moment` is a loose string; batch has `observed_at_ms` but it is not stored per claim); `adapt_vision_batch` drops assists, modifiers, weapon-icon confidence, raw OCR; no per-field confidence; ledger stores one merged snapshot per round (late/timing/conflict provenance diluted); no scoreboard snapshot staleness/bracket object or cumulative delta constraints beyond legacy KDA deltas; team/player conflict responses are limited; vision confidence is a raw score, not calibrated probability; live runtime has no automatic OCR bridge; kill evidence is used mainly at round commit, not as a causal per-round state update with possession/recovery. | **Foundation of the unified evidence compiler.** Extend (not replace) with explicit `EvidenceClaim` timing/window/phase/provenance/field-confidence and scoreboard bracket constraints; reuse `evidence.rs` reconciliation and `identity.rs`; vision producers stay upstream. |
| **Adaptive policy / online behavior overlay** — `core/economy_estimation/adaptive.rs`; `adaptive-2025.12.json` | Deterministic contextual discounted-UCB/softmax selection of one of four arms per subject context (`side|bucket|score|streak|role|evidence` ...), reward `clamp(1-|err|/16000,0,1)*(1-missPenalty)`; `OnlineBehaviorOverlay` shrinks observed spend/equip/tag distributions toward behavior priors with bounded weight. | Offline arm predictions + demo ground truth for fixture; online trusted player/scoreboard money/equip rows (confidence ≥0.6, GSI or vision). | Transparent, deterministic, versioned; useful experiment/analysis and potential source of context-conditioned mixture weights; overlay is a bounded local adaptation seam. | **Arm selection is not a coherent estimator:** per-subject independent choice makes team/player outputs inconsistent; context/evidence buckets coarse; fixture fitted from same 12-demo corpus; validation report actually shows adaptive selecting arms with worse MAE than `generic-rules` in several contexts (`ownTeam`: intervals pre $4,079 n=140, particle $2,763 n=155, generic-rules $1,990 n=52; static $4,782 n=37), and live feedback barely runs (`observeUpdates: 0` in validation because outcome/kill-only batches are not scored); reward uses only MAE/coverage, ignores band calibration, player coherence, team-vs-player tradeoff, evidence coverage; online updates can create drift/feedback loops. | **Re-purpose as offline mixture-weight calibration / diagnostics.** Keep overlay as optional bounded behavior-prior expert. Do not use hard arm selection as the default automatic estimator; evaluate weights offline. |
| **Forecasts** — `economy_estimation/forecast.rs`, `outcome_model.rs`, `forecast_calibration.rs`; fixture `future-outcome-2025.12.json`, `forecast-interval-calibration-2025.12.json` | `RuleScenarioForecaster`: causal scenario branches for horizon 1..4 using exact rules, calibrated behavior/next-buy model, outcome model v2 (both-team win, objective, planted-on-elimination logistic models), quantile-mixture expected intervals + hierarchical conformal calibration; branch `players`; multi-horizon recursive `NodeState`. | Current estimates (from one selected arm), history/outcome observations, explicit scenarios/future step scenarios; outcome fixture aggregate weights from 12 demos. | Transparent scenario structure, rule propagation inside branches, reported h1/h2 calibration/MAE improvements and 6-class planted modeling on the old corpus (provisional sanity signal); additive protocol seam; useful baseline/expert for future-round outlook, not a validated oracle. | Forecast consumes `estimate_subjects` (possibly arm-selected, not joint); recursion advances deterministic scalar/team state, not a joint team+player particle distribution; opponent is a point/estimate path, not joint; player forecasts are not coherent with team branch distributions; outcome probabilities still have substantial intrinsic error (oracle h2 pre MAE ~$3.1k vs calibrated ~$4.2k in killfeed particle), MAE evaluated on the same 12-demo corpus used for fitting/calibration (LODO reported for outcome/interval metrics, not every cell); timeout-zero/planted/early-victory nuances still incomplete; domain shift is unbounded for friend-stack matches. | **Forecast layer on top of unified joint belief.** Keep outcome model/calibration as a versioned expert/prior and fallback; weighted joint-sample propagation implemented for all supported horizons (`forecast_with_joint_samples`), with band-path fallback only when joint samples are absent or incompatible. |
| **Post-match smoothing** — `economy_estimation/smoothing.rs`, `smoothing_runtime.rs`, `smoothing_calibration.rs`; session methods | Deterministic grid DP over team cash states, or per-player joint particle smoother (`player_particle_smoother_v1`, shared team spend factor) / factored independent per-player grid (`player_factored_grid_smoother_v1`) when per-player observations exist; causal-prefix priors, noisy team/player obs, exact caps; calibration fixture; `session.smooth`/`session.replay` from saved GSI/ledger/manual/optional observations. | Completed rounds, rules income, caller/Gsi/ledger observations, optional priors; `session.smooth` derives from saved session raw payloads/ledger. | Reported strong improvements from snapshots/per-player observations on simulated snapshot runs (proxy sanity signal); handles half/OT segments and unknown slots; deterministic; useful model for evidence likelihoods/constraint handling; saved-session seam is useful for offline calibration and post-match view. | **Non-causal** (`postMatch:true`, not a live default); factored per-player path ignores teammate correlation and shows team-aggregate undercoverage (roughly 0.54–0.73 in iteration-5 synthetic sparse/dense ledger scenarios even after calibration); raw-GSI income omits kill awards/CT bonus and biases smoothing (~-$1.5k/team-round); uses generic-rules prefix priors not unified/particle causal priors; observation sigma values are modeled assumptions (simulated synthetic noise), not calibrated real OCR; no vision evidence bridge; team-grid vs player-grid tradeoff is explicit and should remain visible. | **Offline/post-match refinement expert and prompt evidence source.** Reuse its exact constraint/segment logic and calibration harness; unify its observation likelihoods with the evidence compiler later; do not present as live/causal. |
| **Vision/OCR pipeline (upstream evidence)** — `core/vision/*`, `scripts/vision/*`, docs | Killfeed Stage 1/2 segmentation, name-strip OCR/caching, Local CS2 VPK icon extraction/templates, scoreboard pixel detector + OCR parser/scan, semantic/parity/trace eval harnesses. | Captured frames/ROIs, OCR raw candidates, icon templates, identity clusters, demo ground truth offline. | Rich evidence is being measured; key semantics already enforced in code (assister is not killer; assists pay no kill reward; economy inference disabled in OCR layer; icon class separate from template; scoreboard column/tab aware). | Half-built: no live bridge into `economy.observe`; confidence calibration and noise characteristics not yet measured on real captures; current 460-frame/2-session capture corpus is small; raw OCR/identity ambiguity handling needs conservative propagation; repeated frames are correlated observations, not independent votes. | **Evidence producer only.** Produce normalized claims with provenance/confidence/timing into the evidence compiler; never directly mutate estimator/ledger facts; keep offline eval harnesses. |
| **Eval/calibration fixtures & scripts** — `crates/engine/scripts/{enemy-economy,economy-foundation}`, `scripts/validate-economy-corpus.js`, `scripts/vision-demo-groundtruth.js`, fixtures under `crates/engine/fixtures/{enemy-economy,economy-foundation}`, local `eval/` | Demo ground truth/observables extraction, metric evaluation (MAE/RMSE/bias/coverage/tag accuracy/macro-F1/Brier/log-loss, slices, per-player), LODO calibration folds, outcome/interval/smoothing/adaptive fitting, simulated noise modes, synthetic GSI replay + validation harness, vision ground truth/corpus/eval. | Local demos (gitignored), synthetic GSI corpus, local captures/fixtures; committed aggregate-only fixtures. | Reusable harnesses and aggregate fixtures; useful experiment documentation; `validate-economy-corpus.js` can run real engine protocol on synthetic + real capture; vision corpus linked to demos. None of these artifacts is definitive empirical ground truth; use them for semantic/sanity/regression checks without overfitting. | Corpus scale is modest and narrow: enemy-economy ground truth 12 demos / 249 rounds / 498 team-rounds / 1,647 kills / 35 players (2 POVs; 10-POV sensitivity subset); synthetic GSI corpus 18 demos / 384 rounds (reported 0 OT rounds in coverage summary); vision ground truth 21 demos / 418 rounds / 3,108 kills; 460 capture frames from 2 sessions. Most "noise modes" are simulated, not real OCR. Old calibrations are full-fit embedded while LODO is reported separately; some metrics/ablations are same-corpus. Keep privacy: raw demos/names/IDs/eval outputs stay gitignored. | **Calibration/evaluation backbone.** Extend with unified team+player/band/coherence metrics, LODO/leave-map/leave-session slices, real capture/OCR ablations, offline mixture weighting, causal leakage tests. |

### 1.2 Overlaps, contradictions and concrete traps in the current system

1. **Multiple estimators disagree with no canonical truth.** `economy.estimate` returns whichever
   strategy/arm was selected; `enemyEconomy` (legacy particle), `economyEstimates` (foundation),
   `teamEconomy` (deterministic reconstruction) and `economy.plan` are separate views with different
   assumptions. `economy.forecast` builds on one selected estimate. The companion currently mixes
   them heuristically.
2. **Arm selection vs blending.** `AdaptivePolicy` chooses one arm per subject and `estimate_subjects`
   runs that arm independently for each subject; there is no distributional combination, no shared
   team/player state, and player subjects silently fall back to `generic-rules` when the selected
   legacy arm does not support them. This directly contradicts the requirement for one coherent
   team+player estimator. The validation report (`eval/gsi-analysis/full/economy-validation-report.json`,
   local) shows adaptive selection allocating many rounds to
   `enemy-economy-intervals` with high MAE/bias and wide intervals (~$60k widths) while
   `generic-rules` has lower MAE on its smaller sample; `observeUpdates` is 0 in those runs because
   only outcome/kill batches were fed and feedback only scores player/scoreboard money/equip rows.
3. **Evidence is not yet unified or richly timed.** `KillObservation` lacks observation/event time,
   round-phase/window, assister details beyond fields, modifier/penetration semantics and weapon
   confidence; `adapt_vision_batch` drops several `VisionObservation::KillfeedKill` fields
   (`assists`, modifier flags, `weapon_icon_confidence`, raw text, identity candidate info) and
   per-batch `observed_at_ms` is not carried into per-round claim records. `ScoreboardRowObservation`
   has a free-form `moment` string and no snapshot timestamp/staleness or bracket record. The
   `ObservationLedger` merges all observations for a round into one snapshot, which makes it
   impossible to express "this money row was observed at freezetime vs mid-round" or "these two
   kill claims arrived in different frame windows" without extra side-channel fields.
4. **Team and player are not one state.** Legacy particle team output is the sum over all 5 slots,
   including anonymous slots, while player output contains only resolved players; generic-rules team
   sums 5 slots but player list skips unidentified slots; smoothing has separate team-grid vs
   factored-player modes with documented team undercoverage; forecasts propagate team/player
   branches without a joint sum constraint. There is no place in `EconomyEstimate`/`NumericEstimate`
   for joint correlation/coherence or "team total ↔ player sum" constraints.
5. **Rules/behavior logic is duplicated.** `enemy_economy/estimator.rs` (`commit_particles`,
   `simulate_buy_round`, `kill_award`/outcome handling) and
   `economy_estimation/strategies.rs` (`RuleBaselineEstimator::simulate_buy`, `commit_outcome`,
   `apply_current_observations`) each implement overlapping behavior/rules/roster logic. Recent
   bugfixes (e.g. T elimination timeout-zero vs elimination, killfeed anonymous deaths) had to be
   applied in multiple places (`forecast.rs`, `strategies.rs`, `enemy_economy/*`, runtime, fixtures).
   This is a structural source of divergence and should be reduced by shared evidence/rule helpers,
   not by deleting either expert.
6. **Calibration/evaluation pitfalls:**
   - **Small/narrow corpus & domain shift:** all behavior/outcome/interval fixtures derive from the
     12-demo corpus; docs explicitly state pro/high-level calibration may not match friend-stack
     behavior. LODO is reported for some outcomes but MAE cells are often same-corpus; LODO checks
     demo-held-out generalization, not map/rank/friend-group shift. Newer synthetic corpus is
     broader (18 demos across 8 maps) but still no OT rounds in its coverage summary and uses
     synthetic GSI reconstruction, not live timing/noise.
   - **Interval calibration is team-only and regime-coarse:** `IntervalCalibration` is applied only
     to team targets in particle estimates; per-player intervals stay uncalibrated. Coverage varies
     ~0.78–0.83 across modes; `scoreboard_money_precise` pre/spent over-covers ~0.89; precise/noisy
     regimes derive from observed row confidence (`>=0.999`) and sticky history, not calibrated
     field error. Forecast/smoothing calibrations are hierarchical conformal scalings fitted to the
     same corpus/simulated-noise regimes and still leave per-scenario coverage 0.65–0.90 in places.
   - **Confidence is not probability:** vision/OCR confidence is treated as a row sigma proxy in the
     particle measurement update, and observation confidence thresholds (`>=0.6`, `>=0.999`)
     create discrete regime switches; ADR-007 already says model scores must be calibrated. Repeated
     frames/readings of the same row are correlated and must not be multiplied as independent votes.
   - **Smoothing/post-match vs causal:** raw-GSI smoothing omits kill awards/CT team bonus and biases
     income; `session.smooth` uses generic-rules prefix priors rather than the better particle causal
     estimates; factored player-mode team aggregates are under-covered; observation sigmas are
     modeled, not measured from real OCR.
   - **Forecast optimism/leakage risk:** outcome model v2 improves Brier but h2 pre-buy MAE remains
     far from the oracle bound; probabilities are fitted/evaluated on the same 12 demos; all point
     forecasts assume a deterministic opponent/next-node path. Must not use demo outcomes for live
     forecast features; must keep causal cutoffs in evaluation.
   - **Evidence semantics risks already identified in ADRs:** killfeed miss ≠ survived; death ≠ team
     lost the weapon; weapon at kill ≠ purchase/possession/survival; assist ≠ killer and no kill
     award; scoreboard cumulative stats are opportunistic/lagged and cannot be decomposed across
     arbitrary gaps; scoreboard money/equipment semantics (buy-phase vs current cash, columns/tabs)
     are not fully validated in real CS2; manual overrides are session-level not round-scoped;
     short-handed rosters/OT/mode gating are under-modeled.

### 1.3 What is reusable (keep, do not rewrite)

- Exact rules and rule tables (`RuleTable`, `PriceTable`, `LossBonusTracker`,
  `compute_round_income_with`) — make them a single shared dependency/consequence engine for all
  experts.
- `TeamEconomyState` confidence/transition/reconstruction and `buy_planner` deterministic decision
  layer — keep as fact/decision boundary, adapt output to unified view.
- Existing particle estimator transitions/behavior calibration/observation assimilation — as the
  backbone of the joint ensemble, improved in place rather than replaced.
- `RuleBaselineEstimator` mean-field/interval output — as deterministic proposal/fallback and
  conflict envelope.
- `ObservationLedger` + `evidence.rs` + `identity.rs` — as the entry point for normalized claims;
  extend timing/claim fields rather than creating another evidence store.
- Calibration fixtures/harness scripts and metric code — reuse metric implementations and fixture
  format conventions; extend metrics and refit new unified calibration versions; never overwrite
  old fixtures used by retained experts until retirement is explicitly decided later.
- Vision extraction/OCR/icon/scoreboard modules and their eval harnesses — upstream only; do not
  modify their production files in this planning task or from economy-only agents without
  coordination.

---

## 2. Proposed unified architecture

### 2.1 Durable invariants

- **One automatic estimator facade** for live economy estimates/forecasts; internal experts are
  not competing default UI outputs. Old strategy ids remain callable for diagnostics/ablation.
- **Deterministic facts stay authoritative:** rules and ledger accounting (incomes, caps, resets,
  timeout/objective semantics) are deterministic constraints; direct observations (GSI local/
  spectated, manual) are facts with precedence; the estimator produces a *posterior over hidden
  state*, never overwrites a fact or mutates the ledger.
- **Causal evidence only:** every claim has observation time/window and round/phase context; live
  estimation consumes only evidence causally available at that moment; demo ground truth is offline
  evaluation only.
- **One evidence update:** evidence is compiled into likelihood factors/constraints and applied
  once to the joint belief. Experts cannot each independently assimilate the same evidence into
  separate posteriors that are then averaged (double counting).
- **Joint team+player coherence:** one sample contains all active/unknown slots and team totals are
  derived from that sample (team metric = sum/aggregate of player metrics under versioned rules).
  Team and player evidence both update the same belief via the joint model. Never naively subtract
  player estimates from team total or sum independent player point estimates as team truth.
- **Unknowns are first-class:** missing evidence widens/downweights, never becomes zero/survived/
  saved/purchased. Conflicts are recorded and propagated, not silently resolved.
- **No unbounded live learning:** contextual weighting/calibration is offline-fitted and versioned
  with controlled updates; live adaptation is at most bounded, opt-in, local, validated.

### 2.2 Components and seams (conceptual modules)

Suggested location: new focused modules under
`crates/engine/src/core/economy_estimation/unified/` (or `core/unified_economy/`), keeping
existing modules intact and adapting them through traits/adapters. Names are illustrative; no wire
schema is locked here.

1. **Evidence compiler** (`evidence` layer, extending `observations.rs`/`evidence.rs`):
   - Input: existing normalized `EconomyObservation` batches, vision/OCR producers' observations,
     identity resolution results (match-scoped registry from ADR-004), GSI/ledger facts, manual
     overrides/corrections.
   - Output per round/phase: a causal `EvidenceView` containing:
     - public context and side/team mapping;
     - identity/roster state (resolved/unresolved/ambiguous candidates, active count, side changes);
     - claims with `source`, `model_version`, `observed_at` / event-time window
       (`earliest..latest`), round-association (and alternatives at boundary), `phase/moment`,
       per-field confidence, evidence ids, raw/derived status;
     - typed claims: `PlayerDeath`, `KillClaim` (killer, victim, assister(s), weapon class/template
       confidence, modifier flags, killer/victim sides), `WeaponUseObserved`,
     `PlayerInventoryObserved`/`WeaponPossessionHypothesis`, `PlayerCashObserved` (with phase:
       buy-phase vs current/live vs round-end), `PlayerEquipmentObserved`, `TeamCash/EquipObserved`,
       `ScoreboardSnapshot` (rows/columns/tab/row identities/confidence/time) and
       `ScoreboardBracket` cumulative delta constraints, `BombEvent`/`RoundOutcome`, `RosterClaim`,
       `ManualFact`.
     - conflicts/discrepancies/dispositions (e.g. GSI beats vision for same field but both kept;
       killfeed vs scoreboard death count mismatch).
   - Reuse `evidence.rs` dedup/rejection/cross-validation logic and `identity.rs`; add timing/phase
     metadata fields (see task A). Convert vision `ObservationBatch` without losing assist/modifier/
     icon confidence/raw text/time.
2. **Deterministic fact/rule layer** (`ledger`/`economy`/`team_economy` + new constraint projection):
   - Given causal public facts and observed direct facts, derive exact deterministic quantities and
     hard constraints: half/OT resets, active roster size, income equations, kill awards, caps,
     loss-bonus state, objective/timeout/plant/defuse consequences, observed direct player
     post-buy/equip facts (GSI/manual).
   - Expose these as `RuleConstraints`/`ObservedFacts` for every expert/update; e.g. exact pre-buy
     at half start per active player, bounds `0 <= post_buy <= pre_buy <= cap`, `spent = pre - post`,
     team total = sum over active/unknown roster states, weapon/save impossibility from death.
   - Deterministic `TeamEconomyState` remains the confirmed/inferred fact view for own-team/planner;
     the unified estimator consumes and reports it in provenance, and its inferred bands are
     separate fields.
3. **Expert layer** (no UI-facing competition; all experts retained):
   - Common trait: produce either (a) a weighted set of joint state proposals/samples with
     provenance/version/evidence requirements, or (b) deterministic point/interval projections +
     metadata for mixture priors/bounds/fallback. Experts must not claim to have independently
     consumed evidence; their proposals are priors/transition/behavior models.
   - Adapters:
     - **Particle expert** (existing `EnemyEconomyEstimator`/behavior model): primary behavior/
       transition prior and state proposal; extended to carry joint state schema; deterministic
       seeded candidates.
     - **Generic rules ensemble/mean-field expert** (`RuleBaselineEstimator`): deterministic
       expected state + interval envelope; fallback when particle/behavior model unsupported or for
       transparent explanations.
     - **Rule interval expert** (`RuleIntervalEstimator`): hard outer envelope/conflict validator.
     - **Static prior expert**: cold-start/cold-history prior.
     - **Smoothing expert** (post-match/offline; optional causal prefix priors): refinement proposal
       for historical rounds; never used as live default.
     - **Online behavior overlay**: bounded shrinkage adjustment to behavior parameters, an optional
       behavior-prior expert, not an arm selector.
     - **Future outcome model**: forecast-time prior over round outcomes (with version/fallback).
   - Existing expert IDs remain registered for diagnostics/ablation and old protocol fixtures.
4. **Context-conditioned mixture prior** (replace hard arm selection):
   - Compute observable context from causal evidence: side, own/enemy, round bucket/half/OT,
     score/loss streak, roster/identity completeness, evidence regime and quality buckets (killfeed/
     KDA/money/equip/GSI local/direct/spectated/manual), history length, expert agreement/entropy.
   - Choose a **distributional mixture weight vector** `w(context)` over expert proposals/priors
     (including a safe uniform/prior fallback) using a small transparent model:
     - initial version: hand-configured/versioned weights per observable regime + shrinkage, no live
       learning; evaluated offline against current arms.
     - later: offline-fitted hierarchical weights (e.g. logistic/softmax over context features or
       context bins with shrinkage to global), fit on held-out folds optimizing proper scoring and
       band/decision quality (see §5).
   - Mixture means: sample expert index per proposal particle according to `w`, or form a mixture
     density over joint states. Experts can also contribute transition/behavior parameters rather
     than full states, but evidence is applied once after mixing. Keep per-expert diagnostic shadow
     outputs and weights in `diagnostics`; UI never needs to know which expert won.
   - Explicit **fallback triggers**: unsupported mode/identity/roster shape, missing behavior model,
     no usable observations/history, all experts disagree beyond threshold, conflicting hard facts ->
     widen/switch to transparent generic-rules/interval prior with `basis`/unknowns and abstain on
     low-confidence bands.
5. **Joint belief/update engine**:
   - State container: deterministic seeded joint ensemble (see §3); `MixturePrior` -> apply causal
     `EvidenceFactor`s -> enforce/project hard constraints/reject impossible samples -> resample if
     weighted (deterministic) -> derive queried team/player marginals from the same samples.
   - Evidence factor types (all applied once):
     - exact/rule/hard factor (half reset, cap, observed exact GSI/manual fact, direct personal
       death = no personal save);
     - calibrated continuous likelihood (scoreboard money/equip row with source sigma/error
       distribution; GSI spectated noisy? normally exact; OCR confidence-calibrated);
     - discrete/categorical evidence (kill weapon class → award/possession; death/survival
       constraints; timeout/objective/outcome; scoreboard KDA bracket death counts);
     - conflict/tempering factors (correlated sources, stale/ambiguous claims, bracketed aggregate
       constraints; reduce confidence/downweight alternatives instead of multiplying).
   - **Hard vs soft elimination:** only physically/rule-impossible samples are removed/rejected
     (negative cash, cap violation, `spent > pre`, dead player personally saving a weapon, team sum
     mismatch to a directly observed team total, impossible roster/death counts). Statistically
     unlikely but game-legal cases (player with low estimated cash using an AWP, rare force buy,
     rare OCR combination) are downweighted/flagged as discrepancy, never hard-deleted (ADR-005/007:
     don't let an estimate rewrite an observation).
6. **Band/posture policy layer**:
   - Numeric bands from joint posterior samples: quantiles/interval bands for `preBuyMoney`,
     `postBuyMoney`, `spent`, `equipValue`, `roundEndCash`, next-round values, per player and team.
   - Categorical distributions: `buyTag`/loadout structural tag (full/half/force/eco) per
     team/player; **posture/capability distribution** from a versioned policy over sampled cash/
     inventory + rules/templates/next-round readiness.
   - `BandReport` carries dominant band/label, full distribution, confidence, coverage, abstention
     and reason, evidence/assumption/unknown/version diagnostics.
7. **Facade / protocol / companion adapter**:
   - One unified snapshot/estimate/forecast result object with team + players + diagnostics;
     additive because old fields/strategies remain for compatibility/diagnostics during migration.
   - `economy.estimate` default resolves to unified facade (behind shadow/feature gate initially);
     `economy.observe` feeds evidence compiler/ledger; `economy.forecast` consumes unified joint
     belief; `economy.plan` continues deterministic planner with inputs bridged from facts +
     unified bands where relevant. `economy.smooth`/`session.smooth` remain post-match refinements
     consuming the same evidence schema later.
   - `src/renderer/economy-shape-companion.js` reads unified bands/confidence/unknowns with graceful
     fallback to legacy shaped fields when unified unavailable.

### 2.3 Band taxonomy, confidence and unknown semantics

Keep two distinct concepts (avoid conflation):

- **Capability / affordability posture** — what sampled cash/inventory imply a team/player can
  plausibly do now (derived deterministically from the joint state + versioned `PriceTable`/
  planner templates/rules), with uncertainty distribution.
- **Predicted buy intent / structural tag** — `full`/`half`/`force`/`eco` behavior/loadout estimate
  (existing tags/trees/observed equipment). Intent is not capability: docs already note all 21
  actual eco team-rounds could afford at least a force template and 25/60 force teams averaged
  ≥$3,000 start money.

Proposed **plain-language band taxonomy** (provisional, versioned policy — exact thresholds and
whether "must force" includes next-round readiness are open decisions):

| Band | Team meaning (provisional) | Player meaning | Typical derivation |
| --- | --- | --- | --- |
| `could_buy` | High posterior mass that the team can afford a full or half buy (templates from price table) | Can afford a meaningful loadout/rifle or already has one | Probability over sampled capability classes above threshold; observed direct cash/equip can pin it |
| `has_to_force` | Cannot afford/preserve a full/half buy but can force/partial-buy now (spends next-round readiness) | Can only afford a force/partial loadout, or spending now hurts next-round buy | Between capability thresholds; includes explicit next-round tradeoff if policy version includes it |
| `cannot_buy` | Likely eco/save: cannot afford meaningful buy or must save for next round | Cannot afford meaningful buy; likely saves/eco | Low cash/equip capability; behavior/observed weapons may refine |
| `unknown` | Evidence/identity/coverage/conflict insufficient, or posterior too flat | Unresolved/ambiguous identity or insufficient evidence | Abstention based on max class probability/coverage/uncertainty/conflict thresholds |

Keep raw `capability_distribution` over explicit capability classes (e.g. full/half/force/eco/pistol
reset) and `buy_tag_distribution` over full/half/force/eco, plus `posture_distribution` implied by
the versioned band policy. Labels are derived from the **joint samples** (team label from each
sample's team state; player label from each sample's player state), never by merging point
estimates. `pistol`/half-start context is a special rules state (exact start money), not an
empirical buy-tag class.

Confidence/coverage/unknown rules (conceptual):

- `confidence` is a calibrated summary derived from posterior probability mass and evidence
  coverage, not just a label; report `confidence_score`/calibrated probability and a tier
  (low/medium/high) with version. `unknown`/`abstain` occurs when:
  - required subject/identity/roster/side unresolved (or ambiguous aliases not resolved);
  - posterior band is too broad/flat for the policy threshold;
  - evidence conflicts with hard facts and cannot be reconciled;
  - mode/state unsupported or evidence coverage below threshold;
  - behavior/calibration domain is out-of-distribution with no fallback.
- `coverage` should be explicit: roster coverage (known/active/unknown slots), evidence coverage
  (which sources/fields are present for the round/phase, incl. whether killfeed/scoreboard seen),
  and interval coverage metadata (nominal target + calibration version). Unknown slots are never
  merged into named players; team bands include latent slots with their uncertainty.
- Product display: at-a-glance band + short confidence/coverage/unknown reason; numeric bands may
  be rounded/optional/diagnostic; never present point dollars as exact when posterior width is
  large. Preserve raw per-player cards for identified players and an explicit "unresolved players/
  slots" bucket.

### 2.4 Conceptual unified output shape (extensible, not locked)

```text
UnifiedEconomyView {
  round, phase/moment, as_of, side/perspective, state_version/calibration_versions,
  team: UnifiedSubjectEstimate {
    subject: {kind: team, side},
    metrics: { preBuyMoney, postBuyMoney, spent, equipValue, roundEndCash?, ... } ->
      { point?, low, high, quantiles?, nominal_coverage, basis, source, confidence, assumptions[] },
    tags: { teamBuyTag -> {point, distribution, confidence, basis, source} },
    posture: {
      bands: { could_buy, has_to_force, cannot_buy, unknown } (probability mass),
      dominant?, confidence?, policy_version, thresholds_version,
      capability_distribution [versioned], buy_tag_distribution
    },
    coverage: { roster_known/active/unknown slots, evidence fields, history_depth },
    unknowns: [ {path, reason, hint} ],
    diagnostics: { weights_by_expert/context, expert_versions, conflicts[] }
  },
  players: [ UnifiedSubjectEstimate (player; identity/identified/identity_confidence,
      metrics/tags/posture/band/unknowns) ... ],
  unresolved: { unknown_slots / candidate identities / ambiguity sets, never merged into players },
  evidence: { sources, counts, conflicts, claims_considered, causal_cutoff },
  assumptions[], method/version, post_match?, causal?
}
```

A team view contains its visible player list *and* the coherent team total derived from the same
joint samples; per-player rows retain identity confidence. `UnifiedForecast` extends this with
scenario/step branches whose team/player numbers come from joint sample propagation.

### 2.5 Narrow starting stage implemented in this pass

To prove the contract/coherence architecture with real compiling/testable code (without touching
protocol/UI/vision or rewriting existing estimators), this pass adds
`crates/engine/src/core/economy_estimation/unified/`:

- `contract.rs` — versioned output contract `UnifiedEconomyEstimate`: scoreboard-like
  `Vec<UnifiedPlayerRow>` (identity fields, `identified`/`identityConfidence`, metrics bands,
  tags, `PostureBand`, provenance, assumptions/unknowns), `UnifiedTeamSummary` (team metrics/tags/
  posture/provenance/unknowns), `unknown_slots`, `UnifiedCoverage`, `UnifiedDiagnostics`
  (conflicts, constraints applied, residual unknown-slot bands, input versions), `UnifiedVersions`.
  Constants `UNIFIED_CONTRACT_VERSION`, `UNIFIED_ESTIMATOR_VERSION`,
  `UNIFIED_BAND_POLICY_VERSION`, `UNIFIED_BASELINE_METHOD`; provisional posture labels/keys
  `could_buy` / `has_to_force` / `cannot_buy` / `unknown`. All types derive serde clone/eq for
  deterministic serialization/round-trip tests.
- `band.rs` — provisional deterministic `PosturePolicy` + `CapabilityThresholds` derived from the
  existing `PriceTable` / `loadout::remaining_cost_with_prices` canonical templates (player scale 1,
  team scaled by assumed roster size), capability distribution over `full`/`half`/`force`/`eco`,
  uniform-band overlap → posture distribution and abstention to `unknown` below threshold. This is
  explicitly marked provisional, not ground truth and not purchase-intent truth.
- `coherence.rs` — deterministic band sanitization/constraint layer: ordered bounds, finite
  values, non-negativity, per-player/team money caps from `RuleTable.money_cap` (scale 1 or roster
  size), conflict/constraint recording, additive `team = sum(player)` coherence: complete roster →
  intersect/tighten team and player interval bounds conservatively; partial roster → preserve named
  player bands and hold an explicit `unknownSlotMetrics` residual band per metric (point `None`, no
  naive subtraction); disjoint bands → record conflict, widen team band to hull and downgrade
  confidence instead of forcing a number.
- `assembler.rs` — `UnifiedAssembleInput` + `assemble_unified_baseline` deterministic baseline
  assembler over: existing `EconomyEstimate` team/player inputs (legacy adapters), normalized
  `RoundObservationSnapshot` roster/direct observations, deterministic half-start rules and price
  table. It builds scoreboard-like rows sorted by slot/identity, creates provisional rows for
  observed roster identities, applies exact direct facts only for `Source::Gsi`/`Source::Manual`
  freeze-end cash/equipment/pre-buy/spent (vision/OCR values do not become exact facts in this
  slice), applies half-start `preBuyMoney` rules, sanitizes/coheres team+player bands, derives
  posture/provenance/coverage/unknowns/versions, and records conflicts/constraints/input versions.
  Partial rosters keep explicit unknown slots (default roster size 5 is an explicit config
  assumption, not ground truth); unknown slots are never fabricated into named players.
- `evidence.rs` — causal kill-evidence claim compiler scaffold: versioned `EvidenceView`/
  `KillClaim`/`ClaimActor`/`WeaponClaim` with observation windows, phase, round-boundary
  alternatives, actor side context, killer/victim/weapon/modifier/field confidence, raw provenance
  and explicit unknowns. Repeated correlated sightings collapse into one claim using max confidence
  (never multiplication); conflicting claims/victims/self-identities are preserved and flagged;
  `compile_round(round, as_of_ms)` excludes future observations. Existing assist metadata is kept
  only as non-economic audit/safety data (assister never merged into killer / never awarded kill
  money); no assist economy logic is modeled.
- `evidence_factors.rs` — deterministic economy factors derived from compiled kill claims:
  resolved victim death → personal-save impossible with team recovery kept uncertain; weapon
  observed at kill → use-at-moment only (never purchase/possession/survival proof); kill reward →
  resolved killer only via versioned `RuleTable` weapon class; conflicted/unknown claims withheld
  from known reward totals; unique resolved victim deaths by side when side context is consistent;
  unresolved identity/side/reward unknowns preserved. Missing evidence never becomes
  survival/save.
- `assembler.rs` — additive `assemble_unified_baseline_with_evidence(input, config, Option<&EvidenceView>)`
  attaches derived kill-evidence factors as assumptions/conflicts/unknowns/coverage source and
  diagnostics notes without mutating bands or ledger; `assemble_unified_baseline` calls the same
  path with `None` so prior behavior is unchanged.
- `mod.rs` + `economy_estimation/mod.rs` — module exports and re-exports; no runtime/protocol/UI/
  vision/ledger behavior changes.
- Tests: 15 initial baseline tests in `band.rs`, `coherence.rs`, `assembler.rs`, 7 causal
  kill-evidence compiler tests in `evidence.rs`, 6 factor-derivation tests in `evidence_factors.rs`
  and 1 assembler evidence-diagnostics test covering resolved death/weapon-use/reward, unknown
  identity/weapon/teamkill/suicide/conflict withholding, side-context unknowns, assist non-reward
  invariant, causal cutoff, diagnostics attachment and no-band-change behavior.

**Verified locally:** `cargo test --locked -p gegenschlag-engine --lib
core::economy_estimation::unified` (29/29 passing), `core::economy_estimation::observations`
(8/8 passing) and `rustfmt --check` on the changed files.

**Limitations / deferred (not done in this slice):** no protocol/snapshot/UI/companion wiring or
feature flag yet; no eval harness/report adapter yet; no new joint particle/ensemble/mixture-of-
experts inference (experts are still consumed as inputs); no interval `pre = post + spent` / multi-
variable propagation (only sanitization + additive team/player coherence); no residual inference
for unobserved but named rows in partial rosters (left to later joint layer); direct facts only
GSI/manual at freeze-end (vision/OCR facts deferred to evidence compiler/calibration); roster size
assumed config default 5 (short-handed/active-count modeling deferred); no vision/OCR/identity/timing
schema changes yet (task A); no scoreboard snapshot/bracket object yet; compiled claims/factors
are not yet wired into the joint ensemble/evidence likelihoods (assembler hook is diagnostics/
annotations only, no band mutation); no direct segmentation/OCR stage ingestion yet; no calibration
fixtures changed/refit; old estimators/ledger tests untouched. Parent review remains required before
default rollout.

### 2.6 Implemented follow-up slices (2027-01-02)

- **Expert mixture + contract/UI:** deterministic context-weighted expert mixture replaces hard
  default arm selection while all experts/calibrations remain registered/callable; additive
  `economyUnified` snapshots are shaped/rendered in the main companion and compact pop-out
  (`unified/ensemble.rs`, `economy_runtime.rs`, renderer modules/tests). AdaptivePolicy remains
  diagnostics/feedback state and explicit strategy requests still bypass the mixture.
- **Joint team+player posterior (`unified/joint/`):** seeded sample ensemble over active known and
  explicit unknown roster slots; team metrics are the derived sum of the same sample's slots;
  exact team priors/rules are hard sum constraints; expert mixture/rules/observations form the
  prior; unknown-slot residual bands are latent aggregates, never naive subtraction/fake rows.
- **Single causal evidence + scoreboard update:** compiled kill factors (resolved victim death/personal-save
  impossibility without team weapon loss, weapon-at-kill as use only, resolved-killer reward with
  assisters excluded, conflicted/unknown reward withheld) are applied once to the joint state;
  scoreboard brackets collapse correlated duplicates, use confidence-scaled freeze-end monetary
  likelihoods (mid-round money is not post-buy fact), cross-check cumulative KDA monotonicity/death
  deltas, and preserve conflicts. Baseline assembler remains explicit fallback for sparse inputs.
- **Bands/posture/provenance:** player/team bands and postures are derived from the same posterior
  samples; `versions.estimatorVersion`/`method` identify the joint path; diagnostics expose
  conflicts/constraints/unknown-slot residual bands/evidence notes.
- **Evaluation/calibration/forecast:** `unified-economy-eval --predictor baseline|unified-mixture|unified-joint`
  adds single-expert, expert-mixture and joint-posterior pipelines across evidence regimes;
  aggregate-only band calibration fixture
  `fixtures/economy-foundation/unified-band-calibration-2026.01.json` is loaded by the mixture/joint
  policy (provisional 12-demo local subset provenance/sample counts; no raw rows/identities), with
  `--calibration-out` derivation; `economy.forecast` and foundation forecasts consume unified
  joint-posterior team/player bands while retaining rules/outcome/interval models as versioned
  priors. Existing legacy estimator/calibration fixtures remain untouched.
- **Joint-sample forecast propagation (horizons 1..4, 2027-01-02):** `joint` exposes deterministic
  weighted slot samples (`assemble_unified_posterior_with_samples` / `JointPosteriorSample`) and
  `unified/forecast.rs` maps them to exact current-round sample estimates while keeping unknown
  slots in team totals and known-only player rows. `RuleScenarioForecaster::forecast_with_joint_samples`
  runs the deterministic scenario rules for each weighted sample (bounded deterministic systematic
  thinning to `JOINT_FORECAST_SAMPLE_BUDGET = 32`, or
  `JOINT_FORECAST_MULTI_HORIZON_SAMPLE_BUDGET = 16` per multi-round path), aggregates branch/expected
  team+player metrics/tags from the propagated samples, and preserves branch behavior-prior
  intervals and per-step expected interval calibration. For horizon > 1 every `horizon_steps` entry
  is aggregated independently across samples, terminal branches/expected mirror the final step, and
  the band path is used only when samples are absent or sample step shapes are incompatible. Live
  foundation and `economyRuntime::forecastSubjects` wire paired side samples for team/player
  subjects. Tests cover determinism, causal future-history invariance, team↔player forecast point
  coherence, preserved dispersion, unobserved-outcome branch aggregation, multi-round step
  propagation/coherence and runtime integration. Companion and compact popout render projected
  forecast scoreboards (`Next-round estimated scoreboard` / `Projected scoreboard`) from the
  selected horizon's expected branch: per-player next cash/gear/buy-outlook/confidence rows plus
  per-team next cash/gear/spend/readiness/win-probability summaries, with explicit unknown-slot
  inclusion in team totals and no fabricated unknown rows. Multi-round projections use horizon-aware
  labels (`Round N projected scoreboard`, `Multi-round (horizon H)` / `RN · HH`).
- **Lightweight semantic review harness (narrow corpus, no training):** `--review-out <dir>` streams
  `rounds.jsonl` (one record per demo/round/side/regime with consolidated team+player estimates
  side-by-side demo truth, deltas/band coverage, identity/roster status, round context and compact
  evidence/provenance) plus deterministic `review.md` with the top `--review-top` discrepancies
  ordered by a heuristic inspection score. No aggregate accuracy gates/LODO/calibration refit.
  `vision_prepass.rs` leaves an OCR-free deterministic seam (killfeed Stage 1 detection + Stage 2
  segmentation, scoreboard pixel detector) and `ReviewEvidence.visionPrepass` slot for future
  GSI/OBS/OCR observation lanes; actual OCR parsing/models are not triggered.
- **Remaining (separate validation/iteration):** full-corpus/LODO held-out comparison and fixture
  refit (only if later judged useful), calibrated OCR/vision likelihoods and live vision bridge,
  optional joint smoothing, policy/default rollout gates and short-handed/bot/disconnect
  roster-rule calibration.

---

## 3. Joint team + player math/model options

### 3.1 Requirements

1. Represent belief over **team and individual players jointly**, with team total explicitly tied to
   player states (sum of player cash/equip/spend over active + latent unknown slots).
2. Consume heterogeneous causal evidence with provenance/confidence/timing without double counting;
   support exact observed facts and rules constraints.
3. Handle partial rosters, unknown/unresolved identities, drops/recoveries/possessions, assists and
   deaths; downweight impossible/near-impossible scenarios, preserve conflicts/unknowns.
4. Produce calibrated marginal bands for team/players and coherent joint summaries (correlations,
   team-vs-player consistency), fast and deterministic enough for cached live refresh.
5. Allow existing experts/calibrations to plug in as priors/proposals and fallback.

### 3.2 Option A — Joint state-space ensemble / particle filter with mixture-of-experts prior

**State per sampled particle (for a side):**

```text
RosterAssumption: active slot count/list + identity assignment / unresolved slots (0..5 standard;
                  possibly fewer active for disconnect/unsupported cases)
Per slot i:      cash/pre-buy/post-buy/spent, equip_value,
                 inventory/loadout summary (primary/secondary/gear/utility counts),
                 last_known_weapon(s)+confidence, possession/carry hypotheses
                 alive/survived/died/unknown for previous/current round,
                 dropped/recoverable contributions (latent recovery linkage)
Shared latent:   structural intent/buy tag, shared spend/affect propensity,
                 latent planter/defuser slot if identity unknown,
                 recovery/transfer latent variables, shared team error factors
Derived team:    sum/aggregate per rules (cash/equip/spend) from the same slot states
```

**Generative/update loop per round/phase:**

1. Initialize/mixture-propose from experts (particle behavior model, generic mean-field,
   static prior, rule bounds; optional smoothing prior for replay) according to context weights.
2. Apply deterministic rules/constraints (half resets, income recurrence conditioned on round
   outcomes, caps, active roster count, personal-death save/impossibility).
3. Compile causal evidence factors (kill claims/deaths/awards/weapon use, scoreboard rows/bracket
   deltas, GSI direct facts, manual facts, round outcome/bomb) and update particle weights once
   (or deterministic measurement conditioning for exact/Gaussian factors); record conflicts/
   effective evidence coverage.
4. Project/clamp/reject hard-impossible particles; resample deterministically only as needed
   (systematic/residual with fixed seed and deterministic ordering; or use unweighted deterministic
   ensemble conditioning to avoid degeneracy, preserving diversity).
5. For queries: team/player bands from the same weighted particles; covariance/correlation can be
   computed for diagnostics/constraints; conditional queries (e.g. team given one player observed)
   are naturally answered by the same weighted set.

**Pros:** reuses existing particle backbone/behavior models; handles nonlinear caps/rules;
naturally joint across players via shared latent and rules; supports continuous cash/equip; direct
sampling for bands/probabilities; deterministic seeded; can mix expert proposals; incremental.
**Cons:** particle degeneracy/weight variance under many exact observations; needs careful mixture
proposal + deterministic resampling; partial roster/identity latent can multiply state complexity;
calibration still required; factor graph-like exact conditioning is approximate.

### 3.3 Option B — Factor graph / hierarchical Bayesian constraint model

Variables per round/player: cash, spend, equip/loadout, weapon possession/carry/recovery, alive/
death state, identity assignment, latent team intent/planter/defuser; factors:

- deterministic rules (cash recurrence `pre_next = clamp(end_cash + income, 0, cap)`,
  half reset, spend feasibility, income lines),
- behavioral priors `p(spend, loadout | cash, context, latent intent)` from existing models/
  fixtures,
- observation likelihoods for killfeed/death/weapon/scoreboard/GSI claims (with identity ambiguity
  handled by discrete identity variables/factors),
- team–player sum factors: `team_cash = Σ_i player_cash_i` (and equip/spend), shared team latent
  factors (team intent/recovery propensity) linking players,
- event/death/recovery factors (victim dead → no personal save; dropped weapon may transfer to
  another slot with latent recovery variable; no double-counting; assists do not create awards).

Inference: exact grid DP per player for small discrete tiers + loopy belief propagation / mean-field
or particle/Gibbs for continuous cash; post-match smoothing can use exact-ish grids/DP as current
`smoothing.rs` does. Could be applied first as a lightweight **constraint/conditioning layer**
around the ensemble (e.g. sum-factor reweighting/projection, exact conditional for team totals)
or later for full inference/post-match.

**Pros:** most principled evidence/uncertainty propagation and bidirectional team/player
conditioning; explicit constraints/conflicts; natural handling of unknown variables/identities;
steady-state exact inference possible on discretized grids; avoids particle approximation error.
**Cons:** implementation and calibration cost high (many factors/conditional distributions);
continuous cash/equip + team/player coupling blows up exact state space; approximate inference
tuning; latency/determinism complexity; large refactor if done first; harder to reuse existing
sequential particle code immediately.

### 3.4 Option C — Interval/constraint propagation with directional rules

Deterministic intervals for per-player/team cash/equip/spend/income, updated by rules and
observed facts/measurements; enforce sum constraints (`0≤P_i≤cap`, `T=ΣP_i`); reject impossibilities;
report guaranteed envelopes/fallback. Existing `RuleIntervalEstimator` / `BValue` is a starting
point; can add bound propagation between team and player observations (e.g. observed team total
bounds unknown players; observed player bounds tighten team total bounds).

**Pros:** very cheap/deterministic/explainable; ideal as hard envelope/conflict detector/fallback;
no sample variance; exact rule admits; can eliminate impossible scenarios outright.
**Cons:** no calibrated probabilities/confidence; dependency erosion makes intervals very wide
(current rule interval team cash widths ~$60k); cannot rank likely scenarios or provide band
confidence; not sufficient alone for product bands or mixture learning.

### 3.5 Option D — Team-total hierarchical + share/allocation model (hybrid variant)

Model team total distribution `p(T | evidence)` and player shares `p(π_i | team intent/context,
player evidence)` with `P_i = T · π_i` (plus inventory classes), constrained by direct player
observations via Bayes. Existing smoothing uses a related shared team spend factor + proportional
allocation. Pros: cheap, directly couples team/player, handles unknown slots naturally; cons:
proportional allocation can be wrong for player-specific evidence/drops/deaths; needs careful
constraints/outliers; better as a **structured proposal/prior** or a fast fallback than the sole
model.

### 3.6 Comparison and recommendation

| Criterion | A: joint ensemble + mixture prior | B: factor graph/hierarchical | C: interval propagation | D: team-total + shares |
| --- | --- | --- | --- | --- |
| Team↔player bidirectional constraints | Yes via shared particles/sum-derived team + observation factors | Strongest/explicit factors | Bounds only | Yes (via team total + shares) |
| Partial rosters / unknown slots | Explicit roster latent + slots; manageable | Explicit variables/factors; clean | Easy bounds | Natural through shares/unknown slots |
| Evidence/no double counting | One likelihood after expert prior mixture | Explicit observation factors | Facts only | One likelihood over T/shares |
| Probability/calibrated bands | Native samples + calibration | Native (with inference approximation) | No probabilities | Native if distributions used |
| Implementation risk/complexity | Moderate; extends existing particle | High; new inference stack | Low | Low–moderate; risk of allocation bias |
| Live latency/determinism | Good with deterministic seeded ensemble/caching | Needs tuning/approx; can be slower | Excellent | Good |
| Reuse of existing experts | Excellent (priors/proposals) | Good (as factors/priors) | Excellent | Good (shares proposal) |
| Handles drops/recovery/possession | Requires extra latent fields/factors but doable | Natural | Hard/coarse | Coarse unless extended |

**Recommended initial increment (A + C):** Build a **joint ensemble** extending the existing particle
state to carry the full unified joint state, with team totals derived from the same samples, and a
**deterministic interval/rule constraint layer (C)** for hard bounds, impossible-scenario rejection,
fallback and conflict detection. Existing experts feed a **context-conditioned mixture prior**
(particle behavior proposal + generic-rules mean-field/static prior + rule bounds; smoothing as
post-match prior). Apply evidence once via a shared likelihood/constraint update. Add D-like
structured proposals later if useful; move toward B/hierarchical factor conditioning for
team-total↔player-share tightening and post-match smoothing once evaluation shows where particle
approximation hurts. Fallback to C/generic-rules/interval with explicit `basis=deterministic_rules/
calibrated_prior` and unknowns when the ensemble cannot run or evidence is too sparse/conflicting.

**Why not just multiply/average expert posteriors?** Experts overlap heavily (same behavior
fixture, same rules/evidence). Averaging posteriors double counts shared evidence and correlations
across players, destroys uncertainty calibration, and can make team/player totals inconsistent.
Mixture-of-experts must combine **priors/proposals/transitions** before the single evidence update
(or use matched weights with explicit evidence deduplication).

### 3.7 Worked numeric / qualitative examples

Illustrative numbers only; exact values depend on models/evidence.

**Example 1 — One player observation tightens team and unknown teammates (partial roster).**
Suppose enemy side has 3 resolved players A/B/C and 2 unresolved slots; prior joint particle
ensemble produces team post-buy cash band ~[$14k, $22k], with A prior ~[$2k,$5k], B/C similar and
unknown slots ~[$2k,$5k] each. A scoreboard/spectated row (high confidence) observes
`A post-buy = $4,500, equip = $3,900`.
- A's band tightens around $4,500 (residual row/measurement uncertainty) and equip around $3,900.
- Conditional on that observation, every sample's team total `T = A+B+C+U1+U2` includes A=$4,500, so
  the team band shifts/tightens (e.g. ~[$15k, $19k]); correlated unknown-slot/income expectations
  reweight.
- It does **not** update unknown players by subtracting `$4,500` from a point team total; the
  residual remains distributed over unknown slots with uncertainty. If A's observed spend was
  $0/dead/unknown, team spend/carry linkage reflects A's sample state.
- If the row is partial (only A present) and team total is observed at $17k, the joint belief
  conditions on both `ΣP_i = $17k` and `A=$4,500`, giving B/C/U bands with negative/correlated
  uncertainty (e.g. U1~[$2k,$5k], U2~[$2k,$4.8k], constrained sum ~$12.5k), and flags conflict if
  observed A + minimum possible others > observed total.

**Example 2 — Death/drop/recovery and weapon observed at kill.**
Round 7: killfeed confirms enemy K killed own player T1 with AK-47 (weapon use observed at kill
time). Particle update:
- Victim T1 (own team) is dead: personal save of T1's primary/equipment impossible; T1's
  next-round personal carry probability for primary → 0 for that round (but T1 respawns alive next
  round with rules income/new purchase distribution). Team weapon inventory retains a latent
  "possibly dropped/recoverable" mass: if T1's primary was known AK, team's probability of retaining
  an AK through recovery by a surviving teammate is modeled explicitly (e.g. 0.2 prior, updated by
  observations of a teammate with an AK surviving/observed pickup), not set to 0 or auto-transferred
  to a named player. Team equip band widens/keeps mass rather than deterministically decrementing.
- Killer K's possession hypothesis gets an AK-present-at-time observation with killfeed/icon
  confidence; K's kill award income is credited by weapon class on outcome commit/round facts (not
  as purchase proof). If K survives with no contradicting evidence, K's next-round carried-primary
  probability rises (e.g. saved-candidate mass) and team equip band reflects that correlation. If K
  later also dies without recovery observation, K's personal save is impossible and the weapon joins
  the dropped/possibly-recoverable pool; team inventory may lose/retain it with uncertainty.
- If later a teammate K2 is observed surviving with an AK, the same team-AK hypothesis can be
  explained by recovery/loot; the joint model avoids asserting two unique AK assets were purchased
  unless money/equip evidence supports it.

**Example 3 — Assist only / killer ambiguity.**
Kill row shows killer K, assister A, victim V, weapon M4A1-S. K receives kill award (if kills are
observed/awards applied); A gets **no** kill reward and is not treated as killer; A's cash band is
unchanged except indirectly via any independent observation. If OCR cannot distinguish K vs A/role
order or identity confidence is low, keep both candidates/unknown; do not collapse A into K or
award kill money until resolved/round facts support it; preserve assister evidence for identity/
cross-check only.

**Example 4 — Team total constrains unknown player; impossibility elimination.**
Scoreboard snapshots bracket a round and show team post-buy total = $12,000; one player's row shows
post-buy = $4,000 and another player's row says $9,500 at the same moment (assuming both high
confidence). The joint model detects `$4,000 + $9,500 > $12,000` (plus nonnegative other players)
as a hard contradiction (unless the team total is stale/from different moment). It records a
discrepancy, tempers/downweights the conflicting rows (based on source/staleness/confidence),
retains alternative hypotheses, and outputs widened bands/unknown rather than silently forcing
negative cash or zeroing unknown players. By contrast, a player observed with an AWP ($4,750) while
their cash band was low is **not** impossible (teammate drop/loot/prior error): the weapon
observation is retained and the cash/possession hypothesis is updated, with a discrepancy note if
income/cash evidence strongly conflicts.

---

## 4. Evidence update rules and gameplay scenarios

### 4.1 Evidence claim model and general update rules

- Every claim carries: source/channel, producer/model version, observation timestamp/window
  (`observed_at`, event-time interval), round/phase association (and boundary alternatives),
  identities/candidate sets, per-field values and confidence (raw score plus calibration version
  once measured), raw evidence ids/raw tokens where available, direct vs derived flag.
- Claims are **deduplicated/aggregated into round facts/evidence factors**:
  - repeated sightings of the same row/kill/scoreboard snapshot collapse into one claim with
    effective confidence (correlated readings are not independent votes; corroboration is bounded);
  - conflicting identity or event claims remain as alternatives/conflict records;
  - only causal claims available at the cutoff are used for a live time/phase; late-arriving OCR
    updates historical/current state only after its capture-time context is applied and the
    projection is recomputed (never retroactively changes what should have been known earlier for
    evaluation/causal replay).
- **Precedence and conflicts:** direct GSI/local facts > manual (facts/preferences with conflict
  records) > calibrated vision/OCR evidence > inferred priors/rules priors — but precedence is not
  silent deletion: lower-priority claims remain in evidence/diagnostics and can inform uncertainty/
  cross-checks. Manual corrections are new records, never destructive overwrites.
- **Confidence calibration:** raw model/OCR confidence is not a probability; use calibrated
  source/field likelihoods per model/version/layout/tier once available from labelled capture
  data; until then use conservative bounded likelihoods and label them as assumptions. Scoreboard
  rows/brackets include staleness/time/phase and column/tab classification confidence.
- **One likelihood per underlying fact:** e.g. a death may be claimed by killfeed and scoreboard
  death delta; both are observations generated from the same latent death event, not two deaths.
  Combine via a joint/source-aware likelihood or corroboration factor that checks consistency and
  adjusts confidence, never multiply independent death likelihoods into extra probability or
  create duplicate deaths/awards. Similarly income and cash snapshot observations connect via the
  generative cash recurrence, not independent double-counted increments.
- **Hard constraints vs evidence:** rules/physical constraints always hold; evidences are
  likelihoods; illegal-but-possible events (weapon with low estimated cash, force buy) are not
  hard-rejected; only impossible states (negative cash, cap exceeded, dead player saving, team
  sum violation with all rows certified direct/same phase) are rejected/tempered with explicit
  conflict and alternatives where source may be stale/noisy.
- **No future leakage:** at freeze/buy phase only pre-freeze/current freeze evidence is used;
  current-round outcome/kills/bomb details are consumed for next-round/final forecast only after
  the round is over/causally observed. Demo ground truth never enters live features.

### 4.2 Scenario table

Tags: **P** = player belief change, **T** = team belief change, **?** = must remain unknown/
conflict. "Awards/income" reference the versioned `RuleTable`/ledger semantics (`docs/rules.md`).
All changes are posterior/constraint updates within the joint model, not direct ledger edits.

#### A. Round lifecycle and deterministic accounting

| # | Scenario / evidence | Player belief update | Team belief update | Must remain unknown / conflict / notes |
| --- | --- | --- | --- | --- |
| A1 | Half/OT start detected (rounds 1,13,25,28,31,…) | Active players reset: exact pre-buy start money ($800 regulation / $12,500 OT per `RuleTable`), loadout cleared, alive for new round; side swap between halves tracked as identity-stable/side-temporal | Team pre-buy exact = start × active player count; equip/spend/carry reset to zero; dropped/previous-round items do not carry | Active roster count if unresolved/short-handed; `economy` rules version; halftime score/economy reset; unknown/absent slot count remains explicit |
| A2 | Freeze-end buy, no direct observation | Player spend/loadout posterior widens per behavior prior; dead/survivor carry state matters; no exact cash | Team totals correlated via shared team latent/intent/spend factors; no sum of independent means; buy tag distribution | Hidden spend/loadout; behavior domain shift; team tag uncertainty; never treat missing observation as no purchase |
| A3 | Buy-phase scoreboard/GSI row for a player (post-buy cash / equip observed) | Direct observation tightens that player's post-buy cash/equip (with source/field confidence); pre-buy/spend constrained by `spent = pre - post`; loadout/equip linkage updated | Because team = sum of same samples, that player's observed value constrains team and correlated unknown slots (and total if team row observed) | Fields not observed (e.g. equip hidden); row identity/confidence; if snapshot is mid-round/current cash, do not treat as post-buy without phase/timing adjustment; conflicts with other sources recorded |
| A4 | Equip-only observation (money hidden) | Equip/loadout/tag belief tightens; cash remains behavior-prior wide | Team equip/tag improved; cash unchanged except through behavior correlations (`equip` ↔ `spent`/intent) | Cash/post-buy money remains uncertain; price-sum ≠ observed equip semantics (docs: naïve sums match ~56.6%) |
| A5 | Round outcome win/loss + loss streak/score state | Rules income for next round changes per player (win reward objective/elimination, loss bonus ladder/first-loss, timeout-zero, plant/defuse/etc.) conditioned on role/alive/attribution | Loss-bonus tracker updates deterministically; team total income distribution narrows; next-round pre-buy forecast changes | Kill awards/T deaths/planter-defuser identity/objective reason/timeout attribution may be missing; keep unknown components explicit |
| A6 | Bomb planted/defused/exploded or time expiry | Objective reward ($3,500) vs elimination/time ($3,250) per rules; planter +$300 / defuser +$300 if identity observed, else latent slot attribution; T planted+defused loss +$600/player per rules; alive T timeout-no-plant income rule per `RuleTable`; victim deaths from explosion/bomb count as deaths | Team-level income lines deterministic given observed facts; planter/defuser/team bonuses/CT T-death bonus update team/player correlations | Planter/defuser identity if not observed; timeout-vs-elimination if reason missing/ambiguous; late bomb ticks/after-end events must be assigned by timing rules (known past edge cases); `round.bomb` lag vs OCR preserved as conflict |
| A7 | CT team kill bonus per T death | Every CT player's income gets team-wide bonus per rules (correlated across players; death count posterior matters) | Team bonus depends on unknown/observed T death count; missing killfeed/scoreboard yields distribution/uncertainty | T death count if unobserved; teamkill/world/suicide/bomb deaths impact whether they count under rules; do not hardcode rough-note values, use `RuleTable` |
| A8 | Side swap at halftime/OT | Identity persists, side field changes for economy; economy reset at half; per-player history across sides still informs behavior priors cautiously | Team re-anchored to new side; roster/team identity distinct from side | Identity/side assignment errors; don't create new players for same identity or carry old side economy across reset |
| A9 | Non-competitive/warmup/menu/demo/post-game mode | Ignore evidence; no player update | Ignore; record gate decision | Never mutate live economy from gated frames; mode support/unknown |

#### B. Killfeed, deaths, weapons and assists

| # | Scenario / evidence | Player belief update | Team belief update | Must remain unknown / conflict / notes |
| --- | --- | --- | --- | --- |
| B1 | Killfeed confirms enemy K killed victim V with weapon W (identities/sides confident) | V death in round: personal save/carry of carried weapon impossible this round; respawns alive next round with rules income/new buy; K gets kill award by weapon class (applied to cash/income via rules, not as purchase proof); K weapon-use evidence updates K's possession-at-time hypothesis; if K already died, posthumous kill still valid | V's dropped weapon contributes to latent team recovery pool (team inventory not automatically lost); K's observed weapon class informs K's carry/team equip distribution; team death count updated | Purchase/original ownership/survival of W not proven; `W` OCR/icon class may be unknown/ambiguous; recovery/reassignment unknown; if K identity unresolved, award attribution is latent/unknown; maps kill award via versioned taxonomy |
| B2 | Kill row has assister A (possibly multiple assists) | A is not killer: no kill award, no killer-fired-award change; may corroborate A's identity/presence/team; assist stat evidence separate | No team confusion between A and killer; kill count/death count unchanged by assist existence | Assister identity/order ambiguity; never collapse assister into killer or treat assist as extra kill (ADR-005; `ASSISTER_IS_NOT_KILLER=true` in killfeed OCR; assists pay no reward) |
| B3 | Victim death observed multiple times / duplicate killfeed frames | Single death claim (dedup); confidence not multiplied across correlated frame sightings | Single loss/income event; no duplicate awards/team death count | Duplicate vs distinct kills in same round (one death per player per competitive live round); conflicting killers/weapons flagged; scoreboard death delta cross-check |
| B4 | Killer/victim OCR low confidence, unresolved/ambiguous identity, wrong side, or malformed row | Keep candidates/unresolved; do not assign death/award to wrong named player; if later identity/scoreboard resolves, recompute/re-attribute with provenance | Roster unknown slot/death count distribution widens; `evidence.rs` rejections/side/duplicate checks retained | Unknown identities, killer/victim pairing, side mismatch/teamkill vs OCR error; never invent identity/award; conflicting candidates preserved |
| B5 | Killer already dead then posthumous grenade/molotov kill | Valid kill and kill award for killer (rules credit kill awards at kill time); still update victim death and killer's prior death | Weapon/utility evidence from killer; death count/award team totals | Exact kill timing/ordering if unavailable; don't reject valid posthumous kills solely because killer is dead; if no timing, boundary/order uncertainty explicit |
| B6 | Victim dies early/late/after round end (killfeed or outcome) | Victim cannot personally save/dropped; if death after end tick, assign to correct round per timing rules; post-round kills can pay awards/affect income; late kills don't create next-round death | Team may still recover dropped weapons; late kill awards/income assigned to previous round's total if before next-round boundary | Exact event time window/round boundary ambiguity; lingering rows in freezetime/over; post-game rows excluded; never drop genuine round-ending kill |
| B7 | Weapon W observed at kill time; killer later survives / dies / observed with different weapon | Weapon-use observation: proves W in killer's hands at kill moment (subject to confidence), not purchase or start-of-round possession. If survives with no contradicting evidence, carry-over probability rises (saved-candidate, not confirmed); if later dies, personal save impossible and W joins possible dropped/recoverable pool; later different weapon does not prove previous rifle dropped (secondary/swap) | Team equip/inventory possibility mass tracks holder + recoverability, correlations across slots; no unique asset assumption for same weapon type | Purchase vs pickup/drop/teammate weapon; pickups/swaps; whether W was carried into next round (`CONFIRMED` only with direct next-round inventory observation per ADR-005); low-confidence icon/taxonomy |
| B8 | Teammate (or enemy) recovers a dead player's dropped weapon; survivor observed with same weapon type | Dead victim still cannot personally save; observed surviving holder gets possession hypothesis/carry confidence; recovery link latent | Team may retain weapon count (recovery mass increases/shifts holder); avoid double counting two unique rifles if one dropped/recovered and same type observed | Which physical weapon/instance; original owner; whether holder already owned/bought one; pickup timing; observation of survivor/identity confidence |
| B9 | Weapon icon unknown/ambiguous or between reward classes (e.g. XM1014/Sawed-Off etc.) | Kill award distribution over valid classes or unknown if class truly unknown; weapon-use evidence weak/unknown; do not force a class | Team award/loadout/equip uncertainty reflects ambiguity; preserve raw template/token | Never silently map unknown glyph; verify reward classes from versioned taxonomy/rules (`rules.rs`); if classes have same reward can share reward but preserve raw; don't assume all shotguns same semantics |
| B10 | Killfeed weapon observed but player estimated cash low/unable to afford | Keeps weapon-use observation; player cash/equip purchase prior/posterior widens/reweights; flag discrepancy (could be drop/loot/prior error/income unseen) | Team loadout/equip distribution reflects weapon evidence; team cash may shift if purchase explanation is less likely | Do not eliminate weapon observation or force cash to fit; ADR-005: "couldn't afford AWP" may mean estimate wrong or teammate dropped it |
| B11 | Teamkill (killer/victim same side) | Victim death/personal loss; killer penalty -$300 per rules if confirmed; not an enemy kill; killer award is negative/teamkill rule | Team cash/income includes penalty; enemy kill counters/CT bonus/T death counts exclude teamkill as rules dictate; death counts for victim still matter | Side mismatch could be OCR/identity error vs real teamkill; don't count as cross-team kill; preserve conflict if sides uncertain |
| B12 | Suicide / world / fall / environment / bomb death / unattributed victim-only row | Victim death (personal save impossible); no killer reward; if no killer observed do not invent killer | Team death count/CT bonus per rules for deaths any cause; dropped weapon latent recovery | Killer identity/award unknown/none; bomb explosion death may have no killfeed row; use outcome/bomb evidence; don't fabricate attacker |
| B13 | Killfeed miss / no death seen / killfeed absent for whole round | No death claim; player survival remains `unknown` unless independent death-count/scoreboard/next-round evidence establishes survived; carry/save prior stays uncertain/wider | Team band widens over unknown deaths/awards; next-round bands widen | **Absence of death ≠ survived** (ADR-007); do not convert missing kill to saved/carry certainty or zero death count; scoreboard death delta/next-round inventory can partially resolve later |
| B14 | Late/lingering killfeed row across round boundary or stale row in freezetime/over | Associate claim to previous round via capture timing/window if first seen near boundary; if new row during over/early freezetime treat as previous-round candidate (late kill), not next-round; don't create next-round death | Corresponding awards/income assigned to previous round; next-round state may reflect previous-round outcome only causally | Round-association ambiguity/boundary candidates; duplicate row lingering vs new kill; gameover/menu rows ignored; preserve window/alternative in evidence |
| B15 | Multiple/simultaneous kills, trades or impossible death counts (>5 deaths/team, duplicate victim death) | Deduplicate per victim; preserve kill ordering uncertainty; do not arbitrarily pair scoreboard death increments with kills | Death count constraints bounded by roster/rules; conflict/impossible flagged; no fabricated kills/awards | Teamkill/death-delta mismatch/OCR errors; scoreboard deltas are aggregate constraints only, no killer↔victim pairing from them |

#### C. Scoreboard, GSI, identity and timing

| # | Scenario / evidence | Player belief update | Team belief update | Must remain unknown / conflict / notes |
| --- | --- | --- | --- | --- |
| C1 | Scoreboard visible with names/sides (roster seed) | Creates/resolves match player identities (conservative constraints/aliases per ADR-004); side temporal; unresolved/ambiguous names remain candidates | Roster/active-slot belief narrows; team bands can link to identified players; unknown slots explicit | Row order/sort is not identity; truncated/similar names/duplicates remain unresolved; don't force 5-player roster if fewer/more rows visible; side convention/layout uncertainty |
| C2 | Scoreboard KDA cumulative snapshot (single or spanning multiple rounds) | Confirms cumulative kills/deaths/assists and player identity; cannot decompose into per-round events across arbitrary gaps; bracketed single-round deltas can constrain victim death/survival/kills | Aggregate constraints on team death/kill counts; cross-check killfeed; detect missed/extra events | Update latency/stale values; no killer↔victim/weapon inference; don't add cumulative totals to per-round ledgers; bracketing must be exact (between consecutive known snapshots around one round/known gap) or keep uncertain |
| C3 | Scoreboard KDA delta brackets one round and shows a player death | If delta=1 for victim/death count agrees with round context: raises confidence victim died (personal save impossible); if delta=0/consistent counts indicate survived, may promote `survived` only when timing/context/death counts agree (ADR-007); otherwise unknown | Death count/T death counts/CT bonus updated with confidence; conflict with killfeed flagged | If bracket spans multiple rounds or snapshots missing/stale, don't assign specific round; death count mismatch with killfeed records conflict; no killer identity/weapon from KDA; scoreboard row/lag errors |
| C4 | Scoreboard money row at buy-phase freeze end (complete rows) | Direct noisy observation of post-buy cash; if all rows observed, strong per-player tightening; row identity confidence; possible OCR value error | Team sum likely pinned/tightened; team pre-buy/spend inferred via joint model/rules; cross-check with income/behavior | Mid-round vs buy-phase semantics: only treat as post-buy at freeze; OCR units/column ambiguity; if team total conflicts with roster row sum, conflict/temper |
| C5 | Scoreboard money/equipment rows partial/occluded or missing some players | Only supplied players' posteriors tighten; absent rows remain prior/uncertain (not zero) | Team posterior conditioned on subset; unknown players remain latent with priors; no claim that team total equals observed subset | Don't extrapolate observed rows as team total; unknown/occluded rows; column-specific confidence; row identity unresolved not assigned to arbitrary slot |
| C6 | Scoreboard money/equipment captured mid-round/live (current cash, not buy-phase), or stale/lagged | Treated as `current cash` observation with time/phase likelihood, not freeze post-buy; reconcile with income/kill rewards/spending timing if evidence supports; stale value downweighted | Team current-cash distribution updates; team post-buy/spend only via generative rules/state, not directly equated | Cannot infer buy-phase spend from mid-round cash alone; OCR/lag/update latency; cash delta causes unknown if events not time-correlated; unexplained deltas recorded discrepancy |
| C7 | Scoreboard row money/equipment conflicts with GSI local/spectated direct observation | Precedence GSI direct > manual > vision; conflict recorded; vision likelihood tempered/downweighted; direct value anchored | Team band follows direct fact + joint constraints; conflict visible in unknowns/diagnostics | Never silently overwrite direct fact with OCR; if GSI actor scope uncertain (local vs spectated), resolve actor first; row may be stale/wrong player |
| C8 | GSI local player state (own team) exact: money/equip/weapons/alive/round stats | Local player known exact; constraints on income/loadout; cumulative local K/D weak public cross-check only | Own team sum tightens around local player + joint unknown teammates; enemy not affected by local enemy-block unless verified spectated actor | `player` block may follow spectated target while dead; never overwrite local anchor; local stats lag/actor scope; enemy side not observable from local block |
| C9 | GSI spectated enemy/teammate block | Direct observation for that observed player (identity must be verified; actor/scope tracked), tightens their cash/equip/weapons/alive | Team band tightens coherently via same joint state; other players unchanged except behavioral correlations | Don't assume allplayers section exists in live normal play; observer-only contexts gated; identity of spectated actor can switch; enemy GSI only while spectated |
| C10 | GSI heartbeat/update gaps, missing payloads or round outcomes; long no-evidence stretch | No observations for affected fields; player bands widen/branch over outcomes/deaths/spend; no zeroing/survival/save assumptions; unknown list grows | Team posterior widens (multi-round propagation of hidden spend/deaths/income); confidence drops/abstains when too sparse | Do not silently freeze prior as truth; uncertain round outcomes/loss bonus/kill awards; after long gaps favor explicit wide bands/unknown over false exactness |
| C11 | Round/bomb/phase conflict (e.g. GSI `round.bomb=planted` lags screen/OCR bomb event; late payloads; round boundary race) | Delay/uncertainty on bomb facts until resolved; don't prematurely finalize objective bonus/income | Propagate competing outcomes/income branches or widen; record discrepancy | Preserve both observations and temporal windows; don't force certain round state near boundary; handle overtime/half transitions carefully |
| C12 | Unknown/ambiguous identity, aliases, duplicates, half/OT side swap, disconnect/bot/reconnect | Unresolved players held as candidate/unknown slots; do not merge similar names or assign evidence to wrong player; known identities persist across side swap; short-handed active count explicit | Team sums include latent unknown slots/active count; no fake 5th player; team bands reflect roster ambiguity | Mode/unsupported/disconnect-bot rules unverified; identity reattribution on later resolve; ensures no double counting/merge errors |
| C13 | Scoreboard layout/tab/columns unreadable/misparsed (sort order changed, extra stats tab, money column ambiguous) | If field/column classification uncertain, preserve raw cells and do not assign values; no player/team update from unclassified cells | No team total/tag update from unclassified columns; diagnostics record parser/header uncertainty | Never conflate utility/flash/damage with K/D/A/money; row order not identity; sort changes handled by name/side anchors |
| C14 | Repeated OCR sightings/frames of same row/scoreboard state | Collapse into one claim/corroboration; confidence may rise with bounded corroboration, not independent multiplication; same-source repeated errors persist | Same event/observation applied once | Correlated errors across frames/model; confidence calibration per model/version; no double-counting deaths/money increments |
| C15 | Warmup/menu/loading/demo/spectator/invalid mode | Ignore/gate evidence; no economy update | Ignore; record gate decision | Do not leak menu/post-game rows into live economy; mode support/version gating |

#### D. Drops, transfers, partial rosters, manual conflicts and evaluation-only cases

| # | Scenario / evidence | Player belief update | Team belief update | Must remain unknown / conflict / notes |
| --- | --- | --- | --- | --- |
| D1 | Buy-for-teammate / weapon drop observed or inferred | Donor's cash/spend reduced by purchase; recipient weapon inventory/possession rises (origin `donated`); recipient cash not charged (unless separately observed); recipient may not have been able to afford it themselves | Team total cash/equip invariant except purchase value/spend; ownership distribution shifts between players; team loadout count consistent | Who paid vs received if only team total observed; origin/drop time; donor/recipient identity; don't infer purchase by wearer automatically |
| D2 | Dropped weapon recovered by teammate or left on ground | Dead owner cannot save personally; surviving picker obtains possession hypothesis (confidence from observation); original owner's inventory clears; if recovery not observed remain uncertain | Team may retain weapon (counts/hypotheses preserved, not auto-lost); latent recovery/ownership distribution | Physical asset uniqueness, pickup/swap, whether weapon saved/lost; observed survivor+weapon isn't `CONFIRMED_SAVED` without next-round direct inventory evidence |
| D3 | Multiple players seen with same weapon type / two AKs | No unique physical asset tracking initially; represent weapon counts/likely holders with quantities; don't infer unique asset IDs unless evidence | Team equipment count distribution avoids double counting recoverable + bought duplicates; correlations across holders | Asset identity/drop pickup ambiguity; if later upgrade to `WeaponAsset` optional model (ADR-005) keep out of initial scope |
| D4 | Teammate/enemy death with known inventory | Dead player personal inventory/possession clears for personal save; their known items move to possible dropped/recoverable pool with owner/drop uncertainty | Team equip value/count distribution updates via same particle states; other players' recovery probability participates | Whether teammate actually recovered; dropped weapon may still be on ground/lost; don't decrement team inventory deterministically |
| D5 | Disconnect/abandon/bot takeover/reconnect/short-handed team | Roster active count/identity confidence updates; absent player not treated as zero-cash named player; bot/abandon economy behavior unknown unless rules verified | Team sums over active/roster distribution; unknown slots/roster count explicit; widening | Bot/disconnect economy rules unverified (follow-up); do not force 5-player standard roster as fact; don't fabricate names |
| D6 | Manual override/correction (team average/player money/equip/tag/roster) | Manual player values become high-priority facts/preferences with provenance, source/confidence, conflict records; GSI direct wins over manual if conflict; manual team average is per-player average × active team size (not arbitrary total) | Team band updates coherently via joint constraint; conflict with vision/prior retained; historical/session scope caveat | Manual overrides are session-level not historical round-scoped in current engine; manual corrections don't erase original evidence; manual uncertainty/coverage still shown; validated schema |
| D7 | Conflicting sources/hard impossibility (e.g. team total < observed player row; negative cash; duplicate deaths; impossible roster >5; uncertain source) | Conflict record; downweight/disbelieve lower-confidence/stale source; widen player band/unknown; never force negative/zero | Preserve joint consistency constraints; output wide/unknown and diagnostics; choose no illegal point estimate | Don't silently pick one source; distinguish OCR/identity error vs stale phase vs real rule violation; all conflicts surfaced |
| D8 | Missing evidence for multiple rounds / behavior domain shift (friend-stack differs from 12-demo priors) | Bands widen as evidence ages; behavior prior still contributes but calibrated confidence lowers; OOD/assumption flag; no false precision | Team band widens; prefer transparent prior/interval fallback and abstention when evidence/coverage low; local calibration overlay when available (opt-in/local) | Calibration fixtures are corpus-specific; no unbounded online learning; record model/calibration version; fallback layers explicit |
| D9 | Own team vs enemy team evidence difference | Own team: local/spectated teammate GSI facts exact for observed actors; unobserved teammates still uncertain via joint model; enemy: no live local block; relies on priors/scoreboard/killfeed/spectated enemy | Same joint model handles both sides with different evidence factors/coverage; enemy bands generally wider; team totals coherent on each side | Don't leak observer/allplayers data as if live normal; own unobserved teammates not assumed zero; resolution/confidence per source |
| D10 | Late-arriving OCR/scoreboard correction after round/next-round already processed | Recompute projection deterministically from captured-time evidence; update current/future causal state if evidence was causally available before the later decision? For live decision audit, mark late arrival; retrospective replay/correction may update history without rewriting recorded live snapshots | Same joint state recomputation; conflicts/timing recorded; evaluation must distinguish causal replay vs retrospective audit | Late OCR is associated with frame capture time/window, never recognition completion time; don't let retrospective evidence leak into earlier live predictions in evaluation; explicit revision/provenance |
| D11 | Forecast/future-round observation | Future outcome consumed only after round causally ends; forecasts branch over unknown future outcomes using calibrated priors, not demo truth; next-round reset rules exact per branch | Joint team/player branch propagation; no using current-round outcome at freeze; future evidence only when it becomes causal | No live demo future leakage; forecast probabilities are calibrated estimates/speculative fallback; horizon coverage bounded/versioned |
| D12 | CS2 rules/patch change or unsupported overtime/economy variant | Re-derive from versioned `RuleTable`/price table/build; if build/rule version unknown, assumptions/fallback and lower confidence | Same; validation against rule tests/version locks | Do not hardcode rough-note rule amounts or assume old/current behavior without versioned tests/verification (ADR-009) |

---

## 5. Calibration & evaluation plan

### 5.1 Existing materials to reuse

- **Enemy-economy / foundation corpus & harnesses:**
  - `crates/engine/scripts/enemy-economy/{extract_ground_truth.mjs,extract_observables.mjs,calibrate_enemy_economy.mjs,evaluate.mjs,pilot_estimators.mjs}`
  - binaries `enemy-economy-eval`, `economy-foundation-eval`, `economy-smoothing-eval`
  - foundation scripts `scripts/economy-foundation/{analyze_corpus,calibrate_adaptive_policy,calibrate_interval_calibration,calibrate_future_outcome,calibrate_forecast_intervals,calibrate_smoothing_intervals,evaluate_forecasts,evaluate_smoothing,evaluate_session_smoothing,validate_real_session_smooth}`
  - committed aggregate fixtures under `crates/engine/fixtures/{enemy-economy,economy-foundation}`; local eval artifacts under gitignored `eval/`.
  - Known corpus scale: 12 demos / 249 rounds / 498 team-rounds / 1,647 kills / 35 players for the foundational calibration; 10-POV sensitivity subset exists; synthetic GSI corpus 18 demos / 384 rounds (0 OT rounds reported in coverage summary; maps dust2/inferno/nuke/ancient/cobblestone/anubis/overpass/cache) plus real capture/derived fixtures; `validate-economy-corpus.js` runs real engine protocol end-to-end (ground truth through `parserAdapter`, live/replay/smooth/observe).
- **Vision evidence/eval material:**
  - `scripts/vision-demo-groundtruth.js` + `src/lib/visionGroundTruth.js`; local ground truth 21 demos / 418 rounds / 3,108 kills linked to 18 synthetic + 5 capture sessions; 460 capture frames from 2 sessions; scoring/segmentation/name-cluster/icon/scoreboard eval reports under gitignored `eval/vision/`.
  - `core/vision/*` extraction/verification helpers and `crates/engine/scripts/vision/*` harnesses (killfeed parity/trace/scoreboard scan/rust parity).
- **Protocol/runtime tests:** engine/protocol integration tests, `scripts/check_contracts.py`, `contracts/demolab-contract.json`, fixtures `fixtures/protocol/slice*.jsonl`, session fixture `fixtures/sessions/slice6-session/`; `tests/economy-*.test.js`/renderer tests.

Do not commit raw demos/names/SteamIDs/raw eval rows; all committed fixtures stay aggregate/synthetic/versioned. Sample counts are corpus-specific, not universal truth.

### 5.2 New unified evaluation harness

Add an offline unified evaluation harness (extend `economy-foundation-eval`/`evaluate.mjs` or a
new script under `scripts/economy-foundation/`; local-only outputs) that evaluates the unified
facade against existing demo ground truth **and** the synthetic/real GSI corpus. Output a
machine-readable predictions schema containing both team and per-player unified outputs,
posterior distributions/quantiles, bands, provenance/weights/unknowns, evidence coverage, and
version ids. Reuse `evaluate.mjs`'s ground truth loader/metrics where possible.

**Required metrics (team and player separately; pooled + per-slice):**

1. **Numeric accuracy/uncertainty:** MAE, RMSE, bias, median AE, within-$ thresholds, interval
   coverage/mean width, quantile/CRPS/interval-score (proper scoring) for
   pre/post/spent/equip/next-round. Report per-player metrics only on resolved identities with
   explicit missing-coverage accounting (unresolved players reported separately, not scored as
   zero). Group by team vs player, side, enemy/own, round bucket, evidence regime, roster
   completeness, actual buy tag.
2. **Tag/band accuracy & calibration:** accuracy/confusion/macro-F1, Brier/log-loss, calibration
   curves/ECE for buy tags and posture bands (`could_buy`/`has_to_force`/`cannot_buy`/`unknown`);
   coverage-safe accuracy (abstention rate, selective accuracy vs coverage curve), threshold
   policy stability, calibration by context/evidence slice. Compare raw capability vs intent
   labels. Include Brier/log-loss for forecast outcome/planted classes.
3. **Coherence/impossibility metrics (new):**
   - sample-level invariant rate: team metric equals sum of player slots within tolerance in
     every output sample; zero negative/cap violations; zero dead-player personal-save claims;
   - team band vs sum of player marginal bands consistency checks; detect overly tight/wide
     inconsistencies;
   - impossible-scenario rejection/evaluation rate on synthetic known-impossible cases;
   - conflict/discrepancy recording rate vs ground truth/synthetic conflicts;
   - identity/unknown-slot handling: no evidence assigned to wrong player under synthetic
     alias/ambiguity/swap tests; unknown slots remain explicit;
   - causal-leakage canary: injecting future-round evidence must not change current/earlier
     predictions; deterministic repeat/checksum tests.
4. **Evidence contribution / ablations:** leave-one-source-out (public only, +killfeed,
   +scoreboard KDA, +scoreboard money, +GSI spectated, +each OCR field), noise sweeps (existing
   `killfeed_noisy`, `killfeed_heavy_noise`, scoreboard money noise/partial/sparse/equip-only;
   extend with real-OCR-derived error distributions when available), visibility/density regimes
   (scoreboard never/rare/dense; killfeed dropped/corrupted/assist/ambiguous; timing jitter/
   staleness/late OCR), correlated-duplicate-read tests; report marginal value per source and
   ceiling with oracle/perfect evidence (evaluation-only, never live input).
5. **Slices/domain shift:** leave-one-demo-out (LODO), leave-one-map-out, leave-one-session-out
   where available; synthetic GSI vs real capture; own vs enemy; side CT/T; pistol/early/mid/
   late/OT (add OT fixtures/synthetic segment — current synthetic corpus has 0 OT rounds); partial
   roster/short-handed; behavior regime OOD; per-demo/per-map spread and worst-slice metrics. When
   local friend-stack/live sessions become available (explicit opt-in/local), add a held-out or
   cross-validated local calibration slice and report whether priors or local data dominate.
6. **Offline mixture/contextual weighting evaluation:** using cached expert proposals/predictions
   and ground truth (no live feedback), compare:
   - each fixed expert, uniform mixture, global offline mixture weights, context-conditioned
     weights (hierarchical shrinkage; e.g. side/round/evidence regime/coverage), oracle best arm
     lower bound;
   - metrics: proper scoring/CRPS/Brier/log-loss, band accuracy/ECE, coherence, regret vs oracle
     (for offline analysis only), weight stability across LODO folds, failure slices, fallback
     frequency. Simulate any online adaptation only offline with bounded updates on cached streams
     and report drift/feedback-loop risk; do not enable live exploration by default. If a
     contextual bandit is used for a small policy/weight decision later, evaluate with
     leave-session-out replay/doubly-robust/IPS-style offline estimator and a safety constraint
     (never worse than fallback band on any slice beyond threshold), not on-policy live MAE alone.

**Causal/no-leakage evaluation rules:**

- Construct observations strictly causally per `(demo, POV/round/phase)`: features/evidence for a
  prediction include only observations available at/before that round's freeze/end cutoff (as in
  existing eval, extended with timing/phase for new claims). Never use demo ground truth, future
  outcomes, future scoreboard snapshots, or later OCR in live features.
- Explicitly test **future-evidence canaries** (inject a future kill/scoreboard/outcome observation
  and assert current/earlier snapshot identical), late/out-of-order OCR handling (capture-time
  association only), and replay determinism.
- Separate **evaluation-only oracle/perfect-evidence modes** from real modes; label outputs and
  reports clearly.
- Do not evaluate forecasts on the same rounds used for fitting future-outcome/weights without LODO
  splits; report both in-sample and LODO; keep outcome/band calibration LODO.
- New calibration fixtures must be aggregate-only/versioned (schema + version + config hash +
  provenance, no raw rows/IDs), generated by committed scripts; existing fixtures remain for old
  experts until superseded by versioned new ones. Do not hide retraining/refits of combined weights
  in embedded data without explicit version bumps/docs.
- Sample-size caution: report n per slice; avoid claiming universal accuracy from 12 demos/498
  team-rounds or 2 capture sessions; prioritize whether gains hold in LODO/map-held-out and
  synthetic-vs-real slices.

---

## 6. Phased migration / implementation roadmap

### 6.1 Smallest safe first steps (no behavior change)

1. **Freeze the design/contract in this plan** and get parent review on:
   band taxonomy thresholds/semantics, recommended joint ensemble increment, context mixture vs
   bandit interpretation, ADR-010 amendments.
2. **Evidence schema/timing audit + additive fields** (task A): **partially implemented** — optional
   timing/phase/frame/weapon-icon-confidence/modifier/raw-text/per-field-confidence/assist metadata
   fields added to normalized observations; `adapt_vision_batch` preserves them; `unified/evidence.rs`
   provides causal claim dedup/conflicts/round-boundary alternatives; `unified/evidence_factors.rs`
   derives death/save, weapon-use and killer-reward factors, and `assemble_unified_baseline_with_evidence`
   attaches them as diagnostics without changing bands. Remaining: scoreboard snapshot/bracket
   object, direct segmentation/OCR ingestion, and claim→joint-estimator evidence-factor wiring.
3. **Unified contract/types + legacy adapters in shadow** (task B): **partially implemented in
   this pass** — `core/economy_estimation/unified/` defines the versioned
   `UnifiedEconomyEstimate` scoreboard-like contract (player rows + team summary + posture/coverage/
   diagnostics), deterministic baseline assembler over existing `EconomyEstimate`/observation/
   rule inputs, team/player interval coherence/conflict layer, and 15 targeted tests. No default
   routing/protocol/UI change was made. Remaining: shadow adapter/opt-in diagnostic protocol field
   or eval adapter, and later expert proposal adapters.
4. **Evaluation harness/metrics baseline** (task C): add unified metrics/coherence/leakage/canary
   evaluation scripts against existing corpus/predictions (the unified contract in §2.5 is ready as
   target shape); reproduce current-arm baselines for comparison. Keep local outputs gitignored.

### 6.2 Core unified estimator phases (sequential after contracts/evidence)

- **Phase 1 — Evidence compiler + shared constraints/facts.** Implement `EvidenceView`/claims
  from `ObservationLedger`/vision/producers with timing/conflicts; extract deterministic
  facts/constraints from rules/ledger/`team_economy`; unify helper logic used by particle/rules
  experts where safe (shared kill/income/rule helpers) without deleting old code paths. Tests:
  synthetic claims/scenarios, dedup/correlated reads, timing boundaries, conflict records.
- **Phase 2 — Joint ensemble core + mixture prior.** Extend particle backbone to full joint state
  (explicit roster/unknown slots, per-player cash/equip/spend/weapons/alive/possession/recovery,
  shared team latent factors; team=sum samples). Implement expert proposal adapters
  (particle/generic mean-field/static/rules bounds/smoothing offline), context mixture weights
  initial versioned/transparent, single evidence likelihood/constraint update, deterministic
  resampling/conditioning, hard/soft elimination, conflict propagation. Tests: synthetic scenarios
  (partial roster, observed team total, death/drop/recovery, assists, kill weapon/reward, scoreboard
  brackets/mid-round, field conflicts, future-leak canaries, deterministic replay).
- **Phase 3 — Unified output/bands/facade + shadow comparison.** Derive team/player bands/posture
  from joint samples + versioned posture policy; output diagnostics/conflicts/coverage/unknowns;
  run unified vs old experts on cached corpus + synthetic/real GSI validation in shadow; report
  metrics/regressions. Only after passing gates, route default `economy.estimate`/snapshot/
  companion through unified with feature flag/kill switch and legacy fallback (old fields/strategy
  ids retained).
- **Phase 4 — Forecast/smoothing integration.** Make `economy.forecast` consume unified joint
  belief/samples (propagate joint team+player samples through scenario branches; outcome model as
  versioned prior/expert; retain envelope/mixture modes/calibration versions); integrate
  smoothing post-match with shared evidence schema/joint constraints and fix documented
  independence/income-prior biases (or keep post-match explicit). Refit new unified calibration
  fixtures LODO/aggregate-only; keep old fixtures/versioning.
- **Phase 5 — Vision evidence bridge + local calibration.** Wire normalized killfeed claims
  (killer/assister/victim/weapon/modifiers/timing/identity), scoreboard snapshots/brackets
  (rows/columns/tabs/phase/confidence), and identity resolution into evidence compiler; run
  noise/ablation/causal harnesses on real capture corpus; calibrate OCR/field likelihoods from
  labelled captures/paired demos where available; bounded/opt-in local calibration overlays only
  after evaluation; expose model/version/health. Coordinate with vision agents; do not modify
  production vision segmenter/OCR files from economy agents without ownership agreement.
- **Phase 6 — Bounded online/local adaptation (optional, later).** Only after offline mixture
  calibration/monitoring: consider per-session/local behavior prior updates or bounded weight
  adaptation with explicit opt-in, versioning, caps, diagnostics, rollback; no unbounded live
  exploration/bandit default. Periodically revalidate fixtures/patches.

### 6.3 File/module-level touchpoints (likely)

- **Implemented this pass:** `crates/engine/src/core/economy_estimation/unified/{mod.rs,
  contract.rs, band.rs, coherence.rs, assembler.rs}` (exported from `economy_estimation/mod.rs`).
  No other production file changed; intent/vision files were not touched.
- **Planned new modules:** evidence compiler (`evidence.rs`), joint state/update/mixture/expert
  adapters in the same `unified/` area; eval harness/adapter (`unified_eval.rs` or existing eval
  binaries extended); later protocol/UI/vision bridge modules as below.
- Modify (additive/refactor carefully):
  - `core/economy_estimation/observations.rs` (timing/phase/claims/assists/modifiers/per-field
    confidence/scoreboard bracket), `core/economy_estimation/estimates.rs` (unified types/legacy
    adapters), `core/economy_estimation/strategies.rs` (expert adapters/shared helpers, keep
    old strategies callable), `core/economy_estimation/adaptive.rs` (repurpose/keep for
    diagnostics/offline weighting; do not silently arm-select), `core/economy_estimation/forecast.rs`
    + `outcome_model.rs` (consume unified joint belief), `core/economy_estimation/smoothing.rs`
    (schema/shared constraints/joint later).
  - `core/enemy_economy/estimator.rs`/`types.rs`/`behavior.rs`: extend state/proposal adapter or
    wrap; keep legacy output contract/diagnostic arm.
  - `core/evidence.rs`, `core/identity.rs`, `core/provenance.rs`, `core/team_economy.rs`,
    `core/buy_planner.rs`, `core/ledger.rs`/`economy.rs` (shared rule/constraint helpers; no
    ledger mutation by estimator).
  - `src/economy_runtime.rs`, `src/engine.rs`, `src/protocol.rs`, `src/snapshot.rs`,
    `src/smoothing_runtime.rs` (route observe/estimate/forecast/snapshot; default shadow/flag then
    rollback; feature descriptors/protocol docs/contract fixture updates).
  - Renderer: `src/renderer/economy-shape-companion.js` (and shared/compact views) consume unified
    bands/confidence/unknowns with fallback; renderer tests/screenshots fixtures (synthetic only).
  - Tests/scripts/fixtures: targeted unit/integration tests, `scripts/economy-foundation/*`,
    `scripts/validate-economy-corpus.js`, fixtures under `crates/engine/fixtures/economy-foundation`
    (new versioned aggregate files), docs.
- Avoid touching unrelated vision production files (e.g. `crates/engine/scripts/vision/killfeed_segment.py`
  currently dirty from another agent); coordinate with vision owner for bridges.

### 6.4 Compatibility, fallback and rollback

- Keep existing protocol methods/events/fields and strategy ids; unified addition is additive
  optional fields/objects first, with feature/flag gating. Existing `enemyEconomy`,
  `economyEstimates`/`economyForecasts`, `teamEconomy`, `economy.plan` continue to work for
  existing tests/clients/companion fallback.
- Old fixtures/calibration versions remain for old experts; new unified calibration fixtures are
  new versions with explicit config/version/provenance; any hidden recalibration is forbidden.
- Deterministic seeded ensemble/update; cache/fingerprint includes unified versions/evidence
  revision/context weights; repeated replay produces identical DTOs.
- Rollback/kill switch: if unified fails validation/unsupported mode/feature disabled, fall back
  to legacy transparent rules/particle with explicit basis/unknowns; no data migration (no
  backward compat/schema migration per AGENTS).
- `economy.plan`/planner remains deterministic; bridge only after facts/bands are ready and tested;
  do not silently change planner recommendations without evaluation.
- Post-match smoothing remains explicitly `postMatch:true, causal:false`; unified live views never
  accidentally consume it as causal.

### 6.5 What NOT to do

- Do **not** delete existing algorithms/calibrations or replace everything with an opaque ML black
  box in one big rewrite; retain them as provisional experts/diagnostics/fallbacks, and do not
  freeze them: they may be refactored, improved, recombined or replaced piecemeal.
- Do **not** treat any current algorithm, fixture, threshold, calibration or small-sample metric as
  ground truth or a required behavior; reason about the problem/invariants logically first and use
  the local corpus (including larger demos) for semantic review/sanity/regression checks rather
  than overfitting or declaring definitive accuracy. Do not call versioned rules "verified" without
  scope; keep them testable/correctable.
- Do **not** keep the current hard arm-selection bandit as the default automatic estimator; do not
  silently let a learned policy replace deterministic rules or invent facts.
- Do **not** hardcode economy rule amounts/thresholds from rough notes or tiny-sample priors; use
  versioned `RuleTable`/`PriceTable`/verified rules and calibrate with LODO/held-out evidence.
- Do **not** naively subtract player estimates from team pool or sum independent player point
  estimates as truth; do not collapse unknown/unresolved players into fake named players/zeroes.
- Do **not** treat OCR/scoreboard/killfeed as exact truth, multiply repeated correlated readings,
  count assists as kills/awards, assume death = team lost weapon, weapon-at-kill = purchase, or
  absence of death = survived/saved.
- Do **not** use demo ground truth or future-round observations in live estimation; do not use
  demo-derived raw names/IDs/fixtures in committed files.
- Do **not** add unbounded live online learning/exploration on friends' matches; any local
  adaptation must be opt-in/bounded/versioned/validated.
- Do **not** assume fixed 5 active players in all cases (disconnects/bots/short-handed) or ignore
  mode/phase gating/unsupported modes.

### 6.6 Risks and open decisions

**Risks:** calibration/domain shift from 12-demo priors and simulated noise vs real OCR; particle
degeneracy/mixture complexity; identity ambiguity corrupting two players; scoreboard money
semantics/visibility unknown in real CS2; timing/round-boundary/late-event leakage; performance/
latency of joint updates in live loop; protocol/UI complexity and fallback confusion; drift between
old and new duplicated rule logic; privacy/local-calibration consent; fairness/anti-cheat/hidden
overlay restrictions for live enemy info (ADR-007 notes check league rules); partner/testing
validation (full tests/Windows/CS2/OBS reserved for substantial changes/parent).

**Open decisions (parent/next agents):**

1. Confirm band policy semantics/thresholds: exactly how `could_buy`/`has_to_force`/`cannot_buy`
   map from capability/buy-tag distributions; whether "must force" includes next-round readiness
   tradeoff; threshold/default abstain confidence; per-player vs team label display.
2. Confirm initial joint representation recommendation (joint ensemble + rule constraints + expert
   mixture prior) and whether to add a factor-graph/hierarchical conditioning layer early or later.
3. Confirm contextual mixture weight model/features/fitting objective, and how to retire/limit
   `AdaptivePolicy` hard selection while preserving its fixture/tests/diagnostics.
4. Confirm partial roster/active-count model and rules for disconnects/bots/short-handed (needs
   CS2 rule verification); whether to support non-5v5 modes explicitly or gate them.
5. Confirm scope/timing for vision bridge and coordinator ownership of vision files; how to get
   labelled real capture/OCR calibration data without committing raw identifiers.
6. Confirm forecast int horizon/player propagation upgrade scope relative to live estimator
   first; smoothing live integration remains post-match explicit.
7. Confirm performance budgets/latency targets for joint ensemble (particles/resample/cache) and
   whether local online adaptation is deferred entirely after offline evaluation.
8. Confirm whether new unified calibration fixtures can be fitted only after enough local/friend
   friend-group data or start from corpus priors with wide uncertainty/overlays.

---

## 7. Proposed next-agent briefs

Split into independent workstreams; keep parallel work strictly modular. Every agent should read
ADR-001/003/004/005/006/007/009/010 and relevant docs first; raw demos/names/IDs/eval outputs
gitignored; no commits of eval artifacts; targeted tests rather than expensive full suites.

### Wave 1 (parallel; no default behavior change)

- **Agent A — Evidence claim schema + causal timing/conflict layer**
  - Scope: extend normalized observation/claim types (optional `observed_at_ms`/event window,
    phase/moment, round-boundary alternatives, assist separation, weapon class/icon confidence,
    modifiers, per-field/source confidence/raw provenance) in
    `core/economy_estimation/observations.rs`/new evidence compiler scaffold and
    `adapt_vision_batch`; add scoreboard snapshot/bracket object; preserve backwards compatibility
    with existing tests/protocol; add dedup/correlated-read/conflict/causal-cutoff tests; do not
    change estimator outputs/default behavior; do not touch vision production files.
  - Exit: richer claims available to internal callers/tests; old observation/ledger/protocol
    fixtures still pass; documented schema extension + causal canary tests.
- **Agent B — Unified contract/types + shadow legacy adapter**
  - Status: **partially done in this pass** — versioned contract, posture policy, coherence layer,
    deterministic baseline assembler and 15 tests exist in
    `core/economy_estimation/unified/`; no protocol/runtime/UI wiring.
  - Remaining scope: shadow adapter from existing session/particle/rules outputs through the new
    assembler behind an opt-in internal/protocol diagnostic (no default routing); optional narrow
    eval JSONL adapter; deterministic/version/fingerprint tests; add more observation source
    mapping only when task A lands; keep old outputs untouched.
  - Exit: shadow unified output serializes deterministically from a real/synthetic session; tests
    pass; no default behavior change; rollback/disable path trivial.
- **Agent C — Unified evaluation/metrics harness & baseline report**
  - Scope: extend/add offline evaluation script(s) for unified output schema (`UnifiedEconomyEstimate`
    contract in §2.5) + existing ground truth/observables/synthetic/real GSI corpus; implement
    team+player numeric metrics, band calibration/ECE/Brier/log-loss/abstention, coherence/
    impossibility checks (including residual-unknown-slot and conflict recording), evidence/domain
    slices, leakage canaries, offline mixture/weight evaluation hooks; reproduce baseline metrics
    for current experts using the corpus as a sanity/semantic check (not overfitted truth); outputs
    gitignored/local.
  - Exit: repeatable reports on existing corpus, documented metric definitions, sample-size/slice
    reporting; works with placeholder/shadow unified outputs.

### Wave 2 (after A+B; some parallel)

- **Agent D — Joint ensemble core + expert mixture prior + evidence update**
  - Depends: A (claim/evidence interface) + B (contract) + shared constraint helpers.
  - Scope: extend particle backbone into unified joint state (active/unknown roster slots, player
    cash/equip/spend/weapons/possession/alive, shared team latent factors, team=sum); adapt
    particle/generic-rules/static/rules-bound/smoothing(offline) as mixture proposals with
    context weights initial version; single likelihood/constraint update; hard-impossible
    rejection vs soft downweight; deterministic seeded resampling; conflict/unknown propagation;
    derive coherent team/player bands.
  - Exit: synthetic scenario suite passes (partial roster, death/drop/recovery, assists, observed
    team total, scoreboard money/brackets, conflicts, impossible states, determinism, no future
    leakage); offline metrics vs old experts non-regressive on key slices or documented with
    fallback.
- **Agent E — Vision evidence bridge (killfeed/scoreboard/identity) + noise/ablation harness**
  - Depends: A; coordinate with vision owner (do not edit dirty `killfeed_segment.py`/production
    vision files unless explicitly handed ownership).
  - Scope: convert existing vision killfeed/scoreboard/identity outputs into A's claims
    (killer/assister/victim distinct, weapon taxonomy/confidence, modifiers, scoreboard rows/
    columns/tabs/phase/identity confidence, capture-time windows); implement scoreboard bracket/
    cumulative delta constraints; add ablation/noise/correlated-frame tests and harness over local
    corpus; no live default wiring yet.
  - Exit: evidence compiler accepts real vision-shaped fixtures, semantics/conflict tests pass,
    noise/ablation report generated; no raw artifacts committed.
- **Agent F — Calibration, mixture weighting and forecast integration**
  - Depends: C (metrics/harness) + D (joint outputs) + B; can start offline scripts earlier against
    cached proposals but final runs after D.
  - Scope: fit/evaluate initial versioned context mixture weights with LODO/leave-map/session
    splits; derive/calibrate bands/posture policy (with parent decisions); refit aggregate-only
    calibration fixtures for unified intervals/bands with version bumps; integrate unified joint
    belief into forecast (joint branches/propagation, outcome model as prior/expert) and plan
    smoothing compatibility; report ablations/regret/fallback rates.
  - Exit: reproducible LODO/held-out report; new fixtures versioned/aggregate-only; no live
    learning default; documented defaults/fallbacks.
- **Agent G — Protocol/companion/UI integration + shadow-to-default rollout** (after D/F contract
  stabilized; can parallel with F on fixtures)
  - Depends: B, D contract, C metrics, parent approval.
  - Scope: additive protocol/snapshot fields/methods routing observe/estimate/forecast to unified
    when enabled; shadow comparison mode + feature flag/kill switch/legacy fallback; companion view
    model displays bands/confidence/coverage/unknowns (main + popout) with tests; contract/fixture/
    docs updates; verify old fields/tests remain green; targeted renderer/protocol/smoke checks.
  - Exit: flag-controlled rollout with deterministic shadow/default behavior, rollback, docs and
    focused tests; no raw data in fixtures.

### Wave 3 (later / optional, only after measurements)

- **Agent H — Factor-graph/hierarchical refinement + joint smoothing** (if particle approximation
  or team/player conditional queries underperform in Phase 4 evaluation).
- **Agent I — Bounded local/friend-group calibration & live OCR validation** (real Windows/CS2
  capture validation + opt-in local calibration storage/overlay; only with privacy/consent and
  parent approval; keep offline evaluation separation).

---

## 8. Proposed ADR-010 amendments (for parent review; not edited here)

ADR-010 was already updated at commit `3bc1595` to state that current economy-engine algorithms/
fixtures/thresholds/calibrations are provisional heuristics (not ground truth, retain = do not
blindly delete, piecemeal improvement/replacement allowed), that the larger local corpus is for
semantic review/sanity not definitive empirical truth/overfitting, and to add the scoreboard-like
per-player-row visualization target. The remaining wording suggestions below are additive/clarifying
for that updated text:

1. **Expert combination semantics:** clarify that existing estimators are prior/proposal/transition
   models or diagnostics; shared evidence is applied **once** to a joint posterior; combining
   already-evidence-conditioned posteriors is prohibited (double counting). Contextual
   mixture-of-experts weights replace hard per-subject arm selection; default is deterministic
   offline-calibrated weights + explicit fallback, not live exploration.
2. **Joint state/representation requirement:** add that team metrics are derived from the same
   joint sample/constraint as player metrics (team total ↔ player sum factor), with explicit
   roster-count/identity/unknown-slot state; allow short-handed/partial rosters instead of assuming
   five active named players; clarify ADR-005 "team first then split" as a prior/ordering heuristic,
   not a requirement that contradicts joint inference.
3. **Evidence timing/causal contract:** extend the evidence invariants to require observation time
   and event-time windows, round/phase association/boundary alternatives, per-field confidence and
   raw provenance for normalized claims; define late-arrival/recompute semantics and scoreboard
   bracket/staleness rules; never let recognition completion time or demo future leak into causal
   estimates.
4. **Band taxonomy/confidence semantics:** add durable distinction between affordability/capability
   and predicted buy intent/tag; versioned posture policy derived from price/template/rules (not
   rough notes); explicit probability distribution/uncertainty, confidence/coverage and
   `unknown`/abstention rules; at-a-glance labels do not imply exact dollar precision.
5. **Confidence/evidence calibration:** state raw OCR/model confidence is not calibrated
   probability; source/field likelihoods must be calibrated per model/version/layout/context where
   possible; correlated repeated sightings/dedup count once; scoreboard cumulative stats only as
   bracketed constraints; conflicts recorded/propagated, never silently overwritten.
6. **Deterministic boundary:** explicitly place `ledger`/`rules`/`TeamEconomyState` confirmed facts
   and deterministic planner outside the probabilistic estimator; unified estimator returns
   inferred posterior/bands consuming causal facts/constraints; manual overrides are first-class
   fact/preference evidence with precedence + conflict records; human corrections never destructive.
   Suggested wording: rules are the *authoritative accounting/constraint layer* because gameplay
   consequences need explicit versioned rules, **not** because current rule code/tables are
   empirically infallible; keep them testable/correctable and do not call them "verified" without
   scope. Similarly replace "existing models are useful experts" phrasing with "provisional
   heuristics retained as experts/proposals/priors unless/until refactored or replaced".
7. **Edge semantics checklist:** explicitly include teamkill penalty, suicide/world/bomb deaths,
   posthumous and late/post-round kills, victim death personal-save impossibility vs team
   recovery/latent possession, buy-for-teammate/drop ownership vs team totals, planter/defuser
   identity attribution, timeout-zero/objective rule versioning, and no absence→survived.
8. **Evaluation requirements:** add proper scoring/band calibration/coherence/impossibility/
   coverage/abstention/LODO/map/session/domain-shift/evidence-ablation metrics; offline mixture
   evaluation/regret; no same-corpus-only claims; no live adaptation without offline validation;
   versioned aggregate-only calibration fixtures + local ignored eval outputs; model/calibration
   versions exposed in diagnostics. Suggested wording: explicitly require that corpus/small-sample
   metrics are reported as sanity/regression signals with sample size and cannot be used as
   universal truth or overfit targets; use logical invariants/semantics first, corpus second.
9. **Scoreboard-like row contract suggestion:** make explicit that the output contract is anchored
   on **per-player rows** (bands, identity/confidence/unknown, readiness context) plus a coherent
   team summary; per-player rows are the primary UI/interaction surface while raw expert/team/
   diagnostic detail can stay available. (Already reflected in ADR context; consider adding this to
   the decision/migration section too.)

---

*End of plan draft. This plan and the narrow `unified/` slices are committed (`d819ae4`,
`621280d`, `ee1ec83`, `5884bd9`, `7278d7d`); the unified eval harness and further Wave-1/2 agents
(evidence→joint/band wiring, shadow adapter, mixture/joint ensemble, scoreboard bracket
constraints, calibration) remain. Contract/band semantics/open questions in §6.6 still need
parent/product review before production routing.*
