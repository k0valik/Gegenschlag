const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { EventEmitter } = require('node:events');
const { Replay3d, MAPS, SUPPORTED_PLATFORMS, binaryName, supportedPlatform } = require('../src/lib/replay3d');

const root = path.join(__dirname, '..');
const EXPECTED_MAPS = [
  'ar_baggage',
  'ar_shoots',
  'ar_shoots_night',
  'cs_italy',
  'cs_office',
  'de_ancient',
  'de_ancient_night',
  'de_ancient_v1',
  'de_anubis',
  'de_cache',
  'de_cbble',
  'de_dust2',
  'de_inferno',
  'de_mirage',
  'de_nuke',
  'de_overpass',
  'de_train',
  'de_vertigo',
  'rush_001'
];

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-replay3d-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function fakeChild(exitCode = null) {
  const child = new EventEmitter();
  child.stdout = new EventEmitter();
  child.stderr = new EventEmitter();
  child.exitCode = exitCode;
  child.killed = false;
  child.kill = () => {
    child.killed = true;
  };
  return child;
}

function fixture(t, { platform = 'linux', packaged = false, source = true, cargo = true } = {}) {
  const base = tempDir(t);
  const project = path.join(base, 'app');
  const resources = path.join(base, 'resources');
  const replay = path.join(project, 'replay');
  fs.mkdirSync(path.join(replay, 'target', 'release'), { recursive: true });
  if (cargo) fs.writeFileSync(path.join(replay, 'Cargo.toml'), '[package]\nname = "dust-replay"\n');
  const name = binaryName(platform);
  if (source) fs.writeFileSync(path.join(replay, 'target', 'release', name), 'binary');
  if (packaged) {
    fs.mkdirSync(path.join(resources, 'replay'), { recursive: true });
    fs.writeFileSync(path.join(resources, 'replay', name), 'packaged');
  }
  fs.writeFileSync(path.join(base, 'match.dem'), 'demo');
  return { base, project, resources, replay, name, demo: path.join(base, 'match.dem') };
}

test('launcher binary names, platforms and maps cover Windows and Linux', () => {
  assert.deepEqual(SUPPORTED_PLATFORMS, ['win32', 'linux']);
  assert.deepEqual(MAPS, EXPECTED_MAPS);
  assert.equal(binaryName('win32'), 'dust-replay.exe');
  assert.equal(binaryName('linux'), 'dust-replay');
  assert.equal(supportedPlatform('win32'), true);
  assert.equal(supportedPlatform('linux'), true);
  assert.equal(supportedPlatform('darwin'), false);
});

test('status resolves packaged and source viewer paths per platform', t => {
  for (const platform of ['win32', 'linux']) {
    const f = fixture(t, { platform, packaged: true });
    const viewer = new Replay3d({ root: f.project, resources: f.resources, platform });
    assert.equal(viewer.exe(), path.join(f.resources, 'replay', f.name));
    assert.deepEqual(viewer.status('de_dust2'), {
      maps: EXPECTED_MAPS,
      platformSupported: true,
      supported: true,
      ready: true,
      buildable: true,
      building: false,
      running: false
    });
    assert.equal(viewer.status('de_inferno').supported, true);
    assert.equal(viewer.status('de_cbble').supported, true);
    assert.equal(viewer.status('DE_CBBLE').supported, true);
    assert.equal(viewer.status('de_cbble').maps.includes('de_cbble'), true);
    assert.equal(viewer.status('DE_MIRAGE').supported, true);
    assert.equal(viewer.status('de_unknown').supported, false);
    assert.equal(viewer.status('de_mirage').platformSupported, true);
    assert.equal(viewer.status('de_dust2').maps.includes('de_dust2'), true);
    assert.equal(viewer.status('de_dust2').maps.includes('de_inferno'), true);
  }
});

test('source build is used when no packaged binary exists and unsupported platforms are gated', async t => {
  const f = fixture(t, { platform: 'linux', packaged: false });
  const viewer = new Replay3d({ root: f.project, resources: f.resources, platform: 'linux' });
  assert.equal(viewer.exe(), path.join(f.replay, 'target', 'release', 'dust-replay'));
  assert.equal(viewer.status('de_dust2').ready, true);
  assert.equal(viewer.status('de_dust2').buildable, true);

  const mac = new Replay3d({ root: f.project, resources: f.resources, platform: 'darwin' });
  assert.equal(mac.status('de_dust2').platformSupported, false);
  assert.equal(mac.status('de_dust2').supported, false);
  assert.throws(() => mac.open({ demo: f.demo, map: 'de_dust2' }), /only supported on Windows and Linux/);
  await assert.rejects(mac.build(), /only supported on Windows and Linux/);

  const empty = tempDir(t);
  const missing = new Replay3d({ root: empty, resources: null, platform: 'linux' });
  assert.equal(missing.status('de_dust2').ready, false);
  assert.equal(missing.status('de_dust2').buildable, false);
  assert.throws(() => missing.open({ demo: f.demo, map: 'de_dust2' }), /not built yet/);
});

test('open validates input and starts the viewer with tick, player and optional CS2 folder', t => {
  const f = fixture(t, { platform: 'win32' });
  const calls = [];
  const children = [];
  const viewer = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'win32',
    spawn: (exe, args, options) => {
      calls.push({ exe, args, options });
      const child = fakeChild();
      children.push(child);
      return child;
    }
  });
  assert.throws(() => viewer.open({ demo: f.demo, map: 'de_unknown' }), /does not cover de_unknown yet/);
  assert.throws(() => viewer.open({ demo: path.join(f.base, 'missing.dem'), map: 'de_dust2' }), /\.dem file/);
  assert.deepEqual(
    viewer.open({
      demo: f.demo,
      map: 'de_dust2',
      tick: 96342.4,
      steamid: '76561198000000001',
      csgo: 'C:/CS2/game/csgo'
    }),
    { started: true }
  );
  assert.equal(calls.length, 1);
  assert.equal(calls[0].exe, path.join(f.replay, 'target', 'release', 'dust-replay.exe'));
  assert.deepEqual(calls[0].args, [f.demo, '--tick', '96342', '--player', '76561198000000001', '--csgo', 'C:/CS2/game/csgo']);
  assert.equal(calls[0].options.cwd, path.dirname(calls[0].exe));
  assert.equal(viewer.status('de_dust2').running, true);

  viewer.open({ demo: f.demo, map: 'de_dust2', tick: Number.NaN, steamid: 'not-a-steamid' });
  assert.equal(children[0].killed, true);
  assert.equal(calls[1].args.length, 1);
  children[1].exitCode = 0;
  children[1].emit('exit', 0);
  assert.equal(viewer.status('de_dust2').running, false);
});

test('open accepts de_cbble through the launcher map gate', t => {
  const f = fixture(t, { platform: 'linux' });
  const calls = [];
  const viewer = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'linux',
    spawn: (exe, args, options) => {
      calls.push({ exe, args, options });
      return fakeChild();
    }
  });
  assert.deepEqual(viewer.open({ demo: f.demo, map: 'DE_CBBLE', tick: 123 }), { started: true });
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0].args, [f.demo, '--tick', '123']);
});

test('open forwards highlight window and round options in normalized tick order', t => {
  const f = fixture(t, { platform: 'linux' });
  const calls = [];
  const viewer = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'linux',
    spawn: (exe, args, options) => {
      calls.push({ exe, args, options });
      return fakeChild();
    }
  });
  viewer.open({ demo: f.demo, map: 'de_dust2', tick: 150, start: 200, end: 100, round: 3, steamid: '76561198000000001' });
  assert.deepEqual(calls[0].args, [
    f.demo,
    '--start',
    '100',
    '--end',
    '200',
    '--round',
    '3',
    '--tick',
    '150',
    '--player',
    '76561198000000001'
  ]);
  // Invalid window/round/tick values are ignored; negative ticks clamp to zero.
  viewer.open({ demo: f.demo, map: 'de_dust2', start: 'bad', end: -5, round: 0, tick: Number.NaN });
  assert.deepEqual(calls[1].args, [f.demo, '--end', '0']);
  viewer.open({ demo: f.demo, map: 'de_dust2', start: -10, end: 42.4, round: '2' });
  assert.deepEqual(calls[2].args, [f.demo, '--start', '0', '--end', '42']);
});

test('build streams cargo output, rejects failures and resolves when the binary exists', async t => {
  const f = fixture(t, { platform: 'linux', source: false });
  const lines = [];
  let child;
  const viewer = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'linux',
    spawn: () => {
      child = fakeChild();
      setImmediate(() => {
        child.stdout.emit('data', Buffer.from('Compiling dust-replay v0.1.0\n'));
        fs.writeFileSync(path.join(f.replay, 'target', 'release', 'dust-replay'), 'built');
        child.emit('exit', 0);
      });
      return child;
    }
  });
  assert.deepEqual(await viewer.build(line => lines.push(line)), { built: true });
  assert.deepEqual(lines, ['Compiling dust-replay v0.1.0']);
  assert.equal(viewer.status('de_dust2').ready, true);
  assert.equal(viewer.status('de_dust2').building, false);

  const failing = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'linux',
    spawn: () => {
      const c = fakeChild();
      setImmediate(() => {
        c.stderr.emit('data', Buffer.from('error: boom'));
        c.emit('exit', 101);
      });
      return c;
    }
  });
  fs.rmSync(path.join(f.replay, 'target', 'release', 'dust-replay'));
  await assert.rejects(failing.build(), /build failed \(cargo exit 101\): error: boom/);

  const noCargo = new Replay3d({
    root: f.project,
    resources: null,
    platform: 'linux',
    spawn: () => {
      const c = fakeChild();
      setImmediate(() => {
        const err = new Error('spawn cargo ENOENT');
        err.code = 'ENOENT';
        c.emit('error', err);
      });
      return c;
    }
  });
  await assert.rejects(noCargo.build(), /Rust \(cargo\) is not installed/);
});

test('packaging config and dist guard cover the 3D replay viewer on both platforms', () => {
  const pkg = require('../package.json');
  const extra = platform => pkg.build[platform].extraResources || [];
  const replayEntry = platform => extra(platform).find(entry => entry.from === 'target/release' && entry.to === 'replay');
  assert.deepEqual(replayEntry('win').filter, ['dust-replay.exe']);
  assert.deepEqual(replayEntry('linux').filter, ['dust-replay']);

  const dist = fs.readFileSync(path.join(root, 'scripts', 'dist.js'), 'utf8');
  assert.match(dist, /ensureReplayBinary/);
  assert.match(dist, /3D replay viewer binary missing/);
  assert.match(dist, /cargo build --locked --release/);
  assert.match(dist, /replayBinaryName\(process\.platform\)/);
  const workspace = fs.readFileSync(path.join(root, 'Cargo.toml'), 'utf8');
  assert.match(workspace, /"replay"/);
});
