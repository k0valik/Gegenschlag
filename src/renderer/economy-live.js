/* global api, state, h, icon, ICONS, toast, spinner, guard, renderContent, $, EconomyShape, EconomyLiveSections, EconomyCapture, EconomyFoundation, EconomySessionSmooth, mapName */
'use strict';
// Top-level Economy live companion page. Renders live GSI/local state, explicit unknown/team/enemy
// cards, minimal manual overrides, projections/ledger/suggestions and the compact pop-out toggle.
// English-first UI; all data shaping lives in economy-shape.js and all process/fs access is in main.
const EconomyLive = (() => {
  const Shape = typeof EconomyShape !== 'undefined' ? EconomyShape : null;
  const Sections = typeof EconomyLiveSections !== 'undefined' ? EconomyLiveSections : null;
  const Capture = typeof EconomyCapture !== 'undefined' ? EconomyCapture : null;
  const Foundation = typeof EconomyFoundation !== 'undefined' ? EconomyFoundation : null;
  const SessionSmooth = typeof EconomySessionSmooth !== 'undefined' ? EconomySessionSmooth : null;
  const POLL_NOTE =
    'Windows exclusive fullscreen CS2 may cover the always-on-top companion; use borderless/windowed fullscreen or a second monitor.';

  let listenersAttached = false;
  let ensurePromise = null;
  let ui = null;
  let autoScheduler = null;

  function defaultState() {
    return {
      active: false,
      capture: Capture ? Capture.defaultState() : null,
      foundation: Foundation ? Foundation.defaultState() : null,
      sessionSmooth: SessionSmooth ? SessionSmooth.defaultState() : null,
      started: false,
      loading: false,
      busy: '',
      status: null,
      snapshot: null,
      shaped: null,
      plan: null,
      planState: { loading: false, error: '', featureMissing: false, updatedAt: 0 },
      auto: { paused: false, planKeyDone: '', foundationKeyDone: '' },
      sessions: [],
      sessionsLoaded: false,
      sessionsLoading: false,
      sessionsError: '',
      overrides: {},
      form: Shape ? Shape.emptyManualDraft('local') : {},
      openPanels: {},
      error: '',
      notice: '',
      lastWarning: null,
      lastWarningToast: null,
      popoutState: null,
      config: { port: '', observerMode: false },
      configTouched: false,
      replay: null,
      replayLoading: false,
      replayError: '',
      replaySessionId: '',
      lastUpdatedAt: 0,
      lastActivateAt: 0
    };
  }

  function store() {
    if (!state.economyLive) state.economyLive = defaultState();
    const st = state.economyLive;
    if (!st.form) st.form = Shape ? Shape.emptyManualDraft('local') : {};
    if (!st.openPanels || typeof st.openPanels !== 'object' || Array.isArray(st.openPanels)) st.openPanels = {};
    if (!st.config) st.config = { port: '', observerMode: false };
    if (!st.planState) st.planState = { loading: false, error: '', featureMissing: false, updatedAt: 0 };
    if (!st.auto) st.auto = { paused: false, planKeyDone: '', foundationKeyDone: '' };
    if (Capture) Capture.ensure(st);
    if (Foundation) Foundation.ensure(st);
    if (SessionSmooth) SessionSmooth.ensure(st);
    return st;
  }

  let captureController = null;
  let foundationController = null;
  let sessionSmoothController = null;
  function captureApi() {
    return typeof api !== 'undefined' ? api : null;
  }
  function captureCtx() {
    return (
      captureController ||
      (captureController = Capture
        ? Capture.createController({
            getState: () => store(),
            api: captureApi(),
            paint,
            toast: showToast
          })
        : null)
    );
  }
  function foundationCtx() {
    return (
      foundationController ||
      (foundationController = Foundation
        ? Foundation.createController({
            getState: () => store(),
            api: captureApi(),
            paint: rerenderIfCurrent,
            toast: showToast,
            onSnapshot: raw => {
              const st = store();
              shapeInto(st, raw);
            }
          })
        : null)
    );
  }

  function sessionSmoothCtx() {
    return (
      sessionSmoothController ||
      (sessionSmoothController = SessionSmooth
        ? SessionSmooth.createController({
            getState: () => store(),
            api: captureApi(),
            paint: rerenderIfCurrent,
            toast: showToast
          })
        : null)
    );
  }

  function showToast(message, kind = '') {
    if (typeof toast === 'function') toast(message, kind);
  }

  function warningToastKey(warning) {
    return `${warning?.code || ''}|${warning?.message || ''}`;
  }

  function showWarningToast(st, warning) {
    if (!warning?.message) return;
    const key = warningToastKey(warning);
    const now = Date.now();
    const prev = st.lastWarningToast;
    if (prev && prev.key === key && now - prev.at < 10000) return;
    st.lastWarningToast = { key, at: now };
    showToast(warning.message, 'error');
  }

  function hasActiveRound(st) {
    const round = Number(st?.shaped?.match?.round);
    return Number.isFinite(round) && round >= 1;
  }

  function rerenderIfCurrent() {
    if (typeof state === 'undefined' || state.view !== 'economy') return;
    paint();
  }

  function captureFocus(el) {
    if (typeof document === 'undefined' || !el || typeof el.contains !== 'function') return null;
    const active = document.activeElement;
    if (!active || !el.contains(active) || typeof active.getAttribute !== 'function') return null;
    const key = active.getAttribute('data-econ-focus');
    if (!key) return null;
    let selection = null;
    try {
      if (typeof active.selectionStart === 'number' && typeof active.selectionEnd === 'number') {
        selection = { start: active.selectionStart, end: active.selectionEnd };
      }
    } catch {}
    return { key, selection };
  }

  function restoreFocus(el, saved) {
    if (!saved || !el || typeof el.querySelectorAll !== 'function') return;
    const target = Array.from(el.querySelectorAll('[data-econ-focus]')).find(node => node.getAttribute('data-econ-focus') === saved.key);
    if (!target) return;
    try {
      target.focus({ preventScroll: true });
    } catch {}
    if (saved.selection && typeof target.setSelectionRange === 'function') {
      try {
        target.setSelectionRange(saved.selection.start, saved.selection.end);
      } catch {}
    }
  }

  function renderInto(el, node = view()) {
    const savedFocus = captureFocus(el);
    renderContent(el, 'economy-live', node);
    restoreFocus(el, savedFocus);
  }

  function paint() {
    if (typeof state === 'undefined' || state.view !== 'economy') return;
    if (typeof $ !== 'function' || typeof renderContent !== 'function') return;
    const el = $('#view-economy');
    if (!el) return;
    renderInto(el);
  }

  function shapeInto(st, snapshot) {
    st.snapshot = snapshot || null;
    st.shaped = Shape && snapshot ? Shape.shapeSnapshot(snapshot, { warnings: st.status?.warnings }) : null;
    if (Shape && snapshot && snapshot.overrides && typeof snapshot.overrides === 'object' && !Array.isArray(snapshot.overrides)) {
      const rawOverrides = snapshot.overrides;
      const summary =
        rawOverrides.summary && typeof rawOverrides.summary === 'object' && !Array.isArray(rawOverrides.summary)
          ? rawOverrides.summary
          : typeof rawOverrides.active === 'boolean'
            ? {}
            : rawOverrides;
      if (summary && typeof summary === 'object' && !Array.isArray(summary)) {
        const shapedOverrides = Shape.shapeOverrides(summary);
        st.overrides = shapedOverrides;
        if (!st.formDirty) {
          const target = st.form?.target || 'local';
          st.form = Shape.overridesToDraft(shapedOverrides, target);
        }
      }
    }
  }

  function syncConfigFromStatus(st) {
    const gsi = st.status?.gsi || {};
    const port = gsi.port;
    if (!st.configTouched && port !== undefined && port !== null) st.config.port = String(port);
    if (!st.config.port) st.config.port = String(port || 3791);
    if (!st.configTouched && typeof gsi.observerMode === 'boolean') st.config.observerMode = gsi.observerMode;
  }

  function plannerFeature(st) {
    const ef = st?.status?.economyFeatures;
    if (ef && typeof ef === 'object' && !Array.isArray(ef) && typeof ef.planner === 'boolean') return ef.planner;
    const list = Array.isArray(st?.status?.hello?.features) ? st.status.hello.features : [];
    return list.includes('economy-buy-planner');
  }

  function foundationFeatures(st) {
    const ef = st?.status?.economyFeatures;
    const list = Array.isArray(st?.status?.hello?.features) ? st.status.hello.features : [];
    const fromList = feature => list.includes(feature);
    if (ef && typeof ef === 'object' && !Array.isArray(ef)) {
      return {
        foundation: ef.foundation === true,
        forecast: ef.forecast === true,
        observations: ef.observations === true,
        adaptive: ef.adaptive === true,
        smooth: ef.smooth === true || ef.foundation === true,
        smoothing: ef.smoothing === true,
        planner: ef.planner === true
      };
    }
    const foundation = fromList('economy-foundation');
    return {
      foundation,
      forecast: fromList('economy-forecast'),
      observations: fromList('economy-observations'),
      adaptive: fromList('economy-adaptive'),
      smooth: foundation,
      smoothing: fromList('economy-smoothing'),
      planner: fromList('economy-buy-planner')
    };
  }

  function getAutoScheduler() {
    if (!autoScheduler && Shape?.createRefreshScheduler) {
      autoScheduler = Shape.createRefreshScheduler({ delayMs: 300, minIntervalMs: 600 });
    }
    return autoScheduler;
  }

  function resetAutoState(st) {
    if (st?.auto) {
      st.auto.planKeyDone = '';
      st.auto.foundationKeyDone = '';
    }
    autoScheduler?.reset?.();
  }

  function applyStatus(st, status) {
    if (!status || typeof status !== 'object') return;
    st.status = status;
    syncConfigFromStatus(st);
    const gsi = status.gsi || {};
    if (gsi.port !== undefined && !st.configTouched) st.config.port = String(gsi.port);
    if (st.snapshot) shapeInto(st, st.snapshot);
    captureCtx()?.syncFromStatus(status);
    if (Foundation) Foundation.syncFromStatus(st, status);
    if (!plannerFeature(st)) {
      st.planState.featureMissing = true;
      st.plan = null;
    } else if (st.planState.featureMissing && st.status?.phase === 'running') {
      st.planState.featureMissing = false;
    }
    const running = status.phase === 'running' || status.running === true;
    if (!running) resetAutoState(st);
  }

  function handleUpdate(payload) {
    if (!payload || typeof payload !== 'object') return;
    const st = store();
    st.lastUpdatedAt = Date.now();
    if (payload.status) applyStatus(st, payload.status);
    if (Object.prototype.hasOwnProperty.call(payload, 'snapshot')) shapeInto(st, payload.snapshot);
    if (payload.warning) st.lastWarning = payload.warning;
    if (payload.type === 'capture.status' && payload.capture) captureCtx()?.applyStatus(payload.capture);
    if (payload.type === 'capture.frame' && payload.frame) captureCtx()?.handleFrame(payload.frame);
    if ((payload.type === 'observation' && payload.observation) || payload.observation) {
      if (Foundation) Foundation.applyObservation(st, payload.observation || payload);
    }
    if (payload.type === 'warning' && payload.warning?.message) showWarningToast(st, payload.warning);
    scheduleAutoRefresh();
    rerenderIfCurrent();
  }

  function attachListeners() {
    if (listenersAttached) return;
    listenersAttached = true;
    try {
      if (typeof api?.onEconomyLiveUpdate === 'function') api.onEconomyLiveUpdate(handleUpdate);
      if (typeof api?.onEconomyLivePopoutState === 'function')
        api.onEconomyLivePopoutState(popoutState => {
          const st = store();
          st.popoutState = popoutState;
          rerenderIfCurrent();
        });
      if (typeof api?.onEconomyLiveCaptureStatus === 'function')
        api.onEconomyLiveCaptureStatus(status => {
          captureCtx()?.applyStatus(status);
          rerenderIfCurrent();
        });
      if (typeof api?.onEconomyLiveCaptureFrame === 'function')
        api.onEconomyLiveCaptureFrame(frame => {
          captureCtx()?.handleFrame(frame);
          rerenderIfCurrent();
        });
      if (typeof api?.onEconomyLiveObservation === 'function')
        api.onEconomyLiveObservation(observation => {
          const st = store();
          if (Foundation) Foundation.applyObservation(st, observation);
          rerenderIfCurrent();
        });
    } catch {}
  }

  function formatValue(value, formatter) {
    if (value === null || value === undefined || value === '') return 'Unknown';
    return formatter ? formatter(value) : String(value);
  }

  function refreshLive({ quiet = false } = {}) {
    const st = store();
    if (st.busy === 'refresh') return Promise.resolve();
    if (!quiet) st.busy = 'refresh';
    const tasks = [];
    if (typeof api?.economyLiveStatus === 'function') {
      tasks.push(
        api
          .economyLiveStatus()
          .then(status => {
            applyStatus(st, status);
            return status;
          })
          .catch(error => {
            if (!quiet) st.error = error.message || String(error);
          })
      );
    }
    if (typeof api?.economyLiveGetState === 'function') {
      tasks.push(
        api
          .economyLiveGetState({})
          .then(snapshot => shapeInto(st, snapshot))
          .catch(error => {
            if (!quiet) st.error = error.message || String(error);
          })
      );
    }
    if (typeof api?.economyLiveManualGet === 'function') {
      tasks.push(
        api
          .economyLiveManualGet({})
          .then(result => {
            const overrides = Shape?.shapeOverrides(result?.overrides ?? result?.snapshot?.overrides ?? {}) || {};
            st.overrides = overrides;
            if (result?.snapshot) shapeInto(st, result.snapshot);
            const target = st.form?.target || 'local';
            if (!st.formDirty) st.form = Shape?.overridesToDraft(overrides, target) || st.form;
          })
          .catch(() => {})
      );
    }
    if (typeof api?.economyLiveSessionList === 'function') {
      tasks.push(loadSessionsInto(st));
    }
    if (typeof api?.economyLivePopoutState === 'function') {
      tasks.push(
        api
          .economyLivePopoutState()
          .then(popoutState => {
            st.popoutState = popoutState;
          })
          .catch(() => {})
      );
    }
    if (typeof api?.economyLiveCaptureStatus === 'function') {
      tasks.push(captureCtx()?.refresh({ quiet: true }));
    }
    return Promise.all(tasks)
      .then(async () => {
        const current = store();
        if (
          Foundation &&
          (current.status?.phase === 'running' || current.status?.running) &&
          (typeof api?.economyLiveStrategy === 'function' || typeof api?.economyLiveVisionStatus === 'function')
        ) {
          await foundationCtx()?.refresh({ quiet: true });
        }
      })
      .finally(() => {
        if (!quiet) {
          st.busy = '';
          st.loading = false;
          st.lastUpdatedAt = Date.now();
          paint();
        }
      });
  }

  function loadSessionsInto(st) {
    st.sessionsLoading = true;
    st.sessionsError = '';
    return api
      .economyLiveSessionList()
      .then(result => {
        const list = Array.isArray(result?.sessions) ? result.sessions : Array.isArray(result) ? result : [];
        st.sessions = list;
        st.sessionsLoaded = true;
      })
      .catch(error => {
        st.sessionsError = error.message || String(error);
        st.sessionsLoaded = true;
      })
      .finally(() => {
        st.sessionsLoading = false;
      });
  }

  function ensureStarted() {
    if (ensurePromise) return ensurePromise;
    const st = store();
    st.loading = true;
    st.error = '';
    paint();
    ensurePromise = (async () => {
      try {
        if (typeof api?.economyLiveStatus === 'function') {
          const status = await api.economyLiveStatus();
          applyStatus(st, status);
        }
        if (typeof api?.economyLiveStart === 'function') {
          st.loading = true;
          paint();
          const started = await api.economyLiveStart();
          if (started && typeof started === 'object' && started.phase) applyStatus(st, started);
        }
        if (st.status?.phase === 'running' || st.status?.running) {
          if (typeof api?.economyLiveGetState === 'function') {
            const snapshot = await api.economyLiveGetState({}).catch(() => undefined);
            if (snapshot !== undefined) shapeInto(st, snapshot);
          }
          if (typeof api?.economyLiveManualGet === 'function') {
            const manual = await api.economyLiveManualGet({}).catch(() => null);
            if (manual) {
              const overrides = Shape?.shapeOverrides(manual.overrides ?? manual.snapshot?.overrides ?? {}) || {};
              st.overrides = overrides;
              if (manual.snapshot) shapeInto(st, manual.snapshot);
              st.form = Shape?.overridesToDraft(overrides, st.form?.target || 'local') || st.form;
            }
          }
          if (typeof api?.economyLiveSessionList === 'function') await loadSessionsInto(st);
          if (typeof api?.economyLiveCaptureStatus === 'function') await captureCtx()?.refresh({ quiet: true });
          if (Foundation && (typeof api?.economyLiveStrategy === 'function' || typeof api?.economyLiveVisionStatus === 'function')) {
            await foundationCtx()?.refresh({ quiet: true });
          }
        }
        if (typeof api?.economyLivePopoutState === 'function') {
          const popoutState = await api.economyLivePopoutState().catch(() => null);
          if (popoutState) st.popoutState = popoutState;
        }
        scheduleAutoRefresh();
      } catch (error) {
        st.error = error?.message || String(error);
      } finally {
        st.loading = false;
        st.lastUpdatedAt = Date.now();
        ensurePromise = null;
        paint();
      }
    })();
    return ensurePromise;
  }

  // ---------- Automatic live refresh (debounced, deduped by live-state signature) ----------
  function scheduleAutoRefresh() {
    const st = store();
    if (st.auto?.paused) return;
    if (!st.shaped || !hasActiveRound(st)) return;
    const status = st.status || {};
    if (!(status.phase === 'running' || status.running === true)) return;
    const features = foundationFeatures(st);
    const apiObj = captureApi() || {};
    const canPlan = features.planner === true && typeof apiObj.economyLivePlan === 'function';
    const canFoundation =
      ((features.foundation === true && typeof apiObj.economyLiveEstimate === 'function') ||
        (features.forecast === true && typeof apiObj.economyLiveForecast === 'function')) &&
      typeof Foundation !== 'undefined';
    if (!canPlan && !canFoundation && features.planner === true) return;
    if (!canPlan && !canFoundation) return;
    const baseKey = Shape?.liveSignature
      ? Shape.liveSignature(st.shaped, { overrides: st.overrides?.count ?? 0 })
      : JSON.stringify(st.shaped);
    const f = st.foundation || {};
    const foundationConfig = {
      subject: f.subject || 'both',
      horizon: f.horizon ?? 1,
      outcomeModel: f.outcomeModel || 'calibrated',
      expectedIntervalMode: f.expectedIntervalMode || 'quantile_mixture',
      useForecastIntervalCalibration: f.useForecastIntervalCalibration !== false
    };
    const scheduler = getAutoScheduler();
    if (!scheduler) return;
    scheduler.schedule(`${baseKey}|${JSON.stringify(foundationConfig)}|${canPlan ? 'p' : ''}${canFoundation ? 'f' : ''}`, () =>
      runAutoRefresh()
    );
  }

  async function runAutoRefresh() {
    const st = store();
    const status = st.status || {};
    if (st.auto?.paused) return;
    if (!(status.phase === 'running' || status.running === true)) return;
    if (!st.shaped || !hasActiveRound(st)) return;
    const features = foundationFeatures(st);
    const apiObj = captureApi() || {};
    const baseKey = Shape?.liveSignature
      ? Shape.liveSignature(st.shaped, { overrides: st.overrides?.count ?? 0 })
      : JSON.stringify(st.shaped);
    const f = st.foundation || {};
    const foundationKey = `${baseKey}|${JSON.stringify({
      subject: f.subject || 'both',
      horizon: f.horizon ?? 1,
      outcomeModel: f.outcomeModel || 'calibrated',
      expectedIntervalMode: f.expectedIntervalMode || 'quantile_mixture',
      useForecastIntervalCalibration: f.useForecastIntervalCalibration !== false
    })}`;
    const tasks = [];
    if (features.planner === true && typeof apiObj.economyLivePlan === 'function' && st.auto.planKeyDone !== baseKey) {
      st.auto.planKeyDone = baseKey;
      st.planState.loading = true;
      tasks.push(
        Promise.resolve()
          .then(() => apiObj.economyLivePlan())
          .then(raw => {
            const current = store();
            current.plan = raw && Shape?.shapePlan ? Shape.shapePlan(raw) : null;
            current.planState.error = '';
            current.planState.featureMissing = false;
            current.planState.updatedAt = Date.now();
          })
          .catch(error => {
            const current = store();
            const code = error?.code || '';
            if (code === 'ECONOMY_PLANNER_UNSUPPORTED' || code === 'UNKNOWN_METHOD') current.planState.featureMissing = true;
            else current.planState.error = error?.message || String(error);
          })
          .finally(() => {
            const current = store();
            current.planState.loading = false;
          })
      );
    } else if (features.planner !== true && !st.planState.featureMissing) {
      st.planState.featureMissing = true;
    }
    const canFoundation =
      ((features.foundation === true && typeof apiObj.economyLiveEstimate === 'function') ||
        (features.forecast === true && typeof apiObj.economyLiveForecast === 'function')) &&
      typeof Foundation !== 'undefined';
    if (canFoundation && st.auto.foundationKeyDone !== foundationKey) {
      st.auto.foundationKeyDone = foundationKey;
      const controller = foundationCtx();
      if (controller && typeof controller.autoRefresh === 'function') {
        tasks.push(
          Promise.resolve()
            .then(() => controller.autoRefresh({ quiet: true }))
            .catch(() => {})
        );
      }
    }
    if (tasks.length) await Promise.all(tasks);
    rerenderIfCurrent();
    return st;
  }

  function activate() {
    attachListeners();
    const st = store();
    st.active = true;
    const now = Date.now();
    if (!st.started) {
      st.started = true;
      st.lastActivateAt = now;
      ensureStarted();
      return;
    }
    if (now - (st.lastActivateAt || 0) > 500 && !st.loading && !st.busy) {
      st.lastActivateAt = now;
      refreshLive({ quiet: true }).then(() => scheduleAutoRefresh());
    }
  }

  // ---------- View composition ----------
  function view() {
    const st = store();
    return ui ? ui.view(st) : null;
  }

  // ---------- Actions ----------
  function retryStart() {
    const st = store();
    if (st.busy) return;
    st.busy = 'start';
    st.error = '';
    ensurePromise = null;
    resetAutoState(st);
    paint();
    Promise.resolve(api?.economyLiveStart?.())
      .then(status => {
        applyStatus(st, status);
        return refreshLive({ quiet: true });
      })
      .catch(error => {
        st.error = error?.message || String(error);
      })
      .finally(() => {
        st.busy = '';
        st.loading = false;
        paint();
      });
  }

  function configureGsi(overrides = null) {
    const st = store();
    if (st.busy) return;
    const port = overrides && overrides.port === undefined ? undefined : Number(st.config.port || 3791);
    const input = overrides || {
      port: Number.isInteger(port) ? port : undefined,
      observerMode: !!st.config.observerMode
    };
    if (!overrides && (!Number.isInteger(input.port) || input.port < 1 || input.port > 65535)) {
      st.error = 'GSI port must be an integer between 1 and 65535.';
      paint();
      return;
    }
    st.busy = 'configure';
    st.error = '';
    paint();
    Promise.resolve(api?.economyLiveConfigureGsi?.(input))
      .then(result => {
        if (result && typeof result === 'object') {
          if (result.port !== undefined) {
            st.config.port = String(result.port);
            st.status = { ...st.status, gsi: result };
          }
          st.notice = result.requiresCs2Restart
            ? 'GSI config written. Restart CS2 to load the new GSI config.'
            : 'GSI config is up to date.';
          showToast(st.notice, 'ok');
        }
        return Promise.resolve(api?.economyLiveStatus?.()).then(status => {
          if (status) applyStatus(st, status);
        });
      })
      .catch(error => {
        st.error = error?.message || String(error);
        showToast(st.error, 'error');
      })
      .finally(() => {
        st.busy = '';
        paint();
      });
  }

  function applyManual() {
    const st = store();
    if (st.busy) return;
    const overrides = Shape.draftToOverrides(st.form, st.overrides);
    st.busy = 'manual';
    st.error = '';
    paint();
    Promise.resolve(api?.economyLiveManualSet?.({ overrides }))
      .then(result => {
        st.overrides = Shape.shapeOverrides(result?.overrides ?? overrides);
        if (result?.snapshot) shapeInto(st, result.snapshot);
        st.formDirty = false;
        st.form = Shape.overridesToDraft(st.overrides, st.form?.target || 'local');
        st.notice = 'Manual overrides applied.';
        showToast(st.notice, 'ok');
        return Promise.resolve(api?.economyLiveGetState?.({})).then(snapshot => {
          if (snapshot) shapeInto(st, snapshot);
          scheduleAutoRefresh();
        });
      })
      .catch(error => {
        st.error = error?.message || String(error);
        showToast(st.error, 'error');
      })
      .finally(() => {
        st.busy = '';
        paint();
      });
  }

  function resetManual() {
    const st = store();
    if (st.busy) return;
    st.busy = 'manual';
    st.error = '';
    paint();
    Promise.resolve(api?.economyLiveManualClear?.({}))
      .then(result => {
        st.overrides = Shape.shapeOverrides(result?.overrides ?? {});
        if (result?.snapshot) shapeInto(st, result.snapshot);
        st.formDirty = false;
        st.form = Shape.overridesToDraft(st.overrides, st.form?.target || 'local');
        st.notice = 'Manual overrides cleared.';
        showToast(st.notice, 'ok');
        return Promise.resolve(api?.economyLiveGetState?.({})).then(snapshot => {
          if (snapshot) shapeInto(st, snapshot);
          scheduleAutoRefresh();
        });
      })
      .catch(error => {
        st.error = error?.message || String(error);
        showToast(st.error, 'error');
      })
      .finally(() => {
        st.busy = '';
        paint();
      });
  }

  function uninstallGsi() {
    const st = store();
    if (st.busy) return;
    if (typeof api?.economyLiveUninstallGsi !== 'function') {
      st.error = 'GSI uninstall is not available in this build.';
      paint();
      return;
    }
    st.busy = 'uninstall';
    st.error = '';
    paint();
    Promise.resolve(api.economyLiveUninstallGsi())
      .then(result => {
        if (result && typeof result === 'object') {
          st.status = { ...st.status, gsi: result };
          st.notice = result.removed
            ? 'GSI config removed. Restart CS2 to apply the removal (only gamestate_integration_Gegenschlag.cfg was removed).'
            : 'No Gegenschlag GSI config was installed.';
          showToast(st.notice, 'ok');
        }
        return Promise.resolve(api?.economyLiveStatus?.()).then(status => {
          if (status) applyStatus(st, status);
        });
      })
      .catch(error => {
        st.error = error?.message || String(error);
        showToast(st.error, 'error');
      })
      .finally(() => {
        st.busy = '';
        paint();
      });
  }

  function openReplay(sessionId) {
    const st = store();
    const id = String(sessionId || '').trim();
    if (!id || st.replayLoading) return;
    if (typeof api?.economyLiveSessionReplay !== 'function') {
      st.replayError = 'Session replay is not available in this build.';
      st.replaySessionId = id;
      paint();
      return;
    }
    st.replayLoading = true;
    st.replayError = '';
    st.replaySessionId = id;
    paint();
    Promise.resolve(api.economyLiveSessionReplay({ sessionId: id }))
      .then(result => {
        st.replay = Shape?.shapeReplay ? Shape.shapeReplay(result) : result || null;
      })
      .catch(error => {
        st.replay = null;
        st.replayError = error?.message || String(error);
      })
      .finally(() => {
        st.replayLoading = false;
        paint();
      });
  }

  function closeReplay() {
    const st = store();
    st.replay = null;
    st.replayError = '';
    st.replaySessionId = '';
    paint();
  }

  function openMemberEditor(target, playerKey) {
    const st = store();
    const overrides = Shape?.shapeOverrides(st.overrides) || {};
    const nextTarget = target === 'enemyPlayer' ? 'enemyPlayer' : 'teammate';
    st.form = Shape?.overridesToDraft(overrides, nextTarget, playerKey) || { ...defaultState().form, target: nextTarget, playerKey };
    st.form.playerKey = String(playerKey || '');
    st.formDirty = false;
    paint();
  }

  function togglePopout() {
    const st = store();
    if (st.busy === 'popout') return;
    st.busy = 'popout';
    Promise.resolve(api?.economyLivePopout?.('toggle'))
      .then(result => {
        if (result && typeof result === 'object') st.popoutState = result;
      })
      .catch(error => {
        st.error = error?.message || String(error);
        showToast(st.error, 'error');
      })
      .finally(() => {
        st.busy = '';
        paint();
      });
  }

  function displayMap(map) {
    if (typeof mapName === 'function') {
      try {
        return mapName(map);
      } catch {}
    }
    return String(map || 'Unknown')
      .replace(/^(de|cs|ar)_/, '')
      .replace(/^\w/, c => c.toUpperCase());
  }

  ui = Sections
    ? Sections.create({
        store,
        paint,
        configureGsi,
        applyManual,
        resetManual,
        togglePopout,
        retryStart,
        refreshLive,
        loadSessions: () => loadSessionsInto(store()).then(() => paint()),
        displayMap,
        uninstallGsi,
        openReplay,
        closeReplay,
        openMemberEditor,
        openDependencies: feature => globalThis.DependencyPreflight?.open?.(feature),
        capture: captureCtx(),
        foundation: foundationCtx(),
        sessionSmooth: sessionSmoothCtx()
      })
    : null;

  function render() {
    if (typeof state === 'undefined' || state.view === 'economy') activate();
    const node = view();
    if (typeof $ === 'function' && typeof renderContent === 'function') {
      const el = $('#view-economy');
      if (el) renderInto(el, node);
    }
    return node;
  }

  return {
    activate,
    handleUpdate,
    refreshLive,
    configureGsi,
    applyManual,
    resetManual,
    togglePopout,
    retryStart,
    uninstallGsi,
    openReplay,
    closeReplay,
    openMemberEditor,
    captureRefresh: (opts = {}) => captureCtx()?.refresh(opts),
    captureRefreshFrames: (quiet = false) => captureCtx()?.refreshFrames(quiet),
    capturePreflight: () => captureCtx()?.runPreflight(),
    captureApplyConfig: () => captureCtx()?.applyConfig(),
    captureSetAutoStart: enabled => captureCtx()?.setAutoStart(enabled),
    captureSelectFrame: frameId => captureCtx()?.selectFrame(frameId),
    captureRequestAction: action => captureCtx()?.requestAction(action),
    captureConfirmAction: () => captureCtx()?.confirmAction(),
    captureCancelAction: () => captureCtx()?.cancelAction(),
    foundationRefresh: (opts = {}) => foundationCtx()?.refresh(opts),
    foundationEstimate: () => foundationCtx()?.estimate(),
    foundationForecast: () => foundationCtx()?.forecast(),
    autoRefresh: () => runAutoRefresh(),
    scheduleAutoRefresh,
    foundationObserveSample: kind => foundationCtx()?.observeSample(kind),
    foundationObservePayloadFromJson: () => foundationCtx()?.observePayloadFromJson(),
    foundationSmoothSample: () => foundationCtx()?.smoothSample(),
    foundationSmoothFromJson: () => foundationCtx()?.smoothFromJson(),
    sessionSmoothRun: () => sessionSmoothCtx()?.run(),
    sessionSmoothReset: () => sessionSmoothCtx()?.reset(),
    sessionSmoothSetSession: sessionId => sessionSmoothCtx()?.setSession(sessionId),
    sessionSmoothBuildRequest: () => sessionSmoothCtx()?.buildRequest(store()),
    view,
    render,
    shapeSnapshot: Shape ? Shape.shapeSnapshot : null,
    formatValue,
    POLL_NOTE
  };
})();

function renderEconomyLive() {
  return EconomyLive.render();
}

if (typeof globalThis !== 'undefined') {
  globalThis.EconomyLive = EconomyLive;
  globalThis.renderEconomyLive = renderEconomyLive;
}
if (typeof module !== 'undefined' && module.exports) module.exports = EconomyLive;
