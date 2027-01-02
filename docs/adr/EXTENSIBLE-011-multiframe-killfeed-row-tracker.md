# EXTENSIBLE ADR-011: Multi-frame killfeed row tracker

Status: **Extensible** — proposal, not implemented/locked
Date: 2026-12-31
Related: [EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-008](EXTENSIBLE-008-ocr-runtime-preprocessing-and-icon-templates.md),
[EXTENSIBLE-009](EXTENSIBLE-009-killfeed-followup-event-lifecycle-economy-and-future-sources.md)

## Prerequisite gate (before implementation)

Do **not** start implementing this tracker on the existing 1280×720 corpus. The current capture
corpus was downscaled by OBS (`imageWidth=1280`), and the evaluation baseline must first be fixed
to full-resolution capture normalized to 1080p (1440p/4K downscale, 720p upscale, ultrawide scale
preserving aspect ratio; new session at 1440p). Colorblind/theme/other resolutions are out of
scope for now. Status update 2027-01-02: full-source capture default and canonical 1080p
normalization policy (`cs2-evaluation-1080p-v1`, Rust plan + Python offline helper + catalog
`canonical-1080p` mode) are implemented and synthetically tested; the gate still requires the new
1440p capture to be evaluated on that canonical baseline and old 720p metrics to remain legacy. See
the BLOCKING GATE in [`docs/vision-hillclimb-log.md`](../../vision-hillclimb-log.md); this ADR may be
refined/proposed, but implementation starts only after that gate exits.

## Context

Killfeed rows linger on screen for several seconds (roughly 6 s, longer for involved/local-player
kills), shift position as newer rows arrive, and appear in many consecutive frames. Current Stage 2
vision extraction and the Stage 2B OCR planner process each frame/row mostly independently; the
visual name cache dedups similar crops and the raw OCR cache dedups exact normalized images, but
there is no temporal owner connecting repeated sightings of the same visible row.

Repeated frames are useful evidence: an obscured, low-quality, or name-cache-ambiguous crop in one
frame may be clearer in another, and independent OCR observations can accumulate corroboration
before identity resolution. ADR-003 defines cross-frame kill claim dedup/grouping; this ADR defines
the narrower row-tracking seam feeding it.

## Decision (provisional)

Introduce a lightweight, in-memory, deterministic **killfeed row tracker** per session/match.

- **Inputs:** frame/row/strip observations already produced upstream: `sessionId`, `frameId`,
  `rowId`, `capturedAtMs`, row band/order, role boxes/slots, icon/weapon matches, optional color
  evidence, normalized strip descriptors/cluster match, raw OCR candidates, and references to
  retained crops.
- **State:** active `RowTrack`s with deterministic track id, first/last seen timestamps/frames,
  ordered observations, lifecycle state (`tentative` / `active` / `conflicted` / `expired`), and
  optional unresolved candidate names. Observations are kept raw and immutable; expiry is bounded
  by a configurable linger window and observation cap.
- **Association across frames:** combine temporal overlap, relative row order and vertical shift,
  row layout/role/assist signature, icon/weapon fingerprint, visual cluster/descriptor similarity,
  and OCR text/alias candidates. Do not assume a fixed vertical slot or exact OCR string equality.
  If two rows/tracks cannot be associated safely, keep candidate tracks/ambiguity rather than
  forcing a merge.
- **OCR interaction:** the name cluster cache is a fast path, not a gate that suppresses useful
  OCR. High-confidence matched clusters may reuse representative OCR; new clusters OCR a
  representative; name-cache-ambiguous strips are OCRed independently without cluster assignment
  (standalone fallback), and low-quality/obstructed rows may be retried while their track remains
  active. Exact normalized-strip raw OCR caching still applies. Multiple observations can vote or
  raise confidence later.
- **Outputs:** active/expired tracks emit consolidated row evidence toward ADR-003 kill-claim
  grouping and ADR-004 identity resolution, including first/last-seen bounds and reference to all
  source observations. Missing/expired tracks are absence of evidence, not proof of survival
  (ADR-007).
- **Constraints:** deterministic ordering/ids, bounded memory, no UI/economy wiring, no required
  persistence in the first increment; capture cadence/perf remains governed by ADR-002/008.

## Contract notes / divergence from the old prototype

- Earlier Python prototype runs skipped name-cache-ambiguous strips before OCR. That is
  superseded by the Rust contract recorded here and in ADR-003/008: ambiguous strips go through
  the normal OCR batch as standalone fallback tasks and keep raw OCR evidence without cluster
  assignment. Do not "fix" this divergence by restoring a skip-ambiguous gate in Rust.
- The Python prototype/eval harness remains a historical offline reference only; where it still
  emits `skipped_ambiguous`, treat it as prototype behavior, not the target contract.

## Extensibility / open questions

- Association scoring and thresholds (order/time vs image similarity vs OCR evidence), especially
  for similar names/clan-tag prefixes or rapid multi-kill stacking.
- Actual linger duration and scroll/shift behavior across HUD scales/themes; tune from recorded
  frames rather than hardcoding.
- Whether unresolved/partial rows should emit tracks immediately or only after corroboration, and
  retention/cap policy for debugging.
- Later possible handoff: stable track/observation ids to runtime runtime evidence store; keep the
  tracker replaceable without changing OCR cache or kill-claim interfaces.

## Alternatives considered

- **Fixed vertical-slot matching:** rejected; rows shift as new kills arrive and visible slot counts
  vary.
- **Treat each frame/strip independently forever:** rejected; wastes repeated observations and
  suppresses useful OCR on ambiguous/obstructed crops.
- **Force every similar crop into one cluster/track:** rejected; causes cross-name/row
  misattribution and hides conflicts.
- **Build a persistent event store/state machine up front:** rejected for pre-MVP; start with a
  bounded in-memory tracker and validate against retained frames.
