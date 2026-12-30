# EXTENSIBLE ADR-008: OCR runtime, preprocessing, ROI normalization and icon/color extraction

Status: **Extensible** — working design, not locked
Date: 2026-12-30
Related: [EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md),
[EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md),
[EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md),
[EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md),
[EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md)

## Context

The visual pipeline needs to run on the friends' actual desktop gaming machines, not just on a
development setup:

- Alibaba **MNN** is a promising OCR/vision runtime because it is optimized for edge/mobile and
  can use CPU or GPU backends.
- Many friends have NVIDIA GPUs (e.g. GTX 1080-class) where CS2 uses relatively little VRAM but
  is very CPU-hungry; some also have older CPUs. Heavy OCR on CPU could make the game or the app
  unresponsive.
- Detection and recognition have different costs: a cheap “is there a killfeed/scoreboard here?”
  pass should run frequently; heavier recognition can be decoupled/queued and can run after a
  detection hit. Keeping detection/recognition models loaded and resident (VRAM on GPU or RAM on
  CPU) avoids per-frame model-loading latency, assuming memory/VRAM budgets allow it.
- Players use mixed resolutions and aspect ratios: 720p, 1080p, 1440p, ultrawide, 4K, possibly
  windowed/borderless/stretched, with different HUD scales/safe zones. Pixel-hardcoded crops from
  one setup will not work across this matrix.
- Killfeed text rows mix player names with weapon/modifier icons; recognition models can have
  icon pixels bleed into name bounding boxes, causing OCR name errors. The game's actual killfeed
  icon assets are available inside installed CS2 VPK files and could be extracted locally as
  normalized templates/classifiers.
- Name colors carry team/side information (commonly blue-ish vs red/other, depending on
  theme/settings/colorblind options and whether the local player is looking at own vs enemy
  team), but color should be calibrated from known local player/GSI/roster context rather than
  hardcoded RGB.

## Decision (provisional)

### 1. MNN runtime and model residency

- Use **Alibaba MNN** as the initial OCR/vision runtime candidate (provisional; keep a clean
  engine/backend seam so another runtime or model set can replace it if performance, platform
  support, packaging or licensing requires).
- Load detection and recognition models once per engine/session and keep them resident to avoid
  repeated load/unload overhead. Keep the runtime/backend/model versions in every observation.
- Device selection is per-machine/configurable:
  - Prefer GPU/VRAM when it is stable and leaves enough memory for CS2 (especially on low-VRAM
    GPUs), so the CPU-hungry game keeps headroom.
  - Fall back to CPU/RAM when GPU backend is unavailable, unstable, or slower for this workload;
    mixed setups (e.g. detection GPU, recognition CPU) should be measurable if useful.
  - Do not assume “GPU always wins”; benchmark detection latency, recognition latency, CPU/GPU
    contention, VRAM/RAM use, and game impact per representative machine class. An agent can
    later run A/B perf tests; record backend/device choices and timings locally.
- Keep the heavy/expensive stage decoupled from the frequent detector: capture/probe and cheap
  gating continue even if recognition is queued.
- If MNN binaries/models become managed runtime dependencies, pin versions/checksums through the
  central runtime dependency manifest/manager (no hidden network download); verify MNN/model
  licenses for redistribution separately from local testing.

### 2. Frame preprocessing and resolution-independent ROI

Do not hardcode a fixed pixel crop for one resolution. Use a **canonicalized ROI transform**
with preserved geometry:

- Take source frame dimensions from the OBS capture record/status (and/or CS2 window/render
  dimensions where reliably available). Record source width/height/aspect ratio, ROI coordinates
  in normalized space, and the exact scale/offset transform used.
- Anchor killfeed ROI to the **top-right/safe-zone edge** rather than a center/global crop; an
  ultrawide frame has extra horizontal space, so right-anchored relative offsets are more stable
  than scaling an entire 16:9 frame to ultrawide.
- Normalize the **ROI**, not by stretching the whole frame. Preserve aspect ratio (letterbox/pad
  if the model expects a fixed canvas) to avoid distorting text and icon templates. Scaling to a
  deterministic reference height/width (or model-specific input resolution) makes 720p–4K and
  ultrawide consistent for both OCR and template matching.
- Prefer cheap high-quality-enough resampling (e.g. area/bilinear downscale for 4K→reference) and
  avoid upscaling 720p unless the model genuinely needs it; too much upscaling adds cost without
  creating detail. The reference resolution must be chosen with the model's training/input
  resolution and a 720p/4K benchmark.
- Make ROI margins and HUD scale/safe-zone calibration explicit/versioned so long names, stacked
  rows, icons and ultrawide/windowed cases are not clipped. Preserve the raw crop or source
  reference under debug/explicit retention for retraining and diagnosis.
- Store the source→canonical transform so detected boxes/colors can be mapped back to the
  original frame and compared across models. Handle OBS scaling/letterboxing/portal boundaries
  and non-16:9 capture sizes as first-class cases, not assumptions.
- The same transform discipline applies to scoreboard ROI later (larger/overlay-dependent), but
  killfeed may use a smaller reference ROI/scale to keep frequent detection cheap.

### 3. Programmatic cheap prefilter / “vectorizer” before the detection model

A model is not necessarily the cheapest first pass. Add a programmatic gate between ROI capture
and the MNN detection model:

1. Cheap image-statistics/vector feature pass over the normalized ROI: e.g. presence of
   structured high-contrast text/icon rows, colored name clusters, horizontal row profiles,
   edge/foreground density, background-color uniformity, change/diff against previous ROI/crop,
   row layout hints, and/or cached row count.
2. High-confidence “nothing here” → skip MNN detection/recognition and keep regular polling
   cadence.
3. “Maybe/yes” → run the MNN detection model to get row/line/text boxes, then icon segmentation
   and recognition.

Design requirements:

- This gate is an optimization/filter, **not a source of truth**; thresholds must be tuned for
  high recall of killfeeds (false negatives are worse than paying for an unnecessary detection
  run). Track gate skip/trigger stats and validate against retained/synthetic frames.
- Keep it cheap and deterministic; no expensive ML model before the detector. “Vectorizer” may
  be simple image arithmetic/row profiles/edge/color stats or a tiny dedicated model later if
  benchmarks justify it.
- Combine with temporal change detection: if the ROI is unchanged and rows are already cached,
  skip duplicate recognition; only re-run on change/new rows/periodic refresh while visible.
- Scoreboard can use an analogous gate (different ROI/layout) without coupling to killfeed.

### 4. Icon template matching / segmentation and name-region isolation

Killfeed icons (weapon glyph, headshot, wallbang, through-smoke, flashed, airborne/“flying”,
assist/death indicators, etc.) are mixed into rows and can pollute OCR name boxes.

- Extract real killfeed icon assets/templates from the locally installed CS2 VPKs at runtime or
  via a local extraction/cache step; do **not** commit Valve game assets to the repository.
  Note that game updates/UI scale/theme may change icon appearance; keep extraction versioned
  and regenerateable from the installed game.
- Normalize/scale templates to the canonical ROI space; use cheap template matching / feature
  matching / small icon classifier to locate icon bounding boxes and classify weapon/modifier
  icons. Build a template index across expected sizes/scales/themes (or match at several scales)
  and record match confidence.
- Use icon detections to mask/exclude icon regions from text-line crops or split each killfeed
  row into icon vs name regions before OCR recognition, reducing icon-into-name leakage. Keep
  recognition robust when an icon is unknown/unmatched (fallback to detector boxes/raw crop;
  never require optional decorative icons to parse killer/victim names).
- Icon classification can provide weapon/flag evidence independently from OCR names, with
  per-field confidence and raw/unknown tokens preserved (ADR-002/003). Handle overlapping/
  adjacent icons, assist rows, and motion/blur/transition frames.
- If template matching alone is brittle across HUD scale/resolution, use it as segmentation/
  masking + icon recognition support, with the detector/classifier as fallback; benchmark on
  real frames from multiple resolutions.

### 5. Color recognition and team/side inference

- Extract text/name color samples per name region (e.g. average/median in a robust color space,
  ignoring background/outline/anti-aliasing and compression artifacts). Store raw samples plus
  derived color class/palette cluster and confidence.
- Treat color as an additional team/side **feature**, not hard truth. Common UI defaults (e.g.
  blue-ish own team vs red-ish enemy) can be priors, but actual colors depend on theme, HUD
  settings, colorblind mode, local-player highlighting, killfeed row styling and side/half swap.
- Calibrate color→team/side using known local player/GSI side or known teammate/roster/scoreboard
  context; if the local player/known names never appear in the killfeed, learn the two color
  clusters and keep side mapping unresolved until anchored. On halftime/OT, side/color mapping
  changes even though match team identity persists (ADR-004).
- Use color to disambiguate side/alias matching and as evidence in player map/team sections,
  while keeping unresolved/low-confidence colors explicit. Preserve raw color samples so theme/
  colorblind calibration can improve later without re-capturing.

### 6. Runtime/evidence integration and observability

- Record per-job preprocessing metadata: source/canonical dimensions, ROI box, scaling transform,
  color space/theme assumptions, template index version, MNN backend/device/model versions,
  detector/recognizer settings, queue/timing diagnostics.
- Keep detection/recognition results separate from normalized match claims (ADR-001); OCR/model
  processing time remains diagnostic only, game time comes from the source frame timestamp +
  frozen GSI context (ADR-002/timing coercion).
- Expose local-only perf/health counters: detection frequency, gate trigger/skip, detection/
  recognition latency, queue depth/drops, device used, GPU/RAM estimates, false-negative/
  false-positive calibration reports. No hidden telemetry/network upload.
- Recognition priority/backpressure shared with killfeed/scoreboard: killfeed/new-row detection
  must not be starved by expensive scoreboard/background jobs; allow configurable per-machine
  backend/device and cadence.
- Keep a robust-but-simple fallback: if MNN/GPU/icon templates fail to initialize, detection/
  evidence can degrade gracefully (CPU backend, killfeed names only, fewer icon fields) with a
  visible health warning, rather than blocking the app.

## Alternatives considered

- **Everything OCR/CPU only.** Could be simplest/portable, but may be too slow on CPU-hungry
  friends' machines and limit detection frequency; keep as fallback and benchmark before locking.
- **Unconditionally load models on GPU.** Simple on modern GPUs but risks VRAM pressure on
  low-memory cards or backend/driver issues; use per-machine measurement/fallback, not a global
  assumption.
- **Hardcoded 1080p pixel crop.** Rejected: breaks across 720p–4K, ultrawide, windowed/HUD scale.
- **Stretch every frame to 1920×1080.** Rejected: aspect-ratio distortion harms OCR and icon
  template matching, especially ultrawide; normalize ROI preserving geometry instead.
- **One big OCR model per killfeed snapshot with no prefilter.** Wasteful when no killfeed/
  scoreboard is visible and harder to keep responsive; keep cheap gate + resident detector +
  decoupled recognizer.
- **Hardcode blue=own/red=enemy.** Rejected: settings/themes/colorblind modes and half swaps make
  color mapping contextual; use calibrated color samples as evidence.
- **Commit extracted CS2 icon assets/templates to the repo.** Rejected for licensing/
  redistribution and game-update staleness; extract locally from installed VPKs, cache versioned.
- **Let icon templates/recognition replace detector boxes entirely.** Rejected: unknown icons/new
  UI or scale changes must not break core killer/victim extraction; use segmentation/template
  matching plus fallback.

## Open questions

- Which MNN backends (CPU, Vulkan/OpenCL/CUDA/other) actually work well with MNN OCR on Linux
  (Wayland/X11 relevant) and Windows NVIDIA/other GPUs? What are measured latency/VRAM/RAM costs
  for detection vs recognition at 720p/1080p/1440p/4K?
- What canonical ROI reference size/scale preserves OCR accuracy while staying fast across 720p
  to 4K? Can one reference size serve name OCR and icon template matching, or separate scales?
- How do we handle OBS capture scaling vs actual CS2 window/render resolution, letterboxing,
  windowed mode and HUD scale changes; is calibration automatic from frame geometry or user/
  config-assisted?
- How do CS2 VPK icon assets update across game versions? What local extraction/licensing/
  versioning workflow is acceptable, and how many icon variants/themes must be shipped locally?
- How reliable is template matching vs icon classifier across resolutions/color themes/motion
  blur; what is the minimal mask/segmentation needed before OCR names?
- What programmatic gate features/thresholds give essentially zero killfeed false negatives while
  skipping enough empty frames to matter? How does it interact with scoreboard probes?
- How should color calibration work under colorblind settings, HUD themes and local-player
  highlight styling? How much side information can be inferred when local player never appears in
  killfeed?
- Which models exactly (MNN detection/recognition, icon classifier/templates), file sizes,
  licensing, and runtime manifest pinning? How do we package/update them without hidden downloads
  or huge installers?
- How do GPU model residency and recognition queues behave if CS2/GPU driver resets or VRAM is
  tight? What degradation/health UI is needed?

## Extensible markers

MNN is the initial candidate, not an irrevocable runtime decision. Canonical resolution/reference
ROI size, gate algorithm/thresholds, icon template pipeline, color classifier, and hardware
selection policy are intentionally left open to measurement. Durable baseline: preserve geometry
across resolutions, keep model/runtime/preprocessing versions with evidence, separate cheap
gating/detection from heavy recognition, use icons/color as calibrated evidence with fallbacks,
and avoid committing Valve assets or hidden runtime downloads.
