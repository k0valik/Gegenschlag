// Local real-corpus verification (opt-in; no network downloads):
//   1. full analysis/candidate/recording-job/2D-track/preview validation over every `.dem` in the
//      local CS2 replays folder (or --demo-dir <dir>);
//   2. real Electron UI run against the same real demos, waiting for parsing and checking that
//      every demo parses healthy, no failures are recorded and match pages render screenshots.
// Demo files/caches stay local/gitignored; the report contains counts/paths only.
//
// Usage: pnpm run smoke:local [-- --out <dir>] [--demo-dir <dir>]
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');
const steam = require('../src/lib/steam');
const { DemoStore } = require('../src/lib/store');

const root = path.join(__dirname, '..');
const args = process.argv.slice(2);
const argValue = name => {
  const index = args.indexOf(name);
  return index >= 0 ? args[index + 1] : null;
};
const outDir = path.resolve(argValue('--out') || path.join(root, 'screenshots', 'local-smoke'));
const detected = steam.detect();
const demoDirArg = argValue('--demo-dir');
const replayDir = demoDirArg ? path.resolve(demoDirArg) : detected.csgoDir ? path.join(detected.csgoDir, 'replays') : '';
if (!replayDir || !fs.existsSync(replayDir)) {
  console.error(
    `CS2 replays folder was not found${replayDir ? `: ${replayDir}` : ''}. Pass --demo-dir <folder> or set up Steam/CS2 detection.`
  );
  process.exit(2);
}
const demoFiles = fs
  .readdirSync(replayDir, { withFileTypes: true })
  .filter(entry => entry.isFile() && /\.dem$/i.test(entry.name))
  .map(entry => path.join(replayDir, entry.name))
  .sort();
if (!demoFiles.length) {
  console.error(`No .dem files found in ${replayDir}`);
  process.exit(2);
}

function runNode(script, scriptArgs, { label, timeout = 900000, headless = false } = {}) {
  const useXvfb = headless && process.platform === 'linux' && !process.env.DISPLAY;
  const command = useXvfb ? 'xvfb-run' : process.execPath;
  const commandArgs = useXvfb ? ['-a', process.execPath, script, ...scriptArgs] : [script, ...scriptArgs];
  const result = spawnSync(command, commandArgs, {
    cwd: root,
    env: { ...process.env },
    encoding: 'utf8',
    timeout,
    maxBuffer: 32 * 1024 * 1024
  });
  const output = `${result.stdout || ''}${result.stderr || ''}`;
  if (result.error) throw new Error(`${label} could not start: ${result.error.message}`);
  if (result.status !== 0) {
    throw new Error(`${label} failed (exit ${result.status}):\n${output.slice(-5000)}`);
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
  return manifest;
}

function main() {
  fs.mkdirSync(outDir, { recursive: true });
  const summary = {
    ok: true,
    platform: process.platform,
    generatedAt: new Date().toISOString(),
    replayDir,
    demos: demoFiles.length,
    corpus: null,
    ui: null
  };

  const corpusOut = path.join(outDir, 'corpus-report.json');
  const corpusCache = path.join(outDir, 'corpus-cache');
  const corpusLog = runNode(
    path.join(root, 'scripts', 'validate-local-corpus.js'),
    ['--demo-dir', replayDir, '--cache-dir', corpusCache, '--track', '--preview', '--out', corpusOut],
    { label: 'local corpus validation', timeout: 900000 }
  );
  fs.writeFileSync(path.join(outDir, 'corpus.log'), corpusLog);
  const corpusReport = JSON.parse(fs.readFileSync(corpusOut, 'utf8'));
  const expected = demoFiles.length;
  if (
    !corpusReport.ok ||
    corpusReport.totals?.failed ||
    corpusReport.totals?.demos !== expected ||
    corpusReport.totals?.trackOk !== expected ||
    corpusReport.totals?.previewOk !== expected
  ) {
    throw new Error(`local corpus validation failed: ${JSON.stringify(corpusReport.totals || {})}`);
  }
  summary.corpus = {
    report: path.relative(root, corpusOut),
    log: path.relative(root, path.join(outDir, 'corpus.log')),
    totals: corpusReport.totals,
    elapsedMs: corpusReport.elapsedMs
  };
  console.log(
    `PASS local corpus (${expected} demos, track ${corpusReport.totals.trackOk}, preview ${corpusReport.totals.previewOk}, ${corpusReport.elapsedMs}ms)`
  );

  const uiRoot = path.join(outDir, 'ui');
  const userDataDir = path.join(uiRoot, 'userdata');
  const pagesDir = path.join(uiRoot, 'pages');
  fs.rmSync(uiRoot, { recursive: true, force: true });
  const pages = [
    'overview',
    'demos-ready',
    'matches',
    'highlights',
    'match-deaths',
    'match-weapons',
    'match-heatmap',
    'match-replay',
    'match-highlights'
  ];
  const steamid = detected.steamUser?.steamid || '';
  runNode(
    path.join(root, 'scripts', 'screenshots.js'),
    [
      '--direct',
      '--fresh',
      '--userdata',
      userDataDir,
      '--demos',
      replayDir,
      '--pages',
      pages.join(','),
      '--out',
      pagesDir,
      '--size',
      '1920x1080',
      '--lang',
      'en',
      '--timeout',
      '600000',
      ...(steamid ? ['--steamid', steamid] : [])
    ],
    { label: 'local UI smoke', timeout: 720000, headless: true }
  );
  const manifest = checkPageRun(pagesDir, pages, 'local UI smoke');
  const demoDataDir = path.join(userDataDir, 'demo-data');
  const failures = JSON.parse(fs.readFileSync(path.join(demoDataDir, 'failures.json'), 'utf8'));
  const health = JSON.parse(fs.readFileSync(path.join(demoDataDir, 'health.json'), 'utf8'));
  const store = new DemoStore(userDataDir);
  const bad = [];
  for (const file of demoFiles) {
    const id = store.idOf(file);
    const failure = failures[id];
    const parsed = health[id];
    if (failure) bad.push({ demo: path.basename(file), error: failure.error || 'failed' });
    else if (!parsed || parsed.level !== 'ok') bad.push({ demo: path.basename(file), error: parsed?.level || 'not parsed' });
  }
  if (bad.length) {
    throw new Error(`local UI parse check failed for ${bad.length} demo(s): ${JSON.stringify(bad.slice(0, 10))}`);
  }
  const appLog = fs.existsSync(path.join(userDataDir, 'gegenschlag.log'))
    ? fs.readFileSync(path.join(userDataDir, 'gegenschlag.log'), 'utf8')
    : '';
  if (/parse failed|parse health warning|uncaughtException|unhandledRejection/.test(appLog)) {
    throw new Error(`local UI smoke logged parser/app errors:\n${appLog.slice(-3000)}`);
  }
  summary.ui = {
    dir: path.relative(root, pagesDir),
    manifest: path.relative(root, path.join(pagesDir, 'manifest.json')),
    pages: manifest.pages.map(page => ({ name: page.name, bytes: page.bytes })),
    parsedHealthy: demoFiles.length,
    failures: 0
  };
  console.log(`PASS local Electron UI (${expected} demos parsed healthy, ${pages.length} screenshots)`);

  fs.writeFileSync(path.join(outDir, 'evidence.json'), `${JSON.stringify(summary, null, 2)}\n`);
  console.log(`Saved local smoke evidence in ${path.relative(root, outDir)}`);
}

try {
  main();
} catch (error) {
  console.error('FAIL local smoke:', error?.message || error);
  process.exit(1);
}
