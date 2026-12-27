// Single JS seam between DemoLab and the canonical `@laihoe/demoparser2` parser.
// This module owns the raw parser API surface and header normalization; callers go through the
// adapter instead of requiring parser.js directly.
const path = require('path');

const ROOT = path.join(__dirname, '..', '..');

let defaultParser = null;
function loadDefaultParser() {
  if (!defaultParser) defaultParser = require('./parser');
  return defaultParser;
}

// Loaded lazily so requiring the adapter (for tests, capability reporting or parserBuild) does not
// load the native addon until a parse call actually needs it.
const lazyParser = {
  get source() {
    return loadDefaultParser().source;
  },
  get version() {
    return loadDefaultParser().version;
  },
  parseHeader: (...args) => loadDefaultParser().parseHeader(...args),
  parseEvents: (...args) => loadDefaultParser().parseEvents(...args),
  parseEvent: (...args) => loadDefaultParser().parseEvent(...args),
  parseTicks: (...args) => loadDefaultParser().parseTicks(...args),
  parsePlayerInfo: (...args) => loadDefaultParser().parsePlayerInfo(...args),
  parseGrenades: (...args) => loadDefaultParser().parseGrenades(...args),
  parseWeapons: (...args) => loadDefaultParser().parseWeapons(...args),
  listGameEvents: (...args) => loadDefaultParser().listGameEvents(...args)
};

// Version identity of the canonical parser package. Prefer the installed package's manifest; fall
// back to the pinned dependency in the root package.json when the addon is not installed (tests).
function parserBuild() {
  try {
    const pkg = require('@laihoe/demoparser2/package.json');
    if (pkg && pkg.version) return String(pkg.version);
  } catch {}
  try {
    const pkg = require(path.join(ROOT, 'package.json'));
    const pin = pkg && pkg.dependencies && pkg.dependencies['@laihoe/demoparser2'];
    if (typeof pin === 'string' && pin) return pin;
  } catch {}
  return '';
}

// The raw header is a string map whose keys come from the parser. Keep those details here; the rest
// of DemoLab uses the small normalized shape below.
function normalizeHeader(raw) {
  const h = raw || {};
  return {
    map: h.map_name || null,
    server: h.server_name || null,
    patchVersion: h.patch_version != null && h.patch_version !== '' ? String(h.patch_version) : null,
    gameDirectory: h.game_directory || null,
    demoVersion: h.demo_version_name || null
  };
}

function createParserAdapter(parser, { build } = {}) {
  if (parser === undefined) parser = lazyParser;
  if (!parser) throw new Error('parser is required');
  const declaredBuild = build !== undefined ? build : parser.build;
  const resolvedBuild = declaredBuild != null && declaredBuild !== '' ? String(declaredBuild) : parserBuild();
  const forward =
    name =>
    (...args) => {
      const fn = parser[name];
      if (typeof fn !== 'function') throw new Error(`Parser does not provide ${name}()`);
      return fn.apply(parser, args);
    };
  return {
    info() {
      return { source: parser.source || 'unknown', build: resolvedBuild };
    },
    parseHeader(file) {
      return normalizeHeader(parser.parseHeader(file));
    },
    parseEvents: forward('parseEvents'),
    parseEvent: forward('parseEvent'),
    parseTicks: forward('parseTicks'),
    parsePlayerInfo: forward('parsePlayerInfo'),
    parseGrenades: forward('parseGrenades'),
    parseWeapons: forward('parseWeapons'),
    listGameEvents: forward('listGameEvents')
  };
}

const adapter = createParserAdapter();

module.exports = {
  ...adapter,
  createParserAdapter,
  normalizeHeader,
  parserBuild
};
