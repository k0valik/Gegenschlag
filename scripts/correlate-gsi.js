#!/usr/bin/env node
// Correlate a synthetic demo-derived GSI fixture against a real captured GSI session.
//
// Aligns streams by round/game timeline (map.round completed-round semantics + round.phase +
// map.round_wins), not wall-clock time, and compares map/mode, round numbering, round winners,
// round_wins labels, team scores, loss-streak counters, bomb planted/exploded/defused, local player
// side/activity, round/map phase sets and end-of-round local match stats. Writes a machine-readable
// JSON report (optional --out) and can patch verification status in a corpus index.json (--index).
// Reads only local files; no network access; never modifies payload streams.
//
// Usage:
//   node scripts/correlate-gsi.js --synthetic eval/gsi-corpus/sessions/synthetic-match730_... \
//     --real eval/gsi-captures/20261229T210545709Z-e05664 \
//     --out eval/gsi-corpus/reports/dust2-e05664-correlation.json \
//     --index eval/gsi-corpus/index.json
const fs = require('fs');
const path = require('path');
const { correlateGsiFiles, formatCorrelationSummary } = require('../src/lib/gsiCorrelation');

const ROOT = path.resolve(__dirname, '..');
const DEFAULT_SYNTHETIC = path.join(ROOT, 'eval', 'gsi-corpus', 'sessions', 'synthetic-match730_003862422159674572850_1176476364_445');
const DEFAULT_REAL = path.join(ROOT, 'eval', 'gsi-captures', '20261229T210545709Z-e05664');
const USAGE =
  'Usage: node scripts/correlate-gsi.js [--synthetic <fixture-dir|payloads.ndjson>] [--real <capture-dir|payloads.ndjson>]\n' +
  '       [--out <report.json>] [--index <index.json>] [--local-steam-id <id>] [--strict] [--json]';

function parseArgs(argv) {
  const out = {
    synthetic: DEFAULT_SYNTHETIC,
    real: DEFAULT_REAL,
    out: null,
    index: null,
    localSteamId: null,
    strict: false,
    json: false,
    help: false
  };
  const need = (arg, value) => {
    if (value === undefined || value.startsWith('--')) throw new Error(`Missing value for ${arg}`);
    return value;
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') out.help = true;
    else if (arg === '--synthetic') out.synthetic = need(arg, argv[++i]);
    else if (arg === '--real') out.real = need(arg, argv[++i]);
    else if (arg === '--out') out.out = need(arg, argv[++i]);
    else if (arg === '--index') out.index = need(arg, argv[++i]);
    else if (arg === '--local-steam-id') out.localSteamId = need(arg, argv[++i]);
    else if (arg === '--strict') out.strict = true;
    else if (arg === '--json') out.json = true;
    else if (arg.startsWith('-')) throw new Error(`Unknown argument: ${arg}`);
    else throw new Error(`Unexpected argument: ${arg}`);
  }
  return out;
}

function readMeta(dirOrFile) {
  let dir = path.resolve(dirOrFile);
  try {
    if (fs.existsSync(dir) && fs.statSync(dir).isFile()) dir = path.dirname(dir);
  } catch {}
  try {
    return JSON.parse(fs.readFileSync(path.join(dir, 'meta.json'), 'utf8'));
  } catch {
    return null;
  }
}

function findSyntheticLocalSteamId(synthetic) {
  const meta = readMeta(synthetic);
  return meta?.localSteamId || null;
}

function patchIndex(indexPath, reportPath, report, syntheticInput) {
  const resolvedIndex = path.resolve(indexPath);
  const index = JSON.parse(fs.readFileSync(resolvedIndex, 'utf8'));
  const indexDir = path.dirname(resolvedIndex);
  const syntheticDir =
    fs.existsSync(path.resolve(syntheticInput)) && fs.statSync(path.resolve(syntheticInput)).isDirectory()
      ? path.resolve(syntheticInput)
      : path.dirname(path.resolve(syntheticInput));
  const relSynth = path.relative(indexDir, syntheticDir).split(path.sep).join('/');
  const entry = (index.demos || []).find(d => d.fixture && (d.fixture === relSynth || path.resolve(indexDir, d.fixture) === syntheticDir));
  if (!entry) throw new Error(`no index demo entry matches synthetic fixture ${syntheticInput}`);
  const reportAbs = path.resolve(reportPath);
  if (indexDir && reportAbs.startsWith(indexDir + path.sep)) {
    entry.verification = {
      status: 'verified-against-real-capture',
      realCapture: report.inputs?.real || null,
      correlationReport: path.relative(indexDir, reportAbs).split(path.sep).join('/'),
      summary: {
        matched: report.summary.totals.matched,
        mismatched: report.summary.totals.mismatched,
        compared: report.summary.totals.compared
      }
    };
  } else {
    entry.verification = {
      status: 'verified-against-real-capture',
      realCapture: report.inputs?.real || null,
      correlationReport: reportAbs,
      summary: {
        matched: report.summary.totals.matched,
        mismatched: report.summary.totals.mismatched,
        compared: report.summary.totals.compared
      }
    };
  }
  fs.writeFileSync(resolvedIndex, `${JSON.stringify(index, null, 2)}\n`);
  return entry;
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
  let report;
  try {
    const localSteamId = options.localSteamId || readMeta(options.real)?.localSteamId || findSyntheticLocalSteamId(options.synthetic);
    report = correlateGsiFiles({
      synthetic: options.synthetic,
      real: options.real,
      localSteamId
    });
  } catch (error) {
    console.error(error.message);
    return 2;
  }
  let patched = null;
  if (options.out) {
    const outPath = path.resolve(options.out);
    fs.mkdirSync(path.dirname(outPath), { recursive: true });
    fs.writeFileSync(outPath, `${JSON.stringify(report, null, 2)}\n`);
    report.reportPath = outPath;
    if (options.index) {
      try {
        patched = patchIndex(options.index, outPath, report, options.synthetic);
      } catch (error) {
        console.error(`failed to update index: ${error.message}`);
        return 2;
      }
    }
  } else if (options.index) {
    console.error('--index requires --out');
    return 2;
  }
  if (options.json) console.log(JSON.stringify(report, null, 2));
  else {
    console.log(formatCorrelationSummary(report));
    if (options.out) console.log(`  report: ${path.resolve(options.out)}`);
    if (patched) console.log(`  index updated: ${path.resolve(options.index)} (${patched.demo})`);
  }
  if (options.strict && report.summary.totals.mismatched > 0) return 1;
  return 0;
}

if (require.main === module) process.exit(main());

module.exports = { main, parseArgs, patchIndex };
