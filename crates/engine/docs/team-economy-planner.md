# Team economy reconstruction and deterministic buy/drop planner

Status: Stage 1 + Stage 2 baseline (2026-12-29). Pure Rust core types with an
additive engine protocol seam (`economy.plan`, feature `economy-buy-planner`).
No UI redesign, no OCR feed wiring and no calibrated player-performance model
are included in this slice.

Modules:

- `crates/engine/src/core/team_economy.rs` — reconstruction model, confidence
  states, weapon origin/transition state machine, round-end/half/OT reset and
  income extrapolation.
- `crates/engine/src/core/buy_planner.rs` — deterministic candidate plan
  enumeration/evaluation, projections, explanations and the Stage 3 priority
  model extension point.
- `crates/engine/src/engine.rs` — `economy.plan` protocol handler (explicit
  `state`, explicit `teamEconomy` observation, or current-session derivation).

## 1. Reconstruction model (Stage 1)

`TeamEconomyState` holds:

- `round`, `side`, `isHalfStart`, `isOvertime`, `knownPlayers`,
  `unknownSlots`;
- versioned `lossBonusIfLoss` (plus serializable `LossBonusTracker` when
  available), `teamLossStreak`;
- per-player `PlayerEconomy`:
  - `cash` (`value`, `confidence`, `source`, `assumptions`);
  - `primary`, `secondary`, `grenades[]` with canonical item name, raw name,
    `origin` (`bought` / `saved` / `donated` / `picked_up` / `unknown`) and
    confidence;
  - `armor`, `helmet`, `defuseKit`, `equipmentValue`, `alive` as
    `ConfidentValue<T>`;
  - `weaponsConfidence`, `grenadesConfidence`, overall
    `inventoryConfidence`;
- explicit `assumptions` and `caveats`.

Confidence is first-class and three-state (`confirmed` / `inferred` /
`unknown`):

- direct GSI/manual/high-confidence OCR observations are `confirmed`;
- rule-derived resets and carried-forward inferences are `inferred` (or
  `confirmed` for deterministic half-start reset facts);
- absent observations stay `unknown` with a caveat — unknown cash is never used
  for purchases, and an unknown primary weapon is never counted as owned;
- observations with `source: "unknown"` are not promoted to confirmed.

`TeamEconomyState::from_observations` accepts partial rows from GSI local
player, observer `allplayers`, manual overrides, or future OCR scoreboard rows
(money is expected to arrive from OCR scoreboard observations; weapons/armour
may remain unknown until observed).

`apply_round_transition` models transitions:

- survivors carry known items as `inferred` `saved` items; explicit
  pickups/donations become `picked_up`/`donated`;
- deaths clear carried equipment (dropped items are not silently reassigned);
- unknown survival clears carried items to `unknown` (never assumes a dropped
  rifle was retrieved);
- explicit end-of-round cash + winner computes income/cap through the
  versioned `RuleTable`; direct next-round observations then override inferred
  fields;
- half/OT start (round 1/13/25 + every 3 OT rounds) resets cash to the
  versioned start money and clears inventory;
- loss-bonus state advances with the `LossBonusTracker` when provided;
  half starts use the pistol-loss override, a loss after a loss increments one
  ladder step, and a win reduction follows the validated tracker formula.
- A timeout loss for an alive T with no plant correctly yields $0 round-end
  income (kill awards retained); dead Ts still receive the loss bonus.
- CT shared elimination income (+$50 per T death) is included on win or loss.

## 2. Economy rules and verified uncertainties

The planner/reconstruction consume the existing versioned `RuleTable`
(`rulesetVersion = cs2-2025.12`) and `PriceTable`
(`cs2-prices-2025.12`), not duplicated constants. Verified against existing
rules tests/parity fixture:

- regulation half start $800; overtime half start $12,500 (configurable via
  `RuleTable` because platform/tournament overtime starting money varies,
  e.g. FACEIT vs BLAST);
- elimination/time win $3,250; bomb objective win $3,500; planter/defuser
  +$300; T planted+defused loss +$600/player; CT +$50 per T death on win or
  loss; alive T timeout/no-plant $0; money cap $16,000;
- loss ladder $1,400/$1,900/$2,400/$2,900/$3,400, first loss of half $1,900,
  validated win-reduction behavior;
- kill awards: SMG $600 (P90 $300), shotgun $900, AWP/Zeus $100, knife
  $1,500, teamkill -$300, unknown weapon $0; model supports RuleTable
  overrides.

Flagged / version-dependent:

- **XM1014 kill award** is $300 in the validated `cs2-2025.12` ruleset/tests,
  while some public 2026 economy guides list $600. It is kept versioned and
  surfaced in `ruleNotes`; revalidate before changing.
- Public full-buy guide totals differ slightly from this repository's
  canonical price table (e.g. incendiary $600 vs some guide $500, M4A1-S
  $2,900 vs M4A4 $3,000). Planner templates use the canonical `PriceTable`
  and are configurable.
- Overtime structure beyond the current `RuleTable` (3-round OT halves) and
  match-end early victory at 13 rounds are not yet modeled as scoreline
  importance; next-round reset detection uses the versioned half-start
  definition.

## 3. Deterministic candidate buy planner (Stage 2)

`plan_team_buy(state, config)` (or `plan_team_buy_with_model`) enumerates:

- `eco` — no purchases, keep existing known inventory;
- `full_buy`, `half_buy`, `force_buy` — per-side canonical templates from
  `PlannerLoadoutTemplates` (default T full = AK + armor/helmet + smoke + 2
  flash + Molotov = $4,800; CT full = M4A1-S + armor/helmet + smoke + 2 flash
  - incendiary + kit = $5,600; templates are configurable);
- `hero_rifle` — one role-neutral best recipient buys premium rifle +
  armor/helmet, others save/keep existing;
- `one_drop`, `two_drop` — donor purchases a premium weapon for a recipient
  (full price charged to donor, recipient keeps own cash for a greedily
  affordable armor/utility support package; donor still buys a self-affordable
  loadout after donation).

Each plan reports:

- per-player purchases (personal vs donation purpose), spend, cash after,
  shortfall, final loadout with item origins;
- donations (`from`, `to`, `item`, `cost`, origin `donated`);
- feasibility (`feasible` / `infeasible` + shortfall/reasons);
- three deterministic next-round projections:
  - `conservative_loss`: no kills/plant/extra income, 0% retention;
  - `expected_loss`: explicit configured assumptions (default 1 kill/player
    at planned weapon award, T planted+defused, CT 3 T deaths, 25% retention);
  - `win`: elimination reward ($3,250) default, configured kills/T-deaths and
    55% retention (objective win configurable);
  - per-player income lines, next-round cash (cap applied), retained equipment
    value, next-round readiness (`cash + retained value`), full/half-buy
    shortfall/readiness; next half/OT start resets cash/loadout;
- deterministic score: normalized current-round loadout strength ×
  `currentRoundStrength` + normalized conservative-loss next-round readiness ×
  `futureReadiness`. When the next round is a half/OT reset, future weight is
  suppressed to 0. Default weights (`1.5` / `1.0`) are an explicit,
  uncalibrated baseline, not win probabilities;
- structured explanations per plan and comparison to the selected plan;
- second-drop marginal value (`two_drop - one_drop`): score/current-strength
  deltas, conservative/expected-loss readiness deltas, donor next-cash delta,
  recipient strength delta, second donation details and feasibility reason;
- incomplete-information caveats/coverage; partial teams with unknown
  cash/inventory are labeled, and unknown players are not assigned purchases.

Recipient/donor baseline is role-neutral and uses only inventory/cash needs:
missing primary (or non-premium primary) recipient priority, armor
affordability; donor surplus after donation/useful loadout. Player-specific
performance/role/survival weights are deliberately **not** invented here:

- Stage 3 extension point: implement `PlayerPriorityModel` and pass it to
  `plan_team_buy_with_model`.
- Stage 4 extension point: calibrate `PlannerScenarioAssumptions`,
  `StrengthWeights`, `PlannerScoringWeights` and template choices from real
  demos / GSI corpus outcomes.

## 4. Engine protocol seam

Additive method `economy.plan` (feature `economy-buy-planner`):

- `{"state": TeamEconomyState, "config"?: PlannerConfig}` → plan explicit
  state;
- `{"teamEconomy": TeamEconomyObservation, "config"?: PlannerConfig}` → plan
  reconstructed observation;
- `{}` / `{"config"?: ...}` → derive observation from active session
  (local/allplayers/manual + tracker loss state) and plan; live default GSI
  exposes only the local player, so coverage is partial with caveats.

Errors: `PLANNER_CONFIG_INVALID` for invalid config/templates/rates,
`PLANNER_ERROR` for planner failure, `INVALID_REQUEST` for malformed inputs or
missing active session when no explicit input is supplied.

## 5. Limitations / next stages

1. **OCR input wiring:** scoreboard vision/OCR rows are not yet bridged
   automatically into `TeamEconomyState`; `economy.plan` accepts explicit
   observations and session GSI/manual state, and future OCR rows must be fed
   as confirmed/uncertain observations (money directly observed; weapons often
   inferred from prior round/events).
2. **Inventory ground truth:** exact pickup/drop/donation ownership tracking is
   only as good as observed survival/transfers; demo-derived ground truth is
   needed to validate live reconstruction and retention assumptions.
3. **Stage 3 player-specific optimization:** no player performance, weapon
   preference, role, survival or economy-history weights yet.
4. **Stage 4 empirical calibration:** scenario kill/plant probabilities,
   retention rates and current-vs-future scoring weights are deterministic
   defaults; calibrate against demo/GSI corpus outcomes before trusting
   recommendations as probabilities.
5. **Opponent economy / scoreline context:** not modeled yet (enemy buy
   context, match-point/13-round early end, map side). Future inputs should
   extend `PlannerConfig`/state rather than hard-coding heuristics.
6. **UI/UX:** planner result types are UI-ready but the companion UI/popout is
   intentionally unchanged in this slice.
