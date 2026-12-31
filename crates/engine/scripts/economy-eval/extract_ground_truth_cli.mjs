#!/usr/bin/env node
// Thin cache-aware wrapper around the existing validate-economy-corpus.js
// ground-truth extractor. Writes per-demo ground-truth JSON + index.json into
// an EXPLICIT output directory (normally gitignored under eval/). Reused by
// the Rust harness `--extract-missing` path and usable standalone.
//
// Usage:
//   node crates/engine/scripts/economy-eval/extract_ground_truth_cli.mjs \
//     --out-dir <gt-dir> --demo <path.dem> [--demo ...] \
//     [--demos-dir <dir>] [--refresh]

import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '../../../..');
const { extractDemoGroundTruth } = require(path.join(ROOT, 'scripts', 'validate-economy-corpus.js'));

const EXTRACTOR_VERSION = 'economy-groundtruth-extractor-v1';

function sanitizeSlug(text) {
  return String(text)
    .replace(/\.dem$/i, '')
    .replace(/[^A-Za-z0-9_-]+/g, '_')
    .slice(0, 100);
}

function parseArgs(argv) {
  const args = { outDir: null, demos: [], demosDir: null, refresh: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`missing value for ${arg}`);
      return argv[++i];
    };
    if (arg === '--out-dir') args.outDir = path.resolve(next());
    else if (arg === '--demo') args.demos.push(path.resolve(next()));
    else if (arg === '--demos-dir') args.demosDir = path.resolve(next());
    else if (arg === '--refresh') args.refresh = true;
    else if (arg === '--help' || arg === '-h') args.help = true;
    else throw new Error(`unknown argument: ${arg}`);
  }
  return args;
}

function loadIndex(indexPath) {
  try {
    const parsed = JSON.parse(fs.readFileSync(indexPath, 'utf8'));
    if (parsed && Array.isArray(parsed.demos)) return parsed;
  } catch {}
  return { schema: 'economy-validation-ground-truth-v1', demos: [] };
}

function cacheEntryMatches(entry, stat, outPath) {
  if (!entry || !fs.existsSync(outPath)) return false;
  if (entry.extractorVersion && entry.extractorVersion !== EXTRACTOR_VERSION) return false;
  if (entry.sourceSize !== stat.size) return false;
  if (typeof entry.sourceMtimeMs === 'number' && Math.abs(entry.sourceMtimeMs - stat.mtimeMs) > 2) {
    return false;
  }
  return true;
}

function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    console.log('Usage: extract_ground_truth_cli.mjs --out-dir <dir> [--demo <file.dem>...] [--demos-dir <dir>] [--refresh]');
    return;
  }
  if (!args.outDir) throw new Error('--out-dir is required');
  let demoPaths = [...args.demos];
  if (args.demosDir) {
    for (const name of fs.readdirSync(args.demosDir).sort()) {
      if (/\.dem$/i.test(name)) demoPaths.push(path.join(args.demosDir, name));
    }
  }
  demoPaths = [...new Set(demoPaths)].sort();
  if (!demoPaths.length) throw new Error('no demos specified (--demo or --demos-dir)');
  fs.mkdirSync(args.outDir, { recursive: true });
  const indexPath = path.join(args.outDir, 'index.json');
  const index = loadIndex(indexPath);
  const bySlug = new Map((index.demos || []).map(entry => [entry.slug, entry]));
  let extracted = 0;
  let reused = 0;
  for (const demoPath of demoPaths) {
    if (!fs.existsSync(demoPath)) throw new Error(`demo not found: ${demoPath}`);
    const demo = path.basename(demoPath);
    const slug = sanitizeSlug(demo);
    const outPath = path.join(args.outDir, `${slug}.json`);
    const stat = fs.statSync(demoPath);
    const cached = bySlug.get(slug);
    if (!args.refresh && cacheEntryMatches(cached, stat, outPath)) {
      reused += 1;
      continue;
    }
    const started = Date.now();
    const gt = extractDemoGroundTruth(demoPath);
    fs.writeFileSync(outPath, JSON.stringify(gt));
    const entry = {
      slug,
      demo,
      sourcePath: demoPath,
      map: gt.demo?.map || null,
      rounds: gt.rounds.length,
      players: gt.demo?.players?.length || 0,
      sourceMtimeMs: stat.mtimeMs,
      sourceSize: stat.size,
      elapsedMs: Date.now() - started,
      extractorVersion: EXTRACTOR_VERSION
    };
    bySlug.set(slug, entry);
    extracted += 1;
  }
  index.schema = 'economy-validation-ground-truth-v1';
  index.demos = [...bySlug.values()].sort((a, b) => String(a.slug).localeCompare(String(b.slug)));
  fs.writeFileSync(indexPath, `${JSON.stringify(index, null, 2)}\n`);
  process.stdout.write(`${JSON.stringify({ ok: true, requested: demoPaths.length, extracted, reused, outDir: args.outDir })}\n`);
}

try {
  main();
} catch (err) {
  process.stderr.write(`${err.stack || String(err)}\n`);
  process.exit(1);
}
