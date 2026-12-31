# EXTENSIBLE ADR-005: Kill evidence to round facts and economy

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md)

## Context

Killfeed OCR is expected to improve live economy reconstruction, especially for kills on both
teams that GSI-only flows miss (e.g., kills during 5–15 s GSI heartbeat/payload gaps, or enemy
kills not present in normal player GSI). A kill row with a weapon icon reveals something about
the killer's weapon and the victim's death, but economic consequences need a careful distinction
between **observed at a moment** and **inferred round/next-round state**.

Existing deterministic economy rules know money/loss bonus/buy mechanics; they should not be
fed raw “enemy had AK” guesses as if they were exact inventory facts. Conversely, OCR deaths are
useful hard-ish evidence because a dead player cannot save a weapon (in competitive no-respawn
play).

## Decision (provisional)

Project KillClaims (plus scoreboard/GSI evidence later) into explicit per-player/per-round
**Round Facts** with evidence state, then let economy/forecast consume those facts with
uncertainty rather than raw OCR.

### Core distinctions

- **Weapon observed at kill:** “player P killed victim V with weapon W at observed time window T”.
  This proves a weapon of class W was in P's hands at that kill moment (subject to OCR/icon
  confidence). It does **not** by itself prove P bought W at round start, still has it after the
  round, or that W maps exactly to a purchase price if picked up/swapped.
- **Death observed:** “player V died in round R (time window T)” with confidence. In competitive
  play a dead player cannot **personally** carry/save their weapon to the next round. Death drops
  carried weapons, and another player may pick one up and save it for the team; therefore a death
  must not automatically decrement the team's known weapon inventory. Multiple evidence sources
  should collapse to one death claim, not multiple loss events.
- **Assister vs killer:** a kill row may contain a killer, optional assister, and victim. The
  assister is semantically distinct from the killer: assists do **not** award kill-reward money,
  so the economy projection must never count an assister as a killer, emit a kill-reward event for
  the assister, or collapse the assister name into the killer field. Preserve killer, assister,
  and victim separately (including nullability/unknown/ambiguity) through segmentation, OCR,
  identity resolution, and round facts; use assister evidence only for assist stats/cross-checks
  or explicitly supported future features until a verified rule says otherwise.
- **Survivor / carry-over inference:** only a player whose round state is established as survived
  (not merely “not seen dying”; absence of a death observation is `unknown`, see
  [EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md)) with last
  observed weapon W may carry W into the next round. This is probabilistic/inferential: pickups,
  drops, swaps, deaths, and unobserved changes can break it. Do not present it as confirmed
  next-round inventory without next-round GSI/scoreboard/visual confirmation.
- **Save / preserve:** a surviving player retaining their last known weapon is the “saved weapon”
  case. A dead player cannot personally save, but a teammate can recover their dropped weapon and
  the team may still retain it. There is no separate reliable “save” UI event in killfeed, so model
  survivor+last-weapon as an inference with confidence, and model dropped/recovered weapons as
  team-level possibility until observed.

### Weapon observations vs possession hypotheses

- `weapon_observed_at_kill` is evidence of **weapon use** at a round/time window, not proof of
  round-start purchase, exclusive ownership, or continued possession. A weapon seen in the
  killfeed may be a teammate's drop, a buy-for-teammate transfer or an enemy/our-side looted
  weapon; do not attribute it to original purchase without evidence. Drops/buy-for-teammate moves
  affect individual wallets/ownership while team-level totals/equipment counts follow different
  invariants; estimate team total first, split to players second.
- Maintain possession hypotheses separately (`last_known_weapon`, confidence, last confirmed
  time), invalidated/decayed by death, new observations, round transitions, or long gaps.
- Observing a player using a pistol/knife later does not by itself prove their previously observed
  rifle was dropped — they can still carry it as a secondary/primary slot. Only evidence of a
  drop/pickup/exchange or round transition changes possession more strongly.
- Live killfeed OCR generally cannot identify a unique physical weapon instance (two players may
  have AKs). Start with weapon quantities/likely holders rather than pretending to track unique
  asset IDs; a future `WeaponAsset` model (`CARRIED`/`DROPPED`/`PICKED_UP`/`LOST`) is optional
  after the basics are reliable.

### Per-round player state (conceptual)

For each match-round and player, the projection can carry:

- `died`/`survived`/`unknown` status and death evidence (source/confidence/time window);
  “not seen dying” defaults to `unknown`, not `survived`;
- Round-start baseline/reset: at the start of a new live round, active/spawned players are
  mechanically alive again; reset current-round volatile `alive/died` state and advance the round
  id, but do not retroactively promote the previous round's `unknown` outcome to `survived` or
  erase prior-round death/evidence. Carry only probabilistic carry-over claims into the new round.
  Missing players/disconnects/bots are handled as exceptions to the spawn baseline.
- observations of weapons at times within the round, with source/confidence;
- possession hypotheses / last known weapons, with timestamps and decay/conflict flags;
- possible dropped/recovered weapons and team-level weapon inventory separately from personal
  ownership;
- likely weapon at round end / probable carry-over, with confidence and reason flags;
- pickup/swap uncertainty and explicit unknown states;
- side in that round (from player identity map, including half swap).

Round-end reconciliation states should be explicit: `CONFIRMED` only with direct next-round/
current inventory observation; `SAVED_CANDIDATE` when survived + last-known weapon without direct
confirmation; `POSSIBLY_DROPPED/RECOVERABLE` when dead + last-known weapon and recovery unknown;
`UNKNOWN` when prior survival or inventory is missing. Never label `CONFIRMED_SAVED` from
survival+last-known-weapon inference alone.

Round start resets volatile round state; previous round's projected carry-over/equipment may
seed next round as a probabilistic prior, not a hard certainty. Recompute deterministically when
new evidence arrives (late OCR, scoreboard snapshot, manual correction).

### Economy-visible consequences

- Teammate death: teammate cannot personally save; their weapon is dropped and may be recovered
  by a teammate. Do not assume the team lost the weapon or that the dead player carries it next
  round; track personal loss vs team recovery separately. Death evidence should be strong when
  corroborated.
- Enemy death: the enemy player's possession ends and their carried weapon is dropped/recoverable
  by others; do not assume the enemy team's total inventory lost it without later evidence.
  Update enemy loadout expectations with confidence/ranges rather than exact facts.
- Prefer estimating **team total economy/equipment first and splitting to players second**: drops
  and buy-for-teammate transfers make individual ownership uncertain. Keep per-player ranges or
  hypotheses rather than a single authoritative number.
- Do not let a money estimate rewrite an observation: “he couldn't afford an AWP” may mean the
  money estimate is wrong or a teammate dropped it; retain the observed weapon/use and flag the
  discrepancy.
- Economy rule checkpoints mentioned in planning notes must be verified against the existing
  deterministic ledger and current CS2 rules/version before being relied on (do not hardcode
  rough-note claims): GSI team consecutive-round-loss/loss-bonus progression and win step-down;
  kill reward by weapon class; team elimination bonus per T eliminated (rough notes claim $50
  per T for CTs); T plant-and-lose bonus (rough notes claim $600); T survivors at time expiry
  receiving no loss bonus (claim to verify); plant/defuse/round-win/loss rewards; teamkill
  penalties; buy-for-teammate/drop transfers. See ADR-009.
- Store current-cash observations and buy-phase cash observations separately when available; cash
  deltas between snapshots can reflect kills/rewards/spending/plant bonuses, so correlate with
  events only when timing/evidence supports it and record unexplained deltas as discrepancies
  rather than silently adjusting balances.
- Enemy observed killing teammate with AK: record enemy last-seen/had-AK at that time; if enemy
  later dies, their weapon is lost/possibly transferred; if they survive, they are more likely to
  carry AK next round. Avoid converting “had AK at kill time” directly into “enemy has AK at
  round start” or exact purchase money.
- Enemy kill evidence also helps match kill counts/round outcomes and economy income estimates
  when GSI misses kill events during gaps.
- Kill-reward income belongs to the killer only; assists are tracked separately and pay no kill
  reward. Do not infer extra kills or income from an assister field.
- What if the weapon was picked up earlier in the round? It still informs current carried weapon
  at kill time and probable final state; do not assume original owner/purchase. If the original
  owner died earlier and another player later appears with that weapon type, model as possible
  transfer rather than certain identity-linked weapon.
- Weapon icon classes must map to game weapon names/economy values through a versioned taxonomy
  (pistol/rifle/SMG/shotgun/sniper/knife/utility/etc.); unknown/ambiguous icons stay unknown
  rather than silently mapping to a value.
- Keep **visual template identity separate from semantic weapon/economy class**, and keep the
  taxonomy/versioned reward mapping separate from matching code:
  - Multiple visual icons may normalize to one semantic class when game rules make the
    distinction irrelevant: all knife variants/skins are `knife`/`is_knife` for kill semantics
    and knife-reward purposes, so matching should not report ambiguity between two knife variants
    as a weapon conflict (preserve raw variant/template id separately if desired).
  - Conversely, do not assume a broad weapon category shares one economy behavior. In
    particular, do not blindly collapse all shotguns into one generic class: different shotguns
    may have different kill-reward semantics (e.g. verify XM1014 vs Sawed-Off before grouping).
    Preserve distinct weapon ids where recognizable and let a verified, versioned reward-class
    map decide aliases/groupings. If a match is ambiguous between weapons with different reward/
    economy semantics, keep the ambiguity and confidence warning rather than forcing one class.
  - Icons used only for presentation (decorative/stickers) or unknown raw glyphs stay unknown;
    do not invent a weapon/economy consequence from an unclassified glyph.
- Kills by bomb/world/suicide/teamkill may have no normal weapon-owner economy implication; treat
  victim death separately from weapon evidence and handle teamkill penalties only if rules/evidence
  support it. Suicides/falls/environment/bomb deaths still count as victim deaths with no rewarded
  killer.
- Dead players can still author kills with thrown grenades/molotovs; posthumous kills still pay
  and destroy/drop equipment where rules apply. Kills after the round is decided can also still
  pay/destroy equipment; assign them to the prior round with explicit timing/round-boundary
  context rather than dropping them.

### Interaction with deterministic ledger/forecast

- Keep existing economy ledger rules authoritative for money/loss bonus/buy accounting. Round
  Facts add evidence and uncertainty; they do not bypass rules.
- Where a fact is uncertain (e.g., probable carry-over), feed a confidence/range or expected-value
  treatment into forecast rather than forcing exact inventory. Preserve an explicit assumption
  trail so forecasts can be explained.
- GSI local player state, scoreboard snapshots, and killfeed evidence may overlap; reconciliation
  should prefer the most direct/current evidence for each field and retain conflicts.
- Do not double count kills/deaths across overlapping sources (killfeed repeated frames, scoreboard
  cumulative K/D, GSI player death events); projections should be idempotent and deduplicated.
- Manual/offline replay/calibration can compare projected facts to demo ground truth (item
  purchase/pickup/death, per-round balances/equipment); live economy should only consume causally
  available facts/evidence, not demo future outcomes. See EXTENSIBLE-007 for the demo-calibrated
  evaluation plan and unknown-state cross-checks.

## Worked examples

- **Teammate dies to enemy AK:** KillClaim records victim death + enemy killer had AK. End-of-round
  projection: teammate dead (cannot save); enemy survived with last-known AK (probable carry-over
  if not later seen dead/with another weapon). Next round teammate starts without saved rifle;
  enemy equipment estimate carries AK with confidence.
- **Enemy dies after getting a kill:** Killer's weapon was AK at kill time; later enemy dies. Round
  projection marks enemy dead; any prior enemy AK carry-over for next round is removed/uncertain
  (weapon lost or potentially picked up by someone else if observed later).
- **Teammate kills enemy with M4, survives:** enemy dead; teammate last-known M4 survives; teammate
  next round probable saved M4. If M4 icon OCR low confidence, keep lower confidence/unknown.
- **Teammate dies, another recovers weapon:** dead teammate cannot personally save, but if a
  teammate is observed with/recovers the dropped weapon and survives, the team may retain it;
  track the recovery/team inventory rather than marking the weapon team-lost.
- **Posthumous/molotov kill:** killer dies, grenade/molotov kills later; valid kill and equipment
  consequence for the round, even though killer is dead at the kill moment.
- **Killfeed missing due OCR miss:** no death claim invented; GSI/scoreboard/next-round facts may
  still reveal the death; conflict/uncertainty remains explicit.
- **Bomb explosion kills:** killfeed may show nothing; round outcome/bomb/GSI facts still mark
  victims dead per rules; don't require killfeed row for all deaths.

## Alternatives considered

- **Treat weapon icon at kill as exact inventory/purchase for whole round.** Rejected: pickups,
  swaps, OCR uncertainty and timing make this overconfident.
- **Propagate kill events directly into money/loss calculations.** Rejected: economy ledger must
  keep rules/determinism; project facts + confidence and let existing accounting consume them.
- **Ignore weapon evidence and only use deaths.** Leaves useful enemy-economy signal on the table,
  especially during GSI gaps; but keep it as probabilistic evidence.
- **Assume survivor keeps weapon with certainty.** Rejected: pickups/losses/unobserved events can
  change inventory; model as probable/inferred.
- **Use scoreboard cumulative stats as per-round kills directly.** Rejected: need deltas and
  snapshot timing; raw cumulative values can double count or be stale.

## Open questions

- How should probable carry-over confidence decay with observation age, round-end chaos, or
  missing evidence near round end?
- Which of the rough-note economy rules (kill rewards, CT elimination bonus, plant-and-lose bonus,
  time-expiry/no-loss-bonus) are already represented in the deterministic ledger, and which need
  explicit versioned tests/corrections?
- What is the minimal taxonomy of weapon icons/classes required now, and how do unknown/ambiguous
  weapon icons flow? (Preserve raw token; map known classes incrementally.)
- Should Round Facts expose multiple hypotheses (e.g., “had AK” vs “picked up AK”) or only
  confidence-scored expected inventory for economy?
- How to reconcile enemy equipment when only death is known (no weapon observed before death) —
  fall back to prior/economy model assumptions with explicit uncertainty.
- Which non-weapon kill flags (wallbang/flash/smoke/airborne/headshot) matter for future analysis vs
  just diagnostics? Keep them stored without requiring them for economy.
- How do manual corrections/revisions affect already projected rounds/forecasts?

## Extensible markers

Weapon taxonomy, confidence math, hypothesis representation, and how much uncertainty the
economy model consumes are intentionally open. The invariant to preserve: **observed-at-kill,
death, and inferred carry-over are distinct states**, and the economy ledger consumes projections
with provenance/confidence rather than raw OCR assertions.
