// Stages the optional recording helper used by the recording sidecar for `hud: "match"` and `keys`:
// the local `crates/recording/scripts/hud.cjs`, the upstream `@laihoe/demoparser2` npm package
// (and its platform package), the pinned official Node.js executable, license notices and a
// SHA-256 manifest. The helper pin data comes from resources/runtime-dependencies/manifest.json;
// the parser package comes from the workspace node_modules install (no vendored binary shim).
//
// Node.exe is resolved through scripts/node-vendor.js (build-time download into gitignored
// build/node/ or verified NODE_EXE); --verify never downloads. Linux staging is optional for local
// tests and uses NODE_EXE/process.execPath.
//
//   node scripts/recording-helper.js --stage
//   node scripts/recording-helper.js --verify
//   node scripts/recording-helper.js --ensure
//   HELPER_NODE_MODULES=/path/to/node_modules node scripts/recording-helper.js --stage --platform win32
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { loadEmbeddedManifest, findDependency } = require('../src/lib/runtimeDependencyManifest');
const { validateChecksumsMetadata } = require('../src/lib/runtimeDependencyVerification');
const nodeVendor = require('./node-vendor');

const MANIFEST_PATH = path.join(__dirname, '..', 'resources', 'runtime-dependencies', 'manifest.json');
const MANIFEST_NAME = 'manifest.json';
const STAGE_DIR_NAME = path.join('build', 'recording-helper');
const HUD_SOURCE = 'crates/recording/scripts/hud.cjs';
const SHIM_PACKAGE = '@laihoe/demoparser2';
const PARSER_TARGETS = {
  win32: { platformPackage: '@laihoe/demoparser2-win32-x64-msvc', fileName: 'demoparser2.win32-x64-msvc.node' },
  linux: { platformPackage: '@laihoe/demoparser2-linux-x64-gnu', fileName: 'demoparser2.linux-x64-gnu.node' }
};
const LICENSE_NAMES = {
  node: 'LICENSE-NODE.txt',
  demoparser: 'LICENSE-DEMOPARSER2.txt',
  fraglight: 'LICENSE-FRAGLIGHT.txt'
};
const LICENSE_SOURCES = {
  node: path.join('licenses', 'Node-LICENSE'),
  demoparser: path.join('licenses', 'demoparser2-LICENSE'),
  fraglight: path.join('licenses', 'FragLight-LICENSE')
};
const SHA256_RE = /^[0-9a-f]{64}$/;
const sha256Buffer = buf => crypto.createHash('sha256').update(buf).digest('hex');
const sha256 = file => sha256Buffer(fs.readFileSync(file));
const toPosix = p => p.split(path.sep).join('/');
const fromRel = (dir, rel) => path.join(dir, ...String(rel).split('/'));

function helperPinFromManifest(manifestPath = MANIFEST_PATH) {
  let manifest;
  try {
    manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  } catch (error) {
    throw new Error(`Cannot read runtime dependency manifest ${manifestPath}: ${error.message}`);
  }
  const dep = Array.isArray(manifest?.dependencies) ? manifest.dependencies.find(entry => entry && entry.id === 'recording-helper') : null;
  if (!dep?.pin) throw new Error('Runtime dependency manifest has no recording-helper pin.');
  return dep;
}

const HELPER_DEP = helperPinFromManifest();
const HELPER_PIN = HELPER_DEP.pin;
const NODE_PIN = nodeVendor.loadNodePin(MANIFEST_PATH);

function verifyHelperPin(pin = HELPER_PIN) {
  const fail = message => {
    throw new Error(`Invalid recording-helper runtime manifest pin: ${message}`);
  };
  if (!pin || typeof pin !== 'object' || Array.isArray(pin)) fail('expected an object');
  if (pin.hudSource !== HUD_SOURCE) fail(`hudSource must be ${HUD_SOURCE}`);
  if (typeof pin.hudSha256 !== 'string' || !SHA256_RE.test(pin.hudSha256)) {
    fail('hudSha256 must be a 64-character lowercase SHA-256');
  }
  if (pin.parserPackage && pin.parserPackage !== SHIM_PACKAGE) fail(`parserPackage must be ${SHIM_PACKAGE}`);
  if (typeof pin.nodeVersion !== 'string' || !/^\d+\.\d+\.\d+$/.test(pin.nodeVersion)) {
    fail('nodeVersion must be an exact x.y.z version');
  }
  if (!SHA256_RE.test(pin.nodeSha256 || '')) fail('nodeSha256 must be a 64-character lowercase SHA-256');
  if (!Number.isInteger(pin.nodeSize) || pin.nodeSize <= 0) fail('nodeSize must be a positive integer');
  if (pin.nodeChecksums !== undefined) {
    const errors = validateChecksumsMetadata(pin.nodeChecksums, {
      label: 'nodeChecksums',
      allowedPrefix: `https://nodejs.org/dist/v${pin.nodeVersion}/`
    });
    if (errors.length) fail(errors.join('; '));
  }
  return pin;
}

function parserTarget(platform = process.platform) {
  const target = PARSER_TARGETS[platform];
  if (!target) {
    throw new Error(`No recording helper parser target for platform "${platform}". Supported: win32, linux.`);
  }
  return {
    packageName: SHIM_PACKAGE,
    platformPackage: target.platformPackage,
    fileName: target.fileName
  };
}

function nodeFileName(platform = process.platform) {
  return platform === 'win32' ? 'node.exe' : 'node';
}

function resolveStageDir({ repoRoot = path.join(__dirname, '..'), stageDir } = {}) {
  return path.resolve(stageDir ? String(stageDir) : path.join(repoRoot, STAGE_DIR_NAME));
}

function resolveNodeModulesDir({ repoRoot = path.join(__dirname, '..'), env = process.env, nodeModulesDir } = {}) {
  const chosen = nodeModulesDir || env?.DEMOLAB_NODE_MODULES || env?.HELPER_NODE_MODULES;
  if (chosen) return path.resolve(String(chosen));
  return path.resolve(repoRoot, 'node_modules');
}

function expectedParserVersion({ repoRoot = path.join(__dirname, '..'), parserPkg = null } = {}) {
  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(repoRoot, 'package.json'), 'utf8'));
    const pinned = pkg?.dependencies?.[SHIM_PACKAGE];
    if (typeof pinned === 'string' && pinned) return pinned;
  } catch {}
  return parserPkg?.version ? String(parserPkg.version) : '';
}

function expectedLayout(platform = process.platform, helperPin = HELPER_PIN) {
  const parser = parserTarget(platform);
  return {
    parser,
    nodeFile: nodeFileName(platform),
    hudFile: 'scripts/hud.cjs',
    shimIndex: `node_modules/${SHIM_PACKAGE}/index.js`,
    shimPackage: `node_modules/${SHIM_PACKAGE}/package.json`,
    parserPackage: `node_modules/${parser.platformPackage}/package.json`,
    parserBinary: `node_modules/${parser.platformPackage}/${parser.fileName}`,
    licenses: { ...LICENSE_NAMES }
  };
}

function listStagedFiles(dir) {
  const out = {};
  const walk = current => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full);
        continue;
      }
      if (!entry.isFile()) continue;
      const rel = toPosix(path.relative(dir, full));
      if (rel === MANIFEST_NAME) continue;
      const stat = fs.statSync(full);
      out[rel] = { size: stat.size, sha256: sha256(full) };
    }
  };
  walk(dir);
  const sorted = {};
  for (const key of Object.keys(out).sort()) sorted[key] = out[key];
  return sorted;
}

function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function requireFile(file, label) {
  if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
    throw new Error(`${label} is missing: ${file}.`);
  }
  if (fs.statSync(file).size === 0) throw new Error(`${label} is empty: ${file}.`);
  return file;
}

function readJsonFile(file, label) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    throw new Error(`${label} is unreadable: ${file} (${error.message}).`);
  }
}

function isDirectory(dir) {
  try {
    return fs.statSync(dir).isDirectory();
  } catch {
    return false;
  }
}

function packageDirCandidates(nodeModulesDir, packageName) {
  const parts = packageName.split('/');
  const direct = path.join(nodeModulesDir, ...parts);
  const candidates = [direct];
  // pnpm keeps transitive optional dependencies (demoparser2's platform N-API package)
  // inside the virtual store instead of hoisting them into root node_modules.
  const virtualStore = path.join(nodeModulesDir, '.pnpm');
  if (isDirectory(virtualStore)) {
    const entries = fs
      .readdirSync(virtualStore, { withFileTypes: true })
      .filter(entry => entry.isDirectory())
      .sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      candidates.push(path.join(virtualStore, entry.name, 'node_modules', ...parts));
    }
  }
  return candidates;
}

function requirePackageDir(nodeModulesDir, packageName, label) {
  const candidates = packageDirCandidates(nodeModulesDir, packageName);
  const dir = candidates.find(isDirectory);
  if (!dir) {
    throw new Error(
      `${label} is not installed in node_modules (${candidates[0]} not found, including pnpm virtual store). Run pnpm install first.`
    );
  }
  return dir;
}

function copyPackageDir(sourceDir, destDir) {
  fs.mkdirSync(path.dirname(destDir), { recursive: true });
  fs.cpSync(sourceDir, destDir, { recursive: true, dereference: true });
}

async function resolveStageNode({ repoRoot, platform, nodePin, env, nodeExe, ensureNode, log }) {
  if (platform === 'win32') {
    if (!nodePin?.targets?.win32) throw new Error('Node.js build pin has no win32 target for the recording helper.');
    const target = nodePin.targets.win32;
    const ensure = typeof ensureNode === 'function' ? ensureNode : nodeVendor.ensureNodeExe;
    const info = await ensure({
      platform: 'win32',
      repoRoot,
      env,
      pin: nodePin,
      nodeExe,
      log
    });
    const file = path.resolve(String(info?.file || ''));
    if (!file || !fs.existsSync(file)) {
      throw new Error(`Node.js executable for the recording helper was not resolved (${target.fileName}).`);
    }
    nodeVendor.verifyNodeExe(file, { platform: 'win32', pin: nodePin });
    return {
      sourcePath: file,
      fileName: target.fileName || 'node.exe',
      version: nodePin.version,
      size: target.size,
      sha256: target.sha256,
      source: info?.source || 'cache',
      pinned: true
    };
  }
  const candidate = nodeExe || (env && env.NODE_EXE) || process.execPath;
  if (!candidate) {
    throw new Error(`No Node.js executable available for optional ${platform} recording helper staging (set NODE_EXE).`);
  }
  const file = path.resolve(String(candidate));
  if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
    throw new Error(`Node.js executable for the recording helper was not found: ${file}.`);
  }
  const stat = fs.statSync(file);
  if (stat.size === 0) throw new Error(`Node.js executable for the recording helper is empty: ${file}.`);
  const isSystemNode = file === path.resolve(process.execPath);
  return {
    sourcePath: file,
    fileName: nodeFileName(platform),
    version: isSystemNode ? process.versions.node : 'unpinned',
    size: stat.size,
    sha256: sha256(file),
    source: nodeExe || (env && env.NODE_EXE) ? 'NODE_EXE' : 'process.execPath',
    pinned: false
  };
}

async function stageRecordingHelper({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  env = process.env,
  platform = process.platform,
  helperPin = HELPER_PIN,
  nodePin = NODE_PIN,
  nodeModulesDir,
  ensureNode,
  nodeExe,
  log = () => {}
} = {}) {
  verifyHelperPin(helperPin);
  const layout = expectedLayout(platform, helperPin);
  if (platform === 'win32') nodeVendor.verifyPin(nodePin);
  const root = path.resolve(repoRoot);

  const hudSource = requireFile(path.join(root, ...helperPin.hudSource.split('/')), helperPin.hudSource);
  // Normalize CRLF so the pinned hash is identical on Windows and Linux checkouts.
  const hudContent = Buffer.from(fs.readFileSync(hudSource, 'utf8').replace(/\r\n/g, '\n'), 'utf8');
  const hudDigest = sha256Buffer(hudContent);
  if (hudDigest !== helperPin.hudSha256) {
    throw new Error(
      `${helperPin.hudSource} checksum is ${hudDigest}, expected runtime manifest hudSha256 ${helperPin.hudSha256}. Update the manifest pin explicitly when changing hud.cjs.`
    );
  }

  const modulesDir = resolveNodeModulesDir({ repoRoot: root, env, nodeModulesDir });
  const parserDir = requirePackageDir(modulesDir, SHIM_PACKAGE, SHIM_PACKAGE);
  const platformParserDir = requirePackageDir(modulesDir, layout.parser.platformPackage, layout.parser.platformPackage);
  const parserPkg = readJsonFile(path.join(parserDir, 'package.json'), `${SHIM_PACKAGE} package.json`);
  const platformParserPkg = readJsonFile(path.join(platformParserDir, 'package.json'), `${layout.parser.platformPackage} package.json`);
  const expectedVersion = expectedParserVersion({ repoRoot: root, parserPkg });
  if (expectedVersion && parserPkg.version && String(parserPkg.version) !== String(expectedVersion)) {
    throw new Error(`Installed ${SHIM_PACKAGE} version ${parserPkg.version} does not match package.json pin ${expectedVersion}.`);
  }
  if (!fs.existsSync(path.join(platformParserDir, layout.parser.fileName))) {
    throw new Error(`${layout.parser.platformPackage} is missing ${layout.parser.fileName}.`);
  }
  const licenseSources = {};
  for (const [key, rel] of Object.entries(LICENSE_SOURCES)) {
    licenseSources[key] = requireFile(path.join(root, ...rel.split('/')), `${toPosix(rel)} license`);
  }

  const node = await resolveStageNode({ repoRoot: root, platform, nodePin, env, nodeExe, ensureNode, log });

  const destDir = resolveStageDir({ repoRoot: root, stageDir });
  fs.rmSync(destDir, { recursive: true, force: true });
  fs.mkdirSync(destDir, { recursive: true });

  const nodeDest = fromRel(destDir, node.fileName);
  fs.copyFileSync(node.sourcePath, nodeDest);
  if (platform !== 'win32') fs.chmodSync(nodeDest, fs.statSync(node.sourcePath).mode | 0o755);

  const hudDest = fromRel(destDir, layout.hudFile);
  fs.mkdirSync(path.dirname(hudDest), { recursive: true });
  fs.writeFileSync(hudDest, hudContent);

  copyPackageDir(parserDir, fromRel(destDir, `node_modules/${SHIM_PACKAGE}`));
  copyPackageDir(platformParserDir, fromRel(destDir, `node_modules/${layout.parser.platformPackage}`));

  for (const [key, rel] of Object.entries(LICENSE_SOURCES)) {
    fs.copyFileSync(licenseSources[key], fromRel(destDir, LICENSE_NAMES[key]));
  }

  const files = listStagedFiles(destDir);
  const parserBinaryInfo = files[layout.parserBinary];
  const manifest = {
    schema: 1,
    platform,
    helper: {
      hudSource: helperPin.hudSource,
      hudSha256: helperPin.hudSha256
    },
    node: {
      file: node.fileName,
      version: node.version,
      size: node.size,
      sha256: node.sha256,
      source: node.source,
      pinned: node.pinned
    },
    parser: {
      package: layout.parser.packageName,
      version: String(parserPkg.version || platformParserPkg.version || ''),
      platformPackage: layout.parser.platformPackage,
      binary: layout.parserBinary,
      fileName: layout.parser.fileName,
      size: parserBinaryInfo.size,
      sha256: parserBinaryInfo.sha256
    },
    hud: {
      file: layout.hudFile,
      size: files[layout.hudFile].size,
      sha256: files[layout.hudFile].sha256,
      pinnedSha256: helperPin.hudSha256
    },
    licenses: { ...LICENSE_NAMES },
    files
  };
  const manifestPath = path.join(destDir, MANIFEST_NAME);
  writeJson(manifestPath, manifest);
  log(
    `staged recording helper (${platform}) node ${node.fileName} (${node.version}, sha256 ${files[node.fileName].sha256.slice(0, 12)}…), ` +
      `scripts/hud.cjs (sha256 ${files[layout.hudFile].sha256.slice(0, 12)}…), parser ${layout.parser.platformPackage}@${manifest.parser.version}`
  );
  return {
    ...manifest,
    stageDir: destDir,
    manifestPath,
    nodePath: nodeDest,
    hudPath: hudDest,
    parserPath: fromRel(destDir, layout.parserBinary),
    parserDir: destDir
  };
}

function verifyStagedRecordingHelper({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  platform = process.platform,
  helperPin = HELPER_PIN,
  nodePin = NODE_PIN,
  log = () => {}
} = {}) {
  verifyHelperPin(helperPin);
  const layout = expectedLayout(platform, helperPin);
  const root = path.resolve(repoRoot);
  const dir = resolveStageDir({ repoRoot: root, stageDir });
  const hint = 'Run node scripts/recording-helper.js --stage (no download is performed by --verify).';
  if (!fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) {
    throw new Error(`Recording helper is not staged: ${dir} is missing. ${hint}`);
  }
  const manifestPath = path.join(dir, MANIFEST_NAME);
  if (!fs.existsSync(manifestPath) || !fs.statSync(manifestPath).isFile()) {
    throw new Error(`Staged recording helper manifest is missing: ${manifestPath}. ${hint}`);
  }
  let manifest;
  try {
    manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  } catch {
    throw new Error(`Staged recording helper manifest is unreadable: ${manifestPath}. ${hint}`);
  }
  if (!manifest || typeof manifest !== 'object' || Array.isArray(manifest)) {
    throw new Error(`Staged recording helper manifest is invalid: ${manifestPath}.`);
  }
  if (manifest.schema !== 1) {
    throw new Error(`Staged recording helper manifest has unsupported schema ${manifest.schema ?? '(missing)'}: ${manifestPath}. ${hint}`);
  }
  if (manifest.platform !== platform) {
    throw new Error(`Staged recording helper is for platform ${manifest.platform || '(missing)'}, expected ${platform}. ${hint}`);
  }
  if (!manifest.files || typeof manifest.files !== 'object' || Array.isArray(manifest.files)) {
    throw new Error(`Staged recording helper manifest is missing the file list: ${manifestPath}. ${hint}`);
  }
  const expectedFiles = [
    layout.nodeFile,
    layout.hudFile,
    layout.shimIndex,
    layout.shimPackage,
    layout.parserPackage,
    layout.parserBinary,
    ...Object.values(LICENSE_NAMES)
  ];
  for (const rel of expectedFiles) {
    const file = fromRel(dir, rel);
    if (!fs.existsSync(file) || !fs.statSync(file).isFile() || fs.statSync(file).size === 0) {
      throw new Error(`Staged recording helper file is missing or empty: ${file}. ${hint}`);
    }
    if (!manifest.files[rel] || typeof manifest.files[rel] !== 'object') {
      throw new Error(`Staged recording helper manifest is missing file entry ${rel}. ${hint}`);
    }
  }
  for (const [rel, expected] of Object.entries(manifest.files)) {
    const file = path.resolve(dir, ...String(rel).split('/'));
    if (file !== dir && !file.startsWith(dir + path.sep)) {
      throw new Error(`Staged recording helper manifest has an unsafe file path: ${rel}.`);
    }
    if (!fs.existsSync(file) || !fs.statSync(file).isFile() || fs.statSync(file).size === 0) {
      throw new Error(`Staged recording helper file is missing or empty: ${file}. ${hint}`);
    }
    const actualSize = fs.statSync(file).size;
    const actualSha = sha256(file);
    if (expected.size !== actualSize || expected.sha256 !== actualSha) {
      throw new Error(
        `Staged recording helper checksum mismatch for ${rel}: expected sha256 ${expected.sha256} (size ${expected.size}), got ${actualSha} (size ${actualSize}). ${hint}`
      );
    }
  }
  const hudFile = fromRel(dir, layout.hudFile);
  const hudSha = sha256(hudFile);
  if (!manifest.hud || manifest.hud.file !== layout.hudFile) {
    throw new Error(`Staged recording helper manifest has invalid hud metadata: ${manifestPath}. ${hint}`);
  }
  if (manifest.hud.sha256 !== hudSha || manifest.hud.pinnedSha256 !== helperPin.hudSha256) {
    throw new Error(
      `Staged recording helper ${layout.hudFile} does not match the manifest pin: staged ${hudSha}, manifest ${manifest.hud.sha256 || '(missing)'}, pinned ${helperPin.hudSha256}. ${hint}`
    );
  }
  if (hudSha !== helperPin.hudSha256) {
    throw new Error(
      `Staged recording helper ${layout.hudFile} checksum mismatch: got ${hudSha}, expected ${helperPin.hudSha256} from the runtime manifest. ${hint}`
    );
  }
  const parserFile = fromRel(dir, layout.parserBinary);
  const parserSha = sha256(parserFile);
  if (!manifest.parser || manifest.parser.binary !== layout.parserBinary || manifest.parser.fileName !== layout.parser.fileName) {
    throw new Error(`Staged recording helper manifest has invalid parser metadata: ${manifestPath}. ${hint}`);
  }
  if (manifest.parser.sha256 !== parserSha) {
    throw new Error(
      `Staged recording helper manifest parser checksum does not match staged binary: manifest ${manifest.parser.sha256 || '(missing)'}, staged ${parserSha}. ${hint}`
    );
  }
  const stagedPkg = readJsonFile(fromRel(dir, layout.shimPackage), 'staged parser package.json');
  if (String(manifest.parser.version || '') !== String(stagedPkg.version || '')) {
    throw new Error(
      `Staged recording helper parser version ${manifest.parser.version || '(missing)'} does not match ${stagedPkg.version || '(missing)'}. ${hint}`
    );
  }
  const nodeFile = fromRel(dir, layout.nodeFile);
  const nodeSha = sha256(nodeFile);
  const nodeSize = fs.statSync(nodeFile).size;
  if (!manifest.node || manifest.node.file !== layout.nodeFile) {
    throw new Error(`Staged recording helper manifest has invalid node metadata: ${manifestPath}. ${hint}`);
  }
  if (manifest.node.size !== nodeSize || manifest.node.sha256 !== nodeSha) {
    throw new Error(
      `Staged recording helper Node.js checksum mismatch for ${layout.nodeFile}: expected sha256 ${manifest.node.sha256} (size ${manifest.node.size}), got ${nodeSha} (size ${nodeSize}). ${hint}`
    );
  }
  if (platform === 'win32') {
    if (!nodePin?.targets?.win32) throw new Error('Node.js build pin has no win32 target.');
    const target = nodePin.targets.win32;
    if (manifest.node.file !== target.fileName) {
      throw new Error(`Staged recording helper Node.js file is ${manifest.node.file}, expected pinned ${target.fileName}. ${hint}`);
    }
    if (nodeSize !== target.size || nodeSha !== target.sha256) {
      throw new Error(
        `Staged recording helper Node.js does not match the runtime manifest pin (${nodePin.version}): staged sha256 ${nodeSha} (size ${nodeSize}), pinned ${target.sha256} (size ${target.size}). ${hint}`
      );
    }
    if (manifest.node.version !== nodePin.version || manifest.node.pinned !== true) {
      throw new Error(`Staged recording helper Node.js metadata does not match pinned version ${nodePin.version}. ${hint}`);
    }
  }
  log(
    `verified recording helper (${platform}, node ${manifest.node.version}, hud ${hudSha.slice(0, 12)}…, parser ${parserSha.slice(0, 12)}…)`
  );
  return {
    ...manifest,
    stageDir: dir,
    manifestPath,
    nodePath: nodeFile,
    hudPath: hudFile,
    parserPath: parserFile,
    parserDir: dir
  };
}

async function ensureStagedRecordingHelper({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  env = process.env,
  platform = process.platform,
  helperPin = HELPER_PIN,
  nodePin = NODE_PIN,
  nodeModulesDir,
  ensureNode,
  nodeExe,
  requireHelper = platform === 'win32',
  log = () => {}
} = {}) {
  const options = {
    repoRoot,
    stageDir,
    env,
    platform,
    helperPin,
    nodePin,
    nodeModulesDir,
    ensureNode,
    nodeExe,
    log
  };
  let verifyError;
  try {
    return verifyStagedRecordingHelper(options);
  } catch (error) {
    verifyError = error;
  }
  try {
    return await stageRecordingHelper(options);
  } catch (stageError) {
    if (requireHelper) {
      throw new Error(`Recording helper is required for packaging (${platform}): ${stageError.message}`);
    }
    log(`recording helper not staged (${stageError.message}); continuing without the helper for ${platform} (${verifyError.message})`);
    return null;
  }
}

function parsePlatformArg(argv = []) {
  const values = [];
  for (let i = 0; i < argv.length; i++) {
    const arg = String(argv[i]);
    if (arg === '--platform') {
      const next = argv[i + 1];
      if (next === undefined || String(next).startsWith('--') || !String(next).trim()) {
        throw new Error('--platform requires a platform value (for example --platform win32 or --platform=win32).');
      }
      values.push(String(next).trim());
      i++;
    } else if (arg.startsWith('--platform=')) {
      const value = arg.slice('--platform='.length).trim();
      if (!value) throw new Error('--platform requires a platform value (for example --platform=win32).');
      values.push(value);
    }
  }
  const unique = [...new Set(values)];
  if (unique.length > 1) throw new Error(`Conflicting --platform values: ${unique.join(', ')}.`);
  return unique[0] || process.platform;
}

function parseCli(argv = process.argv.slice(2)) {
  let mode = 'stage';
  if (argv.includes('--verify')) mode = 'verify';
  else if (argv.includes('--ensure')) mode = 'ensure';
  const platform = parsePlatformArg(argv);
  if (!['win32', 'linux'].includes(platform)) {
    throw new Error(`Unsupported platform "${platform}". Supported: win32, linux.`);
  }
  return { mode, platform };
}

if (require.main === module) {
  (async () => {
    const { mode, platform } = parseCli();
    const log = message => console.log(`recording-helper: ${message}`);
    const opts = { platform, log };
    const result =
      mode === 'verify'
        ? verifyStagedRecordingHelper(opts)
        : mode === 'ensure'
          ? await ensureStagedRecordingHelper({ ...opts, requireHelper: false })
          : await stageRecordingHelper(opts);
    if (!result) {
      console.log(`recording-helper: no staged helper for ${platform}`);
      process.exit(0);
    }
    console.log(
      `recording-helper: ${result.stageDir} (${platform}, node ${result.node?.version || '?'}, parser ${result.parser?.fileName || '?'})`
    );
  })().catch(error => {
    console.error(`recording-helper: ${error.message}`);
    process.exit(1);
  });
}

module.exports = {
  MANIFEST_PATH,
  HELPER_DEP,
  HELPER_PIN,
  NODE_PIN,
  MANIFEST_NAME,
  STAGE_DIR_NAME,
  HUD_SOURCE,
  LICENSE_NAMES,
  LICENSE_SOURCES,
  PARSER_TARGETS,
  sha256,
  helperPinFromManifest,
  verifyHelperPin,
  parserTarget,
  nodeFileName,
  resolveStageDir,
  resolveNodeModulesDir,
  expectedParserVersion,
  expectedLayout,
  listStagedFiles,
  stageRecordingHelper,
  verifyStagedRecordingHelper,
  ensureStagedRecordingHelper,
  parsePlatformArg,
  parseCli
};
