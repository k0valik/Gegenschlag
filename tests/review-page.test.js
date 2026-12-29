const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..');
const reviewSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'review-page.js'), 'utf8');
const tableSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'table-ui.js'), 'utf8');

function h(tag, attrs = {}, ...children) {
  return {
    tag,
    attrs: attrs || {},
    children: children.flat(Infinity).filter(c => c != null && c !== false),
    addEventListener() {},
    replaceWith() {}
  };
}
function findAll(node, predicate, out = []) {
  if (Array.isArray(node)) {
    for (const child of node) findAll(child, predicate, out);
    return out;
  }
  if (!node || typeof node !== 'object') return out;
  if (predicate(node)) out.push(node);
  for (const child of node.children || []) findAll(child, predicate, out);
  return out;
}
const textOf = node => {
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (!node || typeof node !== 'object') return '';
  return (node.children || []).map(textOf).join('');
};
function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}
const flush = async () => {
  await new Promise(resolve => setTimeout(resolve, 0));
  await new Promise(resolve => setTimeout(resolve, 0));
};

function loadReview({ state: stateOverrides = {}, api, document: docOverrides } = {}) {
  const view = {
    children: [],
    replaceChildren(...nodes) {
      this.children = nodes.flat(Infinity).filter(Boolean);
    }
  };
  const progressEl = { textContent: '' };
  const document = {
    querySelector: sel => (sel === '#view-review' ? view : null),
    querySelectorAll: sel => (sel === '.review-progress-text' ? [progressEl] : []),
    getElementById: id => (id === 'review-progress' ? progressEl : null),
    addEventListener() {},
    ...docOverrides
  };
  const state = {
    view: 'review',
    demo: null,
    demos: [],
    analysis: null,
    analyzing: false,
    analysisError: null,
    env: { mySteamId: 'p1' },
    reviewPlayer: null,
    reviewSort: null,
    integMinor: false,
    tab: 'scoreboard',
    ...stateOverrides
  };
  const calls = { openDemo: [], showView: [], renderDetail: 0 };
  const cmpCalls = [];
  let progressCb = null;
  const apiStub = {
    onIntegrityProgress(cb) {
      progressCb = cb;
    },
    stats: () => Promise.reject(new Error('stats not stubbed')),
    baselineMatch: () => Promise.reject(new Error('baseline not stubbed')),
    integrityCached: () => Promise.resolve(null),
    integrity: () => Promise.reject(new Error('integrity not stubbed')),
    aim: () => Promise.reject(new Error('aim not stubbed')),
    ...api
  };
  const ctx = vm.createContext({
    state,
    api: apiStub,
    $: sel => (sel === '#view-review' ? view : null),
    h,
    trKey: (key, vars) => (vars ? `${key}:${JSON.stringify(vars)}` : key),
    trText: text => text,
    icon: () => h('svg'),
    ICONS: { demo: 'demo' },
    PICK_ICONS: { demo: 'demo', user: 'user', check: 'check' },
    pickSvg: () => h('span', { class: 'pick-ic' }),
    mapThumb: (map, fallback) => h('span', { class: 'map-thumb', 'data-map': map || '' }, map || fallback),
    select: (value, options, onchange, opts) =>
      h(
        'select',
        { value, onchange, title: opts?.title },
        options.map(o => o[1])
      ),
    cmpMenu: opts => {
      cmpCalls.push(opts);
      return h('button', { class: opts.cls || '', 'aria-haspopup': 'listbox' }, opts.trigger || null);
    },
    spinner: () => h('span', { class: 'spinner' }),
    fmtDate: d => `date:${d}`,
    mapName: m =>
      String(m || '')
        .replace(/^de_/, '')
        .replace(/^\w/, c => c.toUpperCase()),
    avatar: (name, id) => h('span', { class: 'avatar', title: name || id }, name || id),
    resultOf: (a, b) => (a > b ? 'w' : a < b ? 'l' : 'd'),
    warnMark: (level, title) => h('span', { class: `warn-mark ${level}`, title }, level),
    infoMark: text => h('span', { class: 'info-mark', title: text }),
    INTEG_LEVEL: { normal: ['Normal', ''], unusual: ['Unusual', 'new'], very: ['Very unusual', 'bad'] },
    SIGNAL_INFO: { hiddenPreaim: 'hidden preaim info' },
    INTEG_SORT_DEFAULT: { col: 'overall', dir: -1 },
    AIM_STATS: [
      {
        k: 'counterStrafe',
        n: 'counterStrafeN',
        min: 10,
        label: 'Counter-strafing',
        fmt: v => `${Math.round(v * 100)}%`,
        good: 0.75,
        bad: 0.56,
        tip: 'cs tip'
      }
    ],
    AIM_EVIDENCE: [
      {
        k: 'preAim',
        n: 'preAimN',
        min: 10,
        label: 'Pre-visibility aim',
        info: 'preaim info',
        fmt: v => `${v.toFixed(1)}°`,
        detail: p => `median of ${p.preAimN}`,
        tip: 'pa tip'
      }
    ],
    aimLevel: () => 'good',
    aimOdd: () => null,
    integrityMoments: (p, opts) => [h('div', { class: 'moments-stub', 'data-change': typeof opts?.onChange }, `Moments · ${p.name}`)],
    CommunityBaselineUI: {
      comparisonCard: (comp, opts) =>
        h('div', { class: 'cb-card-stub' }, `${opts?.name || 'player'}: ${comp?.outlierKeys?.length ? 'outlier' : 'typical'}`),
      caveatsBlock: () => h('div', { class: 'cb-caveats-stub' }, 'caveats'),
      baselineSummaryLine: () => h('div', { class: 'cb-baseline-stub' }, 'baseline-summary')
    },
    renderContent: (el, key, ...nodes) => {
      el.key = key;
      el.replaceChildren(...nodes);
    },
    renderDetail() {
      calls.renderDetail++;
    },
    openDemo(...args) {
      calls.openDemo.push(args);
      const d = args[0];
      if (d) state.demo = d;
      state.analyzing = true;
      return Promise.resolve();
    },
    showView(v) {
      calls.showView.push(v);
      state.view = v;
    },
    document,
    DependencyActions: null
  });
  vm.runInContext(tableSource, ctx);
  vm.runInContext(
    `${reviewSource}\nthis.__review = { REVIEW_ROSTER_DEFAULT_SORT, reviewEntry, reviewStats, reviewBaseline, reviewIntegrity, reviewAim, reviewRoster, reviewOpenDemo, reviewProgressText, reviewStartTicks, reviewMatchInfo, reviewMatchPicker, aimHeadlineLevel, aimOddScore, integrityScore, baselineScore, renderReviewPage };`,
    ctx
  );
  return { ctx, state, view, progressEl, calls, cmpCalls, review: ctx.__review, progress: cb => progressCb?.(cb) };
}

const demo = { id: 'd1', path: '/demos/d1.dem', name: 'match730_1.dem', date: 1000, summary: { map: 'de_dust2' } };

function statsFixture() {
  const player = (steamid, name, extra = {}) => ({
    steamid,
    name,
    team: 'A',
    kills: 5,
    deaths: 2,
    adr: 80,
    rating: 1.1,
    teamDamage: 0,
    teamKills: 0,
    teamFlashed: 0,
    teamBlindTime: 0,
    teamHeDamage: 0,
    teamFireDamage: 0,
    ...extra
  });
  return {
    me: 'p1',
    teams: [
      {
        id: 'A',
        mine: true,
        score: 13,
        players: [
          player('p1', 'Alpha', { teamDamage: 120, teamKills: 1, teamBlindTime: 1.5, teamHeDamage: 10, teamFireDamage: 3 }),
          player('p2', 'Bravo', { kills: 9 })
        ]
      },
      { id: 'B', mine: false, score: 7, players: [player('p3', 'Charlie', { team: 'B' })] }
    ]
  };
}
function aimFixture() {
  return {
    players: [
      {
        steamid: 'p1',
        name: 'Alpha',
        team: 'T',
        mine: true,
        odd: {},
        counterStrafe: 0.8,
        counterStrafeN: 12,
        preAim: 5.2,
        preAimN: 12
      }
    ],
    myTeam: 'T',
    lineOfSight: true
  };
}
function integrityFixture(overrides = {}) {
  return {
    players: [
      {
        steamid: 'p1',
        name: 'Alpha',
        team: 'T',
        mine: true,
        level: 'unusual',
        points: 1,
        signals: [
          {
            key: 'hiddenPreaim',
            label: 'Pre-aimed from cover',
            display: '2 of 20 cover appearances',
            normal: '0 – 1',
            level: 'unusual',
            tip: 'tip'
          }
        ],
        moments: [{ kind: 'contact', round: 1, clock: 5, tick: 100, text: 'moment' }]
      }
    ],
    myTeam: 'T',
    lineOfSight: true,
    ...overrides
  };
}
function baselineFixture() {
  return {
    available: true,
    baseline: { demos: { geometry: 10, total: 12 }, playerMatches: 1, sampleCounts: {} },
    players: [
      {
        steamid: 'p1',
        name: 'Alpha',
        comparison: { available: true, outlierKeys: ['reaction'], watchKeys: [], metrics: {} }
      }
    ]
  };
}

test('Review empty state pauses with a compact match picker and links to Matches', () => {
  const first = { ...demo, date: 3000 };
  const second = { id: 'd2', path: '/demos/d2.dem', name: 'other.dem', date: 2000 };
  const { state, view, calls, review } = loadReview({ state: { demo: null, demos: [second, first] } });
  review.renderReviewPage();
  const tree = view.children;
  assert.match(textOf(tree), /reviewPage\.no_match_title/);
  assert.match(textOf(tree), /reviewPage\.no_match_body/);
  const picks = findAll(tree, n => n.tag === 'button' && n.attrs.class === 'review-pick');
  assert.equal(picks.length, 2);
  assert.match(textOf(picks[0]), /date:3000/, 'newest match first');
  picks[0].attrs.onclick();
  assert.equal(calls.openDemo.length, 1);
  assert.equal(calls.openDemo[0][0], first);
  assert.equal(calls.openDemo[0][3].keepView, true, 'picking keeps Review as the active view');
});

test('Review composition loads progressively and refreshes baseline after aim facts arrive', async () => {
  const statsD = deferred();
  const firstBaselineD = deferred();
  const secondBaselineD = deferred();
  const cachedD = deferred();
  const integD = deferred();
  const aimD = deferred();
  const baselineCalls = [];
  let integrityCalls = 0;
  let aimCalls = 0;
  const api = {
    stats: () => statsD.promise,
    baselineMatch: () => {
      const d = baselineCalls.length === 0 ? firstBaselineD : secondBaselineD;
      baselineCalls.push(d);
      return d.promise;
    },
    integrityCached: () => cachedD.promise,
    integrity: () => {
      integrityCalls++;
      return integD.promise;
    },
    aim: () => {
      aimCalls++;
      return aimD.promise;
    }
  };
  const state = {
    demo,
    demos: [demo],
    analysis: {
      map: 'de_dust2',
      player: { steamid: 'p1', name: 'Alpha' },
      players: [
        { steamid: 'p1', name: 'Alpha' },
        { steamid: 'p2', name: 'Bravo' },
        { steamid: 'p3', name: 'Charlie' }
      ],
      score: { mine: 13, enemy: 7 }
    }
  };
  const { state: st, view, review, progress, progressEl } = loadReview({ state, api });
  review.renderReviewPage();
  await flush();

  // Cached check first; background tick pass waits for it. Baseline + stats start immediately.
  assert.equal(baselineCalls.length, 1);
  assert.equal(integrityCalls, 0);
  assert.equal(aimCalls, 0);
  const initial = textOf(view.children);
  assert.match(initial, /reviewPage\.title/);
  assert.match(initial, /reviewPage\.subtitle/);
  assert.ok(findAll(view.children, n => String(n.attrs.class || '').includes('review-page')).length === 1);

  statsD.resolve(statsFixture());
  await flush();
  let tree = view.children;
  const afterStats = textOf(tree);
  assert.match(afterStats, /Alpha/);
  assert.match(afterStats, /Bravo/);
  assert.match(afterStats, /Charlie/);
  assert.match(afterStats, /120/, 'behaviour team damage is visible before integrity finishes');
  assert.match(afterStats, /reviewPage\.running_ticks/, 'integrity progress loading card is visible beside available sections');
  assert.equal(st.reviewPlayer, 'p1', 'selection defaults to the POV/me player');
  assert.match(textOf(tree), /13:7/);
  assert.equal(integrityCalls, 0, 'integrity still waits for integrityCached');
  assert.equal(baselineCalls.length, 1);

  // Roster headers are sortable.
  const rosterHeaders = findAll(tree, n => n.tag === 'th');
  for (const th of rosterHeaders) assert.ok(['ascending', 'descending', 'none'].includes(th.attrs['aria-sort']));
  const tdmgHeader = rosterHeaders.find(th => textOf(th).startsWith('TDMG'));
  tdmgHeader.attrs.onclick();
  assert.equal(JSON.stringify(st.reviewSort), JSON.stringify({ col: 'beh:TDMG', dir: -1 }));

  cachedD.resolve(null);
  await flush();
  assert.equal(integrityCalls, 1);
  assert.equal(aimCalls, 1);
  assert.equal(baselineCalls.length, 1, 'baseline is not reloaded until aim facts arrive');

  progress({ id: 'd1', progress: 0.5, phase: 'demo' });
  assert.equal(progressEl.textContent, '50%');
  progress({ id: 'd1', progress: 0.1, phase: 'radar' });
  assert.equal(progressEl.textContent, 'dependencies.geometry_radar_fallback');

  // Aim finishes: baseline reloads because its first request ran before aim facts were cached.
  aimD.resolve(aimFixture());
  await flush();
  assert.equal(baselineCalls.length, 2, 'baseline refresh triggered after aim facts become available');
  // The stale first baseline response (e.g. no_aim) must not overwrite the new request.
  firstBaselineD.resolve({ available: false, reason: 'no_aim', players: [] });
  await flush();
  assert.doesNotMatch(textOf(view.children), /communityBaseline\.match_no_aim/);
  secondBaselineD.resolve(baselineFixture());
  await flush();
  tree = view.children;
  const afterBaseline = textOf(tree);
  assert.match(afterBaseline, /Alpha: outlier/);
  assert.match(afterBaseline, /communityBaseline\.outlier_count/, 'roster baseline cell reflects the loaded comparison');
  assert.match(afterBaseline, /caveats/);
  assert.match(afterBaseline, /baseline-summary/);
  const leftCol = findAll(view.children, n => String(n.attrs.class || '').includes('review-col-left'))[0];
  const rightCol = findAll(view.children, n => String(n.attrs.class || '').includes('review-col-right'))[0];
  assert.ok(leftCol && rightCol, 'dossier uses balanced left/right columns');
  assert.equal(
    leftCol.children
      .map(c =>
        String(c.attrs.class || '')
          .split(' ')
          .find(x => x !== 'review-panel' && x.endsWith('-panel'))
      )
      .join(','),
    'review-behaviour-panel,review-local-panel',
    'left column stacks Behaviour then Local pool comparison'
  );
  assert.equal(
    rightCol.children
      .map(c =>
        String(c.attrs.class || '')
          .split(' ')
          .find(x => x !== 'review-panel' && x.endsWith('-panel'))
      )
      .join(','),
    'review-aim-panel,review-integrity-panel',
    'right column stacks Aim then Integrity'
  );
  assert.equal(findAll(view.children, n => String(n.attrs.class || '').includes('review-local-card')).length, 1);
  assert.equal(findAll(view.children, n => String(n.attrs.class || '').includes('review-local-aside')).length, 0);
  assert.match(afterBaseline, /Counter-strafing/);
  assert.match(afterBaseline, /Pre-visibility aim/);

  integD.resolve(integrityFixture());
  await flush();
  tree = view.children;
  const finalText = textOf(tree);
  assert.match(finalText, /Pre-aimed from cover/);
  assert.match(finalText, /2 of 20 cover appearances/);
  assert.match(finalText, /Moments · Alpha/);
  assert.match(finalText, /reviewPage\.open_match/);

  // Selecting another player updates the page-local selection.
  const bravoRow = findAll(tree, n => n.tag === 'tr' && textOf(n).includes('Bravo'))[0];
  bravoRow.attrs.onclick();
  assert.equal(st.reviewPlayer, 'p2');
});

test('Review keeps other sections when integrity fails and when aim fails independently', async () => {
  const api = {
    stats: () => Promise.resolve(statsFixture()),
    baselineMatch: () => Promise.resolve(baselineFixture()),
    integrityCached: () => Promise.resolve(null),
    integrity: () => Promise.reject(new Error('bad tick')),
    aim: () => Promise.resolve(aimFixture())
  };
  const state = {
    demo,
    demos: [demo],
    analysis: {
      map: 'de_dust2',
      player: { steamid: 'p1', name: 'Alpha' },
      players: [{ steamid: 'p1', name: 'Alpha' }],
      score: { mine: 13, enemy: 7 }
    }
  };
  const { view, review } = loadReview({ state, api });
  review.renderReviewPage();
  await flush();
  const failedIntegrity = textOf(view.children);
  assert.match(failedIntegrity, /reviewPage\.integrity_error:.*bad tick/);
  assert.match(failedIntegrity, /Alpha: outlier/);
  assert.match(failedIntegrity, /Counter-strafing/);
  assert.match(failedIntegrity, /Alpha/);

  const goalErr = loadReview({
    state: {
      ...state,
      analysis: { ...state.analysis }
    },
    api: {
      stats: () => Promise.resolve(statsFixture()),
      baselineMatch: () => Promise.resolve(baselineFixture()),
      integrityCached: () => Promise.resolve(integrityFixture()),
      integrity: () => Promise.resolve(integrityFixture()),
      aim: () => Promise.reject(new Error('no shots'))
    }
  });
  goalErr.review.renderReviewPage();
  await flush();
  const failedAim = textOf(goalErr.view.children);
  assert.match(failedAim, /reviewPage\.aim_error:.*no shots/);
  assert.match(failedAim, /Pre-aimed from cover/);
  assert.match(failedAim, /Alpha: outlier/);
});

test('Review renders cached integrity immediately and still starts the background aim pass safely', async () => {
  const aimD = deferred();
  let integrityCalls = 0;
  let aimCalls = 0;
  const api = {
    stats: () => Promise.resolve(statsFixture()),
    baselineMatch: () => Promise.resolve(baselineFixture()),
    integrityCached: () => Promise.resolve(integrityFixture()),
    integrity: () => {
      integrityCalls++;
      return Promise.resolve(integrityFixture());
    },
    aim: () => {
      aimCalls++;
      return aimD.promise;
    }
  };
  const state = {
    demo,
    demos: [demo],
    analysis: {
      map: 'de_dust2',
      player: { steamid: 'p1', name: 'Alpha' },
      players: [{ steamid: 'p1', name: 'Alpha' }],
      score: { mine: 13, enemy: 7 }
    }
  };
  const { view, review } = loadReview({ state, api });
  review.renderReviewPage();
  await flush();
  assert.match(textOf(view.children), /Pre-aimed from cover/);
  assert.equal(integrityCalls, 1);
  assert.equal(aimCalls, 1);
  aimD.resolve(aimFixture());
  await flush();
  assert.match(textOf(view.children), /Counter-strafing/);
});

test('Review match picker carries map thumb, map name, date, score and custom name in trigger, options and empty picker', async () => {
  const current = {
    ...demo,
    id: 'd1',
    path: '/demos/d1.dem',
    date: 3000,
    customName: 'Premier clutch night',
    summary: { map: 'de_mirage', score: { mine: 13, enemy: 7 } }
  };
  const other = {
    id: 'd2',
    path: '/demos/d2.dem',
    name: 'match730_2.dem',
    date: 2000,
    summary: { map: 'de_nuke', score: { mine: 5, enemy: 13 } }
  };
  const pendingApi = {
    stats: () => new Promise(() => {}),
    baselineMatch: () => new Promise(() => {}),
    integrityCached: () => new Promise(() => {}),
    onIntegrityProgress() {}
  };
  const state = {
    demo: current,
    demos: [other, current],
    analysis: {
      map: 'de_mirage',
      player: { steamid: 'p1', name: 'Alpha' },
      players: [{ steamid: 'p1', name: 'Alpha' }],
      score: { mine: 13, enemy: 7 }
    }
  };
  const { view, cmpCalls, calls, review } = loadReview({ state, api: pendingApi });
  review.renderReviewPage();
  const picker = cmpCalls.find(c => String(c.cls || '').includes('review-match-pick'));
  assert.ok(picker, 'rich match picker uses cmpMenu');
  assert.equal(picker.value, 'd1');
  assert.equal(picker.right, true);
  assert.match(picker.noun, /nav\.matches/);
  const trigger = textOf(picker.trigger);
  assert.match(trigger, /Mirage/);
  assert.match(trigger, /Premier clutch night/);
  assert.match(trigger, /date:3000/);
  assert.match(trigger, /13:7/);
  const triggerThumb = findAll(picker.trigger, n => n.attrs.class === 'map-thumb')[0];
  assert.equal(triggerThumb.attrs['data-map'], 'de_mirage');

  assert.equal(picker.items.length, 2);
  assert.equal(picker.items.map(i => i.value).join(','), 'd1,d2', 'newest match first');
  const currentItem = picker.items[0];
  assert.match(currentItem.label, /Mirage/);
  assert.match(currentItem.label, /Premier clutch night/);
  assert.match(currentItem.label, /date:3000/);
  assert.match(currentItem.label, /13:7/);
  const currentContent = textOf(currentItem.content());
  assert.match(currentContent, /Mirage/);
  assert.match(currentContent, /Premier clutch night/);
  assert.match(currentContent, /date:3000/);
  assert.match(currentContent, /13:7/);
  const currentThumb = findAll(currentItem.content(), n => n.attrs.class === 'map-thumb')[0];
  assert.equal(currentThumb.attrs['data-map'], 'de_mirage');
  assert.equal(findAll(currentItem.content(), n => n.attrs.class === 'cmp-menu-check' && n.children.length).length, 1);

  const otherItem = picker.items[1];
  const otherText = textOf(otherItem.content());
  assert.match(otherText, /Nuke/);
  assert.match(otherText, /date:2000/);
  assert.match(otherText, /5:13/);
  assert.doesNotMatch(otherItem.label, /Premier clutch night/);
  const otherThumb = findAll(otherItem.content(), n => n.attrs.class === 'map-thumb')[0];
  assert.equal(otherThumb.attrs['data-map'], 'de_nuke');

  picker.onpick('d2');
  assert.equal(calls.openDemo.length, 1);
  assert.equal(calls.openDemo[0][0], other);
  assert.equal(calls.openDemo[0][3].keepView, true);

  // The empty-state match picker uses the same metadata and map visual.
  const empty = loadReview({ state: { demo: null, demos: [other, current] }, api: pendingApi });
  empty.review.renderReviewPage();
  const picks = findAll(empty.view.children, n => n.tag === 'button' && n.attrs.class === 'review-pick');
  assert.equal(picks.length, 2);
  assert.match(textOf(picks[0]), /Mirage/);
  assert.match(textOf(picks[0]), /Premier clutch night/);
  assert.match(textOf(picks[0]), /date:3000/);
  assert.match(textOf(picks[0]), /13:7/);
  assert.equal(findAll(picks[0], n => n.attrs.class === 'map-thumb')[0].attrs['data-map'], 'de_mirage');
});
