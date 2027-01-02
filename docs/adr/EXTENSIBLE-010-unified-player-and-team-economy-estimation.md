# EXTENSIBLE ADR-010: Unified player-aware and team-aware economy estimation

Status: **Extensible** — core unified estimator, causal evidence compiler, joint-sample forecast
propagation and scoreboard UI slices implemented 2027-01-02; offline validation/calibration, live
OCR bridge, optional joint smoothing and adaptive rollout remain open
Date: 2026-12-31
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md),
[EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md),
[EXTENSIBLE-008](EXTENSIBLE-008-ocr-runtime-preprocessing-and-icon-templates.md),
[EXTENSIBLE-009](EXTENSIBLE-009-killfeed-followup-event-lifecycle-economy-and-future-sources.md),
[`docs/plan/13-live-economy-companion.md`](../plan/13-live-economy-companion.md)

## Context

The engine currently contains several economy-related estimation/forecasting mechanisms built
incrementally from small samples and narrow assumptions:

- deterministic ledger/rules and projections (`core/ledger.rs`, `core/economy.rs`,
  `core/team_economy.rs`);
- the enemy-economy particle filter and calibrated behavior/interval overlays
  (`core/enemy_economy/*`);
- the generic foundation estimators/projections, adaptive policy, smoothing, forecast,
  outcome and conformal interval calibrations (`core/economy_estimation/*`,
  `core/economy_runtime.rs`);
- offline calibration/evaluation scripts and fixtures under `scripts/{enemy-economy,economy-foundation}`
  and `fixtures/{enemy-economy,economy-foundation}`.

Those mechanisms were fitted/validated on small/narrow game data (for example 12 demos / 249
rounds / 498 team-rounds for several fixtures; some calibrations are professional-demo-derived,
while friends play a different skill/behavior distribution). **Nothing currently written in the
economy engine is ground truth in its current form**: existing algorithms, fixtures, thresholds
and calibrations are provisional heuristics. Retaining them means not blindly deleting useful
work — they can be worked on, refactored, improved, recombined or replaced piecemeal, not kept
frozen. More local demos/a larger corpus are useful for semantic review and small validation,
but not definitive empirical ground truth; prioritize logical reasoning about the problem and
use the corpus for sanity/semantic checks rather than overfitting it. Existing outputs are
sometimes team-first, sometimes player-aware, and they can disagree because they encode
different assumptions, evidence regimes and calibration artifacts.

Meanwhile the killfeed/scoreboard/OCR work will supply new causal evidence: observed killers,
victims, assisters, weapons/modifiers, deaths, scoreboard snapshots and identities with
confidence, provenance and unknown/ambiguous states. That evidence should substantially improve
enemy/own economy estimation, but only if it flows into one coherent estimator instead of
creating yet another independent heuristic.

The product direction is also clear: the live companion should show at-a-glance **bands** for
whether a team can buy, must force, cannot buy, etc., and should explain confidence/unknowns.
The estimator should estimate **each player separately as well as the team**, with the two levels
reinforcing/constraining each other rather than replacing one another.

## Decision (provisional)

### 1. One unified estimator facade with existing algorithms retained as experts/signals

Converge the current algorithms into one combined estimator rather than deleting them:

- Existing deterministic rules/ledger projections remain authoritative for deterministic
  accounting and rule consequences.
- Existing particle filter, generic foundation models, adaptive/smoothing/forecast/calibration
  components are retained as **experts / feature sources / hypotheses**, not as competing
  user-facing estimators with unrelated outputs.
- Add a context-aware combination/selection layer in the spirit of a **contextual bandit /
  mixture-of-experts**: context (side, round/half/OT, score/loss streak, local-vs-enemy,
  evidence regime/quality, map/phase, player/team history, missing data) determines how experts
  are trusted/blended, with explicit uncertainty and fallback to simple priors when evidence is
  sparse or novel.
- The combination layer may be learned/calibrated offline and updated in controlled increments;
  it must not silently replace deterministic rules, invent facts, or perform unbounded live
  exploration on friends' matches. Learning policy/online calibration details are open.
- Keep the unified output/contract stable so the companion and engine do not need to know which
  internal expert won; expose concise provenance/confidence and expert/evidence breakdown in
  diagnostics.

### 2. Joint team + player estimates with bidirectional reinforcement

Produce distributions/intervals/bands for **both** the team and each player in one consistent
model:

- **Team level:** money/cash bands, equipment/loadout value and composition, spend/affordability
  bands, buy posture/readiness classes (e.g. full / force / eco / unknown, with labels/definitions
  versioned), next-round carry/forecast bands.
- **Player level:** per-player money/equipment/spend/loadout bands and buy capability/readiness
  indicators, separated by identity/resolution confidence, with unknown/unresolved players held
  explicitly rather than merged into a fake player.
- **Reinforcement/constraints:** team estimates and player estimates are linked, not two
  independent point estimates and not naive subtraction (`team_total - player_total`). Player
  evidence can tighten team bounds and team totals/context can tighten weak player estimates;
  impossible/near-impossible combinations are down-weighted/rejected, while plausible
  combinations propagate evidence. Use a joint distribution/particle/factor/constraint layer or
  equivalent uncertainty-propagating mechanism; the exact representation is open.
- Avoid double counting money/equipment/kills/deaths across overlapping sources. If the team
  total and individual player bands are inconsistent or underdetermined, preserve the conflict/
  correlation/unknown instead of forcing a single number.
- Keep deterministic ledger facts distinct from inferred/estimated enemy/team/player state;
  projections/forecasts consume the unified estimates with uncertainty, not raw noisy claims.
- Handle partial rosters (disconnects, bots, unknown/resolved identities, spectator scope),
  residual/equipment ownership, drops/recoveries, and partial observation without treating
  missing players as zero.

### 3. Causal evidence integration (vision/OCR + GSI + observations), no future leakage

- Live estimation consumes only causally available evidence with timestamp/round-phase context:
  GSI, ledger observations, scoreboard snapshots, killfeed claims/round facts, manual corrections,
  identity/config state. Demo ground truth is for offline calibration/evaluation only.
- Preserve per-field evidence provenance, confidence/calibration and unknown state. Do not let
  noisy OCR/icon matches become hard ledger facts or overwrite deterministic/or direct
  observations; retain conflict/discrepancy records.
- Killfeed semantics follow ADR-005/003: a killer/victim death is strong evidence for the victim's
  personal outcome, but a death does **not** automatically prove team weapon loss (teammates can
  recover dropped weapons); a weapon observed at kill time proves use at that moment, not purchase
  or continuance; missing death ≠ survived; **assists pay no kill-reward money and an assister is
  never collapsed into the killer**; unknown/ambiguous matches stay unknown.
- Scoreboard observations are opportunistic snapshots: cumulative stats may be stale/lagged and
  money/equipment visibility may vary; ingest as evidence with time/identity/confidence rather
  than assuming all rows/columns are always available or exact. Use cumulative K/D/A and other
  independent signals as cross-checks, not per-round event fabrication alone.
- Round/side lifecycle rules (respawn reset, half swap, loss bonus, plant/defuse, post-round/
  late kills, teamkills/suicides/world deaths, drops/buy-for-teammate) must be explicit in the
  joint update and versioned against verified rules/current CS2 behavior.
- Calibration/confidence must be measured; don't interpret repeated observations of the same
  evidence as independent probability multiplication.

### 4. Calibration, contextual learning and evaluation

- Use local demos, synthetic GSI corpus, fixtures and offline scripts as the empirical
  calibration/evaluation base; report metrics by context/evidence regime and by team vs player:
  MAE/bias/RMSE/interval coverage+width, buy-tag accuracy/confusion/Brier/log-loss/macro-F1,
  unknown/abstention rate, calibration curves, scenario/regime failure slices.
- Contextual bandit/mixture weighting should be evaluated offline (LODO/leave-session-out,
  simulation/replay, cached observations) before any live adaptation; avoid overfitting small
  fixtures or treating the current 12-demo calibration as universal ground truth.
- Keep calibration fixtures aggregate-only/versioned (no real names/IDs/raw rows committed);
  keep local eval outputs ignored. Provide explicit fallback to prior/rules when an expert is
  out-of-distribution or under-observed; expose model/calibration versions in diagnostics.
- Define outcome/reward for any bandit/adaptive policy carefully (e.g. prediction loss,
  calibration, buy-readiness decision quality, regret vs. oracle on offline evaluation), with
  guardrails against feedback loops and hidden behavior changes; online updates, if ever enabled,
  must be opt-in/bounded/versioned/local.

### 5. Incremental migration and output bands

- Do not rewrite the world at once: first define the unified estimate/probability band contract
  and adapter that converts existing expert outputs into joint team/player estimates; route the
  companion/forecast consumers through it; compare old vs new on cached corpus and demos; then
  improve expert weighting/joint inference and vision evidence ingestion incrementally.
- Keep existing deterministic ledger/rule tests and calibration fixtures passing; new logic is
  additive/versioned with rollback/fallback.
- The companion displays at-a-glance bands and confidence/unknowns, not false precision; raw
  diagnostics remain available in developer panels.
- **Concrete visualization/interaction target:** the economy sidecar should resemble a
  scoreboard — one row per player — showing each player's approximate estimated money bands
  (and related readiness/equipment context) derived from deterministic information from
  scoreboard / killfeed / GSI capture / previous round outcomes / round lifecycle, alongside
  team-level summaries. Rows must preserve unknown/unresolved players and confidence rather
  than inventing exact balances.

## Gameplay scenarios the estimator must reason about (non-exhaustive)

- Enemy team full-buy vs eco vs force vs half-buy at freeze end; own team variants; pistol rounds;
  halftime/OT; loss-streak and win-step-down effects; plant/defuse and time-expiry bonuses.
- Known killfeed kill: killer identity/weapon confirmed/ambiguous; victim dies in-round; weapon
  ownership/purchase unknown; assist separately recorded with no reward to assister.
- Enemy death early/late in round: personal save impossible, dropped weapon possibly recovered by
  teammate; team equipment not necessarily lost; posthumous kills and late post-round kills.
- Enemy player seen with AK at a kill: weapon use evidence, not proof of purchase/survival; player
  later dies or survives with/without observed recovery; next-round carry estimates.
- Scoreboard snapshot (KDA only vs money/equipment visible, stale/lagging, partial/occluded/dim
  rows) corroborates or contradicts killfeed/GSI; identity mismatch/alias; spectator/player
  color/side change at halftime.
- Multiple missing observations / GSI gaps / OCR misses: estimates widen, unknown/unresolved
  players remain; don't convert absence into survived/poor/saved facts.
- Drops/buy-for-teammate/weapon pickups, duplicate/overlapping weapons, team cash allocation,
  player-level cash vs team pool ambiguity; impossible sum/negative cash scenarios.
- Different evidence quality by source and frame/time; conflicting reports, stale state, round
  boundary/lingering killfeed rows, warmup/menu/unsupported modes ignored.
- Out-of-distribution friend-stack behavior vs professional demo priors; online adaptation only
  after sufficient local observations/offline validation.

## Rejected approaches

- **Keep multiple independent estimators and let UI pick one.** Rejected: contradictory outputs,
  no coherent uncertainty, new vision evidence would create yet another silo.
- **Delete existing algorithms and replace with one opaque ML model.** Rejected: loses verified
  deterministic accounting, explainability and small-sample fallback; existing models are useful
  experts.
- **Naively subtract player estimates from team pool or sum player point estimates as team
  truth.** Rejected: both are uncertain, correlated and partial; subtraction violates
  uncertainty/constraints and double counts/misses players.
- **Treat killfeed/scoreboard OCR as exact ground truth or multiply repeated sightings as
  independent certainty.** Rejected: noisy/ambiguous/lingering/cumulative evidence must be
  confidence-scoped and cross-checked.
- **Assume dead player's team lost their weapon or assister got kill money.** Rejected by
  ADR-003/005: teammate recovery/ownership unknown; assister has no kill reward.
- **Unbounded live online learning on friends' matches.** Rejected for privacy/reliability:
  calibrate/evaluate offline first; any live adaptation must be bounded, explicit, local and
  validated.
- **Hardcode economy rule amounts/thresholds from rough notes or tiny sample.** Rejected:
  verify against versioned ledger/current rules and empirical evaluation.

## Open questions

- Best joint representation: factor graph, joint team/player particles, hierarchical
  Bayesian/ensemble blend, or constrained interval propagation for live latency?
- Exact contextual bandit/mixture-of-experts method and reward/metric; how to handle exploration
  offline vs live; how to prevent feedback loops/drift and keep deterministic reproducibility?
- How to combine vision evidence confidence/identity resolution with existing models without
  double counting; what evidence likelihoods/calibration factors are needed?
- How much player-level resolving is possible from partial scoreboard/killfeed identity evidence;
  how to handle multiple/unknown players, aliases and side swaps?
- Which readiness/buy-posture bands are most useful and how should thresholds/uncertainty map to
  plain-language companion labels? How are "could buy", "must force", "cannot buy" defined in
  uncertainty/band terms?
- How to recalibrate domain-shifted friend-group behavior? What local observation storage/consent
  is acceptable, and when should priors dominate?
- What is the live latency/refresh budget for joint team+player estimation alongside OCR/vision?
- How to represent/update discrepancies and manual overrides across rounds and after late OCR?

## Partial implementation notes (provisional; 2027-01-01 / 2027-01-02)

Partial progress is recorded here for traceability; this is **not** a closed/locked decision and
the open questions above remain open. Several slices have landed under
`crates/engine/src/core/economy_estimation/unified/` and are wired through `economy_runtime`,
protocol snapshots, forecasts and the companion/popout UI. Current working versions are
`unified-economy-joint-2026.01.4` and `joint-sample-forecast-2026.01.2`; all existing
experts/calibrations remain registered and callable.

Relevant commits (partial map, not a complete milestone list): `96584b4` (expert mixture/runtime),
`3d17f5d` (unified scoreboard UI), `de8a142` (joint posterior/evidence constraints/eval),
`f7c6201` (semantic review + OCR-free prepass), `afcad12`/`7b63d86`/`009a32e` (joint sampling,
coherence/conflict and short-roster fixes), `bf2d6e0` (canonical eval normalization, see ADR-008),
and `7e2dc35`/`59466e9`/`fea9c9a` (forecast sample propagation and projected scoreboard UI).

- **Joint team+player posterior + facade (partial):** deterministic seeded samples over active known and
explicit unknown roster slots; team metrics are derived from the same sample's slots and must stay
coherent with named player rows. Exact rules/direct facts pin feasible slots; caps,
`pre = post + spent`, half/OT resets and non-negativity are enforced with diagnostics/conflicts;
explicit complete short-handed rosters shrink active count and prune stale named rows, while
partial visibility keeps latent unknown slots. Prior sampling is point-centered with
endpoint-weighted power tails so conservative bands retain mean/spread without inflation.
- **Single causal evidence/update pass (partial):** `unified/evidence.rs`, `evidence_factors.rs` and
`segmentation_adapter.rs` feed compiled kill factors and scoreboard snapshot brackets into the
joint update once. Scoreboard brackets collapse correlated duplicates, preserve conflicts, treat
freeze-end monetary rows as confidence-scaled evidence (mid-round money is not post-buy fact), and
cross-check cumulative KDA monotonicity/death deltas. Kill evidence keeps assisters distinct from
killers, uses weapon-at-kill only as use evidence, does not force team weapon loss on death,
withholds unknown rewards, and applies death/personal-save constraints without double counting.
- **Mixture, runtime and UI (partial):** `unified/ensemble.rs` blends context-weighted existing experts;
adaptive policy remains diagnostics/feedback rather than a hard default selector. The companion
and compact popout render an estimated scoreboard with separate team headers/summaries and
per-player rows, provisional bands/readiness, confidence/identity, and explicit unknown roster
slots without fabricated rows. Developer diagnostics remain out of the compact popout.
- **Forecasts (partial):** `economy.forecast` and live foundation forecasts consume joint posterior bands
and weighted samples for every supported horizon (1–4). Samples are deterministically thinned
(32 for horizon 1, 16 for multi-round) and propagated through exact scenario rules; each
`horizonSteps` slice aggregates branch/expected team+player bands/tags independently, retains
behavior-prior intervals and per-step interval calibration, and mirrors the terminal step at top
level. Band-path fallback remains for absent/incompatible samples; outcome/behavior/interval
models remain versioned priors. Companion and popout projected scoreboards render the selected
horizon's expected branch (horizon-aware multi-round labels), including explicit unknown-slot
inclusion in team totals.
- **Evaluation/review (partial):** `unified-economy-eval` provides `baseline|unified-mixture|unified-joint`
predictors across evidence regimes, plus a lightweight semantic review lane (`--review-out`
streaming per-demo/round/side/regime `rounds.jsonl` with consolidated team/player estimates
beside demo truth and deterministic `review.md` top discrepancies; no training/accuracy gate). It
also adds OCR-free deterministic killfeed/scoreboard prepass helpers and a reserved
`ReviewEvidence.visionPrepass` slot; no OCR is triggered. Corpus runs use explicit local ignored
artifacts only, and local raw names/IDs are never committed.
- **Local semantic sanity signal only (44-demo corpus: 35 PUG + 9 pro):** 100% identity matching and
zero coherence violations across whole/PUG/pro runs after fixes. Remaining gaps are documented as
prior/domain/calibration work, not hidden by the coherence checks: pro equipment prior shift,
high-cash carry bias, freeze-timing pre/spend mismatch, and team buy tags still copied from expert
templates without inventory/armor evidence. Full-corpus/LODO refit, calibrated OCR/vision
likelihoods, live OCR bridge (ADR-011 gated on a labelled canonical baseline), optional joint
smoothing, short-handed/bot/disconnect rule calibration and policy rollout gates remain open.

## Extensible markers

The joint representation, expert weighting/bandit algorithm, calibration method, exact band
taxonomy, model storage/persistence and online-adaptation policy are intentionally open. Durable
invariants: **one coherent team+player uncertainty model**, **existing algorithms kept as
experts**, **no double counting/naive subtraction**, **causal evidence only with provenance/
unknowns**, **deterministic ledger remains authoritative for rules**, **assister ≠ killer/
assists don't earn kill money**, and **offline empirical validation before live adaptation**.
