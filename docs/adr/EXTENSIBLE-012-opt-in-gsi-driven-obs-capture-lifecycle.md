# EXTENSIBLE ADR-012: Opt-in GSI-driven OBS capture lifecycle (auto-start/stop)

Status: **Extensible** — implemented 2027-01-01 (see implementation note below); tuning markers remain open
Date: 2027-01-01
Related: [EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md),
[`docs/economy-live-data-collection.md`](../../economy-live-data-collection.md)

**Implementation prerequisite:** before implementing this ADR, briefly review the appendix below
(`capture.frames` bound + correlation-assumption dedupe, commit `723d71f`). It defines the
bounded live-list response boundary and explicitly preserves full screenshots/manifests/events for
the economy/vision pipeline.

## Context

Live OBS capture is currently started manually from the Economy page and runs until manually
stopped. In practice the user forgets to stop it after a match and the app records the main menu,
loading screens and post-game waiting for many minutes — producing hundreds of large QHD JPEGs
that are outside the match and irrelevant to the economy/vision pipeline. We already added a
post-hoc safety net (`correlate-match-capture.py --trim-outside-frames`) that removes out-of-match
screenshots from archived captures, but that only cleans up **after** the wasted recording happened.

The desired live behaviour is simpler: the user enables one persistent opt-in toggle once
(“auto-start OBS recording”), and then the app uses GSI match lifecycle signals to start OBS
capture when the match begins (including warmup) and stop a few seconds after the match ends.
A small post-game spill is acceptable: the goal is to avoid recording the main menu for no reason,
not to force frame-exact correlation between the final GSI payload and the final screenshot.

## Decision (provisional)

### 1. Explicit one-time opt-in toggle; default off

- Add a persistent user setting/toggle, default **off**, to enable automatic OBS capture
  lifecycle management for future matches. Turning it on once is sufficient for subsequent
  matches; it can be turned off at any time.
- Never start recording implicitly when the toggle is off. Existing manual capture controls remain
  available and explicit. Manual stop overrides automation for the current match (do not
  immediately auto-restart on the next GSI payload); manual start while the toggle is off is
  allowed and is not retroactively converted into auto mode.
- Surface clear status in the UI: off/disarmed vs armed/idle, capturing (which match/map,
  auto vs manual, start reason), stopping/grace countdown, and errors. No hidden background
  recording.
- The toggle governs whether automatic capture is permitted; raw-frame disk persistence remains
  governed by the existing debug-mode policy (`RUST_LOG`) and retention cap until the in-memory
  live frame-processing path exists. When enabled in normal mode later, the same lifecycle starts
  and stops the OBS/frame intake used by the in-memory pipeline without persisting screenshots.

### 2. Start on a supported map/match beginning — including warmup

- Arm a lightweight GSI watcher while the toggle is on; map-less/menu/waiting payloads never
  start recording.
- Start capture when incoming GSI indicates a supported match has begun: a map-bearing payload
  (`map` present) with supported mode (initially regular 5v5 competitive / Premier, reusing the
  ADR-002/009 mode gate) at map `warmup`, or at `live` when joined mid-match.
- **Include warmup time** in the match lead-in: start at the first map-bearing warmup payload, not
  only at first live/freeze-time round. Warmup frames are useful startup/calibration context;
  economy evidence still gates warmup/non-live states separately (ADR-002).
- If the app/GSI becomes active only after warmup (mid-match join/reconnect), start late and mark
  the capture explicitly as mid-match/partial (`coverMatchStart: false` or equivalent); do not
  pretend the whole match was captured.
- To make match-start timely, the managed OBS service may be prepared/connected while **armed**
  without requesting screenshots or writing frames. Do not let OBS cold-start latency routinely
  lose the start of warmup; if startup still takes time, record the actual first frame/warmup
  coverage. While armed/idle, no `GetSourceScreenshot` calls and no frame files/manifest growth.

### 3. Stop leniently after gameover; do not record the main menu

- Treat `map.phase == "gameover"` for the active match as the end trigger. Enter a short stopping
  grace period (a few seconds, configurable/measurable; exact value open) so the final killfeed/
  scoreboard/gameover screen is not clipped, then stop capture and return to armed/idle.
- **Do not require exact end correlation.** A few seconds of spill past gameover is acceptable;
  do not try to cut at the exact final GSI payload or final screenshot timestamp. The binding
  constraint is the opposite direction: once the short grace expires, stop — never keep recording
  the main menu waiting for another match.
- If a new supported match/warmup begins during the grace window (rapid rematch/back-to-back),
  transition to that new match’s capture/state without recording the intervening menu; otherwise
  stop at grace expiry on map removal / menu / silence.
- If GSI disappears (map removed/menu flags) before a clean gameover, or map-bearing payloads go
  stale/disconnect while capture is active, stop after a bounded grace/timeout instead of
  recording indefinitely. GSI reconnects require a fresh map-bearing supported-match payload
  before starting capture; stale prior state must not restart recording.
- A safety maximum-duration/retention guard remains in place in case expected gameover/menu
  signals never arrive (crash/disconnect edge cases). Capture errors/timeouts surface status and
  use bounded retry/backoff, not tight loops.

### 4. Record lifecycle decisions and keep post-hoc trimming as fallback

- Persist compact start/stop metadata (for example in capture manifest/session events:
  `autoStarted`, `startReason`, map/mode/round/phase at start, `stopReason`, grace duration,
  whether stop was explicit/manual, partial-start flag) so archived matches remain explainable.
- The archive correlation/trim tool (`--trim-outside-frames`) remains as a defensive post-hoc
  cleanup for crashes, old sessions, manual overrides, or unexpected spills. It is not the primary
  control — live auto-stop prevents the waste instead of deleting it later.
- Outside-match/menu screenshots must not be retained or sent through the economy/vision pipeline;
  live auto-stop prevents their creation, and archive/corpus correlation continues to enforce the
  match window boundary if any survive.

### State sketch (conceptual, not a wire schema)

```text
disabled (toggle off) ──manual start──> manual_capturing
armed (toggle on, idle, OBS ready, no screenshots)
  ──supported map warmup/live──> capturing(startReason, match/map/mode, partialStart?)
capturing
  ──map gameover──> stopping_grace(deadline = now + graceMs)
  ──new supported match/warmup──> capturing(new match)  [reset]
  ──map removed/menu/stale timeout──> stopping_grace/stop
  ──unsupported mode / manual stop──> stopping / manual_suppressed
stopping_grace
  ──deadline expires (still no new match)──> armed/idle; stop OBS capture
  ──new supported match/warmup──> capturing(new match)
manual_suppressed
  ──next supported match begins (or user re-enables/starts)──> eligible again
error
  ──bounded retry/backoff; surface status/error; never tight auto-start loop──
```

## Rejected approaches

- **Keep always-on OBS recording and delete outside frames later.** Rejected: wastes disk/SSD and
  retains main-menu frames during the match; post-hoc trimming is only a fallback.
- **Require exact gameover-payload/frame correlation to stop.** Rejected: fragile under GSI lag/
  throttling and can clip final scoreboard/gameover frames; a few-second grace is acceptable.
- **Use a fixed wall-clock timer independent of GSI.** Rejected: cannot distinguish warmup, live,
  gameover, rematch or menu waiting; would record the main menu or miss match start.
- **Start only on first live/freeze-time round.** Rejected: loses warmup lead-in/startup context
  that the user explicitly wants captured.
- **Auto-start with no user opt-in or default-on hidden recording.** Rejected: privacy/consent and
  unexpected disk/CPU use; the toggle must be explicit, persistent, default off and visible.
- **Keep recording through post-game menu because another match may happen later.** Rejected:
  main-menu waiting is exactly what we want to avoid; stop at grace expiry/rematch boundary.

## Open questions

- Exact stop grace duration (and whether user-configurable); measure against real GSI capture and
  gameover-screen duration while ensuring menu frames are not kept.
- Managed OBS startup/pre-warm strategy on Windows/Linux: keep OBS process/WebSocket connected while
  armed but idle vs launch on trigger; how much warning time warmup gives.
- Whether a rematch arrives inside the grace window and whether to reuse the same capture session
  or close/open a new match-scoped session/manifest cleanly without recording menu frames.
- Exact stale/disconnect timeout and maximum-duration safety threshold; interactions with the
  `maxFrames` cap and future in-memory-only normal-mode capture.
- How manual start/stop, game/recording ownership conflicts, and UI toggle persistence interact in
  edge cases (OBS already recording externally, app restart mid-match, mode changes).
- Mode whitelist for auto-start (initially competitive/Premier; expanding later remains explicit).

## Extensible markers

Grace duration, timeouts, UI placement, OBS pre-warm mechanics and supported-mode list are
deliberately not locked. Keep the invariant parts: explicit one-time opt-in/default off, GSI
map/match lifecycle triggers (warmup included, menu ignored), lenient but bounded stop after
gameover, no main-menu recording, no frame-exact end correlation requirement, visible status and
recorded lifecycle metadata, with post-hoc match-window trimming retained as a safety net.

## Implementation note (2027-01-01)

Implemented as the sidecar-local pure state machine `capture::lifecycle`
(`crates/engine/src/capture/lifecycle.rs`), wired from `Engine::process_payload`
(`CaptureMatchSignal`) into the existing capture worker and opt-in config
fields `autoStart` (default `false`) + `autoStopGraceMs` (default `8000` ms,
`500..=60000`). GSI ingestion/session logging is independent and always runs;
the lifecycle only decides when OBS capture starts/stops. Supported initial
modes are `competitive` and `premier`. Warmup/live start, partial-start marking,
gameover grace, map-removal/menu shortening, stale/max-duration guards, rematch
reset during grace, manual-capture non-ownership, manual-stop suppression until
the next match, bounded retry backoff and `CAPTURE_DEBUG_MODE_REQUIRED`
non-looping behavior are covered by unit tests plus a mock-OBS engine
integration test. Status is surfaced in `CaptureStatus.auto` and the Economy
page top status pills + auto OBS toggle; per-session compact metadata is written
to `capture/lifecycle.json`. Current raw frame persistence remains gated by the
debug-only `RUST_LOG` policy and retention cap; managed OBS pre-warm while armed
is deferred (first-frame phase/partial-start is recorded instead). Post-hoc
match-window trimming remains as the archive fallback.

## Appendix (implementation prerequisite): bounded `capture.frames` response + deduped assumptions

Recorded after the ADR was first committed. Implementation commit: **`723d71f`**
(`fix(capture): bound capture.frames responses and dedupe correlation assumptions`).

### Why this exists

During a long live session, `capture.frames` returned every retained `FrameRecord` on one stdout
line. Each record repeats the six-string `correlation.assumptions` array (~780 bytes/frame), so a
1505-frame session produced a ~2.71 MB response — past the client's 2 MiB stdout line cap
(`DEFAULT_MAX_LINE_LENGTH`), at roughly ~1166 frames (~39 min at 0.5 fps). The client dropped the
oversized line (`dropping oversized stdout line (> 2097152 chars)`), the 10 s `capture.frames`
timeout fired, and the timeout handler aborted pending requests and restarted the sidecar. This
was a UI/list-response failure after the match, not a capture failure or lost match screenshots.

### What changed

- `capture.frames` accepts optional `limit` (`1..=1000`, default `200`) and returns the newest
  `limit` frames oldest-first. `count` remains total retained frames; `returned` is the response
  frame count. The Economy capture UI requests `limit: 200` (it only displays the latest 40 and
  fetches selected/latest images via `capture.frame.get`).
- When returned frames share identical `correlation.assumptions` (normal case), the list response
  moves them once to top-level `correlationAssumptions` and omits per-frame
  `correlation.assumptions`; the renderer rehydrates the shared array into shaped frames. If
  assumptions differ, per-frame fields are retained.
- Protocol docs (`crates/engine/docs/protocol.md` and the fixture copy) and fake-engine/tests were
  updated. `capture.frames` invalid limits return `INVALID_REQUEST`.

### Pipeline / screenshot non-degradation guarantee (must preserve)

This fix changes **only the `capture.frames` list RPC response**. It does **not** reduce, resize,
sample, recompress, drop, or otherwise alter captured screenshots sent through the economy/vision
pipeline:

- OBS screenshot requests/cadence/resolution/format/quality and persisted image files are
  unchanged (`capture.screenshot`/timed/transition capture and `CaptureStore` paths untouched).
- The persisted per-session `capture/manifest.json` still contains **all** retained frames with
  full correlation assumptions.
- Live `capture.frame` events, `capture.frame.get`, and `session.replay.captureFrames` still
  return full `FrameRecord`s including per-frame assumptions; image bytes are still fetched only
  by explicit `capture.frame.get(includeImage: true)`.
- `capture.frames` is a bounded **UI/recent-list** API, not the pipeline's frame source. Live
  vision/economy processing must consume the in-memory capture stream/events or the complete
  storage/manifest, not infer complete coverage from a `capture.frames` page. If another caller
  needs more than 200 frames, it must use an explicit bounded `limit` (≤1000) or read the full
  manifest/local store — never raise the 2 MiB stdout cap as a workaround.
- Existing targeted tests (`crates/engine/tests/integration.rs` capture mock E2E, JS capture and
  renderer tests) assert both sides: the list response is bounded/deduped while the manifest,
  `capture.frame.get`, and `session.replay` keep full per-frame assumptions.

### Review checklist for the ADR-012 implementer

1. Keep this separation: auto-start/stop manages capture lifecycle and the full in-match frame
   stream/manifest; it must not use `capture.frames` as a source of all screenshots or coverage.
2. Do not degrade screenshots sent through the pipeline: preserve every in-match frame between
   warmup/live start and gameover; only outside-match main-menu/loading/post-gameover frames are
   excluded (see ADR-002/006 and the capture trimming policy).
3. If the auto-start/stop implementation adds frame-list/status responses or extends the capture
   protocol, keep responses bounded/deduplicated and ensure they cannot exceed the 2 MiB NDJSON
   line limit on long matches.
4. When touching `capture.frames`, re-run the capture E2E integration test plus
   `tests/gegenschlag-capture.test.js` and `tests/economy-live-renderer.test.js` (or their
   successors) and verify full manifest/event/replay shapes are unchanged.
