const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { loadCatalog, flattenCatalog } = require('../src/lib/i18n');

const source = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'insights.js'), 'utf8');
const catalog = flattenCatalog(loadCatalog());
const INFO_KEYS = {
  preAim: 'communityBaseline.info_pre_aim',
  convergenceShare: 'communityBaseline.info_convergence',
  landingInstantShare: 'communityBaseline.info_landing',
  ttdSub100: 'communityBaseline.info_ttd_sub100'
};

function h(tag, attrs = {}, ...children) {
  return {
    tag,
    attrs: attrs || {},
    children: children.flat(Infinity).filter(c => c != null && c !== false),
    addEventListener() {},
    replaceWith() {}
  };
}
const textOf = node => {
  if (Array.isArray(node)) return node.map(textOf).join('\n');
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (!node || typeof node !== 'object') return '';
  return [
    ...(node.attrs?.title ? [node.attrs.title] : []),
    ...(node.attrs?.html ? [node.attrs.html] : []),
    ...(node.children || []).map(textOf)
  ].join('\n');
};

function loadInsights() {
  const state = { demo: { id: 'd1' }, aimRes: null, aimPlayer: 'p1', aimMoments: 'moving', aimProg: null };
  const context = vm.createContext({
    state,
    api: { onIntegrityProgress() {}, onAimBatch() {}, onProfileChanged() {} },
    h,
    trKey: key => key,
    trText: text => text,
    warnMark: () => null,
    infoMark: text => (text ? h('span', { class: 'info-mark', title: text, 'aria-label': text, role: 'img' }, 'i') : null),
    worseWarn: () => null,
    warnKey: () => null,
    WARN_LABEL: {},
    icon: () => h('svg'),
    ICONS: {},
    spinner: () => h('span'),
    avatar: (name, id) => h('span', {}, name || id),
    viewInCs2Button: () => null,
    fmtDur: v => String(v),
    fmtNum: v => String(v),
    povId: () => 'p1',
    showInReplay() {},
    renderDetail() {},
    renderOverview() {},
    reloadProfileSoon() {},
    renderProg() {}
  });
  vm.runInContext(`${source}\nthis.__aim = { AIM_STATS, AIM_EVIDENCE, AIM_PROG_STATS, aimValues, aimProgression, aimView };`, context);
  return { ...context.__aim, state };
}

function makePlayer(overrides = {}) {
  return {
    steamid: 'p1',
    name: 'Alpha',
    team: null,
    mine: true,
    shots: 20,
    hits: 10,
    counterStrafe: 0.8,
    counterStrafeN: 10,
    firstBullet: 0.4,
    firstBulletN: 10,
    spray: 0.25,
    sprayN: 8,
    headHits: 0.4,
    timeToDamage: 300,
    timeToDamageN: 12,
    crosshair: 5,
    crosshairN: 12,
    reaction: 400,
    reactionN: 20,
    fastReactions: 0.1,
    preAim: 5.4,
    preAimN: 12,
    ttdSub100: 0.25,
    convergenceN: 3,
    convergenceEligibleN: 12,
    convergenceShare: 0.25,
    convergenceStrongN: 2,
    convergenceSubtleN: 1,
    landingInstantN: 1,
    landingFastN: 2,
    landingInstantShare: 0.05,
    odd: {},
    byClass: {},
    rounds: [],
    moving: [],
    caught: [],
    ...overrides
  };
}

function makeSummary(player, { los = true } = {}) {
  return {
    players: [player],
    myTeam: null,
    lineOfSight: los,
    visibility: los ? 'geometry' : 'radar',
    roundNums: [],
    halves: [],
    tickrate: 64
  };
}

test('aimValues pools new aim evidence and excludes radar fallback from its samples', () => {
  const { aimValues } = loadInsights();
  const geometry = {
    los: true,
    stop: [8, 10],
    first: [5, 10],
    spray: [3, 10],
    hits: 10,
    head: 4,
    ttd: [80, 200, 400],
    xhair: [4, 6],
    reaction: [0, 94, 300],
    preAimSamples: [2, 4, 12],
    convergence: [{ class: 'strong' }, { class: 'subtle' }],
    convergenceEligibleN: 5,
    landingInstant: [{ tick: 1 }]
  };
  const fallback = { los: false, stop: [1, 2], first: [0, 2], spray: [0, 1], hits: 1, head: 0, ttd: [1], reaction: [0], xhair: [0] };
  const v = aimValues([geometry, fallback]);
  assert.equal(JSON.stringify(v.preAim), JSON.stringify([4, 3]));
  assert.equal(JSON.stringify(v.convergenceShare), JSON.stringify([0.4, 5]));
  assert.equal(v.landingInstantShare[0], 1 / 3);
  assert.equal(v.landingInstantShare[1], 3);
  assert.equal(v.ttdSub100[0], 1 / 3);
  assert.equal(v.ttdSub100[1], 3);
  assert.equal(v.counterStrafe[1], 12, 'visibility-independent counts still include fallback');

  const roundShape = aimValues([
    {
      stop: [4, 5],
      first: [2, 5],
      spray: [1, 4],
      hits: 3,
      head: 1,
      ttd: [50, 150],
      xhair: [3],
      reaction: [16, 200],
      preAim: [3, 5],
      convergence: [{ class: 'strong' }],
      convergenceEligible: 4,
      landingInstant: [{ tick: 1 }]
    }
  ]);
  assert.equal(JSON.stringify(roundShape.preAim), JSON.stringify([4, 2]));
  assert.equal(JSON.stringify(roundShape.convergenceShare), JSON.stringify([0.25, 4]));
  assert.equal(JSON.stringify(roundShape.landingInstantShare), JSON.stringify([0.5, 2]));
  assert.equal(JSON.stringify(roundShape.ttdSub100), JSON.stringify([0.5, 2]));
});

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

test('Aim tab wires evidence tiles, labels, tooltips and radar fallback caveats', () => {
  const { AIM_EVIDENCE } = loadInsights();
  assert.equal(
    JSON.stringify(AIM_EVIDENCE.map(e => e.label)),
    JSON.stringify(['Pre-visibility aim', 'Snap convergence', 'First-tick hits', 'Damage ≤ 100 ms'])
  );
  for (const e of AIM_EVIDENCE) {
    assert.match(e.info, /not proof/i, `${e.label} one-liner states its limit`);
    const entry = catalog[INFO_KEYS[e.k]];
    assert.ok(entry, `${e.label} one-liner has a catalog entry`);
    assert.equal(entry.en, e.info, `${e.label} one-liner matches its English catalog entry`);
    assert.ok(entry.hu && entry.hu.trim(), `${e.label} one-liner has a Hungarian catalog entry`);
  }
  const player = makePlayer();
  const ctx = loadInsights();
  ctx.state.aimRes = { id: 'd1', value: makeSummary(player) };
  const html = textOf(ctx.aimView());
  assert.match(html, /Advanced aim evidence · Alpha/);
  assert.match(html, /Pre-visibility aim/);
  assert.match(html, /5\.4°/);
  assert.match(html, /Snap convergence/);
  assert.match(html, /25%/);
  assert.match(html, /3 of 12 landed first shots \(2 strong · 1 subtle\)/);
  assert.match(html, /First-tick hits/);
  assert.match(html, /1 of 20 reactions landed; 2 within 3 ticks/);
  assert.match(html, /Damage ≤ 100 ms/);
  assert.match(html, /Uncalibrated review leads, not anomaly warnings/);
  assert.match(html, /not proof/);
  const marks = findAll(ctx.aimView(), node => node.attrs?.class === 'info-mark');
  assert.equal(marks.length, AIM_EVIDENCE.length, 'each evidence tile has one visible info marker');
  assert.equal(JSON.stringify(marks.map(mark => mark.attrs.title)), JSON.stringify(AIM_EVIDENCE.map(e => e.info)));
  for (const mark of marks) {
    assert.equal(mark.attrs.title, mark.attrs['aria-label']);
    assert.equal(mark.attrs.role, 'img');
    assert.equal(mark.children[0], 'i');
  }

  // Radar fallback: the evidence is shown as unavailable, not as a rough number.
  ctx.state.aimRes = { id: 'd1', value: makeSummary(player, { los: false }) };
  const radar = textOf(ctx.aimView());
  assert.match(radar, /needs map geometry/);
  assert.doesNotMatch(radar, /5\.4°/);
  assert.match(radar, /Map geometry is unavailable for this match \(radar fallback\)/);
  assert.equal(findAll(ctx.aimView(), node => node.attrs?.class === 'info-mark').length, AIM_EVIDENCE.length);
});

test('Aim progression supports evidence stats and per-round raw new metrics', () => {
  const ctx = loadInsights();
  const rows = [1, 2, 3, 4, 5, 6].map((num, i) => {
    const t = 1000 + i * 200;
    return [
      num,
      [5, 6],
      [3, 6],
      [1, 4],
      3,
      1,
      10,
      [80, 200],
      [3, 4],
      i < 3 ? [16, 200] : [300, 320],
      [i < 3 ? 4 : 8, i < 3 ? 5 : 9],
      i < 3 ? [{ class: 'strong' }] : [],
      i < 3 ? 4 : 5,
      i < 3 ? [{ tick: t + 5 }] : [],
      i < 3 ? [{ tick: t + 5 }] : []
    ];
  });
  const player = makePlayer({
    rounds: rows,
    preAim: 5.4,
    preAimN: 12,
    convergenceN: 3,
    convergenceEligibleN: 27,
    landingInstantN: 3
  });
  const summary = { ...makeSummary(player), roundNums: [1, 2, 3, 4, 5, 6], halves: [] };
  ctx.state.rd = { data: null, loading: null };
  ctx.state.aimProg = 'preAim';
  const preNode = ctx.aimProgression(player, summary);
  assert.ok(preNode);
  const preText = textOf(preNode);
  assert.match(preText, /Pre-visibility aim/);
  assert.match(preText, /Snap convergence/);
  assert.match(preText, /Damage ≤ 100 ms/);
  assert.match(preText, /<svg viewBox="0 0 1000 230">/);
  assert.match(preText, /Pre-visibility aim/);
  ctx.state.aimProg = 'convergenceShare';
  const convNode = ctx.aimProgression(player, summary);
  assert.ok(convNode);
  const convText = textOf(convNode);
  assert.match(convText, /Snap convergence/);
  assert.match(convText, /<svg viewBox="0 0 1000 230">/);
  ctx.state.aimProg = 'ttdSub100';
  const ttdNode = ctx.aimProgression(player, summary);
  assert.ok(ttdNode);
  assert.match(textOf(ttdNode), /Damage ≤ 100 ms/);
});
