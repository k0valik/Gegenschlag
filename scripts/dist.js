// Builds the current platform's Gegenschlag package with electron-builder:
//   Windows: dist/Gegenschlag-Setup-<version>.exe (NSIS, per-user)
//   Linux:   dist/Gegenschlag-<version>.AppImage (or dist/linux-unpacked with --dir)
// The installer ships the app code plus first-party runtime artifacts built from this monorepo:
// the recording sidecar (Windows only, staged into build/recording-engine via
// scripts/recording-engine.js), the optional recording helper (local hud.cjs + upstream
// @laihoe/demoparser2 package + build-time verified Node.js staged into build/recording-helper via
// scripts/recording-helper.js), the live-economy engine (staged into build/gegenschlag-engine from
// target/release), the 3D replay viewer (target/release), and the embedded runtime dependency
// manifest (resources/runtime-dependencies/manifest.json). HLAE/FFmpeg/geometry/OBS/OCR models are
// NOT bundled or downloaded at build time: the Electron-main runtime dependency manager downloads
// the exact pinned targets at runtime on explicit user Install/Update.
//   pnpm run dist
//   pnpm run dist -- --dir   (unpacked build for local validation)
const fs = require('fs');
const path = require('path');
const { ensureStagedRecordingEngine, binaryName: recordingBinaryName } = require('./recording-engine');
const { ensureStagedRecordingHelper } = require('./recording-helper');
const { binaryName: replayBinaryName } = require('../src/lib/replay3d');

const root = path.join(__dirname, '..');
const isWindows = process.platform === 'win32';
const dirOnly = process.argv.includes('--dir') || process.env.DEMOLAB_DIST_DIR === '1';

function firstExisting(candidates) {
  return candidates.find(file => {
    try {
      return fs.statSync(file).isFile() && fs.statSync(file).size > 0;
    } catch {
      return false;
    }
  });
}

function ensureReplayBinary() {
  const candidates = [
    process.env.REPLAY_BINARY,
    path.join(root, 'target', 'release', replayBinaryName(process.platform)),
    path.join(root, 'replay', 'target', 'release', replayBinaryName(process.platform))
  ].filter(Boolean);
  const binary = firstExisting(candidates);
  if (!binary) {
    console.error(`3D replay viewer binary missing: ${path.relative(root, candidates[0])}`);
    console.error('Build it first: cargo build --locked --release -p dust-replay');
    process.exit(1);
  }
  return binary;
}

function stageGegenschlagEngine() {
  const name = isWindows ? 'gegenschlag-engine.exe' : 'gegenschlag-engine';
  const candidates = [
    process.env.GEGENSCHLAG_ENGINE_BINARY,
    path.join(root, 'target', 'release', name),
    path.join(root, 'crates', 'engine', 'target', 'release', name)
  ].filter(Boolean);
  const source = firstExisting(candidates);
  if (!source) {
    throw new Error(`Gegenschlag engine binary missing (${name}). Build it first: cargo build --release -p gegenschlag-engine`);
  }
  const stageDir = path.join(root, 'build', 'gegenschlag-engine');
  fs.rmSync(stageDir, { recursive: true, force: true });
  fs.mkdirSync(stageDir, { recursive: true });
  fs.copyFileSync(source, path.join(stageDir, name));
  fs.copyFileSync(path.join(root, 'crates', 'engine', 'LICENSE'), path.join(stageDir, 'LICENSE'));
  fs.copyFileSync(path.join(root, 'crates', 'engine', 'NOTICE'), path.join(stageDir, 'NOTICE'));
  return path.join(stageDir, name);
}

async function main() {
  const replay = ensureReplayBinary();
  console.log('replay:', path.relative(root, replay), `(${fs.statSync(replay).size} bytes)`);
  const engine = ensureStagedRecordingEngine({ platform: process.platform, requireBinary: isWindows });
  if (engine) {
    console.log('recording-engine:', engine.path, `(version ${engine.version}, sha256 ${engine.sha256.slice(0, 12)}…)`);
  } else {
    // Keep the extraResources source directory present for electron-builder even when Linux does
    // not bundle the Windows-only recording sidecar.
    fs.mkdirSync(path.join(root, 'build', 'recording-engine'), { recursive: true });
    console.log(`recording-engine: not staged for Linux (${recordingBinaryName('linux')} is Windows-only); packaging without the sidecar.`);
  }

  const helper = await ensureStagedRecordingHelper({ platform: process.platform, requireHelper: isWindows });
  if (helper) {
    console.log(
      'recording-helper:',
      helper.stageDir,
      `(node ${helper.node?.version || '?'}, sha256 ${String(helper.node?.sha256 || '').slice(0, 12)}…)`
    );
  } else {
    // Keep the extraResources source directory present for electron-builder when Linux does not
    // bundle the Windows-only recording helper.
    fs.mkdirSync(path.join(root, 'build', 'recording-helper'), { recursive: true });
    console.log('recording-helper: not staged for Linux; packaging without the helper.');
  }

  const economyEngine = stageGegenschlagEngine();
  console.log('gegenschlag-engine:', path.relative(root, economyEngine), `(${fs.statSync(economyEngine).size} bytes)`);

  let builder;
  try {
    builder = require('electron-builder');
  } catch {
    console.error('electron-builder is not installed. Run: pnpm install');
    process.exit(1);
  }

  const options = isWindows
    ? { projectDir: root, win: ['nsis'], publish: 'never' }
    : { projectDir: root, publish: 'never', ...(dirOnly ? { dir: true } : { linux: ['AppImage'] }) };

  const files = await builder.build(options);
  console.log('Built:\n ' + files.join('\n '));
}

main().catch(e => {
  console.error(e);
  process.exit(1);
});
