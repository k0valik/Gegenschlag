# EXTENSIBLE ADR-003: Killfeed normalization, dedup and round association

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md)

## Context

A killfeed snapshot is not a single event. It can contain several rows, rows linger for roughly
6 seconds, and new rows push/stack relative to old ones. Across consecutive frames the same kill
appears repeatedly, sometimes with slightly different OCR text (alias variations), partial icon
reads, or different crop/confirmation quality.

Killfeed UI rows contain killer name, victim name, optional assister name, weapon/icon glyphs and
optional modifier icons (wallbang, flashed, through smoke, headshot, airborne/“flying”, etc.).
The most important semantic output is killer + victim (plus enough time/round context); icons and
assists are valuable supporting evidence but must not make the core kill association brittle.

We also have to handle round boundaries: a kill at the end of a round can remain visible while
the next round's freezetime/over phase starts; gameover/menu frames can retain stale killfeed
entries; post-game world/self deaths or irrelevant UI can appear. Competitive matches are fixed
5v5 sides (normally one death per player per live round), which gives useful constraints but
still needs care around teamkills/suicides/world deaths and OCR errors.

## Decision (provisional)

Normalize every recognized snapshot into row observations, then group them into stable
**KillClaims** across frames before projecting round facts.

### Row parsing / normalization

- Preserve the raw recognized row (text, icon tokens, colors, bbox, confidence, model/frame
  version) and produce a normalized row with:
  - raw and normalized killer/victim/assister name strings;
  - resolved player references when confident (see EXTENSIBLE-004), otherwise provisional refs;
  - side/color evidence per name (not hard-coded RGB assumptions);
  - weapon token/class if recognized, otherwise unknown (never drop unknown icons);
  - optional modifier flags as recognized (headshot/wallbang/flash/smoke/airborne/etc.), with
    per-field confidence and raw tokens preserved;
  - row order/position in snapshot and capture frame timestamp/window.
- Weapon/flags should be an extensible taxonomy: map known icon IDs to canonical categories later,
  but store raw/unknown tokens so new icons or UI updates do not require reinterpreting history.
- Do not require icons/assists to accept a kill: killer+victim is the core claim; icon/flag
  parsing is supplementary and can be partially unknown.
- Support unusual death categories explicitly: normal enemy kill, teamkill, suicide, environmental/
  fall death, bomb-related death, and unknown attacker; killer and victim references must be
  nullable independently. Never invent a killer when only a victim/death is visible.
- Use the demo `player_death` schema as an extensible target where useful: killer, victim,
  assister, weapon/item, headshot, penetrated objects/wallbang, through-smoke, no-scope,
  attacker-blind/flashed, attacker-in-air (plus parser-provided damage/hitgroup/original-owner if
  available). Killfeed OCR cannot reliably recover damage, hitgroup, original owner or exact
  penetration counts; record those as unavailable/unknown rather than inferring them.

### Stacking and cross-frame grouping

- Treat each frame as a **set/list of active rows**, not “one kill per frame”.
- Candidate dedup signatures should combine available information: round context + resolved
  killer/victim/assister + weapon/icon fingerprint + special flags + temporal overlap. Never rely
  solely on exact OCR strings or screen coordinates. When the victim is still unresolved, fall back
  to normalized text + icon fingerprint + image similarity + a short temporal window; merge
  partial observations of the same event (e.g. killer/victim known but weapon unknown in one
  frame, AK in a later frame) into one claim rather than emitting duplicate kills.
- Keep `observed_at` and the estimated event-time interval separate: the earliest time is bounded
  by the last frame/window where the row was absent (or prior sample) and the latest by the first
  frame where it was seen; do not present appearance timing as exact server-tick event time.
- Track rows across frames using normalized row evidence, player alias resolution, relative
  ordering/position, and temporal overlap. Rows can shift and disappear independently; avoid
  assuming a fixed vertical slot.
- Create/update a `KillClaim` per probable event with `firstSeenAtMs`, `lastSeenAtMs`,
  frame/observation sightings, and confidence/corroboration. The event's game-time interval is
  bounded by the last sample before first seen and the first-seen sample; do not pretend to know
  exact milliseconds unless frame timing/linger analysis later supports narrowing.
- Use deterministic ordering/tie-breaks: e.g. canonical ordering by
  `(capturedAtMs, frameId, rowIndex)` and stable claim ids derived deterministically from evidence,
  never from OCR completion order.
- Deduplicate repeated sightings of the same row/claim; multiple consistent sightings raise
  confidence, but one sighting from a low-confidence transition frame may remain tentative.
- Merge/split ambiguity should be preserved: if two rows cannot be reliably associated across
  snapshots, keep candidate claims/unresolved state rather than forcing a false merge.

### Round association rules

- Use the frozen causal GSI context from timing coercion for frame→round/phase context; keep
  boundary alternatives when the frame is within tolerance of a round/phase transition.
- In competitive play, a victim can normally die only once per live round. This is a strong
  dedup/validation constraint: multiple rows for the same victim in one round should usually
  collapse to one kill claim; conflicting killers for the same victim in one round must be flagged
  as a conflict, not silently accepted as two deaths.
- Killfeed lingering into next-round `freezetime`/`over`/transition: allow a previous-round
  candidate association for claims that were already visible at/near the prior round end.
  Do not create a death for the new round merely because the row remains on screen during
  freezetime. Keep candidate round association and confidence explicit.
- **New rows during `over`/early `freezetime` are not automatically linger.** A row first seen
  after the round transition may be a late/post-round-decision kill (kills after the round is
  decided can still pay rewards and destroy/drop equipment). Keep it as a previous-round
  candidate, not silently discarded as linger and not assigned to the next round.
- Gameover/menu/post-game: killfeed rows visible after gameover or during menu/map removal are
  post-game context; do not feed them into the active economy round. Exclude known post-match
  world/self kills if identifiable; still preserve them as diagnostics if useful.
- Warmup / non-competitive modes: ignore for economy evidence (pipeline should gate on mode when
  available).
- Kills at the round-ending tick (including round-ending kills) remain valid for that round; a
  killfeed linger observed later must not be dropped merely because the capture time is after
  round end.
- Assists are separate from killer/victim. Keep assister evidence if recognized (for future
  features/validation), but do not require it for kill propagation and do not turn assists into
  extra kills. A CS2 assist pays no kill-reward money, so never collapse an assister into the
  killer role or let economy estimation treat an assist as a kill; preserve killer, assister,
  and victim as distinct fields/boxes with independent unknown/ambiguous states (see
  [EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md)).
- Teamkill/suicide/world/fall/environment/bomb death cases need explicit handling: killer/victim
  may be same or absent; bomb-explosion deaths may not appear as ordinary killfeed rows; do not
  invent a killer where OCR shows none. Teamkills can have money penalties; environment/suicide
  deaths still remove the victim from the round.
- **Dead players can still author kills.** A grenade/molotov thrown before death can kill later;
  a killer's current alive status being false must not invalidate a valid posthumous kill or
  kill-award evidence. The killer's weapon observation relates to when the utility was used, not
  necessarily the kill timestamp.
- **Missing killfeed row is not proof of survival.** Absence of a death claim leaves the player's
  round state `unknown` until another source/count corroborates survival; see
  [EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md).

### Conflicts, confidence and reconciliation

- Store raw observations alongside resolved claims so later model improvements or manual review
  can revisit ambiguous decisions.
- **Name-image cache ambiguity is not an OCR skip.** Strips whose visual cluster match is
  ambiguous are OCRed independently as standalone fallback evidence (no cluster assignment and
  no reuse of another cluster's OCR payload), and remain unresolved candidates for identity/
  multi-frame row-tracker resolution (ADR-004/011). Never force-merge ambiguous crops or drop
  their OCR recognition just because visual clustering is uncertain; only low-quality/unreadable
  strips may defer/defer-to-retry recognition while visible.
- A claim's confidence should reflect corroboration, OCR confidences, frame boundary ambiguity,
  player-alias ambiguity, and conflict state.
- Cross-checking with scoreboard OCR, GSI, or demo replay later can confirm/refute claims; never
  erase original conflicting evidence silently.
- Late OCR of an earlier frame can strengthen or conflict with an existing claim; merge using
  capture time/window ordering so the result is independent of arrival order.

## Worked examples to keep in mind

- **Single kill:** one row appears at frame F, visible for frames F..F+5, disappears. Should
  produce one kill claim with first/last seen window, one victim death, killer/victim/weapon
  observations, and repeated sightings as corroboration.
- **Stacked double kill:** two rows visible; one may disappear before the other. Group each row
  independently using victim/killer/order/time; do not emit a new kill for the lingering row on
  every frame.
- **Kill at round end:** kill occurs just before round ends; row remains visible into next
  freezetime. Claim belongs to prior round; next round gets no phantom death.
- **OCR name drift:** same kill recognized as slightly different alias spellings across frames
  (e.g. letter confusion). Player map should merge aliases when constraints support it; if
  ambiguous, claim carries alias candidates rather than duplicating kills.
- **Two kills same victim in one round:** cannot normally happen; flag conflict and pick/retain
  evidence according to confidence/reconciliation instead of blindly creating two deaths.
- **Post-game world kill:** visible after gameover/menu; exclude from economy round facts and mark
  post-game.
- **Post-round-decision kill:** a new row appears around/after round end; keep as previous-round
  candidate and apply post-round-decision payout/drop semantics rather than dropping it or
  booking it into the next round.
- **Posthumous grenade kill:** killer died before the grenade detonated; still a valid kill for
  the round, with the killer's death and weapon-use observation both retained.
- **Missing death OCR:** no row read for a victim; do not assume they survived/saved unless a
  death-count/scoreboard/HUD cross-check rules out a missed death (EXTENSIBLE-007).

## Alternatives considered

- **Dedup by exact OCR string equality.** Rejected: OCR varies by frame/alias and names/icons can
  be misread; would create duplicate kills.
- **One kill per detector trigger.** Rejected: stacked rows and repeated frames would multiply
  events.
- **Trust killfeed first-seen timestamp as exact event time.** Rejected: sampling/linger and OCR
  latency make it an interval; exact millisecond events are unnecessary for round/economy use.
- **Hard-associate any killfeed row seen during freezetime to the new round.** Rejected: linger
  from the previous round is common; preserve candidate/previous-round association.
- **Use only victim uniqueness without conflict flags.** Rejected: hides OCR/model or UI edge
  cases; conflicts are useful diagnostic signals.

## Open questions

- Exact linger duration and row stacking behavior on native CS2 HUD/resolutions; calibrate from
  recorded frames instead of assuming always 6 s.
- How to match rows across frames when two different players have similar names or rows shift
  order (alias confidence + position/order + constraints)?
- How to model teamkill/suicide/world kills in competitive and whether economy projections care
  about them beyond victim death (e.g., money penalties, no killer weapon evidence).
- Which demo `player_death` fields can ever be recovered visually versus always remaining unknown
  (damage/hitgroup/original owner/penetration count), and how should unavailable fields be shown?
- How to reconcile killfeed absence of bomb-explosion deaths with round outcome/scoreboard.
- What deterministic claim-id scheme/merge order works best once storage format is chosen?
- Should post-game/warmup kill observations be discarded entirely or kept in diagnostics under a
  separate flag?

## Extensible markers

The claim-matching algorithm, exact tolerance windows, icon taxonomy and confidence aggregation
are intentionally uncommitted. The core invariants — raw rows preserved, deterministic grouping,
victim/round constraints, cross-round linger support, and non-destructive conflict handling —
should survive later refinements.
