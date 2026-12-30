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
  play a dead player cannot carry/save their weapon to the next round. Multiple evidence sources
  should collapse to one death claim, not multiple loss events.
- **Survivor / carry-over inference:** a player not known dead whose last observed weapon is W
  may carry W into the next round. This is probabilistic/inferential: pickups, drops, swaps,
  deaths, and unobserved changes can break it. Do not present it as confirmed next-round
  inventory without next-round GSI/scoreboard/visual confirmation.
- **Save / preserve:** a surviving player retaining their last known weapon is the “saved weapon”
  case; death removes the weapon from their next-round economy. There is no separate reliable
  “save” UI event in killfeed, so model survivor+last-weapon as an inference with confidence,
  not as an explicit event.

### Per-round player state (conceptual)

For each match-round and player, the projection can carry:

- alive/dead/unknown status and death evidence (source/confidence/time window);
- observations of weapons at times within the round, with source/confidence;
- last known weapon and timestamp/context;
- likely weapon at round end / probable carry-over, with confidence and reason flags;
- pickup/swap uncertainty and explicit unknown states;
- side in that round (from player identity map, including half swap).

Round start resets volatile round state; previous round's projected carry-over/equipment may
seed next round as a probabilistic prior, not a hard certainty. Recompute deterministically when
new evidence arrives (late OCR, scoreboard snapshot, manual correction).

### Economy-visible consequences

- Teammate death: teammate cannot save their weapon; their next-round economy should not assume
  carried weapon from the dead player; death evidence should be strong when corroborated.
- Enemy death: enemy lost their carried weapon (subject to their last-known weapon and any
  pre-death drop/pickup uncertainty); can update enemy equipment/loadout expectations with
  confidence rather than exact facts.
- Enemy observed killing teammate with AK: record enemy last-seen/had-AK at that time; if enemy
  later dies, their weapon is lost/possibly transferred; if they survive, they are more likely to
  carry AK next round. Avoid converting “had AK at kill time” directly into “enemy has AK at
  round start” or exact purchase money.
- Enemy kill evidence also helps match kill counts/round outcomes and economy income estimates
  when GSI misses kill events during gaps.
- What if the weapon was picked up earlier in the round? It still informs current carried weapon
  at kill time and probable final state; do not assume original owner/purchase. If the original
  owner died earlier and another player later appears with that weapon type, model as possible
  transfer rather than certain identity-linked weapon.
- Weapon icon classes must map to game weapon names/economy values through a versioned taxonomy
  (pistol/rifle/SMG/shotgun/sniper/knife/utility/etc.); unknown/ambiguous icons stay unknown
  rather than silently mapping to a value.
- Kills by bomb/world/suicide/teamkill may have no normal weapon-owner economy implication; treat
  victim death separately from weapon evidence and handle teamkill penalties only if rules/evidence
  support it.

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
- Manual/offline replay/calibration can compare projected facts to demo ground truth; live
  economy should only consume causally available facts/evidence, not demo future outcomes.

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
