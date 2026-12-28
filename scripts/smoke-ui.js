// Repeatable headless Electron UI smoke (no CS2/demo files or network required):
//   1. runtime dependency onboarding/dialogs + dependency center screenshots;
//   2. economy fixture pages + compact companion popout BrowserWindow;
//   3. main human-facing app pages on an isolated empty CS2/demo state;
// writes screenshots under --out (default screenshots/ui-smoke) and exits non-zero on failure.
//
// Usage: pnpm run smoke:ui [-- --out <dir>]
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const root = path.join(__dirname, '..');
const args = process.argv.slice(2);
const outIndex = args.indexOf('--out');
const outDir = path.resolve(outIndex >= 0 ? args[outIndex + 1] : path.join(root, 'screenshots', 'ui-smoke'));
const electronBinary = (() => {
  const localBinary = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
  if (fs.existsSync(localBinary)) return localBinary;
  try {
    return require('electron');
  } catch {
    return localBinary;
  }
})();

function electronVersion() {
  for (const argv of [
    ['--version', '--no-sandbox'],
    ['--no-sandbox', '--version']
  ]) {
    const r = spawnSync(electronBinary, argv, { encoding: 'utf8', timeout: 30000 });
    const version = (r.stdout || '').trim().split(/\r?\n/).pop();
    if (r.status === 0 && /^v?\d+\.\d+\.\d+/.test(version || '')) return version;
  }
  return null;
}

function runNode(script, scriptArgs, { label, timeout = 300000 } = {}) {
  const useXvfb = process.platform === 'linux' && !process.env.DISPLAY;
  const command = useXvfb ? 'xvfb-run' : process.execPath;
  const commandArgs = useXvfb ? ['-a', process.execPath, script, ...scriptArgs] : [script, ...scriptArgs];
  const result = spawnSync(command, commandArgs, {
    cwd: root,
    env: { ...process.env },
    encoding: 'utf8',
    timeout,
    maxBuffer: 16 * 1024 * 1024
  });
  const output = `${result.stdout || ''}${result.stderr || ''}`;
  if (result.error) throw new Error(`${label} could not start: ${result.error.message}`);
  if (result.status !== 0) {
    throw new Error(`${label} failed (exit ${result.status}):\n${output.slice(-4000)}`);
  }
  return output;
}

function checkPageRun(dir, expectedPages, label) {
  const manifestPath = path.join(dir, 'manifest.json');
  if (!fs.existsSync(manifestPath)) throw new Error(`${label}: missing manifest.json`);
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  if (manifest.exitCode !== 0 || manifest.signal) {
    throw new Error(`${label}: app exited abnormally (exit ${manifest.exitCode}, signal ${manifest.signal || 'none'})`);
  }
  const names = (manifest.pages || []).map(page => page.name);
  for (const expected of expectedPages) {
    if (!names.includes(expected)) throw new Error(`${label}: missing page ${expected} (got ${names.join(', ')})`);
  }
  for (const page of manifest.pages) {
    if (!page.bytes) throw new Error(`${label}: screenshot ${page.name} is empty`);
  }
  const log = fs.existsSync(path.join(dir, 'run.log')) ? fs.readFileSync(path.join(dir, 'run.log'), 'utf8') : '';
  if (/waitFor timed out/.test(log)) throw new Error(`${label}: a screenshot waitFor timed out:\n${log.slice(-2000)}`);
  if (/\[renderer\].*Error/i.test(log)) throw new Error(`${label}: renderer error logged:\n${log.slice(-2000)}`);
  const appLogFile = path.join(dir, 'gegenschlag.log');
  if (fs.existsSync(appLogFile)) {
    const appLog = fs.readFileSync(appLogFile, 'utf8');
    if (/uncaughtException|unhandledRejection|renderer gone/.test(appLog)) {
      throw new Error(`${label}: main-process error logged:\n${appLog.slice(-2000)}`);
    }
  }
  return manifest;
}

function main() {
  fs.mkdirSync(outDir, { recursive: true });
  const summary = {
    ok: true,
    platform: process.platform,
    electron: electronVersion(),
    generatedAt: new Date().toISOString(),
    steps: {}
  };

  const depsOut = path.join(outDir, 'dependencies');
  runNode(path.join(root, 'scripts', 'smoke-dependencies-electron.js'), ['--out', depsOut], {
    label: 'dependency UI smoke',
    timeout: 300000
  });
  const depsEvidence = JSON.parse(fs.readFileSync(path.join(depsOut, 'evidence.json'), 'utf8'));
  if (!depsEvidence.ok) throw new Error('dependency UI smoke evidence is not ok');
  summary.steps.dependencies = {
    dir: path.relative(root, depsOut),
    screenshots: Object.keys(depsEvidence.screenshots || {}),
    realDialogs: {
      onboarding: !!depsEvidence.realOnboarding,
      releaseDiff: !!depsEvidence.realReleaseDiff,
      preflight: !!depsEvidence.realPreflight
    }
  };
  console.log('PASS dependency onboarding/dialogs Electron smoke');

  const economyOut = path.join(outDir, 'economy');
  runNode(path.join(root, 'scripts', 'smoke-economy-electron.js'), ['--out', economyOut], {
    label: 'economy UI smoke',
    timeout: 300000
  });
  const economyEvidence = JSON.parse(fs.readFileSync(path.join(economyOut, 'evidence.json'), 'utf8'));
  if (!economyEvidence.ok) throw new Error('economy UI smoke evidence is not ok');
  summary.steps.economy = {
    dir: path.relative(root, economyOut),
    screenshots: Object.keys(economyEvidence.screenshots || {}),
    popout: !!economyEvidence.popout
  };
  console.log('PASS Economy fixture + popout Electron smoke');

  const baseRoot = path.join(outDir, 'base');
  fs.rmSync(baseRoot, { recursive: true, force: true });
  const emptyCs2Dir = path.join(baseRoot, 'empty-cs2');
  const emptyDemosDir = path.join(baseRoot, 'empty-demos');
  const userDataDir = path.join(baseRoot, 'userdata');
  const pagesDir = path.join(baseRoot, 'pages');
  fs.mkdirSync(path.join(emptyCs2Dir, 'game', 'csgo'), { recursive: true });
  fs.mkdirSync(emptyDemosDir, { recursive: true });
  const pages = [
    'overview',
    'matches',
    'highlights',
    'aim',
    'maps',
    'compare',
    'clips',
    'training',
    'downloads',
    'settings',
    'themes',
    'utility',
    'inventory',
    'investments'
  ];
  runNode(
    path.join(root, 'scripts', 'screenshots.js'),
    [
      '--direct',
      '--fresh',
      '--userdata',
      userDataDir,
      '--demos',
      emptyDemosDir,
      '--cs2-dir',
      emptyCs2Dir,
      '--pages',
      pages.join(','),
      '--out',
      pagesDir,
      '--size',
      '1100x680',
      '--lang',
      'en',
      '--timeout',
      '180000'
    ],
    { label: 'main pages Electron smoke', timeout: 240000 }
  );
  const baseManifest = checkPageRun(pagesDir, pages, 'main pages Electron smoke');
  summary.steps.pages = {
    dir: path.relative(root, pagesDir),
    size: '1100x680',
    language: 'en',
    pages: baseManifest.pages.map(page => ({ name: page.name, bytes: page.bytes }))
  };
  console.log(`PASS main Electron pages (${pages.join(', ')})`);

  fs.writeFileSync(path.join(outDir, 'evidence.json'), `${JSON.stringify(summary, null, 2)}\n`);
  console.log(`Saved UI smoke evidence in ${path.relative(root, outDir)}`);
}

try {
  main();
} catch (error) {
  console.error('FAIL UI smoke:', error?.message || error);
  process.exit(1);
}
