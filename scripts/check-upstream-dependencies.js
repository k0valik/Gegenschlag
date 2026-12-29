#!/usr/bin/env node
// Read-only upstream release watcher for the runtime binaries pinned in
// resources/runtime-dependencies/manifest.json. Never edits the manifest or downloads binaries.
// Intended for the scheduled upstream-watch workflow (and local maintainer runs).
//
// Usage:
//   node scripts/check-upstream-dependencies.js [--json report.json] [--markdown report.md]
//
// GITHUB_TOKEN is optional locally (recommended for API rate limits); the workflow supplies it.
'use strict';

const fs = require('fs');
const path = require('path');

const ROOT = path.resolve(__dirname, '..');
const MANIFEST = path.join(ROOT, 'resources', 'runtime-dependencies', 'manifest.json');
const manifest = JSON.parse(fs.readFileSync(MANIFEST, 'utf8'));
const token = process.env.GITHUB_TOKEN || '';
const args = process.argv.slice(2);

function argValue(name) {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : null;
}

function dep(id) {
  return (manifest.dependencies || []).find(item => item.id === id) || null;
}

function cleanVersion(value) {
  return String(value || '')
    .trim()
    .replace(/^v/i, '');
}

function parseSemver(value) {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:[-+].*)?$/.exec(cleanVersion(value));
  return m ? [Number(m[1]), Number(m[2]), Number(m[3])] : null;
}

function compareSemver(a, b) {
  const pa = parseSemver(a);
  const pb = parseSemver(b);
  if (!pa || !pb) return null;
  for (let i = 0; i < 3; i++) if (pa[i] !== pb[i]) return pb[i] > pa[i] ? 1 : -1;
  return 0;
}

// Only send the GitHub token to the exact public API origin: https, host api.github.com, default
// port, and no embedded credentials. A substring/prefix check would also accept lookalike hosts.
function isGithubApiUrl(url) {
  try {
    const parsed = new URL(url);
    return (
      parsed.protocol === 'https:' &&
      parsed.hostname === 'api.github.com' &&
      (parsed.port === '' || parsed.port === '443') &&
      parsed.username === '' &&
      parsed.password === ''
    );
  } catch {
    return false;
  }
}

function requestHeaders(url, headers = {}, authToken = token) {
  return {
    'User-Agent': 'gegenschlag-upstream-watch',
    Accept: 'application/vnd.github+json, application/json',
    ...(authToken && isGithubApiUrl(url) ? { Authorization: `Bearer ${authToken}` } : {}),
    ...headers
  };
}

async function fetchJson(url, headers = {}, options = {}) {
  const fetchImpl = options.fetch || fetch;
  const res = await fetchImpl(url, {
    headers: requestHeaders(url, headers, options.token === undefined ? token : options.token)
  });
  if (!res.ok) throw new Error(`HTTP ${res.status} for ${url}`);
  return res.json();
}

async function latestGithubRelease(repository, pattern = null) {
  if (pattern) {
    const releases = await fetchJson(`https://api.github.com/repos/${repository}/releases?per_page=50`);
    const release = (Array.isArray(releases) ? releases : []).find(item => pattern.test(String(item.tag_name || '')));
    if (!release) throw new Error(`no release matching ${pattern} for ${repository}`);
    return { tag: release.tag_name || release.name || '', url: release.html_url || '' };
  }
  const release = await fetchJson(`https://api.github.com/repos/${repository}/releases/latest`);
  return { tag: release.tag_name || release.name || '', url: release.html_url || '' };
}

async function latestGithubCommit(repository) {
  const commits = await fetchJson(`https://api.github.com/repos/${repository}/commits?per_page=1`);
  const first = Array.isArray(commits) ? commits[0] : null;
  return first?.sha ? { sha: first.sha, url: first.html_url || '' } : null;
}

async function checkGithubRelease(id, label, repository, current, compare = 'semver', releasePattern = null) {
  try {
    const latest = await latestGithubRelease(repository, releasePattern);
    const currentValue = String(current || '');
    const latestValue = latest.tag;
    let newer = false;
    if (compare === 'semver') {
      const cmp = compareSemver(currentValue, latestValue);
      newer = cmp === null ? cleanVersion(latestValue) !== cleanVersion(currentValue) : cmp > 0;
    } else {
      newer = cleanVersion(latestValue) !== cleanVersion(currentValue);
    }
    return { id, label, repository, current: currentValue, latest: latestValue, newer, url: latest.url, source: 'GitHub releases' };
  } catch (err) {
    return {
      id,
      label,
      repository,
      current: String(current || ''),
      latest: null,
      newer: false,
      error: String(err.message || err),
      source: 'GitHub releases'
    };
  }
}

async function checkNpm(id, label, packageName, current) {
  try {
    const latest = await fetchJson(`https://registry.npmjs.org/${encodeURIComponent(packageName)}/latest`);
    const latestValue = String(latest.version || '');
    const cmp = compareSemver(current, latestValue);
    return {
      id,
      label,
      repository: packageName,
      current: String(current || ''),
      latest: latestValue,
      newer: cmp !== null ? cmp > 0 : latestValue !== current,
      url: `https://www.npmjs.com/package/${packageName}`,
      source: 'npm registry'
    };
  } catch (err) {
    return {
      id,
      label,
      repository: packageName,
      current: String(current || ''),
      latest: null,
      newer: false,
      error: String(err.message || err),
      source: 'npm registry'
    };
  }
}

async function checkOcrCommit() {
  const item = dep('ocr-small');
  const repository = item?.pin?.repository || 'k0vaclanker/ocr-rs';
  const current = item?.pin?.commit || '';
  try {
    const latest = await latestGithubCommit(repository);
    const sha = latest?.sha || '';
    return {
      id: 'ocr-rs',
      label: 'OCR runtime fork (ocr-rs)',
      repository,
      current,
      latest: sha,
      newer: !!sha && !sha.startsWith(current) && !current.startsWith(sha),
      url: latest?.url || '',
      source: 'GitHub commits'
    };
  } catch (err) {
    return {
      id: 'ocr-rs',
      label: 'OCR runtime fork (ocr-rs)',
      repository,
      current,
      latest: null,
      newer: false,
      error: String(err.message || err),
      source: 'GitHub commits'
    };
  }
}

async function checkNode() {
  const helper = dep('recording-helper');
  const current = helper?.pin?.nodeVersion || helper?.pin?.version || '';
  try {
    const index = await fetchJson('https://nodejs.org/dist/index.json');
    const entries = (index || [])
      .map(entry => ({ version: cleanVersion(entry.version || ''), lts: !!entry.lts }))
      .filter(entry => parseSemver(entry.version));
    const currentParts = parseSemver(current);
    const sameMajor = currentParts
      ? entries
          .filter(entry => parseSemver(entry.version)[0] === currentParts[0])
          .sort((a, b) => compareSemver(a.version, b.version) || 0)[0]
      : null;
    const latestLts = entries.filter(entry => entry.lts).sort((a, b) => compareSemver(a.version, b.version) || 0)[0];
    const latest = sameMajor?.version || latestLts?.version || '';
    const cmp = compareSemver(current, latest);
    return {
      id: 'node',
      label: 'Recording helper Node.js',
      repository: 'nodejs/node',
      current,
      latest,
      newer: cmp !== null ? cmp > 0 : latest !== current,
      url: `https://nodejs.org/dist/v${latest}/`,
      source: 'nodejs.org'
    };
  } catch (err) {
    return {
      id: 'node',
      label: 'Recording helper Node.js',
      repository: 'nodejs/node',
      current,
      latest: null,
      newer: false,
      error: String(err.message || err),
      source: 'nodejs.org'
    };
  }
}

async function main() {
  const tasks = [];

  const hlae = dep('hlae');
  if (hlae)
    tasks.push(
      checkGithubRelease(
        'hlae',
        'HLAE (AdvancedFX)',
        hlae.pin?.repository || 'advancedfx/advancedfx',
        hlae.pin?.version || hlae.pin?.tag,
        'semver'
      )
    );

  const ffmpeg = dep('ffmpeg');
  if (ffmpeg)
    tasks.push(
      checkGithubRelease(
        'ffmpeg',
        'FFmpeg-Builds',
        ffmpeg.pin?.repository || 'FFmpeg-Builds/FFmpeg-Builds',
        ffmpeg.pin?.tag || ffmpeg.pin?.version,
        'tag',
        /^autobuild-/
      )
    );

  const geometry = dep('geometry');
  if (geometry)
    tasks.push(
      checkGithubRelease(
        'geometry',
        'awpy-data geometry',
        geometry.pin?.repository || 'pnxenopoulos/awpy-data',
        geometry.pin?.version || geometry.pin?.tag,
        'semver'
      )
    );

  const obs = dep('obs');
  if (obs) tasks.push(checkGithubRelease('obs', 'OBS Studio', 'obsproject/obs-studio', obs.pin?.version, 'semver'));

  const mnn = dep('ocr-mnn');
  if (mnn) tasks.push(checkGithubRelease('ocr-mnn', 'MNN runtime', mnn.pin?.repository || 'alibaba/MNN', mnn.pin?.version, 'semver'));

  const parser = dep('demoparser2');
  if (parser) tasks.push(checkNpm('demoparser2', '@laihoe/demoparser2', '@laihoe/demoparser2', parser.pin?.version));

  tasks.push(checkOcrCommit());
  tasks.push(checkNode());

  const results = await Promise.all(tasks);
  const updates = results.filter(item => item.newer);
  const errors = results.filter(item => item.error);
  const report = {
    schema: 1,
    generatedAt: new Date().toISOString(),
    manifest: path.relative(ROOT, MANIFEST),
    results,
    updates,
    errors
  };

  if (argValue('--json')) {
    const out = path.resolve(ROOT, argValue('--json'));
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, `${JSON.stringify(report, null, 2)}\n`);
  }

  const lines = [
    '## Upstream runtime dependency check',
    '',
    `Generated: ${report.generatedAt}`,
    '',
    '| Component | Current | Latest | Status | Source |',
    '| --- | --- | --- | --- | --- |',
    ...results.map(item => {
      const status = item.error ? `error: ${item.error}` : item.newer ? '**update available**' : 'up to date';
      return `| ${item.label} | \`${item.current || ''}\` | \`${item.latest || ''}\` | ${status} | ${item.source} |`;
    }),
    '',
    updates.length
      ? `**${updates.length} update(s) available** — update \`resources/runtime-dependencies/manifest.json\` (URL, size, SHA-256, layout), docs/notices, then run the full checks.`
      : 'All pinned runtime components are up to date.'
  ];
  if (errors.length) lines.push('', `**${errors.length} check(s) failed** — see errors above.`);
  const markdown = `${lines.join('\n')}\n`;
  if (argValue('--markdown')) {
    const out = path.resolve(ROOT, argValue('--markdown'));
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, markdown);
  }
  process.stdout.write(markdown);
}

if (require.main === module) {
  main().catch(err => {
    console.error(err);
    process.exit(1);
  });
}

module.exports = { isGithubApiUrl, requestHeaders, fetchJson };
