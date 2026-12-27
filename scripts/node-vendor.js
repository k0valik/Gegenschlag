// Build-time resolver/downloader for the pinned official Node.js executable used by the optional
// recording helper (crates/recording/scripts/hud.cjs + @laihoe/demoparser2) for `hud: "match"`
// and `keys`. The executable is cached under gitignored build/node/ and verified against the exact
// size and SHA-256 recorded in resources/runtime-dependencies/manifest.json. Nothing here runs at
// app runtime, and verification never touches the network.
const fs = require('fs');
const path = require('path');
const { verifyFile, downloadFile } = require('./pinned-download');
const { validateChecksumsMetadata, parseSha256List, checksumForEntry } = require('../src/lib/runtimeDependencyVerification');

const MANIFEST_PATH = path.join(__dirname, '..', 'resources', 'runtime-dependencies', 'manifest.json');
const DEFAULT_CACHE_NAME = path.join('build', 'node');
const sha256 = file => require('crypto').createHash('sha256').update(fs.readFileSync(file)).digest('hex');

function loadNodePin(manifestPath = MANIFEST_PATH) {
  let manifest;
  try {
    manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  } catch (error) {
    throw new Error(`Cannot read runtime dependency manifest ${manifestPath}: ${error.message}`);
  }
  const dep = Array.isArray(manifest?.dependencies) ? manifest.dependencies.find(entry => entry && entry.id === 'recording-helper') : null;
  const pin = dep?.pin || {};
  if (!pin.nodeUrl || !pin.nodeSha256 || !pin.nodeFileName || !pin.nodeSize) {
    throw new Error('Runtime dependency manifest recording-helper pin is missing Node.js build pins.');
  }
  return {
    name: 'node',
    version: pin.nodeVersion || pin.version,
    license: 'MIT',
    source: pin.nodeSource || `https://nodejs.org/dist/v${pin.nodeVersion || pin.version}/`,
    targets: {
      win32: {
        platform: 'win32',
        arch: 'x64',
        url: pin.nodeUrl,
        fileName: pin.nodeFileName,
        size: pin.nodeSize,
        sha256: pin.nodeSha256,
        ...(pin.nodeChecksums ? { checksums: { ...pin.nodeChecksums } } : {})
      }
    }
  };
}

const PIN = loadNodePin();

function verifyPin(pin = PIN) {
  const fail = message => {
    throw new Error(`Invalid Node.js build pin: ${message}`);
  };
  if (!pin || typeof pin !== 'object' || Array.isArray(pin)) fail('expected an object');
  if (typeof pin.name !== 'string' || !pin.name) fail('name is required');
  if (typeof pin.version !== 'string' || !/^\d+\.\d+\.\d+$/.test(pin.version)) {
    fail('version must be an exact x.y.z version');
  }
  if (typeof pin.license !== 'string' || !pin.license) fail('license is required');
  if (typeof pin.source !== 'string' || !/^https:\/\/nodejs\.org\/dist\/v\d+\.\d+\.\d+\/$/.test(pin.source)) {
    fail('source must be the official nodejs.org distribution URL for the pinned version');
  }
  if (pin.source !== `https://nodejs.org/dist/v${pin.version}/`) {
    fail('source must match the pinned version');
  }
  if (!pin.targets || typeof pin.targets !== 'object' || Array.isArray(pin.targets)) {
    fail('targets must be an object');
  }
  if (!pin.targets.win32) fail('win32 target is required');
  for (const [platform, target] of Object.entries(pin.targets)) {
    if (!target || typeof target !== 'object' || Array.isArray(target)) {
      fail(`targets.${platform} must be an object`);
    }
    if (target.platform !== platform) fail(`targets.${platform}.platform must be ${platform}`);
    if (typeof target.arch !== 'string' || !target.arch) fail(`targets.${platform}.arch is required`);
    if (typeof target.fileName !== 'string' || !target.fileName) fail(`targets.${platform}.fileName is required`);
    if (typeof target.url !== 'string' || !target.url.startsWith(pin.source)) {
      fail(`targets.${platform}.url must be under ${pin.source}`);
    }
    if (!Number.isInteger(target.size) || target.size <= 0) {
      fail(`targets.${platform}.size must be a positive integer`);
    }
    if (typeof target.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(target.sha256)) {
      fail(`targets.${platform}.sha256 must be a 64-character lowercase SHA-256`);
    }
    if (target.checksums !== undefined) {
      const errors = validateChecksumsMetadata(target.checksums, {
        label: `targets.${platform}.checksums`,
        allowedPrefix: pin.source
      });
      if (errors.length) fail(errors.join('; '));
    }
  }
  return pin;
}

function platformTarget(platform = 'win32', pin = PIN) {
  const target = pin.targets?.[platform];
  if (!target) {
    throw new Error(
      `No pinned Node.js executable for platform "${platform}". Supported: ${Object.keys(pin.targets || {}).join(', ') || '(none)'}.`
    );
  }
  return target;
}

function resolveCacheDir({ repoRoot = path.join(__dirname, '..'), cacheDir, env = process.env } = {}) {
  if (cacheDir) return path.resolve(String(cacheDir));
  const configured = env && (env.DEMOLAB_NODE_CACHE || env.NODE_CACHE_DIR);
  if (configured) return path.resolve(String(configured));
  return path.resolve(repoRoot, DEFAULT_CACHE_NAME);
}

function nodeCachePath({ platform = 'win32', repoRoot, cacheDir, env = process.env, pin = PIN } = {}) {
  const target = platformTarget(platform, pin);
  return path.join(resolveCacheDir({ repoRoot, cacheDir, env }), target.fileName);
}

function describeMismatch(file, target) {
  let size = null;
  let digest = null;
  try {
    size = fs.statSync(file).size;
    digest = sha256(file);
  } catch {}
  return `size ${size ?? '(missing)'} / sha256 ${digest ?? '(unreadable)'} vs expected size ${target.size} / sha256 ${target.sha256}`;
}

function verifyNodeExe(file, { platform = 'win32', pin = PIN } = {}) {
  verifyPin(pin);
  const target = platformTarget(platform, pin);
  if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
    throw new Error(`Pinned Node.js ${pin.version} executable is missing: ${file}`);
  }
  const size = fs.statSync(file).size;
  if (size !== target.size) {
    throw new Error(`Node.js executable size mismatch for ${file}: got ${size}, expected ${target.size}.`);
  }
  const digest = sha256(file);
  if (digest !== target.sha256) {
    throw new Error(`Node.js executable checksum mismatch for ${file}: got ${digest}, expected ${target.sha256}.`);
  }
  return { ...target, version: pin.version, file };
}

async function defaultFetchChecksums(url) {
  const res = await fetch(url, {
    redirect: 'follow',
    headers: { 'User-Agent': 'gegenschlag' }
  });
  if (!res.ok) throw new Error(`Node.js upstream checksum list request failed (HTTP ${res.status}): ${url}`);
  const text = await res.text();
  if (typeof text !== 'string' || text.length > 1024 * 1024) {
    throw new Error(`Node.js upstream checksum list is invalid or too large: ${url}`);
  }
  return text;
}

// Verifies the pinned SHA-256 against the official upstream checksum list entry before downloading
// the build-time Node.js executable. Fail closed on fetch/parse/missing-entry/mismatch errors.
async function verifyChecksumListEntry(target, { fetchImpl = defaultFetchChecksums, log = () => {} } = {}) {
  if (!target?.checksums) return null;
  const checksums = target.checksums;
  if (checksums.type !== 'sha256-list') {
    throw new Error(`Unsupported Node.js upstream checksum type: ${checksums.type}`);
  }
  let text;
  try {
    text = await fetchImpl(checksums.url);
  } catch (error) {
    throw new Error(`Could not fetch Node.js upstream checksum list ${checksums.url}: ${error?.message || error}`);
  }
  let entries;
  try {
    entries = parseSha256List(text);
  } catch (error) {
    throw new Error(`Node.js upstream checksum list could not be parsed: ${error?.message || error}`);
  }
  const file = checksums.file || target.fileName;
  const upstream = checksumForEntry(entries, file);
  if (!upstream) {
    throw new Error(`Node.js upstream checksum list has no entry for ${file}.`);
  }
  if (upstream !== target.sha256.toLowerCase()) {
    throw new Error(`Node.js upstream checksum for ${file} does not match the manifest-pinned SHA-256.`);
  }
  log(`verified upstream checksum entry for Node.js ${file}`);
  return { type: checksums.type, url: checksums.url, file, sha256: upstream, verified: true };
}

async function ensureNodeExe({
  platform = 'win32',
  repoRoot = path.join(__dirname, '..'),
  cacheDir,
  env = process.env,
  pin = PIN,
  nodeExe,
  log = () => {},
  downloadImpl = downloadFile,
  fetchChecksumsImpl = defaultFetchChecksums
} = {}) {
  verifyPin(pin);
  const target = platformTarget(platform, pin);
  const override = nodeExe || (env && env.NODE_EXE);
  if (override) {
    const file = path.resolve(String(override));
    if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
      throw new Error(`Pinned Node.js ${pin.version} executable not found at NODE_EXE: ${file}.`);
    }
    try {
      verifyNodeExe(file, { platform, pin });
    } catch (error) {
      throw new Error(`NODE_EXE does not match the pinned Node.js ${pin.version} ${target.arch} executable (${file}): ${error.message}`);
    }
    return { ...target, version: pin.version, file, source: 'NODE_EXE', pinned: true };
  }
  const file = nodeCachePath({ platform, repoRoot, cacheDir, env, pin });
  if (!verifyFile(file, target)) {
    if (target.checksums) {
      log(`verifying upstream Node.js checksum list for ${target.fileName}`);
      await verifyChecksumListEntry(target, { fetchImpl: fetchChecksumsImpl, log });
    }
    if (fs.existsSync(file)) fs.rmSync(file, { force: true });
    await downloadImpl(target.url, file, { log, label: `Node.js ${pin.version} ${target.fileName}` });
    if (!verifyFile(file, target)) {
      const detail = describeMismatch(file, target);
      fs.rmSync(file, { force: true });
      throw new Error(`Node.js ${pin.version} download failed size/checksum verification (${detail}); removed incomplete file.`);
    }
  }
  log(`using pinned Node.js ${pin.version} ${target.fileName} (sha256 ${target.sha256.slice(0, 12)}…)`);
  return { ...target, version: pin.version, file, source: 'cache', pinned: true };
}

const ensureNodeAsset = ensureNodeExe;

module.exports = {
  MANIFEST_PATH,
  PIN,
  DEFAULT_CACHE_NAME,
  loadNodePin,
  verifyPin,
  platformTarget,
  resolveCacheDir,
  nodeCachePath,
  verifyNodeExe,
  ensureNodeExe,
  ensureNodeAsset,
  verifyChecksumListEntry
};
