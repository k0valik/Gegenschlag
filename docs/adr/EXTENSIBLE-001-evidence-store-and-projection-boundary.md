# EXTENSIBLE ADR-001: Match Evidence Store and projection boundary

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md)

## Context

The project already has a `ledger` concept in the economy engine
(`crates/engine/src/core/ledger.rs`): deterministic per-round/player economy accounting built from
known game facts and explicit assumptions. The upcoming OCR pipeline adds a different kind of
information:

- noisy detections and recognitions;
- partial/ambiguous rows;
- evidence that arrives late (OCR processing can take arbitrary time);
- multiple observations of the same event across frames;
- facts about players we may not even have a stable identity for yet;
- evidence that can conflict with later evidence or with GSI.

Writing OCR output directly into the economy ledger or mutating deterministic round accounting
from noisy observations would blur provenance, make replay non-deterministic, and make it hard to
answer “why does the economy engine believe this?”.

At the same time, killfeed and scoreboard capture need a shared home for raw-ish observations and
resolved facts so they do not invent separate ad-hoc stores.

## Decision (provisional)

Introduce a **Match Evidence Store** (working name: `evidence` / Match Evidence; alternatives
below) separate from the existing economy ledger.

The dataflow is layered:

1. **Captured frame** — image/ROI, capture timestamps, frame identity, and the frozen GSI context
   from deterministic timing coercion.
2. **Detector** — cheap ROI presence/row detection; no semantic game claims yet.
3. **Recognizer** — OCR/model output: raw text, icon/flag guesses, bounding boxes, per-field and
   overall confidence, model version.
4. **Normalizer / resolver** — maps recognized rows to match player references, side, round
   context, and candidate events. Keeps unresolved/ambiguous outcomes instead of guessing.
5. **Match Evidence Store** — append-only (or revision-linked) timestamped observations/claims
   with provenance and confidence. Raw observations stay separate from resolved claims.
6. **Round Facts projection** — deterministic, recomputable materialization of what is currently
   believed about a round/player (deaths, weapon observations, probable survivors/carry-over,
   unresolved conflicts).
7. **Economy ledger / forecast** — consumes deterministic Round Facts (and existing GSI/demo
   facts), not raw OCR rows.

The Match Evidence Store must:

- preserve the source timestamp of the **frame** (`capturedAtMs`) and any observation window
  (`firstSeen`/`lastSeen`), never rely on OCR completion time for game-time association;
- carry provenance (`killfeed`/`scoreboard`, frame id/session, detector/recognizer model and
  version, raw row reference);
- distinguish **observed**, **corroborated**, **inferred**, **ambiguous**, and **conflicting**
  states rather than flattening everything to one boolean;
- allow deterministic recomputation of Round Facts from the same evidence + GSI facts;
- be match-scoped by default; raw frames and raw OCR rows should not be committed to the repo or
  retained forever by default. Normal operation should process ROI/name crops in memory; raw
  frame/crop persistence requires an explicit debug-capture opt-in with bounded retention, is
  local-only, and should capture only the CS2 viewport (not the desktop/chat/other apps).

Round Facts are projections, not another source of truth. Recomputing them from the same stored
evidence and same versions must produce the same result.

### Rebuildable layers and revisions

Keep the layers explicitly rebuildable and versioned:

1. **Raw evidence** — frame/ROI, timestamp, GSI context, model inputs; immutable.
2. **Reading** — what one detector/recognizer model version saw, including top-k guesses, raw
   strings/icons, bounding boxes and per-field scores. A model score is not yet a calibrated
   probability.
3. **Normalized event / claim** — one or several readings merged into a semantic claim (e.g. a
   kill, a name observation, a cash snapshot), with provenance and confidence.
4. **State projection** — alive/dead/unknown, inventory/weapon hypotheses, team economy, round
   facts; derived deterministically from normalized events + GSI facts.

Manual fixes and model upgrades must be new records/links/revisions, never destructive
overwrites of prior evidence. Economy rules/prices/versioning must also be identified so a
projection or replay can explain which rule version produced a result. Record the CS2 game/build
version (when available) alongside app/model/rule versions: game updates can change HUD layout,
icon assets and economy rules, so calibration and replay interpretations must be version-aware.

### Direct vs derived events and temporal fields

Keep direct observations distinguishable from deterministic derivations even when both live in the
normalized-event layer:

- Useful normalized event types include `RoundStarted`, `RoundFreezeEnded`, `PlayerDeath`,
  `WeaponUseObserved`, `PlayerNameObserved`, `PlayerCashObserved`, `PlayerInventoryObserved`,
  `RoundEnded`, `SideChanged`, and derived `PlayerSurvivedRound`; every event references
  `evidence_ids` and the rule/parser version when derived.
- A normalized event should carry both its analysis/observation timestamp (`observed_at`, based on
  frame capture/GSI context) and, for events inferred from appearance, an `estimated_event_time`
  interval (`earliest`–`latest`, bounded by the frame/window where the row/state was absent versus
  first seen). OCR completion time is diagnostic only.
- Event taxonomy, lifecycle reset semantics and direct/derived provenance details are expanded in
  [EXTENSIBLE-009](EXTENSIBLE-009-killfeed-followup-event-lifecycle-economy-and-future-sources.md).

## Naming

“Ledger” is already taken by deterministic economy accounting. Candidate names for this layer:

- **Match Evidence Store** (`evidence`) — preferred because it is neutral about certainty and
  covers killfeed, scoreboard, and future visual sources.
- Match/Round Event Journal — also reasonable if the normalized-event layer is emphasized; it
  fits the append-only reading→event→state flow.
- Observation Journal / Intel Log / Combat Log — possible alternatives, but “combat log” sounds
  more authoritative than OCR evidence actually is, and “intel” is vague.
- Do not call raw OCR output “facts”; reserve “facts” for verified/reconciled projections.

## Why this boundary

- The economy ledger can stay deterministic and explainable: it consumes clearly marked facts
  and assumptions, including confidence/uncertainty where facts came from OCR.
- Late/out-of-order OCR results can be appended and projections recomputed without rewriting the
  past or depending on queue order.
- Conflicts and false positives stay visible instead of being silently merged or dropped.
- Scoreboard OCR, killfeed OCR, and future sources can share one intake/identity/projection path.
- Debugging can answer which frame/model/row produced a claim, and why a player was matched to an
  alias.

## Alternatives considered

- **Write OCR kill rows straight into the economy ledger.** Rejected: mixes noisy evidence with
  deterministic accounting, makes correction/replay difficult, hides confidence, and would bake
  OCR assumptions into the economy rules.
- **Extend the existing `ledger` module with OCR fields.** Rejected for the same reason; keep the
  existing deterministic ledger boundary stable.
- **Only store normalized “final” kill facts, discard raw OCR observations.** Rejected: makes
  alias debugging, confidence estimation, model upgrades, and manual correction impossible.
- **Separate stores per source (killfeed DB, scoreboard DB).** Rejected at the model level:
  sources should write observations into one shared evidence model, even if they keep separate
  parsers/detectors and capture cadence.
- **A giant global cross-match event store now.** Deferred; start match-scoped so identity and
  retention rules stay simple. Cross-match persistence can later project/link from match-local
  evidence.

## Risks and edge cases to keep in mind

- **Late OCR / backlog:** observations may arrive after the frame left the OBS retention window;
  the evidence record must stand without the original full frame.
- **Duplicate/stacked observations:** same kill appears in multiple frames; must not become
  multiple deaths or multiple weapon awards.
- **Frame/round boundary:** a frame can be captured within tens of milliseconds of a round
  transition; carry boundary ambiguity through the pipeline instead of forcing certainty.
- **GSI lag:** some GSI fields (notably `round.bomb=planted`) can lag the screen by seconds; GSI
  and OCR may legitimately disagree for a short window. Preserve both and reconcile.
- **Conflicts:** two different killers for one victim in one round, or one player matched to two
  names. Keep both claims/flag conflict; do not silently overwrite.
- **Manual corrections:** if a human corrects an alias/kill later, preserve original evidence and
  record the correction/revision rather than erasing provenance.
- **Privacy/committed artifacts:** real player names/SteamIDs and raw captures stay local and
  gitignored; committed fixtures/tests must be synthetic/redacted.
- **Storage growth:** observations are small, but raw ROI crops/frames can grow quickly; default
  to metadata/facts, make raw-frame retention explicit/debug-only and bounded.
- **Crash/restart:** decide whether evidence is checkpointed/persisted per session or rebuilt from
  saved frames; projections must be reproducible either way.
- **Uncalibrated confidence / correlated reads:** model confidence is not automatically a calibrated
  probability, and repeated readings of the same pixels can repeat the same mistake; see
  [EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md).
- **Unknown vs surviving:** absence of a death observation is not evidence of survival; projections
  need explicit unknown states and independent counter cross-checks (EXTENSIBLE-007).

## Open questions

- Where does the store live: Rust engine sidecar (close to capture/OCR) or shared/JS mirror? If
  both engine and Electron need it, what is the streamed projection API?
- Exact persistence format/storage (session JSON/NDJSON vs SQLite) — deferred; do not lock schema
  in this ADR.
- How much raw OCR/ROI data is retained for debugging in normal operation?
- Which confidence representation/aggregation is useful without over-engineering it?
- What manual correction surface is needed, and when?

## Extensible markers

This ADR intentionally leaves room for later decisions. In particular: the store name, persistence
format, confidence API, source-priority rules, and whether Round Facts are materialized eagerly or
lazily are all open. Revisit after the OCR pipeline produces real killfeed/scoreboard samples.
