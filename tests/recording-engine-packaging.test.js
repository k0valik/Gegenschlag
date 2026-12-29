const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  PIN,
  MANIFEST_NAME,
  LICENSE_NAME,
  STAGE_DIR_NAME,
  REPOSITORY,
  platformTarget,
  binaryName,
  resolveStageDir,
  resolveBinarySource,
  stageRecordingEngine,
  verifyStagedRecordingEngine,
  ensureStagedRecordingEngine,
  parseCli,
  sha256
} = require('../scripts/recording-engine');
const { resolveEnginePath } = require('../src/lib/recordingEngine');
const { loadEmbeddedManifest, findDependency } = require('../src/lib/runtimeDependencyManifest');

const root = path.join(__dirname, '..');
const tempDir = prefix => fs.mkdtempSync(path.join(os.tmpdir(), prefix));

function createRepo(repoRoot) {
  const license = path.join(repoRoot, 'licenses', 'FragLight-LICENSE');
  fs.mkdirSync(path.dirname(license), { recursive: true });
  fs.copyFileSync(path.join(root, 'licenses', 'FragLight-LICENSE'), license);
  return repoRoot;
}

function writeWorkspaceBinary(repoRoot, platform = 'win32', content = 'fake sidecar binary') {
  const name = platform === 'win32' ? 'fraglight-engine.exe' : 'fraglight-engine';
  const file = path.join(repoRoot, 'target', 'release', name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
  return file;
}

test('runtime manifest records the local recording sidecar and production staging has no POV hook', () => {
  const manifest = loadEmbeddedManifest({ root });
  const dep = findDependency(manifest, 'fraglight-engine');
  assert.ok(dep);
  assert.equal(PIN.pin.version, '0.28.0');
  assert.equal(dep.source, 'https://github.com/k0valik/Gegenschlag');
  assert.equal(dep.license, 'MIT');
  assert.equal(dep.targets['win32-x64'].path, 'resources/recording-engine/fraglight-engine.exe');
  assert.equal(dep.probe.requiredFiles.includes('pov/AfxHookSource2.dll'), false);
  assert.equal(dep.probe.expectFeatures.includes('assets'), false);
  assert.equal(binaryName('win32'), 'fraglight-engine.exe');
  assert.equal(binaryName('linux'), 'fraglight-engine');
  assert.deepEqual(platformTarget('win32'), { platform: 'win32', arch: 'x64', fileName: 'fraglight-engine.exe' });
  assert.throws(() => platformTarget('darwin'), /No recording sidecar target/);
  assert.equal(REPOSITORY, 'k0valik/Gegenschlag');
  assert.equal(fs.existsSync(path.join(root, 'resources', 'experimental', 'pov-game-hud', 'AfxHookSource2.dll')), true);

  assert.deepEqual(parseCli(['--verify', '--platform=win32']), { mode: 'verify', platform: 'win32' });
  assert.deepEqual(parseCli(['--verify', '--platform', 'win32']), { mode: 'verify', platform: 'win32' });
  assert.deepEqual(parseCli(['--stage']), { mode: 'stage', platform: process.platform });
  assert.throws(() => parseCli(['--stage', '--platform']), /requires a platform value/);
  assert.throws(() => parseCli(['--stage', '--platform=']), /requires a platform value/);
  assert.throws(() => parseCli(['--stage', '--platform', '--verify']), /requires a platform value/);
  assert.throws(() => parseCli(['--stage', '--platform=win32', '--platform', 'linux']), /Conflicting --platform values/);
  assert.throws(() => parseCli(['--stage', '--platform=darwin']), /No recording sidecar target/);
});

test('resolveBinarySource reads workspace target/release outputs and honors env/binary overrides', () => {
  const temp = tempDir('gegenschlag-recording-source-');
  try {
    const repoRoot = path.join(temp, 'repo');
    fs.mkdirSync(repoRoot, { recursive: true });
    const expected = path.join(repoRoot, 'target', 'release', 'fraglight-engine.exe');
    assert.equal(resolveBinarySource({ repoRoot, env: {}, platform: 'win32' }), expected);
    const override = path.join(temp, 'custom-engine');
    assert.equal(resolveBinarySource({ repoRoot, env: {}, platform: 'win32', binaryPath: override }), path.resolve(override));
    assert.equal(resolveBinarySource({ repoRoot, env: { FRAGLIGHT_BINARY: override }, platform: 'win32' }), path.resolve(override));
    const targetDir = path.join(temp, 'cargo-target');
    assert.equal(
      resolveBinarySource({ repoRoot, env: { CARGO_TARGET_DIR: targetDir }, platform: 'linux' }),
      path.join(targetDir, 'release', 'fraglight-engine')
    );
    assert.equal(resolveStageDir({ repoRoot }), path.join(repoRoot, STAGE_DIR_NAME));
    assert.equal(resolveStageDir({ repoRoot, stageDir: path.join(temp, 'custom-stage') }), path.resolve(temp, 'custom-stage'));
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingEngine copies the workspace binary/license and verifyStagedRecordingEngine validates it', () => {
  const temp = tempDir('gegenschlag-recording-stage-');
  try {
    const repoRoot = createRepo(path.join(temp, 'repo'));
    const stageDir = path.join(repoRoot, 'build', 'recording-engine');
    const source = writeWorkspaceBinary(repoRoot, 'win32', 'fake sidecar binary');
    const logs = [];
    const staged = stageRecordingEngine({
      repoRoot,
      stageDir,
      platform: 'win32',
      log: message => logs.push(message)
    });
    assert.equal(staged.path, path.join(stageDir, 'fraglight-engine.exe'));
    assert.equal(staged.sourcePath, source);
    assert.equal(staged.platform, 'win32');
    assert.equal(staged.binary, 'fraglight-engine.exe');
    assert.equal(staged.version, PIN.pin.version);
    assert.equal(staged.size, fs.statSync(source).size);
    assert.equal(staged.sha256, sha256(source));
    assert.equal(fs.readFileSync(staged.path, 'utf8'), 'fake sidecar binary');
    assert(fs.existsSync(path.join(stageDir, LICENSE_NAME)));
    const manifest = JSON.parse(fs.readFileSync(path.join(stageDir, MANIFEST_NAME), 'utf8'));
    assert.equal(manifest.version, PIN.pin.version);
    assert.equal(manifest.repository, REPOSITORY);
    assert.equal(manifest.sha256, staged.sha256);
    assert.equal(manifest.platform, 'win32');
    assert.equal(manifest.binary, 'fraglight-engine.exe');
    assert(logs.some(line => /staged fraglight-engine\.exe/.test(line)));

    const verified = verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' });
    assert.equal(verified.path, staged.path);
    assert.equal(verified.sha256, staged.sha256);

    fs.writeFileSync(staged.path, 'tampered bytes');
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /checksum mismatch/);

    fs.writeFileSync(staged.path, 'fake sidecar binary');
    fs.writeFileSync(path.join(stageDir, MANIFEST_NAME), JSON.stringify({ ...manifest, version: '9.9.9' }));
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /manifest version 9\.9\.9 does not match/);
    fs.writeFileSync(path.join(stageDir, MANIFEST_NAME), JSON.stringify({ ...manifest, repository: 'other/repo' }));
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /repository/);

    fs.rmSync(path.join(stageDir, MANIFEST_NAME));
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /manifest is missing/);
    fs.writeFileSync(path.join(stageDir, MANIFEST_NAME), JSON.stringify(manifest));
    fs.rmSync(path.join(stageDir, LICENSE_NAME));
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /license is missing/);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingEngine stages the optional Linux binary name and honors explicit binary override', () => {
  const temp = tempDir('gegenschlag-recording-linux-');
  try {
    const repoRoot = createRepo(path.join(temp, 'repo'));
    const stageDir = path.join(repoRoot, 'build', 'recording-engine');
    writeWorkspaceBinary(repoRoot, 'linux', 'fake linux sidecar');
    const staged = stageRecordingEngine({ repoRoot, stageDir, platform: 'linux' });
    assert.equal(staged.path, path.join(stageDir, 'fraglight-engine'));
    assert.equal(staged.binary, 'fraglight-engine');
    assert.equal(staged.platform, 'linux');
    const verified = verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'linux' });
    assert.equal(verified.sha256, staged.sha256);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingEngine rejects missing binary and empty binary clearly', () => {
  const temp = tempDir('gegenschlag-recording-errors-');
  try {
    const repoRoot = createRepo(path.join(temp, 'repo'));
    const stageDir = path.join(repoRoot, 'build', 'recording-engine');
    assert.throws(() => stageRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /Workspace recording sidecar binary not found/);
    writeWorkspaceBinary(repoRoot, 'win32', '');
    assert.throws(() => stageRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /empty or not a file/);
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32' }), /not staged/);
    assert.throws(() => verifyStagedRecordingEngine({ repoRoot, stageDir, platform: 'darwin' }), /No recording sidecar target/);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('ensureStagedRecordingEngine reuses staged output, stages from workspace and honors requireBinary', () => {
  const temp = tempDir('gegenschlag-recording-ensure-');
  try {
    const repoRoot = createRepo(path.join(temp, 'repo'));
    const stageDir = path.join(repoRoot, 'build', 'recording-engine');
    assert.throws(
      () => ensureStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32', requireBinary: true }),
      /required for packaging/
    );
    assert.equal(ensureStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32', requireBinary: false }), null);
    writeWorkspaceBinary(repoRoot, 'win32', 'fake sidecar');
    const staged = ensureStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32', requireBinary: true });
    assert.equal(staged.version, PIN.pin.version);
    const reused = ensureStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32', requireBinary: true });
    assert.equal(reused.path, path.join(stageDir, 'fraglight-engine.exe'));
    assert.equal(reused.sha256, staged.sha256);
    fs.rmSync(path.join(stageDir, 'manifest.json'));
    const restaged = ensureStagedRecordingEngine({ repoRoot, stageDir, platform: 'win32', requireBinary: true });
    assert.equal(restaged.version, PIN.pin.version);
    assert(fs.existsSync(path.join(stageDir, 'manifest.json')));
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('packaging config keeps Windows recording assets on Windows only and keeps Linux replay/economy', () => {
  const pkg = require('../package.json');
  assert(JSON.stringify(pkg.build.files).includes('resources/runtime-dependencies/**'), 'app files carry the runtime manifest');
  assert(JSON.stringify(pkg.build.files).includes('licenses/**'), 'app files carry license texts');
  for (const platform of ['win', 'linux']) {
    const entries = pkg.build[platform].extraResources;
    assert.equal(
      entries.some(item => item.from === 'build/ffmpeg'),
      false,
      `${platform} does not bundle FFmpeg`
    );
    assert.equal(
      entries.some(item => item.from === 'build/hlae'),
      false,
      `${platform} does not bundle HLAE`
    );
    assert.equal(
      entries.some(item => item.from === 'build/recording-helper' && item.filter?.includes('pov/**')),
      false
    );
  }
  assert.deepEqual(
    pkg.build.win.extraResources,
    [
      {
        from: 'target/release',
        to: 'replay',
        filter: ['dust-replay.exe']
      },
      {
        from: 'build/recording-engine',
        to: 'recording-engine',
        filter: ['fraglight-engine.exe', 'manifest.json', 'LICENSE']
      },
      {
        from: 'build/recording-helper',
        to: 'recording-helper',
        filter: ['node.exe', 'scripts/**', 'LICENSE*', 'manifest.json']
      },
      {
        from: 'build/recording-helper/node_modules',
        to: 'recording-helper/node_modules'
      },
      {
        from: 'build/gegenschlag-engine',
        to: 'gegenschlag-engine',
        filter: ['gegenschlag-engine.exe', 'LICENSE', 'NOTICE']
      }
    ],
    'Windows keeps recording sidecar/helper (including separate node_modules copy), engine and replay'
  );
  assert.deepEqual(
    pkg.build.linux.extraResources,
    [
      {
        from: 'target/release',
        to: 'replay',
        filter: ['dust-replay']
      },
      {
        from: 'build/gegenschlag-engine',
        to: 'gegenschlag-engine',
        filter: ['gegenschlag-engine', 'LICENSE', 'NOTICE']
      }
    ],
    'Linux ships only replay and economy engine; Windows-only recording assets and helper stay out'
  );

  const temp = tempDir('gegenschlag-engine-resources-');
  try {
    const resourcesPath = path.join(temp, 'resources');
    const packagedDir = path.join(resourcesPath, 'recording-engine');
    fs.mkdirSync(packagedDir, { recursive: true });
    const emptyRepo = path.join(temp, 'empty-repo');
    fs.mkdirSync(emptyRepo, { recursive: true });
    fs.writeFileSync(path.join(packagedDir, 'fraglight-engine.exe'), 'win binary');
    assert.equal(
      resolveEnginePath({ settings: {}, env: {}, resourcesPath, repoRoot: emptyRepo, platform: 'win32' }),
      path.join(packagedDir, 'fraglight-engine.exe')
    );
    fs.writeFileSync(path.join(packagedDir, 'fraglight-engine'), 'linux binary');
    assert.equal(
      resolveEnginePath({ settings: {}, env: {}, resourcesPath, repoRoot: emptyRepo, platform: 'linux' }),
      path.join(packagedDir, 'fraglight-engine')
    );
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }

  const dist = fs.readFileSync(path.join(root, 'scripts', 'dist.js'), 'utf8');
  assert.match(dist, /ensureStagedRecordingEngine/);
  assert.match(dist, /ensureStagedRecordingHelper/);
  assert(dist.indexOf('stageWindowsRecordingAssets') < dist.indexOf('builder.build'));
  assert(dist.indexOf('stageGegenschlagEngine') < dist.indexOf('builder.build'));
  assert.doesNotMatch(dist, /mkdirSync\(path\.join\(root, 'build', 'recording-(?:engine|helper)'/);
  assert.match(fs.readFileSync(path.join(root, '.gitignore'), 'utf8'), /build\/recording-engine\//);
});

test('dist stages Windows recording assets only on win32 and leaves Linux packaging without them', async () => {
  const { stageWindowsRecordingAssets } = require('../scripts/dist');
  const events = [];
  const linuxResult = await stageWindowsRecordingAssets({
    platform: 'linux',
    stageEngine: () => {
      events.push('engine');
      throw new Error('recording engine must not be staged for Linux');
    },
    stageHelper: () => {
      events.push('helper');
      throw new Error('recording helper must not be staged for Linux');
    },
    log: message => events.push(message)
  });
  assert.equal(linuxResult, null);
  assert.deepEqual(events, []);

  const engine = {
    path: '/tmp/build/recording-engine/fraglight-engine.exe',
    stageDir: '/tmp/build/recording-helper',
    version: '0.28.0',
    sha256: 'a'.repeat(64)
  };
  const helper = {
    stageDir: '/tmp/build/recording-helper',
    node: { version: '26.15.1', sha256: 'b'.repeat(64) }
  };
  const calls = [];
  const logs = [];
  const winResult = await stageWindowsRecordingAssets({
    platform: 'win32',
    stageEngine: options => {
      calls.push(['engine', options]);
      return engine;
    },
    stageHelper: async options => {
      calls.push(['helper', options]);
      return helper;
    },
    log: message => logs.push(message)
  });
  assert.deepEqual(winResult, { engine, helper });
  assert.deepEqual(calls, [
    ['engine', { platform: 'win32', requireBinary: true }],
    ['helper', { platform: 'win32', requireHelper: true }]
  ]);
  assert.ok(logs.some(line => /recording-engine: .*version 0\.28\.0/.test(line)));
  assert.ok(logs.some(line => /recording-helper: .*node 26\.15\.1/.test(line)));
});
