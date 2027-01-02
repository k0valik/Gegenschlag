# EXTENSIBLE ADR-009: Killfeed/OCR follow-up — event taxonomy, round lifecycle, economy rules and future sources

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md),
[EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md),
[EXTENSIBLE-008](EXTENSIBLE-008-ocr-runtime-preprocessing-and-icon-templates.md)

## Context

A second-pass review of external design discussion notes (original prompts plus Claude/ChatGPT
suggestions, intentionally kept outside the repo for reference) against ADRs 001–008 found most
architectural points already captured. This follow-up ADR records only the reviewed cross-cutting
nuances and implementation guardrails so they are not lost while the earlier ADRs stay focused on
their primary topics:

- the normalized event layer needs an explicit event taxonomy and a clean direct-vs-derived
  distinction;
- round-start “everyone respawns alive” is not proof that anyone survived/saved in the previous
  round — lifecycle projections must keep those separate;
- economy estimates depend on exact, versioned game rules (loss bonus, kill rewards, plant/lose,
  etc.) that must be verified against the deterministic ledger/current CS2 rules rather than
  hardcoded from rough notes;
- additional future visual/GSI sources (spectated teammate state, buy-phase team loadout UI, top
  HUD alive indicators) should be optional observations with explicit actor/scope limits;
- capture privacy, mode gating, game-build versioning and default-in-memory retention apply across
  killfeed and scoreboard.

Everything here remains provisional design guidance, not a wire/storage schema.

## Review stance and anti-overengineering guardrails

- Claude/ChatGPT did not see our actual pipeline, fixtures, recordings, demos or replay tooling.
  Their suggestions are **directional brainstorming for blind spots/edge cases**, not mandates.
  Take the useful nuances; reject or park suggestions that conflict with the existing
  deterministic ledger/seams or add speculative enterprise architecture to a pre-MVP project.
- This is **not** a one-shot end-to-end implementation brief. We already have saved fixtures,
  real recordings/GSI captures, matching demos and parser/replay scripts; iterate incrementally,
  test detection/recognition/economy pieces separately against that material, and hillclimb with
  agents. Prefer the smallest measurable prototype over building the whole layered system up
  front.
- Treat the event/store/projection structures below as conceptual thinking aids, not a demand to
  implement a generic event journal, database, plugin system or full state machine immediately.
  Keep the durable invariants (preserve evidence/unknowns, provenance/versioning, never let noisy
  OCR rewrite deterministic economy facts), and add machinery only when experiments/data show
  the need.
- Verify external claims against our codebase and current CS2 behaviour before encoding them;
  this includes exact economy amounts/rules, GSI/spectator semantics and UI layouts.

## Decision (provisional)

### 1. Normalized event taxonomy and temporal fields

The normalization layer translates raw readings into semantic events while keeping direct
observations distinct from derived facts. Both may live in the normalized-event layer, but every
derived event references the rule/parser version and evidence ids used to derive it.

Candidate normalized event types (names illustrative, not locked):

| Event type | Origin | Meaning / notes |
| --- | --- | --- |
| `RoundStarted` | direct (GSI/timing) | New live/freeze round context; advances round id. |
| `RoundFreezeEnded` | direct (GSI/timing) | Buy/freeze phase ends; live-round rules apply. |
| `PlayerSpawned` | direct/GSI | Player present/alive at round start (subject to disconnect/bot exceptions). |
| `PlayerDeath` | direct observation (killfeed/scoreboard/GSI) or demo ground truth | Victim died; killer may be absent/unknown; includes time window. |
| `WeaponUseObserved` | direct observation | Player used weapon W at kill/time window; not proof of purchase/ownership. |
| `PlayerNameObserved` | direct observation | Raw OCR name/colour/bbox observation linked to frame/roster resolution. |
| `PlayerCashObserved` | direct observation | Current or buy-phase cash snapshot from scoreboard/GSI/UI. |
| `PlayerInventoryObserved` | direct observation | Observed weapon/equipment snapshot (scoreboard/spectated GSI/etc.). |
| `SideChanged` | direct/GSI | Team CT/T assignment changes at halftime/OT; identities/teams persist. |
| `RoundEnded` | direct/GSI/timing | Round outcome/score transition; post-round kills still need previous-round context. |
| `PlayerSurvivedRound` | derived | Only when independent death counts/round evidence establish it (ADR-007). |

A conceptual `MatchEvent` may carry:

```text
MatchEvent {
    event_id
    match_id
    round_id

    event_type
    actor_id?
    target_id?
    payload

    observed_at              // based on frame capture/GSI context, never OCR completion time
    estimated_event_time?    // { earliest, latest } appearance window for visually inferred events
    confidence_per_field     // or reference to structured confidence record
    evidence_ids[]
    origin                   // direct / derived / manual correction
    rule_or_parser_version   // when derived/normalized
}
```

Temporal rules:

- `observed_at` uses the causal frame capture/GSI timestamping foundation
  (`capturedAtMs`/frozen context); OCR completion time is diagnostic only.
- For killfeed events, `estimated_event_time` is an interval bounded by the last sampled
  frame/window where the row was absent (or the prior sample) and the first frame where it was
  seen. Do not present appearance time as exact server-tick time.
- Round/side/score transitions from GSI remain explicit events/context; late OCR readings are
  associated to capture-time context, never to the moment recognition completed.
- Manual corrections are new records referencing target events/observations with author/time/
  rationale; originals remain intact and projections are recomputed (ADR-001).

### 2. Round lifecycle, respawn vs prior-round outcome, and reconciliation

#### Round start resets current state, not last round's truth

In competitive CS2, active players spawn alive at the start of the next round (except
disconnect/bot/substitution exceptions). That supports a **current-round alive baseline**, but it
does not establish that a player survived the previous round or saved a weapon.

- Advance the round id and reset current-round volatile alive/died state from the spawn/round-start
  context.
- Retain match-scoped identity, team/alias history and all previous-round evidence.
- Keep the previous round's player outcome `survived` / `died` / `unknown`; if no death count or
  other independent evidence resolved it, it stays `unknown` despite the next-round respawn.
- Carry forward only explicitly confidence-scoped carry-over/save candidates into the new round as
  priors, never hard facts (ADR-005/007).

#### Death, drops and recovery

- `PlayerDeath` is definitive for the victim once accepted (with confidence): the player cannot
  personally save equipment in that round.
- The death creates a **possible dropped-equipment** record for their previously known inventory;
  it does not automatically decrement team weapon inventory and does not prove loss (a teammate
  may recover and save it).
- Recovery/retention is unknown unless observed/reconciled later; use explicit states rather than
  collapsing into a single player `primary_weapon`.

#### Round-end reconciliation examples

For each player, reconcile the previous round into next-round claims:

| Previous-round state | Next-round interpretation |
| --- | --- |
| Survived + known AK, no direct next-round inventory observation | `SAVED_CANDIDATE` AK, confidence-scoped; not `CONFIRMED_SAVED` |
| Survived + unknown inventory | Equipment unknown |
| Died + known AK, no recovery observation | AK possibly dropped/recoverable by teammate; personal save impossible |
| Died + no known weapon | No primary attributed; death still matters |
| Died + teammate observed recovering AK | AK possibly retained by that teammate (holder observation/confidence scoped) |
| Outcome `unknown` (missed death check) | Do not assume survived/saved; carry uncertainty/range/assumption trail |

A first usable projection should be able to express both player and team-level states, for
example:

```text
ROUND 8 — CT

Player A  Alive   AK observed   $4,800
Player B  Dead    killed by Enemy C (AK47)   $3,200
Player C  Alive   AWP observed  $6,500
Player D  Alive   no primary confirmed   $2,100
Player E  Dead    killed by Enemy D (M4A4)   $1,400

Team equipment:
  Confirmed:                  1 AWP, 1 AK47
  Potentially recoverable:    1 AK47, 1 M4A4
  Unknown:                    Player D primary
```

The exact labels/UI presentation are open; the important part is not labeling recoverable/
unconfirmed gear as confirmed saved.

### 3. Economy rule checkpoints and cash observations

The planning notes contain concrete economy-rule claims. **Treat them as items to verify**
against the existing deterministic economy ledger and the current CS2 game build/rules before
encoding; do not hardcode rough-note amounts as truth. The checklist to confirm/version:

- GSI/ledger team consecutive-round-loss tracking driving loss bonus; whether/where a win drops it
  one step.
- Kill rewards by weapon class (and how weapon icon classes map to reward categories).
- Team elimination bonus per Terrorist eliminated (rough notes claim $50 per T for CTs; verify
  whether this is team-wide/individual and current).
- Terrorist plant-and-lose bonus (rough notes claim $600; verify exact recipient/condition/current
  value).
- Claim that Ts still alive when time expires receive no loss bonus (verify current rule).
- Round-win/loss, bomb plant/defuse, teamkill penalties, and any other balance-changing events.
- Buy-for-teammate/drop/transfer mechanics: drops move weapons between players; buy-for-teammate
  moves cash/equipment between individual wallets. Estimate team-level totals/equipment first and
  split to players second; do not treat individual ownership as certain when transfers/loot exist.

Cash/evidence rules:

- Store **current cash** and **buy-phase cash** observations separately; a mid-round snapshot may
  differ from buy-phase cash due to kill/plant rewards or spending (ADR-006).
- Use observed cash snapshots as authoritative for their timestamp/phase and use event rules to
  explain deltas between snapshots:
  `C_next = C_current - spending + rewards`.
- A cash delta between snapshots can reflect kills, rewards, plant/defuse, spending or OCR error;
  correlate with event evidence only when timing/context supports it, never infer cause from
  amount alone. Record unexplained/contradictory deltas as discrepancy records instead of silently
  adjusting balances.
- Weapon icon at a kill proves use at that moment, not purchase/original ownership or survival of
  that specific weapon (ADR-005).

Rules/prices must be versioned. Demo ground truth can validate them offline, but live economy
must only consume causally available evidence/GSI, never demo future outcomes (ADR-007).

### 4. Additional visual/GSI sources and limits

Future or opportunistic sources may reinforce evidence, but each is actor/scope-limited:

| Source | Potential use | Limits / cautions |
| --- | --- | --- |
| GSI local player blocks (`player_state`, `player_weapons`, `player_match_stats`, etc.) | Local actor, cash, weapons, cumulative stats, phase/round info | Local/observed-player scoped; cumulative counters lag and can be affected by observed actor changes; not enemy roster data. |
| GSI after death / spectating teammate | Spectated teammate identity/money/weapons may provide local-team anchor | Must verify semantics; track observed actor separately; never overwrite local-player anchor or assume all players. |
| Buy-phase teammate/team-loadout UI or other HUD screens | Possible local-team cash/equipment observations | Layout/visibility/update semantics need verification; optional reinforcement, not required and not enemy data. |
| Top-HUD alive/avatar indicators | Optional current alive/dead/team-count corroboration | Visual fragility; not a death timestamp; not required (ADR-007). |
| Scoreboard OCR | Roster/names, cumulative K/D/A, optional money/equipment, dimmed rows | Opportunistic, sort-order/column/tab-aware, aggregate constraints only; see ADR-006. |
| Demo parser | Offline ground truth for kills/teams/purchases/pickups/equip/rounds/balances/equipment | Not live causal evidence; parsed event availability varies; local/gitignored raw data. |

General source rule: record provenance, observed actor/scope, timestamp/context and uncertainty;
never let an optional source silently replace a stronger direct observation or manufacture missing
roster-wide facts.

### 5. Mode gating, capture privacy and versioning

- **Default supported mode:** regular 5v5 Competitive/Premier with standard sides/economy. Treat
  Wingman, casual, deathmatch/arms race, danger zone, warmup, demo playback, menus/alt-tab and
  spectator/observer contexts as unsupported/ignored for economy evidence unless explicitly
  added and tested. Record the gate decision with each capture/evidence batch.
- **Capture scope:** capture only the CS2 game viewport/source region needed for HUD OCR; avoid
  capturing the desktop/chat/other applications and avoid full-frame WebSocket screenshots when an
  ROI/probe suffices (ADR-008). Normal operation processes frames/ROI in memory; raw frame/crop
  persistence is an explicit debug-capture opt-in with bounded retention, local-only and never
  committed.
- **Raw data for retraining/debugging:** keeping crops can help rerun better models/train
  classifiers, but it contains real player identifiers/names. Dataset export/training data must be
  deliberate, local-only/redacted appropriately; committed fixtures use synthetic/redacted data.
- **Versioning:** record CS2 game/build version where available, HUD scale/theme/sanitizer
  settings, capture profile, template index and model/backend versions with evidence. Validate/
  invalidate calibration after game/UI updates.
- **No hidden telemetry/network calls:** all OCR evidence/metrics stay local; runtime model downloads
  remain explicit manifest-managed/verified operations per project rules.

### 6. Testing/calibration residuals

- Keep the three foundation pieces from the discussions: **kept evidence**, **explicit unknown
  state**, and **scoreboard cross-check** (ADR-001/006/007).
- Use demos to build perfect event streams first, measure estimator ceiling/balance error, then
  score OCR/detection/identity/inventory/money separately with mixed live capture + matching demo
  ground truth; inject missing/corrupted reads to test error propagation.
- Ground-truth event availability caveat: `player_death`, `player_team`, `player_spawn`,
  `item_purchase`, `item_pickup`, `item_equip`, round events and per-round balances/equipment should
  be inspected per parser/demo; item drop/removal events may be absent or inconsistent. A missing
  parsed event is a ground-truth gap, not proof the event did not happen.
- When demos are deleted after parsing, preserve normalized ground-truth events/per-round
  balances/equipment and evaluation results locally before deletion.
- Validate model confidence calibration and icon/player-recognition metrics per model version;
  repeated OCR reads are correlated, not independent votes (ADR-007).

### 7. Deferred / lower-priority items

These were discussed but are intentionally not first-phase commitments:

- Unique physical `WeaponAsset` instance tracking (statuses like carried/dropped/picked-up/saved/
  lost) — optional after quantities/likely holders work; live OCR usually cannot identify which AK
  instance is which (ADR-005).
- Cross-match persistent alias dictionary — later opt-in, kept separate from match-scoped identity
  (ADR-004).
- Native source-resolution capture instead of OBS WebSocket/frame path — valuable if encoding cost
  or downscaling hurts, but requires cross-platform (Windows/Linux Wayland/X11) validation.
- Teammate/buy-screen/spectated-GSI anchors and top-HUD alive indicators — verify availability/
  semantics first; optional reinforcement only.
- Second scoreboard tab extra stats (utility damage, flashes thrown) — preserve raw/classified
  observations, but do not block core K/D/A/money/roster parsing on them.
- PP-OCRv6 Tiny/Medium/fallback detector and RapidOCR/native-runtime comparisons — benchmark
  matrix/strategy in ADR-008; implement fixed-layout segmentation first.
- Wingman/other modes, bot/substitute/abandon special rules — explicit later support/gating work.

## Alternatives considered

- **Fold every residual point into ADRs 001–008 immediately.** Done where a point directly
  corrected/refined an existing ADR; keeping the cross-cutting leftovers here avoids duplicating
  long sections and makes the second-pass review traceable.
- **Treat rough-note economy amounts as authoritative.** Rejected: they are discussion claims and
  game rules/prices change; verify against the deterministic ledger/current CS2 and version them.
- **Reset all prior-round outcomes to survived when players respawn.** Rejected: conflates current
  round spawn state with prior-round survival/save; missed deaths would silently become saves.
- **Let spectated teammate/GSI buy-screen info seed all-team money.** Rejected: actor/scope
  limits; optional observed-actor evidence only.
- **Start persistence of all raw frames for later model training.** Rejected for privacy/storage;
  default in-memory processing, explicit opt-in debug capture with bounded retention.
- **Add other modes through the same assumptions.** Rejected: team sizes/economy/UI differ; gate
  explicitly by mode.

## Open questions

- Which exact economy rules/values are already implemented and tested in the deterministic ledger,
  and which rough-note claims need new rule tests/version entries?
- How should prior-round `unknown` outcome be presented in forecasts alongside next-round
  respawned-alive state without confusing users?
- What is the best canonical event taxonomy/field naming, and how much of the demo `player_death`
  schema should normalized events mirror without implying unavailable fields?
- What exactly does spectated-teammate GSI / buy-phase team UI expose on Windows/Linux CS2 builds,
  and how stable/reliable is it across layouts?
- Which items in §7 should be scheduled first after the fixed-layout detector/icon/OCR foundation
  and baseline economy calibration exist?

## Partial implementation note (provisional; 2027-01-01 / 2027-01-02): causal evidence seam

Partial progress only; the event taxonomy/field names, live OCR producer, late-arrival lifecycle
policy, richer optional sources and economy-rule checklist remain open. Relevant commits:
`de8a142` (unified evidence compiler/constraints in the joint core), `f7c6201` (OCR-free
segmentation/prepass seam), with joint conflict/coherence follow-ups in `afcad12`, `7b63d86` and
`009a32e`. No live OCR bridge or production late-arrival handling is claimed.

- `unified/evidence.rs` explores causal cutoff (`observedAtMs <= asOfMs`) with
  timing/phase/provenance/confidence, collapses repeated correlated sightings without multiplying
  confidence, and records conflicts instead of overwriting evidence.
- `unified/segmentation_adapter.rs` adapts normalized OCR-ready segmentation JSON into kill/
  scoreboard/identity claims with causal capture timestamps (`observedAtMs`/`capturedAtMs`), drops
  file paths, preserves ambiguous identities/weapons/sides as explicit unknowns, and flags/skips
  rows missing required phase/timestamp context rather than fabricating facts.
- `unified/evidence_factors.rs` applies kill semantics once: assisters stay distinct and never
  receive kill reward; death constrains only the victim's personal save; weapon-at-kill is use
  evidence, not ownership/purchase; resolved-killer reward requires known sides/weapons and
  conflicting/unknown rewards are withheld; teamkill/suicide/world deaths follow rule cases.
- Offline/demo evaluation can exercise the same seam without allowing future demo facts into live
  estimation. Still open: actual OCR producer/live bridge (ADR-008/011), calibrated per-field
  likelihoods, late-arrival/out-of-order reconciliation and production corpus validation. Raw
  retention and capture lifecycle remain governed by ADR-002/012.

## Extensible markers

Event names/field shapes, economy rule amounts, reconciliation labels/UI, source additions, mode
support and deferred items are all provisional. The durable guidance: keep direct vs derived
provenance explicit, separate current-round spawn reset from prior-round survival, verify/version
economy rules before use, scope optional sources by observed actor/limits, default to private
in-memory viewport-only capture, and preserve residual edge cases/open questions rather than
silently dropping them. Nothing here requires implementing the full architecture before the
next incremental fixture/replay experiment.
