#!/usr/bin/env node
// Vision/OCR Stage 0 ground-truth extractor.
//
// Parses local CS2 `.dem` files in place through `src/lib/parserAdapter.js` and writes normalized
// per-demo facts plus a top-level index under a gitignored output root (default
// `eval/vision/ground-truth`). Links demos to synthetic GSI corpus sessions (eval/gsi-corpus) and
// real capture sessions (eval/gsi-captures/*/match-link.json). Records per-demo event/property
// availability, parser schema gaps, warnings and timings. Raw demos/player names/SteamIDs stay in
// local gitignored output; no network, no new dependencies, no OCR.
//
// Usage:
//   node scripts/vision-demo-groundtruth.js [--demo-dir <dir>] [--demo <file>]... \
//     [--out <dir>] [--corpus-index <file>] [--captures-dir <dir>] [--json]
// With no explicit --demo, every demo in --demo-dir is parsed (full rebuild).
// Explicit --demo file(s) parse only those demos and merge them into the existing
// index/output root, preserving unchanged demos' extracted facts and links.
const path = require('path');
const { extractGroundTruthCorpus, formatSummary } = require('../src/lib/visionGroundTruth');

const ROOT = path.resolve(__dirname, '..');
const USAGE =
  'Usage: node scripts/vision-demo-groundtruth.js [--demo-dir <dir>] [--demo <file>]...\n' +
  '       [--out <dir>] [--corpus-index <file>] [--captures-dir <dir>] [--json]\n' +
  'Reads .dem files in place via src/lib/parserAdapter.js; writes normalized JSON/JSONL + index.json\n' +
  'No --demo: full parse of --demo-dir. Explicit --demo(s): parse only those and merge into existing index.';

function parseArgs(argv) {
  const out = {
    demos: [],
    demoDirs: [],
    out: path.join(ROOT, 'eval', 'vision', 'ground-truth'),
    corpusIndex: path.join(ROOT, 'eval', 'gsi-corpus', 'index.json'),
    capturesDir: path.join(ROOT, 'eval', 'gsi-captures'),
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
    else if (arg === '--json') out.json = true;
    else if (arg === '--demo') out.demos.push(need(arg, argv[++i]));
    else if (arg === '--demo-dir') out.demoDirs.push(need(arg, argv[++i]));
    else if (arg === '--out') out.out = need(arg, argv[++i]);
    else if (arg === '--corpus-index') out.corpusIndex = need(arg, argv[++i]);
    else if (arg === '--captures-dir') out.capturesDir = need(arg, argv[++i]);
    else if (arg.startsWith('-')) throw new Error(`Unknown argument: ${arg}`);
    else out.demos.push(arg);
  }
  return out;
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
    result = extractGroundTruthCorpus({
      root: ROOT,
      demos: options.demos,
      demoDirs: options.demoDirs.length || options.demos.length ? options.demoDirs : [path.join(ROOT, 'demos')],
      outDir: path.resolve(options.out),
      corpusIndexPath: path.resolve(options.corpusIndex),
      capturesDir: path.resolve(options.capturesDir),
      mergeExisting: options.demos.length > 0
    });
  } catch (error) {
    console.error(error.message);
    return 2;
  }
  if (options.json) console.log(JSON.stringify(result.index, null, 2));
  else console.log(formatSummary(result.index, result.outDir));
  return result.index.counts.errors === 0 ? 0 : 1;
}

if (require.main === module) process.exit(main());

module.exports = { main, parseArgs, USAGE };
