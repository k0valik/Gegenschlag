# EXTENSIBLE ADR-006: Scoreboard capture and shared OCR intake

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md)

## Context

The scoreboard is a second visual evidence source alongside the killfeed. Players see it only
while holding `TAB` (or opening the scoreboard overlay); some players press it intermittently and
some never press it at all. Short taps may fall entirely between 1 Hz OBS screenshots, so
scoreboard availability is inherently opportunistic, not guaranteed.

It contains information that is hard to obtain elsewhere:

- player names/team sections (useful for seeding/confirming the match player map and aliases);
- cumulative kills/deaths/assists per player;
- possibly money/loss bonus/equipment and other stats depending on scoreboard tab/mode;
- a second scoreboard tab/menu with extra stats such as utility damage, flashes thrown, etc.;
- during a live round, currently dead players may be shown dimmed/greyed out.

But it is also much harder to parse reliably than the killfeed:

- **Rows move.** Players are sorted according to whichever column the active player selected
  (kills, money, etc.). Row position/index is not player identity and can change between
  snapshots; two snapshots may have completely different ordering.
- **Columns/types change.** The scoreboard has multiple tabs/pages and possibly configurable or
  varying columns. Kill/death/assist values must never be conflated with utility damage, flashes
  thrown, money, ping, or another statistic.
- **Names may differ.** Scoreboard names can be truncated/colored/formatted differently from
  killfeed names; OCR may produce different variants of the same name.
- **Values are snapshots.** K/D/A are cumulative match values, not per-round events. Capture time
  is not necessarily the exact time the stat/changed row updated. A snapshot may arrive with a
  stale or mid-round UI state.
- **Dead-player dimming is visual state.** Dimming during a live round could help confirm that a
  player is currently dead, but it is affected by HUD/theme/opacity/resolution/compression and
  must not be mistaken for a death timestamp or cumulative death count.
- **Brief visibility and occlusion.** The scoreboard overlay can appear for a few hundred
  milliseconds, might cover parts of the screen, and may be missed by the screenshot cadence.

Therefore scoreboard evidence should be a **reinforcement/validation source** for the Match
Evidence Store, player identity and economy projections — not a required input and not a primary
source of death/kill events.

## Decision (provisional)

Treat scoreboard capture as another **opportunistic visual observation source** feeding the same
Match Evidence Store and player registry, with its own detector/recognizer/normalizer/cadence
tuned for snapshot UI.

### Shared foundations

- Use the same captured frame timing metadata and frozen GSI/round context as killfeed
  (EXTENSIBLE-001/002 timing coercion).
- Preserve frame timestamp/context and model versions with every scoreboard observation; OCR
  completion time is diagnostic only.
- Reuse the match player registry/alias resolver (EXTENSIBLE-004): scoreboard names can seed or
  confirm provisional killfeed identities; conflicts/ambiguous aliases stay visible.
- Reuse the same detector/recognizer separation where sensible: cheap scoreboard presence/tab/
  header detection; full OCR only when visible/changed or on a bounded refresh cadence.
- Emit observations to the same evidence store; Round Facts projection reconciles scoreboard,
  killfeed, GSI, and future sources instead of maintaining separate truth stores.

### Availability and capture behaviour

- **Never require scoreboard presence.** Some matches/players will yield zero scoreboard
  snapshots; the rest of the pipeline (killfeed, GSI, economy) must work unchanged.
- **Accept missed short TAB presses.** At 1 Hz capture, a brief scoreboard overlay can be
  entirely missed. A missed scoreboard is normal, not an error we must backfill. If later capture
  cadence/trigger improvements make short presses easier to catch, scoreboard evidence quality
  improves automatically.
- **Presence/tab detection first.** Detect whether the scoreboard is actually visible and which
  tab/page is active before running heavy recognition. Do not confuse the scoreboard with the buy
  menu, pause menu, demo controls, team menu, or another overlay.
- **Snapshot coalescing.** Repeated frames showing the same scoreboard state should collapse into
  one snapshot observation (or corroboration), not duplicate snapshots. Keep deterministic
  ordering by capture time/frame id and record `firstSeen`/`lastSeen`/visible duration if useful.
- **Bounded refresh / change detection.** While visible, OCR on change and/or a modest bounded
  cadence; avoid OCR churn if rows/values did not change. Compared to killfeed, scoreboard is a
  larger ROI and may be lower priority in the shared OCR queue; queue/priorities should be
  explicit, not starvation of killfeed evidence.
- **Retention/crop preservation.** Same as killfeed: do not depend on the 300-frame OBS retention
  manifold after recognition is queued; keep a bounded crop/snapshot reference or process before
  eviction. Raw full scoreboard crops should not be retained indefinitely by default.
  Match-scoped archives/corpus inputs are trimmed to the correlated match window (ADR-002): keep
  all in-match frames from warmup/game start through last gameover payload, but remove and do not
  feed main-menu/loading/post-gameover screenshots into the scoreboard/economy pipeline.
- **Mode gating.** Apply only to regular 5v5 competitive/Premier matches (and explicitly
  supported states); ignore warmup, casual, Wingman, deathmatch/arms race, danger zone,
  menus/replays, or modes where scoreboard layout/economy semantics differ unless explicitly
  supported and tested. Record the gate decision with evidence.

### Capture triggering: no global Tab key hook

Do **not** install a global low-level keyboard hook (Windows `SetWindowsHookEx`/raw input, Linux
`evdev`/uinput/global key grabbing, etc.) or inject synthetic Tab presses to trigger scoreboard
capture. Reasons:

- AV/EDR and anti-cheat heuristics reasonably treat global keyboard monitoring as keylogger-like
  behavior; even a pass-through hook can be suspicious, trigger permission prompts, or be blocked.
- On Wayland, global key grabbing is restricted/non-portable; evdev access needs elevated
  privileges and is a poor fit for the app security posture.
- A hook/grabbing layer risks swallowing or double-toggling Tab in-game, adding input latency, or
  interfering with the game at exactly the moment the scoreboard opens.
- No game memory/process access, DLL injection, overlays, config patching, or synthetic input
  should be introduced for scoreboard detection; OBS screen capture remains the external capture
  boundary.

Preferred approach: **passive screen detection**. Keep the normal persisted frame cadence (1 Hz)
and, if benchmarks show it is cheap, add an in-memory/ROI-only probe at a faster cadence (e.g.
2–4 Hz while CS2 is foreground and in a live competitive round) using OBS WebSocket
`GetSourceScreenshot` or equivalent existing capture path. Probe/capture only the CS2 game
viewport, never the desktop/other apps; transient probes stay in memory by default and raw
scoreboard crops persist only for explicit debug mode with bounded retention. When the
scoreboard detector fires, request/freeze a full-resolution viewport/scoreboard ROI immediately
with the same causal GSI context, emit the scoreboard snapshot evidence, and let the transient
probe image be reclaimed. If a very short Tab tap still falls between probes, accept the miss;
scoreboard is opportunistic reinforcement.

If a manual fallback is ever added, prefer an explicit opt-in user action (a deliberate non-Tab
shortcut or UI button using normal app/OS APIs, not a background key logger) and document that it
is user-triggered. Do not silently register a global Tab shortcut that competes with the game.

### Tab, header and column detection

Scoreboard parsing must be **layout/tab aware**:

- Identify the active tab/page (main scoreboard vs secondary utility/flash/etc. tab). If tab
  identity is uncertain, do not assume the column layout belongs to the main tab.
- Detect header row/column regions and map column headers to semantic fields (kills, deaths,
  assists, money, utility damage, flashes thrown, etc.) rather than assuming fixed pixel
  positions or fixed column ordering.
- Support the possibility of user/session column layout differences and sorting changes. Row
  order is volatile because players sort by the active column; **never key rows by visual index
  alone**.
- If a column/header cannot be recognized or is ambiguous, preserve the raw row/column matrix
  and mark it unclassified instead of assigning guessed values to kills/deaths/money/etc.
- Keep the second tab's extra stats separate from the main K/D/A fields; they are different
  semantic dimensions and must never overwrite or conflate main-tab values. Some extra stats may
  be useful later (e.g., utility damage evidence), but do not block initial scoreboard support on
  parsing all of them.
- Preserve the raw OCR cells, header tokens, tab/page label, bounding boxes, and parser/layout
  version so a later parser can re-interpret older snapshots without re-capturing them.

### Row identity and names

- Scoreboard row identity is established through the **player name/alias + team/side section**,
  not row position/order or visual proximity; sort order can change between snapshots, and
  position/row context may only help track a row across adjacent snapshots when content/time
  agree, never act as identity by itself.
- Scoreboard names can be truncated, spacing/punctuation-normalized, colored differently, or
  OCR-misread compared with killfeed names. Use the shared alias resolver and constraints
  (EXTENSIBLE-004); keep unresolved rows/ambiguous matches visible rather than merging by row
  order or mere proximity.
- Scoreboard can reveal players who never appeared in killfeed (especially low-action/never
  killed players). Let them create provisional match roster entries; later killfeed/scoreboard
  sightings reinforce/cross-link them.
- When a scoreboard shows the full roster, use it to **seed** Team A/B rosters; then killfeed
  reads become constrained classification among the known players rather than open-ended fuzzy
  merging. Resolve all names in a frame jointly with one-use roster-slot constraints where
  appropriate; do not independently greedy-match each row.
- Team/side section and row grouping provide side evidence; handle visual team ordering and
  halftime/OT swaps as temporal side state, not identity.
- If row grouping/team sections are ambiguous (e.g., collapsed teams/spectator view), leave
  rows unresolved rather than forcing a 5-player layout assumption.

### Cumulative K/D/A semantics and reconciliation

- Treat scoreboard kills/deaths/assists as **cumulative match snapshots** with unknown update
  latency, not per-round events.
- A single snapshot late in a match gives totals/roster confirmation, but cannot be safely
  decomposed into per-round kills/deaths without intervening snapshots/other evidence: if a
  snapshot gap spans multiple unknown rounds, do not fabricate a per-round distribution.
- Between snapshots, compare cumulative deltas with killfeed/GSI/demo evidence over the bracket:
  use scoreboard totals as aggregate constraints/reinforcement to confirm player identity,
  detect missed kills/OCR/alias errors, and flag uncertainty. Do not add cumulative totals to
  per-round kill/death ledgers or double count killfeed events.
- If a snapshot pair clearly brackets a single round (or a bounded interval with known context),
  aggregate deltas can raise confidence / suggest missing events; attribution to a specific
  round still requires timing/round context and should stay confidence-scoped.
- **Simultaneous trades/multi-kills:** several kills can occur between scoreboard samples, so do
  not arbitrarily pair independent killer-kill increments and victim-death increments into
  killer→victim events. Use scoreboard deltas as aggregate constraints, and only pair with
  killfeed/timing/other evidence.
- Hash/cross-check with GSI local stats/scoreboard displays where available; conflict evidence
  is preserved, never silently overwritten.
- Do not infer individual killer→victim associations, weapon evidence, or exact death timestamps
  from scoreboard aggregate counts. Those still require killfeed/GSI/other evidence.

### Current-dead dimming and row visual state

- Dimming/greyed-out rows during a live round may provide **weak current-state evidence** that a
  player is dead at the snapshot time (useful as corroboration or a fallback for death status).
- It is not a death event timestamp, not a cumulative death count, and not equivalent to the
  scoreboard death column.
- Detection is fragile: HUD/theme opacity, colorblind settings, resolution/compression, row
  hover/selection, animation, spectator/overlay states, and dead-player dimming differences can
  look similar. Calibrate per UI context and only use when confidence is meaningful.
- During freezetime/over/gameover/menu, dimming semantics may differ (all dead for next round,
  scoreboard state, etc.); do not convert dimming into a new death claim outside live-round
  context.
- Initial implementation can ignore dimming entirely and add it later as optional reinforcement;
  never make it a prerequisite for player map or death tracking.

### Money/equipment/other main-tab fields

- If the scoreboard displays money/loss bonus/equipment/team scores, capture them as timestamped
  snapshot observations with confidence and context, but determine their update semantics first.
- Distinguish generic current-cash observations from **buy-phase cash** snapshots (needed for
  next-buy recommendations); a cash value captured mid-round may differ from buy-phase cash due
  to rewards/spending.
- Scoreboard money can corroborate/lint the economy ledger (buy/eco/save checks), e.g. compare
  predicted `C_next = C_current - spending + rewards` against the next observed snapshot, but it
  should not blindly override current live GSI/local-player observations or deterministic economy
  rules; stale snapshot values and unknown buy-phase timing must be flagged. Between snapshots,
  observed cash deltas may reflect kills/rewards/spending/plant bonuses; correlate them with
  sessions only when event timing/evidence supports it and never assume a delta's cause from
  amount alone. Record reconciliation discrepancies as first-class evidence instead of silently
  adjusting balances.
- Second-tab stats (utility damage, flashes thrown, etc.) are optional/evidence-only fields for
  now; preserve them with clear column identity so they cannot contaminate economic fields.

## Alternatives considered

- **Treat scoreboard as the primary roster/death source.** Rejected: many players never/rarely
  press TAB, short presses are missed, and cumulative stats are not per-round event history.
- **Assume fixed row order/columns/tab.** Rejected: scoreboard sorting moves players and tab/
  column layouts vary; positional parsing would attribute stats to the wrong players/fields.
- **OCR the full scoreboard on every frame.** Rejected: expensive; scoreboard is sporadic and
  changed-based/bounded refresh is enough. Keep debug/benchmark mode only.
- **Treat dimmed rows as direct death events.** Rejected: visual-state fragility and timing
  ambiguity; weak reinforcement only.
- **Diff cumulative scoreboard values across arbitrary gaps and assign the deltas to rounds.**
  Rejected: gaps can span multiple rounds/deaths; only bounded/context-supported deltas are safe
  and must stay probabilistic.
- **Separate scoreboard parser with its own player-name table.** Rejected: splits identity and
  creates merge conflicts with killfeed; reuse shared registry/evidence.
- **Require scoreboard to seed player maps.** Rejected: killfeed/GSI must bootstrap identity;
  scoreboard confirms/extends opportunistically.
- **Global Tab key hook / synthetic input to trigger capture.** Rejected: keylogger/AV/anti-cheat
  optics, Wayland/permission issues, and risk of interfering with game input; use passive screen
  detection and adaptive probe cadence instead.

## Open questions

- Which exact scoreboard layouts/tabs/columns exist in CS2 competitive across resolutions, HUD
  scale, theme/colorblind settings and spectator/local states; how stable are header labels?
- How often is scoreboard visible during real matches (at 1 Hz), and should we later add a faster
  overlay-trigger/temporary capture path for short TAB presses?
- Does the main scoreboard show per-player money/equipment/loss bonus in all relevant states, and
  when do those values update relative to buy phase/round events?
- How can headers/tabs be detected robustly enough to avoid misclassifying columns without
  expensive OCR on every frame?
- What is the best reconciliation policy for cumulative K/D/A mismatch vs killfeed/GSI: flag
  missing kills, lower confidence, or infer only aggregate bounds?
- Is dead-player dimming reliable enough to invest in, or should it be permanently optional?
- How do scoreboard OCR jobs share the MNN queue with killfeed priority without delaying
  killfeed capture/recognition?
- Is a 2–4 Hz transient scoreboard probe affordable through OBS screenshot requests without
  stealing frames/time from the game or 1 Hz persisted capture? Should probe cadence adapt by
  phase (freeze/buy vs live)?
- Should scoreboard observations be persisted as snapshot evidence locally (bounded), and for
  how long/debug mode?

## Partial implementation note (provisional; 2027-01-01 / 2027-01-02): shared intake + deterministic prepass

Partial progress only; scoreboard layout/trigger/cadence/OCR/reconciliation decisions above remain
open. Relevant commits: `96584b4` (shared runtime intake), `de8a142` (unified evidence/scoreboard
brackets), `3d17f5d` (scoreboard UI consumption), `f7c6201` (OCR-free prepass/eval seam), plus
joint evidence follow-ups in `afcad12`/`7b63d86`.

- A partial scoreboard intake seam exists in the unified economy evidence compiler as snapshot
  brackets: rows are grouped by moment/observed timestamp, correlated duplicate brackets collapse
  rather than voting independently, conflicting values stay recorded, and monetary rows are
  confidence-scaled freeze-end evidence (mid-round cash is not treated as post-buy fact).
  Cumulative KDA/death deltas are cross-checked against kill evidence where context supports it.
- The deterministic scoreboard presence detector and OCR-free segmentation helpers are exposed to
  the offline evaluation/prepass lane (`economy_eval/vision_prepass.rs`), with a reserved
  `ReviewEvidence.visionPrepass` slot for future visual evidence. They detect/segment using
  validated raw pixels/templates but do **not** run OCR, load models, decode images or write files;
  no live scoreboard OCR bridge exists yet.
- Canonical evaluation resolution/ROI mapping is an opt-in experimental policy
  (`cs2-evaluation-1080p-v1`, commit `bf2d6e0`, see ADR-008); default source-resolution
  capture/archive behavior is unchanged. Labeled scoreboard accuracy/calibration and actual OCR
  parsing remain open.

## Extensible markers

Scoreboard layout/fields, video trigger/detection method, refresh cadence, dimming support,
which fields feed economy vs player map, and cumulative-stats reconciliation are all left open.
The firm shared baseline: same timing/context contract, same evidence store, same player identity
map, column/tab-aware parsing, identity independent of row sort order, and deterministic
non-destructive reconciliation with killfeed/GSI.
