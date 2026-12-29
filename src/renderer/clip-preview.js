/* global api, state, h, hL, loc, locFn, icon, ICONS, toast, spinner, modal, closeModal, trKey, renderHighlights, RecordingDirector, ClipPreview, ClipPreviewRender, ClipPreview2D, ClipPreviewBatch, ClipTiming, mapName */
'use strict';

// Animated 3D blockout look-ahead for queued clips (Recording director / Highlight studio queue).
// Read-only: requests the parsed preview plan via `api.previewPlan`, plays it through a fast Canvas
// live viewport with a synchronized 2D radar pane, and keeps an SVG fallback for environments
// without Canvas. Never starts recording, CS2 or HLAE unless the user explicitly opens the native
// 3D replay viewer from the optional footer action.
const ClipPreviewUI = (() => {
  const PREVIEW_WARNING_KEYS = Object.freeze({
    anchors_missing: 'clipPreview.warn_anchors_missing',
    anchors_invalid: 'clipPreview.warn_anchors_invalid',
    missing_game_time_offset: 'clipPreview.warn_missing_game_time_offset',
    focus_missing: 'clipPreview.warn_focus_missing',
    anchor_tick_missing: 'clipPreview.warn_anchor_tick_missing',
    window_empty: 'clipPreview.warn_window_empty',
    window_short: 'clipPreview.warn_window_short',
    coverage_gap: 'clipPreview.warn_coverage_gap',
    path_failed: 'clipPreview.warn_path_failed',
    camera_fallback_pov: 'clipPreview.warn_camera_fallback_pov',
    camera_phase_skipped: 'clipPreview.warn_camera_phase_skipped',
    camera_phase_overlap: 'clipPreview.warn_camera_phase_overlap',
    camera_phases_invalid: 'clipPreview.warn_camera_phases_invalid',
    map_missing: 'clipPreview.warn_map_missing',
    track_missing: 'clipPreview.warn_track_missing',
    no_pov_track: 'clipPreview.warn_no_pov_track',
    clip_window_approximate: 'clipPreview.warn_clip_window_approximate',
    synthetic_map: 'clipPreview.warn_synthetic_map',
    local_map_loaded: 'clipPreview.warn_local_map_loaded',
    local_map_missing: 'clipPreview.warn_local_map_missing',
    local_map_invalid: 'clipPreview.warn_local_map_invalid',
    preview_approximation: 'clipPreview.warn_preview_approximation',
    geometry_cached: 'clipPreview.warn_geometry_cached'
  });
  const PREVIEW_WIDTH = 960;
  const PREVIEW_HEIGHT = 540;
  const RADAR_SIZE = 520;
  const PLAYBACK_SPEEDS = Object.freeze([0.25, 0.5, 1, 1.5, 2]);
  const DEFAULT_PLAYBACK_SPEED = 1;
  const FALLBACK_TICK_MS = 1000 / 30;

  const translate = (key, vars) => (typeof trKey === 'function' ? trKey(key, vars) : key);

  function warningText(warning, translateFn = translate) {
    if (!warning) return '';
    const key = PREVIEW_WARNING_KEYS[warning.code];
    if (key) {
      const text = translateFn(key, warning.params || {});
      if (text && text !== key) return text;
    }
    return warning.message || warning.code || '';
  }

  function formatSeconds(value) {
    const n = Number(value);
    return Number.isFinite(n) ? n.toFixed(2) : '0.00';
  }

  function frameStatusText(frame, total, timeSec, durationSec, translateFn = translate) {
    return translateFn('clipPreview.frame_status', {
      frame: frame + 1,
      total,
      time: formatSeconds(timeSec),
      duration: formatSeconds(durationSec)
    });
  }

  function playheadTimeAfterStep(timeSec, dtSec, speed, durationSec) {
    const duration = Math.max(0.001, Number(durationSec) || 0.001);
    const start = Math.max(0, Number(timeSec) || 0);
    const dt = Math.max(0, Number.isFinite(Number(dtSec)) ? Number(dtSec) : 0);
    const rate = Math.max(0.05, Number.isFinite(Number(speed)) && Number(speed) > 0 ? Number(speed) : DEFAULT_PLAYBACK_SPEED);
    let next = start + dt * rate;
    if (next > duration) next = next % duration;
    if (next < 0 || !Number.isFinite(next)) next = 0;
    return next;
  }

  function playbackFrameIndex(frames, timeSec) {
    if (!Array.isArray(frames) || !frames.length) return 0;
    if (typeof ClipPreview !== 'undefined' && ClipPreview && typeof ClipPreview.frameIndexForTime === 'function') {
      return ClipPreview.frameIndexForTime(frames, timeSec);
    }
    const target = Number(timeSec);
    if (!Number.isFinite(target) || target <= frames[0].timeSec) return 0;
    let best = 0;
    let bestDistance = Infinity;
    for (let i = 0; i < frames.length; i++) {
      const d = Math.abs((Number(frames[i].timeSec) || 0) - target);
      if (d < bestDistance) {
        best = i;
        bestDistance = d;
      }
    }
    return best;
  }

  function presetName(preset) {
    if (typeof RecordingDirector !== 'undefined' && RecordingDirector && typeof RecordingDirector.presetName === 'function') {
      return RecordingDirector.presetName(preset, translate);
    }
    return (preset && (preset.name || preset.id)) || '';
  }

  function summaryChips(preset, catalog) {
    if (typeof RecordingDirector === 'undefined' || !RecordingDirector) return [];
    const fields = catalog && catalog.effectFields;
    const cameraFields = catalog && catalog.cameraFields;
    const camera = RecordingDirector.cameraSummary(
      preset,
      cameraFields && typeof cameraFields === 'object' ? cameraFields : RecordingDirector.FALLBACK_CAMERA_FIELDS,
      translate
    );
    const effects = RecordingDirector.effectSummary(
      preset,
      fields && typeof fields === 'object' ? fields : RecordingDirector.FALLBACK_EFFECT_FIELDS,
      translate
    );
    return [...camera.map(text => ({ text, camera: true })), ...effects.map(text => ({ text, camera: false }))];
  }

  async function ensureCatalog(explicit) {
    let catalog = explicit;
    if (!catalog || !Array.isArray(catalog.presets) || !catalog.presets.length) {
      if (state && state.hl && state.hl.presetCatalog && Array.isArray(state.hl.presetCatalog.presets)) {
        catalog = state.hl.presetCatalog;
      }
    }
    if (!catalog || !Array.isArray(catalog.presets) || !catalog.presets.length) {
      try {
        const raw = await api.presetsList();
        catalog =
          typeof RecordingDirector !== 'undefined' && RecordingDirector && typeof RecordingDirector.normalizeCatalog === 'function'
            ? RecordingDirector.normalizeCatalog(raw)
            : raw;
        if (state && state.hl) state.hl.presetCatalog = catalog;
      } catch {
        catalog = { presets: [], builtinIds: [], defaultPresetId: 'pov-only' };
      }
    }
    return catalog;
  }

  function initialPresetId(item, catalog) {
    if (typeof RecordingDirector !== 'undefined' && RecordingDirector && typeof RecordingDirector.presetIdFor === 'function' && state?.hl) {
      return RecordingDirector.presetIdFor(state.hl, item);
    }
    return (catalog && catalog.defaultPresetId) || 'pov-only';
  }

  function toDataUrl(svg) {
    return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
  }

  function nowMs() {
    return typeof performance !== 'undefined' && typeof performance.now === 'function' ? performance.now() : Date.now();
  }

  let active = null;
  let loadToken = 0;

  const previewCache = typeof ClipPreviewBatch !== 'undefined' && ClipPreviewBatch ? ClipPreviewBatch.createPreviewCache() : null;
  let activeBatchController = null;
  let lastBatchState = {
    status: 'idle',
    total: 0,
    processed: 0,
    completed: 0,
    failed: 0,
    reused: 0,
    generated: 0,
    cancelled: false,
    currentIndex: -1,
    currentKey: null,
    errors: []
  };

  function currentPlanFingerprint() {
    if (!previewCache || typeof ClipPreviewBatch === 'undefined' || !ClipPreviewBatch) return '';
    const appState = typeof state !== 'undefined' && state ? state : null;
    const rawTiming = appState && appState.settings ? appState.settings.clipTiming : null;
    let timing = rawTiming || null;
    if (timing && typeof ClipTiming !== 'undefined' && ClipTiming && typeof ClipTiming.normalize === 'function') {
      try {
        timing = ClipTiming.normalize(timing);
      } catch {
        timing = rawTiming;
      }
    }
    return ClipPreviewBatch.planFingerprint({
      previewVersion: typeof ClipPreview !== 'undefined' && ClipPreview ? ClipPreview.PREVIEW_VERSION : 1,
      clipTiming: timing
    });
  }

  function catalogPresetFor(catalog, presetId) {
    const list = catalog && Array.isArray(catalog.presets) ? catalog.presets : [];
    return list.find(preset => preset && preset.id === presetId) || { id: presetId, effects: {}, camera: null };
  }

  function cacheKeyForPreview({ item, preset = null, presetId, catalog = null, planFingerprint: planFp = null }) {
    if (!previewCache || typeof ClipPreviewBatch === 'undefined' || !ClipPreviewBatch) return null;
    const resolvedPreset = preset || catalogPresetFor(catalog, presetId);
    return ClipPreviewBatch.cacheKey({
      item,
      preset: resolvedPreset,
      presetId,
      planFingerprint: planFp || currentPlanFingerprint()
    });
  }

  function previewState({ item, presetId, catalog = null } = {}) {
    if (!previewCache || !item || !presetId) return 'none';
    const resolvedCatalog = catalog || (typeof state !== 'undefined' && state && state.hl ? state.hl.presetCatalog : null);
    const key = cacheKeyForPreview({ item, presetId, catalog: resolvedCatalog });
    const cached = key ? previewCache.peek(key) : null;
    if (cached && cached.plan && Array.isArray(cached.plan.frames) && cached.plan.frames.length) return 'ready';
    if (
      activeBatchController &&
      activeBatchController.state &&
      activeBatchController.state.status === 'running' &&
      activeBatchController.state.pendingKeys &&
      activeBatchController.state.pendingKeys.has(key)
    ) {
      return 'pending';
    }
    return 'none';
  }

  function getCachedPreview(item, presetId, catalog, planFp = null) {
    if (!previewCache) return null;
    const key = cacheKeyForPreview({ item, presetId, catalog, planFingerprint: planFp });
    if (!key) return null;
    const entry = previewCache.get(key);
    if (entry && entry.plan && Array.isArray(entry.plan.frames) && entry.plan.frames.length) return entry;
    return null;
  }

  function buildPlanFromSource(source, preset) {
    const plan = ClipPreview.buildPreviewPlan({
      replay: source.replay,
      highlight: source.highlight,
      player: source.player,
      recordingMetadata: source.recordingMetadata,
      preset,
      mapStatus: source.mapSource || null,
      context: source.previewContext || null
    });
    if (!plan.frames || !plan.frames.length) throw new Error(trKey('clipPreview.no_frames_generated'));
    return plan;
  }

  async function prepareGeneratedPreview({ plan, source }) {
    const mapProvider = source && source.mapBlockout ? { resolve: () => source.mapBlockout } : null;
    let scene = null;
    try {
      if (typeof ClipPreviewRender !== 'undefined' && ClipPreviewRender && typeof ClipPreviewRender.prepareScene === 'function') {
        scene = ClipPreviewRender.prepareScene(plan, {
          width: PREVIEW_WIDTH,
          height: PREVIEW_HEIGHT,
          ...(mapProvider ? { mapProvider } : {})
        });
      }
    } catch {
      scene = null;
    }
    let radarContext = null;
    if (typeof ClipPreview2D !== 'undefined' && ClipPreview2D && typeof ClipPreview2D.resolveContext === 'function') {
      try {
        radarContext = await ClipPreview2D.resolveContext(plan, { stats: scene?.stats });
      } catch {
        radarContext = null;
      }
    }
    return { scene, radarContext };
  }

  function storePreviewPlan({ item, presetId, preset, plan, source, planFingerprint: planFp = null }) {
    if (!previewCache) return null;
    const key = cacheKeyForPreview({ item, preset, presetId, planFingerprint: planFp });
    if (!key) return null;
    const demoPath =
      (source && typeof source.demoPath === 'string' && source.demoPath) ||
      (typeof item?.demoPath === 'string' && item.demoPath) ||
      (item?.demo && typeof item.demo.path === 'string' ? item.demo.path : '');
    const round =
      source && source.highlight && source.highlight.round !== undefined
        ? source.highlight.round
        : item && item.highlight && item.highlight.round !== undefined
          ? item.highlight.round
          : null;
    return previewCache.set(key, {
      plan,
      preset,
      source: { demoPath, highlight: { round } },
      mapBlockout: source && source.mapBlockout ? source.mapBlockout : null,
      scene: null,
      radarContext: null
    });
  }

  const batchRunner =
    previewCache && typeof ClipPreviewBatch !== 'undefined' && ClipPreviewBatch && typeof ClipPreviewBatch.createBatchRunner === 'function'
      ? ClipPreviewBatch.createBatchRunner({
          cache: previewCache,
          previewPlan: async ({ item, presetId }) => {
            if (typeof api === 'undefined' || !api || typeof api.previewPlan !== 'function') {
              throw new Error('Preview IPC is unavailable.');
            }
            return api.previewPlan({ item, preset: presetId });
          },
          buildPlan: ({ source, preset }) => buildPlanFromSource(source, preset),
          prepare: prepareGeneratedPreview,
          yieldFn: () => new Promise(resolve => setTimeout(resolve, 0))
        })
      : null;

  async function generateBatch({ jobs = [], catalog = null, onUpdate = null, planFingerprint = null } = {}) {
    if (!batchRunner || typeof ClipPreviewBatch === 'undefined' || !ClipPreviewBatch) return null;
    const resolvedCatalog = await ensureCatalog(catalog);
    const planFp = planFingerprint || currentPlanFingerprint();
    const list = [];
    for (const raw of Array.isArray(jobs) ? jobs : []) {
      const item = raw && raw.item ? raw.item : raw;
      if (!item) continue;
      const presetId = raw && raw.presetId ? raw.presetId : initialPresetId(item, resolvedCatalog);
      if (!presetId) continue;
      const preset = catalogPresetFor(resolvedCatalog, presetId);
      list.push({
        item,
        presetId,
        preset,
        key: ClipPreviewBatch.cacheKey({ item, preset, presetId, planFingerprint: planFp })
      });
    }
    const report = typeof onUpdate === 'function' ? onUpdate : null;
    const controller = batchRunner.start(list, {
      planFingerprint: planFp,
      onProgress: snapshot => {
        lastBatchState = snapshot;
        if (report) report(snapshot);
      }
    });
    activeBatchController = controller;
    return controller;
  }

  function cancelBatch() {
    if (activeBatchController) activeBatchController.cancel();
  }

  // Preset/queue changes stop pending batch work; completed entries stay cached under their old
  // highlighted/preset fingerprint and can never be served for the changed preset.
  function invalidatePending() {
    cancelBatch();
  }

  function batchStatus() {
    const source = activeBatchController && activeBatchController.state ? activeBatchController.state : lastBatchState;
    return {
      status: source.status || 'idle',
      total: source.total || 0,
      processed: source.processed || 0,
      completed: source.completed || 0,
      failed: source.failed || 0,
      reused: source.reused || 0,
      generated: source.generated || 0,
      cancelled: !!source.cancelled,
      currentIndex: source.currentIndex ?? -1,
      currentKey: source.currentKey || null,
      errors: Array.isArray(source.errors) ? source.errors.map(error => ({ ...error })) : []
    };
  }

  function clearPreviewCache() {
    cancelBatch();
    if (previewCache) previewCache.clear();
  }

  function stopPlayback() {
    if (!active) return;
    active.playing = false;
    if (active.timer) {
      clearTimeout(active.timer);
      active.timer = null;
    }
    if (active.raf && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(active.raf);
      active.raf = 0;
    }
  }

  function clearActive() {
    stopPlayback();
    active = null;
  }

  function renderLoading(root, message) {
    root.replaceChildren(
      hL(
        'div',
        { class: 'clip-preview clip-preview-loading' },
        hL(
          'header',
          { class: 'clip-preview-head' },
          hL('div', {}, hL('span', { class: 'hl-kicker' }, loc('clipPreview.kicker')), hL('h2', {}, loc('clipPreview.title'))),
          hL(
            'button',
            {
              class: 'icon-btn',
              type: 'button',
              title: loc('clipPreview.close'),
              'aria-label': loc('clipPreview.close'),
              onclick: () => closeModal(clearActive)
            },
            icon(ICONS.x)
          )
        ),
        hL('div', { class: 'clip-preview-loading-body', role: 'status' }, spinner(24), hL('span', {}, message))
      )
    );
  }

  function renderError(root, message, retry) {
    root.replaceChildren(
      hL(
        'div',
        { class: 'clip-preview' },
        hL(
          'header',
          { class: 'clip-preview-head' },
          hL('div', {}, hL('span', { class: 'hl-kicker' }, loc('clipPreview.kicker')), hL('h2', {}, loc('clipPreview.title'))),
          hL(
            'button',
            {
              class: 'icon-btn',
              type: 'button',
              title: loc('clipPreview.close'),
              'aria-label': loc('clipPreview.close'),
              onclick: () => closeModal(clearActive)
            },
            icon(ICONS.x)
          )
        ),
        hL(
          'div',
          { class: 'err-box clip-preview-error', role: 'alert' },
          hL('span', {}, loc('clipPreview.load_error', { message })),
          hL('button', { class: 'btn', type: 'button', onclick: retry }, loc('common.try_again'))
        ),
        hL(
          'div',
          { class: 'clip-preview-foot' },
          hL('button', { class: 'btn', type: 'button', onclick: () => closeModal(clearActive) }, loc('clipPreview.close'))
        )
      )
    );
  }

  function phaseLabel(plan, frame) {
    if (frame?.camera?.phase === 'preset') {
      const mode = frame.camera.mode || plan.cameraPlan?.mode || '';
      const multi =
        Number.isInteger(frame.camera.phaseIndex) && Number(frame.camera.phaseCount) > 1
          ? ` ${frame.camera.phaseIndex + 1}/${frame.camera.phaseCount}`
          : '';
      return trKey('clipPreview.camera_preset', { mode: `${mode}${multi}` });
    }
    if (frame?.camera?.phase === 'pov-fallback') return trKey('clipPreview.camera_fallback');
    return trKey('clipPreview.camera_pov');
  }

  function formatPlaceName(value) {
    const raw = typeof value === 'string' ? value.trim() : '';
    if (!raw) return '';
    return raw
      .replace(/([a-z])([A-Z0-9])/g, '$1 $2')
      .replace(/([A-Z]+)([A-Z][a-z])/g, '$1 $2')
      .replace(/_/g, ' ')
      .trim();
  }

  function mapLabelFor(map) {
    const raw = typeof map === 'string' && map ? map : 'unknown';
    if (typeof mapName === 'function') {
      const label = mapName(raw);
      if (label) return String(label);
    }
    return raw;
  }

  function contextLocationParts(plan, radarContext = null) {
    const ctx = plan && plan.context && typeof plan.context === 'object' ? plan.context : {};
    const room = (radarContext && radarContext.roomLabel) || ctx.room || null;
    const place = ctx.location || room;
    const target = ctx.targetLocation;
    if (place && target && formatPlaceName(place) !== formatPlaceName(target)) {
      const from = formatPlaceName(place);
      const to = formatPlaceName(target);
      return { short: `${from} → ${to}`, long: trKey('clipPreview.context_location_pair', { from, to }) };
    }
    if (place) {
      const short = formatPlaceName(place);
      return { short, long: trKey('clipPreview.context_location', { place: short }) };
    }
    return null;
  }

  function previewContextInfo(plan, frame, preset, radarContext = null) {
    const mapText = mapLabelFor(plan && plan.map);
    const rawMap = String((plan && plan.map) || 'unknown');
    const round = Number.isFinite(Number(plan && plan.round)) ? Number(plan.round) : null;
    const player = (plan && plan.povPlayer && (plan.povPlayer.name || plan.povPlayer.steamid)) || '';
    const camera = (frame && frame.camera) || {};
    const cameraMode = String(camera.mode || (plan && plan.cameraPlan && plan.cameraPlan.mode) || 'pov');
    const cameraPhase = String(camera.phase || 'pov');
    const presetCamera = cameraPhase === 'preset' || (cameraMode !== 'pov' && cameraPhase !== 'pov-fallback');
    return {
      mapText,
      rawMap,
      round,
      presetLabel: presetName(preset),
      perspective: presetCamera
        ? trKey('clipPreview.context_camera_player', { mode: cameraMode, player: player || '—' })
        : trKey('clipPreview.context_pov_player', { player: player || '—' }),
      cameraLabel: phaseLabel(plan, frame),
      location: contextLocationParts(plan, radarContext)
    };
  }

  function renderLoaded(root, session) {
    const { plan, frames, catalog, selectedId, item } = session;
    const preset = session.preset;
    const totalDuration = plan.clip.durationSec;
    const firstTime = frames[0] ? frames[0].timeSec : 0;
    session.playheadSec = firstTime;

    const canvas = hL('canvas', {
      class: 'clip-preview-canvas',
      width: PREVIEW_WIDTH,
      height: PREVIEW_HEIGHT,
      'aria-label': loc('clipPreview.title')
    });
    const img = hL('img', {
      class: 'clip-preview-frame',
      alt: loc('clipPreview.approx_badge'),
      draggable: 'false'
    });
    let canvasCtx = null;
    try {
      if (canvas && typeof canvas.getContext === 'function') canvasCtx = canvas.getContext('2d');
    } catch {
      canvasCtx = null;
    }
    const useCanvas = !!canvasCtx && typeof ClipPreviewRender.drawFrameCanvas === 'function';
    if (useCanvas) img.src = '';

    const radarCanvas = hL('canvas', {
      class: 'clip-preview-radar-canvas',
      width: RADAR_SIZE,
      height: RADAR_SIZE,
      'aria-label': loc('clipPreview.radar_title')
    });
    let radarCtx = null;
    try {
      if (radarCanvas && typeof radarCanvas.getContext === 'function') radarCtx = radarCanvas.getContext('2d');
    } catch {
      radarCtx = null;
    }

    const status = hL('span', { class: 'clip-preview-status', 'aria-live': 'polite' });
    const radarLabel = hL('span', { class: 'clip-preview-radar-label' });
    const contextRound = Number.isFinite(Number(plan.round))
      ? Number(plan.round)
      : Number.isFinite(Number(item?.highlight?.round))
        ? Number(item.highlight.round)
        : null;
    const contextPerspective = hL('span', { class: 'clip-preview-context-perspective' });
    const contextCamera = hL('span', { class: 'clip-preview-context-camera' });
    const contextLocation = hL('span', { class: 'clip-preview-context-location' });
    const contextOverlay = hL(
      'div',
      { class: 'clip-preview-context', role: 'note', 'aria-label': loc('clipPreview.context_label') },
      hL(
        'div',
        { class: 'clip-preview-context-row' },
        hL('b', { class: 'clip-preview-context-map', title: String(plan.map || '') }, mapLabelFor(plan.map)),
        contextRound !== null
          ? hL('span', { class: 'clip-preview-context-round' }, loc('clipPreview.context_round', { round: contextRound }))
          : null,
        hL('span', { class: 'clip-preview-context-preset' }, loc('clipPreview.context_preset', { preset: presetName(preset) }))
      ),
      hL('div', { class: 'clip-preview-context-row clip-preview-context-sub' }, contextPerspective, contextCamera, contextLocation)
    );
    const slider = hL('input', {
      class: 'clip-preview-slider',
      type: 'range',
      min: 0,
      max: Math.max(0, frames.length - 1),
      step: 1,
      value: 0,
      'aria-label': loc('clipPreview.timeline_label'),
      oninput: e => {
        stopPlayback();
        session.playing = false;
        session.index = Math.max(0, Math.min(frames.length - 1, Number(e.target.value) || 0));
        showFrame(session.index, { syncPlayhead: true });
        updatePlayButton();
      }
    });
    const playBtn = hL(
      'button',
      {
        class: 'btn clip-preview-play',
        type: 'button',
        onclick: () => togglePlayback(session)
      },
      icon(ICONS.play),
      hL('span', { class: 'clip-preview-play-label' }, loc('clipPreview.play'))
    );
    function updatePlayButton() {
      playBtn.setAttribute('aria-pressed', String(!!session.playing));
      const labelEl = playBtn.querySelector('.clip-preview-play-label');
      const key = session.playing ? 'clipPreview.pause' : 'clipPreview.play';
      if (typeof I18n !== 'undefined' && I18n.setText) I18n.setText(labelEl, key);
      else labelEl.textContent = trKey(key);
    }

    const sceneOptions = {
      width: PREVIEW_WIDTH,
      height: PREVIEW_HEIGHT,
      ...(session.mapProvider ? { mapProvider: session.mapProvider } : {})
    };
    const scene =
      session.preparedScene ||
      (typeof ClipPreviewRender.prepareScene === 'function' ? ClipPreviewRender.prepareScene(plan, sceneOptions) : null);
    session.renderScene = scene;

    function drawRadarFrame(frame) {
      if (!radarCtx || typeof ClipPreview2D === 'undefined' || !ClipPreview2D || typeof ClipPreview2D.drawRadar !== 'function') return;
      try {
        ClipPreview2D.drawRadar(radarCtx, plan, frame, session.radarContext || { stats: scene?.stats }, {
          width: RADAR_SIZE,
          height: RADAR_SIZE
        });
      } catch {}
    }

    function updateContext(frame, radarContext = session.radarContext) {
      const info = previewContextInfo(plan, frame || frames[0], preset, radarContext);
      contextPerspective.textContent = info.perspective;
      contextCamera.textContent = info.cameraLabel;
      contextLocation.textContent = info.location ? info.location.long : '';
      const base = trKey('clipPreview.radar_context', {
        map: info.mapText,
        round: info.round !== null ? info.round : '—'
      });
      radarLabel.textContent = info.location && info.location.short ? `${base} · ${info.location.short}` : base;
    }

    function showFrame(index, { syncPlayhead = true } = {}) {
      const frame = frames[index];
      if (!frame) return;
      if (syncPlayhead) session.playheadSec = Number(frame.timeSec) || 0;
      if (useCanvas) {
        try {
          ClipPreviewRender.drawFrameCanvas(canvasCtx, plan, frame, { ...sceneOptions, scene });
        } catch {}
      } else {
        const svg = ClipPreviewRender.renderFrameSvg(plan, frame, { ...sceneOptions, scene });
        img.src = toDataUrl(svg);
      }
      drawRadarFrame(frame);
      slider.value = String(index);
      status.textContent = frameStatusText(index, frames.length, frame.timeSec, totalDuration);
      if (session.frameLabel) session.frameLabel.textContent = phaseLabel(plan, plan.frames[index]);
      updateContext(frame);
    }

    session.canvas = canvas;
    session.canvasCtx = canvasCtx;
    session.img = img;
    session.useCanvas = useCanvas;
    session.radarCanvas = radarCanvas;
    session.radarCtx = radarCtx;
    session.slider = slider;
    session.status = status;
    session.playBtn = playBtn;
    session.updatePlayButton = updatePlayButton;
    session.frameLabel = hL('span', { class: 'clip-preview-phase' });
    session.showFrame = showFrame;
    session.drawRadarFrame = drawRadarFrame;

    const restartBtn = hL(
      'button',
      {
        class: 'btn clip-preview-restart',
        type: 'button',
        title: loc('clipPreview.restart'),
        'aria-label': loc('clipPreview.restart'),
        onclick: () => {
          stopPlayback();
          session.playing = false;
          session.index = 0;
          session.playheadSec = frames[0]?.timeSec || 0;
          showFrame(0, { syncPlayhead: true });
          updatePlayButton();
          startPlayback(session);
        }
      },
      icon(
        '<path d="M4 12a8 8 0 1 0 2.3-5.7M4 4v5h5" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>'
      ),
      hL('span', {}, loc('clipPreview.restart'))
    );

    const speedSelect = hL(
      'select',
      {
        class: 'director-select clip-preview-speed-select',
        'aria-label': loc('clipPreview.speed_label'),
        title: loc('clipPreview.speed_label'),
        onchange: e => {
          const value = Number(e.target.value);
          session.speed = Number.isFinite(value) && value > 0 ? value : DEFAULT_PLAYBACK_SPEED;
        }
      },
      ...PLAYBACK_SPEEDS.map(speed =>
        hL('option', { value: String(speed), ...(speed === session.speed ? { selected: 'selected' } : {}) }, `${speed}×`)
      )
    );
    speedSelect.value = String(session.speed || DEFAULT_PLAYBACK_SPEED);
    const speedField = hL(
      'label',
      { class: 'clip-preview-speed-field' },
      hL('span', { class: 'clip-preview-speed-label' }, loc('clipPreview.speed_label')),
      speedSelect
    );

    const presetOptions = (catalog.presets || []).map(presetOption => hL('option', { value: presetOption.id }, presetName(presetOption)));
    const presetSelect = hL(
      'select',
      {
        class: 'director-select clip-preview-preset-select',
        'aria-label': loc('clipPreview.preset_label'),
        onchange: e => {
          const nextId = e.target.value;
          if (nextId && nextId !== session.selectedId) {
            loadPreset(nextId, session.root, session.item, session.catalog, session.onApply);
          }
        }
      },
      ...presetOptions
    );
    presetSelect.value = selectedId;

    const chips = summaryChips(preset, catalog);
    const warnings = Array.isArray(plan.warnings) ? plan.warnings : [];
    const notices = Array.isArray(plan.notices) ? plan.notices : [];
    const cameraPlan = plan.cameraPlan || {};
    const cameraPhaseText = Array.isArray(cameraPlan.phases)
      ? cameraPlan.phases.map((p, i) => `${i + 1}: ${p.mode || '?'}`).join(' → ')
      : null;
    const cameraLines = [
      loc('clipPreview.camera_mode', { mode: String(cameraPlan.mode || 'pov') }),
      cameraPhaseText ? loc('clipPreview.camera_phases', { modes: cameraPhaseText }) : null,
      cameraPlan.used && cameraPlan.window
        ? loc('clipPreview.camera_window', {
            start: cameraPlan.window.startTick,
            end: cameraPlan.window.endTick,
            startSec: formatSeconds(cameraPlan.window.startTick / plan.tickrate),
            endSec: formatSeconds(cameraPlan.window.endTick / plan.tickrate)
          })
        : loc(cameraPlan.fallback ? 'clipPreview.camera_fallback' : 'clipPreview.camera_pov'),
      cameraPlan.fov ? loc('clipPreview.camera_fov', { start: cameraPlan.fov.start, end: cameraPlan.fov.end }) : null
    ].filter(Boolean);

    const viewer = hL(
      'div',
      { class: 'clip-preview-viewer' },
      hL(
        'div',
        { class: 'clip-preview-viewport' },
        hL(
          'div',
          { class: `clip-preview-stage${useCanvas ? ' is-live' : ' is-fallback'}` },
          canvas,
          img,
          contextOverlay,
          hL('span', { class: 'pill clip-preview-badge' }, loc('clipPreview.approx_badge')),
          warnings.length
            ? hL('span', { class: 'pill clip-preview-warn-pill' }, loc('clipPreview.warnings_count', { n: warnings.length }))
            : null
        )
      ),
      hL('div', { class: 'clip-preview-controls' }, playBtn, restartBtn, slider, speedField, status),
      hL(
        'div',
        { class: 'clip-preview-meta-row' },
        hL(
          'span',
          { class: 'clip-preview-stats' },
          loc('clipPreview.stats', {
            frames: plan.frameCount,
            players: plan.summary.playerCount,
            kills: plan.summary.kills,
            shots: plan.summary.shots,
            nades: plan.summary.nades
          })
        ),
        hL('span', { class: 'clip-preview-phase-wrap' }, session.frameLabel)
      )
    );

    const summaryPanel = hL(
      'section',
      { class: 'clip-preview-panel' },
      hL('h3', {}, loc('clipPreview.summary_title')),
      hL(
        'p',
        { class: 'clip-preview-preset-desc' },
        RecordingDirector.presetDescription(preset, translate) || loc('recordingDirector.no_description')
      ),
      chips.length
        ? hL(
            'div',
            { class: 'director-effect-chips' },
            ...chips.map(chip => hL('span', { class: `director-effect-chip${chip.camera ? ' director-camera-chip' : ''}` }, chip.text))
          )
        : hL('div', { class: 'director-effect-none' }, loc('recordingDirector.no_extra_effects')),
      hL('div', { class: 'clip-preview-camera-lines' }, ...cameraLines.map(line => hL('span', {}, line)))
    );
    const warningsPanel = hL(
      'section',
      { class: 'clip-preview-panel' },
      hL('h3', {}, loc('clipPreview.warnings_title')),
      warnings.length
        ? hL(
            'ul',
            { class: 'clip-preview-warning-list' },
            ...warnings.map(w =>
              hL(
                'li',
                {},
                locFn(() => warningText(w))
              )
            )
          )
        : hL('p', { class: 'hint' }, loc('clipPreview.no_warnings')),
      notices.length
        ? [
            hL('h3', { class: 'clip-preview-notice-head' }, loc('clipPreview.notices_title')),
            hL(
              'ul',
              { class: 'clip-preview-notice-list' },
              ...notices.map(w =>
                hL(
                  'li',
                  {},
                  locFn(() => warningText(w))
                )
              )
            )
          ]
        : null
    );
    const side = hL(
      'aside',
      { class: 'clip-preview-side' },
      hL('div', { class: 'clip-preview-radar-pane' }, radarCanvas, radarLabel),
      hL('div', { class: 'clip-preview-side-panels' }, summaryPanel, warningsPanel)
    );

    const applyLabel = selectedId ? loc('clipPreview.apply') : loc('clipPreview.close');
    const replay3dBtn = hL(
      'button',
      {
        class: 'btn clip-preview-replay3d',
        type: 'button',
        title: loc('clipPreview.open_replay3d'),
        onclick: async () => {
          if (typeof api === 'undefined' || typeof api.replay3dOpen !== 'function') return;
          const source = session.source || {};
          const demo = source.demoPath || item?.demoPath || item?.demo?.path || '';
          if (!demo) {
            toast(loc('clipPreview.replay3d_unavailable'), 'error');
            return;
          }
          try {
            await api.replay3dOpen({
              demo,
              map: plan.map,
              tick: frames[0]?.tick ?? plan.clip.startTick,
              start: plan.clip.startTick,
              end: plan.clip.endTick,
              round: source.highlight?.round ?? item?.highlight?.round ?? null,
              steamid: plan.povPlayer?.steamid || ''
            });
            toast(loc('clipPreview.replay3d_opened'), 'ok');
          } catch (error) {
            toast(error?.message || String(error), 'error');
          }
        }
      },
      icon(ICONS.play),
      loc('clipPreview.open_replay3d')
    );

    const body = hL('div', { class: 'clip-preview-body' }, viewer, side);

    root.replaceChildren(
      hL(
        'div',
        { class: 'clip-preview' },
        hL(
          'header',
          { class: 'clip-preview-head' },
          hL(
            'div',
            {},
            hL('span', { class: 'hl-kicker' }, loc('clipPreview.kicker')),
            hL('h2', {}, loc('clipPreview.title')),
            hL('p', { class: 'clip-preview-sub' }, loc('clipPreview.subtitle'))
          ),
          hL(
            'button',
            {
              class: 'icon-btn',
              type: 'button',
              title: loc('clipPreview.close'),
              'aria-label': loc('clipPreview.close'),
              onclick: () => closeModal(clearActive)
            },
            icon(ICONS.x)
          )
        ),
        hL(
          'div',
          { class: 'clip-preview-preset-row' },
          hL(
            'label',
            { class: 'clip-preview-preset-field' },
            hL('span', { class: 'director-field-label' }, loc('clipPreview.preset_label')),
            presetSelect
          ),
          hL('span', { class: 'hint' }, loc('clipPreview.preset_hint'))
        ),
        body,
        hL(
          'footer',
          { class: 'clip-preview-foot' },
          hL('span', { class: 'hint clip-preview-readonly' }, loc('clipPreview.read_only_note')),
          hL('span', { class: 'spacer' }),
          replay3dBtn,
          hL('button', { class: 'btn', type: 'button', onclick: () => closeModal(clearActive) }, loc('clipPreview.close')),
          hL(
            'button',
            {
              class: 'btn primary',
              type: 'button',
              onclick: () => {
                if (!session.selectedId) return;
                if (typeof session.onApply === 'function') session.onApply(session.selectedId);
                else if (typeof RecordingDirector !== 'undefined' && RecordingDirector?.assignQueuedPreset) {
                  RecordingDirector.assignQueuedPreset(item, session.selectedId);
                  if (typeof renderHighlights === 'function' && state?.view === 'highlights') renderHighlights(false);
                }
                toast(loc('clipPreview.applied', { name: presetName(preset) }), 'ok');
                closeModal(clearActive);
              }
            },
            icon(ICONS.check),
            applyLabel
          )
        )
      )
    );
    showFrame(0);
    updatePlayButton();
    startPlayback(session);

    // Resolve the shared 2D radar image/map transform in the background, then redraw the current frame.
    if (
      !session.radarContext &&
      radarCtx &&
      typeof ClipPreview2D !== 'undefined' &&
      ClipPreview2D &&
      typeof ClipPreview2D.resolveContext === 'function'
    ) {
      Promise.resolve()
        .then(() => ClipPreview2D.resolveContext(plan, { stats: scene?.stats }))
        .then(context => {
          if (!active || active !== session) return;
          session.radarContext = context;
          const current = frames[session.index];
          if (current) {
            updateContext(current, context);
            drawRadarFrame(current);
          }
        })
        .catch(() => {});
    }
  }

  function scheduleTick(session, step) {
    if (typeof requestAnimationFrame === 'function') {
      session.raf = requestAnimationFrame(step);
      session.timer = null;
    } else {
      session.timer = setTimeout(() => step(nowMs()), FALLBACK_TICK_MS);
      session.raf = 0;
    }
  }

  function startPlayback(session) {
    if (!session || session.playing) return;
    const total = session.frames.length;
    if (!total) return;
    session.playing = true;
    session.lastTickMs = null;
    session.updatePlayButton?.();
    const step = timestamp => {
      if (!active || active !== session || !session.playing) return;
      const ts = Number.isFinite(Number(timestamp)) ? Number(timestamp) : nowMs();
      if (session.lastTickMs === null) session.lastTickMs = ts;
      const dtSec = Math.min(0.25, Math.max(0, (ts - session.lastTickMs) / 1000));
      session.lastTickMs = ts;
      const durationSec = Number(session.plan.clip.durationSec) || 0;
      if (dtSec > 0) {
        const nextTime = playheadTimeAfterStep(session.playheadSec, dtSec, session.speed, durationSec);
        session.playheadSec = nextTime;
        const nextIndex = playbackFrameIndex(session.frames, nextTime);
        if (nextIndex !== session.index) {
          session.index = nextIndex;
          session.showFrame?.(nextIndex, { syncPlayhead: false });
        }
      }
      scheduleTick(session, step);
    };
    scheduleTick(session, step);
  }

  function togglePlayback(session) {
    if (session.playing) {
      stopPlayback();
      session.updatePlayButton?.();
    } else {
      if (session.index >= session.frames.length - 1 || session.playheadSec >= (Number(session.plan.clip.durationSec) || 0)) {
        session.index = 0;
        session.playheadSec = session.frames[0]?.timeSec || 0;
        session.showFrame?.(0, { syncPlayhead: true });
      } else {
        session.playheadSec = Number(session.frames[session.index]?.timeSec) || session.playheadSec || 0;
      }
      startPlayback(session);
    }
  }

  function activeSession({ root, item, catalog, onApply, presetId, preset, plan, source, mapProvider, preparedScene, radarContext }) {
    return {
      root,
      item,
      catalog,
      onApply,
      selectedId: presetId,
      preset,
      plan,
      frames: plan.frames,
      source,
      mapProvider: mapProvider || null,
      preparedScene: preparedScene || null,
      radarContext: radarContext || null,
      index: 0,
      playheadSec: 0,
      speed: DEFAULT_PLAYBACK_SPEED,
      playing: false,
      timer: null,
      raf: 0,
      lastTickMs: null
    };
  }

  async function loadPreset(presetId, root, item, catalog, onApply) {
    const token = ++loadToken;
    stopPlayback();
    const planFp = currentPlanFingerprint();
    const cached = getCachedPreview(item, presetId, catalog, planFp);
    if (cached) {
      const preset =
        cached.preset && typeof cached.preset === 'object' && !Array.isArray(cached.preset)
          ? cached.preset
          : catalogPresetFor(catalog, presetId);
      const mapProvider = cached.mapBlockout ? { resolve: () => cached.mapBlockout } : null;
      active = activeSession({
        root,
        item,
        catalog,
        onApply,
        presetId,
        preset,
        plan: cached.plan,
        source: cached.source || { demoPath: item?.demo?.path || '', highlight: { round: item?.highlight?.round ?? null } },
        mapProvider,
        preparedScene: cached.scene || null,
        radarContext: cached.radarContext || null
      });
      renderLoaded(root, active);
      return;
    }
    renderLoading(root, loc('clipPreview.loading'));
    try {
      const source = await api.previewPlan({ item, preset: presetId });
      if (token !== loadToken) return;
      const catalogPreset = (catalog.presets || []).find(p => p.id === presetId);
      const preset =
        source.preset && typeof source.preset === 'object' && !Array.isArray(source.preset)
          ? source.preset
          : catalogPreset || { id: presetId, effects: {}, camera: null };
      const plan = buildPlanFromSource(source, preset);
      const mapProvider = source.mapBlockout ? { resolve: () => source.mapBlockout } : null;
      storePreviewPlan({ item, presetId, preset, plan, source, planFingerprint: planFp });
      active = activeSession({
        root,
        item,
        catalog,
        onApply,
        presetId,
        preset,
        plan,
        source,
        mapProvider
      });
      renderLoaded(root, active);
    } catch (error) {
      if (token !== loadToken) return;
      const message = error && error.message ? error.message : String(error);
      renderError(root, message, () => loadPreset(presetId, root, item, catalog, onApply));
    }
  }

  async function open({ item, presetId = null, catalog = null, onApply = null } = {}) {
    if (!item) return null;
    const token = ++loadToken;
    stopPlayback();
    const root = hL('div', { class: 'clip-preview-shell' });
    renderLoading(root, loc('clipPreview.loading'));
    modal(root, {
      wide: true,
      onClose: () => {
        loadToken++;
        clearActive();
      }
    });
    const resolvedCatalog = await ensureCatalog(catalog);
    if (token !== loadToken) return null;
    let selected = presetId;
    if (!selected || !(resolvedCatalog.presets || []).some(p => p.id === selected)) {
      selected = (resolvedCatalog.presets || []).some(p => p.id === initialPresetId(item, resolvedCatalog))
        ? initialPresetId(item, resolvedCatalog)
        : resolvedCatalog.presets?.[0]?.id || 'pov-only';
    }
    await loadPreset(selected, root, item, resolvedCatalog, onApply);
    return true;
  }

  return {
    PREVIEW_WARNING_KEYS,
    PLAYBACK_SPEEDS,
    DEFAULT_PLAYBACK_SPEED,
    PREVIEW_WIDTH,
    PREVIEW_HEIGHT,
    RADAR_SIZE,
    warningText,
    formatSeconds,
    frameStatusText,
    playheadTimeAfterStep,
    playbackFrameIndex,
    summaryChips,
    previewContextInfo,
    contextLocationParts,
    formatPlaceName,
    phaseLabel,
    previewState,
    batchStatus,
    generateBatch,
    cancelBatch,
    invalidatePending,
    clearPreviewCache,
    open,
    close: () => {
      loadToken++;
      clearActive();
      if (typeof closeModal === 'function') closeModal();
    }
  };
})();
if (typeof module !== 'undefined' && module.exports) module.exports = ClipPreviewUI;
