/* global economyApi, EconomyShape, document, globalThis, module, I18n, trText */
'use strict';
// Compact always-on-top Economy companion renderer. Shares EconomyShape.buildCompanionView with the
// main Economy page and talks only through the restricted economyApi preload. Pin/close actions go
// through main IPC; closing this window never stops the sidecar or live companion state. Developer
// tooling stays on the main Economy page; the pop-out is a tiny always-visible info-giver.
const EconomyPopoutUI = (() => {
  const Shape = typeof EconomyShape !== 'undefined' ? EconomyShape : null;
  const CAVEAT =
    'CS2 exclusive fullscreen on Windows may cover this always-on-top window. Use borderless/windowed fullscreen or a second monitor.';
  const T = text => (typeof trText === 'function' ? trText(text) : text);
  let listenersAttached = false;
  let refreshPromise = null;
  let i18nReady = false;
  let autoScheduler = null;
  const state = {
    status: null,
    snapshot: null,
    shaped: null,
    popoutState: null,
    plan: null,
    planState: { loading: false, error: '', featureMissing: false, updatedAt: 0 },
    estimateResult: null,
    forecastResult: null,
    captureStatus: null,
    auto: { planKeyDone: '', foundationKeyDone: '' },
    error: '',
    loading: true,
    busy: ''
  };

  function el(tag, attrs = {}, ...children) {
    const node = document.createElement(tag);
    for (const [key, value] of Object.entries(attrs || {})) {
      if (value === undefined || value === null || value === false) continue;
      if (key === 'class') node.className = value;
      else if (key.startsWith('on') && typeof value === 'function') node.addEventListener(key.slice(2).toLowerCase(), value);
      else if (key === 'disabled') node.disabled = !!value;
      else if (key === 'checked') node.checked = !!value;
      else if (key === 'value') node.value = value;
      else if (key === 'title' || key === 'aria-label' || key === 'alt' || key === 'placeholder') {
        node.setAttribute(key, typeof value === 'string' ? T(value) : value === true ? '' : String(value));
      } else node.setAttribute(key, value === true ? '' : String(value));
    }
    for (const child of children.flat(Infinity)) {
      if (child === null || child === undefined || child === false) continue;
      node.append(child && child.nodeType ? child : document.createTextNode(typeof child === 'string' ? T(child) : String(child)));
    }
    return node;
  }

  async function initI18n() {
    if (i18nReady) return;
    i18nReady = true;
    try {
      if (typeof I18n === 'undefined' || typeof economyApi?.getI18n !== 'function') return;
      const info = await economyApi.getI18n();
      if (!info || !info.catalog) return;
      const lang = I18n.resolveLanguage(info.forcedLanguage || info.language || '', info.systemLocale);
      I18n.init(info.catalog, { language: lang, locale: info.systemLocale });
      render();
    } catch {}
  }

  function featuresFromStatus(status) {
    const ef = status?.economyFeatures;
    const list = Array.isArray(status?.hello?.features) ? status.hello.features : [];
    const fromList = feature => list.includes(feature);
    if (ef && typeof ef === 'object' && !Array.isArray(ef)) {
      return {
        planner: ef.planner === true,
        foundation: ef.foundation === true,
        forecast: ef.forecast === true
      };
    }
    return {
      planner: fromList('economy-buy-planner'),
      foundation: fromList('economy-foundation'),
      forecast: fromList('economy-forecast')
    };
  }

  function isRunning() {
    return state.status?.phase === 'running' || state.status?.running === true;
  }

  function applyStatus(status) {
    if (!status || typeof status !== 'object') return;
    state.status = status;
    if (status.capture && typeof status.capture === 'object') state.captureStatus = status.capture;
    if (status.captureSupported === false) state.captureStatus = null;
    if (!featuresFromStatus(status).planner) {
      state.planState.featureMissing = true;
      state.plan = null;
    } else if (isRunning()) state.planState.featureMissing = false;
    if (!isRunning()) {
      state.auto.planKeyDone = '';
      state.auto.foundationKeyDone = '';
      autoScheduler?.reset?.();
    }
  }

  function applySnapshot(snapshot) {
    state.snapshot = snapshot || null;
    state.shaped = Shape?.shapeSnapshot && snapshot ? Shape.shapeSnapshot(snapshot, { warnings: state.status?.warnings }) : null;
    if (!isRunning() && state.auto) {
      state.auto.planKeyDone = '';
      state.auto.foundationKeyDone = '';
    }
  }

  function getAutoScheduler() {
    if (!autoScheduler && Shape?.createRefreshScheduler) {
      autoScheduler = Shape.createRefreshScheduler({ delayMs: 300, minIntervalMs: 600 });
    }
    return autoScheduler;
  }

  function liveBaseKey() {
    if (!state.shaped) return '';
    if (Shape?.liveSignature) return Shape.liveSignature(state.shaped, { overrides: state.shaped.overrides?.count ?? 0 });
    return JSON.stringify(state.shaped);
  }

  function scheduleAutoRefresh() {
    if (!state.shaped || !isRunning()) return;
    const features = featuresFromStatus(state.status);
    const canPlan = features.planner && typeof economyApi?.plan === 'function';
    const canFoundation =
      ((features.foundation && typeof economyApi?.estimate === 'function') ||
        (features.forecast && typeof economyApi?.forecast === 'function')) &&
      typeof Shape?.shapeEstimateResult === 'function';
    if (!canPlan && !canFoundation) return;
    const scheduler = getAutoScheduler();
    if (!scheduler) return;
    scheduler.schedule(`${liveBaseKey()}|${canPlan ? 'p' : ''}${canFoundation ? 'f' : ''}`, () => runAutoRefresh());
  }

  async function runAutoRefresh() {
    if (!state.shaped || !isRunning()) return;
    const features = featuresFromStatus(state.status);
    const baseKey = liveBaseKey();
    const tasks = [];
    if (features.planner && typeof economyApi?.plan === 'function' && state.auto.planKeyDone !== baseKey) {
      state.auto.planKeyDone = baseKey;
      state.planState.loading = true;
      tasks.push(
        Promise.resolve()
          .then(() => economyApi.plan())
          .then(raw => {
            state.plan = raw && Shape?.shapePlan ? Shape.shapePlan(raw) : null;
            state.planState.error = '';
            state.planState.featureMissing = false;
            state.planState.updatedAt = Date.now();
          })
          .catch(error => {
            const code = error?.code || '';
            if (code === 'ECONOMY_PLANNER_UNSUPPORTED' || code === 'UNKNOWN_METHOD') state.planState.featureMissing = true;
            else state.planState.error = error?.message || String(error);
          })
          .finally(() => {
            state.planState.loading = false;
          })
      );
    } else if (!features.planner) {
      state.planState.featureMissing = true;
    }
    if (
      ((features.foundation && typeof economyApi?.estimate === 'function') ||
        (features.forecast && typeof economyApi?.forecast === 'function')) &&
      state.auto.foundationKeyDone !== baseKey
    ) {
      state.auto.foundationKeyDone = baseKey;
      if (features.foundation && typeof economyApi?.estimate === 'function') {
        tasks.push(
          Promise.resolve()
            .then(() => economyApi.estimate({ subjects: ['ownTeam', 'enemyTeam'] }))
            .then(raw => {
              state.estimateResult = raw && Shape?.shapeEstimateResult ? Shape.shapeEstimateResult(raw) : raw || null;
            })
            .catch(() => {})
        );
      }
      if (features.forecast && typeof economyApi?.forecast === 'function') {
        tasks.push(
          Promise.resolve()
            .then(() =>
              economyApi.forecast({
                subjects: ['ownTeam', 'enemyTeam'],
                options: {
                  horizon: 1,
                  includeNextBuy: true,
                  futureOutcomeModel: 'calibrated',
                  expectedIntervalMode: 'quantile_mixture',
                  useForecastIntervalCalibration: true
                }
              })
            )
            .then(raw => {
              state.forecastResult = raw && Shape?.shapeForecastResult ? Shape.shapeForecastResult(raw) : raw || null;
            })
            .catch(() => {})
        );
      }
    }
    if (tasks.length) await Promise.all(tasks);
    render();
  }

  function handleUpdate(payload) {
    if (!payload || typeof payload !== 'object') return;
    if (payload.status) applyStatus(payload.status);
    if (Object.prototype.hasOwnProperty.call(payload, 'snapshot')) applySnapshot(payload.snapshot);
    if (payload.type === 'capture.status' && payload.capture) state.captureStatus = payload.capture;
    scheduleAutoRefresh();
    render();
  }

  function attachListeners() {
    if (listenersAttached) return;
    listenersAttached = true;
    try {
      economyApi?.onUpdate?.(handleUpdate);
      economyApi?.onPopoutState?.(next => {
        state.popoutState = next;
        render();
      });
      economyApi?.onCaptureStatus?.(status => {
        state.captureStatus = status;
        render();
      });
      economyApi?.onCaptureFrame?.(() => {});
    } catch {}
  }

  function refresh() {
    if (refreshPromise) return refreshPromise;
    state.loading = true;
    state.error = '';
    render();
    refreshPromise = (async () => {
      try {
        await initI18n();
        if (typeof economyApi?.popoutState === 'function') state.popoutState = await economyApi.popoutState();
        if (typeof economyApi?.status === 'function') applyStatus(await economyApi.status());
        if (typeof economyApi?.start === 'function') {
          const started = await economyApi.start();
          if (started && typeof started === 'object') applyStatus(started);
        }
        if (isRunning()) {
          if (typeof economyApi?.getState === 'function') {
            const snapshot = await economyApi.getState({});
            if (snapshot !== undefined) applySnapshot(snapshot);
          }
          if (typeof economyApi?.captureStatus === 'function' && state.status?.captureSupported !== false) {
            try {
              const capture = await economyApi.captureStatus();
              if (capture && typeof capture === 'object') state.captureStatus = capture;
            } catch {}
          }
          await runAutoRefresh();
        }
      } catch (error) {
        state.error = error?.message || String(error);
      } finally {
        state.loading = false;
        refreshPromise = null;
        render();
      }
    })();
    return refreshPromise;
  }

  function togglePin() {
    if (state.busy === 'pin') return;
    state.busy = 'pin';
    const next = !(state.popoutState?.alwaysOnTop !== false);
    Promise.resolve(economyApi?.popout?.({ action: 'setAlwaysOnTop', alwaysOnTop: next }))
      .then(result => {
        if (result && typeof result === 'object') state.popoutState = result;
      })
      .catch(error => {
        state.error = error?.message || String(error);
      })
      .finally(() => {
        state.busy = '';
        render();
      });
  }

  function closePopout() {
    Promise.resolve(economyApi?.popout?.('close')).catch(() => {});
  }

  function companionModel() {
    if (!Shape?.buildCompanionView) {
      return {
        statusPills: [],
        match: null,
        enemy: { label: 'Enemy buy unknown', detail: '', caveats: [], known: false },
        own: { label: 'Waiting for live state', advice: '', reasons: [], caveats: [], donations: [] },
        projections: { scenarioCards: [] },
        estimates: { items: [], source: 'none' },
        forecast: { item: null },
        unified: { available: false, teams: [], round: null },
        forecastScoreboard: { available: false, source: 'none', teams: [], round: null, horizon: 1 },
        context: { notes: [] },
        state: { state: 'loading', title: 'Connecting…', detail: '' }
      };
    }
    return Shape.buildCompanionView({
      shaped: state.shaped,
      plan: state.plan,
      planState: state.planState,
      status: state.status,
      captureStatus: state.captureStatus,
      foundation: { estimateResult: state.estimateResult, forecastResult: state.forecastResult }
    });
  }

  function renderHeader() {
    const pinned = state.popoutState?.alwaysOnTop !== false;
    return el(
      'header',
      { class: 'pop-head' },
      el('h1', {}, 'Economy'),
      el('span', { class: 'spacer' }),
      el(
        'button',
        {
          class: `pop-btn${pinned ? ' pinned' : ''}`,
          type: 'button',
          title: pinned ? 'Always on top: on (click to unpin)' : 'Always on top: off (click to pin)',
          'aria-pressed': String(pinned),
          disabled: state.busy === 'pin',
          onclick: togglePin
        },
        pinned ? 'Pinned' : 'Pin'
      ),
      el('button', { class: 'pop-btn', type: 'button', title: 'Close companion (sidecar keeps running)', onclick: closePopout }, '✕')
    );
  }

  function renderStatusBar(view) {
    if (!view.statusPills?.length) return null;
    return el(
      'div',
      { class: 'pop-statusbar', role: 'status', 'aria-label': 'Live companion status' },
      ...view.statusPills.map(pill =>
        el(
          'span',
          { class: `pop-pill tone-${pill.tone}`, title: pill.detail || pill.label },
          el('span', { class: 'pop-pill-dot', 'aria-hidden': 'true' }),
          pill.label
        )
      )
    );
  }

  function metaChips(items) {
    const clean = (items || []).filter(Boolean);
    if (!clean.length) return null;
    return el('div', { class: 'pop-chips' }, ...clean.map(item => el('span', { class: 'pop-chip' }, item)));
  }

  function renderDecisionCard(kind, card) {
    if (kind === 'enemy') {
      return el(
        'section',
        { class: `pop-decision tone-${card.tone}`, 'data-econ-popout-decision': 'enemy' },
        el('div', { class: 'pop-decision-head' }, el('span', { class: 'pop-kicker' }, 'Enemy potential buy')),
        el('div', { class: 'pop-decision-label' }, card.label),
        el('div', { class: 'pop-decision-detail' }, card.detail),
        metaChips([
          card.moneyText ? `Money ${card.moneyText}` : '',
          card.equipmentText ? `Gear ${card.equipmentText}` : '',
          card.buyTag ? `Tag ${card.buyTag.replace(/_/g, ' ')}` : '',
          card.known ? `${card.basisLabel} · ${card.confidenceLabel}` : ''
        ]),
        card.caveats?.length ? el('div', { class: 'pop-note' }, card.caveats[0]) : null
      );
    }
    return el(
      'section',
      { class: `pop-decision tone-${card.tone}`, 'data-econ-popout-decision': 'own' },
      el(
        'div',
        { class: 'pop-decision-head' },
        el('span', { class: 'pop-kicker' }, 'Your recommended buy'),
        el('span', { class: `pop-conf conf-${card.confidence}` }, card.confidenceLabel)
      ),
      el('div', { class: 'pop-decision-label' }, card.label),
      card.advice ? el('div', { class: 'pop-decision-detail' }, card.advice) : null,
      metaChips([
        card.available ? `${card.sourceLabel || 'Companion'} · ${card.confidenceLabel}` : '',
        card.spendText ? `Spend ${card.spendText}` : '',
        card.cashLeftText ? `Cash left ${card.cashLeftText}` : '',
        card.coverage?.partial ? `${card.coverage.knownPlayers}/${card.coverage.teamSize} players known` : ''
      ]),
      card.coverageNote ? el('div', { class: 'pop-note' }, card.coverageNote) : null,
      card.reasons?.length ? el('ul', { class: 'pop-reasons' }, ...card.reasons.slice(0, 2).map(reason => el('li', {}, reason))) : null,
      card.caveats?.length && !card.coverageNote ? el('div', { class: 'pop-note' }, card.caveats[0]) : null,
      card.error ? el('div', { class: 'pop-warn' }, card.error) : null
    );
  }

  function renderUnifiedScoreboard(unified) {
    if (!unified?.available || !unified.teams?.length) return null;
    return el(
      'section',
      { class: 'pop-card pop-unified', 'data-econ-popout-decision': 'unified' },
      el('h2', {}, 'Estimated scoreboard', el('span', { class: 'pop-chip' }, 'Bands')),
      ...unified.teams.map(team => {
        const rows = (team.players || []).map(player =>
          el(
            'div',
            { class: `pop-unified-row${player.identified ? '' : ' is-unresolved'}` },
            el('b', {}, player.label),
            el(
              'span',
              {},
              `${player.money?.hasRange ? player.money.rangeText : player.money?.valueText || 'Unknown'} cash · ${
                player.equip?.hasRange ? player.equip.rangeText : player.equip?.valueText || 'Unknown'
              } gear`
            ),
            el('span', { class: `pop-chip tone-${player.tone}` }, player.readiness),
            el(
              'span',
              { class: 'pop-note' },
              `${player.confidenceLabel}${player.identified ? '' : ` · ${player.identityLabel || 'Provisional identity'}`}`
            )
          )
        );
        return el(
          'div',
          { class: 'pop-unified-team' },
          el(
            'div',
            { class: 'pop-unified-head' },
            el('b', {}, team.relation),
            el('span', { class: `pop-chip tone-${team.tone}` }, team.readiness),
            el('span', { class: 'pop-chip' }, `${team.knownPlayers}/${team.rosterSize || team.knownPlayers + team.unknownSlots} known`)
          ),
          ...rows,
          team.unknownSlots > 0
            ? el(
                'div',
                { class: 'pop-unified-row is-unknown-slot' },
                el('b', {}, `Unknown slots (${team.unknownSlots})`),
                el('span', {}, 'Unknown band')
              )
            : null
        );
      })
    );
  }

  function renderForecastScoreboard(scoreboard) {
    if (!scoreboard?.available || !scoreboard.teams?.length) return null;
    const horizon = Number(scoreboard.horizon) > 1 ? Math.round(Number(scoreboard.horizon)) : 1;
    const roundLabel =
      scoreboard.round !== null && scoreboard.round !== undefined
        ? horizon > 1
          ? `R${scoreboard.round} · H${horizon}`
          : `R${scoreboard.round}`
        : horizon > 1
          ? `H${horizon}`
          : 'Next round';
    return el(
      'section',
      {
        class: 'pop-card pop-unified pop-forecast-scoreboard',
        'data-econ-popout-decision': 'forecast-scoreboard'
      },
      el('h2', {}, 'Projected scoreboard', el('span', { class: 'pop-chip' }, roundLabel)),
      ...scoreboard.teams.map(team => {
        const rows = (team.players || []).map(player =>
          el(
            'div',
            { class: `pop-unified-row${player.identified ? '' : ' is-unresolved'}` },
            el('b', {}, player.label),
            el(
              'span',
              {},
              `${player.money?.hasRange ? player.money.rangeText : player.money?.valueText || 'Unknown'} next cash · ${
                player.equip?.hasRange ? player.equip.rangeText : player.equip?.valueText || 'Unknown'
              } next gear`
            ),
            el(
              'span',
              { class: `pop-chip tone-${player.tone}` },
              player.readiness +
                (player.tag?.percent !== null && player.tag?.percent !== undefined ? ` ${Math.round(player.tag.percent)}%` : '')
            ),
            el(
              'span',
              { class: 'pop-note' },
              `${player.confidenceLabel}${player.identified ? '' : ` · ${player.identityLabel || 'Provisional identity'}`}`
            )
          )
        );
        return el(
          'div',
          { class: 'pop-unified-team' },
          el(
            'div',
            { class: 'pop-unified-head' },
            el('b', {}, team.relation),
            el('span', { class: `pop-chip tone-${team.tone}` }, team.readiness),
            el('span', { class: 'pop-chip' }, `${team.knownPlayers}/${team.rosterSize || team.knownPlayers + team.unknownSlots} known`),
            team.winProbabilityText ? el('span', { class: 'pop-chip' }, team.winProbabilityText) : null
          ),
          ...rows,
          team.unknownSlots > 0
            ? el(
                'div',
                { class: 'pop-unified-row is-unknown-slot' },
                el('b', {}, `Unknown slots (${team.unknownSlots})`),
                el('span', {}, 'Included in team total')
              )
            : null
        );
      })
    );
  }

  function renderCompanionBody(view) {
    if (view.state.state !== 'ready' || !view.match) {
      return [
        el(
          'section',
          { class: 'pop-card pop-empty-card' },
          el('b', {}, view.state.title || 'Waiting for live state'),
          el('div', { class: 'pop-note' }, view.state.detail || ''),
          view.state.state === 'error' ? el('button', { class: 'pop-btn', type: 'button', onclick: () => refresh() }, 'Retry') : null
        )
      ];
    }
    const children = [];
    children.push(
      el(
        'div',
        { class: 'pop-match' },
        el('div', { class: 'pop-match-item' }, el('span', {}, 'Map'), el('b', {}, view.match.mapLabel || 'Unknown')),
        el('div', { class: 'pop-match-item' }, el('span', {}, 'Score'), el('b', {}, view.match.scoreText)),
        el('div', { class: 'pop-match-item' }, el('span', {}, 'Side'), el('b', {}, view.match.side || 'Unknown')),
        el('div', { class: 'pop-match-item' }, el('span', {}, 'Round'), el('b', {}, view.match.round ?? 'Unknown')),
        el('div', { class: 'pop-match-item' }, el('span', {}, 'Phase'), el('b', {}, view.match.phase || 'unknown')),
        view.match.lossStreak !== null && view.match.lossStreak !== undefined
          ? el('div', { class: 'pop-match-item' }, el('span', {}, 'Loss streak'), el('b', {}, view.match.lossStreak))
          : null
      )
    );
    children.push(renderDecisionCard('enemy', view.enemy));
    children.push(renderDecisionCard('own', view.own));
    const unifiedNode = renderUnifiedScoreboard(view.unified);
    if (unifiedNode) children.push(unifiedNode);
    const forecastScoreboardNode = renderForecastScoreboard(view.forecastScoreboard);
    if (forecastScoreboardNode) children.push(forecastScoreboardNode);
    if (view.own.donations?.length || view.own.secondDropNote) {
      children.push(
        el(
          'section',
          { class: 'pop-card pop-drops', 'data-econ-popout-decision': 'drops' },
          el('h2', {}, 'Weapon drops'),
          ...(view.own.donations || []).map(drop =>
            el(
              'div',
              { class: 'pop-drop-row' },
              el('b', {}, `${drop.from} → ${drop.to}`),
              el('span', {}, `${drop.item} · ${drop.costText}`)
            )
          ),
          view.own.secondDropNote ? el('div', { class: 'pop-note' }, view.own.secondDropNote) : null
        )
      );
    }
    const contextNotes = (view.context.notes || []).slice(0, 2);
    if (contextNotes.length) {
      children.push(
        el(
          'div',
          { class: 'pop-context', 'data-econ-popout-decision': 'context' },
          ...contextNotes.map(note => el('div', { class: 'pop-note' }, note))
        )
      );
    }
    const proj = view.projections;
    const cards = proj.scenarioCards || [];
    children.push(
      el(
        'section',
        { class: 'pop-card pop-outlook', 'data-econ-popout-decision': 'outlook' },
        el(
          'h2',
          {},
          'Next-round outlook',
          proj.nextRound !== null && proj.nextRound !== undefined ? el('span', { class: 'pop-chip' }, `R${proj.nextRound}`) : null,
          proj.source === 'planner' ? el('span', { class: 'pop-chip' }, 'Planner') : null,
          proj.nextRoundIsHalfStart ? el('span', { class: 'pop-chip tone-warn' }, 'Half reset') : null
        ),
        proj.halfResetNote ? el('div', { class: 'pop-note' }, proj.halfResetNote) : null,
        cards.length
          ? el(
              'div',
              { class: 'pop-outlook-grid' },
              ...cards.map(card =>
                el(
                  'div',
                  { class: `pop-outlook-item tone-${card.tone}${card.available ? '' : ' is-unknown'}` },
                  el('span', { class: 'pop-outlook-label' }, card.label),
                  el(
                    'b',
                    { class: 'pop-outlook-value' },
                    card.cash !== null && card.cash !== undefined ? card.cashText : card.readinessText
                  ),
                  el('span', { class: 'pop-outlook-detail' }, card.detail || 'Projection pending')
                )
              )
            )
          : el('div', { class: 'pop-note' }, 'Next-round projection updates automatically once live state is available.'),
        proj.fallbackNote ? el('div', { class: 'pop-note' }, proj.fallbackNote) : null
      )
    );
    const estimates = view.estimates?.items || [];
    const forecast = view.forecast?.item || null;
    if (estimates.length || forecast) {
      children.push(
        el(
          'section',
          { class: 'pop-card pop-estimates', 'data-econ-popout-decision': 'estimates' },
          el('h2', {}, 'Live estimates & forecast'),
          ...estimates.map(item =>
            el(
              'div',
              { class: 'pop-estimate-row' },
              el('b', {}, item.label),
              el(
                'span',
                {},
                `${item.metricLabel ? `${item.metricLabel}: ` : ''}${item.valueText || 'Unknown'}${
                  item.rangeText ? ` (${item.rangeText})` : ''
                }${item.buyTag ? ` · ${item.buyTag.replace(/_/g, ' ')}` : ''}`
              ),
              el('span', { class: 'pop-note' }, `${item.basisLabel} · ${item.confidenceLabel}`)
            )
          ),
          forecast
            ? el(
                'div',
                { class: 'pop-estimate-row is-forecast' },
                el('b', {}, `Forecast · ${forecast.label}${forecast.targetRound ? ` · R${forecast.targetRound}` : ''}`),
                el(
                  'span',
                  {},
                  `${forecast.metricLabel}: ${forecast.valueText || 'Unknown'}${
                    forecast.rangeText ? ` (${forecast.rangeText})` : ''
                  }${forecast.winProbabilityText ? ` · ${forecast.winProbabilityText}` : ''}`
                ),
                el(
                  'span',
                  { class: 'pop-note' },
                  `${forecast.basisLabel} · ${forecast.confidenceLabel}${
                    forecast.outcomeModelVersion ? ` · ${forecast.outcomeModelVersion}` : ''
                  }${forecast.isSpeculative ? ' · Speculative' : ''}`
                )
              )
            : null
        )
      );
    }
    if (state.shaped) {
      const local = state.shaped.local || {};
      const weapons = local.weapons?.length ? local.weapons.map(w => Shape.weaponLabel(w)).join(', ') : 'Unknown';
      children.push(
        el(
          'section',
          { class: 'pop-card pop-local-strip', 'data-econ-popout-decision': 'local' },
          el('h2', {}, 'Your live state'),
          el(
            'div',
            { class: 'pop-local-grid' },
            el('div', {}, el('span', {}, 'Money'), el('b', {}, local.money !== null ? Shape.formatMoney(local.money) : 'Unknown')),
            el(
              'div',
              {},
              el('span', {}, 'Gear'),
              el('b', {}, local.equipmentValue !== null ? Shape.formatMoney(local.equipmentValue) : 'Unknown')
            ),
            el('div', {}, el('span', {}, 'Health'), el('b', {}, `${local.health ?? '?'} / ${local.armor ?? '?'}`)),
            el('div', { class: 'pop-local-wide' }, el('span', {}, 'Weapons'), el('b', {}, weapons))
          )
        )
      );
    }
    return children;
  }

  function render() {
    const root = typeof document !== 'undefined' ? document.getElementById?.('popout-root') : null;
    if (!root) return;
    const view = companionModel();
    const body = [];
    if (state.error) body.push(el('div', { class: 'pop-err' }, state.error));
    if (state.status?.engineMissing) {
      body.push(el('div', { class: 'pop-err' }, 'Gegenschlag engine not found. ', state.status.error || ''));
    } else if (state.status?.phase === 'error') {
      body.push(el('div', { class: 'pop-err' }, state.status.error || 'Sidecar error.'));
    } else if (state.status?.phase === 'restarting') {
      body.push(
        el(
          'div',
          { class: 'pop-warn' },
          `Sidecar restarting${state.status.restart?.attempt ? ` (attempt ${state.status.restart.attempt})` : ''}…`
        )
      );
    }
    body.push(...renderCompanionBody(view));
    root.replaceChildren(
      renderHeader(),
      renderStatusBar(view) || el('span', {}),
      el('div', { class: 'pop-scroll' }, ...body),
      el('footer', { class: 'pop-foot' }, CAVEAT)
    );
  }

  function init() {
    attachListeners();
    render();
    refresh();
  }

  if (typeof document !== 'undefined') {
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init, { once: true });
    else init();
  }

  return {
    init,
    refresh,
    handleUpdate,
    applyStatus,
    applySnapshot,
    togglePin,
    closePopout,
    render,
    autoRefresh: () => runAutoRefresh(),
    scheduleAutoRefresh,
    state,
    CAVEAT
  };
})();

if (typeof globalThis !== 'undefined') globalThis.EconomyPopoutUI = EconomyPopoutUI;
if (typeof module !== 'undefined' && module.exports) module.exports = EconomyPopoutUI;
