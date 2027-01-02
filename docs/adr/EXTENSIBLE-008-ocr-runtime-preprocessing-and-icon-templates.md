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
- Name colors carry **CT/T side** information, not friend/enemy directly; actual colors depend
  on theme/settings/colorblind modes and player-specific HUD colours (Valve's Player Color/Team ID
  settings can produce more than two colours). Own kills/deaths also have distinctive row styling
  (e.g. red ring/dark red background). Colour must be calibrated from known local player/GSI side
  and roster context rather than hardcoded RGB or blue=own/red=enemy.

## Decision (provisional)

### 1. MNN runtime and model residency

- Use **Alibaba MNN** as the initial OCR/vision runtime candidate (provisional; keep a clean
  engine/backend seam so another runtime or model set can replace it if performance, platform
  support, packaging or licensing requires).
- **A neural text detector is not required in the hot path.** The killfeed is a fixed HUD element;
  crop→find rows→match icons→cut names→recognize can rely on fixed layout + CV/icon templates,
  with PP-OCR detection reserved as optional comparison/fallback. See §7.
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
- **Preferred lifecycle for users:** locate the locally installed CS2 `game/csgo/pak01_dir.vpk` +
  chunks (via known Steam library paths/env/config, platform-aware), read only those static game
  files (no game-process memory/injection), extract the needed killfeed icon resources, normalize
  them, and write a local cache under the app `userData` dependencies root keyed by game build/VPK
  fingerprint + extractor/taxonomy version. This is a one-time/lazy preparation per game build
  (at startup/first use or when VPK fingerprint changes), **not** per frame; matching then uses
  the in-memory/local cached templates. Do not bundle or commit Valve assets or derived template
  pixels. Keep the production extraction path in Rust/tooling without requiring Python; prototype
  scripts remain offline eval references. On missing/unsupported CS2 install or extraction
  failure, degrade gracefully with a health/status warning and keep killer/victim parsing working
  (icons are optional evidence), rather than blocking the pipeline or downloading assets.
- Separate **raw visual template identity** from **semantic weapon/economy class** via a versioned
  taxonomy. Tightly crop templates (alpha/mask-aware), normalize to canonical grayscale luminance +
  alpha mask, preserve aspect ratio, and match with contrast-normalized/masked correlation or a
  lightweight classifier across scales; record raw template id/path/hash and semantic class/flag
  matches with confidence/ambiguity. All knife variants/skins can map to one `knife` semantic class
  (matching between knife variants should not lower semantic confidence as a weapon conflict),
  while different shotguns (which may differ in kill-reward semantics) must stay distinct until a
  verified reward map groups them. Unknown/unmatched icons remain raw/unknown, and modifier/death
  indicators (`+`, headshot, wallbang, smoke, no-scope, flashed, airborne, suicide, etc.) are
  separate semantic flags/roles, not weapon identities.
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
- Treat color as an additional **CT/T side** feature, not friend/enemy truth and not a hard
  two-colour classification. Theme/HUD settings, colorblind mode, player-specific colours/Team ID
  settings, local-player highlighting, killfeed row styling (own kills can get a red ring, own
  deaths a dark red background) and side/half swaps all affect appearance.
- Sample only bright text pixels (avoid outlines/background/anti-aliasing) and maintain per-player
  visual-colour observations (`PlayerVisualIdentity`). Calibrate colour→side using known local
  player/GSI side or known teammate/roster/scoreboard context; derive friend/enemy from local
  team vs the colour's CT/T side. If local player/known names never appear in killfeed, learn
  color clusters but keep side mapping unresolved until anchored. Flag OCR/colour/roster conflicts
  for reconciliation instead of accepting silently. On halftime/OT, side-colour mapping changes
  though team identity persists (ADR-004).
- Use color to disambiguate side/alias matching and as evidence in player map/team sections,
  while keeping unresolved/low-confidence colors explicit. Preserve raw color samples so theme/
  colorblind calibration can improve later without re-capturing.

### 6. Runtime/evidence integration and observability

- Record per-job preprocessing metadata: source/canonical dimensions, ROI box, scaling transform,
  color space/theme assumptions, template index version, MNN backend/device/model versions,
  detector/recognizer settings, queue/timing diagnostics, and CS2 game/build/theme/HUD version
  when available.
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

### 7. Refined implementation notes: fixed-layout recognition-only pipeline, PP-OCRv6 and benchmarks

These notes refine §§1–6 based on follow-up model/architecture discussion; model/backend choices
remain provisional.

#### Fixed-layout pipeline without a neural detector in the hot path

**crop → find rows → match icons → cut out names → recognise**

- CS2's killfeed is a fixed HUD element; layout/timing/colours are partly defined in the game's
  `huddeathnotice` HUD resources. Those can be inspected locally as reference (do not commit Valve
  assets or assume the layout is identical across all HUD scales/themes).
- Event detection and text detection are different problems. Use cheap CV row/changed-region
  detection for event detection; keep PP-OCR's neural text detector optional as a fallback when
  programmatic row/name segmentation is uncertain, and as a comparison benchmark (Small/Medium),
  not in the normal hot path.
- Row lifetime observed around ~5 s normally and ~7.5 s when the local player is involved; rows
  slide upward as older rows leave. Treat these as tunable/game-setting-dependent observations,
  not universal constants. Track rows by visual/content fingerprint, not fixed vertical slot.
- A row candidate is not yet a kill event: detect candidate rows, fingerprints, icon matches and
  name regions; compare with previously seen rows across snapshots before emitting evidence.
- Assister rows can be split at a template-matched `+` icon. Icon matching must also deal with
  weapon lookalikes (e.g. M4A4 vs M4A1-S): a close top-two match should lower confidence.
- Own kill rows (red ring) / own death rows (dark red background) can help anchor the local
  player/row styling and validate colour/name recognition, while respecting theme/colourblind
  variability.

#### Recognition: PP-OCRv6, name strips, caching and model tiers

- Runtime candidate: **PP-OCRv6** models on MNN; **RapidOCR** supports PP-OCRv6 models in MNN
  format and is a useful prototype/integration benchmark. Evaluate RapidOCR vs native MNN bindings
  vs a small dedicated OCR runtime process; avoid embedding a large Python runtime in the final
  Electron distribution if a native path works. Keep a narrow `OcrEngine` interface
  (`initialize`, `recognize_batch`, `backend_info`, `shutdown`) so MNN/ONNX Runtime/OpenVINO or
  model changes do not rewrite the killfeed pipeline; expose the actual active backend (no silent
  CPU fallback misreported as GPU).
- Run **recognition only** on tightly cropped name strips: consistent small padding, resize crop
  to recognizer height (~48 px is a starting point) preserving aspect ratio, pad width; group into
  a few fixed width buckets to avoid GPU backend re-tuning; batch multiple new rows/name strips
  per request. Do not send the entire killfeed/full frame to OCR. The recognizer is independent of
  box drawing: it consumes one isolated line crop and returns a string/score; a detector is only
  needed to find boxes when fixed-layout cropping cannot.
- Keep recognition records and identity resolution separate. A raw recognition record should carry
  `raw_text`, confidence/top-k guesses, crop bounds, model/tier/backend/version and timestamp;
  a separate player-resolution record carries `canonical_player_id?`, matched alias, candidate
  IDs and match confidence, and may stay unresolved. Never silently rewrite raw OCR text during
  fuzzy/roster matching.
- Preserve raw OCR text/confidence/crop bounds/model/backend separately from player resolution;
  fuzzy matching/roster constraints never rewrite raw OCR output. Use the known roster/aliases as
  a secondary validation vocabulary, while still allowing unknown names.
- Cache each known player's rendered name glyph/shape (e.g. normalized luminance/mask) rather
  than only color pixels; once the ten names are known, image matching can replace many OCR calls
  and can be robust to side/half colour changes or highlight styling. Keep per-player colour
  samples separately for visual identity. Invalidate/segmentation-key cache on font/HUD scale/
  theme/resolution/model/game-build changes; test whether cached name images generalize across
  varying row styles.
- **Name-image cache ambiguity must not suppress recognition.** The visual name-cluster cache is
  an optimization for clear hits, not a gate that drops uncertain strips. If a strip is close to
  two clusters (ambiguity margin hit), route it to OCR independently as a standalone fallback
  with **no cluster assignment/merge**; preserve its raw OCR text/candidates and keep it
  unresolved for later roster/alias or multi-frame tracker resolution (ADR-004/011). Only
  low-quality/unreadable strips may skip/defer recognition, and they should remain eligible for
  retry while the row is still visible. Exact normalized-strip raw OCR cache reuse stays separate.
  Older Python prototype outputs/reports showing `skipped_ambiguous` are historical evidence of
  the old skip policy, not the target Rust contract; do not revert Rust to skipping ambiguous OCR.
- Model tiers: PP-OCRv6 has **Tiny**, **Small** and **Medium** tiers (PPLCNetV4 backbone).
  Published model tables list Small at roughly 9.6 MB detection + 20.4 MB recognition and Medium
  at roughly 59.4 MB + 73.3 MB; internal multi-scenario benchmarks quote detection Hmean ~84.1%
  (Small) / 86.2% (Medium) and recognition accuracy ~81.3% / 83.2%, but these are not CS2 HUD
  measurements. Start with **Small** recognition (and compare Small for both stages); keep
  **Medium** as a second-stage rerun for ambiguous/low-confidence crops or benchmark alternative;
  keep **Tiny** as the lightest comparison/fallback option. Models are small enough that VRAM
  capacity is rarely the main constraint — contention/game impact is. Optional PP-OCR detection
  (Tiny/Small/Medium) is for comparison/fallback only, not the default hot path.
- Language/name coverage caveat: official PP-OCRv6 dictionaries/supported languages vary by tier
  (Latin/Chinese/Japanese etc.; Tiny is noted as covering many languages but dropping Japanese;
  official v6 variants do not reliably cover Cyrillic). Community v6 Cyrillic fine-tunes exist as
  ONNX exports (trained on printed/handwritten text, not game HUD) and would need conversion to MNN
  and testing on real killfeed crops. Gaming names include clan tags, Unicode, emoji, lookalikes
  and non-dictionary strings; build a small real-name/non-sensitive dataset early and test. If
  accuracy is poor, fine-tune on synthetic killfeed rows rendered with the game font/icons.
- Try CPU first on one low-priority thread as a baseline for short name strips, and compare with
  asynchronous on-demand GPU inference; PP-OCRv6 preprocessing and CTC/dictionary decoding also
  consume CPU even when neural inference is on GPU.

#### Capture source, viewport and calibration

- Prefer capturing the **game source / native viewport at sufficient resolution**, not an OBS
  canvas/frame that has already been downscaled (e.g. a 1280×720 OBS image loses detail for
  1440p/4K names/icons). If relying on OBS WebSocket `GetSourceScreenshot`, account for image
  encoding CPU cost and avoid full-frame requests when only an ROI/probe is needed; configure OBS
  output/source resolution accordingly or evaluate a native capture path while keeping the
  no-game-injection boundary.
- Identify the actual **CS2 viewport rectangle** inside the captured image (letterboxing, window
  borders, windowed offset, ultrawide content). Coordinate normalization must be separate from
  image resampling: define normalized top-right ROI anchors relative to the viewport; crop first,
  then scale the crop by frame height to its 1080p-equivalent size. Handle stretched 4:3 rather
  than assuming 16:9; never upscale the whole 720p frame.
- CS2 `hud_scaling`/safe-zone settings mean relative coordinates alone may not produce identical
  killfeed geometry. Do a small once-per-machine/resolution calibration: detect viewport/aspect,
  search for known icon/template anchors around the expected top-right region at several scales,
  refine ROI boundaries, and save a versioned `CaptureProfile` (resolution, viewport, aspect,
  killfeed ROI, calibration confidence, HUD-scale assumptions, game build/theme/sanitizer
  settings when known). Invalidate/recapture on resolution/viewport/HUD/game-build changes;
  support multiple profiles (fullscreen/windowed).
- Two image paths: **detection path** = ROI → grayscale/aggressive downscale/change stats;
  **recognition path** = original-resolution ROI → row/icon/name crops resized only to model
  input requirements. This preserves small 720p/1440p text detail without making recognition scan
  huge 4K frames.

#### Cheap detector, ring buffer and batching

- Start cheap ROI change detection around **4 Hz (250 ms)** rather than 1–3 s; measure 2 Hz on
  low-end machines and adapt upward on rapid changes. Use frame differencing/changed-pixel ratio,
  row occupancy bands, row-shaped plate/border hints, icon template matches and temporal
  consistency. Lean toward triggering: false alarms are cheap, lost kills are expensive.
- Keep three explicit performance budgets: frame monitoring = extremely cheap and continuous;
  row segmentation/template extraction = cheap and only on detected change; OCR recognition =
  more expensive, event-driven, asynchronous, batched and only required before the next buy-time
  deadline. Recognition does not need to keep up with FPS; it needs to keep up with new events.
- Keep a small ring buffer of recent ROI/row snapshots to recover intermediate feed states and
  process delayed/burst recognition; preserve candidate rows/fingerprints and previous observation
  links before emitting normalized kill events.
- Row segmentation returns candidate rows; new rows/name crops are batched for recognition (one
  batch per multi-kill snapshot rather than full detection+recognition per row). Already-seen
  unchanged rows are not re-OCR'd unless corroboration/refresh is needed.

#### VPK icon extraction details

- Locate candidate assets under VPK paths such as `icons/equipment/` and `hud/deathnotice/`; not
  all icons may be plain PNGs (materials/resources/fonts/vector formats), so inspect/extract using
  a Source 2 asset tool or local screenshot-derived template fallback. Extract/cache locally from
  the installed game (licensing/versioning), never commit Valve assets.
- Use multi-scale/masked/grayscale normalized correlation or lightweight icon classifier; handle
  anti-aliasing/HUD scaling/motion; ambiguous icon matches lower confidence; icons both classify
  weapon/modifiers and delimit name-region boundaries (preventing icon-into-name OCR leakage).
  If programmatic segmentation fails, fall back to optional PP-OCR detector and intersect/reject
  boxes overlapping known icon regions.

#### Hardware/backend benchmark strategy

- MNN supports CPU/CUDA/Vulkan/OpenCL/Metal, but backend availability/performance differs.
  GTX 1080 is Pascal (no Tensor Cores); CUDA 13 drops Pascal, so use CUDA 12, Vulkan, OpenCL or
  CPU as supported/tested. MNN CUDA is not default-enabled (`MNN_CUDA=ON` build + shared/runtime
  setup); avoid one generic MNN binary assuming all machines/backends; detect capabilities and
  expose actual active backend/device. Warm up/init models at app start (not mid-match).
- Because short strips are light, compare CPU (1–2 threads, low priority) vs GPU async; do not let
  OCR consume all cores or GPU continuously. MNN CPU performance varies with instruction-set
  support (AVX2 is strongly optimized; SSE4.1 supported) and thread count on older CPUs, so tune
  thread count (start 1–2) per representative machine. Measure **game frame times / 1% lows** (e.g.
  PresentMon/ETW/other local tooling) alongside OCR P50/P95 latency, warm/init time, CPU/GPU
  utilisation, VRAM/RAM; a fast GPU pass that causes mid-fight stutter is worse than CPU.
- Startup/shutdown lifecycle: hardware/backend detection → load detector/recognizer (and optional
  Tiny/Medium models as needed) → create sessions → warm up → ready; release sessions on shutdown.
  Expose backend/device, model IDs, ready state and fallback reason; no model conversion/loading/
  compilation or silent CPU fallback hidden during a match.
- Benchmark matrix: model tier (Small/Medium, optional detector/no detector) × backend
  (CPU/CUDA/Vulkan/OpenCL where available) × representative machines/resolutions 720p–4K,
  HUD scales, capture methods, single/multi/stacked killfeeds, short/long/Unicode names, weapon
  and modifier icons, transition/partial rows. Score detection precision/recall, killer/victim/
  weapon accuracy, character error rate, duplicate/missed event rate, and economy/inventory
  reconstruction separately (ADR-007).
- Build first: capture screenshots at each friend's actual settings; get viewport/ROI calibration,
  row finding, icon matching and name-strip extraction working with **no OCR**; validate the fixed
  layout, then add PP-OCRv6 Small recognition, optional Medium/second-stage/detector fallbacks,
  then run backend benchmarks. Recognition only needs to keep up with new kill events, not FPS.

#### Additional open questions

- Does the fixed-layout/icon-template approach hold across all friends' HUD scale/aspect/theme/
  colourblind settings, or which cases require the optional detector fallback?
- Can we capture native/source-resolution game frames without violating the no-injection
  boundary and without OBS WebSocket full-frame encode overhead? What is the cross-platform
  (Windows/Linux Wayland/X11) capture path?
- How well does image-cache matching recognize repeated player names under side/colour/highlight
  changes, and when must OCR rerun?
- Which PP-OCRv6 tier/model/dictionary or community Cyrillic fine-tune is required for friends'
  names, and what synthetic/labelled dataset is needed?
- Can RapidOCR be used only for prototyping, or is its MNN integration suitable for production
  packaging vs native Rust/Go/process binding?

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
- **Hardcode blue=own/red=enemy or colour=friend/enemy.** Rejected: killfeed colour maps to
  CT/T side, settings/themes/colorblind/Player Color modes and half swaps change appearance;
  derive friend/enemy from local GSI side plus calibrated colour observations.
- **Always run a neural text detector in the hot path.** Rejected as default: fixed HUD layout +
  row/icon segmentation handles killfeed structure more cheaply; keep detector as optional
  comparison/fallback.
- **Ship one generic MNN binary / assume CUDA 13 works on Pascal.** Rejected: backend support,
  GPU architecture (GTX 1080 lacks Tensor Cores; CUDA 13 drops Pascal) and build flags differ;
  detect capabilities, benchmark, expose active backend, fallback gracefully.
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

## Partial implementation note (provisional; 2027-01-02): canonical evaluation normalization

Partial progress only; canonical reference size, live OCR preprocessing, model/backend choice,
ROI/safe-zone policy and training data decisions above remain open. Commit `bf2d6e0` adds one
optional **offline evaluation** slice derived from §2:

- Experimental pure Rust geometry/policy `cs2-evaluation-1080p-v1` in
  `crates/engine/src/core/vision/resolution.rs` maps any source resolution into a centered
  1920×1080 canvas with uniform aspect-preserving scale and black padding: 16:9 fills, ultrawide
  is letterboxed and 4:3 is pillarboxed. It also maps source ROI boxes into canonical canvas space
  and records source/canonical metadata/legacy-720p flags.
- Offline Pillow helper/CLI `scripts/vision/frame_normalization.py` performs the same pixel
  normalization and metadata emission; `corpus_catalog.py --evaluation-resolution canonical-1080p`
  opts into canonical frames/ROI mapping, while default `source` mode keeps the legacy corpus
  layout. Runtime code does not gain an image-decoding dependency.
- Deterministic unit/synthetic checks cover geometry, ROI mapping, output pixels and metadata, and
  a real archived 2560×1440 session was normalized through the canonical catalog path and exercised
  with the deterministic killfeed/scoreboard detectors. This is unlabeled deterministic validation:
  no OCR/model run, calibrated accuracy claim, or labelled canonical baseline rebuild is implied.
- Scope boundary: canonical 1080p is only a provisional evaluation normalization policy for
  comparing/preprocessing captures, not a locked live OCR input size or a model-training decision.
  Labeled cross-resolution baseline work and ADR-011 gate closure remain pending; runtime OCR still
  needs a runnable bridge.

## Extensible markers

MNN is the initial candidate, not an irrevocable runtime decision. Canonical resolution/reference
ROI size, gate algorithm/thresholds, icon template pipeline, color classifier, and hardware
selection policy are intentionally left open to measurement. Durable baseline: preserve geometry
across resolutions, keep model/runtime/preprocessing versions with evidence, separate cheap
gating/detection from heavy recognition, use icons/color as calibrated evidence with fallbacks,
and avoid committing Valve assets or hidden runtime downloads.
