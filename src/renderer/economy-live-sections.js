/* global h, icon, spinner, EconomyShape, EconomyCapture, EconomyFoundation, EconomySessionSmooth */
'use strict';
// Economy live page section/card builders. Pure DOM view code (no fs/process access); state and
// actions live in economy-live.js. Split out to keep the page composition small and testable.
const EconomyLiveSections = (() => {
  const Shape = typeof EconomyShape !== 'undefined' ? EconomyShape : null;
  const POLL_NOTE =
    'Windows exclusive fullscreen CS2 may cover the always-on-top companion; use borderless/windowed fullscreen or a second monitor.';

  function create(ctx) {
    const {
      store,
      paint,
      configureGsi,
      applyManual,
      resetManual,
      togglePopout,
      retryStart,
      refreshLive,
      loadSessions,
      displayMap,
      uninstallGsi,
      openReplay,
      closeReplay,
      openMemberEditor,
      openDependencies,
      capture,
      foundation,
      sessionSmooth
    } = ctx;
    const depLabel = key => (typeof trKey === 'function' ? trKey(key) : 'Dependencies');
    const openDeps = feature => {
      if (typeof openDependencies === 'function') return openDependencies(feature);
      return globalThis.DependencyPreflight?.open?.(feature);
    };
    function panelAttrs(st, key) {
      return {
        open: st?.openPanels?.[key] ? true : undefined,
        ontoggle: event => {
          const current = store();
          if (!current.openPanels || typeof current.openPanels !== 'object' || Array.isArray(current.openPanels)) {
            current.openPanels = {};
          }
          const target = event?.currentTarget || event?.target;
          current.openPanels[key] = !!(target && target.open);
        }
      };
    }
    const CaptureUI = typeof EconomyCapture !== 'undefined' ? EconomyCapture.createUI({ kvRow }) : null;
    const FoundationUI =
      typeof EconomyFoundation !== 'undefined' && foundation ? EconomyFoundation.createUI({ controller: foundation, store, paint }) : null;
    const SessionSmoothUI =
      typeof EconomySessionSmooth !== 'undefined' && sessionSmooth
        ? EconomySessionSmooth.createUI({ controller: sessionSmooth, store, paint })
        : null;

    function badges(info) {
      if (!info) return null;
      const title = [
        `Source: ${info.sourceLabel || 'Unknown'}`,
        `Confidence: ${info.confidenceLabel || 'Unknown'}`,
        ...(info.assumptions || []),
        info.notes || ''
      ]
        .filter(Boolean)
        .join('\n');
      return h(
        'span',
        { class: 'econ-badges', title },
        h('span', { class: `econ-badge src-${info.source || 'unknown'}` }, info.sourceLabel || 'Unknown'),
        h('span', { class: `econ-badge conf-${info.confidence || 'unknown'}` }, info.confidenceLabel || 'Unknown')
      );
    }

    function kvRow(label, value, info, opts = {}) {
      const empty = value === null || value === undefined || value === '';
      const text = empty ? opts.unknown || 'Unknown' : String(value);
      return h(
        'div',
        { class: `econ-kv-row${empty ? ' is-unknown' : ''}` },
        h('span', { class: 'econ-kv-label' }, label),
        h('span', { class: 'econ-kv-value' }, text),
        info ? badges(info) : null
      );
    }

    function statusPill(st) {
      const status = st.status;
      const gsi = status?.gsi || {};
      if (!status) return h('span', { class: 'pill' }, 'Loading…');
      if (status.engineMissing) return h('span', { class: 'pill bad' }, 'Engine missing');
      if (status.phase === 'error') return h('span', { class: 'pill bad' }, 'Error');
      if (status.phase === 'starting') return h('span', { class: 'pill warn' }, 'Starting…');
      if (status.phase === 'restarting') return h('span', { class: 'pill warn' }, 'Restarting…');
      if (status.phase === 'running') {
        if (gsi.connected === true) return h('span', { class: 'pill ok' }, 'Live');
        if (gsi.connected === false) return h('span', { class: 'pill warn' }, 'Waiting for CS2');
        return h('span', { class: 'pill' }, 'Connected');
      }
      if (status.phase === 'stopped') return h('span', { class: 'pill' }, 'Offline');
      return h('span', { class: 'pill' }, 'Idle');
    }

    function pageHead(st, view) {
      const popoutOpen = !!st.popoutState?.open;
      const alwaysOnTop = st.popoutState?.alwaysOnTop !== false;
      return h(
        'div',
        { class: 'page-head econ-head' },
        h(
          'div',
          { class: 'econ-head-title' },
          h('h2', {}, 'Economy'),
          h('span', { class: 'econ-head-sub' }, 'Live companion'),
          statusPill(st)
        ),
        h('span', { class: 'spacer' }),
        view?.planState?.loading
          ? h('span', { class: 'econ-auto-chip' }, spinner(11), 'Updating…')
          : view?.context?.autoUpdatedAt
            ? h(
                'span',
                { class: 'econ-auto-chip', title: 'Live estimates and plans update automatically from live state changes.' },
                'Auto-updating'
              )
            : null,
        h(
          'button',
          {
            class: `btn${popoutOpen ? '' : ' primary'}`,
            type: 'button',
            title: `${popoutOpen ? 'Focus' : 'Open'} the compact always-on-top Economy companion window. ${POLL_NOTE}`,
            onclick: () => togglePopout()
          },
          icon(
            '<rect x="3" y="4" width="18" height="13" rx="2"/><path d="M12 17v4m-4 0h8"/>',
            'fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"'
          ),
          popoutOpen ? 'Focus pop-out' : 'Pop out companion'
        ),
        h(
          'span',
          { class: 'econ-popout-hint', title: POLL_NOTE },
          popoutOpen ? `Always on top: ${alwaysOnTop ? 'on' : 'off'}` : 'Second monitor friendly'
        ),
        h(
          'button',
          {
            class: 'btn',
            type: 'button',
            title: 'Manual refresh — live mode updates automatically',
            disabled: !!st.busy || !!st.loading,
            onclick: () => refreshLive().then(() => showToast('Live state refreshed'))
          },
          st.busy === 'refresh' ? spinner(14) : null,
          'Refresh'
        )
      );
    }

    function companionModel(st) {
      if (!Shape?.buildCompanionView) return null;
      return Shape.buildCompanionView({
        shaped: st.shaped,
        plan: st.plan,
        planState: st.planState,
        status: st.status,
        captureStatus: st.capture?.status || st.status?.capture || null,
        foundation: st.foundation ? { estimateResult: st.foundation.estimateResult, forecastResult: st.foundation.forecastResult } : null
      });
    }

    function statusPillsRow(view, st) {
      if (!view?.statusPills?.length) return null;
      const cap = st?.capture || null;
      const capStatus = cap?.status || st?.status?.capture || null;
      const autoEnabled = capStatus?.auto?.enabled === true || capStatus?.autoStart === true;
      const captureSupported = cap?.supported !== false && st?.status?.captureSupported !== false;
      const sidecarOnline = !st?.status || st.status.phase === 'running' || st.status.running === true || !!capStatus;
      const autoDisabled = !captureSupported || !sidecarOnline || !!cap?.busy || typeof capture?.setAutoStart !== 'function';
      const autoToggle = h(
        'label',
        {
          class: 'econ-auto-toggle',
          title: autoDisabled
            ? 'Auto-start OBS capture is unavailable right now.'
            : 'Opt-in: start OBS capture on supported match warmup/live and stop after gameover grace. GSI logging stays on independently.'
        },
        h('input', {
          type: 'checkbox',
          checked: autoEnabled,
          disabled: autoDisabled,
          'aria-label': 'Auto-start OBS recording',
          'data-econ-focus': 'capture.autoStart',
          onchange: event => capture?.setAutoStart?.(event.target.checked)
        }),
        h('span', {}, 'Auto OBS')
      );
      const nodes = [];
      for (const pill of view.statusPills) {
        nodes.push(
          h(
            'span',
            { class: `econ-status-pill tone-${pill.tone}`, title: pill.detail || pill.label },
            h('span', { class: 'econ-pill-dot', 'aria-hidden': 'true' }),
            pill.label
          )
        );
        if (pill.key === 'gsi') nodes.push(autoToggle);
      }
      return h('div', { class: 'econ-status-pills', role: 'status', 'aria-label': 'Live companion status' }, ...nodes);
    }

    function toneBadge(info, fallbackLabel = '') {
      if (!info && !fallbackLabel) return null;
      const source = info?.source || 'unknown';
      const confidence = info?.confidence || 'unknown';
      return badges(
        info || {
          source,
          confidence,
          sourceLabel: fallbackLabel || 'Unknown',
          confidenceLabel: 'Unknown'
        }
      );
    }

    function decisionMetaChips(items) {
      const clean = (items || []).filter(Boolean);
      if (!clean.length) return null;
      return h('div', { class: 'econ-decision-meta' }, ...clean.map(item => h('span', { class: 'econ-meta-chip' }, item)));
    }

    function enemyDecisionCard(enemy) {
      return h(
        'section',
        { class: `econ-decision-card econ-enemy-decision tone-${enemy.tone}`, 'data-econ-companion': 'enemy' },
        h(
          'div',
          { class: 'econ-decision-head' },
          h('span', { class: 'econ-decision-kicker' }, 'Enemy potential buy'),
          enemy.known ? toneBadge(enemy.info) : null
        ),
        h('div', { class: 'econ-decision-label' }, enemy.label),
        h('div', { class: 'econ-decision-detail' }, enemy.detail),
        decisionMetaChips([
          enemy.moneyText ? `Money ${enemy.moneyText}` : '',
          enemy.equipmentText ? `Gear ${enemy.equipmentText}` : '',
          enemy.buyTag ? `Tag ${enemy.buyTag.replace(/_/g, ' ')}` : '',
          enemy.known ? `${enemy.basisLabel} · ${enemy.confidenceLabel}` : ''
        ]),
        enemy.caveats?.length ? h('div', { class: 'econ-decision-note' }, enemy.caveats[0]) : null
      );
    }

    function ownDecisionCard(own) {
      const sourceChip = own.available ? `${own.sourceLabel || 'Companion'} · ${own.confidenceLabel}` : own.confidenceLabel;
      return h(
        'section',
        { class: `econ-decision-card econ-own-decision tone-${own.tone}`, 'data-econ-companion': 'own' },
        h(
          'div',
          { class: 'econ-decision-head' },
          h('span', { class: 'econ-decision-kicker' }, 'Your recommended buy'),
          h('span', { class: `econ-confidence-chip conf-${own.confidence}` }, own.confidenceLabel)
        ),
        h('div', { class: 'econ-decision-label' }, own.label),
        own.advice ? h('div', { class: 'econ-decision-detail' }, own.advice) : null,
        decisionMetaChips([
          sourceChip,
          own.spendText ? `Team spend ${own.spendText}` : '',
          own.cashLeftText ? `Cash left ${own.cashLeftText}` : '',
          own.coverage?.partial ? `${own.coverage.knownPlayers}/${own.coverage.teamSize} players known` : '',
          own.feasibility && !own.feasibility.feasible && own.feasibility.shortfall > 0
            ? `Shortfall ${Shape.formatMoney(own.feasibility.shortfall)}`
            : ''
        ]),
        own.coverageNote ? h('div', { class: 'econ-decision-note' }, own.coverageNote) : null,
        own.reasons?.length
          ? h(
              'div',
              { class: 'econ-reasons' },
              h('span', { class: 'econ-reasons-label' }, 'Why'),
              h('ul', {}, ...own.reasons.slice(0, 3).map(reason => h('li', {}, reason)))
            )
          : null,
        own.caveats?.length
          ? h(
              'div',
              { class: 'econ-decision-caveats' },
              ...own.caveats.slice(0, 2).map(caveat => h('div', { class: 'econ-decision-note' }, caveat))
            )
          : null,
        own.error ? h('div', { class: 'econ-decision-note warn' }, own.error) : null
      );
    }

    function dropsRow(own) {
      const donations = own.donations || [];
      if (!donations.length && !own.secondDropNote) return null;
      return h(
        'section',
        { class: 'econ-drops-card', 'data-econ-companion': 'drops' },
        h('div', { class: 'econ-drops-title' }, 'Weapon drops'),
        h(
          'div',
          { class: 'econ-drop-list' },
          ...donations.map(drop =>
            h(
              'div',
              { class: 'econ-drop-row' },
              h('span', { class: 'econ-drop-flow' }, `${drop.from} → ${drop.to}`),
              h('span', { class: 'econ-drop-item' }, `${drop.item} · ${drop.costText}`)
            )
          )
        ),
        own.secondDropNote ? h('div', { class: 'econ-decision-note' }, own.secondDropNote) : null
      );
    }

    function companionContext(view) {
      const notes = view.context?.notes || [];
      if (!notes.length) return null;
      return h(
        'div',
        { class: 'econ-companion-context', 'data-econ-companion': 'context' },
        ...notes.slice(0, 3).map(note => h('div', { class: 'econ-context-note' }, note))
      );
    }

    function projectionSnapshotCard(view) {
      const proj = view.projections;
      const cards = proj?.scenarioCards || [];
      const sourceLabel = proj?.source === 'planner' ? 'Planner' : proj?.source === 'snapshot' ? 'Rules estimate' : '';
      return h(
        'section',
        { class: 'card econ-card econ-outlook-card', 'data-econ-companion': 'outlook' },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, 'Next-round outlook'),
          proj?.nextRound !== null && proj?.nextRound !== undefined
            ? h('span', { class: 'econ-round-tag' }, `Round ${proj.nextRound}`)
            : null,
          sourceLabel ? h('span', { class: 'econ-meta-chip' }, sourceLabel) : null,
          proj?.nextRoundIsHalfStart ? h('span', { class: 'econ-meta-chip tone-warn' }, 'Half / OT reset') : null
        ),
        proj?.halfResetNote ? h('div', { class: 'info-box' }, proj.halfResetNote) : null,
        cards.length
          ? h(
              'div',
              { class: 'econ-outlook-grid' },
              ...cards.map(card =>
                h(
                  'div',
                  { class: `econ-outlook-item tone-${card.tone}${card.available ? '' : ' is-unknown'}` },
                  h('span', { class: 'econ-outlook-label' }, card.label),
                  h(
                    'b',
                    { class: 'econ-outlook-value' },
                    card.cash !== null && card.cash !== undefined ? card.cashText : card.readinessText
                  ),
                  h('span', { class: 'econ-outlook-detail' }, card.detail || 'Projection pending')
                )
              )
            )
          : h('div', { class: 'econ-empty' }, 'Next-round projection appears automatically once live state is available.'),
        proj?.fallbackNote ? h('div', { class: 'hint' }, proj.fallbackNote) : null,
        view.context?.plannerBasisNote ? h('div', { class: 'hint' }, view.context.plannerBasisNote) : null
      );
    }

    function liveEstimatesCard(view) {
      const estimates = view.estimates?.items || [];
      const forecast = view.forecast?.item || null;
      const rows = [];
      for (const item of estimates) {
        rows.push(
          h(
            'div',
            { class: 'econ-estimate-row' },
            h(
              'div',
              { class: 'econ-estimate-row-head' },
              h('b', {}, item.label),
              h('span', { class: 'econ-meta-chip' }, item.basisLabel),
              h('span', { class: 'econ-meta-chip' }, item.confidenceLabel)
            ),
            h(
              'div',
              { class: 'econ-estimate-row-value' },
              item.metricLabel ? `${item.metricLabel}: ` : '',
              item.valueText || 'Unknown',
              item.rangeText ? ` (${item.rangeText})` : '',
              item.buyTag ? ` · ${item.buyTag.replace(/_/g, ' ')}` : ''
            )
          )
        );
      }
      if (forecast) {
        rows.push(
          h(
            'div',
            { class: 'econ-estimate-row is-forecast' },
            h(
              'div',
              { class: 'econ-estimate-row-head' },
              h('b', {}, `Forecast · ${forecast.label}${forecast.targetRound ? ` · R${forecast.targetRound}` : ''}`),
              h('span', { class: 'econ-meta-chip' }, forecast.basisLabel),
              h('span', { class: 'econ-meta-chip' }, forecast.confidenceLabel),
              forecast.outcomeModelVersion ? h('span', { class: 'econ-meta-chip' }, forecast.outcomeModelVersion) : null,
              forecast.isSpeculative ? h('span', { class: 'econ-meta-chip tone-warn' }, 'Speculative') : null
            ),
            h(
              'div',
              { class: 'econ-estimate-row-value' },
              `${forecast.metricLabel}: ${forecast.valueText || 'Unknown'}`,
              forecast.rangeText ? ` (${forecast.rangeText})` : '',
              forecast.winProbabilityText ? ` · ${forecast.winProbabilityText}` : ''
            )
          )
        );
      }
      return h(
        'section',
        { class: 'card econ-card econ-live-estimates-card', 'data-econ-companion': 'estimates' },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, 'Live estimates & forecast'),
          h('span', { class: 'econ-meta-chip' }, 'Auto'),
          view.estimates?.source ? h('span', { class: 'econ-meta-chip' }, view.estimates.source === 'live' ? 'Fresh' : 'Cached') : null
        ),
        rows.length
          ? h('div', { class: 'econ-estimate-rows' }, ...rows)
          : h(
              'div',
              { class: 'econ-empty' },
              'Estimates and forecasts update automatically from live state once the sidecar has enough data.'
            )
      );
    }

    function unifiedScoreboardCard(view) {
      const unified = view?.unified || null;
      if (!unified?.available || !unified.teams?.length) return null;
      const teams = unified.teams.map(team => {
        const postureChip = h(
          'span',
          { class: `econ-meta-chip tone-${team.tone}` },
          `${team.readiness}${team.posture?.confidence !== null && team.posture?.confidence !== undefined ? ` ${Math.round(team.posture.confidence * 100)}%` : ''}`
        );
        const summaryChips = [
          h(
            'span',
            { class: 'econ-meta-chip' },
            `Cash ${team.money?.hasRange ? team.money.rangeText : team.money?.valueText || 'Unknown'}`
          ),
          h(
            'span',
            { class: 'econ-meta-chip' },
            `Gear ${team.equip?.hasRange ? team.equip.rangeText : team.equip?.valueText || 'Unknown'}`
          ),
          team.spend?.point !== null && team.spend?.point !== undefined
            ? h('span', { class: 'econ-meta-chip' }, `Spend ${team.spend.hasRange ? team.spend.rangeText : team.spend.valueText}`)
            : null,
          h('span', { class: 'econ-meta-chip' }, `${team.knownPlayers}/${team.rosterSize || team.knownPlayers + team.unknownSlots} known`)
        ].filter(Boolean);
        const headRow = h(
          'div',
          { class: 'econ-unified-row econ-unified-head-row' },
          h('span', {}, 'Player'),
          h('span', {}, 'Cash band'),
          h('span', {}, 'Gear band'),
          h('span', {}, 'Readiness'),
          h('span', {}, 'Confidence')
        );
        const rows = team.players.map(player =>
          h(
            'div',
            { class: `econ-unified-row${player.identified ? '' : ' is-unresolved'}`, 'data-econ-unified-player': player.key },
            h(
              'span',
              { class: 'econ-unified-player' },
              h('b', {}, player.label),
              player.identified ? null : h('span', { class: 'econ-meta-chip tone-warn' }, player.identityLabel || 'Provisional identity'),
              player.slot !== null && player.slot !== undefined ? h('span', { class: 'hint' }, `slot ${player.slot}`) : null
            ),
            h('span', {}, player.money?.hasRange ? player.money.rangeText : player.money?.valueText || 'Unknown'),
            h('span', {}, player.equip?.hasRange ? player.equip.rangeText : player.equip?.valueText || 'Unknown'),
            h('span', { class: `tone-${player.tone}` }, player.readiness),
            h('span', {}, player.confidenceLabel)
          )
        );
        const unknownRow =
          team.unknownSlots > 0
            ? h(
                'div',
                { class: 'econ-unified-row is-unknown-slot', 'data-econ-unified-unknown': String(team.unknownSlots) },
                h(
                  'span',
                  { class: 'econ-unified-player' },
                  h('b', {}, `Unknown roster slot${team.unknownSlots === 1 ? '' : 's'} (${team.unknownSlots})`)
                ),
                h('span', {}, 'Unknown'),
                h('span', {}, 'Unknown'),
                h('span', { class: 'tone-muted' }, 'Unknown'),
                h('span', {}, 'Unknown')
              )
            : null;
        return h(
          'div',
          { class: 'econ-unified-team', 'data-econ-unified-team': team.side || team.relation },
          h(
            'div',
            { class: 'econ-unified-team-head' },
            h('div', {}, h('b', {}, team.relation), h('span', { class: 'econ-session-meta' }, team.sideLabel), postureChip),
            h('div', { class: 'econ-decision-meta' }, ...summaryChips)
          ),
          h('div', { class: 'econ-unified-table' }, headRow, ...rows, unknownRow),
          team.notes?.length ? h('div', { class: 'hint' }, team.notes[0]) : null
        );
      });
      return h(
        'section',
        { class: 'card econ-card econ-unified-card', 'data-econ-companion': 'unified' },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, 'Estimated team & player economy'),
          h('span', { class: 'econ-meta-chip' }, 'Provisional bands'),
          pickNumberOrNull(unified.round) !== null ? h('span', { class: 'econ-meta-chip' }, `R${unified.round}`) : null
        ),
        h(
          'div',
          { class: 'hint' },
          'Unified scoreboard estimate from blended experts, deterministic rules, direct observations and compiled causal evidence. Unknown players remain explicit; bands are not exact balances.'
        ),
        ...teams
      );
    }

    function forecastScoreboardCard(view) {
      const scoreboard = view?.forecastScoreboard || null;
      if (!scoreboard?.available || !scoreboard.teams?.length) return null;
      const teams = scoreboard.teams.map(team => {
        const postureChip = h('span', { class: `econ-meta-chip tone-${team.tone}` }, team.readiness);
        const summaryChips = [
          h(
            'span',
            { class: 'econ-meta-chip' },
            `Next cash ${team.money?.hasRange ? team.money.rangeText : team.money?.valueText || 'Unknown'}`
          ),
          h(
            'span',
            { class: 'econ-meta-chip' },
            `Next gear ${team.equip?.hasRange ? team.equip.rangeText : team.equip?.valueText || 'Unknown'}`
          ),
          team.spend?.point !== null && team.spend?.point !== undefined
            ? h('span', { class: 'econ-meta-chip' }, `Spend ${team.spend.hasRange ? team.spend.rangeText : team.spend.valueText}`)
            : null,
          h('span', { class: 'econ-meta-chip' }, `${team.knownPlayers}/${team.rosterSize || team.knownPlayers + team.unknownSlots} known`),
          team.winProbabilityText ? h('span', { class: 'econ-meta-chip' }, team.winProbabilityText) : null
        ].filter(Boolean);
        const headRow = h(
          'div',
          { class: 'econ-unified-row econ-unified-head-row' },
          h('span', {}, 'Player'),
          h('span', {}, 'Next cash'),
          h('span', {}, 'Next gear'),
          h('span', {}, 'Buy outlook'),
          h('span', {}, 'Confidence')
        );
        const rows = team.players.map(player => {
          const outlook =
            player.readiness +
            (player.tag?.percent !== null && player.tag?.percent !== undefined ? ` ${Math.round(player.tag.percent)}%` : '');
          return h(
            'div',
            {
              class: `econ-unified-row${player.identified ? '' : ' is-unresolved'}`,
              'data-econ-forecast-player': player.key
            },
            h(
              'span',
              { class: 'econ-unified-player' },
              h('b', {}, player.label),
              player.identified ? null : h('span', { class: 'econ-meta-chip tone-warn' }, player.identityLabel || 'Provisional identity'),
              player.slot !== null && player.slot !== undefined ? h('span', { class: 'hint' }, `slot ${player.slot}`) : null
            ),
            h('span', {}, player.money?.hasRange ? player.money.rangeText : player.money?.valueText || 'Unknown'),
            h('span', {}, player.equip?.hasRange ? player.equip.rangeText : player.equip?.valueText || 'Unknown'),
            h('span', { class: `tone-${player.tone}` }, outlook),
            h('span', {}, player.confidenceLabel)
          );
        });
        const unknownRow =
          team.unknownSlots > 0
            ? h(
                'div',
                {
                  class: 'econ-unified-row is-unknown-slot',
                  'data-econ-forecast-unknown': String(team.unknownSlots)
                },
                h(
                  'span',
                  { class: 'econ-unified-player' },
                  h('b', {}, `Unknown roster slot${team.unknownSlots === 1 ? '' : 's'} (${team.unknownSlots})`)
                ),
                h('span', {}, 'In team total'),
                h('span', {}, 'In team total'),
                h('span', { class: 'tone-muted' }, 'Unknown'),
                h('span', {}, 'Unknown')
              )
            : null;
        return h(
          'div',
          {
            class: 'econ-unified-team',
            'data-econ-forecast-team': team.side || team.relation
          },
          h(
            'div',
            { class: 'econ-unified-team-head' },
            h('div', {}, h('b', {}, team.relation), h('span', { class: 'econ-session-meta' }, team.sideLabel), postureChip),
            h('div', { class: 'econ-decision-meta' }, ...summaryChips)
          ),
          h('div', { class: 'econ-unified-table' }, headRow, ...rows, unknownRow),
          team.hasUnknownSlots
            ? h(
                'div',
                { class: 'hint' },
                'Unknown roster slots remain in the team forecast total; no individual forecast rows are invented for them.'
              )
            : null,
          team.notes?.length ? h('div', { class: 'hint' }, team.notes[0]) : null
        );
      });
      const horizon = pickNumberOrNull(scoreboard.horizon) || 1;
      const round = pickNumberOrNull(scoreboard.round);
      const title =
        horizon > 1
          ? round !== null
            ? `Round ${round} projected scoreboard`
            : 'Multi-round projected scoreboard'
          : 'Next-round estimated scoreboard';
      const hint =
        horizon > 1
          ? `Multi-round (horizon ${horizon}) player and team bands propagated from the joint posterior samples through scenario rules. Projections remain provisional bands, not exact balances.`
          : 'Next-round player and team bands propagated from the joint posterior through scenario rules. Projections remain provisional bands, not exact balances.';
      return h(
        'section',
        {
          class: 'card econ-card econ-unified-card econ-forecast-scoreboard-card',
          'data-econ-companion': 'forecast-scoreboard'
        },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, title),
          h('span', { class: 'econ-meta-chip' }, 'Projected bands'),
          round !== null ? h('span', { class: 'econ-meta-chip' }, `R${round}`) : null
        ),
        h('div', { class: 'hint' }, hint),
        ...teams
      );
    }

    function pickNumberOrNull(value) {
      return value === null || value === undefined || value === '' ? null : Number.isFinite(Number(value)) ? Number(value) : null;
    }

    function localSummaryCard(st) {
      const shaped = st.shaped;
      if (!shaped) return null;
      const local = shaped.local;
      const weapons = local.weapons.length ? local.weapons.map(w => Shape.weaponLabel(w)).join(', ') : 'Unknown';
      return h(
        'section',
        { class: 'card econ-card econ-local-summary-card', 'data-econ-companion': 'local' },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, 'Your live state'),
          local.alive === false ? h('span', { class: 'pill bad' }, 'Dead') : null,
          local.watching === true ? h('span', { class: 'pill warn' }, 'Watching') : null
        ),
        h(
          'div',
          { class: 'econ-local-summary-grid' },
          h(
            'div',
            { class: 'econ-local-stat' },
            h('span', {}, 'Money'),
            h('b', {}, local.money !== null ? Shape.formatMoney(local.money) : 'Unknown')
          ),
          h(
            'div',
            { class: 'econ-local-stat' },
            h('span', {}, 'Gear value'),
            h('b', {}, local.equipmentValue !== null ? Shape.formatMoney(local.equipmentValue) : 'Unknown')
          ),
          h('div', { class: 'econ-local-stat econ-local-stat-wide' }, h('span', {}, 'Weapons'), h('b', {}, weapons)),
          h(
            'div',
            { class: 'econ-local-stat' },
            h('span', {}, 'Health / armor'),
            h('b', {}, `${local.health ?? '?'} / ${local.armor ?? '?'}`)
          ),
          h('div', { class: 'econ-local-stat' }, h('span', {}, 'Buy tag'), h('b', {}, local.buyTag || 'Unknown'))
        ),
        local.alive === false ? h('div', { class: 'hint' }, 'You are dead — showing the last known local state until you respawn.') : null,
        shaped.gsi.connected === false
          ? h('div', { class: 'hint' }, 'GSI payload is stale or disconnected — values above are the last known local state.')
          : null
      );
    }

    function companionHero(st, view) {
      const state = view.state;
      const ready = state.state === 'ready' && view.match;
      if (!ready) {
        return h(
          'section',
          { class: 'card econ-card econ-companion-empty', 'data-econ-companion': 'empty' },
          h(
            'div',
            { class: `econ-empty-state is-${state.state}` },
            h('b', {}, state.title || 'Waiting for live state'),
            h('div', {}, state.detail || '')
          ),
          state.state === 'error'
            ? h(
                'div',
                { class: 'econ-card-actions' },
                h('button', { class: 'btn sm', type: 'button', onclick: () => retryStart() }, 'Retry start')
              )
            : null
        );
      }
      return h(
        'div',
        { class: 'econ-companion', 'data-econ-companion': 'hero' },
        h(
          'div',
          { class: 'econ-match-strip econ-companion-match' },
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Map'), h('b', {}, view.match.mapLabel || 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Score (T : CT)'), h('b', {}, view.match.scoreText)),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Side'), h('b', {}, view.match.side || 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Round'), h('b', {}, view.match.round ?? 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Phase'), h('b', {}, view.match.phase || 'unknown')),
          view.match.lossStreak !== null && view.match.lossStreak !== undefined
            ? h('div', { class: 'econ-match-item' }, h('span', {}, 'Loss streak'), h('b', {}, view.match.lossStreak))
            : null
        ),
        h('div', { class: 'econ-decision-grid' }, enemyDecisionCard(view.enemy), ownDecisionCard(view.own)),
        dropsRow(view.own),
        companionContext(view)
      );
    }

    function planDiagnosticsCard(st) {
      const plan = st.plan;
      if (!plan) {
        return h(
          'section',
          { class: 'card econ-card econ-plan-diagnostics-card' },
          h('div', { class: 'econ-card-head' }, h('h3', {}, 'Buy planner diagnostics')),
          h(
            'div',
            { class: 'econ-empty' },
            st.planState?.featureMissing
              ? 'This sidecar build does not advertise economy-buy-planner; the companion falls back to basic live suggestions.'
              : st.planState?.error || 'No planner result yet. Live state changes refresh it automatically.'
          )
        );
      }
      const selected = plan.selectedPlan;
      return h(
        'section',
        { class: 'card econ-card econ-plan-diagnostics-card' },
        h(
          'div',
          { class: 'econ-card-head' },
          h('h3', {}, 'Buy planner diagnostics'),
          plan.version ? h('span', { class: 'econ-head-meta' }, plan.version) : null,
          plan.rulesetVersion ? h('span', { class: 'econ-head-meta' }, `Ruleset ${plan.rulesetVersion}`) : null,
          plan.recommendationConfidence ? h('span', { class: 'econ-meta-chip' }, `Confidence ${plan.recommendationConfidence}`) : null
        ),
        h(
          'div',
          { class: 'econ-kv-grid' },
          kvRow('Recommended', selected ? `${selected.title} (${selected.planId})` : plan.recommendedPlanId || '', null),
          kvRow(
            'Coverage',
            `${plan.coverage.knownPlayers}/${plan.coverage.teamSize} known · ${plan.coverage.knownCashPlayers} with cash · ${plan.coverage.unknownSlots} unknown`,
            null
          ),
          kvRow('Next round', plan.nextRound ?? '', null),
          kvRow('Half/OT reset next', plan.nextRoundIsHalfStart === null ? '' : plan.nextRoundIsHalfStart ? 'Yes' : 'No', null)
        ),
        h('h4', {}, 'Candidate plans'),
        h(
          'div',
          { class: 'econ-plan-alternatives' },
          ...plan.plans.map(item =>
            h(
              'div',
              { class: `econ-plan-alt${item.selected ? ' is-selected' : ''}` },
              h('b', {}, `${item.title}${item.selected ? ' (selected)' : ''}`),
              h(
                'span',
                { class: 'econ-meta-chip' },
                item.feasibility.feasible ? 'Feasible' : `Infeasible · short ${Shape.formatMoney(item.feasibility.shortfall)}`
              ),
              h('span', { class: 'econ-meta-chip' }, `Spend ${item.totalSpendText}`),
              item.comparison?.explanation ? h('span', { class: 'hint' }, item.comparison.explanation) : null
            )
          )
        ),
        selected?.players?.length
          ? h(
              'div',
              { class: 'econ-plan-players' },
              h('h4', {}, 'Selected plan per player'),
              ...selected.players.map(player =>
                h(
                  'div',
                  { class: 'econ-plan-player' },
                  h('b', {}, player.name),
                  h(
                    'span',
                    {},
                    `cash ${player.cashBeforeText} → after ${player.cashAfterText} · spend ${Shape.formatMoney(player.totalSpend)}${player.donationSpend ? ` (drop ${Shape.formatMoney(player.donationSpend)})` : ''}`
                  ),
                  player.purchases?.length
                    ? h(
                        'span',
                        { class: 'hint' },
                        player.purchases
                          .map(item => `${item.item} ${item.priceText}${item.purpose === 'donation' ? ` → ${item.recipient}` : ''}`)
                          .join(', ')
                      )
                    : null
                )
              )
            )
          : null,
        plan.explanations?.length
          ? h(
              'div',
              { class: 'econ-plan-notes' },
              h('h4', {}, 'Planner explanations'),
              h('ul', { class: 'econ-list' }, ...plan.explanations.slice(0, 8).map(line => h('li', {}, line)))
            )
          : null,
        plan.caveats?.length
          ? h(
              'div',
              { class: 'econ-plan-notes' },
              h('h4', {}, 'Planner caveats'),
              h('ul', { class: 'econ-list' }, ...plan.caveats.map(line => h('li', {}, line)))
            )
          : null,
        plan.ruleNotes?.length
          ? h(
              'div',
              { class: 'econ-plan-notes' },
              h('h4', {}, 'Rule notes'),
              h('ul', { class: 'econ-list' }, ...plan.ruleNotes.map(line => h('li', {}, line)))
            )
          : null
      );
    }

    function teamSection(st) {
      const shaped = st.shaped;
      const teams = shaped?.teams || [];
      const friendly = shaped?.friendly || null;
      const enemy = shaped?.enemy || null;
      return h(
        'section',
        { class: 'card econ-card econ-teams-card' },
        h('div', { class: 'econ-card-head' }, h('h3', {}, 'Team & enemy state')),
        h(
          'div',
          { class: 'hint' },
          'Live player GSI does not expose complete team/enemy economy. Unknown fields are shown explicitly; manual estimates stay marked Manual and conflicts with GSI are surfaced.'
        ),
        h('div', { class: 'econ-team-grid' }, teamCard(friendly || teams[0]), teamCard(enemy || teams[1]))
      );
    }

    function devPanels(st) {
      return h(
        'div',
        { class: 'econ-dev-panels', 'data-econ-dev': 'panels' },
        h(
          'details',
          { class: 'econ-dev-panel econ-config-panel', ...panelAttrs(st, 'config') },
          h('summary', {}, 'Config & setup (GSI, OBS capture, manual overrides)'),
          h(
            'div',
            { class: 'econ-dev-body' },
            h(
              'div',
              { class: 'hint' },
              'Maintainer/setup controls. Live companion decisions update automatically; manual buttons here are explicit overrides or debug actions.'
            ),
            gsiCard(st),
            h('section', { class: 'card econ-card econ-manual-card' }, manualForm(st)),
            CaptureUI
              ? CaptureUI.captureCard(st, {
                  runPreflight: () => capture?.runPreflight(),
                  refreshCapture: () => capture?.refresh({ quiet: false }),
                  refreshFrames: quiet => capture?.refreshFrames(quiet),
                  selectFrame: frameId => capture?.selectFrame(frameId),
                  applyConfig: () => capture?.applyConfig(),
                  requestAction: action => capture?.requestAction(action),
                  confirmAction: () => capture?.confirmAction(),
                  cancelAction: () => capture?.cancelAction(),
                  openDependencies: () => openDeps('capture')
                })
              : null
          )
        ),
        h(
          'details',
          { class: 'econ-dev-panel econ-developer-panel', ...panelAttrs(st, 'developer') },
          h('summary', {}, 'Developer & diagnostics (raw state, planner, ledgers, replay, foundation)'),
          h(
            'div',
            { class: 'econ-dev-body' },
            h(
              'details',
              { class: 'econ-dev-subpanel', ...panelAttrs(st, 'raw') },
              h('summary', {}, 'Raw live state & team details'),
              localCard(st),
              teamSection(st)
            ),
            h(
              'details',
              { class: 'econ-dev-subpanel', ...panelAttrs(st, 'planner') },
              h('summary', {}, 'Buy planner diagnostics & suggestions'),
              planDiagnosticsCard(st),
              Detail.projectionsCard(st),
              Detail.suggestionsCard(st),
              Detail.enemyEstimatesCard(st),
              Detail.roundHistoryCard(st)
            ),
            h(
              'details',
              { class: 'econ-dev-subpanel', ...panelAttrs(st, 'foundation') },
              h('summary', {}, 'Foundation estimates, forecasts & smoothing tools'),
              FoundationUI ? FoundationUI.foundationCard(st) : null,
              FoundationUI ? FoundationUI.adaptiveCard(st) : null,
              SessionSmoothUI ? SessionSmoothUI.card(st) : null
            ),
            h(
              'details',
              { class: 'econ-dev-subpanel', ...panelAttrs(st, 'replay') },
              h('summary', {}, 'Session replay, sessions & unknowns'),
              Detail.replayCard(st),
              Detail.sessionsCard(st),
              Detail.unknownsCard(st)
            )
          )
        )
      );
    }

    function bannerCards(st) {
      const nodes = [];
      const status = st.status;
      if (status?.engineMissing) {
        nodes.push(
          h(
            'div',
            { class: 'err-box econ-banner' },
            h('b', {}, 'Gegenschlag engine binary not found. '),
            status.error || 'Build/stage gegenschlag-engine or set DEMOLAB_GEGENSCHLAG_ENGINE / settings.gegenschlagEnginePath.',
            h(
              'div',
              { class: 'econ-banner-actions' },
              h('button', { class: 'btn sm', type: 'button', onclick: () => retryStart() }, 'Retry start'),
              h(
                'button',
                {
                  class: 'btn sm',
                  type: 'button',
                  'data-econ-event': 'dependencies',
                  title: 'Check engine/version/feature dependencies locally',
                  onclick: () => openDeps('economy')
                },
                depLabel('dependencies.preflight_open_button')
              )
            )
          )
        );
      } else if (status?.phase === 'error') {
        nodes.push(
          h(
            'div',
            { class: 'err-box econ-banner' },
            h('b', {}, 'Economy sidecar error. '),
            status.error || 'The sidecar failed to start.',
            h(
              'div',
              { class: 'econ-banner-actions' },
              h('button', { class: 'btn sm', type: 'button', onclick: () => retryStart() }, 'Retry start'),
              h(
                'button',
                {
                  class: 'btn sm',
                  type: 'button',
                  'data-econ-event': 'dependencies',
                  title: 'Check engine/version/feature dependencies locally',
                  onclick: () => openDeps('economy')
                },
                depLabel('dependencies.preflight_open_button')
              )
            )
          )
        );
      } else if (status?.phase === 'restarting') {
        nodes.push(
          h(
            'div',
            { class: 'warn-box econ-banner' },
            `Gegenschlag engine is restarting${status.restart?.attempt ? ` (attempt ${status.restart.attempt})` : ''}… ${status.error || ''}`
          )
        );
      } else if (!status && st.loading) {
        nodes.push(h('div', { class: 'info-box econ-banner' }, spinner(16), ' Starting Gegenschlag sidecar…'));
      }
      if (st.error) nodes.push(h('div', { class: 'err-box econ-banner' }, st.error));
      if (st.notice) nodes.push(h('div', { class: 'info-box econ-banner' }, st.notice));
      if (st.shaped?.conflicts?.length) {
        nodes.push(
          h(
            'div',
            { class: 'warn-box econ-banner' },
            ...st.shaped.conflicts.map((line, index) => h('div', { key: `c${index}` }, `Conflict: ${line}`))
          )
        );
      }
      return nodes;
    }

    function sessionStrip(st) {
      const shaped = st.shaped;
      const session = shaped?.session || {};
      const gsi = st.status?.gsi || {};
      const sessionId = session.sessionId || shaped?.sessionId || gsi.sessionId || st.status?.sessionId || '';
      const map = session.map || shaped?.match?.map || '';
      const payloadCount = shaped?.gsi?.payloadCount ?? session.payloadCount ?? gsi.payloadCount;
      const lastPayloadAtMs = shaped?.gsi?.lastPayloadAtMs ?? session.lastPayloadAtMs ?? gsi.lastPayloadAtMs;
      const currentSessionId = sessionId || '';
      const activeSessions = st.sessions.filter(
        item => item && (item.active === true || (currentSessionId && item.sessionId === currentSessionId))
      );
      const lastSession = activeSessions[0] || st.sessions[0] || null;
      const shownSession = sessionId ? sessionId : lastSession?.sessionId || '';
      const age = lastPayloadAtMs !== null && lastPayloadAtMs !== undefined && Shape ? Shape.formatAge(lastPayloadAtMs) : '—';
      return h(
        'div',
        { class: 'econ-session-strip card' },
        h(
          'div',
          { class: 'econ-session-main' },
          h('span', { class: 'econ-session-label' }, 'Session'),
          h('b', {}, shownSession || 'No session yet'),
          map ? h('span', { class: 'econ-session-meta' }, `${displayMap(map)}${session.mode ? ` · ${session.mode}` : ''}`) : null,
          h('span', { class: 'econ-session-meta' }, `Payloads ${payloadCount ?? 0}`),
          h('span', { class: 'econ-session-meta' }, `Last payload ${age}`),
          h('span', { class: 'econ-session-meta' }, `Port ${gsi.port ?? (st.config.port || '—')}`)
        ),
        h(
          'button',
          {
            class: 'btn sm',
            type: 'button',
            disabled: st.sessionsLoading,
            onclick: () => {
              loadSessions().then(() => paint());
            }
          },
          st.sessionsLoading ? spinner(12) : null,
          'Sessions'
        )
      );
    }

    function gsiCard(st) {
      const status = st.status || {};
      const gsi = status.gsi || {};
      const portValue = st.config.port || (gsi.port !== undefined && gsi.port !== null ? String(gsi.port) : '3791');
      const configure = () => configureGsi();
      return h(
        'section',
        { class: 'card econ-card econ-gsi-card' },
        h('div', { class: 'econ-card-head' }, h('h3', {}, 'GSI setup & connection'), statusPill(st)),
        h(
          'div',
          { class: 'desc' },
          'The sidecar owns its own local-only GSI listener and gamestate_integration_Gegenschlag.cfg (default port 3791). Gegenschlag training GSI on port 3790 is untouched. The GSI token is never shown, logged, or sent to this window.'
        ),
        kvRow(
          'Listener',
          status.running ? (gsi.running === false ? 'Stopped' : `Running${status.phase === 'running' ? '' : '…'}`) : 'Offline',
          null
        ),
        kvRow('Port', gsi.port ?? portValue, null),
        kvRow('Bound address', gsi.boundAddr || (gsi.port ? `127.0.0.1:${gsi.port}` : 'Unknown'), null),
        kvRow('Config file', gsi.cfgPath || 'Not written yet', null),
        kvRow('Config installed', typeof gsi.cfgInstalled === 'boolean' ? (gsi.cfgInstalled ? 'Yes' : 'No') : 'Unknown', null),
        kvRow(
          'Matches current settings',
          typeof gsi.cfgMatchesCurrent === 'boolean' ? (gsi.cfgMatchesCurrent ? 'Yes' : 'No') : 'Unknown',
          null
        ),
        kvRow('CS2 restarted needed', gsi.requiresCs2Restart ? 'Yes — restart CS2' : 'No', null),
        kvRow('Connected to CS2', typeof gsi.connected === 'boolean' ? (gsi.connected ? 'Yes' : 'No') : 'Unknown', null),
        kvRow('Last payload', gsi.lastPayloadAtMs ? `${Shape ? Shape.formatAge(gsi.lastPayloadAtMs) : '—'}` : 'None yet', null),
        kvRow('Payloads received', gsi.payloadCount ?? 0, null),
        kvRow('Local player SteamID', gsi.localPlayerSteamId || 'Unknown', null),
        kvRow('Observer mode', gsi.observerMode === true ? 'On (spectator profile)' : 'Off', null),
        kvRow(
          'Calibration',
          status.engine?.calibration?.version
            ? `${status.engine.calibration.version} (${status.engine.calibration.source || 'builtin'})`
            : '',
          null
        ),
        kvRow(
          'Session retention',
          status.engine?.retention
            ? status.engine.retention.maxSessions === null || status.engine.retention.maxSessions === undefined
              ? 'Keep all local sessions'
              : `Max ${status.engine.retention.maxSessions} sessions (oldest ended pruned)`
            : '',
          null
        ),
        gsi.requiresCs2Restart
          ? h(
              'div',
              { class: 'warn-box' },
              'Restart CS2 to load the GSI config. CS2 only reads gamestate_integration_*.cfg files when it starts.'
            )
          : null,
        h(
          'div',
          { class: 'econ-config-grid' },
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'GSI port'),
            h('input', {
              type: 'number',
              min: '1',
              max: '65535',
              step: '1',
              value: portValue,
              'data-econ-focus': 'gsi.port',
              disabled: !!st.busy,
              oninput: event => {
                const current = store();
                current.config.port = event.target.value;
                current.configTouched = true;
              }
            })
          ),
          h(
            'label',
            { class: 'econ-check' },
            h('input', {
              type: 'checkbox',
              checked: !!st.config.observerMode,
              'data-econ-focus': 'gsi.observerMode',
              disabled: !!st.busy,
              onchange: event => {
                const current = store();
                current.config.observerMode = event.target.checked;
                current.configTouched = true;
              }
            }),
            'Observer mode (spectator profile)'
          )
        ),
        h(
          'div',
          { class: 'hint' },
          'Observer mode enables spectator-oriented sections that can be empty in normal live play. Keep it off unless you are testing with an observer/spectator setup.'
        ),
        h(
          'div',
          { class: 'econ-card-actions' },
          h(
            'button',
            { class: 'btn primary', type: 'button', disabled: !!st.busy || status.phase !== 'running', onclick: configure },
            st.busy === 'configure' ? spinner(14) : null,
            'Install / repair GSI config'
          ),
          h(
            'button',
            {
              class: 'btn',
              type: 'button',
              disabled: !!st.busy || status.phase !== 'running',
              onclick: () => configureGsi({ port: undefined, observerMode: false })
            },
            'Repair with defaults'
          ),
          h(
            'button',
            {
              class: 'btn',
              type: 'button',
              disabled: !!st.busy || status.phase !== 'running',
              title: 'Remove only gamestate_integration_Gegenschlag.cfg (never the Gegenschlag training GSI config).',
              onclick: () => uninstallGsi()
            },
            st.busy === 'uninstall' ? spinner(14) : null,
            'Uninstall GSI config'
          )
        ),
        h('div', { class: 'hint' }, `CS2 folder: ${status.csgoDir || status.cs2Dir || 'Not found — set the CS2 folder in Settings.'}`)
      );
    }

    function localCard(st) {
      const shaped = st.shaped;
      if (!shaped) {
        return h(
          'section',
          { class: 'card econ-card econ-local-card' },
          h('div', { class: 'econ-card-head' }, h('h3', {}, 'Live local state'), statusPill(st)),
          h(
            'div',
            { class: 'econ-empty' },
            st.loading
              ? h('span', {}, spinner(18), ' Loading live state…')
              : 'No live GSI state yet. Install the GSI config, restart CS2, then join a match — or use manual estimates for team/enemy info.'
          )
        );
      }
      const match = shaped.match;
      const local = shaped.local;
      const scoreText = `${match.score.t ?? '?'} : ${match.score.ct ?? '?'}`;
      const weapons = local.weapons.length ? local.weapons.map(w => Shape.weaponLabel(w)).join(', ') : '';
      const lossText =
        match.sideLossStreak !== null && match.sideLossStreak !== undefined
          ? `${match.sideLossStreak}`
          : match.lossStreak?.sideValue !== null && match.lossStreak?.sideValue !== undefined
            ? `${match.lossStreak.sideValue}`
            : '';
      return h(
        'section',
        { class: 'card econ-card econ-local-card' },
        h('div', { class: 'econ-card-head' }, h('h3', {}, 'Live local state'), badges(local.info)),
        local.watching === true
          ? h(
              'div',
              { class: 'warn-box' },
              'Spectating another player — the local player’s live state may be stale. The sidecar tracks the local anchor by provider SteamID.'
            )
          : null,
        local.alive === false
          ? h('div', { class: 'warn-box' }, 'You are dead — showing the last known local state until you respawn or spectate.')
          : local.alive === null
            ? h('div', { class: 'info-box' }, 'Local alive/dead state is unknown.')
            : null,
        h(
          'div',
          { class: 'econ-match-strip' },
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Map'), h('b', {}, match.map ? displayMap(match.map) : 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Score (T : CT)'), h('b', {}, scoreText)),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Side'), h('b', {}, match.side || 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Round'), h('b', {}, match.round ?? 'Unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Phase'), h('b', {}, match.phase || 'unknown')),
          h('div', { class: 'econ-match-item' }, h('span', {}, 'Loss streak'), h('b', {}, lossText || 'Unknown'))
        ),
        h(
          'div',
          { class: 'econ-kv-grid' },
          kvRow('Local money', local.money !== null ? Shape.formatMoney(local.money) : '', local.fields.money),
          kvRow(
            'Equipment value',
            local.equipmentValue !== null ? Shape.formatMoney(local.equipmentValue) : '',
            local.fields.equipmentValue
          ),
          kvRow('Buy tag', local.buyTag || '', local.fields.buyTag),
          kvRow('Weapons', weapons, local.fields.weapons),
          kvRow('Health', local.health !== null ? String(local.health) : '', local.fields.health),
          kvRow('Armor', local.armor !== null ? String(local.armor) : '', local.fields.armor),
          kvRow('Helmet', local.helmet === null ? '' : local.helmet ? 'Yes' : 'No', local.fields.helmet),
          kvRow('Defuse kit', local.kit === null ? '' : local.kit ? 'Yes' : 'No', local.fields.kit),
          kvRow('Alive', local.alive === null ? '' : local.alive ? 'Yes' : 'No', local.fields.alive),
          local.roundKills !== null && local.roundKills !== undefined ? kvRow('Round kills', String(local.roundKills), null) : null,
          local.matchStats
            ? kvRow(
                'Match K/A/D',
                `${local.matchStats.kills ?? '—'} / ${local.matchStats.assists ?? '—'} / ${local.matchStats.deaths ?? '—'}`,
                null
              )
            : null
        ),
        local.loadout
          ? h(
              'div',
              { class: 'econ-loadout' },
              h('h4', {}, 'Observed loadout vs affordability'),
              h(
                'div',
                { class: 'econ-kv-grid' },
                local.loadout.actual ? kvRow('Actual loadout tag', local.loadout.actual.tag, local.loadout.actual.tagInfo) : null,
                local.loadout.actual
                  ? kvRow(
                      'Actual primaries / utility',
                      `${local.loadout.actual.primaryCount ?? '—'} / ${local.loadout.actual.utilityCount ?? '—'}`,
                      null
                    )
                  : null,
                local.loadout.affordability
                  ? kvRow('Affordability tag', local.loadout.affordability.tag, local.loadout.affordability.tagInfo)
                  : null,
                local.loadout.affordability
                  ? kvRow(
                      'Remaining full buy',
                      local.loadout.affordability.remainingFullCost !== null
                        ? Shape.formatMoney(local.loadout.affordability.remainingFullCost)
                        : '',
                      local.loadout.affordability.remainingFullInfo
                    )
                  : null,
                local.loadout.affordability
                  ? kvRow(
                      'Remaining force cost',
                      local.loadout.affordability.remainingForceCost !== null
                        ? Shape.formatMoney(local.loadout.affordability.remainingForceCost)
                        : '',
                      local.loadout.affordability.remainingForceInfo
                    )
                  : null,
                local.loadout.affordability
                  ? kvRow(
                      'Owned items',
                      local.loadout.affordability.ownedItems.length ? local.loadout.affordability.ownedItems.join(', ') : '',
                      null
                    )
                  : null
              ),
              local.loadout.actual?.assumptions?.length
                ? h(
                    'div',
                    { class: 'hint' },
                    ...local.loadout.actual.assumptions.map(item => h('div', { class: 'econ-assumption' }, `Assumption: ${item}`))
                  )
                : null,
              local.loadout.affordability?.assumptions?.length
                ? h(
                    'div',
                    { class: 'hint' },
                    ...local.loadout.affordability.assumptions.map(item => h('div', { class: 'econ-assumption' }, `Assumption: ${item}`))
                  )
                : null
            )
          : null,
        local.notes ? h('div', { class: 'econ-notes' }, h('b', {}, 'Notes: '), local.notes) : null,
        shaped.gsi.connected === false
          ? h('div', { class: 'hint' }, 'GSI payload is stale or disconnected — the values above are the last known local state.')
          : null
      );
    }

    function teamCard(team) {
      if (!team) return null;
      const isEnemy = team.isEnemy === true;
      const title = `${team.label}${team.side ? ` (${team.side})` : ''}`;
      const source = team.knownEconomy
        ? team.info
        : { ...team.info, source: 'unknown', confidence: 'unknown', sourceLabel: 'Unknown', confidenceLabel: 'Unknown' };
      return h(
        'div',
        { class: `econ-team-card${isEnemy ? ' is-enemy' : ''}` },
        h(
          'div',
          { class: 'econ-team-head' },
          h('b', {}, title),
          team.score !== null && team.score !== undefined ? h('span', { class: 'econ-team-score' }, `Score ${team.score}`) : null,
          badges(source)
        ),
        team.knownEconomy
          ? h(
              'div',
              { class: 'econ-kv-grid' },
              kvRow('Money', team.money !== null ? Shape.formatMoney(team.money) : '', team.fields.money),
              kvRow('Equipment', team.equipmentValue !== null ? Shape.formatMoney(team.equipmentValue) : '', team.fields.equipmentValue),
              kvRow('Buy tag', team.buyTag || '', team.fields.buyTag),
              kvRow('Weapons', team.weapons.length ? team.weapons.map(w => Shape.weaponLabel(w)).join(', ') : '', team.fields.weapons),
              kvRow('Armor', team.armor !== null ? String(team.armor) : '', team.fields.armor),
              kvRow('Helmet', team.helmet === null ? '' : team.helmet ? 'Yes' : 'No', team.fields.helmet),
              kvRow('Kit', team.kit === null ? '' : team.kit ? 'Yes' : 'No', team.fields.kit),
              kvRow('Alive', team.alive === null ? '' : team.alive ? 'Yes' : 'No', team.fields.alive),
              kvRow('Alive count', team.aliveCount !== null ? String(team.aliveCount) : '', team.fields.aliveCount)
            )
          : h(
              'div',
              { class: 'econ-unknown-note' },
              'Unknown — live player GSI does not expose this team’s economy. Add a manual estimate below; it will be labelled Manual and kept separate from GSI facts.'
            ),
        team.assumptions.length
          ? h('div', { class: 'hint' }, ...team.assumptions.map(item => h('div', { class: 'econ-assumption' }, `Assumption: ${item}`)))
          : null,
        team.actualBuyTag || team.affordabilityBuyTag || team.buyMetrics
          ? h(
              'div',
              { class: 'econ-team-metrics econ-kv-grid' },
              team.actualBuyTag ? kvRow('Actual loadout tag', team.actualBuyTag, team.fields?.actualBuyTag) : null,
              team.affordabilityBuyTag ? kvRow('Affordability tag', team.affordabilityBuyTag, team.fields?.affordabilityBuyTag) : null,
              team.buyMetrics
                ? kvRow(
                    'Team buy metrics',
                    `${team.buyMetrics.knownPlayers ?? '—'} known · actual ${team.buyMetrics.actualTeamTag || '—'} · afford ${team.buyMetrics.affordabilityTeamTag || '—'}`,
                    null
                  )
                : null
            )
          : null,
        team.buyMetrics?.assumptions?.length
          ? h(
              'div',
              { class: 'hint' },
              ...team.buyMetrics.assumptions.map(item => h('div', { class: 'econ-assumption' }, `Assumption: ${item}`))
            )
          : null,
        team.notes ? h('div', { class: 'econ-notes' }, h('b', {}, 'Notes: '), team.notes) : null,
        team.members?.length
          ? h(
              'div',
              { class: 'econ-members' },
              ...team.members.slice(0, 5).map(member => {
                const key = member.steamid || member.name || member.label || '';
                return h(
                  'div',
                  { class: 'econ-member' },
                  h('span', {}, member.label),
                  h(
                    'span',
                    { class: 'econ-member-vals' },
                    member.money !== null ? Shape.formatMoney(member.money) : 'money unknown',
                    ' · ',
                    member.equipmentValue !== null ? Shape.formatMoney(member.equipmentValue) : 'equip unknown',
                    member.buyTag ? ` · ${member.buyTag}` : '',
                    member.actualBuyTag ? ` · actual ${member.actualBuyTag}` : '',
                    member.affordabilityBuyTag ? ` · afford ${member.affordabilityBuyTag}` : '',
                    member.notes ? ` · Notes: ${member.notes}` : ''
                  ),
                  badges(member.info),
                  key && typeof openMemberEditor === 'function'
                    ? h(
                        'button',
                        {
                          class: 'btn sm',
                          type: 'button',
                          onclick: () => openMemberEditor(isEnemy ? 'enemyPlayer' : 'teammate', key)
                        },
                        'Edit'
                      )
                    : null
                );
              })
            )
          : null
      );
    }

    function manualForm(st) {
      const form = st.form || {};
      const set = (field, value) => {
        const current = store();
        current.form = { ...current.form, [field]: value };
        current.formDirty = true;
      };
      const target = form.target || 'local';
      const input = (field, attrs = {}) =>
        h('input', {
          'data-econ-focus': `manual.${field}`,
          type: attrs.type || 'text',
          value: form[field] ?? '',
          placeholder: attrs.placeholder || '',
          min: attrs.min,
          max: attrs.max,
          step: attrs.step,
          list: attrs.list,
          disabled: !!st.busy,
          oninput: event => set(field, event.target.value)
        });
      const choice = (field, options) =>
        h(
          'select',
          {
            'data-econ-focus': `manual.${field}`,
            disabled: !!st.busy,
            onchange: event => set(field, event.target.value)
          },
          ...options.map(([value, label]) => h('option', { value, selected: (form[field] ?? '') === value }, label))
        );
      return h(
        'div',
        { class: 'econ-manual' },
        h('h4', {}, 'Manual estimate / override'),
        h(
          'div',
          { class: 'hint' },
          'Use when team/enemy data is unavailable. GSI direct facts stay authoritative for the local player; differing manual input is shown as a conflict warning, never silently replacing GSI. Overrides are persisted by the sidecar, not in browser storage.'
        ),
        !st.shaped?.sessionId && !st.status?.sessionId
          ? h(
              'div',
              { class: 'info-box' },
              'No active session yet — manual overrides need an active session after the first GSI payload. Start CS2 with the GSI config installed and send a payload first.'
            )
          : null,
        h(
          'div',
          { class: 'econ-form-grid' },
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Target'),
            h(
              'select',
              {
                'data-econ-focus': 'manual.target',
                disabled: !!st.busy,
                onchange: event => {
                  const current = store();
                  const nextTarget = event.target.value;
                  const overrides = Shape?.shapeOverrides(current.overrides) || {};
                  current.form = Shape?.overridesToDraft(overrides, nextTarget) || { ...current.form, target: nextTarget };
                  current.formDirty = false;
                  paint();
                }
              },
              ...[
                ['local', 'Local player'],
                ['enemy', 'Enemy team estimate'],
                ['team', 'Teammate / team estimate'],
                ['teammate', 'Team member override'],
                ['enemyPlayer', 'Enemy player override']
              ].map(([value, label]) => h('option', { value, selected: target === value }, label))
            )
          ),
          target === 'teammate' || target === 'enemyPlayer'
            ? h(
                'label',
                { class: 'econ-field' },
                h('span', {}, 'Player key (SteamID or label)'),
                input('playerKey', { placeholder: 'e.g. 76561198000000002 or bob' })
              )
            : null,
          h('label', { class: 'econ-field' }, h('span', {}, 'Player / team label'), input('label', { placeholder: 'e.g. Enemy team' })),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Side'),
            choice('side', [
              ['', 'Auto / unknown'],
              ['T', 'T'],
              ['CT', 'CT']
            ])
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Money ($)'),
            input('money', { type: 'number', min: '0', step: '50', placeholder: 'e.g. 3200' })
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Equipment ($)'),
            input('equipmentValue', { type: 'number', min: '0', step: '50', placeholder: 'e.g. 2500' })
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Buy tag (lowercase, custom allowed)'),
            input('buyTag', { placeholder: 'e.g. force, customtag', list: 'econ-buy-tags' }),
            h(
              'datalist',
              { id: 'econ-buy-tags' },
              ...['eco', 'half', 'force', 'full', 'pistol'].map(value => h('option', { value }, value))
            )
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Weapons (comma separated)'),
            input('weapons', { placeholder: 'ak47, flashbang' })
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Armor (0–100)'),
            input('armor', { type: 'number', min: '0', max: '100', step: '1', placeholder: 'e.g. 100' })
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Health (0–100)'),
            input('health', { type: 'number', min: '0', max: '100', step: '1', placeholder: 'e.g. 100' })
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Helmet'),
            choice('helmet', [
              ['', 'Unknown'],
              ['yes', 'Yes'],
              ['no', 'No']
            ])
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Defuse kit'),
            choice('kit', [
              ['', 'Unknown'],
              ['yes', 'Yes'],
              ['no', 'No']
            ])
          ),
          h(
            'label',
            { class: 'econ-field' },
            h('span', {}, 'Alive'),
            choice('alive', [
              ['', 'Unknown'],
              ['yes', 'Yes'],
              ['no', 'No']
            ])
          ),
          h(
            'label',
            { class: 'econ-field econ-field-wide' },
            h('span', {}, 'Notes / assumptions'),
            input('notes', { placeholder: 'Why this estimate? e.g. enemy eco after lost pistol' })
          ),
          h(
            'label',
            { class: 'econ-field econ-field-wide' },
            h('span', {}, 'Assumptions (one per line)'),
            h('input', {
              type: 'text',
              value: form.assumptions ?? '',
              placeholder: 'e.g. enemy saved last round',
              disabled: !!st.busy,
              oninput: event => set('assumptions', event.target.value)
            })
          )
        ),
        st.shaped?.conflicts?.length
          ? h(
              'div',
              { class: 'warn-box' },
              ...st.shaped.conflicts.map((line, index) => h('div', { key: `mconf${index}` }, `Conflict: ${line}`))
            )
          : null,
        h(
          'div',
          { class: 'econ-card-actions' },
          h(
            'button',
            { class: 'btn primary', type: 'button', disabled: !!st.busy, onclick: () => applyManual() },
            st.busy === 'manual' ? spinner(14) : null,
            'Apply override'
          ),
          h('button', { class: 'btn', type: 'button', disabled: !!st.busy, onclick: () => resetManual() }, 'Reset overrides'),
          Shape?.shapeOverrides(st.overrides).count
            ? h(
                'span',
                { class: 'econ-active-overrides' },
                `Active override targets: ${Shape.shapeOverrides(st.overrides).active.join(', ')}`
              )
            : null
        )
      );
    }

    function view() {
      const st = store();
      const shaped = st.shaped;
      const companion = companionModel(st);
      const viewCompanion = companion || {
        match: null,
        enemy: { label: 'Enemy buy unknown', detail: '', tone: 'muted', known: false, caveats: [] },
        own: { label: 'Waiting for live state', advice: '', tone: 'muted', available: false, reasons: [], caveats: [], donations: [] },
        projections: { scenarioCards: [] },
        estimates: { items: [], source: 'none' },
        forecast: { item: null },
        unified: { available: false, teams: [], round: null },
        forecastScoreboard: { available: false, source: 'none', teams: [], round: null, horizon: 1 },
        context: { notes: [] },
        statusPills: [],
        state: { state: 'loading', title: 'Connecting to the Economy sidecar…', detail: '' }
      };
      return h(
        'div',
        { class: 'page econ-page econ-companion-page' },
        pageHead(st, viewCompanion),
        statusPillsRow(viewCompanion, st),
        ...bannerCards(st),
        sessionStrip(st),
        st.loading && !shaped && !st.status?.engineMissing
          ? h('div', { class: 'info-box econ-loading' }, spinner(16), ' Connecting to the Economy sidecar…')
          : null,
        companionHero(st, viewCompanion),
        viewCompanion.state?.state === 'ready' && viewCompanion.match ? unifiedScoreboardCard(viewCompanion) : null,
        viewCompanion.state?.state === 'ready' && viewCompanion.match ? forecastScoreboardCard(viewCompanion) : null,
        viewCompanion.state?.state === 'ready' && viewCompanion.match
          ? h(
              'div',
              { class: 'econ-secondary-grid' },
              projectionSnapshotCard(viewCompanion),
              liveEstimatesCard(viewCompanion),
              localSummaryCard(st)
            )
          : null,
        devPanels(st),
        h(
          'div',
          { class: 'hint econ-footnote' },
          POLL_NOTE,
          ' No click-through overlay, input simulation, or hidden network calls; the sidecar is local-only and owns the GSI listener/cfg.'
        )
      );
    }

    const Detail = EconomyLiveDetail.create({
      badges,
      kvRow,
      statusPill,
      store,
      paint,
      displayMap,
      openReplay,
      closeReplay,
      openMemberEditor,
      useForSmooth: sessionId => sessionSmooth?.setSession?.(sessionId)
    });

    return {
      badges,
      kvRow,
      statusPill,
      pageHead,
      bannerCards,
      sessionStrip,
      gsiCard,
      localCard,
      teamCard,
      manualForm,
      view,
      detail: Detail
    };
  }

  return { create, POLL_NOTE };
})();

if (typeof globalThis !== 'undefined') globalThis.EconomyLiveSections = EconomyLiveSections;
if (typeof module !== 'undefined' && module.exports) module.exports = EconomyLiveSections;
