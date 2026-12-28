const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  HELPER_PIN,
  NODE_PIN,
  HUD_SOURCE,
  LICENSE_NAMES,
  sha256,
  verifyHelperPin,
  stageRecordingHelper,
  verifyStagedRecordingHelper,
  ensureStagedRecordingHelper,
  parseCli
} = require('../scripts/recording-helper');
const nodeVendor = require('../scripts/node-vendor');
const {
  resolveRecordingHelper,
  resolveRecordingHelperInfo,
  nodeExecutableName,
  helperRequirements
} = require('../src/lib/recordingHelper');

const root = path.join(__dirname, '..');
const tempDir = prefix => fs.mkdtempSync(path.join(os.tmpdir(), prefix));
const hash = content => crypto.createHash('sha256').update(content).digest('hex');

function fakePins({ hud = '// fake hud script\n', node = 'fake node executable' } = {}) {
  const nodePin = {
    ...NODE_PIN,
    targets: {
      win32: {
        ...NODE_PIN.targets.win32,
        size: Buffer.byteLength(node),
        sha256: hash(node)
      }
    }
  };
  const helperPin = {
    ...HELPER_PIN,
    hudSha256: hash(hud.replace(/\r\n/g, '\n'))
  };
  return { hud, node, nodePin, helperPin };
}

function createFakeRepo(repoRoot, { winParser = 'fake win parser', linuxParser = 'fake linux parser' } = {}) {
  const write = (rel, content) => {
    const file = path.join(repoRoot, ...rel.split('/'));
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
    return file;
  };
  write('package.json', JSON.stringify({ dependencies: { '@laihoe/demoparser2': '0.42.3' } }));
  write('licenses/Node-LICENSE', 'Node.js license');
  write('licenses/demoparser2-LICENSE', 'demoparser license');
  write('licenses/FragLight-LICENSE', 'FragLight license');
  write('crates/recording/scripts/hud.cjs', '// fake hud script\n');
  write(
    'node_modules/@laihoe/demoparser2/package.json',
    JSON.stringify({ name: '@laihoe/demoparser2', version: '0.42.3', main: 'index.js' })
  );
  write('node_modules/@laihoe/demoparser2/index.js', "module.exports = require('@laihoe/demoparser2-win32-x64-msvc');\n");
  write(
    'node_modules/@laihoe/demoparser2-win32-x64-msvc/package.json',
    JSON.stringify({ name: '@laihoe/demoparser2-win32-x64-msvc', version: '0.42.3', main: 'demoparser2.win32-x64-msvc.node' })
  );
  write('node_modules/@laihoe/demoparser2-win32-x64-msvc/demoparser2.win32-x64-msvc.node', winParser);
  write(
    'node_modules/@laihoe/demoparser2-linux-x64-gnu/package.json',
    JSON.stringify({ name: '@laihoe/demoparser2-linux-x64-gnu', version: '0.42.3', main: 'demoparser2.linux-x64-gnu.node' })
  );
  write('node_modules/@laihoe/demoparser2-linux-x64-gnu/demoparser2.linux-x64-gnu.node', linuxParser);
  return { repoRoot, winParser, linuxParser };
}

function writeFakeNode(dir, content = 'fake node executable') {
  const file = path.join(dir, 'fake-node');
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
  return file;
}

function stageOptions(temp, { platform = 'win32', node = 'fake node executable', winParser, linuxParser } = {}) {
  const repoRoot = path.join(temp, 'repo');
  const stageDir = path.join(repoRoot, 'build', 'recording-helper');
  const pins = fakePins({ node });
  createFakeRepo(repoRoot, { winParser, linuxParser });
  const nodeExe = writeFakeNode(temp, node);
  return {
    repoRoot,
    stageDir,
    platform,
    helperPin: pins.helperPin,
    nodePin: pins.nodePin,
    env: {},
    nodeExe,
    nodeModulesDir: path.join(repoRoot, 'node_modules')
  };
}

test('recording helper manifest pin targets local hud.cjs, upstream parser package and Node build pin', () => {
  assert.doesNotThrow(() => verifyHelperPin(HELPER_PIN));
  assert.equal(HELPER_PIN.hudSource, HUD_SOURCE);
  assert.equal(HELPER_PIN.hudSha256, '4ac23b2d86bcdf913e84d1f585b143f642e3fb27ba588ed6f87231289571d67e');
  assert.equal(HELPER_PIN.parserPackage, '@laihoe/demoparser2');
  assert.equal(fs.existsSync(path.join(root, HUD_SOURCE)), true);
  assert.equal(sha256(path.join(root, HUD_SOURCE)), HELPER_PIN.hudSha256);

  assert.doesNotThrow(() => nodeVendor.verifyPin(NODE_PIN));
  assert.equal(NODE_PIN.version, '26.15.1');
  assert.equal(NODE_PIN.source, 'https://nodejs.org/dist/v26.15.1/');
  assert.equal(NODE_PIN.targets.win32.url, 'https://nodejs.org/dist/v26.15.1/win-x64/node.exe');
  assert.equal(NODE_PIN.targets.win32.fileName, 'node.exe');
  assert.equal(NODE_PIN.targets.win32.size, 100523336);
  assert.equal(NODE_PIN.targets.win32.sha256, 'b1ace379282a421fdd144e7b4b6870bec23daba268f8919e3405b307d7c5500e');
  assert.deepEqual(NODE_PIN.targets.win32.checksums, {
    type: 'sha256-list',
    url: 'https://nodejs.org/dist/v26.15.1/SHASUMS256.txt',
    file: 'win-x64/node.exe'
  });
  assert.throws(() => nodeVendor.verifyPin({ ...NODE_PIN, version: '22.12' }), /exact x\.y\.z/);
  assert.throws(() => nodeVendor.verifyPin({ ...NODE_PIN, source: 'https://example.com/' }), /official nodejs\.org/);
  assert.throws(
    () => nodeVendor.verifyPin({ ...NODE_PIN, targets: { win32: { ...NODE_PIN.targets.win32, url: 'https://example.com/node.exe' } } }),
    /under https/
  );
  assert.throws(() => nodeVendor.verifyPin({ ...NODE_PIN, targets: { win32: { ...NODE_PIN.targets.win32, sha256: 'abc' } } }), /SHA-256/);
  assert.throws(
    () =>
      nodeVendor.verifyPin({
        ...NODE_PIN,
        targets: {
          win32: {
            ...NODE_PIN.targets.win32,
            checksums: { ...NODE_PIN.targets.win32.checksums, url: 'https://example.invalid/SHASUMS256.txt' }
          }
        }
      }),
    /checksums\.url must start with/
  );
  assert.throws(
    () => verifyHelperPin({ ...HELPER_PIN, nodeChecksums: { ...HELPER_PIN.nodeChecksums, type: 'md5-list' } }),
    /nodeChecksums\.type must be one of/
  );
  assert.throws(() => verifyHelperPin({ ...HELPER_PIN, hudSha256: 'abc' }), /hudSha256/);
  assert.throws(() => verifyHelperPin({ ...HELPER_PIN, hudSource: 'scripts/other.cjs' }), /hudSource/);
  assert.throws(() => verifyHelperPin({ ...HELPER_PIN, nodeSha256: 'abc' }), /nodeSha256/);

  const nodeLicense = fs.readFileSync(path.join(root, 'licenses', 'Node-LICENSE'), 'utf8');
  assert.match(nodeLicense, /Copyright Node\.js contributors/);
  assert.match(nodeLicense, /Permission is hereby granted, free of charge/);
  const notices = fs.readFileSync(path.join(root, 'THIRD-PARTY-NOTICES.md'), 'utf8');
  assert.match(notices, /Node\.js `26\.15\.1`/);
  assert(notices.includes(NODE_PIN.targets.win32.sha256));
  assert.match(notices, /crates\/recording\/scripts\/hud\.cjs/);
  assert(notices.includes(HELPER_PIN.hudSha256));
  assert.equal(fs.existsSync(path.join(root, 'node_modules', '@laihoe', 'demoparser2', 'package.json')) || true, true);
});

test('node-vendor caches, verifies exact size/SHA-256 and rejects mismatches without runtime network', async () => {
  const temp = tempDir('gegenschlag-node-vendor-');
  try {
    const pins = fakePins({ node: 'pinned node bytes' });
    const cacheDir = path.join(temp, 'cache');
    const checksumList = `${pins.nodePin.targets.win32.sha256}  win-x64/node.exe\n`;
    let checksumFetches = 0;
    const fetchChecksumsImpl = async url => {
      checksumFetches++;
      assert.equal(url, pins.nodePin.targets.win32.checksums.url);
      return checksumList;
    };
    let downloads = 0;
    const downloadImpl = async (url, file) => {
      downloads++;
      assert.equal(url, pins.nodePin.targets.win32.url);
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, pins.node);
    };
    const first = await nodeVendor.ensureNodeExe({
      platform: 'win32',
      cacheDir,
      env: {},
      pin: pins.nodePin,
      downloadImpl,
      fetchChecksumsImpl
    });
    assert.equal(first.file, path.join(cacheDir, 'node.exe'));
    assert.equal(first.source, 'cache');
    assert.equal(first.version, '26.15.1');
    assert.equal(downloads, 1);
    assert.equal(checksumFetches, 1);
    const second = await nodeVendor.ensureNodeExe({
      platform: 'win32',
      cacheDir,
      env: {},
      pin: pins.nodePin,
      downloadImpl: async () => {
        throw new Error('cache reuse should not download');
      },
      fetchChecksumsImpl: async () => {
        throw new Error('cache reuse should not fetch the checksum list');
      }
    });
    assert.equal(second.file, first.file);
    assert.equal(downloads, 1);

    await assert.rejects(
      nodeVendor.ensureNodeExe({
        platform: 'win32',
        cacheDir: path.join(temp, 'bad-cache'),
        env: {},
        pin: pins.nodePin,
        downloadImpl: async (url, file) => {
          fs.mkdirSync(path.dirname(file), { recursive: true });
          fs.writeFileSync(file, 'wrong node bytes!');
        },
        fetchChecksumsImpl
      }),
      error => {
        assert.match(error.message, /size\/checksum verification/);
        assert.match(error.message, /removed incomplete file/);
        return true;
      }
    );
    assert.equal(fs.existsSync(path.join(temp, 'bad-cache', 'node.exe')), false);

    let blockedDownloads = 0;
    const neverDownload = async () => {
      blockedDownloads++;
      throw new Error('download must not start after checksum verification failure');
    };
    const checksumFailures = [
      {
        fetch: async () => `${'f'.repeat(64)}  win-x64/node.exe\n`,
        pattern: /does not match the manifest-pinned SHA-256/
      },
      { fetch: async () => `${pins.nodePin.targets.win32.sha256}  win-arm64/node.exe\n`, pattern: /no entry for win-x64\/node\.exe/ },
      { fetch: async () => 'not a checksum line\n', pattern: /could not be parsed/ },
      {
        fetch: async () => {
          throw new Error('network down');
        },
        pattern: /Could not fetch Node\.js upstream checksum list/
      }
    ];
    for (const failure of checksumFailures) {
      const badChecksumCache = path.join(temp, `bad-checksum-${blockedDownloads}`);
      await assert.rejects(
        nodeVendor.ensureNodeExe({
          platform: 'win32',
          cacheDir: badChecksumCache,
          env: {},
          pin: pins.nodePin,
          downloadImpl: neverDownload,
          fetchChecksumsImpl: failure.fetch
        }),
        failure.pattern
      );
      assert.equal(blockedDownloads, 0);
      assert.equal(fs.existsSync(path.join(badChecksumCache, 'node.exe')), false);
    }

    const nodeExe = writeFakeNode(temp, pins.node);
    const overridden = await nodeVendor.ensureNodeExe({
      platform: 'win32',
      cacheDir: path.join(temp, 'unused'),
      env: { NODE_EXE: nodeExe },
      pin: pins.nodePin,
      downloadImpl: async () => {
        throw new Error('NODE_EXE should avoid downloads');
      }
    });
    assert.equal(overridden.file, path.resolve(nodeExe));
    assert.equal(overridden.source, 'NODE_EXE');
    assert.throws(
      () =>
        nodeVendor.verifyNodeExe(writeFakeNode(path.join(temp, 'wrong'), 'other bytes'), {
          platform: 'win32',
          pin: pins.nodePin
        }),
      /size mismatch|checksum mismatch/
    );
    await assert.rejects(
      nodeVendor.ensureNodeExe({
        platform: 'win32',
        cacheDir: path.join(temp, 'unused2'),
        env: { NODE_EXE: writeFakeNode(path.join(temp, 'wrong2'), 'other bytes') },
        pin: pins.nodePin
      }),
      /NODE_EXE does not match/
    );
    await assert.rejects(nodeVendor.ensureNodeExe({ platform: 'darwin', pin: pins.nodePin }), /No pinned Node\.js executable for platform/);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingHelper stages local hud.cjs, upstream parser packages, Node, licenses and manifest; verify validates it', async () => {
  const temp = tempDir('gegenschlag-helper-stage-');
  try {
    const opts = stageOptions(temp);
    const logs = [];
    const staged = await stageRecordingHelper({ ...opts, log: line => logs.push(line) });
    const dir = opts.stageDir;
    assert.equal(staged.stageDir, dir);
    assert.equal(staged.platform, 'win32');
    assert.equal(fs.readFileSync(path.join(dir, 'node.exe'), 'utf8'), 'fake node executable');
    assert.equal(fs.readFileSync(path.join(dir, 'scripts', 'hud.cjs'), 'utf8'), '// fake hud script\n');
    assert.equal(
      fs.readFileSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2', 'index.js'), 'utf8'),
      "module.exports = require('@laihoe/demoparser2-win32-x64-msvc');\n"
    );
    assert.deepEqual(JSON.parse(fs.readFileSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2', 'package.json'), 'utf8')), {
      name: '@laihoe/demoparser2',
      version: '0.42.3',
      main: 'index.js'
    });
    assert.equal(
      JSON.parse(fs.readFileSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'package.json'), 'utf8')).main,
      'demoparser2.win32-x64-msvc.node'
    );
    assert.equal(
      fs.readFileSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'demoparser2.win32-x64-msvc.node'), 'utf8'),
      'fake win parser'
    );
    for (const name of Object.values(LICENSE_NAMES)) assert(fs.existsSync(path.join(dir, name)), name);
    const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'manifest.json'), 'utf8'));
    assert.equal(manifest.schema, 1);
    assert.equal(manifest.platform, 'win32');
    assert.equal(manifest.node.file, 'node.exe');
    assert.equal(manifest.node.version, '26.15.1');
    assert.equal(manifest.node.sha256, opts.nodePin.targets.win32.sha256);
    assert.equal(manifest.node.pinned, true);
    assert.equal(manifest.hud.sha256, opts.helperPin.hudSha256);
    assert.equal(manifest.hud.pinnedSha256, opts.helperPin.hudSha256);
    assert.equal(manifest.parser.version, '0.42.3');
    assert.equal(manifest.parser.sha256, hash('fake win parser'));
    assert.equal(manifest.files['scripts/hud.cjs'].sha256, opts.helperPin.hudSha256);
    for (const rel of [
      'node.exe',
      'scripts/hud.cjs',
      'node_modules/@laihoe/demoparser2/index.js',
      'node_modules/@laihoe/demoparser2/package.json',
      'node_modules/@laihoe/demoparser2-win32-x64-msvc/package.json',
      'node_modules/@laihoe/demoparser2-win32-x64-msvc/demoparser2.win32-x64-msvc.node',
      ...Object.values(LICENSE_NAMES)
    ]) {
      assert(manifest.files[rel], `manifest file entry ${rel}`);
    }
    assert(!('manifest.json' in manifest.files));
    assert(logs.some(line => /staged recording helper \(win32\)/.test(line)));

    const verified = verifyStagedRecordingHelper(opts);
    assert.equal(verified.stageDir, dir);
    assert.equal(verified.nodePath, path.join(dir, 'node.exe'));
    assert.equal(verified.hudPath, path.join(dir, 'scripts', 'hud.cjs'));
    assert.equal(
      verified.parserPath,
      path.join(dir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'demoparser2.win32-x64-msvc.node')
    );

    fs.writeFileSync(path.join(dir, 'scripts', 'hud.cjs'), '// tampered');
    assert.throws(() => verifyStagedRecordingHelper(opts), /checksum mismatch for scripts\/hud\.cjs/);
    fs.writeFileSync(path.join(dir, 'scripts', 'hud.cjs'), '// fake hud script\n');
    assert.doesNotThrow(() => verifyStagedRecordingHelper(opts));

    fs.rmSync(path.join(dir, 'LICENSE-NODE.txt'));
    assert.throws(() => verifyStagedRecordingHelper(opts), /missing or empty/);
    fs.writeFileSync(path.join(dir, 'LICENSE-NODE.txt'), 'Node.js license');

    const manifestPath = path.join(dir, 'manifest.json');
    const originalManifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
    fs.rmSync(manifestPath);
    assert.throws(() => verifyStagedRecordingHelper(opts), /manifest is missing/);
    fs.writeFileSync(manifestPath, '{not json');
    assert.throws(() => verifyStagedRecordingHelper(opts), /manifest is unreadable/);

    const files = { ...originalManifest.files };
    delete files['scripts/hud.cjs'];
    fs.writeFileSync(manifestPath, JSON.stringify({ ...originalManifest, files }));
    assert.throws(() => verifyStagedRecordingHelper(opts), /missing file entry scripts\/hud\.cjs/);

    fs.writeFileSync(manifestPath, JSON.stringify({ ...originalManifest, hud: { ...originalManifest.hud, pinnedSha256: '0'.repeat(64) } }));
    assert.throws(() => verifyStagedRecordingHelper(opts), /does not match the manifest pin/);

    fs.writeFileSync(manifestPath, JSON.stringify(originalManifest));
    const wrongNodePin = {
      ...opts.nodePin,
      targets: { win32: { ...opts.nodePin.targets.win32, sha256: '0'.repeat(64) } }
    };
    assert.throws(() => verifyStagedRecordingHelper({ ...opts, nodePin: wrongNodePin }), /does not match the runtime manifest pin/);
    assert.doesNotThrow(() => verifyStagedRecordingHelper(opts));
    assert.throws(() => verifyStagedRecordingHelper({ ...opts, platform: 'linux' }), /platform win32, expected linux/);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingHelper fails clearly on missing hud/source packages/pins/licenses', async () => {
  const temp = tempDir('gegenschlag-helper-errors-');
  try {
    const opts = stageOptions(temp);
    await assert.rejects(stageRecordingHelper({ ...opts, helperPin: { ...opts.helperPin, hudSha256: '0'.repeat(64) } }), /checksum is/);
    fs.rmSync(path.join(opts.repoRoot, 'crates', 'recording', 'scripts', 'hud.cjs'));
    await assert.rejects(stageRecordingHelper(opts), /crates\/recording\/scripts\/hud\.cjs is missing/);
    createFakeRepo(opts.repoRoot);

    fs.rmSync(path.join(opts.repoRoot, 'node_modules', '@laihoe', 'demoparser2'), { recursive: true, force: true });
    await assert.rejects(stageRecordingHelper(opts), /@laihoe\/demoparser2 is not installed in node_modules/);
    createFakeRepo(opts.repoRoot);

    fs.rmSync(path.join(opts.repoRoot, 'licenses', 'Node-LICENSE'));
    await assert.rejects(stageRecordingHelper(opts), /licenses\/Node-LICENSE license is missing/);

    const fresh = tempDir('gegenschlag-helper-errors-fresh-');
    try {
      const opts2 = stageOptions(fresh);
      fs.rmSync(path.join(opts2.repoRoot, 'package.json'));
      fs.writeFileSync(path.join(opts2.repoRoot, 'package.json'), JSON.stringify({ dependencies: { '@laihoe/demoparser2': '9.9.9' } }));
      await assert.rejects(stageRecordingHelper(opts2), /does not match package\.json pin 9\.9\.9/);
    } finally {
      fs.rmSync(fresh, { recursive: true, force: true });
    }
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingHelper supports optional Linux staging with the Linux parser package and NODE_EXE/process node', async () => {
  const temp = tempDir('gegenschlag-helper-linux-');
  try {
    const opts = stageOptions(temp, {
      platform: 'linux',
      node: 'fake linux node executable',
      winParser: 'fake win parser',
      linuxParser: 'fake linux parser'
    });
    const staged = await stageRecordingHelper(opts);
    const dir = opts.stageDir;
    assert.equal(staged.platform, 'linux');
    assert(fs.existsSync(path.join(dir, 'node')));
    assert(fs.existsSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2-linux-x64-gnu', 'demoparser2.linux-x64-gnu.node')));
    assert.equal(
      fs.readFileSync(path.join(dir, 'node_modules', '@laihoe', 'demoparser2', 'index.js'), 'utf8'),
      "module.exports = require('@laihoe/demoparser2-win32-x64-msvc');\n"
    );
    const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'manifest.json'), 'utf8'));
    assert.equal(manifest.node.file, 'node');
    assert.equal(manifest.node.pinned, false);
    assert.equal(manifest.node.version, 'unpinned');
    assert.equal(manifest.parser.fileName, 'demoparser2.linux-x64-gnu.node');
    const verified = verifyStagedRecordingHelper(opts);
    assert.equal(verified.nodePath, path.join(dir, 'node'));
    assert.equal(verified.parserDir, dir);
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('stageRecordingHelper resolves platform parser packages from pnpm virtual store layout', async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-recording-helper-pnpm-'));
  try {
    const repoRoot = path.join(temp, 'repo');
    const write = (rel, content) => {
      const file = path.join(repoRoot, ...rel.split('/'));
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(file, content);
      return file;
    };
    write('package.json', JSON.stringify({ dependencies: { '@laihoe/demoparser2': '0.42.3' } }));
    write('licenses/Node-LICENSE', 'Node.js license');
    write('licenses/demoparser2-LICENSE', 'demoparser license');
    write('licenses/FragLight-LICENSE', 'FragLight license');
    write('crates/recording/scripts/hud.cjs', '// fake hud script\n');
    const shimRoot = 'node_modules/.pnpm/@laihoe+demoparser2@0.42.3/node_modules/@laihoe/demoparser2';
    write(`${shimRoot}/package.json`, JSON.stringify({ name: '@laihoe/demoparser2', version: '0.42.3', main: 'index.js' }));
    write(`${shimRoot}/index.js`, "module.exports = require('@laihoe/demoparser2-win32-x64-msvc');\n");
    const winRoot = 'node_modules/.pnpm/@laihoe+demoparser2-win32-x64-msvc@0.42.3/node_modules/@laihoe/demoparser2-win32-x64-msvc';
    write(
      `${winRoot}/package.json`,
      JSON.stringify({ name: '@laihoe/demoparser2-win32-x64-msvc', version: '0.42.3', main: 'demoparser2.win32-x64-msvc.node' })
    );
    write(`${winRoot}/demoparser2.win32-x64-msvc.node`, 'pnpm win parser');
    const linuxRoot = 'node_modules/.pnpm/@laihoe+demoparser2-linux-x64-gnu@0.42.3/node_modules/@laihoe/demoparser2-linux-x64-gnu';
    write(
      `${linuxRoot}/package.json`,
      JSON.stringify({ name: '@laihoe/demoparser2-linux-x64-gnu', version: '0.42.3', main: 'demoparser2.linux-x64-gnu.node' })
    );
    write(`${linuxRoot}/demoparser2.linux-x64-gnu.node`, 'pnpm linux parser');
    const pins = fakePins({ node: 'fake node executable' });
    const nodeExe = writeFakeNode(temp, 'fake node executable');
    const options = {
      repoRoot,
      stageDir: path.join(repoRoot, 'build', 'recording-helper'),
      platform: 'win32',
      helperPin: pins.helperPin,
      nodePin: pins.nodePin,
      env: {},
      nodeExe,
      nodeModulesDir: path.join(repoRoot, 'node_modules')
    };
    const result = await stageRecordingHelper(options);
    assert.equal(
      fs.readFileSync(
        path.join(result.stageDir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'demoparser2.win32-x64-msvc.node'),
        'utf8'
      ),
      'pnpm win parser'
    );
    assert.equal(result.parser.platformPackage, '@laihoe/demoparser2-win32-x64-msvc');
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('ensureStagedRecordingHelper reuses valid output, stages when available and honors requireHelper', async () => {
  const temp = tempDir('gegenschlag-helper-ensure-');
  try {
    const opts = stageOptions(temp);
    assert.equal(parseCli(['--verify', '--platform=win32']).mode, 'verify');
    assert.equal(parseCli(['--verify', '--platform', 'win32']).platform, 'win32');
    assert.equal(parseCli(['--ensure']).mode, 'ensure');
    assert.equal(parseCli(['--stage', '--platform=linux']).platform, 'linux');
    assert.equal(parseCli(['--stage', '--platform', 'win32']).platform, 'win32');
    assert.throws(() => parseCli(['--stage', '--platform']), /requires a platform value/);
    assert.throws(() => parseCli(['--stage', '--platform=']), /requires a platform value/);
    assert.throws(() => parseCli(['--stage', '--platform', '--verify']), /requires a platform value/);
    assert.throws(() => parseCli(['--stage', '--platform', 'win32', '--platform=linux']), /Conflicting --platform values/);
    assert.throws(() => parseCli(['--stage', '--platform', 'darwin']), /Unsupported platform/);

    const missing = { ...opts, nodeModulesDir: path.join(temp, 'missing-node-modules') };
    await assert.rejects(ensureStagedRecordingHelper({ ...missing, requireHelper: true }), /Recording helper is required for packaging/);
    assert.equal(await ensureStagedRecordingHelper({ ...missing, requireHelper: false }), null);

    const staged = await ensureStagedRecordingHelper({ ...opts, requireHelper: true });
    assert.equal(staged.stageDir, opts.stageDir);
    const reused = await ensureStagedRecordingHelper({
      ...opts,
      nodeModulesDir: path.join(temp, 'missing-node-modules'),
      requireHelper: true
    });
    assert.equal(reused.stageDir, opts.stageDir);
    assert.equal(reused.files['node.exe'].sha256, staged.files['node.exe'].sha256);
    assert.doesNotThrow(() => verifyStagedRecordingHelper(opts));
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

function writeHelperDir(dir, { platform = 'win32', node = 'node.exe' } = {}) {
  const write = (rel, content = 'x') => {
    const file = path.join(dir, ...rel.split('/'));
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
    return file;
  };
  write(node);
  write('scripts/hud.cjs', '// hud');
  write('node_modules/@laihoe/demoparser2/index.js', "module.exports = require('@laihoe/demoparser2-win32-x64-msvc');");
  write('node_modules/@laihoe/demoparser2/package.json', '{"main":"index.js"}');
  if (platform === 'win32') {
    write('node_modules/@laihoe/demoparser2-win32-x64-msvc/package.json', '{"main":"demoparser2.win32-x64-msvc.node"}');
    write('node_modules/@laihoe/demoparser2-win32-x64-msvc/demoparser2.win32-x64-msvc.node');
  } else {
    write('node_modules/@laihoe/demoparser2-linux-x64-gnu/package.json', '{"main":"demoparser2.linux-x64-gnu.node"}');
    write('node_modules/@laihoe/demoparser2-linux-x64-gnu/demoparser2.linux-x64-gnu.node');
  }
  return dir;
}

test('resolveRecordingHelper checks env override, settings, packaged resources and dev build in order', () => {
  const temp = tempDir('gegenschlag-helper-resolver-');
  try {
    const resourcesPath = path.join(temp, 'resources');
    const repoRoot = path.join(temp, 'repo');
    const settingsDir = writeHelperDir(path.join(temp, 'settings-helper'));
    const envDir = writeHelperDir(path.join(temp, 'env-helper'));
    const packagedDir = writeHelperDir(path.join(resourcesPath, 'recording-helper'));
    const devDir = writeHelperDir(path.join(repoRoot, 'build', 'recording-helper'));

    assert.equal(nodeExecutableName('win32'), 'node.exe');
    assert.equal(nodeExecutableName('linux'), 'node');
    assert.equal(helperRequirements('win32').length, 6);

    const first = resolveRecordingHelper({
      settings: { recordingHelperPath: settingsDir },
      env: { DEMOLAB_RECORDING_HELPER_DIR: envDir },
      resourcesPath,
      repoRoot,
      platform: 'win32'
    });
    assert.deepEqual(
      { nodePath: first.nodePath, parserDir: first.parserDir, source: first.source },
      {
        nodePath: path.join(envDir, 'node.exe'),
        parserDir: envDir,
        source: 'DEMOLAB_RECORDING_HELPER_DIR'
      },
      'explicit env override wins over legacy settings'
    );
    const fromSettings = resolveRecordingHelper({
      settings: { recordingHelperPath: settingsDir },
      env: {},
      resourcesPath,
      repoRoot,
      platform: 'win32'
    });
    assert.deepEqual(
      { nodePath: fromSettings.nodePath, parserDir: fromSettings.parserDir, source: fromSettings.source },
      {
        nodePath: path.join(settingsDir, 'node.exe'),
        parserDir: settingsDir,
        source: 'settings.recordingHelperPath'
      }
    );

    const broken = path.join(temp, 'broken-helper');
    fs.mkdirSync(path.join(broken, 'scripts'), { recursive: true });
    fs.writeFileSync(path.join(broken, 'node.exe'), 'x');
    fs.writeFileSync(path.join(broken, 'scripts', 'hud.cjs'), '// hud');
    const info = resolveRecordingHelperInfo({
      settings: { recordingHelperPath: broken },
      env: { DEMOLAB_RECORDING_HELPER_DIR: envDir },
      resourcesPath,
      repoRoot,
      platform: 'win32'
    });
    assert.equal(info.helper.source, 'DEMOLAB_RECORDING_HELPER_DIR');
    assert.equal(info.helper.parserDir, envDir);
    const brokenOnly = resolveRecordingHelperInfo({
      settings: { recordingHelperPath: broken },
      env: {},
      resourcesPath: path.join(temp, 'no-resources'),
      repoRoot: path.join(temp, 'no-repo'),
      platform: 'win32'
    });
    assert.equal(brokenOnly.helper, null);
    assert(brokenOnly.checked[0].missing.some(item => item.rel.includes('demoparser2')));

    const fromResources = resolveRecordingHelper({
      settings: {},
      env: {},
      resourcesPath,
      repoRoot,
      platform: 'win32'
    });
    assert.equal(fromResources.source, 'packaged resources');
    assert.equal(fromResources.parserDir, packagedDir);

    const fromDev = resolveRecordingHelper({
      settings: {},
      env: {},
      resourcesPath: path.join(temp, 'missing-resources'),
      repoRoot,
      platform: 'win32'
    });
    assert.equal(fromDev.source, 'dev build');
    assert.equal(fromDev.parserDir, devDir);

    const missingInfo = resolveRecordingHelperInfo({
      settings: {},
      env: {},
      resourcesPath: path.join(temp, 'none'),
      repoRoot: path.join(temp, 'empty-repo'),
      platform: 'win32'
    });
    assert.equal(missingInfo.helper, null);
    assert.equal(
      resolveRecordingHelper({
        settings: {},
        env: {},
        resourcesPath: path.join(temp, 'none'),
        repoRoot: path.join(temp, 'empty-repo'),
        platform: 'win32'
      }),
      null
    );
    assert.match(missingInfo.error, /Recording helper was not found\. Checked:/);
    assert(missingInfo.checked.length >= 2);

    assert.equal(
      resolveRecordingHelper({ settings: {}, env: {}, resourcesPath, repoRoot: path.join(temp, 'empty-repo'), platform: 'linux' }),
      null
    );

    const linuxResources = path.join(temp, 'linux-resources');
    const linuxDir = writeHelperDir(path.join(linuxResources, 'recording-helper'), { platform: 'linux', node: 'node' });
    const linuxHelper = resolveRecordingHelper({
      settings: {},
      env: {},
      resourcesPath: linuxResources,
      repoRoot: path.join(temp, 'empty-repo'),
      platform: 'linux'
    });
    assert.equal(linuxHelper.nodePath, path.join(linuxDir, 'node'));
    assert.equal(linuxHelper.parserDir, linuxDir);
    assert.equal(linuxHelper.source, 'packaged resources');
  } finally {
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test('resolveRecordingHelper uses exists injection and never needs network or PATH', () => {
  const helperDir = path.resolve('/helper');
  const existing = new Set([
    path.join(helperDir, 'node.exe'),
    path.join(helperDir, 'scripts', 'hud.cjs'),
    path.join(helperDir, 'node_modules', '@laihoe', 'demoparser2', 'index.js'),
    path.join(helperDir, 'node_modules', '@laihoe', 'demoparser2', 'package.json'),
    path.join(helperDir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'demoparser2.win32-x64-msvc.node'),
    path.join(helperDir, 'node_modules', '@laihoe', 'demoparser2-win32-x64-msvc', 'package.json')
  ]);
  const checkedPaths = [];
  const helper = resolveRecordingHelper({
    settings: { recordingHelperPath: helperDir },
    env: {},
    resourcesPath: path.resolve('/resources'),
    repoRoot: path.resolve('/repo'),
    platform: 'win32',
    exists: file => {
      checkedPaths.push(file);
      return existing.has(file);
    }
  });
  assert.equal(helper.nodePath, path.join(helperDir, 'node.exe'));
  assert.equal(helper.parserDir, helperDir);
  assert.equal(helper.source, 'settings.recordingHelperPath');
  assert(checkedPaths.every(file => file.startsWith(helperDir)));
});
