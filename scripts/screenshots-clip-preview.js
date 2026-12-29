#!/usr/bin/env node
// Focused headless reference screenshots for the Clip Preview modal (3D blockout, 2D radar pane,
// context overlay and side cards). Opens the real modal in the Electron renderer on a queued
// highlight from local demos, using an isolated userData folder. Optional geometry/map caches are
// linked read-only from an existing app userData folder; demo-data can be seeded from an existing
// cache to avoid re-parsing large demos.
//
//   node scripts/screenshots-clip-preview.js --demos /path/to/demos --steamid 7656119...
//   node scripts/screenshots-clip-preview.js --demos /path/to/demos --seed-userdata ~/.config/Gegenschlag
//   node scripts/screenshots-clip-preview.js --demos /path/to/demos --presets pov-only,victim-pov,death-orbit
//
// Output PNGs default to docs/screenshots/clip-preview/<preset>.png (use --out <folder>).
// Intermediate/raw captures and the isolated userData live under screenshots/clip-preview-pass/.
// Never starts recording, CS2 or HLAE and never touches the source userData folder.
'use strict';

const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawnSync } = require('child_process');

const root = path.join(__dirname, '..');
const args = process.argv.slice(2);
const argValue = name => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] || null : null;
};
const hasFlag = name => args.includes(name);

function usage() {
  console.log(`Usage: node scripts/screenshots-clip-preview.js [options]

Captures full Clip Preview modal screenshots in headless Electron using local demo data.

Options:
  --demos <folder>         demo folder (default: DEMOLAB_DEMO_DIR or ./demos)
  --steamid <id>           SteamID64 of the highlight player (default: most frequent in demos)
  --map <name>             prefer a highlight on this map (e.g. de_nuke)
  --round <n>              prefer this round number
  --presets a,b,c          preview presets to capture (default: pov-only,victim-pov)
  --out <folder>           PNG output folder (default: docs/screenshots/clip-preview)
  --size <WxH>             window content size (default: 1900x1080)
  --lang <en|hu>           interface language (default: en)
  --seed-userdata <dir>    existing userData to copy demo-data from and reuse geometry/maps3d caches
  --geometry <dir>         explicit geometry cache folder (<map>.mesh, read-only link)
  --fresh                  recreate the isolated userData cache before running
  --binary <path>          run a built app binary instead of source Electron
  --timeout <ms>           app timeout (default: 240000)
  --help, -h               show this help

Notes:
  Geometry from --geometry / --seed-userdata/dependencies/geometry (AWMH <map>.mesh) is linked
  read-only into the isolated userData; map.bin under maps3d is linked when present too.
  If no geometry is available the modal still captures the synthetic fallback and the manifest
  records that geometrySource is null.`);
}

if (hasFlag('--help') || hasFlag('-h')) {
  usage();
  process.exit(0);
}

const demosDir = path.resolve(argValue('--demos') || process.env.DEMOLAB_DEMO_DIR || path.join(root, 'demos'));
if (!fs.existsSync(demosDir)) {
  console.error(`Demo folder not found: ${demosDir}. Pass --demos <folder> containing local .dem files.`);
  process.exit(1);
}
const demoFiles = fs.readdirSync(demosDir).filter(f => /\.dem$/i.test(f));
if (!demoFiles.length) {
  console.error(`No .dem files found in ${demosDir}.`);
  process.exit(1);
}

function discoverSteamId(dir) {
  try {
    const parser = require('../src/lib/parser');
    const counts = new Map();
    for (const file of demoFiles.slice(0, 4)) {
      try {
        for (const p of parser.parsePlayerInfo(path.join(dir, file))) {
          if (!/^7656\d{13}$/.test(String(p.steamid || ''))) continue;
          counts.set(p.steamid, (counts.get(p.steamid) || 0) + 1);
        }
      } catch {}
    }
    return [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))[0]?.[0] || '';
  } catch {
    return '';
  }
}

const steamid = argValue('--steamid') || discoverSteamId(demosDir);
if (!steamid) {
  console.error('Could not discover a SteamID64 from the demos; pass --steamid <7656...>.');
  process.exit(1);
}
const mapFilter = argValue('--map') || '';
const roundFilter = Number(argValue('--round')) || null;
const presetArg = argValue('--presets') || 'pov-only,victim-pov';
const presetIds = presetArg
  .split(',')
  .map(s => s.trim())
  .filter(Boolean);
if (!presetIds.length) {
  console.error('No presets selected.');
  process.exit(1);
}
const language = argValue('--lang') || 'en';
if (!['en', 'hu'].includes(language)) {
  console.error(`Invalid --lang: ${language}. Expected en or hu.`);
  process.exit(1);
}
const size = argValue('--size') || '1900x1080';
if (!/^\d+x\d+$/.test(size)) {
  console.error(`Invalid --size: ${size}. Expected WIDTHxHEIGHT.`);
  process.exit(1);
}
const timeoutMs = +(argValue('--timeout') || 240000);
if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
  console.error(`Invalid --timeout: ${argValue('--timeout')}`);
  process.exit(1);
}
const outDir = path.resolve(argValue('--out') || path.join(root, 'docs', 'screenshots', 'clip-preview'));
const workDir = path.join(root, 'screenshots', 'clip-preview-pass');
const rawDir = path.join(workDir, 'raw');
const userData = path.join(workDir, 'userdata');
const emptyCs2Dir = path.join(workDir, 'empty-cs2');
const seedUserData = argValue('--seed-userdata') ? path.resolve(argValue('--seed-userdata')) : '';
const geometryArg = argValue('--geometry') ? path.resolve(argValue('--geometry')) : '';

if (hasFlag('--fresh') || !fs.existsSync(workDir)) fs.rmSync(workDir, { recursive: true, force: true });
fs.mkdirSync(rawDir, { recursive: true });
fs.mkdirSync(userData, { recursive: true });
fs.mkdirSync(path.join(emptyCs2Dir, 'game', 'csgo'), { recursive: true });
fs.mkdirSync(outDir, { recursive: true });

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
      steamId: steamid,
      language,
      cs2Dir: emptyCs2Dir,
      demoFolders: [demosDir],
      uiScale: 0,
      autoProcess: { enabled: false, measure: false, notify: false, lastScan: 0 },
      downloads: { auto: false },
      updates: { autoCheck: false, autoDownload: false }
    },
    null,
    2
  )
);

function linkOrCopyDir(source, target) {
  if (!source || !fs.existsSync(source)) return false;
  fs.rmSync(target, { recursive: true, force: true });
  try {
    fs.symlinkSync(source, target, process.platform === 'win32' ? 'junction' : 'dir');
    return true;
  } catch {
    try {
      fs.cpSync(source, target, { recursive: true });
      return true;
    } catch {
      return false;
    }
  }
}

const seedDemoData = seedUserData ? path.join(seedUserData, 'demo-data') : '';
let demoDataSeeded = false;
if (seedDemoData && fs.existsSync(seedDemoData)) {
  fs.rmSync(path.join(userData, 'demo-data'), { recursive: true, force: true });
  try {
    fs.cpSync(seedDemoData, path.join(userData, 'demo-data'), { recursive: true });
    demoDataSeeded = true;
  } catch {}
}
const geometrySource = (() => {
  if (geometryArg) return geometryArg;
  if (seedUserData) return path.join(seedUserData, 'dependencies', 'geometry');
  const home = os.homedir();
  const candidates =
    process.platform === 'win32'
      ? [path.join(process.env.APPDATA || path.join(home, 'AppData', 'Roaming'), 'Gegenschlag', 'dependencies', 'geometry')]
      : [path.join(home, '.config', 'Gegenschlag', 'dependencies', 'geometry')];
  return candidates.find(dir => fs.existsSync(dir)) || '';
})();
const geometryLinked = linkOrCopyDir(geometrySource, path.join(depsDir, 'geometry'));
const maps3dSource = seedUserData ? path.join(seedUserData, 'maps3d') : '';
const maps3dLinked = seedUserData ? linkOrCopyDir(maps3dSource, path.join(userData, 'maps3d')) : false;

let command;
let commandArgs;
let binaryMode;
const customBinary = argValue('--binary');
if (customBinary) {
  command = path.resolve(root, customBinary);
  if (!fs.existsSync(command)) {
    console.error(`Built app binary not found: ${command}`);
    process.exit(1);
  }
  commandArgs = [];
  binaryMode = 'custom-binary';
} else {
  let electronPath = null;
  const directElectron = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
  if (fs.existsSync(directElectron)) electronPath = directElectron;
  else {
    try {
      electronPath = require('electron');
    } catch {
      electronPath = null;
    }
  }
  if (typeof electronPath !== 'string') electronPath = directElectron;
  if (!fs.existsSync(electronPath)) {
    console.error(`Electron binary not found: ${electronPath}. Install dependencies or pass --binary <path>.`);
    process.exit(1);
  }
  command = electronPath;
  commandArgs = [root];
  binaryMode = 'source-electron';
}
if (!fs.existsSync(command)) {
  console.error(`Electron binary not found: ${command}.`);
  process.exit(1);
}

const PRELUDE = `
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  function resetOverlays() {
    if (typeof ClipPreviewUI !== 'undefined' && ClipPreviewUI && typeof ClipPreviewUI.close === 'function') {
      try { ClipPreviewUI.close(); } catch {}
    }
    if (typeof closeModal === 'function') {
      try { closeModal(); } catch {}
    }
  }
  async function ensureHighlights(timeout = 120000) {
    if (typeof showView === 'function') showView('highlights');
    const until = Date.now() + timeout;
    while (Date.now() < until) {
      if (state.hl && !state.hl.loading && Array.isArray(state.hl.items) && state.hl.items.length > 0) return state.hl.items;
      if (state.hl && !state.hl.loading) {
        if (typeof loadHighlights === 'function') loadHighlights();
        else if (typeof renderHighlights === 'function') renderHighlights(true);
      }
      await sleep(500);
    }
    throw new Error('No highlights loaded; ensure --demos contains parsed CS2 demos and --steamid belongs to a player in them');
  }
  async function openPreviewShot(presetId, selection) {
    resetOverlays();
    const items = await ensureHighlights();
    let pool = items.filter(it => it && it.demo && it.demo.path && it.highlight && Array.isArray(it.highlight.segments) && it.highlight.segments.length);
    if (!pool.length) pool = items;
    if (selection.map) {
      const narrowed = pool.filter(it => it.map === selection.map);
      if (narrowed.length) pool = narrowed;
    }
    if (selection.round) {
      const narrowed = pool.filter(it => Number(it.highlight && it.highlight.round) === Number(selection.round));
      if (narrowed.length) pool = narrowed;
    }
    const item = pool[0];
    if (!item) throw new Error('No queued highlight item available for Clip Preview');
    await ClipPreviewUI.open({ item, presetId });
    const until = Date.now() + 120000;
    while (Date.now() < until) {
      const modal = document.querySelector('.clip-preview-shell');
      if (modal && document.querySelector('.clip-preview-canvas') && !document.querySelector('.clip-preview-loading')) break;
      await sleep(150);
    }
    await sleep(1400);
    const playBtn = document.querySelector('.clip-preview-play');
    if (playBtn && playBtn.getAttribute('aria-pressed') === 'true') playBtn.click();
    const slider = document.querySelector('.clip-preview-slider');
    if (slider) {
      const max = Number(slider.max) || 0;
      const target = Math.max(0, Math.round(max * 0.55));
      slider.value = String(target);
      slider.dispatchEvent(new Event('input', { bubbles: true }));
    }
    await sleep(800);
    return {
      map: item.map || '',
      round: item.highlight?.round ?? null,
      player: item.player?.name || item.player?.steamid || '',
      preset: presetId
    };
  }
`;

function asyncEval(body) {
  return `(async () => {${PRELUDE}\n${body}\n})()`;
}

const selectedPresets = [...new Set(presetIds)];
const planShots = selectedPresets.map(presetId => {
  const safeName = String(presetId).replace(/[^a-z0-9_-]+/gi, '-');
  const selection = { map: mapFilter || null, round: roundFilter || null };
  return {
    name: safeName,
    timeout: Math.min(timeoutMs, 180000),
    wait: 700,
    eval: asyncEval(`window.__clipPreviewShot = await openPreviewShot(${JSON.stringify(presetId)}, ${JSON.stringify(selection)});`),
    waitFor:
      "!!document.querySelector('.clip-preview-shell .clip-preview-canvas') && !document.querySelector('.clip-preview-loading') && !!document.querySelector('.clip-preview-context-map') && !!document.querySelector('.clip-preview-context-perspective') && document.querySelector('.clip-preview-context-perspective').textContent.trim().length > 0"
  };
});

const plan = { out: rawDir, shots: planShots };
const planFile = path.join(workDir, 'plan.json');
fs.writeFileSync(planFile, JSON.stringify(plan, null, 2));

const launchArgs = [...commandArgs, '--no-sandbox', ...(process.platform === 'linux' ? ['--ozone-platform=headless'] : [])];
console.log(`Capturing ${planShots.length} Clip Preview shot(s) (${size}) → ${path.relative(root, outDir)}`);
const run = spawnSync(command, launchArgs, {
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
  timeout: timeoutMs,
  maxBuffer: 16 * 1024 * 1024
});
fs.writeFileSync(path.join(workDir, 'run.log'), `${run.stdout || ''}${run.stderr || ''}`);
if (run.error) {
  console.error(`Could not run Electron: ${run.error.message}`);
  process.exit(1);
}

const logText = fs.existsSync(path.join(workDir, 'run.log')) ? fs.readFileSync(path.join(workDir, 'run.log'), 'utf8') : '';
const waitTimeouts = logText.split(/\r?\n/).filter(line => line.includes('waitFor timed out'));
const shotResults = [];
for (const shot of planShots) {
  const rawFile = path.join(rawDir, `${shot.name}.png`);
  const outFile = path.join(outDir, `${shot.name}.png`);
  const exists = fs.existsSync(rawFile) && fs.statSync(rawFile).size > 0;
  if (exists) fs.copyFileSync(rawFile, outFile);
  shotResults.push({
    name: shot.name,
    preset: shot.name,
    raw: path.relative(root, rawFile),
    file: path.relative(root, outFile),
    bytes: exists ? fs.statSync(outFile).size : 0
  });
}
const missing = shotResults.filter(s => !s.bytes);
const manifest = {
  timestamp: new Date().toISOString(),
  kind: 'clip-preview-visual-review',
  script: 'scripts/screenshots-clip-preview.js',
  binary: path.relative(root, command),
  binaryMode,
  demosDir,
  steamid,
  map: mapFilter || null,
  round: roundFilter,
  presets: selectedPresets,
  size,
  language,
  userDataDir: path.relative(root, userData),
  geometrySource: geometrySource || null,
  geometryLinked,
  maps3dLinked,
  demoDataSeeded,
  shots: shotResults,
  exitCode: run.status,
  signal: run.signal || null,
  timedOut: !!run.error && /ETIMEDOUT/i.test(run.error.message || ''),
  waitTimeouts,
  log: path.relative(root, path.join(workDir, 'run.log'))
};
fs.writeFileSync(path.join(workDir, 'manifest.json'), `${JSON.stringify(manifest, null, 2)}\n`);

if (run.status !== 0 || run.signal || missing.length || waitTimeouts.length) {
  console.error(
    `Clip Preview screenshot run failed (exit ${run.status ?? run.signal ?? 'none'}; missing: ${
      missing.map(m => m.name).join(', ') || 'none'
    }).`
  );
  for (const line of waitTimeouts) console.error(line);
  console.error(`Logs: ${path.relative(root, path.join(workDir, 'run.log'))}`);
  if (logText) console.error(logText.split(/\r?\n/).slice(-25).join('\n'));
  process.exit(1);
}
console.log('Saved Clip Preview screenshots:');
for (const shot of shotResults) {
  console.log(`  ${shot.file} (${Math.round(shot.bytes / 1024)} KB)`);
}
console.log(`Geometry: ${geometrySource || 'none (synthetic fallback)'}; seed demo-data: ${demoDataSeeded ? 'copied' : 'no'}`);
