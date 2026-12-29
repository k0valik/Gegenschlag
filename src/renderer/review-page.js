/* global $, api, state, h, trKey, icon, ICONS, PICK_ICONS, pickSvg, select, cmpMenu, mapThumb, spinner, guard, fmtDate, mapName, avatar, resultOf, renderContent, renderDetail, openDemo, showView, integrityMoments, INTEG_LEVEL, SIGNAL_INFO, warnMark, infoMark, TableUI, SB_BEHAVIOUR, CommunityBaselineUI, AIM_STATS, AIM_EVIDENCE, aimLevel, aimOdd */
'use strict';

// Review screen (top-level page): brings the match Behaviour lens, Integrity findings, Aim metrics and
// the local-pool comparison into one browsable dossier per player. Each data source loads on its own
// so the roster and available cards show immediately while the ~10 s Integrity/Aim tick pass runs.
// This module intentionally does not touch review.js (the death-review/Compare code).

const REVIEW_ROSTER_DEFAULT_SORT = { col: 'player', dir: 1 };
const REVIEW_BEHAVIOUR_FALLBACK = [
  [
    'TDMG',
    'Damage dealt to teammates, by guns and grenades. Flagged from 100.',
    p => p.teamDamage ?? 0,
    null,
    null,
    p => (p.teamDamage >= 100 ? 'unusual' : null)
  ],
  ['TK', 'Teammates killed. Flagged from 1.', p => p.teamKills, null, null, p => (p.teamKills >= 1 ? 'unusual' : null)],
  [
    'TF',
    'Teammates flashed (for at least 0.5 s). Flagged from 8.',
    p => p.teamFlashed ?? 0,
    null,
    null,
    p => (p.teamFlashed >= 8 ? 'unusual' : null)
  ],
  [
    'Team blind',
    'Seconds teammates spent blind from this player’s flashbangs, added up',
    p => p.teamBlindTime ?? 0,
    p => (p.teamBlindTime ? `${p.teamBlindTime.toFixed(1)} s` : '0')
  ],
  ['HE-T', 'HE grenade damage to teammates', p => p.teamHeDamage ?? 0],
  ['Fire-T', 'Molotov and incendiary damage to teammates', p => p.teamFireDamage ?? 0]
];

const reviewDemos = new Map();
const reviewAnalysisRequests = new Set();

function reviewEntry(d) {
  const id = d.id || d.path;
  let e = reviewDemos.get(id);
  if (!e) {
    e = {
      id,
      path: d.path,
      stats: null,
      baseline: null,
      baselineGen: 0,
      integrity: { cachedChecked: false, started: false, loading: false, data: null, error: null },
      aim: { started: false, loading: false, data: null, error: null },
      cachedPromise: null,
      ticksStarted: false,
      aimFactsReady: false,
      progress: 0,
      phase: null
    };
    reviewDemos.set(id, e);
  } else if (d.path) e.path = d.path;
  return e;
}

function reviewRerender(d) {
  if (typeof state === 'undefined' || state.view !== 'review' || state.demo?.id !== d.id) return;
  if (typeof renderReviewPage === 'function') renderReviewPage();
}

function reviewStats(d) {
  const e = reviewEntry(d);
  if (!e.stats) {
    e.stats = { loading: true, data: null, error: null };
    Promise.resolve()
      .then(() => api.stats(d.path))
      .then(data => {
        e.stats = { loading: false, data, error: null };
        reviewRerender(d);
      })
      .catch(err => {
        e.stats = { loading: false, data: null, error: err?.message || String(err) };
        reviewRerender(d);
      });
  }
  return e.stats;
}

function loadReviewBaseline(d, e) {
  const gen = ++e.baselineGen;
  e.baseline = { loading: true, data: null, error: null, gen };
  Promise.resolve()
    .then(() => api.baselineMatch(d.path))
    .then(data => {
      if (gen !== e.baselineGen) return;
      e.baseline = { loading: false, data, error: null, gen };
      reviewRerender(d);
    })
    .catch(err => {
      if (gen !== e.baselineGen) return;
      e.baseline = { loading: false, data: null, error: err?.message || String(err), gen };
      reviewRerender(d);
    });
}

function reviewBaseline(d) {
  const e = reviewEntry(d);
  if (!e.baseline) loadReviewBaseline(d, e);
  return e.baseline;
}

function reviewAimFactsReady(d, e) {
  if (e.aimFactsReady) return;
  e.aimFactsReady = true;
  // baselineMatch reads cached aim facts only; if it ran before the tick pass finished (usually a
  // no_aim result), reload it now that <id>.aim.json exists.
  if (e.baseline) loadReviewBaseline(d, e);
}

function reviewStartTicks(d, e) {
  if (e.ticksStarted) return;
  e.ticksStarted = true;
  e.integrity.started = true;
  e.aim.started = true;
  e.integrity.loading = true;
  e.aim.loading = true;
  const gate = globalThis.DependencyActions?.geometryGate
    ? Promise.resolve()
        .then(() => globalThis.DependencyActions.geometryGate({ reason: 'integrity' }))
        .catch(() => {})
    : Promise.resolve();
  gate.then(() => {
    // demoService's demo:integrity and demo:aim handlers share one `checking` job per demo file, so
    // starting both in parallel runs a single tick pass and both results join the same promise.
    Promise.resolve()
      .then(() => api.integrity(d.path))
      .then(v => {
        e.integrity.data = v;
        e.integrity.error = null;
        reviewAimFactsReady(d, e);
      })
      .catch(err => {
        if (!e.integrity.data) e.integrity.error = err?.message || String(err);
      })
      .finally(() => {
        e.integrity.loading = false;
        reviewRerender(d);
      });
    Promise.resolve()
      .then(() => api.aim(d.path))
      .then(v => {
        e.aim.data = v;
        e.aim.error = null;
        reviewAimFactsReady(d, e);
      })
      .catch(err => {
        e.aim.error = err?.message || String(err);
      })
      .finally(() => {
        e.aim.loading = false;
        reviewRerender(d);
      });
  });
}

function reviewIntegrity(d) {
  const e = reviewEntry(d);
  if (!e.integrity.cachedChecked) {
    e.integrity.cachedChecked = true;
    e.integrity.loading = true;
    e.cachedPromise = Promise.resolve()
      .then(() => api.integrityCached(d.path))
      .then(v => {
        if (!v) return;
        e.integrity.data = v;
        e.integrity.error = null;
        reviewRerender(d);
      })
      .catch(() => {})
      .finally(() => {
        reviewStartTicks(d, e);
      });
  }
  return e.integrity;
}

function reviewAim(d) {
  const e = reviewEntry(d);
  if (!e.aim.started) {
    e.aim.started = true;
    e.aim.loading = true;
    Promise.resolve(e.cachedPromise)
      .catch(() => {})
      .finally(() => reviewStartTicks(d, e));
  }
  return e.aim;
}

function reviewProgressText(e) {
  if (e?.phase === 'radar') return trKey('dependencies.geometry_radar_fallback');
  return `${Math.round((Number(e?.progress) || 0) * 100)}%`;
}

function updateReviewProgressDom(e) {
  if (typeof document === 'undefined') return;
  const text = reviewProgressText(e);
  const nodes = typeof document.querySelectorAll === 'function' ? document.querySelectorAll('.review-progress-text') : [];
  if (nodes && nodes.length) {
    for (const node of nodes) node.textContent = text;
    return;
  }
  const single = document.getElementById?.('review-progress');
  if (single) single.textContent = text;
}

if (typeof api !== 'undefined' && typeof api.onIntegrityProgress === 'function') {
  api.onIntegrityProgress(({ id, progress, phase }) => {
    const e = reviewDemos.get(id);
    if (!e) return;
    e.progress = progress;
    e.phase = phase;
    if (typeof state !== 'undefined' && state.view === 'review' && state.demo?.id === id) updateReviewProgressDom(e);
  });
}

function reviewDemoTitle(d) {
  if (!d) return '';
  if (d.customName) return d.customName;
  const map = d.summary?.map || d.failure?.map;
  if (map) return typeof mapName === 'function' ? mapName(map) : map;
  const name = String(d.name || '').replace(/\.dem$/i, '');
  return name.startsWith('match730_') ? trKey('status.valve_match') : name;
}

function reviewMatchInfo(d) {
  const map = d?.summary?.map || d?.failure?.map || '';
  const mapLabel = map ? (typeof mapName === 'function' ? mapName(map) : map) : reviewDemoTitle(d);
  const customName = d?.customName || '';
  const dateText = d?.date ? (typeof fmtDate === 'function' ? fmtDate(d.date) : String(d.date)) : '';
  const sc = d?.summary?.score;
  const scoreText = sc && Number.isFinite(sc.mine) && Number.isFinite(sc.enemy) ? `${sc.mine}:${sc.enemy}` : '';
  const metaText = [dateText, scoreText].filter(Boolean).join(' · ');
  const searchText = [mapLabel, customName, dateText, scoreText, d?.name || ''].filter(Boolean).join(' ');
  return { map, mapLabel, customName, dateText, scoreText, metaText, searchText };
}

function reviewMatchThumb(info) {
  if (typeof mapThumb !== 'function') return null;
  const fallback = (info.mapLabel || '?').slice(0, 3).toUpperCase();
  return mapThumb(info.map, fallback);
}

function reviewMatchTrigger(d) {
  const info = reviewMatchInfo(d);
  const sub = [info.customName, info.metaText].filter(Boolean).join(' · ');
  return h(
    'span',
    { class: 'review-match-trigger' },
    reviewMatchThumb(info),
    h(
      'span',
      { class: 'review-match-trigger-text' },
      h('span', { class: 'review-match-trigger-title' }, info.mapLabel),
      sub ? h('span', { class: 'review-match-trigger-sub' }, sub) : null
    )
  );
}

function reviewMatchOptionContent(d, selected) {
  const info = reviewMatchInfo(d);
  return [
    reviewMatchThumb(info),
    h(
      'span',
      { class: 'review-match-opt' },
      h('span', { class: 'review-match-opt-map' }, info.mapLabel),
      info.customName ? h('span', { class: 'review-match-opt-custom' }, info.customName) : null,
      info.metaText ? h('span', { class: 'review-match-opt-meta' }, info.metaText) : null
    ),
    h('span', { class: 'cmp-menu-check' }, selected ? icon(ICONS.check, 'aria-hidden="true"') : null)
  ];
}

function reviewMatchPicker(d, demos, onPick) {
  const currentId = String(d.id || d.path);
  const list = Array.isArray(demos) && demos.length ? [...demos] : [d];
  if (!list.some(x => String(x.id || x.path) === currentId)) list.push(d);
  const sorted = list.sort((a, b) => (b.date || 0) - (a.date || 0));
  const currentInfo = reviewMatchInfo(d);
  const pick = id => {
    if (String(id) === currentId) return;
    const target = sorted.find(x => String(x.id || x.path) === String(id));
    if (target) onPick(target);
  };
  if (typeof cmpMenu === 'function') {
    const items = sorted.map(x => {
      const value = String(x.id || x.path);
      const info = reviewMatchInfo(x);
      return {
        value,
        label: info.searchText,
        search: info.searchText,
        content: () => reviewMatchOptionContent(x, value === currentId)
      };
    });
    const btn = cmpMenu({
      value: currentId,
      items,
      trigger: reviewMatchTrigger(d),
      search: items.length > 8,
      right: true,
      cls: 'pick-btn review-match-pick',
      noun: trKey('nav.matches'),
      onpick: pick
    });
    if (btn) {
      btn.title = trKey('reviewPage.pick_match');
      if (typeof btn.setAttribute === 'function')
        btn.setAttribute(
          'aria-label',
          `${trKey('nav.matches')}: ${[currentInfo.mapLabel, currentInfo.customName, currentInfo.metaText].filter(Boolean).join(' · ')}`
        );
    }
    return btn;
  }
  if (typeof select === 'function') {
    const options = sorted.map(x => {
      const info = reviewMatchInfo(x);
      return [String(x.id || x.path), [info.mapLabel, info.customName, info.metaText].filter(Boolean).join(' · ')];
    });
    return select(currentId, options, pick, {
      seg: false,
      icon: () => reviewMatchThumb(currentInfo) || pickSvg(PICK_ICONS.demo),
      noun: trKey('nav.matches'),
      title: trKey('reviewPage.pick_match')
    });
  }
  return null;
}

function reviewOpenDemo(d) {
  if (!d || typeof openDemo !== 'function') return Promise.resolve();
  const p = openDemo(d, state.reviewPlayer || undefined, undefined, { keepView: true });
  renderReviewPage();
  return Promise.resolve(p).then(() => {
    if (state.view === 'review') renderReviewPage();
  });
}

function reviewRoster(e) {
  const rows = new Map();
  const ensure = (steamid, name) => {
    if (!steamid) return null;
    let r = rows.get(steamid);
    if (!r) {
      r = { steamid, name: name || steamid, stats: null, integrity: null, aim: null, baseline: null, mine: false, ally: false, foe: false };
      rows.set(steamid, r);
    } else if (name && (!r.name || r.name === steamid)) r.name = name;
    return r;
  };
  const stats = e?.stats?.data;
  const me = state.analysis?.player?.steamid || state.env?.mySteamId || stats?.me || null;
  if (stats?.teams) {
    for (const team of stats.teams) {
      for (const p of team.players || []) {
        const r = ensure(p.steamid, p.name);
        if (!r) continue;
        r.stats = p;
        r.mine = p.steamid === me || p.steamid === stats.me;
        r.ally = !r.mine && !!stats.me && p.team === stats.me;
        r.foe = !r.mine && !r.ally;
      }
    }
  }
  const intData = e?.integrity?.data;
  for (const p of intData?.players || []) {
    const r = ensure(p.steamid, p.name);
    if (!r) continue;
    r.integrity = p;
    if (p.mine) r.mine = true;
    if (!r.mine && !r.ally && p.team != null && intData.myTeam != null) r.ally = p.team === intData.myTeam;
  }
  const aimData = e?.aim?.data;
  for (const p of aimData?.players || []) {
    const r = ensure(p.steamid, p.name);
    if (!r) continue;
    r.aim = p;
    if (p.mine) r.mine = true;
    if (!r.mine && !r.ally && p.team != null && aimData.myTeam != null) r.ally = p.team === aimData.myTeam;
  }
  for (const p of e?.baseline?.data?.players || []) {
    const r = ensure(p.steamid, p.name);
    if (r) r.baseline = p;
  }
  for (const p of state.analysis?.players || []) {
    const r = ensure(p.steamid, p.name);
    if (r && p.name && r.name === p.steamid) r.name = p.name;
  }
  for (const r of rows.values()) {
    if (!r.mine && !r.ally) r.foe = true;
    else if (!r.mine) r.ally = true;
    if (r.mine) {
      r.ally = false;
      r.foe = false;
    }
  }
  return [...rows.values()];
}

function aimHeadlineLevel(ap) {
  const levels = Object.values(ap?.odd || {});
  if (!levels.length) return null;
  if (levels.includes('very')) return 'very';
  if (levels.includes('unusual')) return 'unusual';
  return null;
}

function aimOddScore(ap) {
  const levels = Object.values(ap?.odd || {});
  if (!levels.length) return 0;
  return levels.reduce((n, level) => n + (level === 'very' ? 10 : 5), 0);
}

function integrityScore(ip) {
  if (!ip) return null;
  const rank = ip.level === 'very' ? 2 : ip.level === 'unusual' ? 1 : 0;
  return rank * 1000 + (Number.isFinite(ip.points) ? ip.points : 0);
}

function baselineScore(bp) {
  const c = bp?.comparison;
  if (!c?.available) return null;
  return (c.outlierKeys?.length || 0) * 1000 + (c.watchKeys?.length || 0) * 10;
}

function baselineUnavailableText(data) {
  if (data?.reason === 'no_aim') return trKey('communityBaseline.match_no_aim');
  if (data?.reason === 'radar_fallback') return trKey('communityBaseline.match_radar_fallback');
  return trKey('communityBaseline.not_available');
}

function integritySortLabel(ip) {
  if (!ip) return '—';
  if (ip.level === 'normal') return h('span', { class: 'integ-ok-text' }, 'Normal');
  const def = INTEG_LEVEL?.[ip.level];
  return h('span', { class: `pill ${def?.[1] || ''}` }, def?.[0] || ip.level);
}

function reviewSortHeader(label, col, sort, setSort, { title, defaultDir = -1, cls = '' } = {}) {
  return h(
    'th',
    {
      class: `${cls} ${sort.col === col ? 'sorted' : ''}`.trim(),
      title,
      scope: 'col',
      'aria-sort': TableUI.ariaSort(sort, col),
      tabindex: '0',
      onclick: () => setSort(col, defaultDir),
      onkeydown: e => {
        if (e.key !== 'Enter' && e.key !== ' ') return;
        e.preventDefault();
        setSort(col, defaultDir);
      }
    },
    label,
    TableUI.sortIndicator(sort, col)
  );
}

function behaviourDefinitions() {
  return typeof SB_BEHAVIOUR !== 'undefined' ? SB_BEHAVIOUR : REVIEW_BEHAVIOUR_FALLBACK;
}

function behaviourCellValue(def, p) {
  const [, , value, fmt] = def;
  if (!p) return '—';
  const out = fmt ? fmt(p) : value(p);
  return out == null ? '—' : out;
}

function reviewBehaviourCell(def, p) {
  if (!p) return h('td', { class: 'muted' }, '—');
  const [, tip, , , , warn] = def;
  const w = warn?.(p);
  return h(
    'td',
    { class: w ? `flag-${w}` : '', title: tip },
    w ? warnMark(w, 'Flagged: hurts the team') : null,
    behaviourCellValue(def, p)
  );
}

function reviewIntegrityCell(ip, entry) {
  if (ip) return h('td', {}, integritySortLabel(ip));
  if (entry?.error) return h('td', { class: 'muted', title: entry.error }, '—');
  if (entry?.data) return h('td', { class: 'muted', title: trKey('communityBaseline.not_available') }, '—');
  return h(
    'td',
    { class: 'muted', title: trKey(entry?.loading ? 'reviewPage.status_checking' : 'reviewPage.status_pending') },
    entry?.loading ? '…' : '—'
  );
}

function reviewAimCell(ap, entry) {
  if (ap) {
    const level = aimHeadlineLevel(ap);
    if (!level) return h('td', {}, h('span', { class: 'integ-ok-text' }, trKey('reviewPage.status_no_odd')));
    const def = INTEG_LEVEL?.[level];
    return h('td', {}, h('span', { class: `pill ${def?.[1] || ''}` }, def?.[0] || level));
  }
  if (entry?.error) return h('td', { class: 'muted', title: entry.error }, '—');
  if (entry?.data) return h('td', { class: 'muted', title: trKey('communityBaseline.not_available') }, '—');
  return h(
    'td',
    { class: 'muted', title: trKey(entry?.loading ? 'reviewPage.status_checking' : 'reviewPage.status_pending') },
    entry?.loading ? '…' : '—'
  );
}

function reviewBaselineCell(bp, entry) {
  if (bp?.comparison?.available) {
    const c = bp.comparison;
    const outliers = c.outlierKeys?.length || 0;
    const watch = c.watchKeys?.length || 0;
    if (outliers)
      return h('td', {}, h('span', { class: 'cb-level cb-level-outlier' }, trKey('communityBaseline.outlier_count', { n: outliers })));
    if (watch) return h('td', {}, h('span', { class: 'cb-level cb-level-watch' }, trKey('communityBaseline.watch_count', { n: watch })));
    return h('td', {}, h('span', { class: 'cb-level cb-level-typical' }, trKey('communityBaseline.level_typical')));
  }
  if (entry?.error) return h('td', { class: 'muted', title: entry.error }, '—');
  if (entry?.loading) return h('td', { class: 'muted', title: trKey('communityBaseline.loading') }, '…');
  if (entry?.data && !entry.data.available) return h('td', { class: 'muted', title: baselineUnavailableText(entry.data) }, '—');
  return h('td', { class: 'muted' }, '—');
}

function reviewRosterTable(e, roster, selectedId) {
  const behaviour = behaviourDefinitions();
  const colDefs = [
    {
      key: 'player',
      label: trKey('common.player'),
      type: 'text',
      defaultDir: 1,
      value: r => r.name || '',
      render: r => {
        const p = r.stats;
        const team = p?.team === 'A' || p?.team === 'B' ? (r.mine || r.ally ? 'Your team' : 'Opponents') : null;
        return h('td', { class: 'name', title: team || null }, avatar(r.name, r.steamid, 'sm'), r.name);
      }
    },
    ...behaviour.map((def, i) => ({
      key: `beh:${def[0]}`,
      label: def[0],
      title: def[1],
      type: 'number',
      defaultDir: -1,
      value: r => {
        if (!r.stats) return null;
        const v = def[2](r.stats);
        return typeof v === 'number' && Number.isFinite(v) ? v : TableUI.parseNumber(v);
      },
      render: r => reviewBehaviourCell(def, r.stats),
      _i: i
    })),
    {
      key: 'integrity',
      label: trKey('matches.integrity'),
      title: trKey('reviewPage.col_integrity_title'),
      type: 'number',
      defaultDir: -1,
      value: r => integrityScore(r.integrity),
      render: r => reviewIntegrityCell(r.integrity, e.integrity)
    },
    {
      key: 'aim',
      label: trKey('nav.aim'),
      title: trKey('reviewPage.col_aim_title'),
      type: 'number',
      defaultDir: -1,
      value: r => (r.aim ? aimOddScore(r.aim) : null),
      render: r => reviewAimCell(r.aim, e.aim)
    },
    {
      key: 'baseline',
      label: trKey('reviewPage.baseline_col'),
      title: trKey('reviewPage.col_baseline_title'),
      type: 'number',
      defaultDir: -1,
      value: r => baselineScore(r.baseline),
      render: r => reviewBaselineCell(r.baseline, e.baseline)
    }
  ];
  const specs = Object.fromEntries(colDefs.map(c => [c.key, c]));
  const cur = state.reviewSort;
  const sort = cur && specs[cur.col] && (cur.dir === 1 || cur.dir === -1) ? cur : REVIEW_ROSTER_DEFAULT_SORT;
  const setSort = (col, defaultDir) => {
    state.reviewSort = TableUI.nextSort(sort, col, specs[col]?.defaultDir ?? defaultDir ?? -1);
    renderReviewPage();
  };
  const sorted = TableUI.sortRows(roster, {
    ...specs[sort.col],
    dir: sort.dir,
    tie: (a, b) => String(a.name || '').localeCompare(String(b.name || ''))
  });
  const table = h(
    'table',
    { class: 'sb review-roster' },
    h(
      'thead',
      {},
      h(
        'tr',
        {},
        ...colDefs.map(c =>
          reviewSortHeader(c.label, c.key, sort, setSort, {
            title: c.title,
            defaultDir: c.defaultDir,
            cls: c.key === 'player' ? 'team lead' : ''
          })
        )
      )
    ),
    h(
      'tbody',
      {},
      ...sorted.map(r =>
        h(
          'tr',
          {
            class: `${r.steamid === selectedId ? 'on' : ''} ${r.mine ? 'me' : ''} ${r.ally ? 'ally' : ''} ${r.foe ? 'foe' : ''}`,
            onclick: () => {
              state.reviewPlayer = r.steamid;
              renderReviewPage();
            }
          },
          ...colDefs.map(c => c.render(r))
        )
      )
    )
  );
  return h('div', { class: 'sb-wrap review-roster-wrap' }, table);
}

function reviewSectionHead(title, hint) {
  return h(
    'div',
    { class: 'section-head review-section-head' },
    h('h3', {}, title),
    h('span', { class: 'spacer' }),
    hint ? h('span', { class: 'hint' }, hint) : null
  );
}

function reviewBehaviourSection(selected, statsEntry) {
  const head = reviewSectionHead(trKey('status.behaviour'), trKey('reviewPage.behaviour_hint'));
  if (!selected) return [head, h('div', { class: 'cb-empty-note' }, trKey('reviewPage.no_player'))];
  if (!statsEntry.data) {
    if (statsEntry.error) return [head, h('div', { class: 'err-box' }, trKey('reviewPage.stats_error', { error: statsEntry.error }))];
    return [head, h('div', { class: 'cb-loading' }, spinner(14), trKey('reviewPage.loading_stats'))];
  }
  const p = selected.stats;
  if (!p) return [head, h('div', { class: 'cb-empty-note' }, trKey('reviewPage.no_behaviour'))];
  const tiles = behaviourDefinitions().map(def => {
    const [, tip, , , , warn] = def;
    const w = warn?.(p);
    return h(
      'div',
      { class: `review-stat-tile ${w ? `flag-${w}` : ''}`, title: tip },
      h('div', { class: 'k' }, def[0]),
      h('div', { class: 'v' }, w ? warnMark(w, 'Flagged: hurts the team') : null, behaviourCellValue(def, p))
    );
  });
  const flags = behaviourDefinitions().some(def => def[5]?.(p));
  return [
    head,
    h('div', { class: 'review-stat-grid' }, ...tiles),
    h(
      'div',
      { class: 'review-context-line' },
      `${p.kills}–${p.deaths}`,
      ` · ${p.adr.toFixed(1)} ADR`,
      p.rating == null ? null : ` · ${p.rating.toFixed(2)} Rating`,
      flags ? h('span', { class: 'review-flag-note' }, warnMark('unusual', 'Flagged: hurts the team'), ' hurts the team') : null
    )
  ];
}

function reviewIntegritySection(selected, e) {
  const head = reviewSectionHead(trKey('matches.integrity'), trKey('reviewPage.integrity_hint'));
  const ip = selected?.integrity;
  if (ip) {
    const signals = ip.signals?.length
      ? h(
          'div',
          { class: 'review-signal-grid' },
          ...ip.signals.map(s =>
            h(
              'div',
              {
                class: `review-signal-tile integ-${s.level || 'normal'}`,
                title: `${s.tip || ''}\n\nNormal: ${s.normal || ''}${SIGNAL_INFO?.[s.key] ? `\n\n${SIGNAL_INFO[s.key]}` : ''}`
              },
              h('div', { class: 'k' }, s.label, SIGNAL_INFO?.[s.key] ? infoMark(SIGNAL_INFO[s.key]) : null),
              h('div', { class: 'v' }, s.display ?? '—'),
              h('div', { class: 'norm' }, `Normal: ${s.normal ?? '—'}`)
            )
          )
        )
      : null;
    const moments = typeof integrityMoments === 'function' ? integrityMoments(ip, { onChange: () => renderReviewPage() }) : [];
    return [head, h('div', { class: 'review-integrity-summary' }, integritySortLabel(ip)), signals, ...moments];
  }
  if (e.integrity.error) return [head, h('div', { class: 'err-box' }, trKey('reviewPage.integrity_error', { error: e.integrity.error }))];
  if (e.integrity.data) return [head, h('div', { class: 'cb-empty-note' }, trKey('communityBaseline.not_available'))];
  if (e.integrity.loading || e.integrity.cachedChecked || e.integrity.started)
    return [
      head,
      h(
        'div',
        { class: 'cb-loading review-loading' },
        spinner(14),
        trKey('reviewPage.running_ticks'),
        h('b', { id: 'review-progress', class: 'review-progress-text' }, reviewProgressText(e))
      )
    ];
  return [head, h('div', { class: 'cb-empty-note' }, trKey('communityBaseline.not_available'))];
}

function reviewAimSection(selected, e) {
  const head = reviewSectionHead(trKey('nav.aim'), trKey('reviewPage.aim_hint'));
  const ap = selected?.aim;
  if (ap) {
    const hasLos = !!e.aim.data?.lineOfSight;
    const statsDefs = typeof AIM_STATS !== 'undefined' ? AIM_STATS : [];
    const evidenceDefs = typeof AIM_EVIDENCE !== 'undefined' ? AIM_EVIDENCE : [];
    const tiles = statsDefs.map(s => {
      const v = ap[s.k];
      const ok = v != null && ap[s.n] >= s.min;
      const odd = typeof aimOdd === 'function' ? aimOdd(s, ap) : null;
      const level = ok && typeof aimLevel === 'function' ? aimLevel(s, v) : '';
      return h(
        'div',
        {
          class: `aim-tile review-aim-tile ${odd ? `odd-${odd.level}` : level}`,
          title: odd ? `${s.tip}\n\n${odd.text}` : s.tip
        },
        h('div', { class: 'k' }, s.label),
        h('div', { class: 'v' }, odd ? warnMark(odd.level, odd.text) : null, ok ? s.fmt(v) : '—'),
        h(
          'div',
          { class: 'aim-bench' },
          ok ? `good ${s.low ? '≤' : '≥'} ${s.fmt(s.good)} · ${ap[s.n]} samples` : `too few samples (${ap[s.n]})`
        )
      );
    });
    const evidence =
      evidenceDefs.length && hasLos
        ? evidenceDefs.map(ed => {
            const n = typeof ed.n === 'function' ? ed.n(ap) : ap[ed.n] || 0;
            const ok = ap[ed.k] != null && n >= ed.min;
            return h(
              'div',
              {
                class: `aim-tile review-aim-tile ${ok ? '' : 'muted'}`,
                title: `${ed.tip}\n\n${ok ? ed.detail(ap) : `Needs at least ${ed.min} samples.`}`
              },
              h('div', { class: 'k' }, ed.label, infoMark(ed.info)),
              h('div', { class: 'v' }, ok ? ed.fmt(ap[ed.k]) : '—'),
              h('div', { class: 'aim-bench' }, ok ? ed.detail(ap) : `too few samples (${n} of ${ed.min})`)
            );
          })
        : [];
    return [
      head,
      hasLos ? null : h('div', { class: 'integ-note' }, trKey('dependencies.geometry_unavailable_aim')),
      h('div', { class: 'aim-tiles review-aim-grid' }, ...tiles),
      evidence.length ? h('div', { class: 'review-subhead' }, trKey('communityBaseline.evidence_geometry')) : null,
      evidence.length ? h('div', { class: 'aim-tiles review-aim-grid' }, ...evidence) : null,
      h(
        'div',
        { class: 'review-actions' },
        h(
          'button',
          { class: 'btn', type: 'button', onclick: () => openDemo(state.demo, selected.steamid, 'aim') },
          trKey('reviewPage.open_aim_tab')
        ),
        h('button', { class: 'btn', type: 'button', onclick: () => showView('aim') }, trKey('reviewPage.open_aim_page'))
      )
    ];
  }
  if (e.aim.error) return [head, h('div', { class: 'err-box' }, trKey('reviewPage.aim_error', { error: e.aim.error }))];
  if (e.aim.data) return [head, h('div', { class: 'cb-empty-note' }, trKey('communityBaseline.not_available'))];
  if (e.aim.loading || e.aim.started)
    return [
      head,
      h(
        'div',
        { class: 'cb-loading review-loading' },
        spinner(14),
        trKey('reviewPage.running_ticks'),
        h('b', { class: 'review-progress-text' }, reviewProgressText(e))
      )
    ];
  return [head, h('div', { class: 'cb-empty-note' }, trKey('communityBaseline.not_available'))];
}

function reviewLocalPoolSection(selected, e) {
  const head = reviewSectionHead(trKey('communityBaseline.match_section_title'), trKey('communityBaseline.match_section_hint'));
  if (!selected) return [head, h('div', { class: 'cb-empty-note' }, trKey('reviewPage.no_player'))];
  const entry = e.baseline;
  if (!entry || (entry.loading && !entry.data))
    return [head, h('div', { class: 'cb-loading' }, spinner(14), trKey('communityBaseline.loading'))];
  if (entry.error) return [head, h('div', { class: 'err-box' }, trKey('communityBaseline.load_error', { error: entry.error }))];
  const data = entry.data;
  if (!data) return [head, h('div', { class: 'cb-loading' }, spinner(14), trKey('communityBaseline.loading'))];
  if (!data.available) {
    if (data.reason === 'no_aim' && (e.aim.loading || !e.aim.data))
      return [head, h('div', { class: 'cb-empty-note cb-match-empty' }, spinner(14), trKey('reviewPage.baseline_waiting'))];
    if (data.reason === 'no_aim')
      return [
        head,
        h(
          'div',
          { class: 'cb-empty-note cb-match-empty' },
          trKey('communityBaseline.match_no_aim'),
          ' ',
          h(
            'button',
            { class: 'btn', type: 'button', onclick: () => openDemo(state.demo, selected.steamid, 'aim') },
            trKey('communityBaseline.open_aim_tab')
          )
        )
      ];
    return [head, h('div', { class: 'cb-empty-note cb-match-empty' }, baselineUnavailableText(data))];
  }
  const bp = data.players?.find(p => p.steamid === selected.steamid) || selected.baseline;
  if (!bp?.comparison) return [head, h('div', { class: 'cb-empty-note' }, trKey('communityBaseline.not_available'))];
  const card =
    typeof CommunityBaselineUI !== 'undefined' && CommunityBaselineUI
      ? CommunityBaselineUI.comparisonCard(bp.comparison, { name: bp.name || selected.name, steamid: selected.steamid, highlight: true })
      : null;
  const summary =
    typeof CommunityBaselineUI !== 'undefined' && typeof CommunityBaselineUI.baselineSummaryLine === 'function'
      ? CommunityBaselineUI.baselineSummaryLine(data.baseline)
      : null;
  const caveats =
    typeof CommunityBaselineUI !== 'undefined' && typeof CommunityBaselineUI.caveatsBlock === 'function'
      ? CommunityBaselineUI.caveatsBlock()
      : null;
  return [head, summary, card ? h('div', { class: 'review-local-card' }, card) : null, caveats].filter(Boolean);
}

function reviewPanel(cls, ...nodes) {
  return h('section', { class: `review-panel ${cls}` }, ...nodes.flat(Infinity).filter(Boolean));
}

function renderReviewPage() {
  const view = $('#view-review');
  const page = (...body) => h('div', { class: 'page review-page' }, ...body.flat(Infinity).filter(Boolean));
  const head = (extra = []) =>
    h(
      'div',
      { class: 'page-head review-head' },
      h(
        'div',
        { class: 'review-head-title' },
        h('h2', {}, trKey('reviewPage.title')),
        h('span', { class: 'review-sub' }, trKey('reviewPage.subtitle'))
      ),
      h('span', { class: 'spacer' }),
      ...extra
    );

  if (!state.demo) {
    const demos = [...(state.demos || [])].sort((a, b) => (b.date || 0) - (a.date || 0));
    const picks = demos.slice(0, 6).map(d => {
      const info = reviewMatchInfo(d);
      return h(
        'button',
        { class: 'review-pick', type: 'button', title: trKey('reviewPage.pick_match'), onclick: () => reviewOpenDemo(d) },
        reviewMatchThumb(info),
        h(
          'span',
          { class: 'review-pick-text' },
          h('b', {}, info.mapLabel),
          info.customName ? h('span', { class: 'review-pick-custom' }, info.customName) : null,
          info.metaText ? h('span', { class: 'review-pick-meta' }, info.metaText) : null
        )
      );
    });
    const body = page(
      head(),
      h(
        'div',
        { class: 'empty review-empty' },
        icon(ICONS.demo, 'class="big"'),
        h('h2', {}, trKey('reviewPage.no_match_title')),
        h('div', {}, trKey(demos.length ? 'reviewPage.no_match_body' : 'reviewPage.no_demos_body')),
        picks.length ? h('div', { class: 'review-pick-list' }, ...picks) : null,
        h('button', { class: 'btn', type: 'button', onclick: () => showView('matches') }, trKey('reviewPage.go_matches'))
      )
    );
    renderContent(view, 'review:empty', body);
    return;
  }

  const d = state.demo;
  // If the demo was selected elsewhere and its analysis never started, start it without leaving Review.
  // Requested once per demo so a failure or a stubbed/instant response cannot loop the page.
  const demoKey = d.id || d.path;
  if (
    !state.analysis &&
    !state.analyzing &&
    !state.analysisError &&
    !reviewAnalysisRequests.has(demoKey) &&
    typeof openDemo === 'function'
  ) {
    reviewAnalysisRequests.add(demoKey);
    const pending = openDemo(d, undefined, undefined, { keepView: true });
    if (pending && typeof pending.then === 'function') {
      pending.then(() => {
        if (state.view === 'review') renderReviewPage();
      });
    }
  }
  const e = reviewEntry(d);
  const statsEntry = reviewStats(d);
  reviewBaseline(d);
  reviewIntegrity(d);
  reviewAim(d);

  const roster = reviewRoster(e);
  const pov = state.analysis?.player?.steamid || state.env?.mySteamId || e.stats?.data?.me || null;
  let selectedId = state.reviewPlayer;
  if (!roster.some(r => r.steamid === selectedId)) {
    selectedId = pov || roster.find(r => r.mine)?.steamid || roster[0]?.steamid || null;
    if (selectedId) state.reviewPlayer = selectedId;
  }
  const selected = roster.find(r => r.steamid === selectedId) || null;

  const a = state.analysis;
  const map = a?.map || d.summary?.map || d.failure?.map || '';
  let score = a?.score || d.summary?.score || null;
  if (!score && statsEntry.data?.teams?.length >= 2) {
    const mine = statsEntry.data.teams.find(t => t.mine) || statsEntry.data.teams[0];
    const other = statsEntry.data.teams.find(t => t !== mine);
    if (mine && other) score = { mine: mine.score, enemy: other.score };
  }
  const result = score ? resultOf(score.mine, score.enemy) : null;

  const matchPicker = reviewMatchPicker(d, state.demos, target => reviewOpenDemo(target));
  const playerPicker =
    typeof select === 'function' && roster.length
      ? select(
          selectedId || '',
          [...roster].sort((x, y) => String(x.name || '').localeCompare(String(y.name || ''))).map(r => [r.steamid, r.name || r.steamid]),
          id => {
            if (!id) return;
            state.reviewPlayer = id;
            renderReviewPage();
          },
          {
            seg: false,
            icon: () => pickSvg(PICK_ICONS.user),
            search: true,
            noun: trKey('common.player'),
            title: trKey('reviewPage.no_player')
          }
        )
      : null;

  const context = h(
    'div',
    { class: 'review-context' },
    map ? h('span', { class: 'review-map' }, typeof mapName === 'function' ? mapName(map) : map) : null,
    d.customName && map ? h('span', { class: 'review-context-name' }, d.customName) : null,
    d.date ? h('span', {}, typeof fmtDate === 'function' ? fmtDate(d.date) : String(d.date)) : null,
    score && result ? h('span', { class: `result-pill r-${result}` }, `${score.mine}:${score.enemy}`) : null,
    state.analyzing ? h('span', { class: 'review-context-loading' }, spinner(13), trKey('matches.reading_demo')) : null
  );

  const rosterHead = h(
    'div',
    { class: 'section-head review-section-head' },
    h('h3', {}, trKey('review.players')),
    h('span', { class: 'spacer' }),
    statsEntry.loading && !roster.length ? h('span', { class: 'hint' }, spinner(12), trKey('reviewPage.loading_stats')) : null,
    h('span', { class: 'hint' }, trKey('reviewPage.roster_hint'))
  );
  const rosterBody = roster.length
    ? reviewRosterTable(e, roster, selectedId)
    : statsEntry.error
      ? h('div', { class: 'err-box' }, trKey('reviewPage.stats_error', { error: statsEntry.error }))
      : h('div', { class: 'cb-loading' }, spinner(14), trKey('reviewPage.loading_stats'));

  const wrapper = page(
    head([
      matchPicker,
      playerPicker,
      h(
        'button',
        { class: 'btn review-open-match', type: 'button', onclick: () => showView('matches') },
        icon(ICONS.demo, 'aria-hidden="true"'),
        trKey('reviewPage.open_match')
      )
    ]),
    context,
    rosterHead,
    rosterBody,
    roster.length
      ? h(
          'div',
          { class: 'review-dossier' },
          h(
            'div',
            { class: 'review-col review-col-left' },
            reviewPanel('review-behaviour-panel', ...reviewBehaviourSection(selected, statsEntry)),
            reviewPanel('review-local-panel', ...reviewLocalPoolSection(selected, e))
          ),
          h(
            'div',
            { class: 'review-col review-col-right' },
            reviewPanel('review-aim-panel', ...reviewAimSection(selected, e)),
            reviewPanel('review-integrity-panel', ...reviewIntegritySection(selected, e))
          )
        )
      : statsEntry.loading
        ? null
        : h('div', { class: 'cb-empty-note review-no-players' }, trKey('reviewPage.no_players'))
  );
  renderContent(view, `review:${d.id || d.path}`, wrapper);
}

if (typeof module !== 'undefined' && module.exports)
  module.exports = {
    REVIEW_ROSTER_DEFAULT_SORT,
    reviewEntry,
    reviewStats,
    reviewBaseline,
    reviewIntegrity,
    reviewAim,
    reviewRoster,
    reviewOpenDemo,
    reviewProgressText,
    reviewStartTicks,
    reviewMatchInfo,
    reviewMatchPicker,
    aimHeadlineLevel,
    aimOddScore,
    integrityScore,
    baselineScore,
    renderReviewPage
  };
