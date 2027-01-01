#!/usr/bin/env node
// Demo -> synthetic GSI corpus generator.
//
// Reads CS2 `.dem` files in place (never copies/modifies them) through the canonical
// `src/lib/parserAdapter.js` seam and writes clearly-labelled synthetic GSI fixture directories under
// a gitignored output root (default `eval/gsi-corpus/`). Each fixture has `meta.json`,
// `payloads.ndjson` ({seq, receivedAtMs, raw} entries matching the engine session log format) and
// `synthetic.json` (provenance, derived/unavailable field notes, round facts). A top-level
// `index.json` records demo filename, map/mode/rounds, fixture paths and verification status.
//
// Synthetic timestamps/cadence come from demo tick time (64-tick) mapped to a fixed synthetic epoch;
// payload cadence is configurable (default 2 s) plus transition/local-event snapshots. Synthetic
// streams are lower-volume than live captures (which include heartbeats/repeated snapshots) but keep
// every round/phase/bomb/score/player transition. Raw demos and generated fixtures stay untracked.
//
// Usage:
//   node scripts/generate-gsi-corpus.js --demo-dir "<replays dir>" --out eval/gsi-corpus
//   node scripts/generate-gsi-corpus.js --demo demos/match730_...dem --demo-dir "<replays dir>" \
//     --sample-seconds 2 --base-time-ms 1767225600000 --out eval/gsi-corpus
//   node scripts/generate-gsi-corpus.js --demo-dir demos/pro_hltv_demos --source-kind pro-hltv \
//     --out eval/gsi-corpus
// Validate a generated fixture against its archived real capture with:
//   node scripts/correlate-gsi.js --synthetic <fixture-dir> --real <capture-dir> --out <report> --strict
const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const parserAdapter = require('../src/lib/parserAdapter');
const {
  generateSyntheticGsiFromDemo,
  writeSyntheticFixture,
  sanitizeSessionId,
  DEFAULT_BASE_TIME_MS,
  DEFAULT_SAMPLE_SECONDS,
  DEFAULT_TICKRATE
} = require('../src/lib/syntheticGsi');

const ROOT = path.resolve(__dirname, '..');
const USAGE =
  'Usage: node scripts/generate-gsi-corpus.js [--demo <file>]... [--demo-dir <dir>]... [--out <dir>]\n' +
  '       [--sample-seconds <n>] [--base-time-ms <ms>] [--tickrate <n>] [--player <steamid>] [--source-kind <label>] [--json]\n' +
  'Reads .dem files in place via src/lib/parserAdapter.js; merges synthetic fixtures + index.json';

function parseArgs(argv) {
  const out = {
    demos: [],
    demoDirs: [],
    out: path.join(ROOT, 'eval', 'gsi-corpus'),
    sampleSeconds: DEFAULT_SAMPLE_SECONDS,
    baseTimeMs: DEFAULT_BASE_TIME_MS,
    tickrate: DEFAULT_TICKRATE,
    player: null,
    sourceKind: null,
    json: false,
    help: false
  };
  const need = (a, v) => {
    if (v === undefined || v.startsWith('--')) throw new Error(`Missing value for ${a}`);
    return v;
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') out.help = true;
    else if (arg === '--json') out.json = true;
    else if (arg === '--demo') out.demos.push(need(arg, argv[++i]));
    else if (arg === '--demo-dir') out.demoDirs.push(need(arg, argv[++i]));
    else if (arg === '--out') out.out = need(arg, argv[++i]);
    else if (arg === '--sample-seconds') out.sampleSeconds = Number(need(arg, argv[++i]));
    else if (arg === '--base-time-ms') out.baseTimeMs = Number(need(arg, argv[++i]));
    else if (arg === '--tickrate') out.tickrate = Number(need(arg, argv[++i]));
    else if (arg === '--player') out.player = need(arg, argv[++i]);
    else if (arg === '--source-kind') out.sourceKind = need(arg, argv[++i]);
    else if (arg.startsWith('-')) throw new Error(`Unknown argument: ${arg}`);
    else out.demos.push(arg);
  }
  if (!out.help) {
    if (!Number.isFinite(out.sampleSeconds) || out.sampleSeconds <= 0) throw new Error('--sample-seconds must be > 0');
    if (!Number.isFinite(out.baseTimeMs)) throw new Error('--base-time-ms must be a number');
    if (!Number.isFinite(out.tickrate) || out.tickrate <= 0) throw new Error('--tickrate must be > 0');
    if (out.sourceKind && !/^[a-z0-9][a-z0-9._-]{0,63}$/.test(out.sourceKind)) {
      throw new Error('--source-kind must be a lowercase label using letters, numbers, dot, underscore or dash');
    }
  }
  return out;
}

function listDemoFiles(dir) {
  const resolved = path.resolve(dir);
  if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) throw new Error(`Demo directory not found: ${dir}`);
  const files = [];
  const walk = current => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile() && /\.dem$/i.test(entry.name)) files.push(full);
    }
  };
  walk(resolved);
  return files.sort();
}

function collectDemos(options) {
  const paths = [];
  for (const file of options.demos) {
    const resolved = path.resolve(file);
    if (!fs.existsSync(resolved)) throw new Error(`Demo file not found: ${file}`);
    if (fs.statSync(resolved).isDirectory()) paths.push(...listDemoFiles(resolved));
    else paths.push(resolved);
  }
  for (const dir of options.demoDirs) paths.push(...listDemoFiles(dir));
  const unique = [];
  const seenPath = new Set();
  for (const file of paths) {
    const resolved = path.resolve(file);
    if (!seenPath.has(resolved)) {
      seenPath.add(resolved);
      unique.push(resolved);
    }
  }
  return unique;
}

function relativeTo(root, target) {
  return path.relative(root, target).split(path.sep).join('/');
}

function sourceMetadata(sourceKind) {
  const kind = typeof sourceKind === 'string' ? sourceKind.trim() : '';
  return kind ? { sourceKind: kind, isProMatch: kind === 'pro-hltv' } : {};
}

function readExistingIndex(outDir) {
  const file = path.join(outDir, 'index.json');
  if (!fs.existsSync(file)) return { demos: [] };
  try {
    const parsed = JSON.parse(fs.readFileSync(file, 'utf8'));
    return Array.isArray(parsed.demos) ? parsed : { demos: [] };
  } catch {
    return { demos: [] };
  }
}

function generateCorpus(options, deps = {}) {
  const parser = deps.parser || parserAdapter;
  const generate = deps.generate || generateSyntheticGsiFromDemo;
  const writeFixture = deps.writeFixture || writeSyntheticFixture;
  const files = collectDemos(options);
  const outDir = path.resolve(options.out);
  const sessionsRoot = path.join(outDir, 'sessions');
  fs.mkdirSync(sessionsRoot, { recursive: true });
  const existing = readExistingIndex(outDir);
  const existingBySource = new Map((existing.demos || []).filter(d => d.sourcePath).map(d => [path.resolve(d.sourcePath), d]));
  const reservedSessionIds = new Set((existing.demos || []).map(d => path.basename(d.fixture || '')).filter(Boolean));
  const basenameCounts = new Map();
  for (const file of files) {
    const name = path.basename(file);
    basenameCounts.set(name, (basenameCounts.get(name) || 0) + 1);
  }
  const generated = [];
  const byKey = new Map();

  for (const file of files) {
    const basename = path.basename(file);
    const size = fs.statSync(file).size;
    const key = `${basename}:${size}`;
    if (byKey.has(key)) {
      const existingRecord = byKey.get(key);
      if (existingRecord.alsoSeenAt) existingRecord.alsoSeenAt.push(file);
      continue;
    }
    const record = {
      demo: basename,
      sourcePath: file,
      alsoSeenAt: [],
      map: null,
      mode: null,
      rounds: 0,
      localSteamId: null,
      side: null,
      payloadCount: 0,
      fixture: null,
      payloads: null,
      meta: null,
      synthetic: null,
      sampleSeconds: options.sampleSeconds,
      ...sourceMetadata(options.sourceKind),
      status: 'ok',
      warnings: [],
      verification: { status: 'not-run', reason: 'no matching live GSI capture' }
    };
    byKey.set(key, record);
    try {
      const prior = existingBySource.get(path.resolve(file));
      let sessionId = prior?.fixture ? path.basename(prior.fixture) : sanitizeSessionId(file);
      if (!prior && (basenameCounts.get(basename) > 1 || reservedSessionIds.has(sessionId))) {
        const suffix = crypto.createHash('sha256').update(file).digest('hex').slice(0, 8);
        sessionId = `${sessionId.slice(0, 119)}-${suffix}`;
      }
      reservedSessionIds.add(sessionId);
      const result = generate(file, {
        parser,
        localSteamId: options.player,
        sampleSeconds: options.sampleSeconds,
        baseTimeMs: options.baseTimeMs,
        tickrate: options.tickrate,
        sessionId,
        sourceKind: options.sourceKind
      });
      const fixtureDir = path.join(sessionsRoot, result.sessionId);
      writeFixture(fixtureDir, result);
      record.map = result.meta.mapName;
      record.mode = result.meta.mode;
      record.rounds = result.meta.roundsSeen;
      record.localSteamId = result.meta.localSteamId;
      record.side = result.meta.side;
      record.payloadCount = result.meta.payloadCount;
      if (result.meta.partialFragment) {
        record.partialFragment = true;
        record.firstDemoRound = result.meta.firstDemoRound;
        record.missingRounds = result.meta.missingRounds || [];
      }
      record.fixture = relativeTo(outDir, fixtureDir);
      record.payloads = relativeTo(outDir, path.join(fixtureDir, 'payloads.ndjson'));
      record.meta = relativeTo(outDir, path.join(fixtureDir, 'meta.json'));
      record.synthetic = relativeTo(outDir, path.join(fixtureDir, 'synthetic.json'));
      record.warnings = result.warnings || [];
      generated.push(record);
    } catch (error) {
      record.status = 'error';
      record.error = error && error.message ? error.message : String(error);
      record.warnings = [];
      generated.push(record);
    }
  }

  // Merge this run into the existing corpus instead of replacing unrelated sessions.
  const demos = [...(existing.demos || [])];
  for (const record of generated) {
    const index = demos.findIndex(
      d => (record.fixture && d.fixture === record.fixture) || (d.sourcePath && d.sourcePath === record.sourcePath)
    );
    if (index >= 0) demos[index] = record;
    else demos.push(record);
  }
  const errors = demos
    .filter(d => d.status === 'error')
    .map(d => ({
      demo: d.demo,
      sourcePath: d.sourcePath,
      error: d.error
    }));
  const index = {
    schema: 'synthetic-gsi-corpus-v1',
    synthetic: true,
    generatedAt: new Date().toISOString(),
    generator: {
      script: 'scripts/generate-gsi-corpus.js',
      parser: typeof parser.info === 'function' ? parser.info() : null
    },
    settings: {
      sampleSeconds: options.sampleSeconds,
      tickrate: options.tickrate,
      baseTimeMs: options.baseTimeMs,
      localPlayer: options.player || 'prefers captured owner SteamID when present, otherwise first sorted roster SteamID',
      ...sourceMetadata(options.sourceKind),
      cadenceNote:
        'Synthetic payloads sample demo ticks at sampleSeconds plus round/phase/bomb/round-transition/local-event moments; live captures include repeated heartbeats/extra updates.'
    },
    counts: {
      demosRequested: demos.length,
      demos: demos.length,
      ok: demos.filter(d => d.status === 'ok').length,
      errors: errors.length,
      payloads: demos.filter(d => d.status === 'ok').reduce((sum, d) => sum + (d.payloadCount || 0), 0),
      rounds: demos.filter(d => d.status === 'ok').reduce((sum, d) => sum + (d.rounds || 0), 0)
    },
    demos,
    errors
  };
  fs.writeFileSync(path.join(outDir, 'index.json'), `${JSON.stringify(index, null, 2)}\n`);
  return { index, outDir };
}

function formatSummary(index, outDir) {
  const lines = [
    `Synthetic GSI corpus: ${index.counts.ok}/${index.counts.demos} demo(s) generated, ` +
      `${index.counts.payloads} payloads, ${index.counts.rounds} rounds, ${index.counts.errors} error(s)`
  ];
  for (const demo of index.demos) {
    if (demo.status === 'ok') {
      lines.push(`  OK ${demo.demo} -> ${demo.fixture} (${demo.map}, ${demo.mode}, ${demo.rounds} rounds, ${demo.payloadCount} payloads)`);
    } else {
      lines.push(`  ERROR ${demo.demo}: ${demo.error}`);
    }
  }
  lines.push(`  index: ${path.join(outDir, 'index.json')}`);
  return lines.join('\n');
}

function main(argv = process.argv.slice(2)) {
  let options;
  try {
    options = parseArgs(argv);
    if (options.help) {
      console.log(USAGE);
      return 0;
    }
  } catch (error) {
    console.error(error.message);
    console.error(USAGE);
    return 2;
  }
  let result;
  try {
    result = generateCorpus(options);
  } catch (error) {
    console.error(error.message);
    return 2;
  }
  if (options.json) console.log(JSON.stringify(result.index, null, 2));
  else console.log(formatSummary(result.index, result.outDir));
  return result.index.counts.errors === 0 ? 0 : 1;
}

if (require.main === module) process.exit(main());

module.exports = { main, parseArgs, collectDemos, generateCorpus, formatSummary };
