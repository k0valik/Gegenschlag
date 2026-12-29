const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const vm = require('node:vm');
const { AIM_VERSION, AimCollector } = require('../src/lib/aim');
const { ALIVE, CT, T, NOCMD } = require('../src/lib/sight');
const { validateAimFacts } = require('../src/lib/aimValidation');
const {
  BASELINE_VERSION,
  REVIEW_FLAGS_VERSION,
  distribution,
  percentileOf,
  robustZOf,
  evaluateMetric,
  playerAimSamples,
  buildBaseline,
  baselineSummary,
  comparePlayerToBaseline,
  deriveReviewEvents,
  mergeReviewFlags
} = require('../src/lib/communityBaseline');
const { buildDemoCandidatePool, rankForStack, toHighlightView } = require('../src/lib/highlightAnalysis');
const { scoreCandidate } = require('../src/lib/highlightRanking');
const { buildRecordingJob } = require('../src/lib/recordingJob');
const { finalizeJob } = require('../src/lib/recordingRun');
const E = require('../src/lib/editorHandoff');
const { loadCatalog, flattenCatalog } = require('../src/lib/i18n');

const P1 = '76561190000000001';
const P2 = '76561190000000002';
const E1 = '76561190000000003';
const E2 = '76561190000000004';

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

function makeCore({ map = 'de_test', players = [P1, E1], kills = [], rounds = null } = {}) {
  const roster = Object.fromEntries(
    players.map((id, i) => [id, { team: i % 2 ? 'CT' : 'T', alive: true, name: id === P1 ? 'Player One' : id === E1 ? 'Enemy One' : id }])
  );
  return {
    version: 5,
    tickrate: 64,
    map,
    players: players.map(id => ({ steamid: id, name: id === P1 ? 'Player One' : id === E1 ? 'Enemy One' : id })),
    rounds: rounds || [
      {
        num: 1,
        startTick: 0,
        freezeEndTick: 64,
        endTick: 5000,
        nextStartTick: 5200,
        winner: 'T',
        reason: 't_killed',
        roster
      }
    ],
    kills
  };
}

function kinRow(overrides = {}) {
  return {
    shotTick: 1000 + Math.round(((overrides.reactionMs ?? 320) * 64) / 1000),
    reactionMs: overrides.reactionMs ?? 320,
    valid: true,
    flickDeg: 3,
    pathDeg: 4,
    peakVelDegS: 120,
    peakAccelDegS2: 1800,
    settleTicks: 1,
    settleMs: 16,
    postShotDriftDeg: 1,
    steadyFraction: 0.9,
    reversals: 0,
    mouseDeg: 4,
    turnToMouseRatio: 1,
    shotHeadErrDeg: 1.2,
    aimErrDeltaDeg: 2,
    ...overrides
  };
}

function makePlayerFacts({
  reactionMs = 320,
  n = 20,
  headErr = 5,
  hit = 1,
  ttdTicks = 20,
  first = 1,
  outcome = 1,
  enemy = E1,
  kin = {},
  startTick = 1000,
  step = 200
} = {}) {
  const shots = [],
    eng = [],
    kinArr = [];
  for (let i = 0; i < n; i++) {
    const t = startTick + i * step;
    const r = Array.isArray(reactionMs) ? reactionMs[i % reactionMs.length] : reactionMs + (i % 5) * 8;
    const shotTick = t + Math.round((r * 64) / 1000);
    shots.push([shotTick, 0, 0, 8, 255, hit, enemy]);
    eng.push([t, enemy, headErr, 500, ttdTicks, first, outcome]);
    kinArr.push(kinRow({ ...kin, reactionMs: r, shotTick }));
  }
  return { shots, eng, kin: kinArr };
}

function makeAim({ players, los = true, weapons = ['ak47', 'awp'] } = {}) {
  return { version: AIM_VERSION, tickrate: 64, weapons, los, players };
}

function makeBaselineDemos(count = 25) {
  const demos = [];
  for (let i = 0; i < count; i++) {
    const reaction = [];
    for (let j = 0; j < 20; j++) reaction.push(300 + i * 3 + (j % 7) * 12 + (j === 0 && i % 5 === 0 ? -180 : 0));
    const facts = makePlayerFacts({
      reactionMs: reaction,
      headErr: 4 + (i % 4),
      kin: {
        flickDeg: 2 + (i % 5) * 0.4,
        pathDeg: 3 + (i % 5) * 0.5,
        peakVelDegS: 80 + (i % 6) * 20,
        peakAccelDegS2: 1200 + (i % 5) * 200,
        steadyFraction: 0.7 + (i % 4) * 0.05,
        shotHeadErrDeg: 1 + (i % 5) * 0.2,
        turnToMouseRatio: 0.8 + (i % 4) * 0.1,
        mouseDeg: 4
      }
    });
    demos.push({
      id: `demo-${i}`,
      core: makeCore({ map: i % 2 ? 'de_test' : 'de_other', players: [P1, E1] }),
      aim: makeAim({ players: { [P1]: facts } })
    });
  }
  return demos;
}

test('baseline statistics use robust percentiles/MAD and honor sample gates', () => {
  const dist = distribution([10, 20, 30, 40, 50]);
  assert.equal(dist.n, 5);
  assert.equal(dist.median, 30);
  assert.equal(dist.p25, 20);
  assert.equal(dist.p75, 40);
  assert.equal(dist.mad, 10);
  assert.equal(percentileOf(dist, 30), 0.5);
  assert.equal(percentileOf(dist, 5), 0);
  assert.equal(percentileOf(dist, 60), 1);
  assert.equal(robustZOf(dist, 30), 0);
  assert(robustZOf(dist, 50) > 0);
  const def = { key: 'reaction', low: true, minSamples: 15 };
  const gated = evaluateMetric({ key: 'reaction', value: 100, n: 5, dist, minSamples: 15, minPool: 5, def });
  assert.equal(gated.available, false);
  assert.equal(gated.reason, 'insufficient_samples');
  const poolSmall = evaluateMetric({ key: 'reaction', value: 10, n: 20, dist: distribution([1, 2, 3]), minSamples: 15, minPool: 20, def });
  assert.equal(poolSmall.available, false);
  assert.equal(poolSmall.reason, 'insufficient_pool');
  const tight = distribution([10, 10, 10, 10, 10]);
  const ok = evaluateMetric({ key: 'reaction', value: 0, n: 20, dist: tight, minSamples: 15, minPool: 5, def });
  assert.equal(ok.available, true);
  assert.equal(ok.level, 'outlier');
  assert.equal(ok.directionPercentile, 1);
  assert.equal(ok.confidence, 'low');
});

test('AimCollector extracts snap/aim-lock kinematics and validation accepts them', () => {
  const maxTick = 220;
  const P = [0, 1].map(() => ({
    x: new Float32Array(maxTick).fill(NaN),
    y: new Float32Array(maxTick).fill(NaN),
    z: new Float32Array(maxTick).fill(NaN),
    pitch: new Float32Array(maxTick).fill(NaN),
    yaw: new Float32Array(maxTick).fill(NaN),
    speed: new Float32Array(maxTick).fill(NaN),
    flags: new Uint8Array(maxTick),
    mouse: new Float32Array(maxTick).fill(0)
  }));
  for (let t = 4; t < maxTick; t++) {
    const yaw = t < 10 ? -40 : 0;
    Object.assign(P[0], {});
    P[0].x[t] = 0;
    P[0].y[t] = 0;
    P[0].z[t] = 0;
    P[0].pitch[t] = 0;
    P[0].yaw[t] = yaw;
    P[0].flags[t] = ALIVE | CT;
    P[0].mouse[t] = t >= 10 && t <= 20 ? 50 : 0;
    P[1].x[t] = 200;
    P[1].y[t] = 0;
    P[1].z[t] = 0;
    P[1].pitch[t] = 0;
    P[1].yaw[t] = 180;
    P[1].flags[t] = ALIVE | T;
  }
  const collector = new AimCollector({
    ids: [P1, E1],
    P,
    tr: 64,
    los: () => true,
    mouseRatio: [1, 1],
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  collector.eng[0].push([4, 1, 0, 200]);
  const facts = collector.finish([{ event_name: 'weapon_fire', tick: 10, user_steamid: P1, weapon: 'weapon_ak47' }], maxTick);
  const kin = facts.players[P1].kin[0];
  assert.equal(kin.valid, true);
  assert.equal(kin.reactionMs, Math.round((6 * 1000) / 64));
  assert(kin.flickDeg > 0);
  assert(kin.pathDeg >= kin.flickDeg);
  assert(kin.peakVelDegS > 0);
  assert(kin.steadyFraction >= 0 && kin.steadyFraction <= 1);
  assert(Number.isInteger(kin.reversals));
  assert(kin.mouseDeg > 0);
  assert(kin.turnToMouseRatio > 0);
  assert(kin.shotHeadErrDeg != null);
  assert(kin.settleTicks != null);
  const core = makeCore({ players: [P1, E1] });
  const result = validateAimFacts({ core, aim: { ...facts, los: true } });
  assert.equal(result.ok, true, result.issues.join('\n'));
});

test('buildBaseline pools geometry-backed facts, excludes radar fallback and keeps provenance', () => {
  const demos = makeBaselineDemos(25);
  demos.push({
    id: 'radar-demo',
    core: makeCore({ players: [P1, E1] }),
    aim: makeAim({ los: false, players: { [P1]: makePlayerFacts({ reactionMs: 10 }) } })
  });
  const baseline = buildBaseline({ demos });
  assert.equal(baseline.version, BASELINE_VERSION);
  assert.equal(baseline.aimVersion, AIM_VERSION);
  assert.equal(baseline.source, 'local-demos');
  assert.equal(baseline.geometryOnly, true);
  assert.equal(baseline.localOnly, true);
  assert.equal(baseline.demos.total, 26);
  assert.equal(baseline.demos.withAim, 26);
  assert.equal(baseline.demos.geometry, 25);
  assert.equal(baseline.demos.radarExcluded, 1);
  assert.equal(baseline.playerMatches, 25);
  assert.equal(baseline.sampleCounts.reaction, 25 * 20);
  assert.equal(baseline.sampleCounts.timeToDamage, 25 * 20);
  assert.equal(baseline.sampleCounts.crosshair, 25 * 20);
  assert.equal(baseline.playerMatch.reaction.n, 25);
  assert.equal(baseline.playerMatch.fastReactionShare.n, 25);
  assert.equal(baseline.byWeaponClass.rifle.playerMatches, 25);
  assert(baseline.samples.kinematics.peakVelDegS.n > 0);
  assert(baseline.caveatKeys.includes('not_proof'));
  const summary = baselineSummary(baseline);
  assert.equal(summary.samples.reaction.values, undefined);
  assert.equal(summary.sampleCounts.reaction, 25 * 20);
  assert.equal(summary.demos.geometry, 25);
});

test('comparePlayerToBaseline reports percentiles, confidence, weapon contexts and caveats', () => {
  const baseline = buildBaseline({ demos: makeBaselineDemos(25) });
  const extreme = makePlayerFacts({
    reactionMs: 60,
    headErr: 1.5,
    kin: {
      flickDeg: 2,
      pathDeg: 3,
      peakVelDegS: 90,
      peakAccelDegS2: 1300,
      steadyFraction: 0.8,
      shotHeadErrDeg: 1,
      turnToMouseRatio: 0.9,
      mouseDeg: 4
    }
  });
  const sample = playerAimSamples(makeAim({ players: { [P1]: extreme } }), makeCore({ players: [P1, E1] }), P1);
  sample.demoId = 'demo-x';
  sample.map = 'de_test';
  const cmp = comparePlayerToBaseline({ baseline, samples: [sample], steamid: P1, name: 'Player One' });
  assert.equal(cmp.available, true);
  assert.equal(cmp.metrics.reaction.available, true);
  assert.equal(cmp.metrics.reaction.level, 'outlier');
  assert.equal(cmp.metrics.reaction.n, 20);
  assert(cmp.metrics.reaction.percentile <= 0.05);
  assert.equal(cmp.metrics.reaction.confidence, 'low');
  assert.equal(cmp.metrics.timeToDamage.available, true);
  assert.equal(cmp.metrics.crosshair.available, true);
  assert.equal(cmp.metrics.fastReactionShare.available, true);
  assert.equal(cmp.metrics.flickDeg.available, true);
  assert(cmp.weaponContexts.rifle, 'weapon context is present');
  assert.equal(cmp.weaponContexts.rifle.metrics.reaction.available, true);
  assert.equal(cmp.perMatch.length, 1);
  assert.equal(cmp.perMatch[0].demoId, 'demo-x');
  assert(cmp.caveatKeys.includes('local_pool'));
  assert(cmp.caveatKeys.includes('static_mesh'));
  assert.equal(cmp.provenance.baselineVersion, BASELINE_VERSION);
  assert.equal(cmp.provenance.aimVersion, AIM_VERSION);

  const radarSample = playerAimSamples(makeAim({ los: false, players: { [P1]: extreme } }), makeCore({ players: [P1, E1] }), P1);
  const noGeo = comparePlayerToBaseline({ baseline, samples: [radarSample], steamid: P1 });
  assert.equal(noGeo.available, false);
  assert.equal(noGeo.reason, 'no_geometry');
  assert.equal(noGeo.excludedRadar, 1);
  const noAim = comparePlayerToBaseline({ baseline, samples: [], steamid: P1 });
  assert.equal(noAim.available, false);
  assert.equal(noAim.reason, 'no_aim');
});

test('deriveReviewEvents flags aligned timing/snap/aim-lock signals with evidence and ignores radar fallback', () => {
  const baseline = buildBaseline({ demos: makeBaselineDemos(25) });
  const core = makeCore({
    players: [P1, E1],
    kills: [
      {
        tick: 1002,
        round: 1,
        attacker: P1,
        attackerName: 'Player One',
        attackerTeam: 'T',
        victim: E1,
        victimName: 'Enemy One',
        victimTeam: 'CT',
        weapon: 'ak47',
        headshot: true,
        distance: 12
      }
    ]
  });
  const extreme = makePlayerFacts({
    n: 20,
    reactionMs: [16, 320, 330, 340, 350],
    headErr: 5,
    hit: 2,
    kin: {
      flickDeg: 30,
      pathDeg: 32,
      peakVelDegS: 1200,
      peakAccelDegS2: 12000,
      steadyFraction: 1,
      shotHeadErrDeg: 0.4,
      turnToMouseRatio: 2.5,
      mouseDeg: 12
    }
  });
  // Make the first row the extreme one; the rest are ordinary.
  extreme.shots[0] = [1001, 0, 0, 8, 255, 2, E1];
  extreme.eng[0] = [1000, E1, 5, 500, 1, 1, 1];
  extreme.kin[0] = kinRow({
    reactionMs: 16,
    shotTick: 1001,
    flickDeg: 30,
    pathDeg: 32,
    peakVelDegS: 1200,
    peakAccelDegS2: 12000,
    steadyFraction: 1,
    shotHeadErrDeg: 0.4,
    turnToMouseRatio: 2.5,
    mouseDeg: 12
  });
  for (let i = 1; i < extreme.kin.length; i++) {
    extreme.kin[i] = kinRow({
      reactionMs: 320 + i * 8,
      shotTick: extreme.eng[i][0] + Math.round(((320 + i * 8) * 64) / 1000),
      flickDeg: 3,
      pathDeg: 4,
      peakVelDegS: 120,
      peakAccelDegS2: 1800,
      steadyFraction: 0.8,
      shotHeadErrDeg: 1.2,
      turnToMouseRatio: 1,
      mouseDeg: 4
    });
  }
  const aim = makeAim({ players: { [P1]: extreme } });
  const flags = deriveReviewEvents({ baseline, demoId: 'demo-flag', core, aim });
  assert.equal(flags.length, 1);
  const flag = flags[0];
  assert.equal(flag.playerSteamid, P1);
  assert.equal(flag.round, 1);
  assert.equal(flag.appearanceTick, 1000);
  assert.equal(flag.shotTick, 1001);
  assert.equal(flag.reactionMs, 16);
  assert.equal(flag.headshot, true);
  assert(flag.signals.some(s => s.key === 'fast_reaction'));
  assert(flag.signals.some(s => s.key === 'snap'));
  assert(flag.signals.some(s => s.key === 'aim_lock'));
  assert(flag.signals.some(s => s.key === 'hit'));
  assert(flag.provenance.visibility === 'geometry');
  assert(flag.provenance.localOnly === true);
  assert(flag.clipLimits.startTick <= flag.actionStartTick);
  assert(flag.actionEndTick >= flag.shotTick);
  assert.match(flag.summary, /Review flag/);
  assert(!/cheater|ban/i.test(flag.summary));

  // Radar fallback yields no flags.
  const radarFlags = deriveReviewEvents({ baseline, demoId: 'demo-radar', core, aim: { ...aim, los: false } });
  assert.deepEqual(radarFlags, []);

  // A fast reaction alone (without aligned kinematics/accuracy) is not enough.
  const fastOnly = makePlayerFacts({
    n: 20,
    reactionMs: [16, 320, 330, 340, 350],
    headErr: 8,
    hit: 0,
    kin: { flickDeg: 1, pathDeg: 1, peakVelDegS: 20, steadyFraction: 0.2, shotHeadErrDeg: 5, turnToMouseRatio: 0.5 }
  });
  fastOnly.shots[0] = [1001, 0, 0, 8, 255, 0, E1];
  fastOnly.eng[0] = [1000, E1, 8, 500, -1, 0, 0];
  fastOnly.kin[0] = kinRow({
    reactionMs: 16,
    shotTick: 1001,
    flickDeg: 1,
    pathDeg: 1,
    peakVelDegS: 20,
    steadyFraction: 0.2,
    shotHeadErrDeg: 5,
    turnToMouseRatio: 0.5
  });
  const fastOnlyFlags = deriveReviewEvents({ baseline, demoId: 'demo-fast', core, aim: makeAim({ players: { [P1]: fastOnly } }) });
  assert.equal(fastOnlyFlags.length, 0);
});

function makeEvidenceDemos(count = 25) {
  const demos = [];
  for (let i = 0; i < count; i++) {
    const facts = makePlayerFacts({ reactionMs: [16, 320, 330, 340, 350], headErr: 5 + (i % 4), hit: 1, ttdTicks: 20 });
    facts.pre = Array.from({ length: 20 }, (_, j) => 5 + (i % 5) + (j % 3) * 0.5);
    facts.eng = facts.eng.map((e, j) => [e[0], e[1], e[2], e[3], 3 + (j % 4) * 17, e[5], e[6]]);
    facts.kin = facts.kin.map((k, j) => ({
      ...k,
      snapStepDeg: j % 5 === 0 ? 8 : 2,
      snapBeforeErrDeg: j % 5 === 0 ? 10 : 2,
      snapAfterErrDeg: j % 5 === 0 ? 0.2 : 1.6,
      snapFinalErrDeg: j % 5 === 0 ? 0.2 : 1.6,
      snapJitterFlips: j % 5 === 0 ? 0 : 1
    }));
    demos.push({ id: `ev-${i}`, core: makeCore({ players: [P1, E1] }), aim: makeAim({ players: { [P1]: facts } }) });
  }
  return demos;
}

test('baseline pools geometry-backed evidence metrics with sample gates, provenance and version bumps', () => {
  const demos = makeEvidenceDemos(25);
  demos.push({
    id: 'radar-ev',
    core: makeCore({ players: [P1, E1] }),
    aim: makeAim({ los: false, players: { [P1]: { shots: [], eng: [], kin: [], pre: [] } } })
  });
  const baseline = buildBaseline({ demos });
  assert.equal(BASELINE_VERSION, 2);
  assert.equal(baseline.version, 2);
  assert.equal(baseline.aimVersion, AIM_VERSION);
  assert.equal(baseline.demos.geometry, 25);
  assert.equal(baseline.demos.radarExcluded, 1);
  assert.equal(baseline.sampleCounts.preAim, 25 * 20);
  assert.equal(baseline.sampleCounts.convergenceEligible, 25 * 20);
  assert.equal(baseline.sampleCounts.convergence, 25 * 4);
  assert.equal(baseline.sampleCounts.landing, 25 * 20);
  assert.equal(baseline.sampleCounts.landingInstant, 25 * 4);
  assert.equal(baseline.sampleCounts.ttdSub100, 25 * 20);
  assert.equal(baseline.playerMatch.preAim.n, 25);
  assert.equal(baseline.playerMatch.convergenceShare.n, 25);
  assert.equal(baseline.playerMatch.landingInstantShare.n, 25);
  assert.equal(baseline.playerMatch.ttdSub100.n, 25);
  assert(baseline.playerMatch.preAim.median > 0);
  assert.equal(baseline.playerMatch.convergenceShare.median, 0.2);
  assert.equal(baseline.playerMatch.landingInstantShare.median, 0.2);
  assert.equal(baseline.playerMatch.ttdSub100.median, 0.25);
  assert(baseline.caveatKeys.includes('evidence_context'));
  const summary = baselineSummary(baseline);
  assert.equal(summary.samples.preAim.values, undefined);
  assert.equal(summary.samples.preAim.n, 500);
  assert.equal(summary.playerMatch.preAim.n, 25);
  assert.equal(summary.sampleCounts.landingInstant, 100);

  const sample = playerAimSamples(demos[0].aim, demos[0].core, P1);
  assert.equal(sample.preAim.length, 20);
  assert.equal(sample.convergenceEligible, 20);
  assert.equal(sample.convergenceN, 4);
  assert.equal(sample.landingInstantN, 4);
  assert.equal(sample.landingFastN, 4);
  const cmp = comparePlayerToBaseline({ baseline, samples: [sample], steamid: P1, name: 'Player One' });
  assert.equal(cmp.available, true);
  for (const key of ['preAim', 'convergenceShare', 'landingInstantShare', 'ttdSub100']) {
    assert.equal(cmp.metrics[key].available, true, `${key} available`);
    assert.equal(cmp.metrics[key].n, 20);
    assert.equal(cmp.metrics[key].poolN, 25);
  }
  assert(cmp.metrics.preAim.percentile <= 0.25, 'low pre-aim sits at the low end of the local pool');
  assert.equal(cmp.metrics.convergenceShare.value, 0.2);
  assert.equal(cmp.sampleCounts.preAim, 20);
  assert.equal(cmp.sampleCounts.convergenceEligible, 20);
  assert.equal(cmp.sampleCounts.landingInstant, 4);
  assert.equal(cmp.sampleCounts.ttdSub100, 20);
  assert.equal(cmp.provenance.baselineVersion, 2);
  assert(cmp.provenance.aimVersion, AIM_VERSION);
});

test('review flags consume pre-aim, convergence, landing and sub-100 ms evidence with local context', () => {
  const baseline = buildBaseline({ demos: makeEvidenceDemos(25) });
  assert.equal(REVIEW_FLAGS_VERSION, 2);
  const core = makeCore({ players: [P1, E1] });
  const facts = makePlayerFacts({ reactionMs: [16, 320, 330, 340, 350], headErr: 5, hit: 2, ttdTicks: 3 });
  facts.pre = [0.5, ...Array.from({ length: 19 }, (_, j) => 8 + j * 0.2)];
  facts.eng = facts.eng.map(e => [e[0], e[1], e[2], e[3], 3, 1, 1]);
  facts.kin = facts.kin.map((k, j) => ({
    ...k,
    snapStepDeg: j === 0 ? 8 : 2,
    snapBeforeErrDeg: j === 0 ? 10 : 2,
    snapAfterErrDeg: j === 0 ? 0.2 : 1.6,
    snapFinalErrDeg: j === 0 ? 0.2 : 1.6,
    snapJitterFlips: j === 0 ? 0 : 1,
    ...(j === 0
      ? {
          flickDeg: 30,
          pathDeg: 32,
          peakVelDegS: 1200,
          peakAccelDegS2: 12000,
          steadyFraction: 1,
          shotHeadErrDeg: 0.4,
          turnToMouseRatio: 2.5,
          mouseDeg: 12
        }
      : {})
  }));
  const aim = makeAim({ players: { [P1]: facts } });
  const flags = deriveReviewEvents({ baseline, demoId: 'demo-evidence', core, aim });
  assert.equal(flags.length, 1);
  const flag = flags[0];
  assert.equal(flag.version, 2);
  const keys = new Set(flag.signals.map(s => s.key));
  for (const key of ['pre_aim', 'convergence', 'instant_landing', 'fast_ttd']) assert(keys.has(key), `${key} signal present`);
  const conv = flag.signals.find(s => s.key === 'convergence');
  assert.equal(conv.convergenceClass, 'strong');
  assert.equal(conv.beforeErrDeg, 10);
  assert.equal(conv.afterErrDeg, 0.2);
  assert.equal(flag.preAimDeg, 0.5);
  assert.equal(flag.convergenceClass, 'strong');
  assert.equal(flag.landingInstant, true);
  assert.equal(flag.ttdSub100, true);
  assert.equal(flag.provenance.visibility, 'geometry');
  assert.equal(flag.provenance.baselineVersion, 2);
  assert.equal(flag.provenance.aimVersion, AIM_VERSION);
  assert(flag.provenance.sampleCounts.preAim > 0);
  assert(flag.provenance.sampleCounts.convergence > 0);
  assert(flag.provenance.sampleCounts.ttdSub100 > 0);
  assert.match(flag.summary, /snap convergence/i);
  assert.match(flag.summary, /first-tick landed hit/i);
  assert(!/cheater|ban/i.test(flag.summary));

  // Single-engagement pre-aim with too few pre samples is ignored; no other combo fires.
  const sparse = makePlayerFacts({ n: 5, reactionMs: 320, headErr: 8, hit: 0, ttdTicks: 20 });
  sparse.pre = [0.5, 8, 9, 10, 11];
  sparse.kin = sparse.kin.map(k => ({ ...k, snapJitterFlips: 1 }));
  const sparseFlags = deriveReviewEvents({
    baseline,
    demoId: 'demo-sparse',
    core: makeCore({ players: [P1, E1] }),
    aim: makeAim({ players: { [P1]: sparse } })
  });
  assert.equal(sparseFlags.length, 0);
});

test('pre-visibility aim alone does not create a review flag without a stronger aligned combo', () => {
  const baseline = buildBaseline({ demos: makeEvidenceDemos(25) });
  const core = makeCore({ players: [P1, E1] });
  const facts = makePlayerFacts({ reactionMs: 320, headErr: 5, hit: 2, ttdTicks: 20 });
  facts.pre = [0.5, ...Array.from({ length: 19 }, (_, j) => 8 + j * 0.2)];
  facts.kin = facts.kin.map(k => ({
    ...k,
    flickDeg: 3,
    pathDeg: 4,
    peakVelDegS: 120,
    peakAccelDegS2: 1800,
    steadyFraction: 1,
    shotHeadErrDeg: 0.4,
    turnToMouseRatio: 1,
    mouseDeg: 4,
    snapJitterFlips: 1
  }));
  const flags = deriveReviewEvents({
    baseline,
    demoId: 'demo-preaim-only',
    core,
    aim: makeAim({ players: { [P1]: facts } })
  });
  assert.equal(flags.length, 0, 'low pre-aim + aim-lock alone is not enough');
});
test('review flags merge into candidates without changing normal frag scoring and flow through recording/export', async () => {
  const baseline = buildBaseline({ demos: makeBaselineDemos(25) });
  const core = makeCore({
    players: [P1, E1],
    kills: [
      {
        tick: 1001,
        round: 1,
        attacker: P1,
        attackerName: 'Player One',
        attackerTeam: 'T',
        victim: E1,
        victimName: 'Enemy One',
        victimTeam: 'CT',
        weapon: 'ak47',
        headshot: true,
        distance: 12
      }
    ]
  });
  const facts = makePlayerFacts({ n: 20, reactionMs: [16, 320, 330, 340, 350], hit: 2 });
  facts.shots[0] = [1001, 0, 0, 8, 255, 2, E1];
  facts.eng[0] = [1000, E1, 5, 500, 1, 1, 1];
  facts.kin[0] = kinRow({
    reactionMs: 16,
    shotTick: 1001,
    flickDeg: 30,
    pathDeg: 32,
    peakVelDegS: 1200,
    peakAccelDegS2: 12000,
    steadyFraction: 1,
    shotHeadErrDeg: 0.4,
    turnToMouseRatio: 2.5,
    mouseDeg: 12
  });
  for (let i = 1; i < facts.kin.length; i++) {
    facts.kin[i] = kinRow({
      reactionMs: 320 + i * 8,
      shotTick: facts.eng[i][0] + Math.round(((320 + i * 8) * 64) / 1000),
      flickDeg: 3,
      pathDeg: 4,
      peakVelDegS: 120,
      peakAccelDegS2: 1800,
      steadyFraction: 0.8,
      shotHeadErrDeg: 1.2,
      turnToMouseRatio: 1,
      mouseDeg: 4
    });
  }
  const aim = makeAim({ players: { [P1]: facts } });
  const flags = deriveReviewEvents({ baseline, demoId: 'demo-merge', core, aim });
  assert.equal(flags.length, 1);

  const snapshots = [
    {
      tick: 1000,
      steamid: P1,
      health: 100,
      is_alive: true,
      active_weapon_name: 'AK-47',
      inventory: ['AK-47'],
      has_defuser: false,
      has_helmet: true,
      armor_value: 100,
      balance: 500,
      current_equip_value: 2700,
      team_num: 2,
      last_place_name: 'Test'
    },
    {
      tick: 1000,
      steamid: E1,
      health: 100,
      is_alive: true,
      active_weapon_name: 'M4A4',
      inventory: ['M4A4'],
      has_defuser: false,
      has_helmet: true,
      armor_value: 100,
      balance: 500,
      current_equip_value: 2700,
      team_num: 3,
      last_place_name: 'Test'
    }
  ];
  const events = { bomb: [], damage: [], shots: [], blinds: [], bulletDamage: [] };
  const pool = buildDemoCandidatePool({ demoId: 'demo-merge', core, events, snapshots });
  const baseScored = rankForStack(pool, [P1]);
  const merged = mergeReviewFlags(pool, flags, { core, demoId: 'demo-merge', tickrate: 64 });
  const mergedScored = rankForStack(merged, [P1]);
  assert.equal(mergedScored.length, baseScored.length);
  const base = baseScored.find(c => c.id === mergedScored[0].id);
  const withFlag = mergedScored.find(c => c.id === mergedScored[0].id);
  assert.equal(withFlag.score, base.score);
  assert.equal(withFlag.scoreBreakdown.rawScore, base.scoreBreakdown.rawScore);
  assert.equal(withFlag.flagged, true);
  assert.equal(withFlag.reviewFlags.length, 1);
  assert(withFlag.tags.includes('review_flag'));
  assert(withFlag.evidence.reviewFlag, true);
  assert.match(withFlag.evidence.reviewSummary, /Review flag/);

  // Standalone flagged event (no kill candidate) keeps the same candidate/clip shape.
  const noKillCore = makeCore({ players: [P1, E1], kills: [] });
  const standalonePool = mergeReviewFlags([], flags, { core: noKillCore, demoId: 'demo-merge', tickrate: 64 });
  assert.equal(standalonePool.length, 1);
  const standalone = standalonePool[0];
  assert.equal(standalone.flagged, true);
  assert.equal(standalone.primary, 'review_flag');
  assert(standalone.actionWindow.startTick <= standalone.actionWindow.endTick);
  assert(standalone.clipWindow.endTick > standalone.clipWindow.startTick);
  assert(standalone.clipLimits.endTick > standalone.clipLimits.startTick);
  const view = toHighlightView(standalone, { tickrate: 64 });
  assert.equal(view.flagged, true);
  assert.equal(view.reviewFlags.length, 1);
  assert(view.tags.some(t => t.label === 'Review flag'));
  assert(view.segments.length === 1);
  assert(view.evidence.reviewFlag === true);

  // Recording job + finalized clip + editor handoff carry the flag/evidence.
  const built = buildRecordingJob({
    item: { demoPath: '/demos/demo-merge.dem', demoId: 'demo-merge', demoDate: Date.UTC(2026, 0, 2) },
    data: core,
    events,
    raw: standalone,
    preset: 'pov-only',
    demoId: 'demo-merge',
    demoDate: Date.UTC(2026, 0, 2),
    customPresets: []
  });
  assert.equal(built.highlight.flagged, true);
  assert.equal(built.highlight.reviewFlags.length, 1);
  assert.equal(built.job.highlight.flagged, true);

  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-cb-'));
  try {
    const part = path.join(root, 'part.mp4');
    fs.writeFileSync(part, 'part');
    const ffmpeg = {
      async concat(inputs, output) {
        fs.writeFileSync(output, inputs.map(f => fs.readFileSync(f, 'utf8')).join('+'));
      },
      async encodeClip(input, output) {
        fs.copyFileSync(input, output);
        return { width: 1280, height: 720, fps: 30, videoKbps: 5000, bytes: 1000, kept: false };
      },
      async probe() {
        return { duration: 4, width: 1280, height: 720, fps: 30 };
      },
      async thumbnail(input, output) {
        fs.mkdirSync(path.dirname(output), { recursive: true });
        fs.writeFileSync(output, 'thumb');
      }
    };
    const clip = await finalizeJob({
      job: built.job,
      partFiles: [part],
      preset: { id: 'pov-only', version: 4, effects: {} },
      settings: { outputDir: path.join(root, 'clips'), hlae: { width: 1920, height: 1080, fps: 60 } },
      ffmpeg
    });
    assert.equal(clip.flagged, true);
    assert.equal(clip.reviewFlags.length, 1);
    assert.equal(clip.evidence.reviewFlag, true);
    assert(clip.tags.includes('Review flag'));
    const model = E.buildEditorHandoff([clip]);
    const out = model.clips[0];
    assert.equal(out.flagged, true);
    assert.equal(out.reviewFlags.length, 1);
    assert.equal(out.evidence.reviewFlag, true);
    assert(out.editNotes.some(n => /Review flag/.test(n)));
    assert(out.tags.includes('Review flag'));
    const csv = E.renderClipsCsv(model);
    assert(csv.split('\n')[0].includes('review_flags'));
    assert(csv.includes('Review flag'));
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('community baseline UI module renders comparison cards and flag evidence with localized keys', () => {
  const source = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'community-baseline.js'), 'utf8');
  const entries = flattenCatalog(loadCatalog());
  const usedKeys = new Set();
  for (const match of source.matchAll(/['"](communityBaseline\.[A-Za-z0-9_]+)['"]/g)) usedKeys.add(match[1]);
  for (const match of source.matchAll(/trKey\(\s*['"]([A-Za-z0-9_.]+)['"]/g)) usedKeys.add(match[1]);
  assert(usedKeys.size > 30);
  for (const key of usedKeys) {
    const entry = entries[key];
    assert(entry, `locale key ${key} exists`);
    assert(entry.en.trim().length > 0, `${key} has English`);
    assert(entry.hu.trim().length > 0, `${key} has Hungarian`);
    const placeholders = text =>
      [...text.matchAll(/\{([A-Za-z0-9_]+)\}/g)]
        .map(m => m[1])
        .sort()
        .join(',');
    assert.equal(placeholders(entry.en), placeholders(entry.hu), `${key} placeholders match`);
  }
  const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'index.html'), 'utf8');
  assert(html.includes('community-baseline.js'));
  assert(html.indexOf('community-baseline.js') > html.indexOf('src="app.js"'));
  const highlightsMatch = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'highlights-match.js'), 'utf8');
  const matchStats = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'match-stats.js'), 'utf8');
  assert.match(matchStats, /review-match-link/);
  assert.match(matchStats, /showView\('review'\)/);
  const reviewPage = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'review-page.js'), 'utf8');
  assert.match(reviewPage, /CommunityBaselineUI\.comparisonCard\(/);
  assert.match(reviewPage, /CommunityBaselineUI\.caveatsBlock\(/);
  assert.match(reviewPage, /CommunityBaselineUI\.baselineSummaryLine\(/);
  assert.match(reviewPage, /api\.baselineMatch\(/);
  assert.match(html, /review-page\.js/);
  assert.match(highlightsMatch, /CommunityBaselineUI\.flagBadge\(hl\)/);
  assert.match(highlightsMatch, /CommunityBaselineUI\.flagEvidence\(hl\)/);
  const review = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'review.js'), 'utf8');
  assert.match(review, /CommunityBaselineUI\.compareSection\(/);
  const reviewPageFile = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'review-page.js'), 'utf8');
  assert.doesNotMatch(reviewPageFile, /CommunityBaselineUI\.compareSection\(/);
  const highlights = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'highlights.js'), 'utf8');
  assert.match(highlights, /CommunityBaselineUI\.flagBadge\(hl\)/);
  assert.match(highlights, /openFlagReplay/);
  const demoIpcSource = fs.readFileSync(path.join(__dirname, '..', 'src', 'lib', 'demoIpc.js'), 'utf8');
  const demoServiceSource = fs.readFileSync(path.join(__dirname, '..', 'src', 'lib', 'demoService.js'), 'utf8');
  assert.match(demoIpcSource, /handle\('baseline:get'/);
  assert.match(demoIpcSource, /handle\('baseline:compare'/);
  assert.match(demoIpcSource, /handle\('baseline:match'/);
  assert.match(demoServiceSource, /store\.derived\('community-baseline'/);
  assert.match(demoServiceSource, /deriveReviewEvents\(/);
  assert.match(demoServiceSource, /mergeReviewFlags\(/);
  const preloadSource = fs.readFileSync(path.join(__dirname, '..', 'src', 'preload.js'), 'utf8');
  assert.match(preloadSource, /baselineGet:.*baseline:get/);
  assert.match(preloadSource, /baselineCompare:.*baseline:compare/);
  assert.match(preloadSource, /baselineMatch:.*baseline:match/);

  // VM smoke: render a comparison card and flag evidence with a minimal DOM helper.
  const h = (tag, attrs = {}, ...children) => ({
    tag,
    attrs: attrs || {},
    children: children.flat(Infinity).filter(c => c != null),
    replaceChildren(...nodes) {
      // Mimic DOM: non-node arguments (including null) become text nodes.
      this.children = nodes.flat(Infinity).map(node => (node === null || node === undefined || node === false ? String(node) : node));
    }
  });
  const ctx = vm.createContext({
    state: { cb: { match: null, compare: new Map() }, view: 'matches', demo: null, analysis: null },
    api: {},
    h,
    infoMark: text => (text ? h('span', { class: 'info-mark', title: text, 'aria-label': text, role: 'img' }, 'i') : null),
    icon: () => h('svg'),
    ICONS: { play: 'play' },
    PICK_ICONS: { flag: 'flag' },
    pickSvg: () => h('span'),
    trKey: (key, vars) => `${key}${vars ? ':' + JSON.stringify(vars) : ''}`,
    trText: text => text,
    loc: (key, vars) => ({ __i18nKey: key, ...(vars ? { vars } : {}) }),
    spinner: () => h('span'),
    avatar: (name, id) => h('span', {}, name || id),
    fmtNum: n => String(n),
    clamp: (v, a, b) => Math.max(a, Math.min(b, v)),
    renderDetail: () => {},
    renderCompare: () => {},
    showInReplay: () => {},
    openFlagReplay: () => {}
  });
  vm.runInContext(source + '\nthis.__cb = CommunityBaselineUI;', ctx);
  const ui = ctx.__cb;
  const comparison = {
    available: true,
    metrics: {
      reaction: {
        key: 'reaction',
        value: 250,
        n: 20,
        minSamples: 15,
        poolN: 25,
        low: true,
        available: true,
        percentile: 0.1,
        directionPercentile: 0.9,
        robustZ: -1.2,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 330, p25: 300, p75: 360 }
      },
      timeToDamage: {
        key: 'timeToDamage',
        value: 350,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: true,
        available: true,
        percentile: 0.2,
        directionPercentile: 0.8,
        robustZ: -0.8,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 400, p25: 360, p75: 450 }
      },
      crosshair: {
        key: 'crosshair',
        value: 4,
        n: 20,
        minSamples: 15,
        poolN: 25,
        low: true,
        available: true,
        percentile: 0.2,
        directionPercentile: 0.8,
        robustZ: -0.8,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 6, p25: 4.5, p75: 8 }
      },
      fastReactionShare: {
        key: 'fastReactionShare',
        value: 0.1,
        n: 20,
        minSamples: 15,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.6,
        directionPercentile: 0.6,
        robustZ: 0.2,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 0.08, p25: 0.04, p75: 0.12 }
      },
      flickDeg: {
        key: 'flickDeg',
        value: 4,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 4, p25: 3, p75: 5 }
      },
      peakVelDegS: {
        key: 'peakVelDegS',
        value: 120,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 120, p25: 90, p75: 150 }
      },
      steadyFraction: {
        key: 'steadyFraction',
        value: 0.9,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 0.9, p25: 0.8, p75: 1 }
      },
      turnToMouseRatio: {
        key: 'turnToMouseRatio',
        value: 1,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 1, p25: 0.8, p75: 1.2 }
      },
      shotHeadErrDeg: {
        key: 'shotHeadErrDeg',
        value: 1.2,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: true,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 1.2, p25: 1, p75: 1.5 }
      },
      preAim: {
        key: 'preAim',
        value: 4,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: true,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 5, p25: 4, p75: 6 }
      },
      convergenceShare: {
        key: 'convergenceShare',
        value: 0.2,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 0.2, p25: 0.1, p75: 0.25 }
      },
      landingInstantShare: {
        key: 'landingInstantShare',
        value: 0.1,
        n: 20,
        minSamples: 15,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 0.1, p25: 0.05, p75: 0.15 }
      },
      ttdSub100: {
        key: 'ttdSub100',
        value: 0.25,
        n: 20,
        minSamples: 10,
        poolN: 25,
        low: false,
        available: true,
        percentile: 0.5,
        directionPercentile: 0.5,
        robustZ: 0,
        level: 'typical',
        confidence: 'low',
        baseline: { median: 0.25, p25: 0.2, p75: 0.3 }
      }
    },
    sampleCounts: {
      reaction: 20,
      timeToDamage: 20,
      crosshair: 20,
      preAim: 20,
      convergence: 4,
      landing: 20,
      ttdSub100: 20,
      kinematics: 20
    },
    weaponContexts: {
      rifle: {
        metrics: {
          reaction: { available: true, value: 250, n: 20, percentile: 0.1 },
          timeToDamage: { available: true, value: 350, n: 20, percentile: 0.2 },
          crosshair: { available: true, value: 4, n: 20, percentile: 0.2 }
        }
      }
    },
    outlierKeys: [],
    watchKeys: [],
    excludedRadar: 0,
    caveatKeys: ['local_pool'],
    provenance: { baselineVersion: 1, aimVersion: 3, demos: { geometry: 25 } }
  };
  const card = ui.comparisonCard(comparison, { name: 'Player One', steamid: P1, highlight: true });
  assert.equal(card.tag, 'section');
  assert(card.attrs.class.includes('cb-card'));
  const cardJson = JSON.stringify(card);
  assert(cardJson.includes('communityBaseline.metric_reaction'));
  const expectedInfoKeys = ['info_pre_aim', 'info_convergence', 'info_landing', 'info_ttd_sub100']
    .map(key => `communityBaseline.${key}`)
    .sort();
  const cardMarks = findAll(card, node => node.attrs?.class === 'info-mark');
  assert.deepEqual(
    cardMarks.map(mark => mark.attrs.title).sort(),
    expectedInfoKeys,
    'only the four geometry-backed evidence metrics carry an info marker'
  );
  for (const mark of cardMarks) {
    assert.equal(mark.attrs.title, mark.attrs['aria-label']);
    assert.equal(mark.attrs.role, 'img');
    assert.equal(mark.children[0], 'i');
  }
  const flag = {
    id: 'flag-1',
    summary: 'Review flag: fast reaction 47 ms',
    confidence: 'medium',
    signals: [
      { key: 'fast_reaction', tier: 'very', value: 47, unit: 'ms' },
      { key: 'convergence', convergenceClass: 'strong', value: 8, unit: '°', beforeErrDeg: 10, afterErrDeg: 0.2 },
      { key: 'pre_aim', value: 3.5, unit: '°' },
      { key: 'instant_landing', value: 16, unit: 'ms' },
      { key: 'fast_ttd', value: 47, unit: 'ms' },
      { key: 'hit', value: 2, headshot: true }
    ],
    provenance: { baselineVersion: 1, aimVersion: 3 }
  };
  const hl = { flagged: true, reviewFlags: [flag], reviewFlag: flag, playerSteamid: P1 };
  const badge = ui.flagBadge(hl);
  assert.equal(badge.attrs.class, 'cb-flag-badge');
  const evidence = ui.flagEvidence(hl);
  assert.equal(evidence.attrs.class, 'cb-flag-evidence');
  assert(JSON.stringify(evidence).includes('communityBaseline.signal_very_fast_reaction'));
  const evidenceJson = JSON.stringify(evidence);
  assert(evidenceJson.includes('communityBaseline.signal_convergence_strong'));
  assert(evidenceJson.includes('communityBaseline.signal_pre_aim'));
  const evidenceMarks = findAll(evidence, node => node.attrs?.class === 'info-mark');
  assert.deepEqual(
    evidenceMarks.map(mark => mark.attrs.title).sort(),
    expectedInfoKeys,
    'only the four evidence-backed flag signals carry an info marker'
  );
  for (const mark of evidenceMarks) {
    assert.equal(mark.attrs.title, mark.attrs['aria-label']);
    assert.equal(mark.attrs.role, 'img');
    assert.equal(mark.children[0], 'i');
  }
  assert.equal(ui.flagClass(hl), 'flagged');
  assert.equal(ui.flagClass({}), '');
});

test('community baseline compare section filters missing summary so no literal null text is rendered', () => {
  const source = fs.readFileSync(path.join(__dirname, '..', 'src', 'renderer', 'community-baseline.js'), 'utf8');
  const h = (tag, attrs = {}, ...children) => ({
    tag,
    attrs: attrs || {},
    children: children.flat(Infinity).filter(c => c != null),
    replaceChildren(...nodes) {
      this.children = nodes.flat(Infinity).map(node => (node === null || node === undefined || node === false ? String(node) : node));
    }
  });
  const comparison = {
    available: true,
    metrics: {},
    sampleCounts: {},
    weaponContexts: {},
    outlierKeys: [],
    watchKeys: [],
    excludedRadar: 0,
    caveatKeys: [],
    provenance: { baselineVersion: 1, aimVersion: 3, demos: { geometry: 0 } }
  };
  const ctx = vm.createContext({
    state: {
      cb: {
        match: null,
        compare: new Map([
          ['76561198000000001|d1', { loading: false, data: { comparison, baseline: null, name: 'Player One' }, error: null }]
        ])
      },
      view: 'compare',
      demo: null,
      analysis: null
    },
    api: {},
    h,
    infoMark: text => (text ? h('span', { class: 'info-mark', title: text, 'aria-label': text, role: 'img' }, 'i') : null),
    icon: () => h('svg'),
    ICONS: { play: 'play' },
    PICK_ICONS: { flag: 'flag' },
    pickSvg: () => h('span'),
    trKey: key => key,
    trText: text => text,
    loc: key => ({ __i18nKey: key }),
    spinner: () => h('span'),
    avatar: (name, id) => h('span', {}, name || id),
    fmtNum: n => String(n),
    clamp: (v, a, b) => Math.max(a, Math.min(b, v)),
    renderDetail: () => {},
    renderCompare: () => {},
    showInReplay: () => {},
    openFlagReplay: () => {}
  });
  vm.runInContext(source + '\nthis.__cb = CommunityBaselineUI;', ctx);
  const host = ctx.__cb.compareSection({ aId: '76561198000000001', aName: 'Player One', aDemoIds: ['d1'] })[0];
  assert.ok(host.children.length >= 2);
  assert.ok(!JSON.stringify(host.children).includes('"null"'));
  assert.ok(host.children.every(node => node && typeof node === 'object'));
});
