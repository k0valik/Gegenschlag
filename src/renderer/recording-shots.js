'use strict';

// Dev-only screenshot actions for scripts/screenshots-recording.js. The script sends a structured
// plan entry ({ action, waitFor, timeout, data }) over IPC; this file maps the allowlisted action
// and wait names to fixed functions and treats seed values as inert data only (never source code).
// Loaded with the other classic renderer scripts; uses the globals they define at call time.
(() => {
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const seedOf = data => (data && data.seed && typeof data.seed === 'object' ? data.seed : {});

  function resetOverlays() {
    if (typeof closeModal === 'function') {
      try {
        closeModal();
      } catch {}
    }
    state.recording = null;
    state.recordStarting = false;
  }

  async function ensureHighlights(timeout = 120000) {
    if (typeof showView === 'function') showView('highlights');
    const until = Date.now() + timeout;
    while (Date.now() < until) {
      if (state.hl && !state.hl.loading && Array.isArray(state.hl.items) && state.hl.items.length > 0) return state.hl.items;
      // Background demo parsing can finish after the first queue request; re-query while waiting.
      if (state.hl && !state.hl.loading) {
        if (typeof loadHighlights === 'function') loadHighlights();
        else if (typeof renderHighlights === 'function') renderHighlights(true);
      }
      await sleep(500);
    }
    throw new Error('No highlights loaded; ensure --demos contains parsed CS2 demos and --steamid belongs to a player in them');
  }

  function seedQueue(seed) {
    const items = state.hl.items || [];
    const picks = [];
    const maps = [...new Set(items.map(it => it.map))];
    for (const mapName of maps) {
      const found = items.find(it => it.map === mapName && !picks.includes(it));
      if (found) picks.push(found);
    }
    for (const it of items) {
      if (picks.length >= 4) break;
      if (!picks.includes(it)) picks.push(it);
    }
    const presets = seed.queue && Array.isArray(seed.queue.presets) && seed.queue.presets.length ? seed.queue.presets : ['pov-only'];
    picks.forEach((it, index) => {
      const key = RecordingDirector.queueKey(it);
      state.hl.queue.set(key, it);
      state.hl.presetByKey.set(key, [presets[index % presets.length]]);
    });
    state.hl.defaultPresetId = (seed.queue && seed.queue.defaultPresetId) || presets[0];
    state.hl.queueOpen = true;
    renderHighlights(false);
    return picks.length;
  }

  async function openDirectorCatalog() {
    if (!state.hl.director) RecordingDirector.open();
    const until = Date.now() + 30000;
    while (Date.now() < until) {
      if (state.hl.presetCatalog && !state.hl.presetsLoading) break;
      await sleep(150);
    }
    renderHighlights(false);
  }

  async function seedSettings(seed, withUpdate) {
    resetOverlays();
    if (state.hl && state.hl.director && typeof RecordingDirector !== 'undefined') {
      try {
        RecordingDirector.close();
      } catch {}
    }
    state.env = state.env || {};
    state.env.capabilities = Object.assign({}, state.env.capabilities || {}, { recording: true, platform: 'win32' });
    state.env.hlae = { dir: seed.hlae.dir, installed: true, version: seed.hlae.version };
    state.env.ffmpeg = seed.ffmpeg.path;
    if (state.settings) state.settings.outputDir = seed.outputDir;
    if (typeof DependencyActions !== 'undefined' && typeof api?.dependenciesState === 'function') {
      try {
        const data = await api.dependenciesState();
        const patchState = (id, fields) => {
          if (!Array.isArray(data.states)) return null;
          const entry = data.states.find(item => item.id === id);
          if (!entry) return null;
          Object.assign(entry, fields);
          if (data.summary?.byId) data.summary.byId[id] = entry;
          return entry;
        };
        const hlae = seed.hlae || {};
        const ffmpeg = seed.ffmpeg || {};
        patchState('hlae', {
          state: 'ready',
          provenance: 'managed',
          version: hlae.version || '',
          needsAction: false,
          action: null,
          reason: '',
          installed: { version: hlae.version || '', path: hlae.exePath || hlae.dir || '', source: hlae.source || 'managed' },
          probe: { ok: true, version: hlae.version || '', path: hlae.exePath || hlae.dir || '', source: hlae.source || 'managed' },
          warnings: []
        });
        patchState('ffmpeg', {
          state: 'ready',
          provenance: 'managed',
          version: ffmpeg.version || '',
          needsAction: false,
          action: null,
          reason: '',
          installed: { version: ffmpeg.version || '', path: ffmpeg.path || '', source: ffmpeg.source || 'managed' },
          probe: { ok: true, version: ffmpeg.version || '', path: ffmpeg.path || '', source: ffmpeg.source || 'managed' },
          warnings: []
        });
        if (data.onboarding) data.onboarding.pending = false;
        if (data.releaseUpdate) {
          data.releaseUpdate.changed = false;
          data.releaseUpdate.pending = false;
        }
        if (!state.dependencies || typeof state.dependencies !== 'object') state.dependencies = {};
        state.dependencies.onboardingShown = true;
        state.dependencies.releaseShown = true;
        state.dependencies.open = false;
        if (typeof DependencyActions.applyState === 'function') DependencyActions.applyState(data);
        if (withUpdate && seed.update?.asset) {
          const asset = seed.update.asset;
          const progress = seed.update.progress || {};
          const percent = Number(progress.progress);
          patchState(asset, {
            state: 'updating',
            operation: {
              phase: progress.step || 'downloading',
              progress: Number.isFinite(percent) ? Math.max(0, Math.min(1, percent)) : null,
              step: progress.step || 'download'
            },
            action: { type: 'wait', reason: 'downloading' },
            needsAction: false
          });
          if (data.summary) data.summary.overall = 'updating';
          if (typeof DependencyActions.applyState === 'function') DependencyActions.applyState(data);
          for (const line of Array.isArray(seed.update.log) ? seed.update.log : []) {
            if (typeof DependencyActions.handleEvent === 'function') {
              DependencyActions.handleEvent({ type: 'log', ids: [asset], asset, message: line });
            }
          }
        }
      } catch {}
    }
    showView('settings');
    renderSettings();
  }

  function scrollSettingsCard(matchText) {
    const card = [...document.querySelectorAll('#view-settings .card')].find(el => el.textContent.includes(String(matchText ?? '')));
    if (card) card.scrollIntoView({ block: 'start' });
    return Boolean(card);
  }

  const ACTIONS = {
    highlightsLoaded: async () => {
      await ensureHighlights();
    },
    seedQueue: async data => {
      await ensureHighlights();
      resetOverlays();
      seedQueue(seedOf(data));
    },
    seedQueueDirector: async data => {
      await ensureHighlights();
      resetOverlays();
      seedQueue(seedOf(data));
      await openDirectorCatalog();
    },
    seedQueueDirectorLibrary: async data => {
      await ensureHighlights();
      resetOverlays();
      seedQueue(seedOf(data));
      await openDirectorCatalog();
      const el = document.querySelector('.director-library-panel');
      if (el) el.scrollIntoView({ block: 'start' });
    },
    seedCustomPreset: async data => {
      const seed = seedOf(data);
      await ensureHighlights();
      resetOverlays();
      seedQueue(seed);
      await openDirectorCatalog();
      RecordingDirector.startCreate();
      state.hl.directorEditing = seed.customPreset || {};
      renderHighlights(false);
      await sleep(100);
      const el = document.querySelector('.director-editor');
      if (el) el.scrollIntoView({ block: 'start' });
    },
    recordConfirm: async data => {
      await ensureHighlights();
      resetOverlays();
      seedQueue(seedOf(data));
      if (state.hl.director) RecordingDirector.close();
      renderHighlights(false);
      state.env = state.env || {};
      state.env.capabilities = Object.assign({}, state.env.capabilities || {}, { recording: true, platform: 'win32' });
      hlRecordQueue();
    },
    recordProgress: async data => {
      const seed = seedOf(data);
      await ensureHighlights();
      resetOverlays();
      seedQueue(seed);
      if (state.hl.director) RecordingDirector.close();
      renderHighlights(false);
      const preview = seed.progressPreview || {};
      const step = typeof preview.step === 'string' ? preview.step : 'Recording clip 2 / 4';
      const progress = Number.isFinite(Number(preview.progress)) ? Number(preview.progress) : 0.42;
      renderRecording({ state: 'running', step, progress });
      for (const line of Array.isArray(preview.logs) ? preview.logs : []) renderRecording({ log: line });
    },
    settingsRecording: async data => {
      const seed = seedOf(data);
      await seedSettings(seed, false);
      scrollSettingsCard(seed.hlae?.dir);
    },
    settingsOutput: async data => {
      const seed = seedOf(data);
      await seedSettings(seed, false);
      scrollSettingsCard(seed.ffmpeg?.path);
    },
    settingsUpdateProgress: async data => {
      const seed = seedOf(data);
      await seedSettings(seed, true);
      scrollSettingsCard(seed.hlae?.dir);
    }
  };

  const WAITS = {
    highlightsLoaded: () =>
      state.hl && !state.hl.loading && Array.isArray(state.hl.items) && state.hl.items.length > 0 && !!document.querySelector('.hl-card'),
    queueSeeded: () =>
      state.hl &&
      state.hl.queue.size > 0 &&
      state.hl.queueOpen &&
      !!document.querySelector('.hl-queue-list[open]') &&
      document.querySelectorAll('.hl-queue-row').length === state.hl.queue.size,
    directorQueueReady: () =>
      state.hl &&
      state.hl.director &&
      state.hl.presetCatalog &&
      !state.hl.presetsLoading &&
      !!document.querySelector('.director-page') &&
      document.querySelectorAll('.director-queue-row').length > 0 &&
      document.querySelectorAll('.director-queue-row').length === state.hl.queue.size,
    directorPresetsReady: () => document.querySelectorAll('.director-preset-card').length > 0,
    directorEditorReady: () => !!document.querySelector('.director-editor') && !!document.querySelector('.director-camera-section'),
    recordConfirmReady: () => !document.getElementById('overlay').classList.contains('hidden') && !!document.querySelector('#overlay h2'),
    recordProgressReady: () =>
      !document.getElementById('overlay').classList.contains('hidden') && !!document.querySelector('#overlay .progress'),
    settingsRecordingReady: data =>
      state.view === 'settings' &&
      !!document.querySelector('#settingsDependenciesCard') &&
      document.querySelector('#settingsDependenciesCard').textContent.includes(String(seedOf(data).hlae?.dir ?? '')),
    settingsOutputReady: data =>
      state.view === 'settings' &&
      !!document.querySelector('#settingsDependenciesCard') &&
      document.querySelector('#settingsDependenciesCard').textContent.includes(String(seedOf(data).ffmpeg?.path ?? '')),
    settingsUpdateProgressReady: data =>
      state.view === 'settings' &&
      !!document.querySelector('#settingsDependenciesCard .dep-progress') &&
      document.querySelector('#settingsDependenciesCard').textContent.includes(String(seedOf(data).hlae?.dir ?? ''))
  };

  async function runShot(shot) {
    if (!shot || typeof shot !== 'object') throw new Error('Invalid shot');
    const actionKey = String(shot.action || '');
    const waitKey = String(shot.waitFor || '');
    if (!Object.hasOwn(ACTIONS, actionKey)) throw new Error(`Unknown shot action: ${actionKey}`);
    if (!Object.hasOwn(WAITS, waitKey)) throw new Error(`Unknown shot waitFor: ${waitKey}`);
    const data = shot.data && typeof shot.data === 'object' ? shot.data : {};
    await ACTIONS[actionKey](data);
    const requested = Number(shot.timeout);
    const timeout = Number.isFinite(requested) && requested > 0 ? requested : 30000;
    const until = Date.now() + timeout;
    while (Date.now() < until) {
      if (WAITS[waitKey](data)) return true;
      await sleep(250);
    }
    return false;
  }

  globalThis.RecordingShots = { actions: Object.keys(ACTIONS), waits: Object.keys(WAITS), runShot };
})();
