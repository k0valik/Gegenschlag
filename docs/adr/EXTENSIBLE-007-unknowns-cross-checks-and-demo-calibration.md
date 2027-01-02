# EXTENSIBLE ADR-007: Unknowns, independent cross-checks and demo calibration

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md)

## Context

The most dangerous failure mode in visual evidence is not a visibly wrong read — it is a
**missed observation that looks like a normal game state**. If killfeed OCR misses a death, a
naive projection turns “not seen dying” into “survived and saved their weapon”. That silently
feeds a false survivor/inventory into economy forecasts.

Additional complications from the killfeed/scoreboard/GSI discussions:

- OCR/model confidence (`0.95`) is not automatically a calibrated 95% probability.
- Multiple frames/readings of the same killfeed row are **correlated observations**, not
  independent votes; they repeat the same model mistakes.
- Short scoreboard visibility means independent K/D/A death-count checks may be missing for long
  stretches or the entire match.
- The local GSI `player` block may reflect the spectated player after death/spectating rather
  than always the local player; all-player GSI blocks are observer/spectator-oriented.
- Demo files provide authoritative ground truth (kills, deaths, weapons, purchases/pickups,
  team changes, round events, balances/equipment) and should be used to calibrate and validate
  both the visual pipeline and economy reconstruction.
- Several state dimensions are independent: **alive/dead**, **weapon existence**, **weapon
  ownership**, **team economy**, and **observed vs inferred vs unknown**. Collapsing them loses
  important error information.

## Decision (provisional)

### 1. Facts, estimates and unknown are first-class

Every relevant property in projections should carry an epistemic state and source confidence, not
just a value:

- **Observed** — directly read/detected (with provenance, frame time, model version, confidence).
- **Derived** — logically entailed from observed facts + deterministic rules (e.g. victim died
  → cannot personally save).
- **Inferred** — probabilistic hypothesis (e.g. survivor probably carried AK into next round).
- **Unknown / ambiguous** — missing evidence or conflicting evidence; must never be silently
  replaced with a confident value.

Prefer per-property confidence/status (alive, cash, primary weapon, side, team) instead of a
single whole-player confidence. A model's raw score is an input to calibration, not a truth
probability. Store top-k/model-reading candidates where useful so unresolved identity/field
ambiguity remains visible.

### 2. Player round lifecycle: dead / survived / unknown

For each player in each round, use three states rather than alive/dead binary:

- **died** — supported by death/kill evidence (killfeed, scoreboard death delta, GSI/demo, etc.);
- **survived** — survived evidence is established (e.g. independently confirmed death count/round
  total agrees and player did not die, direct next-round inventory/state observation, demo in
  offline validation);
- **unknown** — no death was observed, but independent death counts are missing/ambiguous. This
  is the default when a death could have been missed.

Invariant: **“not seen dying” is not enough to become `survived`.** An `unknown` player must not
be treated as a confirmed weapon-saver/carry-over; economy projections may carry a range or
explicit assumption, not a hard saved-weapon fact. This is especially important during long GSI
heartbeat gaps / missed OCR rows.

Round-start reset is separate from prior-round outcome: at the next live round, spawned players
are mechanically alive again, so reset current-round alive state from the round-start baseline.
That respawn is **not** evidence that they survived/were safe in the prior round; the prior-round
state remains `unknown` unless an independent death-count/scoreboard/demo/etc. cross-check
resolves it. Conversely, do not carry a prior-round `unknown` death into the new round as if the
player were dead after respawn.

### 3. Independent cross-checks and discrepancy records

Use multiple sources to catch misses; each has different failure modes:

- **Killfeed OCR** — killer/victim/weapon/timing events, but may miss rows during gaps/occlusion.
- **Scoreboard OCR** — full roster/names, cumulative K/D/A, optional money/equipment/dimmed rows;
  intermittent and cumulative (EXTENSIBLE-006).
- **Top-HUD/alive indicators** — optional future visual source for currently alive/dead or team
  counts; useful corroboration but fragile and not required.
- **GSI** — round/map/phase/scores/local or currently observed player state; not a complete
  enemy kill/death stream and local/spectated ambiguity must be handled. `player_state`,
  `player_weapons` and `player_match_stats` are local/observed-player views; cumulative local K/D
  counters may offer a weak local cross-check where available, but heartbeat/update lag and the
  observed/spectated actor switching mean they are not a full-roster death-count source. Only
  treat `allplayers_*` blocks as all-player when actually in a verified spectator/observer context.
- **Demo replay** — offline ground truth for calibration/validation only (never live future
  leakage).

Additional optional sources: top-HUD alive/avatar indicators, spectated-teammate GSI `player`
blocks, and buy-phase teammate/team-loadout displays can provide weak local-team state or
alive/dead corroboration if verified. They are opportunistic, observed-actor-scoped, and never
replace independent death-count checks or get treated as complete enemy roster data.

Rules:

- A scoreboard cumulative death-count delta can expose a missed killfeed death (or a duplicate),
  but it cannot tell killer↔victim pairing or weapon. Do not pair kill and death increments
  arbitrarily during simultaneous trades/multi-kills; treat them as aggregate constraints.
- Use scoreboard K/D/A delta to promote a player's round state from `unknown` to `survived` only
  when timing, bracket/round context and death counts agree; otherwise retain `unknown`.
- When sources disagree (missed kill, extra death, scoreboard/GSI mismatch, impossible counts like
  6 deaths on one side), record a **discrepancy/conflict** in the evidence store with both
  origins. Never silently adjust balances/events or delete the conflicting evidence.
- Use game-rule impossibility checks as flags/guards (max 5 players/team, one death/victim per
  competitive round, valid phase/round context). Do not let an estimate rewrite an observation:
  “couldn't afford an AWP” may mean the money estimate is wrong or a teammate dropped it.

### 4. Demo ground-truth calibration before/alongside OCR

Before relying on OCR accuracy, measure the ceiling and each error source with demos:

- Use the existing parser seam (`src/lib/parserAdapter.js` / demoparser2 and existing demo
  generation scripts) to produce **perfect synthetic killfeed/round/player/economy events** from
  matching demos. Expected ground-truth event inventory includes `player_death`, `player_team`,
  `player_spawn`, `item_purchase`, `item_pickup`, `item_equip`, `round_start`, `round_end`,
  `round_freeze_end`, plus per-round balances/equipment; item drop/removal availability can vary
  across parser/demo versions, so a missing parsed event is a ground-truth gap to verify, not
  proof the game event never happened. Inspect actual parser capabilities and record gaps.
- Pair live capture/session archives with the matching demo deliberately (same match, linked local
  metadata such as a `match-link.json`/session-match id) and verify clock/round alignment before
  scoring frames+GSI against demo ground truth; keep raw demos/captures local/gitignored.
- Feed those perfect events through the same kill evidence → round facts → economy estimator path
  and compare against per-player real balances/equipment from the demo. This establishes how
  accurate the model can be with flawless recognition and highlights rule/inference errors before
  blaming OCR.
- Build paired datasets (live capture/OCR vs matching demo ground truth) to score components
  **separately**:
  - killfeed/detection recall & precision, duplicate rate;
  - killer/victim/assister/weapon/icon field accuracy;
  - player identity resolution & alias accuracy;
  - round association and late/post-round-kill attribution;
  - alive/dead/unknown classification calibration;
  - inventory/pickup/drop/save reconstruction accuracy;
  - cash/money/equipment prediction error.
- If demos are deleted after parsing, persist the needed per-round balances/equipment and
  normalized ground-truth events locally first (raw demos/captures remain local/gitignored, never
  committed).
- Inject deliberate errors (drop/corrupt a subset of reads/deaths/identities) and measure whether
  the error fades after a round or poisons the rest of the half. This tests dependency on
  cross-checks and unknown-state handling, not just clean-path accuracy.

### 5. Calibration and correlated readings

- Repeated OCR/detector readings of the same screens/frames are correlated; three agreeing reads
  of one unchanged crop are weaker than three independent observations. Do not treat repeated
  reads as independent votes without accounting for shared pixels/model.
- Calibrate model/icon/identity confidence against labelled crops/ground truth; keep model
  versions in evidence so version upgrades can be compared/replayed.
- Prefer preserving top-k candidates/unresolved observations over forced low-margin assignments;
  one wrong identity merge corrupts two players and potentially wallets/inventory.

### 6. Implementation priorities (provisional order)

1. Match state: match/round/phase/score and stable Team A/B ↔ side mapping.
2. Match-scoped player registry with stable IDs, team membership, aliases and unresolved states.
3. Killfeed detection/recognition/dedup normalized events with temporal windows.
4. Player lifecycle dead/survived/unknown and explicit saved/recovered/unknown inventory states.
5. Cash/equipment observations and scoreboard cross-check/discrepancy records.
6. Weapon observations vs possession hypotheses, team inventory, drops/recoveries.
7. Round reconciliation and economy projections once the above evidence is trustworthy.
8. Demo-calibrated evaluation harness with error injection/corrupted-event runs.

### 7. Rules/fairness note

Third-party live enemy-money/equipment readouts may be restricted by some competitive/league
rules (e.g. FACEIT/third-party software fairness policies) even if technically possible; verify
before exposing live enemy-economy estimates in online competitive contexts. Post-match analysis
and local friend-group use are safer, but do not assume tolerance everywhere.

## Open questions

- What independent source will provide death-count cross-checks when no player presses TAB (top
  HUD avatars/alive counts, GSI local stats, scoreboard on death/spectate, etc.)?
- What do GSI `player_state`/`player_weapons`/`player_match_stats` expose when spectating a
  teammate after death, and can buy-phase teammate/team-loadout UI be used as an optional
  local-team cash/loadout anchor without confusing it with the local-player anchor?
- How should `survived` be established in live play when scoreboard is never visible: remain
  `unknown` until next-round evidence, or use bounded assumptions? What is the least misleading
  representation for the economy engine?
- How large a labelled OCR/crop dataset is needed to calibrate confidence, and how should
  calibration be versioned per model/icon classifier?
- Can we reconstruct team weapon totals/inventory without unique weapon asset IDs, and what
  evidence is enough to mark a drop as recovered?
- How do disconnect/bot/reconnect/abandon money and equipment rules interact with the 5v5
  assumption, and which cases need explicit game-rule handling?
- What error-propagation thresholds should trigger a lower-confidence/unknown flag instead of a
  forecast number?
- Which live competitive environments/rules/leagues restrict live enemy-economy overlays?
- How do we retain enough calibration data without unbounded full-frame storage or leaking raw
  player identifiers into committed fixtures?

## Partial implementation note (provisional; 2027-01-01 / 2027-01-02): demo-derived semantic review lane

Partial progress only; the cross-check thresholds, calibration methodology, LODO/empirical
validation and live-vs-offline restrictions above remain open. A no-OCR, no-calibration semantic
review harness explores the demo ground-truth side of this ADR without treating local corpus
metrics as an accuracy gate. Relevant commits: `f7c6201` (semantic review lane + OCR-free prepass),
`009a32e` (ground-truth extraction hardening with the short-roster/cap slice), `de8a142` (eval
pipeline), and `bf2d6e0` (optional canonical eval resolution, ADR-008).

- `unified-economy-eval` extracts demo-derived ground truth through the canonical
  `src/lib/parserAdapter.js` seam and can stream per-demo/round/side/evidence-regime records
  (`rounds.jsonl`) pairing consolidated team + player estimates against demo truth, bands,
  deltas, identity/roster status, conflicts and provenance; deterministic `review.md` highlights
  top discrepancies for inspection.
- Optional truth-only fields (e.g. round-end cash/next pre-buy when not predicted) are shown
  without producing noisy missing-prediction flags; candidate round ends before freeze-end or
  without a valid winner/reason are ignored when extracting ground truth.
- Explicit local outputs stay under gitignored `eval/` because they may contain raw player
  names/IDs and demo truth; no raw artifacts are committed. Synthetic GSI fixtures remain generated
  data, not captured GSI, and semantic runs are explicitly sanity/inspection checks rather than
  LODO/calibration proof. The current local 44-demo review is therefore only a partial semantic
  sanity signal, not a validation gate or a locked calibration set.
- The same evaluation lane exposes the OCR-free deterministic killfeed/scoreboard prepass seam
  from ADR-006/008 and a reserved `visionPrepass` evidence slot. Calibrated OCR/vision likelihoods,
  clean real-capture accuracy evaluation, fixture refits and broader LODO work remain open.

## Extensible markers

The exact per-property confidence representation, cross-check thresholds, calibration dataset
format, evaluation tooling, and live-vs-offline restrictions are open. The durable invariants:
missing evidence must stay `unknown` (not implicitly survived), facts/derived/inferred/unknown
remain distinguishable, discrepancies are recorded rather than hidden, and demos calibrate every
pipeline component separately before OCR errors are blamed on the economy model.
