/* global state, DependencyModel, DependencyActions, hL, loc, trKey, icon, ICONS, modal, closeModal, toast, renderStatus, copyText, renderDetail */
'use strict';

// Dependency Center renderer (top-bar chips + popover + Settings card body). Uses keyed localization
// descriptors (`loc`/`hL`) for new copy; dynamic version/path/source values stay raw data strings.
const DependencyUI = (() => {
  const d = () => state.dependencies || {};
  const tr = (key, vars) => (typeof trKey === 'function' ? trKey(key, vars) : key);
  const locValue = key => (typeof loc === 'function' ? loc(key) : key);
  const modelFor = () => DependencyModel.model(d().data, state.env);
  const setChildren = (el, nodes) => {
    if (!el) return;
    const clean = (Array.isArray(nodes) ? nodes : []).filter(node => node !== null && node !== undefined && node !== false);
    if (typeof el.replaceChildren === 'function') el.replaceChildren(...clean);
    else el.children = clean;
  };
  const classToggle = (el, name, on) => {
    if (el?.classList) el.classList.toggle(name, !!on);
  };
  const setAttr = (el, name, value) => {
    if (typeof el?.setAttribute === 'function') el.setAttribute(name, value);
  };
  const stringOf = value => (value === undefined || value === null ? '' : String(value).trim());
  const uiLocale = () => {
    if (typeof UI_LOCALE !== 'undefined') return UI_LOCALE;
    if (typeof I18n !== 'undefined' && I18n.language === 'hu') return 'hu-HU';
    return 'en-GB';
  };
  const timeText = date => {
    try {
      return date.toLocaleTimeString(uiLocale(), { hour: '2-digit', minute: '2-digit', second: '2-digit' });
    } catch {
      return date.toLocaleTimeString();
    }
  };

  function mergedErrors(model) {
    return { ...(model.errors || {}), ...(d().lastErrors || {}) };
  }

  function detailRow(labelKey, value, cls = '') {
    if (!stringOf(value)) return null;
    return hL(
      'div',
      { class: `dep-detail ${cls}`.trim() },
      hL('span', { class: 'dep-k' }, locValue(labelKey)),
      hL('span', { class: 'mono' }, String(value))
    );
  }

  function detailOpen(key) {
    const list = d().detailsOpen;
    return Array.isArray(list) && list.includes(key);
  }

  function setDetailOpen(key, open) {
    const ui = d();
    const list = Array.isArray(ui.detailsOpen) ? ui.detailsOpen : [];
    if (open) {
      if (!list.includes(key)) ui.detailsOpen = [...list, key];
    } else if (list.includes(key)) {
      ui.detailsOpen = list.filter(item => item !== key);
    }
  }

  function setDisabled(node, disabled) {
    if (!node) return;
    if (node.attrs && typeof node.attrs === 'object') {
      if (disabled) node.attrs.disabled = true;
      else delete node.attrs.disabled;
    }
    try {
      if (typeof node.setAttribute === 'function') {
        if (disabled) node.setAttribute('disabled', '');
        else if (typeof node.removeAttribute === 'function') node.removeAttribute('disabled');
      }
      node.disabled = !!disabled;
    } catch {}
  }

  function conciseErrorNodes(value, attrs = {}) {
    const full = stringOf(value);
    if (!full) return [];
    const short = DependencyModel.conciseText(full, 120);
    const nodes = [hL('div', { class: 'dep-error', ...attrs }, short)];
    if (short !== full) {
      nodes.push(
        hL(
          'details',
          { class: 'dep-details dep-error-details' },
          hL('summary', { class: 'dep-details-summary' }, locValue('dependencies.label_details')),
          hL('div', { class: 'mono' }, full)
        )
      );
    }
    return nodes;
  }

  function actionableIds(model) {
    return (model?.states || []).filter(state => DependencyModel.isActionable(state, model.capabilities)).map(state => state.id);
  }

  function selectionInfo(model) {
    const ui = d();
    const validIds = actionableIds(model);
    const valid = new Set(validIds);
    if (!Array.isArray(ui.selection)) {
      ui.selection = (model?.states || []).filter(state => valid.has(state.id) && !state.optional).map(state => state.id);
    } else {
      ui.selection = ui.selection.filter(id => valid.has(id));
    }
    return { selected: new Set(ui.selection), validIds, valid };
  }

  function setSelection(ids) {
    d().selection = [...new Set((Array.isArray(ids) ? ids : []).filter(id => typeof id === 'string' && id))];
    renderAll();
  }

  function updateSelection(id, checked) {
    const ui = d();
    const current = Array.isArray(ui.selection) ? ui.selection : [];
    const next = checked ? [...current, id] : current.filter(item => item !== id);
    setSelection(next);
  }

  function bulkActionInfo(states) {
    const types = new Set(states.map(state => state.action?.type).filter(Boolean));
    if (types.size === 1 && types.has('update')) return { labelKey: 'dependencies.action_update_selected' };
    if (types.size === 1 && types.has('install')) return { labelKey: 'dependencies.action_install_selected' };
    return { labelKey: 'dependencies.action_install_update_selected' };
  }

  function badgeNode(state, errors) {
    const info = DependencyModel.badge(state, errors);
    return hL('span', { class: `pill ${info.kind}`, 'data-dep-pill': state.id }, info.text);
  }

  function metaNodes(state) {
    const nodes = [];
    const add = (text, cls = '') => {
      if (text) nodes.push(hL('span', { class: `dep-meta-item ${cls}`.trim() }, String(text)));
    };
    add(DependencyModel.provenanceText(state), 'dep-provenance');
    if (state.version) add(tr('dependencies.label_pinned', { version: state.version }));
    const installed = state.installed?.version || state.probe?.version || '';
    if (installed) add(tr('dependencies.label_installed', { version: installed }));
    if (state.probe?.versionUnverified) add(tr('dependencies.status_unknown_version'), 'dep-unverified');
    const size = DependencyModel.formatSize(state.pinned?.size);
    if (size) add(size);
    if (state.license) add(tr('dependencies.label_license', { license: state.license }));
    if (Array.isArray(state.featureGates) && state.featureGates.length) {
      add(tr('dependencies.label_features', { features: state.featureGates.join(', ') }));
    }
    return nodes;
  }

  function detailNodes(state, model) {
    const nodes = [];
    const source = detailRow('dependencies.label_source', state.source);
    if (source) nodes.push(source);
    if (state.pinned?.url && state.pinned.url !== state.source) {
      const url = detailRow('dependencies.label_download', state.pinned.url);
      if (url) nodes.push(url);
    }
    if (state.pinned?.sha256) {
      const sha = detailRow('dependencies.label_sha256', state.pinned.sha256);
      if (sha) nodes.push(sha);
    }
    const installedPath = state.installed?.path || state.probe?.path || '';
    if (installedPath) {
      const pathRow = detailRow('dependencies.label_path', installedPath);
      if (pathRow) nodes.push(pathRow);
    }
    const missing = Array.isArray(state.probe?.missingFiles) ? state.probe.missingFiles.filter(Boolean) : [];
    if (missing.length) {
      const missingRow = detailRow('dependencies.label_missing_files', missing.map(String).join(', '), 'dep-missing');
      if (missingRow) nodes.push(missingRow);
    }
    const warnings = Array.isArray(state.probe?.warnings) ? state.probe.warnings : Array.isArray(state.warnings) ? state.warnings : [];
    for (const warning of warnings) {
      nodes.push(
        hL(
          'div',
          { class: 'dep-warn' },
          hL('span', { class: 'dep-k' }, locValue('dependencies.warning_label')),
          hL('span', {}, String(warning))
        )
      );
    }
    const errors = mergedErrors(model);
    const error = DependencyModel.errorFor(state, errors);
    if (error && state.state !== 'updating') {
      nodes.push(
        hL(
          'div',
          { class: 'dep-error' },
          hL('span', { class: 'dep-k' }, locValue('dependencies.error_label')),
          hL('span', {}, String(error))
        )
      );
    }
    if (state.blocked && stringOf(state.blockedReason)) {
      nodes.push(
        hL(
          'div',
          { class: 'dep-detail dep-blocked-detail' },
          hL('span', { class: 'dep-k' }, locValue('dependencies.status_blocked_short')),
          hL('span', { class: 'mono' }, String(state.blockedReason))
        )
      );
    }
    if (
      state.delivery === 'download' &&
      ['install', 'update'].includes(state.action?.type || '') &&
      !DependencyModel.executorReady(state.executor, model.capabilities)
    ) {
      nodes.push(hL('div', { class: 'hint dep-unavailable-note' }, locValue('dependencies.action_unavailable')));
    }
    return nodes;
  }

  function progressNodes(state) {
    const ui = d();
    const local = ui.progress?.[state.id] || null;
    let op = state.operation || null;
    if (local) op = { ...(op || {}), ...local };
    if (!op || (op.phase === 'error' && !local)) return [];
    const raw = Number(op.progress);
    const percent = Number.isFinite(raw) ? Math.round(Math.max(0, Math.min(1, raw)) * 100) : null;
    const step = op.step || op.phase || '';
    const text =
      percent !== null
        ? tr('dependencies.progress_with_percent', { step: step || tr('dependencies.progress_label'), percent })
        : step
          ? tr('dependencies.progress_with_percent', { step, percent: 0 })
          : tr('dependencies.progress_label');
    const bar = hL(
      'div',
      {
        class: 'dep-progress-bar',
        role: 'progressbar',
        'aria-valuemin': '0',
        'aria-valuemax': '100',
        ...(percent !== null ? { 'aria-valuenow': String(percent) } : {})
      },
      hL('span', { class: 'dep-progress-fill', style: { width: `${percent ?? 0}%` } })
    );
    const logs = Array.isArray(ui.logs?.[state.id]) ? ui.logs[state.id] : [];
    return [
      hL(
        'div',
        { class: 'dep-progress' },
        hL('div', { class: 'hint' }, text),
        bar,
        logs.length
          ? hL(
              'div',
              { class: 'dep-logs' },
              hL('div', { class: 'dep-k' }, locValue('dependencies.log_title')),
              ...logs.map(line => hL('div', { class: 'mono' }, String(line)))
            )
          : null
      )
    ].filter(Boolean);
  }

  function actionNodes(state, model, outcome) {
    const ui = d();
    const busy = !!(ui.busy || ui.checking);
    const unavailable =
      state.delivery === 'download' &&
      ['install', 'update'].includes(state.action?.type || '') &&
      !DependencyModel.executorReady(state.executor, model.capabilities);
    const nodes = [];
    for (const btn of outcome.buttons || []) {
      if (btn.kind === 'update' && (unavailable || state.blocked)) continue;
      const disabled = !!(btn.disabled || busy || state.state === 'updating');
      const label = tr(btn.labelKey, btn.labelVars);
      const attrs = {
        class: btn.kind === 'update' ? 'btn primary' : 'btn',
        type: 'button',
        'data-dep-action': btn.kind,
        'data-dep-id': state.id,
        title: btn.title || undefined
      };
      if (disabled) attrs.disabled = true;
      else {
        attrs.onclick = ev => {
          if (ev) {
            ev.preventDefault?.();
            ev.stopPropagation?.();
          }
          if (btn.onclick === 'update') DependencyActions.update([state.id]);
          else if (btn.onclick === 'check') DependencyActions.check();
          else if (btn.onclick === 'decline') DependencyActions.setDeclined(state.id, true);
          else if (btn.onclick === 'enable') DependencyActions.setDeclined(state.id, false);
        };
      }
      nodes.push(hL('button', attrs, label));
    }
    if (unavailable) {
      nodes.push(
        hL(
          'span',
          {
            class: 'dep-unavailable',
            'data-dep-unavailable': state.id,
            title: locValue('dependencies.action_unavailable')
          },
          locValue('dependencies.status_unavailable_short')
        )
      );
    }
    return nodes;
  }

  function summaryNodes(state, model, errors, outcome) {
    const nodes = [];
    const status = DependencyModel.statusLine(state, errors);
    if (status) {
      const statusClass =
        state.state === 'error' || state.state === 'blocked' || state.state === 'incompatible'
          ? 'dep-row-status dep-row-status-warn'
          : 'dep-row-status';
      nodes.push(hL('span', { class: statusClass }, status));
    }
    if (outcome.note && outcome.note !== 'dependencies.action_unavailable') {
      nodes.push(hL('span', { class: 'dep-row-note' }, locValue(outcome.note)));
    }
    if (!nodes.length) return [];
    return [hL('div', { class: 'dep-row-summary' }, ...nodes)];
  }

  function rowNode(state, model, opts = {}) {
    const ui = d();
    const errors = mergedErrors(model);
    const busy = !!(ui.busy || ui.checking);
    const outcome = DependencyModel.actionsForState(state, { busy, capabilities: model.capabilities });
    const canSelect = opts.selectable !== false && DependencyModel.isActionable(state, model.capabilities);
    const selection = opts.selectable === false ? null : selectionInfo(model);
    const selected = !!(selection && selection.selected.has(state.id));
    const detailsKey = `row:${state.id}`;
    const details = hL(
      'details',
      {
        class: 'dep-details',
        open: detailOpen(detailsKey) ? true : undefined,
        ontoggle: ev => setDetailOpen(detailsKey, !!ev?.target?.open)
      },
      hL('summary', { class: 'dep-details-summary' }, locValue('dependencies.label_details')),
      hL('div', { class: 'dep-details-body' }, hL('div', { class: 'dep-meta' }, ...metaNodes(state)), ...detailNodes(state, model))
    );
    const checkbox = canSelect
      ? hL('input', {
          type: 'checkbox',
          class: 'dep-select',
          'data-dep-select': state.id,
          'aria-label': tr('dependencies.select_item', { title: DependencyModel.titleText(state.id, state.title) }),
          checked: selected ? true : false,
          disabled: busy || state.state === 'updating' ? true : undefined,
          onchange: ev => updateSelection(state.id, !!ev?.target?.checked)
        })
      : null;
    const actions = actionNodes(state, model, outcome);
    return hL(
      'div',
      {
        class:
          `dep-row ${state.optional ? 'optional' : ''} ${state.state ? `state-${state.state}` : ''} ${opts.focused ? 'dep-focus' : ''}`.trim(),
        'data-dep-id': state.id,
        'data-state': state.state || '',
        'data-dep-cat': opts.category || '',
        'data-dep-section': opts.section || ''
      },
      hL(
        'div',
        { class: 'dep-row-main' },
        checkbox,
        hL(
          'div',
          { class: 'dep-row-body' },
          hL(
            'div',
            { class: 'dep-row-head' },
            hL(
              'div',
              { class: 'dep-title' },
              hL('strong', {}, DependencyModel.titleLoc(state.id, state.title)),
              state.optional ? hL('span', { class: 'dep-badge' }, locValue('dependencies.label_optional')) : null,
              badgeNode(state, errors)
            ),
            actions.length ? hL('div', { class: 'dep-actions' }, ...actions) : null
          ),
          ...summaryNodes(state, model, errors, outcome)
        )
      ),
      ...progressNodes(state),
      details
    );
  }

  function overallInfo(model) {
    const summary = model.summary || {};
    const count = Number(summary.attentionCount || 0);
    if (summary.overall === 'updating') return { kind: 'busy', text: tr('dependencies.center_overall_updating') };
    if (count > 0) return { kind: 'warn', text: tr('dependencies.center_overall_attention', { count }) };
    return { kind: 'ok', text: tr('dependencies.center_overall_ready') };
  }

  function headerNodes(model, { popover = false, selected = new Set(), selectable = [] } = {}) {
    const ui = d();
    const overall = overallInfo(model);
    const release = model.release?.version ? tr('dependencies.center_release', { version: model.release.version }) : '';
    const checkedAt = model.checkedAt ? new Date(model.checkedAt) : null;
    const checkedText =
      checkedAt && !Number.isNaN(checkedAt.getTime()) ? tr('dependencies.center_checked_at', { time: timeText(checkedAt) }) : '';
    const busy = !!(ui.loading || ui.checking || ui.busy);
    const selectedStates = (model.states || []).filter(state => selected.has(state.id));
    const buttons = [
      hL(
        'button',
        {
          class: 'btn',
          type: 'button',
          'data-dep-action': 'check',
          disabled: busy ? true : undefined,
          onclick: () => DependencyActions.check()
        },
        ui.checking ? tr('dependencies.action_checking') : tr('dependencies.action_check')
      )
    ];
    if (model.releaseUpdate?.changed) {
      buttons.push(
        hL(
          'button',
          {
            class: 'btn',
            type: 'button',
            'data-dep-action': 'release-notes',
            disabled: ui.busy ? true : undefined,
            onclick: () => showReleaseUpdate()
          },
          tr('dependencies.action_release_notes', { version: model.releaseUpdate.currentRelease || model.release?.version || '?' })
        )
      );
    }
    if (selectedStates.length) {
      const bulk = bulkActionInfo(selectedStates);
      buttons.push(
        hL(
          'button',
          {
            class: 'btn primary',
            type: 'button',
            'data-dep-action': 'confirm-update',
            disabled: ui.busy ? true : undefined,
            onclick: () => confirmUpdate([...selected])
          },
          tr(bulk.labelKey, { count: selectedStates.length })
        )
      );
    } else if (selectable.length) {
      buttons.push(
        hL(
          'button',
          {
            class: 'btn',
            type: 'button',
            'data-dep-action': 'select-all',
            disabled: ui.busy ? true : undefined,
            onclick: () => setSelection(selectable)
          },
          tr('dependencies.action_select_all')
        )
      );
    }
    buttons.push(
      hL(
        'button',
        {
          class: 'btn',
          type: 'button',
          'data-dep-action': 'copy-diagnostics',
          onclick: () => copyDiagnostics(model)
        },
        tr('dependencies.action_copy_diagnostics')
      )
    );
    if (popover) {
      buttons.push(
        hL(
          'button',
          {
            class: 'icon-btn dep-close',
            type: 'button',
            title: tr('dependencies.center_close'),
            'aria-label': tr('dependencies.center_close'),
            onclick: () => DependencyActions.closePopover()
          },
          icon(ICONS.x)
        )
      );
    }
    return [
      hL(
        'div',
        { class: 'dep-head' },
        hL(
          'div',
          { class: 'dep-heading' },
          popover ? hL('h3', {}, locValue('dependencies.center_title')) : null,
          hL(
            'div',
            { class: 'dep-sub' },
            ...(release ? [hL('span', {}, release)] : []),
            ...(checkedText ? [hL('span', {}, ` · ${checkedText}`)] : [])
          ),
          hL('span', { class: `pill ${overall.kind}`, 'data-dep-overall': overall.kind }, overall.text)
        ),
        hL('div', { class: 'dep-head-actions' }, ...buttons)
      )
    ];
  }

  function selectionBarNodes(model, selected, validIds) {
    if (!validIds.length) return [];
    const chosen = (model.states || []).filter(state => selected.has(state.id));
    const bytes = chosen.reduce((sum, state) => sum + (Number(state.pinned?.size) || 0), 0);
    const summary = chosen.length
      ? tr('dependencies.onboarding_selected', { count: chosen.length, size: DependencyModel.formatSize(bytes) || '0 KB' })
      : locValue('dependencies.selected_none_hint');
    const actions = [];
    const allSelected = validIds.every(id => selected.has(id));
    if (!allSelected) {
      actions.push(
        hL(
          'button',
          {
            class: 'btn sm',
            type: 'button',
            'data-dep-action': 'select-all',
            onclick: () => setSelection(validIds)
          },
          tr('dependencies.action_select_all')
        )
      );
    }
    if (chosen.length) {
      actions.push(
        hL(
          'button',
          {
            class: 'btn sm',
            type: 'button',
            'data-dep-action': 'clear-selection',
            onclick: () => setSelection([])
          },
          tr('dependencies.action_clear_selection')
        )
      );
    }
    return [
      hL(
        'div',
        { class: 'dep-selection-bar' },
        hL('span', { class: 'dep-selection-summary', 'data-dep-selection-summary': 'true' }, summary),
        actions.length ? hL('div', { class: 'dep-selection-actions' }, ...actions) : null
      )
    ];
  }

  function bodyNodes(model, { popover = false } = {}) {
    const ui = d();
    if (!model.ready) {
      if (ui.loading) return [hL('div', { class: 'dep-empty' }, locValue('dependencies.center_loading'))];
      if (ui.error) {
        return [
          hL(
            'div',
            { class: 'dep-empty dep-error' },
            tr('dependencies.center_error', { error: ui.error }),
            hL(
              'button',
              { class: 'btn', type: 'button', onclick: () => DependencyActions.load({ force: true }) },
              tr('dependencies.action_check')
            )
          )
        ];
      }
      return [hL('div', { class: 'dep-empty' }, locValue('dependencies.center_empty'))];
    }
    const selection = selectionInfo(model);
    const nodes = [...headerNodes(model, { popover, selected: selection.selected, selectable: selection.validIds })];
    if (ui.error) nodes.push(hL('div', { class: 'dep-error' }, tr('dependencies.center_error', { error: ui.error })));
    nodes.push(...selectionBarNodes(model, selection.selected, selection.validIds));
    const focus = popover ? d().focus : 'all';
    const categoryById = new Map();
    for (const group of model.groups || []) {
      for (const item of group.states || []) categoryById.set(item.id, group.id);
    }
    const sections = Array.isArray(model.sections) && model.sections.length ? model.sections : model.groups || [];
    for (const section of sections) {
      const focused = focus !== 'all' && section.states.some(state => categoryById.get(state.id) === focus);
      nodes.push(
        hL(
          'section',
          {
            class: `dep-group dep-group-${section.id} ${focused ? 'dep-focus' : ''}`.trim(),
            'data-dep-group': section.id,
            'data-dep-section': section.id
          },
          hL('h4', {}, locValue(section.titleKey), hL('span', { class: 'dep-group-count' }, String(section.states.length))),
          ...section.states.map(state =>
            rowNode(state, model, {
              section: section.id,
              category: categoryById.get(state.id) || '',
              focused: focus !== 'all' && categoryById.get(state.id) === focus
            })
          )
        )
      );
    }
    nodes.push(hL('div', { class: 'dep-consent' }, locValue('dependencies.consent_note')));
    return nodes;
  }

  function renderTopbar(el, currentState) {
    if (!el) return;
    const model = DependencyModel.model(d().data, currentState?.env);
    const ui = d();
    const chips = model.chips.map(chip => {
      const expanded = ui.open && (ui.opener ? ui.opener === chip.id : ui.focus === chip.focus);
      const attrs = {
        class: `dep-chip dep-chip-${chip.id}`,
        type: 'button',
        'data-chip': chip.id,
        'aria-haspopup': 'dialog',
        'aria-controls': 'dependencyCenter',
        'aria-expanded': expanded ? 'true' : 'false',
        'aria-label': chip.title,
        title: chip.title
      };
      const children = [hL('span', { class: `dot ${chip.kind}` }), hL('span', { class: 'dep-chip-label' }, locValue(chip.labelKey))];
      if (chip.count > 0) children.push(hL('span', { class: 'dep-chip-count' }, String(chip.count)));
      if (chip.id === 'deps' && Array.isArray(chip.miniDots)) {
        children.push(
          hL(
            'span',
            { class: 'dep-mini-dots', 'aria-hidden': 'true' },
            ...chip.miniDots.map(dot => hL('span', { class: `dep-mini-dot dot ${dot.kind}`, 'data-mini-chip': dot.id }))
          )
        );
      }
      return hL(
        'button',
        {
          ...attrs,
          onclick: ev => {
            ev?.preventDefault?.();
            ev?.stopPropagation?.();
            DependencyActions.togglePopover(chip.focus, chip.id);
          }
        },
        ...children
      );
    });
    setAttr(el, 'aria-label', tr('dependencies.chips_label'));
    setChildren(el, chips);
  }

  function popoverFocusSel(el) {
    if (!el) return null;
    const select = el.getAttribute?.('data-dep-select') || el.dataset?.depSelect || el.attrs?.['data-dep-select'] || '';
    if (select) return `[data-dep-select="${select}"]`;
    const action = el.getAttribute?.('data-dep-action') || el.dataset?.depAction || el.attrs?.['data-dep-action'] || '';
    const id = el.getAttribute?.('data-dep-id') || el.dataset?.depId || el.attrs?.['data-dep-id'] || '';
    if (action) {
      return id ? `[data-dep-action="${action}"][data-dep-id="${id}"]` : `[data-dep-action="${action}"]`;
    }
    if (el.id) return `#${el.id}`;
    return null;
  }

  function renderPopover() {
    const center = typeof document !== 'undefined' && document.querySelector ? document.querySelector('#dependencyCenter') : null;
    if (!center) return;
    const ui = d();
    const wasHidden = center.classList?.contains?.('hidden') !== false;
    if (!ui.open) {
      classToggle(center, 'hidden', true);
      setAttr(center, 'aria-hidden', 'true');
      return;
    }
    const opening = wasHidden;
    const doc = typeof document !== 'undefined' ? document : null;
    const activeBefore = doc?.activeElement || null;
    let focusSel = null;
    if (!opening && activeBefore && center.contains?.(activeBefore)) focusSel = popoverFocusSel(activeBefore);
    classToggle(center, 'hidden', false);
    setAttr(center, 'aria-hidden', 'false');
    setAttr(center, 'aria-label', tr('dependencies.center_title'));
    setAttr(center, 'tabindex', '-1');
    const model = modelFor();
    const nodes = bodyNodes(model, { popover: true });
    setChildren(center, nodes);
    const focus = ui.focus;
    if (opening) {
      try {
        const first =
          center.querySelector?.('.dep-close') ||
          center.querySelector?.('button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])');
        (first || center).focus?.({ preventScroll: true });
      } catch {}
      if (focus && focus !== 'all') {
        try {
          const target =
            center.querySelector?.(`.dep-row[data-dep-cat="${focus}"]`) || center.querySelector?.(`.dep-group[data-dep-group="${focus}"]`);
          target?.scrollIntoView?.({ block: 'start' });
        } catch {}
      }
    } else if (focusSel) {
      try {
        center.querySelector?.(focusSel)?.focus?.({ preventScroll: true });
      } catch {}
    }
  }

  function settingsCard() {
    return hL('div', { class: 'dep-center dep-center-card', id: 'settingsDependenciesBody' }, ...bodyNodes(modelFor(), { popover: false }));
  }

  function updateSettingsCard() {
    const body = typeof document !== 'undefined' && document.querySelector ? document.querySelector('#settingsDependenciesBody') : null;
    if (!body) return;
    const active = typeof document !== 'undefined' ? document.activeElement : null;
    const focusSel = active && body.contains?.(active) ? popoverFocusSel(active) : null;
    setChildren(body, bodyNodes(modelFor(), { popover: false }));
    if (focusSel) {
      try {
        body.querySelector?.(focusSel)?.focus?.({ preventScroll: true });
      } catch {}
    }
  }

  let activeGeometryConsent = null;

  function renderAll() {
    if (typeof renderStatus === 'function') renderStatus();
    else renderTopbar(typeof document !== 'undefined' && document.querySelector ? document.querySelector('#status') : null, state);
    renderPopover();
    updateSettingsCard();
    if (activeGeometryConsent) activeGeometryConsent.update();
    globalThis.DependencyPreflight?.updateActive?.();
    maybeAutoDialogs();
  }

  function modalBusy() {
    if (typeof document === 'undefined' || typeof document.querySelector !== 'function') return false;
    try {
      const overlay = document.querySelector('#overlay');
      return !!overlay && typeof overlay.classList?.contains === 'function' && !overlay.classList.contains('hidden');
    } catch {
      return false;
    }
  }

  function maybeAutoDialogs() {
    const ui = d();
    if (!ui.data || typeof modal !== 'function' || modalBusy()) return;
    const model = modelFor();
    if (model.onboarding?.pending && !ui.onboardingShown) {
      ui.onboardingShown = true;
      showOnboarding();
      return;
    }
    if (model.releaseUpdate?.pending && !ui.releaseShown) {
      ui.releaseShown = true;
      showReleaseUpdate();
    }
  }

  function itemMetaLine(item, { fromVersion = '', toVersion = '', added = false } = {}) {
    const parts = [];
    const before = stringOf(fromVersion);
    const after = stringOf(toVersion);
    if (before && after) parts.push(`${before} → ${after}`);
    else if (after) parts.push(tr('dependencies.label_pinned', { version: after }));
    const size = DependencyModel.formatSize(item.size);
    if (size) parts.push(size);
    if (typeof item.license === 'string' && item.license.trim()) {
      parts.push(tr('dependencies.label_license', { license: item.license.trim() }));
    }
    if (item.executor === 'builtin-download') parts.push(tr('dependencies.provenance_download'));
    if (added) parts.push(tr('dependencies.label_new'));
    return parts.filter(Boolean).join(' · ');
  }

  function consentItemRow(item, { selected, onToggle, kind = 'download' } = {}) {
    const selectable = kind === 'download' && item.needsAction && item.available !== false && !item.blocked;
    const checkbox = selectable
      ? hL('input', {
          type: 'checkbox',
          checked: selected.has(item.id),
          'data-dep-pick': item.id,
          'aria-label': tr('dependencies.select_item', { title: DependencyModel.titleText(item.id, item.title) }),
          onchange: ev => {
            if (ev?.target?.checked) selected.add(item.id);
            else selected.delete(item.id);
            onToggle?.();
          }
        })
      : null;
    const badges = [
      item.optional ? hL('span', { class: 'dep-badge' }, locValue('dependencies.label_optional')) : null,
      item.required ? hL('span', { class: 'dep-badge dep-badge-required' }, locValue('dependencies.label_required')) : null
    ].filter(Boolean);
    const statusNodes = [];
    if (item.blocked) {
      statusNodes.push(
        hL(
          'span',
          { class: 'dep-row-status dep-row-status-warn' },
          tr('dependencies.status_blocked', {
            reason: DependencyModel.conciseText(DependencyModel.reasonText(item.blockedReason || item.reason), 84) || '?'
          })
        )
      );
    } else if (kind === 'download' && item.needsAction && item.available === false) {
      statusNodes.push(hL('span', { class: 'dep-row-status dep-row-status-warn' }, locValue('dependencies.status_unavailable_short')));
    } else if (kind === 'download' && item.state && item.state !== 'missing') {
      const info = DependencyModel.badge({ ...item, id: item.id }, {});
      if (info?.text) statusNodes.push(hL('span', { class: `pill ${info.kind}` }, info.text));
    }
    const extra = [];
    if (kind === 'bundled') extra.push(hL('span', { class: 'hint' }, locValue('dependencies.release_bundled_note')));
    if (kind === 'external' || kind === 'prerequisite')
      extra.push(hL('span', { class: 'hint' }, locValue('dependencies.action_external_note')));
    if (kind === 'download' && item.needsAction && item.available === false) {
      extra.push(hL('span', { class: 'hint' }, locValue('dependencies.status_download_unavailable')));
    }
    const detailsRows = [];
    if (stringOf(item.source)) detailsRows.push(detailRow('dependencies.label_source', item.source));
    if (stringOf(item.url) && item.url !== item.source) detailsRows.push(detailRow('dependencies.label_download', item.url));
    if (stringOf(item.sha256)) detailsRows.push(detailRow('dependencies.label_sha256', item.sha256));
    if (stringOf(item.blockedReason)) detailsRows.push(hL('div', { class: 'dep-error' }, String(item.blockedReason)));
    if (stringOf(item.error)) detailsRows.push(hL('div', { class: 'dep-error' }, String(item.error)));
    const detailNodesList = detailsRows.filter(Boolean);
    const detailsNode = detailNodesList.length
      ? hL(
          'details',
          { class: 'dep-details' },
          hL('summary', { class: 'dep-details-summary' }, locValue('dependencies.label_details')),
          hL('div', { class: 'dep-details-body' }, ...detailNodesList)
        )
      : null;
    return hL(
      'div',
      { class: `dep-confirm-row dep-consent-row ${checkbox ? '' : 'static'}`.trim(), 'data-dep-id': item.id, 'data-dep-kind': kind },
      checkbox,
      hL(
        'span',
        { class: 'dep-confirm-text' },
        hL('strong', {}, DependencyModel.titleLoc(item.id, item.title), ...badges),
        ...statusNodes,
        hL(
          'span',
          { class: 'hint' },
          itemMetaLine(item, { fromVersion: item.fromVersion, toVersion: item.toVersion || item.version, added: item.added })
        ),
        ...extra,
        detailsNode
      )
    );
  }

  function showOnboarding() {
    const model = modelFor();
    const onboarding = model.onboarding;
    if (!onboarding || !Array.isArray(onboarding.items)) return;
    d().onboardingShown = true;
    const items = onboarding.items;
    const selected = new Set(items.filter(item => item.selectedDefault && item.available !== false && !item.blocked).map(item => item.id));
    const totalNode = hL('strong', { 'data-dep-selected-total': 'true' }, '');
    let confirmBtn = null;
    const updateTotal = () => {
      const bytes = items.filter(item => selected.has(item.id)).reduce((sum, item) => sum + (Number(item.size) || 0), 0);
      const text = tr('dependencies.onboarding_selected', { count: selected.size, size: DependencyModel.formatSize(bytes) || '0 KB' });
      if (totalNode) totalNode.textContent = text;
      setDisabled(confirmBtn, selected.size === 0);
    };
    const requiredItems = items.filter(item => !item.optional);
    const optionalItems = items.filter(item => item.optional);
    const sections = [];
    const pushSection = (key, titleKey, list) => {
      if (!list.length) return;
      sections.push(
        hL(
          'div',
          { class: 'dep-onboarding-section', 'data-dep-onboarding-group': key },
          hL('h4', {}, locValue(titleKey)),
          hL(
            'div',
            { class: 'dep-confirm-list' },
            ...list.map(item => consentItemRow(item, { selected, onToggle: updateTotal, kind: 'download' }))
          )
        )
      );
    };
    if (!items.length) {
      sections.push(hL('div', { class: 'dep-empty' }, locValue('dependencies.onboarding_nothing')));
    } else {
      pushSection('required', 'dependencies.onboarding_required_title', requiredItems);
      pushSection('optional', 'dependencies.group_optional', optionalItems);
    }
    confirmBtn = hL(
      'button',
      {
        class: 'btn primary',
        type: 'button',
        'data-dep-action': 'onboarding-install',
        onclick: async () => {
          const chosen = items.filter(item => selected.has(item.id)).map(item => item.id);
          closeModal?.();
          DependencyActions.closeOnboarding();
          if (chosen.length) await DependencyActions.update(chosen);
          await DependencyActions.setPreference({ onboarded: true });
        }
      },
      tr('dependencies.onboarding_confirm')
    );
    const content = hL(
      'div',
      { class: 'dep-dialog dep-onboarding', 'data-dep-dialog': 'onboarding' },
      hL('h3', {}, tr('dependencies.onboarding_title', { version: model.release?.version || '?' })),
      hL(
        'div',
        { class: 'dep-dialog-body' },
        hL('div', { class: 'desc' }, tr('dependencies.onboarding_desc')),
        hL('div', { class: 'dep-onboarding-section' }, hL('h4', {}, locValue('dependencies.onboarding_available')), ...sections),
        hL('div', { class: 'dep-consent' }, locValue('dependencies.consent_note'))
      ),
      hL('div', { class: 'dep-dialog-foot' }, totalNode),
      hL(
        'div',
        { class: 'dep-confirm-actions' },
        hL(
          'button',
          {
            class: 'btn',
            type: 'button',
            'data-dep-action': 'onboarding-skip',
            onclick: async () => {
              closeModal?.();
              DependencyActions.closeOnboarding();
              await DependencyActions.setPreference({ onboarded: true });
            }
          },
          tr('dependencies.onboarding_skip')
        ),
        confirmBtn
      )
    );
    updateTotal();
    modal(content);
  }

  function showReleaseUpdate() {
    const model = modelFor();
    const update = model.releaseUpdate;
    if (!update) return;
    d().releaseShown = true;
    const items = Array.isArray(update.items) ? update.items : [];
    const selected = new Set(
      items
        .filter(item => item.kind === 'download' && item.needsAction && item.available !== false && !item.blocked && item.selectedDefault)
        .map(item => item.id)
    );
    const totalNode = hL('strong', { 'data-dep-selected-total': 'true' }, '');
    let confirmBtn = null;
    const updateTotal = () => {
      const bytes = items.filter(item => selected.has(item.id)).reduce((sum, item) => sum + (Number(item.size) || 0), 0);
      if (totalNode)
        totalNode.textContent = tr('dependencies.onboarding_selected', {
          count: selected.size,
          size: DependencyModel.formatSize(bytes) || '0 KB'
        });
      setDisabled(confirmBtn, selected.size === 0);
    };
    const removedRow = item =>
      hL(
        'div',
        { class: 'dep-consent-row static dep-removed-row', 'data-dep-id': item.id, 'data-dep-kind': 'removed' },
        hL(
          'span',
          { class: 'dep-confirm-text' },
          hL('strong', {}, DependencyModel.titleLoc(item.id, item.title)),
          hL('span', { class: 'hint' }, tr('dependencies.release_removed_note', { version: item.fromVersion || item.version || '?' }))
        )
      );
    const bundled = items.filter(item => item.kind === 'bundled');
    const downloads = items.filter(item => item.kind === 'download');
    const others = items.filter(item => ['external', 'prerequisite'].includes(item.kind));
    const removed = items.filter(item => item.kind === 'removed');
    const sections = [];
    if (bundled.length) {
      sections.push(
        hL(
          'section',
          { class: 'dep-onboarding-section', 'data-dep-release-group': 'bundled' },
          hL('h4', {}, locValue('dependencies.release_bundled_title')),
          hL(
            'div',
            { class: 'dep-confirm-list' },
            ...bundled.map(item => consentItemRow(item, { selected, onToggle: updateTotal, kind: 'bundled' }))
          )
        )
      );
    }
    if (downloads.length) {
      sections.push(
        hL(
          'section',
          { class: 'dep-onboarding-section', 'data-dep-release-group': 'download' },
          hL('h4', {}, locValue('dependencies.release_download_title')),
          hL(
            'div',
            { class: 'dep-confirm-list' },
            ...downloads.map(item => consentItemRow(item, { selected, onToggle: updateTotal, kind: 'download' }))
          )
        )
      );
    }
    if (others.length) {
      sections.push(
        hL(
          'section',
          { class: 'dep-onboarding-section', 'data-dep-release-group': 'external' },
          hL('h4', {}, locValue('dependencies.release_external_title')),
          hL(
            'div',
            { class: 'dep-confirm-list' },
            ...others.map(item => consentItemRow(item, { selected, onToggle: updateTotal, kind: item.kind }))
          )
        )
      );
    }
    if (removed.length) {
      sections.push(
        hL(
          'section',
          { class: 'dep-onboarding-section', 'data-dep-release-group': 'removed' },
          hL('h4', {}, locValue('dependencies.release_removed_title')),
          hL('div', { class: 'dep-confirm-list' }, ...removed.map(removedRow))
        )
      );
    }
    confirmBtn = hL(
      'button',
      {
        class: 'btn primary',
        type: 'button',
        'data-dep-action': 'release-confirm',
        onclick: async () => {
          const chosen = items.filter(item => item.kind === 'download' && selected.has(item.id)).map(item => item.id);
          closeModal?.();
          DependencyActions.closeReleaseUpdate();
          if (chosen.length) await DependencyActions.update(chosen);
          await DependencyActions.setPreference({ releaseSeen: true });
        }
      },
      tr('dependencies.release_confirm')
    );
    const content = hL(
      'div',
      { class: 'dep-dialog dep-release-update', 'data-dep-dialog': 'release' },
      hL(
        'h3',
        {},
        tr('dependencies.release_title', {
          from: update.previousRelease || '?',
          to: update.currentRelease || model.release?.version || '?'
        })
      ),
      hL(
        'div',
        { class: 'dep-dialog-body' },
        hL('div', { class: 'desc' }, locValue('dependencies.release_desc')),
        ...sections,
        hL('div', { class: 'dep-consent' }, locValue('dependencies.consent_note'))
      ),
      hL('div', { class: 'dep-dialog-foot' }, totalNode),
      hL(
        'div',
        { class: 'dep-confirm-actions' },
        hL(
          'button',
          {
            class: 'btn',
            type: 'button',
            'data-dep-action': 'release-later',
            onclick: () => {
              closeModal?.();
              DependencyActions.closeReleaseUpdate();
            }
          },
          tr('dependencies.release_later')
        ),
        hL(
          'button',
          {
            class: 'btn',
            type: 'button',
            'data-dep-action': 'release-dismiss',
            onclick: async () => {
              closeModal?.();
              DependencyActions.closeReleaseUpdate();
              await DependencyActions.setPreference({ dismissRelease: true });
            }
          },
          tr('dependencies.release_dismiss')
        ),
        confirmBtn
      )
    );
    updateTotal();
    modal(content);
  }

  function showGeometryConsent({ onDownload, onDecline, onLater } = {}) {
    const model = modelFor();
    const geo = model.states.find(item => item.id === 'geometry') || null;
    const pinned = geo?.pinned || {};
    let settled = false;
    let busy = false;
    let error = '';
    const finish = () => {
      if (settled) return;
      settled = true;
      activeGeometryConsent = null;
      closeModal?.();
    };
    const cancelFromModal = () => {
      if (settled) return;
      settled = true;
      activeGeometryConsent = null;
      try {
        onLater?.();
      } catch {}
    };
    const progressInfo = () => {
      const ui = d();
      const local = ui.progress?.geometry || null;
      const stateGeo = modelFor().states.find(item => item.id === 'geometry') || null;
      const op = local || stateGeo?.operation || null;
      if (!op || op.phase === 'error') return { percent: null, step: '' };
      const raw = Number(op.progress);
      const percent = Number.isFinite(raw) ? Math.round(Math.max(0, Math.min(1, raw)) * 100) : null;
      return { percent, step: op.step || op.phase || '' };
    };
    const build = () => {
      const geoMeta = `${tr('dependencies.label_pinned', { version: geo?.version || pinned.version || '?' })}${pinned.size ? ` · ${DependencyModel.formatSize(pinned.size)}` : ''}${geo?.license || pinned.license ? ` · ${tr('dependencies.label_license', { license: geo?.license || pinned.license })}` : ''}`;
      const geoDetails = [
        detailRow('dependencies.label_source', geo?.source || pinned.source),
        detailRow('dependencies.label_download', pinned.url),
        detailRow('dependencies.label_sha256', pinned.sha256)
      ].filter(Boolean);
      const rows = [
        hL(
          'div',
          { class: 'dep-confirm-row static' },
          hL(
            'span',
            { class: 'dep-confirm-text' },
            hL(
              'strong',
              {},
              DependencyModel.titleLoc('geometry', geo?.title || 'Map collision geometry'),
              hL('span', { class: 'dep-badge' }, locValue('dependencies.label_optional'))
            ),
            hL('span', { class: 'hint' }, geoMeta),
            geoDetails.length
              ? hL(
                  'details',
                  { class: 'dep-details' },
                  hL('summary', { class: 'dep-details-summary' }, locValue('dependencies.label_details')),
                  hL('div', { class: 'dep-details-body' }, ...geoDetails)
                )
              : null
          )
        )
      ];
      const progressNodes = [];
      if (busy) {
        const info = progressInfo();
        const label =
          info.percent !== null
            ? tr('dependencies.progress_with_percent', { step: info.step || tr('dependencies.progress_label'), percent: info.percent })
            : tr('dependencies.geometry_consent_downloading');
        progressNodes.push(
          hL(
            'div',
            { class: 'dep-progress', 'data-dep-geometry-progress': 'true' },
            hL('div', { class: 'hint' }, label),
            hL(
              'div',
              {
                class: 'dep-progress-bar',
                role: 'progressbar',
                'aria-valuemin': '0',
                'aria-valuemax': '100',
                ...(info.percent !== null ? { 'aria-valuenow': String(info.percent) } : {})
              },
              hL('span', { class: 'dep-progress-fill', style: { width: `${info.percent ?? 0}%` } })
            ),
            hL('div', { class: 'hint' }, locValue('dependencies.geometry_consent_downloading_hint'))
          )
        );
      }
      if (error) progressNodes.push(...conciseErrorNodes(error, { 'data-dep-geometry-error': 'true' }));
      return hL(
        'div',
        { class: 'dep-dialog dep-geometry-consent', 'data-dep-dialog': 'geometry-consent' },
        hL('h3', {}, locValue('dependencies.geometry_consent_title')),
        hL(
          'div',
          { class: 'dep-dialog-body' },
          hL('div', { class: 'desc' }, locValue('dependencies.geometry_consent_desc')),
          hL('div', { class: 'dep-confirm-list' }, ...rows),
          ...progressNodes,
          hL('div', { class: 'dep-consent' }, locValue('dependencies.geometry_consent_note'))
        ),
        hL(
          'div',
          { class: 'dep-confirm-actions' },
          hL(
            'button',
            {
              class: 'btn',
              type: 'button',
              'data-dep-action': 'geometry-later',
              disabled: busy ? true : undefined,
              onclick: () => {
                if (busy) return;
                finish();
                try {
                  onLater?.();
                } catch {}
              }
            },
            tr('dependencies.geometry_consent_later')
          ),
          hL(
            'button',
            {
              class: 'btn',
              type: 'button',
              'data-dep-action': 'geometry-decline',
              disabled: busy ? true : undefined,
              onclick: async () => {
                if (busy) return;
                busy = true;
                error = '';
                render();
                try {
                  await onDecline?.();
                } catch {}
                finish();
              }
            },
            tr('dependencies.geometry_consent_decline')
          ),
          hL(
            'button',
            {
              class: 'btn primary',
              type: 'button',
              'data-dep-action': 'geometry-download',
              disabled: busy ? true : undefined,
              onclick: async () => {
                if (busy) return;
                busy = true;
                error = '';
                render();
                let result;
                try {
                  result = await onDownload?.();
                } catch (e) {
                  result = { ok: false, error: e?.message || String(e) };
                }
                if (result && result.ok === false) {
                  busy = false;
                  error = stringOf(result.error) || tr('dependencies.toast_failed', { error: '?' });
                  render();
                  return;
                }
                busy = false;
                finish();
              }
            },
            tr('dependencies.geometry_consent_download', { size: DependencyModel.formatSize(pinned.size) || '' })
          )
        )
      );
    };
    const render = () => {
      if (settled) return;
      modal(build(), { onClose: cancelFromModal });
    };
    activeGeometryConsent = {
      update: render,
      cancel: () => {
        if (settled) return;
        settled = true;
        activeGeometryConsent = null;
        closeModal?.();
        try {
          onLater?.();
        } catch {}
      }
    };
    render();
  }

  function closeActiveDialogs() {
    if (globalThis.DependencyPreflight?.activeFeature?.()) globalThis.DependencyPreflight.closeActive?.(false);
    else if (activeGeometryConsent) activeGeometryConsent.cancel();
    else closeModal?.();
  }

  function copyDiagnostics(model) {
    const data = d().data || {};
    const report = DependencyModel.diagnostics(data, state.env);
    const done = () => {
      if (typeof toast === 'function') toast(tr('dependencies.toast_diagnostics_copied'), 'ok');
    };
    if (typeof copyText === 'function') {
      const result = copyText(report);
      if (result && typeof result.then === 'function') result.then(done, () => {});
      else done();
      return report;
    }
    return report;
  }

  function confirmUpdate(ids = []) {
    const model = modelFor();
    if (!model.ready) return;
    const candidates = (Array.isArray(ids) ? ids : [ids]).filter(
      id => DependencyModel.updateCandidates({ summary: model.summary }, [id], { capabilities: model.capabilities }).length
    );
    if (!candidates.length) {
      if (typeof toast === 'function') toast(tr('dependencies.toast_nothing_to_update'), '');
      return;
    }
    const summary = model.summary.byId || {};
    const stateById = new Map((model.states || []).map(state => [state.id, state]));
    const selected = new Set(candidates);
    const items = candidates.map(id => {
      const state = stateById.get(id) || summary[id] || {};
      let actionType = state.action?.type || '';
      if (!actionType) {
        actionType = DependencyModel.updateCandidates({ summary: model.summary }, [id], { capabilities: model.capabilities }).length
          ? 'install'
          : '';
      }
      return {
        kind: 'download',
        id,
        title: state.title || id,
        optional: !!state.optional,
        required: !state.optional,
        needsAction: true,
        available: true,
        blocked: false,
        state: state.state || 'missing',
        action: actionType,
        version: state.version || '',
        fromVersion: state.installed?.version || '',
        toVersion: state.version || '',
        size: state.pinned?.size || 0,
        license: state.license || '',
        source: state.source || '',
        url: state.pinned?.url || '',
        sha256: state.pinned?.sha256 || '',
        executor: state.executor || 'builtin-download'
      };
    });
    const actionTypes = new Set(items.map(item => item.action).filter(Boolean));
    const allUpdate = actionTypes.size === 1 && actionTypes.has('update');
    const allInstall = actionTypes.size === 1 && actionTypes.has('install');
    const titleKey = allUpdate
      ? 'dependencies.consent_modal_title'
      : allInstall
        ? 'dependencies.consent_modal_title_install'
        : 'dependencies.consent_modal_title_mixed';
    const submitKey = allUpdate
      ? 'dependencies.consent_modal_confirm'
      : allInstall
        ? 'dependencies.onboarding_confirm'
        : 'dependencies.consent_modal_confirm_mixed';
    const totalNode = hL('strong', { 'data-dep-selected-total': 'true' }, '');
    let submitBtn = null;
    const updateTotal = () => {
      const bytes = items.filter(item => selected.has(item.id)).reduce((sum, item) => sum + (Number(item.size) || 0), 0);
      if (totalNode)
        totalNode.textContent = tr('dependencies.onboarding_selected', {
          count: selected.size,
          size: DependencyModel.formatSize(bytes) || '0 KB'
        });
      setDisabled(submitBtn, selected.size === 0);
    };
    const rows = items.map(item => consentItemRow(item, { selected, onToggle: updateTotal, kind: 'download' }));
    submitBtn = hL(
      'button',
      {
        class: 'btn primary',
        type: 'button',
        'data-dep-action': 'confirm-update-submit',
        onclick: async () => {
          const chosen = [...selected].filter(id => candidates.includes(id));
          closeModal?.();
          if (chosen.length) await DependencyActions.update(chosen);
        }
      },
      tr(submitKey)
    );
    const content = hL(
      'div',
      { class: 'dep-confirm', role: 'dialog', 'aria-label': tr(titleKey) },
      hL('h3', {}, locValue(titleKey)),
      hL('div', { class: 'dep-confirm-list' }, ...rows),
      hL('div', { class: 'dep-consent' }, locValue('dependencies.consent_note')),
      hL('div', { class: 'dep-dialog-foot' }, totalNode),
      hL(
        'div',
        { class: 'dep-confirm-actions' },
        hL('button', { class: 'btn', type: 'button', onclick: () => closeModal?.() }, tr('dependencies.consent_modal_cancel')),
        submitBtn
      )
    );
    updateTotal();
    if (typeof modal === 'function') modal(content);
  }

  function render(_state) {
    renderAll();
  }

  return {
    render,
    renderAll,
    renderTopbar,
    renderPopover,
    settingsCard,
    updateSettingsCard,
    bodyNodes,
    rowNode,
    confirmUpdate,
    overallInfo,
    showOnboarding,
    showReleaseUpdate,
    showGeometryConsent,
    closeActiveDialogs,
    copyDiagnostics
  };
})();

function renderDependenciesSettingsCard() {
  return DependencyUI.settingsCard();
}

function dependencyModalOpen() {
  if (typeof document === 'undefined' || typeof document.querySelector !== 'function') return false;
  try {
    const overlay = document.querySelector('#overlay');
    return !!overlay && typeof overlay.classList?.contains === 'function' && !overlay.classList.contains('hidden');
  } catch {
    return false;
  }
}

const POPOVER_FOCUSABLE = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])'
].join(', ');

function dependencyPopoverFocusables(center) {
  if (!center || typeof center.querySelectorAll !== 'function') return [];
  try {
    return [...center.querySelectorAll(POPOVER_FOCUSABLE)].filter(el => el && !el.disabled && el.getAttribute?.('aria-hidden') !== 'true');
  } catch {
    return [];
  }
}

globalThis.DependencyUI = DependencyUI;
globalThis.renderDependenciesSettingsCard = renderDependenciesSettingsCard;

if (typeof document !== 'undefined' && document.addEventListener) {
  document.addEventListener('mousedown', ev => {
    const ui = state.dependencies;
    if (!ui?.open || dependencyModalOpen()) return;
    const target = ev.target;
    if (target && typeof target.closest === 'function' && target.closest('.dep-wrap, #dependencyCenter')) return;
    DependencyActions.closePopover({ restoreFocus: false });
  });
  document.addEventListener('keydown', ev => {
    const ui = state.dependencies;
    if (!ui?.open || dependencyModalOpen()) return;
    const center = typeof document.querySelector === 'function' ? document.querySelector('#dependencyCenter') : null;
    if (ev.key === 'Escape') {
      ev.preventDefault?.();
      ev.stopPropagation?.();
      DependencyActions.closePopover();
      return;
    }
    if (ev.key !== 'Tab' || !center || center.classList?.contains?.('hidden')) return;
    const list = dependencyPopoverFocusables(center);
    if (!list.length) {
      ev.preventDefault?.();
      center.focus?.({ preventScroll: true });
      return;
    }
    const active = document.activeElement;
    const first = list[0];
    const last = list[list.length - 1];
    const inside = typeof center.contains === 'function' ? center.contains(active) : false;
    if (!inside) {
      ev.preventDefault?.();
      (ev.shiftKey ? last : first).focus?.({ preventScroll: true });
    } else if (ev.shiftKey && active === first) {
      ev.preventDefault?.();
      last.focus?.({ preventScroll: true });
    } else if (!ev.shiftKey && active === last) {
      ev.preventDefault?.();
      first.focus?.({ preventScroll: true });
    }
  });
}

if (typeof module !== 'undefined' && module.exports) module.exports = { DependencyUI, renderDependenciesSettingsCard };
