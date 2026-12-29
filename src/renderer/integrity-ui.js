/* global $, api, state, h, icon, ICONS, clamp, pct, fmtNum, fmtDate, warnMark, infoMark, worseWarn, WARN_LABEL, spinner, toast, guard, copyText, renderDetail, renderContent, mapName, avatar, sideIcon, showInReplay, openDemo, trKey, DependencyActions, TableUI */
'use strict';

// Integrity tab (extracted from app.js; loaded after it): integrity data/progress, anomaly view,
// moments and replay jump helper. Keeps legacy global names used by match tabs/feature modules.

// ---------- Integrity (aim and game-sense anomalies) ----------
// Built once per demo in the main process (about 10 seconds the first time), then cached.
function integrityData() {
  const d = state.demo;
  if (state.integ?.id === d.id) return state.integ;
  if (state.integLoading !== d.id) {
    state.integLoading = d.id;
    state.integProgress = 0;
    state.integPhase = null;
    (async () => {
      try {
        // First-use consent for the optional map geometry pack (explicit download action only;
        // skipping continues with the radar fallback and never downloads).
        if (globalThis.DependencyActions?.geometryGate) await globalThis.DependencyActions.geometryGate({ reason: 'integrity' });
        const v = await api.integrity(d.path);
        state.integ = { id: d.id, value: v };
      } catch (e) {
        state.integ = { id: d.id, error: e.message };
      } finally {
        if (state.integLoading === d.id) state.integLoading = null;
        if (state.demo?.id === d.id && state.tab === 'integrity') renderDetail();
      }
    })();
  }
  return null;
}
const integProgressText = () =>
  state.integPhase === 'radar' ? trKey('dependencies.geometry_radar_fallback') : `${Math.round((state.integProgress || 0) * 100)}%`;
api.onIntegrityProgress(({ id, progress, phase }) => {
  if (state.integLoading !== id) return;
  state.integProgress = progress;
  state.integPhase = phase;
  const el = document.getElementById('integ-progress');
  if (el) el.textContent = trText(integProgressText());
});

const INTEG_LEVEL = { normal: ['Normal', ''], unusual: ['Unusual', 'new'], very: ['Very unusual', 'bad'] };
const INTEG_SORT_DEFAULT = { col: 'overall', dir: -1 };
const integLevelRank = p => (p.level === 'very' ? 2 : p.level === 'unusual' ? 1 : 0);
function integSignalSortValue(p, key) {
  const s = (p.signals || []).find(x => x.key === key);
  if (!s) return null;
  if (typeof s.value === 'number' && Number.isFinite(s.value)) return s.value;
  return TableUI.parseNumber(s.display);
}
const integSortSpecs = players => {
  const first = players[0];
  const specs = {
    player: { type: 'text', value: p => p.name, defaultDir: 1 },
    overall: { type: 'number', value: p => integLevelRank(p) * 1000 + (Number(safeNum(p.points)) || 0), defaultDir: -1 },
    killHs: {
      type: 'number',
      value: p => (Number(p.context?.kills) || 0) * 1000 + (Number(p.context?.hsPct) || 0),
      defaultDir: -1
    }
  };
  for (const signal of first?.signals || []) {
    specs[signal.key] = {
      type: 'number',
      value: p => integSignalSortValue(p, signal.key),
      defaultDir: -1
    };
  }
  return specs;
};
const safeNum = v => (typeof v === 'number' && Number.isFinite(v) ? v : 0);
function integSortState(players) {
  const specs = integSortSpecs(players);
  const cur = state.integSort;
  if (cur && specs[cur.col] && (cur.dir === 1 || cur.dir === -1)) return cur;
  return INTEG_SORT_DEFAULT;
}
const MOMENT_KIND = {
  snap: 'Aim without mouse',
  track: 'Followed through a wall',
  wallhit: 'Hit through a wall',
  contact: 'Aimed where they appeared',
  convergence: 'Snap convergence',
  landing: 'First-tick hit',
  irregular: 'Irregular kill'
};
// Plain-language one-liners for the newer provisional signals; the column header keeps the full
// technical definition and normal range in its own tooltip.
const SIGNAL_INFO = {
  hiddenPreaim:
    'How often the crosshair was already on an enemy as they came into view from behind cover; common angles can explain it, so it is not proof.',
  isolatedSnaps:
    'Sharp no-mouse turns that landed on an enemy on a quiet tick and then fired; turn keys or input quirks can look similar, so it is not proof.',
  convergence:
    'How often a shot that hit followed one sharp, smooth snap onto the target; flicks and pre-fire can look similar, so it is not proof.',
  landing:
    'How often the first aimed shot came within one tick of seeing an enemy and hit; one can be pre-fire or luck, so it is not proof.',
  fastTtd: 'How often first damage landed within 100 ms of seeing an enemy; pre-firing known angles can explain it, so it is not proof.',
  irregular: 'Kills that were airborne, through cover or no-scope by context; rare skill or luck can explain them, so it is not proof.'
};

function integrityView() {
  const st = integrityData();
  if (!st)
    return h(
      'div',
      { class: 'empty' },
      spinner(24),
      h('h2', {}, 'Checking every player’s aim…'),
      h(
        'div',
        {},
        'Going through every tick of the match: view angles, mouse movement and who could see whom through the map’s walls. Only the first time for each match: it takes about 10 seconds. ',
        h('b', { id: 'integ-progress' }, integProgressText())
      )
    );
  if (st.error) return h('div', { class: 'empty' }, h('h2', {}, 'Could not check this demo'), h('div', { class: 'err-box' }, st.error));

  const { players } = st.value;
  if (!players.length) return h('div', { class: 'empty' }, h('h2', {}, 'No players to check'));
  const sel = players.find(p => p.steamid === state.integPlayer) || players[0];
  const teamName = p => (p.team == null ? '' : p.team === st.value.myTeam ? 'Your team' : 'Opponents');
  const specs = integSortSpecs(players);
  const sort = integSortState(players);
  const sorted = TableUI.sortRows(players, {
    ...specs[sort.col],
    dir: sort.dir,
    tie: (a, b) => String(a.name || '').localeCompare(String(b.name || ''))
  });
  const setSort = col => {
    const spec = specs[col] || { defaultDir: -1 };
    state.integSort = TableUI.nextSort(sort, col, spec.defaultDir);
    renderDetail();
  };
  const sortHeader = (col, cls, title, ...children) =>
    h(
      'th',
      {
        class: `${cls || ''} ${sort.col === col ? 'sorted' : ''}`.trim(),
        title,
        'aria-sort': TableUI.ariaSort(sort, col),
        tabindex: '0',
        onclick: () => setSort(col),
        onkeydown: e => {
          if (e.key !== 'Enter' && e.key !== ' ') return;
          e.preventDefault();
          setSort(col);
        }
      },
      ...children,
      TableUI.sortIndicator(sort, col)
    );
  const table = h(
    'table',
    { class: 'sb integ' },
    h(
      'thead',
      {},
      h(
        'tr',
        {},
        sortHeader(
          'player',
          'team lead',
          trKey('reviewPage.sort_player_name'),
          'Player',
          h('span', { class: 'team-key' }, h('i', { class: 'ally' }), 'your team', h('i', { class: 'foe' }), 'opponents')
        ),
        sortHeader('overall', '', 'One very unusual signal, or two unusual ones, make a player very unusual', 'Overall'),
        ...sel.signals.map(c =>
          sortHeader(c.key, '', `${c.tip}\n\nNormal: ${c.normal}`, c.label, SIGNAL_INFO[c.key] ? infoMark(SIGNAL_INFO[c.key]) : null)
        ),
        sortHeader('killHs', '', 'Kills and headshot percentage, for context', 'K · HS%')
      )
    ),
    h(
      'tbody',
      {},
      ...sorted.map(p =>
        h(
          'tr',
          {
            class: `${p.steamid === sel.steamid ? 'on' : ''} ${p.mine ? 'me' : ''} ${p.team == null ? '' : p.team === st.value.myTeam ? 'ally' : 'foe'}`,
            title: 'Show this player’s moments',
            onclick: () => {
              state.integPlayer = p.steamid;
              renderDetail();
            }
          },
          h('td', { class: 'name', title: teamName(p) }, steamAvatar(p.name, p.steamid, 'sm'), p.name),
          h(
            'td',
            {},
            p.level === 'normal'
              ? h('span', { class: 'integ-ok-text' }, 'Normal')
              : h('span', { class: `pill ${INTEG_LEVEL[p.level][1]}` }, INTEG_LEVEL[p.level][0])
          ),
          ...p.signals.map(s => {
            const m = /^(.*) · ([\d.]+×)$/.exec(s.display || '');
            return h(
              'td',
              { class: `integ-${s.level}`, title: `Normal: ${s.normal}` },
              m ? [m[1], h('small', { class: 'integ-x' }, `${m[2]} normal`)] : s.display
            );
          }),
          h('td', {}, `${p.context.kills} · ${p.context.hsPct}%`)
        )
      )
    )
  );

  return [
    h(
      'div',
      { class: 'section-head' },
      h('h3', {}, 'Integrity'),
      h('span', { class: 'spacer' }),
      h(
        'span',
        { class: 'hint' },
        'Red flags read from the demo, not proof · pick a player to see their moments below · hover a column for what it measures'
      )
    ),
    st.value.lineOfSight ? null : h('div', { class: 'integ-note' }, trKey('dependencies.geometry_unavailable_integrity')),
    h('div', { class: 'sb-wrap' }, table),
    ...integrityMoments(sel)
  ];
}

function integrityMoments(p, opts = {}) {
  const minor = p.moments.filter(m => m.minor);
  const showMinor = !!state.integMinor;
  const list = showMinor ? p.moments : p.moments.filter(m => !m.minor);
  const onMinorChange = typeof opts.onChange === 'function' ? opts.onChange : () => renderDetail();
  const row = m =>
    h(
      'div',
      { class: `integ-moment ${m.strong ? 'strong' : ''}` },
      h(
        'div',
        { class: 'round-box' },
        h('div', { class: 'l' }, 'Round'),
        h('div', { class: 'n' }, m.round),
        h('div', { class: 'l' }, fmtDur(m.clock))
      ),
      h('div', { class: 'integ-text' }, h('span', { class: `tag integ-${m.kind}` }, MOMENT_KIND[m.kind]), h('div', {}, m.text)),
      h(
        'div',
        { class: 'integ-actions' },
        h(
          'button',
          {
            class: 'btn',
            title: 'Open the 2D replay 2 s before this moment, viewing the match as this player',
            onclick: () => showInReplay(p.steamid, m.tick)
          },
          icon(ICONS.play),
          '2D replay'
        ),
        viewInCs2Button(
          'View in CS2',
          'btn',
          m.kind === 'snap'
            ? 'Opens the demo in CS2 in this player’s eyes 3 s before the snap and pauses right after it'
            : 'Opens the demo in CS2 in this player’s eyes 3 s before this moment',
          () => ({
            tick: m.kind === 'snap' ? m.tick + 2 : m.tick,
            lead: 3,
            pause: m.kind === 'snap' || m.kind === 'convergence' || m.kind === 'landing',
            name: p.name,
            steamid: p.steamid
          }),
          m.kind === 'snap' || m.kind === 'convergence' || m.kind === 'landing'
            ? 'Paused right after the shot in CS2. Use the demo controls (Shift+F2) to step back and forth.'
            : 'The demo is playing in the CS2 window.'
        )
      )
    );
  return [
    h(
      'div',
      { class: 'section-head' },
      h('h3', { class: 'with-avatar' }, steamAvatar(p.name, p.steamid, 'sm'), `Moments · ${p.name}`),
      minor.length
        ? toggle(
            `Show ${minor.length} weaker moment${minor.length > 1 ? 's' : ''}`,
            showMinor,
            v => {
              state.integMinor = v;
              onMinorChange(v);
            },
            'Every time the crosshair was already on an unknown enemy as they came into view (good crosshair placement does this too, so one by one they mean little), and snaps onto an enemy without a shot.'
          )
        : null,
      h('span', { class: 'spacer' }),
      p.context.mouselessOther
        ? h(
            'span',
            {
              class: 'hint',
              title:
                'Snaps without mouse movement that were not onto an enemy followed by a shot: turn keys, a controller, lag or the server moving the view. Not counted.'
            },
            p.context.mouselessOther >= 20
              ? `Often turns without the mouse (${p.context.mouselessOther}×): turn keys or a controller?`
              : `${p.context.mouselessOther} other snap${p.context.mouselessOther > 1 ? 's' : ''} without mouse (not counted)`
          )
        : null
    ),
    list.length
      ? h('div', { class: 'integ-moments' }, ...list.map(row))
      : h('div', { class: 'integ-none' }, 'Nothing stood out for this player.')
  ];
}

// Opens the 2D replay at a tick, viewing the match as that player.
function showInReplay(steamid, tick) {
  navBatch(() => {
    state.radar.jump = tick;
    state.radar.mode = '2d'; // these buttons say "2D replay"
    if (state.analysis?.player?.steamid !== steamid) openDemo(state.demo, steamid, 'radar');
    else {
      state.tab = 'radar';
      renderDetail();
    }
  });
}

// Map art, radar images and zoom/pan helpers live in map-art.js, radar-images.js and zoom-pan.js (loaded after this file).

// Heatmap page lives in heatmap.js (loaded after this file).

// 2D replay page and drawing live in replay.js and replay-draw.js (loaded after this file).

if (typeof module !== 'undefined' && module.exports)
  module.exports = {
    integrityData,
    integProgressText,
    INTEG_LEVEL,
    INTEG_SORT_DEFAULT,
    MOMENT_KIND,
    SIGNAL_INFO,
    integSortSpecs,
    integSignalSortValue,
    integrityView,
    integrityMoments,
    showInReplay
  };
