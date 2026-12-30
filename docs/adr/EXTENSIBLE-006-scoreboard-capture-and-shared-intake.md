# EXTENSIBLE ADR-006: Scoreboard capture and shared OCR intake

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md)

## Context

The scoreboard is a second visual evidence source alongside the killfeed. It can potentially give:

- roster/player names and team/side membership (important for seeding/confirming the match player
  map);
- kills/deaths/assists (cumulative per match or round-ish snapshots — need delta/timing care);
- money/cash per player if visible in the relevant UI/scoreboard mode;
- equipment/weapon/armor/defuse/highlight info depending on scoreboard mode and game state;
- loss bonus/round/team score context if displayed.

Unlike the killfeed, the scoreboard is not always visible: it may appear only while a key/overlay
is held/toggled, its layout differs between screens/resolutions/modes, and some fields may not be
available or may only apply to certain rows/teams. It also changes outside kill events (buy phase,
end of round, equipment changes), so its capture cadence and dedup logic cannot simply mirror the
killfeed's event-driven trigger.

However, scoreboard capture should share the same foundations as killfeed capture: frame timing
and frozen GSI context, Match Evidence Store, player identity/alias map, OCR model management, and
deterministic evidence/projection boundaries. Building a separate parallel identity system would
split aliases and create conflicts.

## Decision (provisional)

Treat scoreboard capture as another **visual observation source** feeding the same Match Evidence
Store and player registry, with its own detector/recognizer/normalizer/cadence tuned for snapshot
UI.

### Shared foundations

- Use the same captured frame timing metadata and frozen GSI/round context as killfeed
  (EXTENSIBLE-001/002 timing coercion).
- Preserve frame timestamp/context and model versions with every scoreboard observation; OCR
  completion time is diagnostic only.
- Reuse the match player registry/alias resolver (EXTENSIBLE-004): scoreboard names can seed or
  confirm provisional killfeed identities; conflicts/ambiguous aliases stay visible.
- Reuse the same detector/recognizer separation where sensible: detect scoreboard presence/change
  cheaply, run full OCR only when visible/changed or on a bounded refresh cadence.
- Emit observations to the same evidence store; Round Facts projection reconciles scoreboard,
  killfeed, GSI, and future sources instead of maintaining separate truth stores.

### Scoreboard-specific capture behaviour

- **Presence/trigger:** scoreboard is optional/overlay UI. Detect whether it is visible before
  trying to parse player rows; do not run expensive OCR continuously when closed. Capture while
  it is shown, with bounded refresh cadence and change-triggered updates (e.g., money/KD rows
  change during buy/round).
- **ROI/layout:** scoreboard occupies a larger/changing region than the killfeed and depends on
  overlay mode, HUD scale, resolution, aspect ratio, team expansion/collapse, and spectator/local
  state. Treat layout/ROI configuration as extensible and versioned; preserve raw crop/ROI
  coordinates for debugging.
- **Snapshot dedup:** consecutive frames showing the same scoreboard state should collapse into
  one snapshot observation (or corroboration), not multiple scoreboard facts. Use deterministic
  frame ordering/time windows.
- **Temporal semantics:** scoreboard shows a snapshot, not necessarily an event time. Cumulative
  K/D must be converted by deltas against previous snapshots/GSI, accounting for round boundaries
  and reset/swap; a kill seen on scoreboard at capture time may have happened earlier. Do not
  treat scoreboard display time as kill time.
- **Fields optional:** parse only fields actually visible in the current scoreboard layout;
  unknown/hidden fields stay absent, never invented. Preserve raw row text/scores so later parser
  versions can extract more.
- **Mode gating:** economy/evidence use for competitive matches; scoreboard layouts or rules in
  other modes may differ and should not silently feed the competitive model.

### Reconciliation and precedence

- GSI remains authoritative for live local-player/round facts where available; scoreboard
  observations supplement/confirm, and older scoreboard snapshots must not overwrite newer GSI or
  newer evidence.
- Scoreboard roster/name/side observations should strengthen player identity and help resolve
  killfeed OCR aliases (and vice versa), with conflicts retained in the evidence record.
- Scoreboard money/equipment can help validate the economy ledger/projection, but economy rules
  stay deterministic; uncertain OCR readings should carry confidence and conflict flags rather
  than silently replacing known/GSI values.
- Scoreboard deaths/K-D can corroborate killfeed deaths but use deltas/cumulative comparison, not
  double counting; killfeed remains primary for kill event timing and killer/victim/weapon
  association when available.

## Alternatives considered

- **Separate scoreboard parser with its own player-name table.** Rejected: splits identity and
  creates merge conflicts with killfeed; reuse shared registry/evidence.
- **OCR the scoreboard on every frame.** Rejected: expensive; scoreboard is only sometimes visible
  and changes in bursts, so presence/change detection and bounded refresh is better.
- **Treat scoreboard K/D as direct round kills.** Rejected: cumulative/capture lag can double
  count/mis-time; reconcile deltas and round context.
- **Rely solely on scoreboard for roster and drop OCR alias map.** Rejected: scoreboard may not be
  open when needed; killfeed must bootstrap identity, scoreboard later confirms/expands it.
- **Wait for a perfect scoreboard parser before any capture.** Rejected: start with roster/side/
  name confirmation and grow supported fields incrementally; preserve raw observations.

## Open questions

- Which exact fields are available in CS2 competitive scoreboard states (pre-round, alive/dead,
  post-round, spectator), and at what cadence do they update?
- How do we detect scoreboard open/closed robustly across resolutions/HUD scale and partial/cropped
  overlays? Is there a reliable cheap detector vs pixel/layout heuristics?
- How does scoreboard money/equipment relate to GSI local-player observations and economy ledger
  snapshots? Which fields are authoritative at which moment?
- How should cumulative K/D deltas handle halftime/side swaps, missing snapshots, and reconnects?
- What scoreboard fields should affect economy directly vs only validate/corroborate evidence?
- How to prioritize scoreboard OCR vs killfeed OCR when both enter the shared MNN queue during
  busy moments (e.g., post-kill/scoreboard open)?

## Extensible markers

Scoreboard layout/fields, capture trigger/detection method, refresh cadence, and which fields
feed economy vs player map are left open. The firm shared baseline: same timing/context contract,
same evidence store, same player identity map, and same deterministic reconciliation boundary as
killfeed.
