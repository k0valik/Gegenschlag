// Focused headless reference screenshots for the Review screen, the regrouped top bar and the
// sortable Integrity table. Uses the existing DEMOLAB_SHOTS/offscreen dev aids with isolated
// userData, fake CS2/demo folders and injected fixture data (no real demos or ~/.config touched).
//
//   node scripts/screenshots-review.js
//   node scripts/screenshots-review.js --out docs/screenshots --size 2560x1440 [--keep-png]
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const root = path.join(__dirname, '..');
const args = process.argv.slice(2);
const argValue = name => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : null;
};
const hasFlag = name => args.includes(name);
const size = argValue('--size') || '2560x1440';
if (!/^\d+x\d+$/.test(size)) {
  console.error(`Invalid --size: ${size}. Expected WIDTHxHEIGHT.`);
  process.exit(1);
}
const outDir = path.resolve(argValue('--out') || path.join(root, 'docs', 'screenshots'));
const workDir = path.join(root, 'screenshots', 'review-pass');
const rawDir = path.join(workDir, 'raw');
const userData = path.join(workDir, 'userdata');
const emptyCs2Dir = path.join(workDir, 'empty-cs2');
const emptyDemosDir = path.join(workDir, 'empty-demos');
fs.rmSync(workDir, { recursive: true, force: true });
fs.mkdirSync(rawDir, { recursive: true });
fs.mkdirSync(path.join(emptyCs2Dir, 'game', 'csgo'), { recursive: true });
fs.mkdirSync(emptyDemosDir, { recursive: true });
fs.mkdirSync(userData, { recursive: true });
fs.mkdirSync(outDir, { recursive: true });

// Keep first-run onboarding out of the shots.
const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
const depsDir = path.join(userData, 'dependencies');
fs.mkdirSync(depsDir, { recursive: true });
fs.writeFileSync(
  path.join(depsDir, 'preferences.json'),
  JSON.stringify({ schema: 1, declined: [], lastSeenRelease: pkg.version, onboarded: true, dismissedRelease: '' }, null, 2)
);
fs.writeFileSync(
  path.join(userData, 'settings.json'),
  JSON.stringify(
    {
      steamId: '76561190000000001',
      language: 'en',
      cs2Dir: emptyCs2Dir,
      demoFolders: [emptyDemosDir],
      uiScale: 0,
      autoProcess: { enabled: false, measure: false, notify: false, lastScan: Date.now() },
      downloads: { auto: false },
      updates: { autoCheck: false, autoDownload: false }
    },
    null,
    2
  )
);

const now = Date.now();
const demo = {
  id: 'demo-review-1',
  path: '/fixtures/match730_review.dem',
  name: 'match730_review.dem',
  date: now - 2 * 86400000,
  size: 73400320,
  customName: 'Premier clutch night',
  summary: { map: 'de_mirage', score: { mine: 13, enemy: 9 }, highlights: 4, best: 74 }
};
const olderDemo = {
  id: 'demo-review-2',
  path: '/fixtures/match730_nuke.dem',
  name: 'match730_nuke.dem',
  date: now - 5 * 86400000,
  size: 68157440,
  customName: 'Nuke comeback',
  summary: { map: 'de_nuke', score: { mine: 13, enemy: 11 }, highlights: 2, best: 61 }
};
const thirdDemo = {
  id: 'demo-review-3',
  path: '/fixtures/match730_ancient.dem',
  name: 'match730_ancient.dem',
  date: now - 9 * 86400000,
  size: 71303168,
  summary: { map: 'de_ancient', score: { mine: 8, enemy: 13 }, highlights: 1, best: 52 }
};
const roster = [
  { steamid: 'p1', name: 'k0valik', team: 'A', mine: true },
  { steamid: 'p2', name: 'm4rko', team: 'A' },
  { steamid: 'p3', name: 'Bence', team: 'A' },
  { steamid: 'p4', name: 'Dávid', team: 'A' },
  { steamid: 'p5', name: 'Tomi', team: 'A' },
  { steamid: 'e1', name: 'Reni', team: 'B' },
  { steamid: 'e2', name: 'Ákos', team: 'B' },
  { steamid: 'e3', name: 'Geri', team: 'B' },
  { steamid: 'e4', name: 'Peti', team: 'B' },
  { steamid: 'e5', name: 'Laci', team: 'B' }
];
const analysis = {
  map: 'de_mirage',
  player: { steamid: 'p1', name: 'k0valik' },
  playerFound: true,
  players: roster.map(p => ({ steamid: p.steamid, name: p.name })),
  score: { mine: 13, enemy: 9 },
  rounds: 22,
  stats: { kills: 19, deaths: 12, hsPct: 47 },
  highlights: []
};
function statPlayer(base, extra = {}) {
  return {
    assists: 4,
    diff: 7,
    kd: 1.58,
    adr: 86.5,
    hsPct: 47,
    kast: 78,
    rating: 1.24,
    firstKills: 3,
    firstDeaths: 2,
    tradeKills: 2,
    utilityDamage: 92,
    enemiesFlashed: 11,
    flashAssists: 3,
    thrown: { flash: 18, he: 4, fire: 5, smoke: 7, decoy: 1 },
    enemyBlindTime: 24.5,
    heDamage: 96,
    fireDamage: 110,
    teamDamage: 0,
    teamKills: 0,
    teamFlashed: 0,
    teamBlindTime: 0,
    teamHeDamage: 0,
    teamFireDamage: 0,
    ...base,
    ...(extra || {})
  };
}
const statPlayers = roster.map((p, i) =>
  statPlayer(
    {
      steamid: p.steamid,
      name: p.name,
      team: p.team,
      rounds: 22,
      kills: p.steamid === 'p1' ? 19 : 14 + (i % 4),
      deaths: p.steamid === 'p1' ? 12 : 13 + (i % 3),
      teamDamage: p.steamid === 'p2' ? 138 : p.steamid === 'e3' ? 24 : 0,
      teamKills: p.steamid === 'p2' ? 1 : 0,
      teamFlashed: p.steamid === 'p2' ? 9 : p.steamid === 'e4' ? 3 : 0,
      teamBlindTime: p.steamid === 'p2' ? 7.8 : p.steamid === 'e4' ? 1.9 : 0,
      teamHeDamage: p.steamid === 'p2' ? 42 : 0,
      teamFireDamage: p.steamid === 'p2' ? 16 : 0
    },
    p.steamid === 'p1' ? { kills: 19, deaths: 12, hsPct: 47, adr: 86.5, rating: 1.24 } : null
  )
);
const stats = {
  me: 'p1',
  rounds: 22,
  teams: [
    {
      id: 'A',
      mine: true,
      score: 13,
      startSide: 'T',
      players: statPlayers.filter(p => p.team === 'A')
    },
    {
      id: 'B',
      mine: false,
      score: 9,
      startSide: 'CT',
      players: statPlayers.filter(p => p.team === 'B')
    }
  ]
};

const signalDefs = [
  ['snaps', 'No-mouse aim', '0'],
  ['tracking', 'Tracked through walls', '0 – 3'],
  ['hiddenAim', 'Aim behind walls', 'up to 2.5× the lobby'],
  ['contact', 'Pre-aimed appearances', 'up to 2.7× the lobby'],
  ['wallHits', 'Wall hits', '0 – 4'],
  ['reaction', 'Instant reactions', 'up to 15%'],
  ['hiddenPreaim', 'Pre-aimed from cover', '0 – 1'],
  ['isolatedSnaps', 'Isolated snaps', '0 – 1'],
  ['convergence', 'Smooth snap convergence', '0 – 2'],
  ['landing', 'First-tick hits', '0 – 1'],
  ['fastTtd', 'Instant damage', 'up to 15%'],
  ['irregular', 'Irregular kills', '0 – 2 kills']
];
const defaultDisplays = {
  snaps: '0',
  tracking: '1',
  hiddenAim: '1.1×',
  contact: '1.0×',
  wallHits: '1',
  reaction: '8%',
  hiddenPreaim: '0 of 20 cover appearances',
  isolatedSnaps: '0',
  convergence: '1 of 17 landed first shots',
  landing: '1 of 16 reactions landed',
  fastTtd: '7%',
  irregular: '0'
};
function makeSignals(overrides = {}) {
  return signalDefs.map(([key, label, normal]) => {
    const o = overrides[key] || {};
    return {
      key,
      label,
      tip: `${label} technical definition and threshold for this fixture.`,
      normal,
      value: o.value ?? 0,
      display: o.display ?? defaultDisplays[key],
      level: o.level || 'normal',
      rank: o.level === 'very' ? 2 : o.level === 'unusual' ? 1 : 0
    };
  });
}
function makeMoment(kind, round, clock, tick, text, strong = true) {
  return { kind, tick, round, clock, text, strong, minor: false };
}
const integrityPlayers = roster.map(p => {
  const p1 = p.steamid === 'p1';
  const e1 = p.steamid === 'e1';
  const signals = p1
    ? makeSignals({ hiddenPreaim: { display: '2 of 21 cover appearances', value: 2, level: 'unusual' } })
    : e1
      ? makeSignals({
          snaps: { display: '1', value: 1, level: 'unusual' },
          reaction: { display: '24% · median 305 ms', value: 0.24, level: 'very' },
          hiddenPreaim: { display: '3 of 22 cover appearances', value: 3, level: 'unusual' },
          landing: { display: '4 of 18 reactions landed', value: 4, level: 'very' }
        })
      : makeSignals();
  const moments = p1
    ? [
        makeMoment(
          'contact',
          4,
          48,
          15240,
          'Crosshair was already on Reni (4.8° off, 780 units away) the moment they came into view, after holding them behind cover for 1.2 s'
        ),
        makeMoment(
          'snap',
          8,
          37,
          24410,
          'Snapped 12.4° onto Ákos (2.1° → 0.4° aim error) with about 1.4° of mouse movement on a quiet tick, then fired'
        )
      ]
    : e1
      ? [
          makeMoment('snap', 2, 41, 7030, 'Snapped 18.2° onto Bence (3.0° → 0.3° aim error) with about 0.6° of mouse movement, then fired'),
          makeMoment('landing', 6, 29, 19020, 'First fresh shot at Dávid came 16 ms after they came into view and hit (ak47)'),
          makeMoment('convergence', 11, 55, 33940, 'View turned 14.8° to land on Tomi (2.6° → 0.4° aim error) on a shot that hit')
        ]
      : [];
  return {
    steamid: p.steamid,
    name: p.name,
    team: p.team,
    mine: !!p.mine,
    level: e1 ? 'very' : p1 ? 'unusual' : 'normal',
    points: e1 ? 7 : p1 ? 1 : 0,
    signals,
    moments,
    context: {
      kills: p1 ? 19 : 14,
      hsPct: p1 ? 47 : 38,
      aliveMinutes: 34,
      mouselessOther: e1 ? 11 : 0
    }
  };
});
const integrity = { players: integrityPlayers, myTeam: 'A', lineOfSight: true };

const aimPlayers = roster.map(p => {
  const e1 = p.steamid === 'e1';
  const p1 = p.steamid === 'p1';
  return {
    steamid: p.steamid,
    name: p.name,
    team: p.team,
    mine: !!p.mine,
    shots: p1 ? 286 : 240,
    hits: p1 ? 112 : 96,
    counterStrafe: p1 ? 0.79 : 0.7,
    counterStrafeN: 92,
    firstBullet: p1 ? 0.37 : 0.33,
    firstBulletN: 74,
    spray: p1 ? 0.31 : 0.27,
    sprayN: 58,
    headHits: p1 ? 0.25 : 0.21,
    reaction: e1 ? 290 : p1 ? 405 : 450,
    reactionN: 58,
    fastReactions: e1 ? 0.28 : p1 ? 0.19 : 0.08,
    timeToDamage: e1 ? 300 : p1 ? 445 : 505,
    timeToDamageN: 42,
    crosshair: e1 ? 1.4 : p1 ? 4.6 : 6.1,
    crosshairN: 76,
    preAim: e1 ? 1.8 : p1 ? 4.4 : 7.2,
    preAimN: 52,
    convergenceN: e1 ? 6 : p1 ? 3 : 2,
    convergenceEligibleN: 28,
    convergenceShare: e1 ? 0.21 : p1 ? 0.11 : 0.07,
    convergenceStrongN: e1 ? 4 : 2,
    convergenceSubtleN: 2,
    landingInstantN: e1 ? 5 : p1 ? 2 : 1,
    landingFastN: e1 ? 8 : p1 ? 5 : 3,
    landingInstantShare: e1 ? 0.09 : p1 ? 0.04 : 0.02,
    ttdSub100: e1 ? 0.16 : p1 ? 0.1 : 0.06,
    odd: e1 ? { reaction: 'very', fastReactions: 'very', landing: 'very' } : p1 ? { fastReactions: 'unusual' } : {},
    byClass: {},
    rounds: [],
    moving: [],
    caught: []
  };
});
const aim = { players: aimPlayers, myTeam: 'A', lineOfSight: true, visibility: 'geometry', roundNums: [], halves: [], tickrate: 64 };

function metric(key, value, { level = 'typical', p = 0.5, dirP = 0.5, n = 52, conf = 'medium', digits = 1, unit = '' } = {}) {
  const median = value * 1.03;
  return {
    key,
    available: true,
    value,
    n,
    percentile: p,
    robustZ: (p - 0.5) * 4,
    directionPercentile: dirP,
    level,
    confidence: conf,
    poolN: 22,
    baseline: { median, p25: median * 0.9, p75: median * 1.12 },
    _fmt: `${value.toFixed(digits)}${unit}`
  };
}
const baseMetrics = () => ({
  reaction: metric('reaction', 405, { dirP: 0.42, n: 58 }),
  timeToDamage: metric('timeToDamage', 445, { dirP: 0.44, n: 42 }),
  crosshair: metric('crosshair', 4.6, { dirP: 0.38, n: 76 }),
  fastReactionShare: metric('fastReactionShare', 0.19, { level: 'watch', dirP: 0.88, n: 58 }),
  flickDeg: metric('flickDeg', 16.4, { dirP: 0.62, n: 58 }),
  peakVelDegS: metric('peakVelDegS', 440, { dirP: 0.58, n: 58 }),
  peakAccelDegS2: metric('peakAccelDegS2', 11800, { dirP: 0.55, n: 58 }),
  settleMs: metric('settleMs', 74, { dirP: 0.52, n: 58 }),
  steadyFraction: metric('steadyFraction', 0.88, { dirP: 0.57, n: 58 }),
  reversals: metric('reversals', 0.2, { dirP: 0.5, n: 58 }),
  shotHeadErrDeg: metric('shotHeadErrDeg', 1.8, { dirP: 0.61, n: 112 }),
  turnToMouseRatio: metric('turnToMouseRatio', 1.04, { dirP: 0.48, n: 58 }),
  preAim: metric('preAim', 4.4, { level: 'watch', dirP: 0.9, n: 52 }),
  convergenceShare: metric('convergenceShare', 0.11, { dirP: 0.52, n: 28 }),
  landingInstantShare: metric('landingInstantShare', 0.04, { level: 'outlier', dirP: 0.96, n: 58 }),
  ttdSub100: metric('ttdSub100', 0.1, { level: 'watch', dirP: 0.88, n: 42 })
});
function comparisonFor(p, extra = {}) {
  const p1 = p.steamid === 'p1';
  const e1 = p.steamid === 'e1';
  const metrics = baseMetrics();
  if (e1) {
    metrics.reaction = metric('reaction', 290, { level: 'outlier', dirP: 0.98, n: 58 });
    metrics.fastReactionShare = metric('fastReactionShare', 0.28, { level: 'outlier', dirP: 0.98, n: 58 });
    metrics.landingInstantShare = metric('landingInstantShare', 0.09, { level: 'outlier', dirP: 0.97, n: 58 });
  } else if (!p1) {
    metrics.landingInstantShare = metric('landingInstantShare', 0.02, { level: 'typical', dirP: 0.5, n: 58 });
  }
  return {
    available: true,
    name: p.name,
    metrics,
    outlierKeys: p1 ? ['landingInstantShare'] : e1 ? ['reaction', 'fastReactionShare', 'landingInstantShare'] : [],
    watchKeys: p1 ? ['preAim', 'fastReactionShare', 'ttdSub100'] : [],
    sampleCounts: {
      reaction: 58,
      timeToDamage: 42,
      crosshair: 76,
      preAim: 52,
      convergence: 28,
      landing: 58,
      ttdSub100: 42
    },
    weaponContexts: p1
      ? {
          rifle: {
            metrics: {
              reaction: metrics.reaction,
              timeToDamage: metrics.timeToDamage,
              crosshair: metrics.crosshair
            }
          }
        }
      : {},
    provenance: { baselineVersion: 1, aimVersion: 4, demos: { geometry: 18 } },
    excludedRadar: 2,
    ...extra
  };
}
const baseline = {
  available: true,
  reason: null,
  visibility: 'geometry',
  baseline: {
    demos: { geometry: 18, total: 22 },
    playerMatches: 22,
    sampleCounts: {
      reaction: 412,
      timeToDamage: 380,
      crosshair: 505,
      preAim: 300,
      convergence: 280,
      landing: 270,
      ttdSub100: 350
    }
  },
  players: roster.map(p => ({ steamid: p.steamid, name: p.name, comparison: comparisonFor(p) }))
};

const fixtureSetup = `(() => {
  const demo = ${JSON.stringify(demo)};
  const otherDemos = ${JSON.stringify([olderDemo, thirdDemo])};
  const analysis = ${JSON.stringify(analysis)};
  const stats = ${JSON.stringify(stats)};
  const integrity = ${JSON.stringify(integrity)};
  const aim = ${JSON.stringify(aim)};
  const baseline = ${JSON.stringify(baseline)};
  if (typeof cmpCloseMenu === 'function') cmpCloseMenu();
  state.demo = demo;
  state.demos = [demo, ...otherDemos];
  state.analysis = analysis;
  state.player = analysis.player;
  state.analyzing = false;
  state.analysisError = null;
  state.demoSelection = null;
  state.who = null;
  state.env = state.env || {};
  state.env.mySteamId = 'p1';
  state.env.steamUser = { name: 'k0valik' };
  state.stats = { id: demo.id, value: stats };
  state.statsLoading = null;
  state.rd = state.rd || {};
  state.rd.data = { key: demo.id + '|p1', value: { rounds: [], myTeam: 'A', otherTeam: 'B', hasEconomy: false, labels: {}, teamNames: { A: 'Your team', B: 'Opponents' } } };
  state.rd.loading = null;
  state.integ = { id: demo.id, value: integrity };
  state.integPlayer = 'p1';
  state.integSort = { col: 'overall', dir: -1 };
  state.reviewPlayer = 'p1';
  state.reviewSort = { col: 'integrity', dir: -1 };
  state.tab = 'integrity';
  const e = reviewEntry(demo);
  e.stats = { loading: false, data: stats, error: null };
  e.baseline = { loading: false, data: baseline, error: null };
  e.integrity = { cachedChecked: true, started: true, loading: false, data: integrity, error: null };
  e.aim = { started: true, loading: false, data: aim, error: null };
  e.ticksStarted = true;
  e.aimFactsReady = true;
  e.progress = 0.62;
  e.phase = 'demo';
})();`;

const reviewSetup = `${fixtureSetup}\nshowView('review');`;
const topbarSetup = `${fixtureSetup}\nshowView('review');\nsetTimeout(() => { const head = document.querySelector('.nav-group[data-group="more"] .nav-head'); if (head) head.focus(); }, 250);`;
const integritySetup = `${fixtureSetup}\ndocument.activeElement?.blur();\nshowView('matches');\nstate.tab = 'integrity';\nrenderDetail();`;
const reviewDetailSetup = `${reviewSetup}\nsetTimeout(() => { document.querySelector('.review-integrity-panel')?.scrollIntoView({ block: 'start' }); }, 700);`;
const matchPickerSetup = `${reviewSetup}\nsetTimeout(() => { document.querySelector('.review-match-pick')?.click(); }, 700);`;
const reviewEmptySetup = `state.demo = null; state.analysis = null; state.analyzing = false; state.demos = []; showView('review');`;

const shots = [
  {
    name: 'review',
    eval: reviewSetup,
    waitFor:
      "state.view === 'review' && !!document.querySelector('.review-dossier .review-panel') && !!document.querySelector('.review-roster tbody tr')",
    timeout: 30000,
    wait: 1400
  },
  {
    name: 'topbar-more',
    eval: topbarSetup,
    waitFor:
      "state.view === 'review' && getComputedStyle(document.querySelector('.nav-group[data-group=\"more\"] .nav-menu')).visibility === 'visible'",
    timeout: 15000,
    wait: 700
  },
  {
    name: 'integrity-table',
    eval: integritySetup,
    waitFor: "state.view === 'matches' && !!document.querySelector('.sb.integ tbody tr') && state.tab === 'integrity'",
    timeout: 30000,
    wait: 1200
  },
  {
    name: 'review-match-picker',
    eval: matchPickerSetup,
    waitFor: "state.view === 'review' && !!document.querySelector('.cmp-menu .review-match-opt')",
    timeout: 15000,
    wait: 800
  },
  {
    name: 'review-detail',
    eval: reviewDetailSetup,
    waitFor:
      "state.view === 'review' && !!document.querySelector('.review-integrity-panel') && document.querySelector('#view-review').scrollTop > 100",
    timeout: 15000,
    wait: 900
  },
  {
    name: 'review-empty',
    eval: reviewEmptySetup,
    waitFor: "state.view === 'review' && !!document.querySelector('#view-review .review-empty')",
    timeout: 15000,
    wait: 600
  }
];

const planFile = path.join(workDir, 'plan.json');
fs.writeFileSync(planFile, JSON.stringify({ out: rawDir, shots }, null, 2));
const electronBinary = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
const useXvfb = process.platform === 'linux' && !process.env.DISPLAY;
const command = useXvfb ? 'xvfb-run' : electronBinary;
const commandArgs = [...(useXvfb ? ['-a', electronBinary] : []), root, '--no-sandbox', '--ozone-platform=headless'];
console.log(`Capturing Review screenshots (${size}) → ${path.relative(root, rawDir)}`);
const result = spawnSync(command, commandArgs, {
  cwd: root,
  env: {
    ...process.env,
    DEMOLAB_USERDATA: userData,
    DEMOLAB_HIDDEN: '1',
    DEMOLAB_SHOTS: planFile,
    DEMOLAB_DELAY: '2500',
    DEMOLAB_SIZE: size,
    ELECTRON_ENABLE_LOGGING: '1'
  },
  encoding: 'utf8',
  timeout: 180000,
  maxBuffer: 16 * 1024 * 1024
});
const log = `${result.stdout || ''}${result.stderr || ''}`;
fs.writeFileSync(path.join(workDir, 'run.log'), log);
if (result.status !== 0) {
  console.error(`Electron failed (exit ${result.status}):\n${log.slice(-3000)}`);
  process.exit(1);
}
const expected = shots.map(s => s.name);
const missing = expected.filter(name => !fs.existsSync(path.join(rawDir, `${name}.png`)));
if (missing.length) {
  console.error(`Missing screenshot(s): ${missing.join(', ')}\n${log.slice(-3000)}`);
  process.exit(1);
}
const keep = ['review', 'review-detail', 'review-match-picker', 'topbar-more', 'integrity-table'];
const written = [];
for (const name of keep) {
  const src = path.join(rawDir, `${name}.png`);
  const dst = path.join(outDir, `${name}.jpg`);
  const conv = spawnSync('ffmpeg', ['-y', '-loglevel', 'error', '-i', src, '-q:v', '3', dst], { encoding: 'utf8' });
  if (conv.status !== 0) {
    console.error(`ffmpeg failed for ${name}: ${conv.stderr || conv.stdout}`);
    process.exit(1);
  }
  written.push({ name, file: path.relative(root, dst), bytes: fs.statSync(dst).size });
  console.log(`saved ${path.relative(root, dst)} (${Math.round(fs.statSync(dst).size / 1024)} KB)`);
}
if (hasFlag('--keep-png')) {
  for (const name of expected) {
    const dst = path.join(outDir, `${name}.png`);
    fs.copyFileSync(path.join(rawDir, `${name}.png`), dst);
    console.log(`saved ${path.relative(root, dst)}`);
  }
}
fs.writeFileSync(path.join(workDir, 'manifest.json'), JSON.stringify({ size, shots: written, expected }, null, 2));
