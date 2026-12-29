const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const crypto = require('node:crypto');
const { EventEmitter } = require('node:events');
const { createElectronFetch } = require('../src/lib/electronFetchTransport');
const { createRuntimeDependencyStore } = require('../src/lib/runtimeDependencyStore');
const { createRuntimeDependencyDownloader } = require('../src/lib/runtimeDependencyDownload');

function makeFakeNet(handler) {
  const requests = [];
  return {
    requests,
    net: {
      request(options) {
        const req = new EventEmitter();
        req.options = options;
        req.aborted = false;
        req.abort = () => {
          req.aborted = true;
        };
        req.end = () => {
          handler(options, req, requests.length - 1);
        };
        requests.push(req);
        return req;
      }
    }
  };
}

function emitResponse(req, { statusCode, headers, chunks }) {
  const res = new EventEmitter();
  res.statusCode = statusCode;
  res.headers = headers || {};
  req.emit('response', res);
  setImmediate(() => {
    for (const chunk of chunks) res.emit('data', Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    res.emit('end');
  });
}

test('electron fetch returns synthetic redirect responses without losing the Location header', async () => {
  const location =
    'https://release-assets.githubusercontent.com/github-production-release-asset-13233158/98e44fcc' +
    '?rscd=attachment%3B+filename%3DOBS-Studio.deb&rsct=application%2Foctet-stream&sig=abc%2Fdef%3D';
  const fake = makeFakeNet((options, req) => {
    setImmediate(() => {
      req.emit('redirect', 302, 'GET', location, { Location: [location], 'content-type': ['text/html'] });
      // Real Electron net.request cancels manual redirects after the redirect event.
      req.emit('error', new Error('Redirect was cancelled'));
    });
  });
  const electronFetch = createElectronFetch({ net: fake.net });
  const res = await electronFetch('https://github.com/obsproject/obs-studio/releases/download/33.0.3/obs.deb', {
    method: 'GET',
    redirect: 'manual',
    headers: { 'User-Agent': 'gegenschlag' }
  });
  assert.equal(res.status, 302);
  assert.equal(res.ok, false);
  assert.equal(res.headers.get('location'), location);
  assert.equal(fake.requests[0].options.redirect, 'manual');
  assert.equal(fake.requests[0].options.headers['User-Agent'], 'gegenschlag');
  assert.equal(fake.requests[0].options.credentials, 'omit');
  assert.equal(fake.requests[0].aborted, true);
});

test('electron fetch streams final responses and rejects transport errors', async () => {
  const fake = makeFakeNet((options, req) => {
    if (options.url.endsWith('/final')) {
      emitResponse(req, {
        statusCode: 200,
        headers: { 'Content-Length': ['5'], 'Content-Type': ['application/octet-stream'] },
        chunks: ['he', 'llo']
      });
    } else {
      setImmediate(() => req.emit('error', new Error('network down')));
    }
  });
  const electronFetch = createElectronFetch({ net: fake.net });
  const res = await electronFetch('https://github.com/x/final', { method: 'GET', redirect: 'manual' });
  assert.equal(res.ok, true);
  assert.equal(res.status, 200);
  assert.equal(res.headers.get('content-length'), '5');
  assert.equal(await res.text(), 'hello');
  await assert.rejects(electronFetch('https://github.com/x/fail'), /network down/);
});

test('runtime downloader follows GitHub release redirects through the Electron transport and verifies bytes', async () => {
  const payload = Buffer.from('verified OBS payload');
  const digest = crypto.createHash('sha256').update(payload).digest('hex');
  const assetUrl = 'https://github.com/obsproject/obs-studio/releases/download/33.0.3/OBS-Studio-33.0.3-Windows-x64.zip';
  const cdnUrl =
    'https://release-assets.githubusercontent.com/github-production-release-asset-13233158/98e44fcc' +
    '?rscd=attachment%3B+filename%3DOBS-Studio-33.0.3-Windows-x64.zip&rsct=application%2Foctet-stream&sig=abc%2Fdef%3D';
  const fake = makeFakeNet((options, req) => {
    if (options.url === assetUrl) {
      setImmediate(() => {
        req.emit('redirect', 302, 'GET', cdnUrl, { Location: [cdnUrl] });
        req.emit('error', new Error('Redirect was cancelled'));
      });
    } else if (options.url === cdnUrl) {
      emitResponse(req, {
        statusCode: 200,
        headers: { 'content-length': [String(payload.length)], 'content-type': ['application/octet-stream'] },
        chunks: [payload.subarray(0, 7), payload.subarray(7)]
      });
    } else {
      setImmediate(() => req.emit('error', new Error(`unexpected request ${options.url}`)));
    }
  });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'demolab-electron-fetch-'));
  try {
    const store = createRuntimeDependencyStore({ userData: dir });
    const downloader = createRuntimeDependencyDownloader({
      store,
      fetchImpl: createElectronFetch({ net: fake.net })
    });
    const effective = {
      id: 'obs',
      title: 'OBS Studio',
      delivery: 'download',
      executor: 'builtin-download',
      origin: 'obs',
      tag: '33.0.3',
      repository: 'obsproject/obs-studio',
      version: '33.0.3',
      source: 'https://github.com/obsproject/obs-studio/releases/tag/33.0.3',
      license: 'GPL-2.0-or-later',
      managedDir: 'dependencies/obs',
      supported: true,
      download: {
        url: assetUrl,
        size: payload.length,
        sha256: digest,
        archive: 'file',
        fileName: 'OBS-Studio-33.0.3-Windows-x64.zip'
      }
    };
    const result = await downloader.downloadAndInstall(effective);
    assert.equal(result.ok, true);
    assert.equal(result.record.sha256, digest);
    assert.deepEqual(
      fake.requests.map(req => req.options.url),
      [assetUrl, cdnUrl]
    );
    assert.equal(
      fs.readFileSync(path.join(dir, 'dependencies', 'obs', 'OBS-Studio-33.0.3-Windows-x64.zip'), 'utf8'),
      payload.toString('utf8')
    );

    // A redirect to an untrusted host is rejected after the synthetic redirect response, before a
    // second request is issued.
    const evilFake = makeFakeNet((options, req) => {
      setImmediate(() => req.emit('redirect', 302, 'GET', 'https://evil.example/obs.zip', { Location: ['https://evil.example/obs.zip'] }));
    });
    const evilDownloader = createRuntimeDependencyDownloader({
      store,
      fetchImpl: createElectronFetch({ net: evilFake.net })
    });
    await assert.rejects(evilDownloader.downloadAndInstall(effective), error => {
      assert.equal(error.code, 'DOWNLOAD_REDIRECT_REJECTED');
      return true;
    });
    assert.equal(evilFake.requests.length, 1);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
