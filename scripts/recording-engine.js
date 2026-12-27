// Stages the local monorepo recording sidecar (`fraglight-engine`) into build/recording-engine for
// electron-builder extraResources. Build it from the root Cargo workspace:
//   cargo build --release -p fraglight-engine
// The binary is read from target/release (or an explicit FRAGLIGHT_BINARY / --binary override);
// no cross-repo checkout, pinned commit or runtime download is involved. The staged manifest
// records version/size/SHA-256 and the MIT license is staged alongside it. The experimental POV
// hook artifact stays under resources/experimental/pov-game-hud and is never part of production
// staging/package content.
//
//   node scripts/recording-engine.js --stage
//   node scripts/recording-engine.js --verify
//   node scripts/recording-engine.js --ensure
//   FRAGLIGHT_BINARY=/path/to/fraglight-engine node scripts/recording-engine.js --stage --platform win32
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const { loadEmbeddedManifest, findDependency } = require('../src/lib/runtimeDependencyManifest');

const MANIFEST_NAME = 'manifest.json';
const LICENSE_NAME = 'LICENSE';
const LICENSE_SOURCE = path.join('licenses', 'FragLight-LICENSE');
const STAGE_DIR_NAME = path.join('build', 'recording-engine');
const REPOSITORY = 'k0valik/Gegenschlag';
const sha256 = file => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');

function dependencyInfo({ root = path.join(__dirname, '..') } = {}) {
  const manifest = loadEmbeddedManifest({ root });
  const dep = findDependency(manifest, 'fraglight-engine');
  if (!dep) throw new Error('Runtime dependency manifest has no fraglight-engine entry.');
  return { manifest, dep };
}

const { dep: PIN } = dependencyInfo();

function platformTarget(platform = process.platform) {
  if (platform !== 'win32' && platform !== 'linux') {
    throw new Error(`No recording sidecar target for platform "${platform}". Supported: win32, linux.`);
  }
  return {
    platform,
    arch: 'x64',
    fileName: platform === 'win32' ? 'fraglight-engine.exe' : 'fraglight-engine'
  };
}

function binaryName(platform = process.platform) {
  return platformTarget(platform).fileName;
}

function resolveStageDir({ repoRoot = path.join(__dirname, '..'), stageDir } = {}) {
  return path.resolve(stageDir ? String(stageDir) : path.join(repoRoot, STAGE_DIR_NAME));
}

function resolveBinarySource({ repoRoot = path.join(__dirname, '..'), env = process.env, platform = process.platform, binaryPath } = {}) {
  const root = path.resolve(repoRoot);
  const target = platformTarget(platform);
  const explicit = binaryPath || (env && (env.FRAGLIGHT_BINARY || env.RECORDING_ENGINE_BINARY));
  if (explicit) return path.resolve(String(explicit));
  const targetDir = env && env.CARGO_TARGET_DIR ? path.resolve(String(env.CARGO_TARGET_DIR)) : null;
  const candidates = [
    ...(targetDir ? [path.join(targetDir, 'release', target.fileName)] : []),
    path.join(root, 'target', 'release', target.fileName),
    path.join(root, 'crates', 'recording', 'target', 'release', target.fileName)
  ];
  const found = candidates.find(file => fs.existsSync(file));
  return found || candidates[0];
}

function stageRecordingEngine({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  env = process.env,
  platform = process.platform,
  binaryPath,
  log = () => {}
} = {}) {
  const root = path.resolve(repoRoot);
  const { dep } = dependencyInfo();
  const target = platformTarget(platform);
  const source = resolveBinarySource({ repoRoot: root, env, platform, binaryPath });
  if (!fs.existsSync(source)) {
    throw new Error(
      `Workspace recording sidecar binary not found: ${source}. Build it with: cargo build --release -p fraglight-engine (or set FRAGLIGHT_BINARY).`
    );
  }
  const sourceStat = fs.statSync(source);
  if (!sourceStat.isFile() || sourceStat.size === 0) {
    throw new Error(`Recording sidecar binary is empty or not a file: ${source}`);
  }
  const licenseSource = path.join(root, LICENSE_SOURCE);
  if (!fs.existsSync(licenseSource) || fs.statSync(licenseSource).size === 0) {
    throw new Error(`Recording sidecar license is missing: ${licenseSource}`);
  }
  const destDir = resolveStageDir({ repoRoot: root, stageDir });
  fs.rmSync(destDir, { recursive: true, force: true });
  fs.mkdirSync(destDir, { recursive: true });
  const dest = path.join(destDir, target.fileName);
  fs.copyFileSync(source, dest);
  if (platform !== 'win32') fs.chmodSync(dest, sourceStat.mode | 0o755);
  fs.copyFileSync(licenseSource, path.join(destDir, LICENSE_NAME));
  const size = fs.statSync(dest).size;
  const digest = sha256(dest);
  const manifest = {
    repository: REPOSITORY,
    source: dep.source,
    version: dep.pin.version,
    license: dep.license,
    crate: 'fraglight-engine',
    platform,
    binary: target.fileName,
    size,
    sha256: digest
  };
  const manifestPath = path.join(destDir, MANIFEST_NAME);
  fs.writeFileSync(manifestPath, `${JSON.stringify(manifest, null, 2)}\n`);
  log(`staged ${target.fileName} (${dep.pin.version}, sha256 ${digest.slice(0, 12)}…)`);
  return {
    ...manifest,
    path: dest,
    sourcePath: source,
    manifestPath,
    licensePath: path.join(destDir, LICENSE_NAME)
  };
}

function verifyStagedRecordingEngine({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  platform = process.platform,
  log = () => {}
} = {}) {
  const root = path.resolve(repoRoot);
  const { dep } = dependencyInfo();
  const target = platformTarget(platform);
  const destDir = resolveStageDir({ repoRoot: root, stageDir });
  const dest = path.join(destDir, target.fileName);
  const hint =
    'Build it with "cargo build --release -p fraglight-engine" and run node scripts/recording-engine.js --stage (or set FRAGLIGHT_BINARY). No runtime download is performed.';
  if (!fs.existsSync(dest)) {
    throw new Error(`Recording sidecar binary is not staged: ${dest}. ${hint}`);
  }
  const stat = fs.statSync(dest);
  if (!stat.isFile() || stat.size === 0) {
    throw new Error(`Staged recording sidecar binary is empty or not a file: ${dest}. ${hint}`);
  }
  const licensePath = path.join(destDir, LICENSE_NAME);
  if (!fs.existsSync(licensePath) || fs.statSync(licensePath).size === 0) {
    throw new Error(`Staged recording sidecar license is missing: ${licensePath}. ${hint}`);
  }
  const digest = sha256(dest);
  const manifestPath = path.join(destDir, MANIFEST_NAME);
  if (!fs.existsSync(manifestPath)) {
    throw new Error(`Staged recording sidecar manifest is missing: ${manifestPath}. ${hint}`);
  }
  let manifest;
  try {
    manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  } catch {
    throw new Error(`Staged recording sidecar manifest is unreadable: ${manifestPath}. ${hint}`);
  }
  if (!manifest || typeof manifest !== 'object' || Array.isArray(manifest)) {
    throw new Error(`Staged recording sidecar manifest is invalid: ${manifestPath}`);
  }
  if (manifest.version !== dep.pin.version) {
    throw new Error(
      `Staged recording sidecar manifest version ${manifest.version || '(missing)'} does not match the runtime manifest version ${dep.pin.version}. Re-run node scripts/recording-engine.js --stage.`
    );
  }
  if (manifest.platform !== platform || manifest.binary !== target.fileName) {
    throw new Error(
      `Staged recording sidecar manifest does not match ${platform}/${target.fileName} (${manifest.platform || '?'}/${manifest.binary || '?'}). Re-run node scripts/recording-engine.js --stage.`
    );
  }
  if (manifest.repository !== REPOSITORY) {
    throw new Error(
      `Staged recording sidecar manifest repository ${manifest.repository || '(missing)'} does not match ${REPOSITORY}. Re-run node scripts/recording-engine.js --stage.`
    );
  }
  if (manifest.size !== stat.size || manifest.sha256 !== digest) {
    throw new Error(
      `Staged recording sidecar checksum mismatch for ${dest}: expected sha256 ${manifest.sha256} (size ${manifest.size}), got ${digest} (size ${stat.size}). Re-run node scripts/recording-engine.js --stage.`
    );
  }
  log(`verified ${target.fileName} (${dep.pin.version}, sha256 ${digest.slice(0, 12)}…)`);
  return {
    ...manifest,
    path: dest,
    manifestPath,
    licensePath
  };
}

function ensureStagedRecordingEngine({
  repoRoot = path.join(__dirname, '..'),
  stageDir,
  env = process.env,
  platform = process.platform,
  binaryPath,
  requireBinary = platform === 'win32',
  log = () => {}
} = {}) {
  const options = { repoRoot, stageDir, env, platform, binaryPath, log };
  let verifyError;
  try {
    return verifyStagedRecordingEngine(options);
  } catch (e) {
    verifyError = e;
  }
  try {
    return stageRecordingEngine(options);
  } catch (stageError) {
    if (requireBinary) {
      throw new Error(`Recording sidecar binary is required for packaging (${binaryName(platform)}): ${stageError.message}`);
    }
    log(`recording sidecar not staged (${stageError.message}); continuing without the sidecar for ${platform} (${verifyError.message})`);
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
  platformTarget(platform);
  return { mode, platform };
}

if (require.main === module) {
  const { mode, platform } = parseCli();
  const log = message => console.log(`recording-engine: ${message}`);
  try {
    const opts = { platform, log };
    const result =
      mode === 'verify'
        ? verifyStagedRecordingEngine(opts)
        : mode === 'ensure'
          ? ensureStagedRecordingEngine({ ...opts, requireBinary: false })
          : stageRecordingEngine(opts);
    if (!result) {
      console.log(`recording-engine: no staged sidecar for ${platform}`);
      process.exit(0);
    }
    console.log(`recording-engine: ${result.path} (${result.binary}, version ${result.version}, sha256 ${result.sha256.slice(0, 12)}…)`);
  } catch (e) {
    console.error(`recording-engine: ${e.message}`);
    process.exit(1);
  }
}

module.exports = {
  PIN,
  MANIFEST_NAME,
  LICENSE_NAME,
  LICENSE_SOURCE,
  STAGE_DIR_NAME,
  REPOSITORY,
  sha256,
  dependencyInfo,
  platformTarget,
  binaryName,
  resolveStageDir,
  resolveBinarySource,
  stageRecordingEngine,
  verifyStagedRecordingEngine,
  ensureStagedRecordingEngine,
  parsePlatformArg,
  parseCli
};
