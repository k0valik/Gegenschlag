# EXTENSIBLE ADR-002: Killfeed capture pipeline and cadence

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md)

## Context

Killfeed is the main visual source for kills on both teams. It lives in a predictable HUD region
(top-right corner in normal play), but:

- a line stays visible for roughly 6 seconds by default (`hud_deathnotice_time`, configurable;
  planning observations suggest ~5 s normally and ~7.5 s when the local player is involved — treat
  exact durations as setting/observation-dependent, not universal);
- multiple kills can arrive close together and stack in the feed;
- text names may be colored by team, with icons/flags (weapon icon, wallbang, flashed, headshot,
  through-smoke, airborne/“flying”, etc. — exact icon taxonomy must be calibrated);
- OBS currently captures frames at ~1 Hz with a 300-frame retention cap (roughly last 5 minutes of
  frames in the retained window), so older full frames are evicted;
- OCR recognition may be slow and must be decoupled from capture/detection;
- we already have a deterministic frame→GSI context mapping foundation from the timing-coercion
  work, where each frame has `capturedAtMs` and a frozen GSI context computed causally.

A naive “OCR every screenshot” loop would burn CPU, queue up latency, and risk losing evidence
when frames are evicted. A naive fixed 3-second poll also needs thinking: it may see each 6-second
line once, but it broadens first-seen timing and makes stacked/dedup reasoning harder unless
detector and recognizer are separated.

## Decision (provisional)

Use a **two-stage, asynchronous pipeline**:

1. **Frame/ROI capture** — from the OBS frame stream (or a dedicated killfeed capture path), crop
   the top-right killfeed region immediately. Preserve frame identity and timing metadata
   (`capturedAtMs`, requested/response timestamps, frozen GSI context) with the crop.
2. **Cheap detector** — determine whether killfeed content is present, whether it changed, and
   ideally row-level bounding boxes/row count. The detector should be much cheaper than full
   recognition and may run more often than recognition.
3. **Recognizer** — run the MNN/OCR model only when the detector indicates killfeed presence/new
   content (or on a periodic refresh while visible), then emit raw row recognition results per
   row with confidences, icons/flags, and model version.
4. **Evidence emission** — rows are passed to normalization/dedup/player resolution
   (EXTENSIBLE-003/004) and appended to the Match Evidence Store. OCR completion time is
   diagnostic metadata only; the observation game-time is the frame capture time/window.
5. **Retention** — never rely on the 300-frame OBS manifest still holding a frame by the time OCR
   finishes. Either keep the small ROI crop in the OCR queue/pin it briefly, or persist a bounded
   crop until recognition completes; drop/free it after evidence is emitted (raw retention only
   under explicit debug mode).

The pipeline must be deterministic in the sense that the same ordered frame/ROI inputs with the
same detector/recognizer/parser versions produce the same normalized observations. Queue
ordering/latency must not change the frame timestamp or evidence association.

## Cadence and scheduling

Considerations:

- **OBS cadence is ~1 Hz** for normal timed frames; transition-triggered frames can be closer
  (observed min gap ~179 ms, p50 ~1000 ms, max ~1005 ms on the nuke capture).
- **Killfeed lifecycle is ~6 s by default**, but it is a game setting (`hud_deathnotice_time`
  or similar) and may vary; do not assume a universal fixed lifespan. Sampling at 3 s gives at
  least one observation per line in the idealised case, but only 1–2 samples, so first-seen timing
  has up to ~3 s uncertainty and stacked lines are easier to miss/merge. A cheap detector around
  **500–1000 ms** (or on every available frame) is preferable when affordable; 2–3 s is a
  fallback, not the target.
- **Cheap detector vs expensive recognizer:** the detector can plausibly run on every captured
  frame (1 Hz) or faster; recognition should trigger on ROI change/new rows and/or periodically
  while killfeed is visible so stacked rows are captured and OCR can be corroborated.
- **Avoid OCR churn:** if the ROI is unchanged and rows are already recognized, do not re-run full
  OCR every frame; use a cached snapshot. Trigger when pixels/row layout change, when a new row
  appears, and on a modest refresh cadence while the feed is visible.
- **Deadline and priority:** the economy only needs the result by the next buy time; frame
  monitoring should stay extremely cheap/continuous, row segmentation cheap and change-only, and
  OCR recognition event-driven/asynchronous. Under CPU/GPU contention with CS2, heavy recognition
  may be deferred/batched within that deadline (e.g. later in the round/at round end) while cheap
  detection continues and crops are pinned in memory; never let scoreboard/background jobs starve
  killfeed capture or delay evidence past the next buy phase.
- **Game-state gating:** do not feed warmup, menus, alt-tab/loading screens, demo playback or
  spectator/observer contexts into the economy evidence unless explicitly supported; gate capture
  on game state/mode and record the gate decision. Default scope is regular 5v5 competitive /
  Premier matches; ignore Wingman, casual, deathmatch/arms race, danger zone and other modes until
  explicitly supported and tested (side counts/rules/economy differ).
- **Match-window archive trimming:** after demo/GSI correlation, trim archived OBS frames outside
  the selected match window — pre-match main menu/loading and post-gameover map-less waiting or
  other-match frames — from the archived capture manifest/files so those screenshots are not
  retained and the economy/vision pipeline never receives them. Determine boundaries from the
  first map-bearing/warmup payload through the last map-bearing gameover payload; **keep every
  frame between match start and end**, including frames between sparse/unchanged GSI payloads
  (do not trim in-between gameplay frames based on payload gaps). Record the trim decision,
  retained range/reasons, and retained/trimmed counts in `match-link.json`. Warmup frames inside
  the retained match window are startup/calibration context only and remain subject to the
  economy evidence gate above.
- **Deterministic scheduling:** define sampling relative to captured `frameId`/timestamps (e.g.,
  every Nth retained frame) rather than wall-clock jitter; detector run on a frame may be skipped
  for performance only if the policy is explicit and recorded.
- **Backpressure:** if OCR is slower than the arrival rate, queue crops/ROIs with bounded capacity
  and explicit drop/coalesce policy; never silently lose a new kill line. Prefer coalescing later
  snapshots while preserving frame timestamps/detection sightings for all queued observations.
- **No killfeed visible:** cheap detector should be able to say “no rows”; avoid invoking OCR
  constantly on empty HUD pixels.

Exact cadence (1 Hz vs 2 s vs 3 s, detector-on-every-frame vs skip) is left to benchmarking on
real capture; the architecture must allow tuning without changing the evidence model.

## ROI / crop considerations

- The ROI is relative to the rendered frame dimensions (resolution, aspect ratio, HUD scale,
  possible ultrawide or windowed modes); do not hardcode a single pixel box.
- Leave margins around the killfeed region so long names, stacked rows, assists, or different
  icon widths are not clipped.
- Keep the un-cropped source coordinates/ROI metadata with the capture so a re-run with a new ROI
  or model can be debugged.
- Account for game HUD scale/settings changes between sessions; a config change should be able to
  update ROI parameters without rewriting evidence. Calibrate for resolution, stretched aspect
  ratio, HUD scale and safe zone.
- Name/display settings may sanitize, truncate or hide parts of names. Ask/configure players to
  disable name-sanitizing/censor settings where the game offers them, record the setting state in
  the capture profile, and do not assume full names are always rendered; if names are partially
  hidden, alias matching may be genuinely impossible and must stay unresolved.
- Capture only the CS2 game viewport/source, not the whole desktop or other application windows;
  normal operation should keep ROI crops in memory (debug raw retention explicit and bounded).
- Killfeed can show several rows vertically; the crop must include the full stack area (not just
  the single top/bottom line), and row ordering/position must not be assumed fixed across frames
  without validation.

## Detection / recognition contract (conceptual, not a wire schema)

- Detector: frame/ROI reference, presence flag, row regions (optional), change indicator,
  confidence, detector version.
- Recognizer: per row raw text fields (killer/victim/assister names as read), raw icon/flag
  tokens, color samples/classes, bounding boxes, per-field confidence, model/version.
- **Do not ask one OCR model to interpret the whole killfeed line as one string.** Names are OCR;
  weapons and decorative metadata (headshot, wallbang, through smoke, flashed, no-scope, airborne,
  etc.) are visual symbols better handled by icon classification/template matching or dedicated
  small models, with independent per-field confidence. Icons may be partially unknown without
  invalidating killer/victim core evidence.
- Normalizer owns semantic interpretation (icons → weapon/flags, colors → side via player map);
  detector/recognizer should not silently discard unknown icons/flags — preserve raw tokens for
  later taxonomy expansion.
- Model version, language/character handling, preprocessing (scaling/crop) should be recorded so
  evidence can be replayed/compared after model upgrades.

## Failure modes and health

- False-negative detector: kill line exists but detector says no; need health metrics, optional
  periodic fallback OCR at low cadence when detector has been idle for suspiciously long, or
  offline validation against retained frames.
- False-positive detector: static HUD elements/animations trigger OCR; corroboration and round/
  player constraints (EXTENSIBLE-003) should prevent permanent false evidence.
- Partial/corrupted OCR crops (motion/blur/transition frames): preserve confidence/raw output;
  do not treat a failed read as “no kill”.
- OBS/portal/source capture failure or resolution change: detect frame size/ROI mismatch and
  surface a pipeline health warning rather than feeding bad crops silently.
- MNN/OCR crash or model reload: queued frames may need bounded retry; evidence must remain
  deterministic for successful jobs.

## Alternatives considered

- **Run full OCR on every 1 Hz frame.** Rejected initially: expensive and unnecessary when no
  killfeed is present; keep as debug/benchmark mode only.
- **Only run OCR every 3 seconds with no cheap detector.** Solvable but crude: poorer first-seen
  precision for dedup/round boundaries and risk with stacked lines; detector separation gives
  better tradeoffs. Keep 3 s as a fallback configuration if detector cost forces it.
- **Read only one line per frame.** Rejected: kills can stack; must capture all active rows in one
  snapshot and reason about them over time.
- **Depend on saved OBS frame files/manifest retention for delayed OCR.** Rejected: frames evict,
  and OCR completion can be delayed/queued; crop/pin the ROI at detection time.
- **Treat OCR result timestamp as event timestamp.** Rejected: processing latency is unrelated
  to game time; always use frame `capturedAtMs`/firstSeen window.

## Open questions

- What is the real CPU/GPU cost of the detector and recognizer per frame? Finalize cadence only
  after measuring.
- Can detection run on a small cropped ROI inside the engine sidecar while MNN recognition runs
  asynchronously? Where is the queue and memory budget?
- What exact HUD/resolutions need calibration for the ROI, and how should user/HUD scale changes
  be configured?
- Should the OCR recognizer output parsed fields directly or only raw row scans for a separate
  parser? (Recommended: recognizer output stays raw-ish; parser/normalizer owns game semantics.)
- How much debugging crop retention is acceptable in normal mode vs explicit debug mode?
- How do we verify detector/recognizer determinism and model upgrades across same frames?

## Extensible markers

Cadence numbers, ROI numbers, detector implementation, and queue policy are intentionally not
locked here. Keep the detector/recognizer/normalizer separation if those change; it is the part
that lets cadence and models evolve without breaking frame-time determinism.
