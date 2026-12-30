// Focused fixture-based visual verification for the Economy companion redesign.
// Generates committable screenshots under docs/screenshots/economy-companion/ from synthetic
// protocol fixtures (no real demos, Steam profile, CS2 install, tokens or network calls).
//
// Usage: node scripts/screenshots-economy-companion.js
const fs = require('fs');
const path = require('path');
const { spawnSync } = require('child_process');

const root = path.join(__dirname, '..');
const outDir = path.join(root, 'docs', 'screenshots', 'economy-companion');
const runRoot = path.join(root, 'screenshots', `.economy-companion-${process.pid}`);
const fixture = path.join(root, 'tests', 'fixtures', 'gegenschlag-protocol', 'slice2.jsonl');
const planFixture = path.join(root, 'tests', 'fixtures', 'gegenschlag-economy', 'plan-two-drop.json');
const fakeHome = path.join(runRoot, 'home');
const fakeSteam = path.join(fakeHome, '.local', 'share', 'Steam');
const electronBinary = (() => {
  const local = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
  if (fs.existsSync(local)) return local;
  try {
    return require('electron');
  } catch {
    return local;
  }
})();

function run(command, args, { env = {}, label = command } = {}) {
  const useXvfb = !process.env.DISPLAY;
  const finalCommand = useXvfb ? 'xvfb-run' : command;
  const finalArgs = useXvfb ? ['-a', command, ...args] : args;
  const result = spawnSync(finalCommand, finalArgs, {
    cwd: root,
    env: { ...process.env, ...env },
    encoding: 'utf8',
    timeout: 240000
  });
  const output = `${result.stdout || ''}${result.stderr || ''}`;
  if (result.error) throw new Error(`${label} could not start: ${result.error.message}`);
  if (result.status !== 0) throw new Error(`${label} failed (exit ${result.status}):\n${output.slice(-3000)}`);
  return output;
}

function screenshotRun({ name, size = '1920x1080', pages, lang = 'en', plan = planFixture, extraArgs = [] }) {
  const dir = path.join(runRoot, name);
  const userData = path.join(runRoot, `${name}-userdata`);
  const emptyDemos = path.join(runRoot, 'empty-demos');
  const emptyCs2 = path.join(runRoot, 'empty-cs2');
  fs.mkdirSync(emptyDemos, { recursive: true });
  fs.mkdirSync(path.join(emptyCs2, 'game', 'csgo'), { recursive: true });
  fs.mkdirSync(userData, { recursive: true });
  run(
    process.execPath,
    [
      path.join(root, 'scripts', 'screenshots.js'),
      '--direct',
      '--demos',
      emptyDemos,
      '--steamid',
      '76561198000000001',
      '--cs2-dir',
      emptyCs2,
      '--pages',
      pages.join(','),
      '--economy-fixture',
      fixture,
      ...(plan ? ['--economy-plan-fixture', plan] : []),
      '--userdata',
      userData,
      '--out',
      dir,
      '--size',
      size,
      '--lang',
      lang,
      ...extraArgs
    ],
    { label: `screenshots ${name}`, env: { HOME: fakeHome, DEMOLAB_STEAM_DIR: fakeSteam } }
  );
  return dir;
}

function popoutRun() {
  const dir = path.join(runRoot, 'popout');
  run(electronBinary, [path.join(root, 'scripts', 'economy-popout-smoke.js'), '--no-sandbox', '--out', dir], {
    label: 'popout smoke',
    env: { DEMOLAB_ECONOMY_FIXTURE: fixture, DEMOLAB_ECONOMY_PLAN_FIXTURE: planFixture }
  });
  return dir;
}

function copyShot(source, targetName) {
  if (!fs.existsSync(source)) throw new Error(`missing screenshot: ${source}`);
  const target = path.join(outDir, targetName);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.copyFileSync(source, target);
  return target;
}

function main() {
  fs.mkdirSync(outDir, { recursive: true });
  fs.mkdirSync(runRoot, { recursive: true });
  fs.mkdirSync(path.join(fakeSteam, 'steamapps'), { recursive: true });
  fs.mkdirSync(path.join(fakeSteam, 'config'), { recursive: true });
  fs.writeFileSync(
    path.join(fakeSteam, 'config', 'loginusers.vdf'),
    `"users"\n{\n\t"76561198000000001"\n\t{\n\t\t"AccountName"\t"demofriend"\n\t\t"PersonaName"\t"Friend"\n\t\t"MostRecent"\t"1"\n\t\t"Timestamp"\t"1"\n\t}\n}\n`
  );
  try {
    const mainDir = screenshotRun({
      name: 'main-1920',
      pages: [
        'economy',
        'economy-dev',
        'economy-diagnostics',
        'economy-planner',
        'economy-detail',
        'economy-replay',
        'economy-capture',
        'economy-foundation',
        'economy-foundation-forecast',
        'economy-session-smooth',
        'economy-adaptive'
      ]
    });
    const compactDir = screenshotRun({ name: 'main-1100', size: '1100x680', pages: ['economy'] });
    const huDir = screenshotRun({ name: 'main-hu', pages: ['economy'], lang: 'hu' });
    const fallbackDir = screenshotRun({
      name: 'main-fallback',
      pages: ['economy'],
      plan: null,
      extraArgs: ['--economy-plan-fixture', path.join(runRoot, 'missing-plan.json')]
    });
    const popoutDir = popoutRun();

    const copied = [
      copyShot(path.join(mainDir, 'economy.png'), 'main-companion-1920.png'),
      copyShot(path.join(compactDir, 'economy.png'), 'main-companion-1100.png'),
      copyShot(path.join(huDir, 'economy.png'), 'main-companion-hu.png'),
      copyShot(path.join(fallbackDir, 'economy.png'), 'main-companion-fallback-partial.png'),
      copyShot(path.join(mainDir, 'economy-dev.png'), 'main-config-setup.png'),
      copyShot(path.join(mainDir, 'economy-diagnostics.png'), 'main-diagnostics-developer.png'),
      copyShot(path.join(mainDir, 'economy-planner.png'), 'main-planner-diagnostics.png'),
      copyShot(path.join(mainDir, 'economy-detail.png'), 'main-round-history-ledger.png'),
      copyShot(path.join(mainDir, 'economy-replay.png'), 'main-session-replay.png'),
      copyShot(path.join(mainDir, 'economy-capture.png'), 'main-capture-obs.png'),
      copyShot(path.join(mainDir, 'economy-foundation.png'), 'main-foundation-estimates-forecast.png'),
      copyShot(path.join(mainDir, 'economy-foundation-forecast.png'), 'main-foundation-forecast-result.png'),
      copyShot(path.join(mainDir, 'economy-session-smooth.png'), 'main-session-smoothing.png'),
      copyShot(path.join(mainDir, 'economy-adaptive.png'), 'main-adaptive-observations.png'),
      copyShot(path.join(popoutDir, 'popout.png'), 'popout-companion.png')
    ];
    for (const file of copied) console.log(`saved ${path.relative(root, file)}`);
  } finally {
    fs.rmSync(runRoot, { recursive: true, force: true });
  }
}

try {
  main();
} catch (error) {
  console.error('FAIL economy companion screenshots:', error?.stack || error);
  process.exit(1);
}
