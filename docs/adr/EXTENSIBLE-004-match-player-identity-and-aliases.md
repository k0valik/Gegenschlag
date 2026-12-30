# EXTENSIBLE ADR-004: Match player identity and aliases

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md)

## Context

Killfeed gives us names and name colors, not stable SteamIDs for every player. In a normal live
GSI feed the local player is known (SteamID/name/side), but other players may initially only
appear as strings in the killfeed. Names can be misread by OCR, can be similar to each other, or
can appear in different forms across frames. Later, scoreboard OCR can give a roster list, money
and stats, but initial identity must be built incrementally.

Competitive matches have useful structure: 5 players per team, fixed sides during a half, and a
side swap at halftime/OT. That structure helps constrain identity, but it also means a player's
side/color must not be treated as permanent identity (the same player moves from CT to T and
their killfeed name color/side changes).

## Decision (provisional)

Maintain a **match-scoped player registry** that maps internal stable player references to aliases,
a stable match **team identity** (`Team A`/`Team B`), and a temporal per-round **side** (`CT`/`T`),
with a separate optional cross-match alias dictionary deferred for later. Keep `team_id` and
`side` distinct throughout the app: teams are fixed for the match, while sides swap at
halftime/OT.

### Identity creation and anchoring

- The local player is anchored by GSI identity (SteamID/side/name) when available.
- Verify GSI `player`-block semantics after death/spectating: it may follow the currently
  spectated player rather than always the local player, and `allplayers_*` blocks are
  spectator/observer-oriented. Track the currently observed/spectated actor separately and never
  overwrite the local-player anchor just because the observed actor changes.
- If verified, a spectated teammate's GSI money/weapons and buy-phase teammate/team-loadout UI
  displays can be recorded as observations for that observed actor/local team; they are optional
  opportunistic anchors, not a full roster or enemy-money source. Record which actor was observed
  and keep local-player identity distinct.
- Known roster/scoreboard observations can seed or confirm player entries (scoreboard OCR later).
  One complete scoreboard snapshot can show all ten names and seed the roster; once seeded,
  killfeed reads become constrained classification ("which of these five?") rather than
  open-ended fuzzy merging. Still support incremental bootstrap when no scoreboard is ever seen.
- Killfeed names create provisional player entries when no existing match fits; repeated
  sightings and compatible context reinforce them.
- Unresolved/ambiguous OCR names remain candidate aliases/candidates instead of being forced into
  an existing player.
- Manual overrides/corrections should be possible later without deleting original alias evidence.

### Side and color handling

- Killfeed name colors provide side evidence, but do not hardcode raw RGB values. Calibrate color
  classes relative to the current frame/UI context; use the local player/known roster/side as an
  anchor when available.
- Side is **per-round/per-time**, not a permanent field of a player identity. Teams are stable
  (`Team A`/`Team B`); side is the team's current `CT`/`T` assignment. Track side transitions
  (especially half swap and OT) and re-evaluate color evidence after the swap.
- If color→side cannot be calibrated confidently, preserve the color observation and mark side
  uncertain; do not guess side solely from name color palette assumptions forever.
- Color/name rendering may be affected by HUD/colorblind settings, theme changes, or overlays;
  treat color confidence as adjustable and record raw color samples/region references.

### Alias matching

- Normalize OCR names before comparison: trimming, whitespace, case folding, Unicode/full-width
  and common OCR confusables (`0/O`, `1/l/I`, etc.), punctuation/diacritics where sensible;
  preserve the raw text for audit.
- Expect duplicate or copied names, clipped long names, emoji/non-Latin scripts, full-width and
  lookalike characters (`l`/`I`/`1`, `0`/`O`); a name string is evidence, never a key.
- Do not use scoreboard row position/sort order or killfeed vertical slot as player identity;
  scoreboard sort columns change and rows move. Visual position/row context may only help match the
  same row across adjacent frames when content/timing agree, never override name/team/roster
  identity evidence.
- When multiple names/rows appear in one frame (killfeed/scoreboard), resolve them jointly with
  roster constraints (e.g. each roster slot/team used at most once where appropriate), rather
  than independent greedy per-name merges; allow unresolved rows.
- Use fuzzy similarity (e.g. Levenshtein/Jaro-Winkler or similar) as a signal, not the only
  criterion. Constraints:
  - same or compatible current side/team when color/side is known;
  - cannot merge two players who are simultaneously present on the same side if that would make
    the roster exceed 5 or create contradictions;
  - one player cannot be alive as two distinct identities in the same round unless evidence
    supports an alias/misread;
  - scoreboard/GSI confirmations can resolve or override fuzzy candidate matches;
  - temporal continuity and repeated observations increase confidence.
- Prefer keeping two close names as separate provisional entities over merging two real people
  with similar names (`bob` vs `boob`/`bobby`); ambiguity can be resolved later by scoreboard or
  manual review.
- Alias matching should be deterministic and order-independent: sorting observations by capture
  time/frame/row and replaying gives the same resolution (or same explicit ambiguity set).

### Roster constraints and lifecycle

- Competitive assumption: 5 players per team, fixed teams with a half/OT side swap; use roster
  caps and side constraints as guards, not as a reason to silently drop evidence when observed
  data violates expectations. Default data collection to regular 5v5 competitive/Premier only;
  treat Wingman/casual/deathmatch/other modes as unsupported/ignored unless explicitly added.
- Handle halftime/OT side swap explicitly: identities persist, sides change; do not create new
  players merely because color/team changed.
- Handle disconnects/reconnects/bots/substitutions/abandoned matches pragmatically: extra/missing
  players are flagged, not forced into impossible counts, and the "ten fixed players" assumption
  must not be baked into identity. Verify how each case moves money/equipment (bow-out, bot
  takeover, reconnect) before relying on economy projections for those rounds. Non-competitive/
  warmup modes are ignored for economy evidence.
- Alias growth per player should be bounded and attributable: each alias carries observation
  evidence/source confidence; a player's display name can be chosen deterministically (e.g.,
  highest-confidence/most frequent) without erasing other aliases.
- Cross-match persistent aliases (same friend group over multiple sessions) are a later option:
  keep it separate from match-scoped identity so a bad fuzzy merge cannot contaminate future
  matches.

## Worked examples

- Local player “Alice” (known SteamID on CT) appears in killfeed with blue/CT color. This anchors
  CT color evidence for this HUD/theme and confirms the local identity.
- Unknown “Bob” kills “Charlie”; both names are colored T/Yellow. Both become provisional T-side
  players; future killfeed rows with small OCR variations (`B0b`, `CharIie`) may reinforce aliases
  after normalization/constraints.
- At halftime Bob/Charlie move to CT; their names may now render with CT color. Their identities
  continue; side history changes per round. The match registry must not split them into four
  players.
- Two players named `Alex` and `Aleks` exist on opposite teams: don't merge them; side context and
  roster observations keep them separate. If both are on the same team from a misread, flag
  ambiguity rather than reducing 5 actual players to 4.

## Alternatives considered

- **Use OCR strings as player identity directly.** Rejected: tiny OCR variations duplicate/split
  players and break kill/death/weapon accounting.
- **Map names globally from the start.** Deferred/rejected initially: same display names recur
  across matches/players, and early fuzzy merges can pollute future games.
- **Treat side/name color as part of the player ID.** Rejected: halftime swaps sides/colors;
  identity is persistent across the half while side is temporal.
- **Merge by lowest edit distance automatically.** Rejected: similar real names conflict and
  merge errors are hard to detect later; require constraints and preserve ambiguity.
- **Assume all players appear in GSI allplayers blocks.** Rejected for normal live GSI; the local
  player is reliable, other rosters may only emerge from killfeed/scoreboard/observer context.

## Open questions

- How to calibrate color→side robustly under themes/colorblind settings and at halftime? How much
  color evidence is needed before assigning side?
- What fuzzy thresholds/constraints work best on real OCR names without over/under-merging?
- Should match identity use a stable synthetic ID derived from first-seen evidence or a
  deterministic entity resolver keyed by roster observations?
- How are manual aliases/corrections persisted and kept separate from raw evidence?
- Do we need bot/substitute identity handling for competitive abandoned matches, and what is the
  minimum evidence for confirming a roster slot?
- Should a persistent alias dictionary be opt-in/local-only later, and how to avoid cross-match
  identity leakage?
- What exactly does GSI expose for a currently spectated/dead teammate (name, money, weapons/stats),
  and how reliably can buy-phase teammate/team-loadout UI provide local-team cash/equipment anchors?
- How should Wingman/casual/other modes be gated/labeled if support is ever considered?

## Extensible markers

This ADR intentionally leaves exact normalization, fuzzy thresholds, color calibration, roster
merge rules, and global-vs-match persistence open. The non-negotiable baseline is: side is
temporal, aliases are evidence-backed, ambiguity is preserved, and match identity stays separate
from any future persistent alias dictionary.
