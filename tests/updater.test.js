const test = require('node:test');
const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { Updater, cmpVersion } = require('../src/lib/updater');
const { isValveReplayUrl, isSteamImageUrl, isGitHubReleaseAssetUrl } = require('../src/lib/networkPolicy');

const sha256 = data => crypto.createHash('sha256').update(data).digest('hex');

function releaseResponse({ digest, size }) {
  return new Response(
    JSON.stringify({
      tag_name: 'v1.1.0',
      body: 'Release notes',
      published_at: '2026-12-22T00:00:00Z',
      html_url: 'https://github.com/k0valik/Gegenschlag/releases/tag/v1.1.0',
      assets: [
        {
          name: 'Gegenschlag-Setup-1.1.0.exe',
          size,
          digest: digest === undefined ? undefined : `sha256:${digest}`,
          browser_download_url: 'https://github.com/k0valik/Gegenschlag/releases/download/v1.1.0/Gegenschlag-Setup-1.1.0.exe'
        }
      ]
    }),
    { status: 200, headers: { 'content-type': 'application/json' } }
  );
}

test('updater downloads and verifies the GitHub sha256 digest', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-updater-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const installer = Buffer.from('fake installer bytes');
  const digest = sha256(installer);
  const fetch = async url =>
    String(url).includes('/releases/latest')
      ? releaseResponse({ digest, size: installer.length, installer })
      : new Response(installer, { status: 200 });
  const updater = new Updater({ dir, version: '1.0.0', installed: true, fetch });
  const checked = await updater.check();
  assert.equal(checked.status, 'available');
  assert.equal(checked.latest, '1.1.0');
  const downloaded = await updater.download();
  assert.equal(downloaded.status, 'ready');
  assert.deepEqual(fs.readFileSync(path.join(dir, 'Gegenschlag-Setup-1.1.0.exe')), installer);
});

test('updater refuses a release without a SHA-256 digest', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-updater-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const installer = Buffer.from('fake installer bytes');
  const fetch = async url =>
    String(url).includes('/releases/latest')
      ? releaseResponse({ size: installer.length, installer })
      : new Response(installer, { status: 200 });
  const updater = new Updater({ dir, version: '1.0.0', installed: true, fetch });
  assert.equal((await updater.check()).status, 'available');
  await assert.rejects(() => updater.download(), /SHA-256/);
  assert.equal(updater.state().status, 'available');
  assert(!fs.existsSync(path.join(dir, 'Gegenschlag-Setup-1.1.0.exe')));
});

test('updater rejects a tampered installer', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-updater-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const expected = Buffer.from('expected installer');
  const tampered = Buffer.from('tampered installer');
  const fetch = async url =>
    String(url).includes('/releases/latest')
      ? releaseResponse({ digest: sha256(expected), size: expected.length, installer: expected })
      : new Response(tampered, { status: 200 });
  const updater = new Updater({ dir, version: '1.0.0', installed: true, fetch });
  await updater.check();
  await assert.rejects(() => updater.download(), /checksum/);
  assert.equal(updater.state().status, 'available');
  assert(!fs.existsSync(path.join(dir, 'Gegenschlag-Setup-1.1.0.exe')));
});

test('release versions compare numerically', () => {
  assert(cmpVersion('1.10.2', '1.9.7') > 0);
  assert(cmpVersion('1.0.0', '1.0.0') === 0);
  assert(cmpVersion('1.0.0', '1.0.1') < 0);
});

test('updater refuses an asset URL outside the exact GitHub release prefix', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-updater-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const installer = Buffer.from('fake installer bytes');
  const body = {
    tag_name: 'v1.1.0',
    html_url: 'https://github.com/k0valik/Gegenschlag/releases/tag/v1.1.0',
    assets: [
      {
        name: 'Gegenschlag-Setup-1.1.0.exe',
        size: installer.length,
        digest: 'sha256:' + sha256(installer),
        browser_download_url: 'https://github.com/evil/Gegenschlag/releases/download/v1.1.0/Gegenschlag-Setup-1.1.0.exe'
      }
    ]
  };
  const updater = new Updater({
    dir,
    version: '1.0.0',
    installed: true,
    fetch: async url =>
      String(url).includes('/releases/latest') ? new Response(JSON.stringify(body), { status: 200 }) : new Response(installer)
  });
  const state = await updater.check();
  assert.equal(state.status, 'error');
  assert.match(state.error, /official GitHub release/);
  assert.equal(
    isGitHubReleaseAssetUrl('https://github.com/k0valik/Gegenschlag/releases/download/v1.1.0/Gegenschlag-Setup-1.1.0.exe', {
      repo: 'k0valik/Gegenschlag',
      tag: 'v1.1.0',
      fileName: 'Gegenschlag-Setup-1.1.0.exe'
    }),
    true
  );
  assert.equal(
    isGitHubReleaseAssetUrl('https://github.com/k0valik/Gegenschlag/releases/download/v1.1.0/../bad.exe', {
      repo: 'k0valik/Gegenschlag',
      tag: 'v1.1.0',
      fileName: 'bad.exe'
    }),
    false
  );
});

test('updater refuses redirects off the GitHub release/CDN hosts', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-updater-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const installer = Buffer.from('fake installer bytes');
  const fetch = async url => {
    if (String(url).includes('/releases/latest')) return releaseResponse({ digest: sha256(installer), size: installer.length });
    if (String(url).includes('releases/download/'))
      return new Response(null, { status: 302, headers: { location: 'https://evil.example/Gegenschlag-Setup-1.1.0.exe' } });
    return new Response(installer, { status: 200 });
  };
  const updater = new Updater({ dir, version: '1.0.0', installed: true, fetch });
  assert.equal((await updater.check()).status, 'available');
  await assert.rejects(() => updater.download(), /untrusted host/);
});

test('network policy validates Valve replay and Steam image hosts', () => {
  assert.equal(isValveReplayUrl('https://replay207.valve.net/730/match730_1_2.dem'), true);
  assert.equal(isValveReplayUrl('http://replay207.valve.net/730/match730_1_2.dem'), false);
  assert.equal(isValveReplayUrl('https://replay207.valve.net.evil.example/730/x.dem'), false);
  assert.equal(isValveReplayUrl('https://evil.example/730/x.dem'), false);
  assert.equal(isSteamImageUrl('https://avatars.fastly.steamstatic.com/abc_full.jpg'), true);
  assert.equal(isSteamImageUrl('https://community.akamai.steamstatic.com/economy/image/x'), true);
  assert.equal(isSteamImageUrl('https://evil.example/avatar.jpg'), false);
  assert.equal(isSteamImageUrl('http://avatars.fastly.steamstatic.com/abc_full.jpg'), false);
});
