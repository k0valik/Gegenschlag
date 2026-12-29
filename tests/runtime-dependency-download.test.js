const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const zlib = require('node:zlib');
const crypto = require('node:crypto');
const { createRuntimeDependencyStore } = require('../src/lib/runtimeDependencyStore');
const {
  DEFAULT_LIMITS,
  INSTALL_MARKER,
  validateDownloadTarget,
  extractZipArchive,
  extractTarGzArchive,
  extractTarXzArchive,
  extractDebArchive,
  createRuntimeDependencyDownloader,
  isAllowedRedirectUrl,
  crc32
} = require('../src/lib/runtimeDependencyDownload');

const tempDir = prefix => fs.mkdtempSync(path.join(os.tmpdir(), prefix));
const sha256 = buf => crypto.createHash('sha256').update(buf).digest('hex');

function makeZip(entries, { comment = '' } = {}) {
  const chunks = [];
  const central = [];
  let offset = 0;
  for (const entry of entries) {
    const name = Buffer.from(entry.name, 'utf8');
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data || '');
    const method = entry.method ?? 0;
    const compressed = method === 8 ? zlib.deflateRawSync(data) : data;
    const crc = entry.crc ?? crc32(data);
    const flags = entry.flags ?? 0;
    const externalAttrs = entry.externalAttrs ?? 0;
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(flags, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    chunks.push(local, name, compressed);
    const cd = Buffer.alloc(46);
    cd.writeUInt32LE(0x02014b50, 0);
    cd.writeUInt16LE(20, 4);
    cd.writeUInt16LE(20, 6);
    cd.writeUInt16LE(flags, 8);
    cd.writeUInt16LE(method, 10);
    cd.writeUInt32LE(crc, 16);
    cd.writeUInt32LE(compressed.length, 20);
    cd.writeUInt32LE(data.length, 24);
    cd.writeUInt16LE(name.length, 28);
    cd.writeUInt16LE(0, 30);
    cd.writeUInt16LE(0, 32);
    cd.writeUInt16LE(0, 34);
    cd.writeUInt16LE(0, 36);
    cd.writeUInt32LE(externalAttrs, 38);
    cd.writeUInt32LE(offset, 42);
    central.push(cd, name);
    offset += 30 + name.length + compressed.length;
  }
  const cdBuf = Buffer.concat(central);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(cdBuf.length, 12);
  end.writeUInt32LE(offset, 16);
  end.writeUInt16LE(Buffer.byteLength(comment), 20);
  return Buffer.concat([...chunks, cdBuf, end, Buffer.from(comment)]);
}

function tarHeader({ name, size, type = '0', mode = 0o644, linkname = '' }) {
  const header = Buffer.alloc(512);
  header.write(name, 0, Math.min(100, Buffer.byteLength(name)), 'utf8');
  header.write(`${mode.toString(8).padStart(7, '0')}\0`, 100, 8, 'latin1');
  header.write('0000000\0', 108, 8, 'latin1');
  header.write('0000000\0', 116, 8, 'latin1');
  header.write(`${size.toString(8).padStart(11, '0')}\0`, 124, 12, 'latin1');
  header.write('00000000000\0', 136, 12, 'latin1');
  header.fill(0x20, 148, 156);
  header.write(type, 156, 1, 'latin1');
  if (linkname) header.write(linkname, 157, Math.min(100, Buffer.byteLength(linkname)), 'utf8');
  header.write('ustar\0', 257, 6, 'latin1');
  header.write('00', 263, 2, 'latin1');
  let sum = 0;
  for (let i = 0; i < 512; i++) sum += header[i];
  header.write(`${sum.toString(8).padStart(6, '0')}\0 `, 148, 8, 'latin1');
  return header;
}

function makeTar(entries) {
  const chunks = [];
  for (const entry of entries) {
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data || '');
    const name = entry.name;
    if (entry.type === '5') {
      chunks.push(tarHeader({ name, size: 0, type: '5', mode: 0o755 }));
      continue;
    }
    if (entry.type === '2') {
      chunks.push(tarHeader({ name, size: 0, type: '2', mode: 0o777, linkname: entry.linkname || '' }));
      continue;
    }
    chunks.push(tarHeader({ name, size: data.length, type: entry.type || '0', mode: entry.mode || 0o644 }));
    if (data.length) chunks.push(data);
    const pad = (512 - (data.length % 512)) % 512;
    if (pad) chunks.push(Buffer.alloc(pad));
  }
  chunks.push(Buffer.alloc(1024));
  return Buffer.concat(chunks);
}

function makeTarGz(entries) {
  return zlib.gzipSync(makeTar(entries));
}

function makeArEntry(name, data) {
  const header = Buffer.alloc(60, 0x20);
  header.write(name.padEnd(16, ' '), 0, 16, 'latin1');
  header.write('0'.padEnd(12, ' '), 16, 12, 'latin1');
  header.write('0'.padEnd(6, ' '), 28, 6, 'latin1');
  header.write('0'.padEnd(6, ' '), 34, 6, 'latin1');
  header.write('100644'.padEnd(8, ' '), 40, 8, 'latin1');
  header.write(String(data.length).padEnd(10, ' '), 48, 10, 'latin1');
  header.write('`\n', 58, 2, 'latin1');
  return Buffer.concat([header, data, data.length % 2 ? Buffer.from('\n') : Buffer.alloc(0)]);
}

function makeDeb(dataName, dataPayload) {
  return Buffer.concat([
    Buffer.from('!<arch>\n', 'latin1'),
    makeArEntry('debian-binary', Buffer.from('2.0\n')),
    makeArEntry('control.tar', Buffer.alloc(0)),
    makeArEntry(dataName, dataPayload)
  ]);
}

function fixtureEffective(payload, overrides = {}) {
  const { download: downloadOverrides, ...rest } = overrides;
  const download = {
    url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip',
    size: payload.length,
    sha256: sha256(payload),
    archive: 'zip',
    files: ['de_dust2.mesh'],
    ...(downloadOverrides || {})
  };
  return {
    id: 'geometry',
    title: 'Map collision geometry',
    delivery: 'download',
    executor: 'builtin-download',
    origin: 'awpy-data',
    tag: '2000955',
    repository: 'pnxenopoulos/awpy-data',
    version: '2000955',
    source: 'https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955',
    license: 'MIT',
    managedDir: 'geometry',
    supported: true,
    download,
    ...rest
  };
}

function response(body, { status = 200, headers = {} } = {}) {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: name => headers[String(name).toLowerCase()] ?? null },
    arrayBuffer: async () => (Buffer.isBuffer(body) ? body : Buffer.from(body))
  };
}

function makeDownloader({ userData, payload, fetchImpl, limits, decompressXz, decompressZstd } = {}) {
  const dir = userData || tempDir('demolab-dep-download-');
  const store = createRuntimeDependencyStore({ userData: dir });
  const calls = [];
  const transport =
    fetchImpl === undefined
      ? async (url, init) => {
          calls.push({ url, init });
          return response(payload);
        }
      : async (url, init) => {
          calls.push({ url, init });
          return fetchImpl(url, init);
        };
  const downloader = createRuntimeDependencyDownloader({
    store,
    fetchImpl: fetchImpl === null ? null : transport,
    limits,
    decompressXz,
    decompressZstd,
    clock: () => 1700000000000
  });
  return { dir, store, downloader, calls, cleanup: () => fs.rmSync(dir, { recursive: true, force: true }) };
}

test('verified download installs a safe zip atomically with a provenance marker and cleans staging', async () => {
  const payload = makeZip([
    { name: 'de_dust2.mesh', data: 'mesh-dust2', method: 8 },
    { name: 'de_mirage.mesh', data: 'mesh-mirage' },
    { name: 'nested/', data: '' },
    { name: 'nested/info.txt', data: 'hello' }
  ]);
  const h = makeDownloader({ payload });
  try {
    const effective = fixtureEffective(payload);
    const progress = [];
    const logs = [];
    const result = await h.downloader.downloadAndInstall(effective, {
      manifestRelease: '1.0.1',
      onProgress: p => progress.push(p),
      onLog: msg => logs.push(msg)
    });
    assert.equal(result.ok, true);
    assert.equal(h.calls.length, 1);
    assert.equal(h.calls[0].init.redirect, 'manual');
    assert.equal(h.calls[0].init.headers['User-Agent'], 'gegenschlag');
    const finalDir = path.join(h.dir, 'geometry');
    assert.equal(result.managed.path, finalDir);
    assert.equal(fs.readFileSync(path.join(finalDir, 'de_dust2.mesh'), 'utf8'), 'mesh-dust2');
    assert.equal(fs.readFileSync(path.join(finalDir, 'nested', 'info.txt'), 'utf8'), 'hello');
    assert.equal(fs.existsSync(path.join(finalDir, INSTALL_MARKER)), true);
    const marker = JSON.parse(fs.readFileSync(path.join(finalDir, INSTALL_MARKER), 'utf8'));
    assert.equal(marker.id, 'geometry');
    assert.equal(marker.version, '2000955');
    assert.equal(marker.sha256, sha256(payload));
    assert.equal(marker.size, payload.length);
    assert.equal(marker.manifestRelease, '1.0.1');
    assert.equal(marker.installedAt, 1700000000000);
    assert.equal(h.store.record('geometry'), null, 'manager owns install records');
    assert.equal(fs.existsSync(h.store.tempRoot) ? fs.readdirSync(h.store.tempRoot).length : 0, 0, 'temp staging cleaned');
    assert.ok(progress.some(p => p.phase === 'downloading' && p.progress > 0));
    assert.ok(progress.some(p => p.phase === 'verifying'));
    assert.ok(progress.some(p => p.phase === 'extracting'));
    assert.ok(progress.some(p => p.phase === 'installing' && p.progress === 1));
    assert.ok(logs.some(line => /downloading Map collision geometry/.test(line)));
    assert.ok(logs.some(line => /verified Map collision geometry/.test(line)));

    // A second install replaces the previous folder only after everything succeeded.
    fs.writeFileSync(path.join(finalDir, 'stale.txt'), 'old');
    const changed = makeZip([{ name: 'de_dust2.mesh', data: 'mesh-v2' }]);
    const h2 = makeDownloader({ userData: h.dir, payload: changed });
    const again = await h2.downloader.downloadAndInstall(fixtureEffective(changed));
    assert.equal(again.ok, true);
    assert.equal(fs.readFileSync(path.join(finalDir, 'de_dust2.mesh'), 'utf8'), 'mesh-v2');
    assert.equal(fs.existsSync(path.join(finalDir, 'stale.txt')), false);
  } finally {
    h.cleanup();
  }
});

test('download verification rejects checksum, size and transport mismatches without touching the existing install', async () => {
  const goodPayload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const h = makeDownloader({ payload: goodPayload });
  try {
    const existing = path.join(h.dir, 'geometry');
    fs.mkdirSync(existing, { recursive: true });
    fs.writeFileSync(path.join(existing, 'de_dust2.mesh'), 'existing-local-cache');
    const badSha = fixtureEffective(goodPayload, { download: { sha256: 'a'.repeat(64) } });
    await assert.rejects(h.downloader.downloadAndInstall(badSha), error => {
      assert.equal(error.code, 'DOWNLOAD_CHECKSUM_MISMATCH');
      assert.match(error.message, /checksum mismatch/i);
      return true;
    });
    assert.equal(fs.readFileSync(path.join(existing, 'de_dust2.mesh'), 'utf8'), 'existing-local-cache');

    const badSize = fixtureEffective(goodPayload, { download: { size: goodPayload.length + 1 } });
    await assert.rejects(h.downloader.downloadAndInstall(badSize), error => {
      assert.equal(error.code, 'DOWNLOAD_SIZE_MISMATCH');
      return true;
    });

    const truncated = makeDownloader({
      userData: h.dir,
      fetchImpl: () => response(goodPayload.subarray(0, 5), { headers: { 'content-length': String(goodPayload.length) } })
    });
    await assert.rejects(truncated.downloader.downloadAndInstall(fixtureEffective(goodPayload)), error => {
      assert.equal(error.code, 'DOWNLOAD_SIZE_MISMATCH');
      return true;
    });
    assert.equal(fs.readFileSync(path.join(existing, 'de_dust2.mesh'), 'utf8'), 'existing-local-cache');

    const httpError = makeDownloader({ userData: h.dir, fetchImpl: () => response('nope', { status: 503 }) });
    await assert.rejects(httpError.downloader.downloadAndInstall(fixtureEffective(goodPayload)), error => {
      assert.equal(error.code, 'DOWNLOAD_HTTP_ERROR');
      return true;
    });
    assert.equal(fs.existsSync(h.store.tempRoot) ? fs.readdirSync(h.store.tempRoot).length : 0, 0);
  } finally {
    h.cleanup();
  }
});

test('download target validation enforces allowlist origin, pinned URL, size, SHA-256 and layout', () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const good = fixtureEffective(payload);
  assert.equal(validateDownloadTarget(good), good);
  const cases = [
    [{ origin: 'evil' }, /Unknown official origin/],
    [{ repository: 'someone/else' }, /Pinned repository/],
    [{ tag: 'latest' }, /official pinned origin prefix/],
    [
      { download: { ...good.download, url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/../../evil.zip' } },
      /official pinned origin prefix/
    ],
    [
      { download: { ...good.download, url: 'https://github.com/pnxenopoulos/awpy-data/releases/latest/geometry.zip' } },
      /official pinned origin prefix/
    ],
    [
      { download: { ...good.download, url: 'http://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip' } },
      /official pinned origin prefix/
    ],
    [{ download: { ...good.download, size: 0 } }, /positive integer/],
    [{ download: { ...good.download, sha256: 'abc' } }, /exact lowercase hex/],
    [{ download: { ...good.download, sha256: '0'.repeat(64) } }, /exact lowercase hex/],
    [{ download: { ...good.download, archive: 'rar' } }, /Unsupported archive type/],
    [{ download: { ...good.download, files: ['../evil.mesh'] } }, /safe required files/],
    [{ managedDir: '../outside' }, /safe managed directory/],
    [{ delivery: 'bundled' }, /not a built-in download/],
    [{ supported: false }, /not available on this OS/]
  ];
  for (const [patch, pattern] of cases) {
    assert.throws(
      () => validateDownloadTarget({ ...good, ...patch, download: { ...good.download, ...(patch.download || {}) } }),
      error => error.code === 'DOWNLOAD_TARGET_INVALID' && pattern.test(error.message),
      JSON.stringify(patch)
    );
  }
  const checksumMeta = {
    type: 'sha256-list',
    url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/checksums.sha256',
    file: 'geometry.zip'
  };
  const signatureMeta = {
    type: 'pgp-detached',
    url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip.asc'
  };
  const verifiedGood = fixtureEffective(payload, {
    download: { ...good.download, checksums: checksumMeta, signature: signatureMeta }
  });
  assert.equal(validateDownloadTarget(verifiedGood), verifiedGood);
  const metadataCases = [
    [{ checksums: { ...checksumMeta, type: 'md5-list' } }, /checksums metadata\.type must be one of/],
    [
      { checksums: { ...checksumMeta, url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/other/checksums.sha256' } },
      /official pinned origin prefix/
    ],
    [
      { checksums: { ...checksumMeta, url: 'http://github.com/pnxenopoulos/awpy-data/releases/download/2000955/checksums.sha256' } },
      /exact https URL/
    ],
    [{ checksums: { ...checksumMeta, file: '../geometry.zip' } }, /checksums metadata\.file must be a safe/],
    [{ signature: { ...signatureMeta, type: 'sigstore' } }, /signature metadata\.type must be one of/],
    [
      { signature: { ...signatureMeta, url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/other/geometry.zip.asc' } },
      /official pinned origin prefix/
    ],
    [{ signature: { ...signatureMeta, keyFingerprint: 'not-a-fingerprint' } }, /keyFingerprint must be/]
  ];
  for (const [patch, pattern] of metadataCases) {
    assert.throws(
      () => validateDownloadTarget({ ...good, download: { ...good.download, ...patch } }),
      error => error.code === 'DOWNLOAD_TARGET_INVALID' && pattern.test(error.message),
      JSON.stringify(patch)
    );
  }
  const fileGood = fixtureEffective(payload, {
    managedDir: 'obs',
    download: { ...good.download, archive: 'file', fileName: 'tool.bin', files: ['tool.bin'] }
  });
  delete fileGood.download.root;
  delete fileGood.download.executable;
  assert.equal(validateDownloadTarget(fileGood), fileGood);
  assert.throws(() => validateDownloadTarget({ ...fileGood, download: { ...fileGood.download, fileName: '../x' } }), /safe plain fileName/);
});

test('upstream checksum metadata is fetched from the pinned origin and must equal the pinned SHA-256 before download', async () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const digest = sha256(payload);
  const checksumsUrl = 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/checksums.sha256';
  const assetUrl = 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip';
  const effectiveWith = meta => fixtureEffective(payload, { download: { checksums: { type: 'sha256-list', url: checksumsUrl, ...meta } } });

  // Explicit declared entry name wins; the checksum list is fetched before the asset through the
  // normal pinned-origin/redirect validation and the provenance marker records the verification.
  const ok = makeDownloader({
    payload,
    fetchImpl: async url => {
      if (url === checksumsUrl) {
        return response(Buffer.from(`# upstream list\n${'0'.repeat(64)}  other.zip\n${digest}  geometry.zip\n`));
      }
      if (url === assetUrl) return response(payload);
      throw new Error(`unexpected fetch ${url}`);
    }
  });
  try {
    const logs = [];
    const result = await ok.downloader.downloadAndInstall(effectiveWith({ file: 'geometry.zip' }), {
      onLog: message => logs.push(message)
    });
    assert.equal(result.ok, true);
    assert.deepEqual(
      ok.calls.map(call => call.url),
      [checksumsUrl, assetUrl]
    );
    assert.equal(ok.calls[0].init.redirect, 'manual');
    const marker = JSON.parse(fs.readFileSync(path.join(ok.dir, 'geometry', INSTALL_MARKER), 'utf8'));
    assert.deepEqual(marker.verification.checksums, {
      type: 'sha256-list',
      url: checksumsUrl,
      file: 'geometry.zip',
      sha256: digest,
      verified: true
    });
    assert.equal(result.record.verification.checksums.verified, true);
    assert.ok(logs.some(line => /verified upstream checksum entry/.test(line)));
  } finally {
    ok.cleanup();
  }

  // Omitting `file` defaults to the downloaded asset basename from the pinned URL.
  const byBasename = makeDownloader({
    payload,
    fetchImpl: async url => {
      if (url === checksumsUrl) return response(Buffer.from(`${digest} *geometry.zip\n`));
      return response(payload);
    }
  });
  try {
    const result = await byBasename.downloader.downloadAndInstall(effectiveWith({}));
    assert.equal(result.ok, true);
    const marker = JSON.parse(fs.readFileSync(path.join(byBasename.dir, 'geometry', INSTALL_MARKER), 'utf8'));
    assert.equal(marker.verification.checksums.file, 'geometry.zip');
  } finally {
    byBasename.cleanup();
  }

  // Every fetch/parse/missing/mismatch failure fails closed before the asset download or extraction
  // and leaves an existing managed installation untouched.
  const dir = tempDir('demolab-dep-upstream-checksums-');
  const existing = path.join(dir, 'geometry');
  fs.mkdirSync(existing, { recursive: true });
  fs.writeFileSync(path.join(existing, 'de_dust2.mesh'), 'existing-local-cache');
  try {
    const failures = [
      {
        fetch: async () => response(Buffer.from(`${'f'.repeat(64)}  geometry.zip\n`)),
        code: 'DOWNLOAD_UPSTREAM_CHECKSUM_MISMATCH',
        pattern: /does not match the manifest-pinned SHA-256/
      },
      {
        fetch: async () => response(Buffer.from(`${digest}  other.zip\n`)),
        code: 'DOWNLOAD_UPSTREAM_CHECKSUM_MISSING',
        pattern: /no entry for geometry\.zip/
      },
      {
        fetch: async () => response(Buffer.from('not a checksum line\n')),
        code: 'DOWNLOAD_UPSTREAM_CHECKSUM_INVALID',
        pattern: /could not be parsed/
      },
      {
        fetch: async () => response(Buffer.from('# only comments\n')),
        code: 'DOWNLOAD_UPSTREAM_CHECKSUM_INVALID',
        pattern: /could not be parsed/
      },
      {
        fetch: async () => response('nope', { status: 500 }),
        code: 'DOWNLOAD_HTTP_ERROR',
        pattern: /HTTP 500/
      },
      {
        fetch: async () => response('', { status: 302, headers: { location: 'https://evil.example/checksums.sha256' } }),
        code: 'DOWNLOAD_REDIRECT_REJECTED',
        pattern: /allowlisted host/
      }
    ];
    for (const item of failures) {
      let assetFetches = 0;
      const h = makeDownloader({
        userData: dir,
        payload,
        fetchImpl: async (url, init) => {
          if (url === assetUrl) {
            assetFetches += 1;
            return response(payload);
          }
          assert.equal(url, checksumsUrl);
          return item.fetch(url, init);
        }
      });
      await assert.rejects(h.downloader.downloadAndInstall(effectiveWith({ file: 'geometry.zip' })), error => {
        assert.equal(error.code, item.code);
        assert.match(error.message, item.pattern);
        return true;
      });
      assert.equal(assetFetches, 0, 'asset must not be fetched after checksum verification failure');
      assert.equal(h.calls.length, 1);
      assert.equal(fs.readFileSync(path.join(existing, 'de_dust2.mesh'), 'utf8'), 'existing-local-cache');
      assert.equal(
        fs.existsSync(path.join(dir, 'dependencies', '.tmp')) ? fs.readdirSync(path.join(dir, 'dependencies', '.tmp')).length : 0,
        0
      );
    }
    // The checksum list parser also rejects conflicting duplicates for the same entry.
    const conflict = makeDownloader({
      userData: dir,
      payload,
      fetchImpl: async () => response(Buffer.from(`${digest}  geometry.zip\n${'e'.repeat(64)}  geometry.zip\n`))
    });
    await assert.rejects(conflict.downloader.downloadAndInstall(effectiveWith({ file: 'geometry.zip' })), error => {
      assert.equal(error.code, 'DOWNLOAD_UPSTREAM_CHECKSUM_INVALID');
      assert.match(error.message, /Conflicting checksum entries/);
      return true;
    });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('detached signature metadata is reported as inspection-only and never pretends to be verified', async () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const signatureUrl = 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip.asc';
  const assetUrl = 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip';
  const h = makeDownloader({
    payload,
    fetchImpl: async url => {
      if (url === assetUrl) return response(payload);
      throw new Error(`signature metadata must not trigger a signature fetch: ${url}`);
    }
  });
  try {
    const logs = [];
    const effective = fixtureEffective(payload, {
      download: { signature: { type: 'pgp-detached', url: signatureUrl } }
    });
    const result = await h.downloader.downloadAndInstall(effective, { onLog: message => logs.push(message) });
    assert.equal(result.ok, true);
    assert.deepEqual(
      h.calls.map(call => call.url),
      [assetUrl]
    );
    const marker = JSON.parse(fs.readFileSync(path.join(h.dir, 'geometry', INSTALL_MARKER), 'utf8'));
    assert.equal(marker.verification.signature.type, 'pgp-detached');
    assert.equal(marker.verification.signature.url, signatureUrl);
    assert.equal(marker.verification.signature.verified, false);
    assert.equal(marker.verification.signature.status, 'metadata-only');
    assert.match(marker.verification.signature.reason, /not cryptographically verified/i);
    assert.equal(result.record.verification.signature.verified, false);
    assert.ok(logs.some(line => /not cryptographically verified/.test(line)));
  } finally {
    h.cleanup();
  }
});

test('redirects are followed only to trusted origin hosts, without losing pinned verification', async () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const effective = fixtureEffective(payload);
  const redirect = location => response('', { status: 302, headers: { location } });
  const h = makeDownloader({
    payload,
    fetchImpl: (url, init) => {
      if (url.endsWith('/geometry.zip')) {
        assert.equal(init.redirect, 'manual');
        return redirect('https://release-assets.githubusercontent.com/github-production-release-asset-2e65be/123?token=abc');
      }
      return response(payload);
    }
  });
  try {
    const result = await h.downloader.downloadAndInstall(effective);
    assert.equal(result.ok, true);
    assert.equal(h.calls.length, 2);
    assert.match(h.calls[1].url, /^https:\/\/release-assets\.githubusercontent\.com\//);
  } finally {
    h.cleanup();
  }

  const evil = makeDownloader({ payload, fetchImpl: () => redirect('https://evil.example/geometry.zip') });
  try {
    await assert.rejects(evil.downloader.downloadAndInstall(effective), error => {
      assert.equal(error.code, 'DOWNLOAD_REDIRECT_REJECTED');
      return true;
    });
  } finally {
    evil.cleanup();
  }

  const downgrade = makeDownloader({ payload, fetchImpl: () => redirect('http://release-assets.githubusercontent.com/x') });
  try {
    await assert.rejects(downgrade.downloader.downloadAndInstall(effective), /allowlisted host/);
  } finally {
    downgrade.cleanup();
  }

  const loop = makeDownloader({
    payload,
    fetchImpl: () => redirect('https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip')
  });
  try {
    await assert.rejects(loop.downloader.downloadAndInstall(effective), error => {
      assert.equal(error.code, 'DOWNLOAD_REDIRECT_REJECTED');
      assert.match(error.message, /Too many redirects/);
      return true;
    });
  } finally {
    loop.cleanup();
  }

  const latest = makeDownloader({
    payload,
    fetchImpl: () => redirect('https://github.com/pnxenopoulos/awpy-data/releases/download/latest/geometry.zip')
  });
  try {
    await assert.rejects(latest.downloader.downloadAndInstall(effective), /allowlisted host/);
  } finally {
    latest.cleanup();
  }
});

test('zip extraction rejects path traversal, absolute paths, symlinks, encryption, bombs and corrupt entries', async () => {
  const tryExtract = (payload, limits) => {
    const dir = tempDir('demolab-dep-zip-');
    const dest = path.join(dir, 'out');
    try {
      return extractZipArchive(payload, dest, { limits });
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  };
  const unsafeEntries = [
    [{ name: '../evil.mesh', data: 'x' }, /Unsafe archive entry path/],
    [{ name: 'a/../../evil.mesh', data: 'x' }, /Unsafe archive entry path/],
    [{ name: '/etc/passwd', data: 'x' }, /Unsafe archive entry path/],
    [{ name: 'C:/evil.mesh', data: 'x' }, /Unsafe archive entry path/],
    [{ name: 'dir\\evil.mesh', data: 'x' }, /Unsafe archive entry path/],
    [{ name: 'nul', data: 'x' }, /Unsafe archive entry path/],
    [{ name: '.demolab-install.json', data: 'x' }, /Unsafe archive entry path/],
    [{ name: 'link', data: 'target', externalAttrs: (0o120777 << 16) >>> 0 }, /Symlink entries are not allowed/],
    [{ name: 'dev', data: 'x', externalAttrs: (0o020666 << 16) >>> 0 }, /Special file entries/],
    [{ name: 'secret.mesh', data: 'x', flags: 1 }, /Encrypted zip entries/],
    [{ name: 'a.mesh', data: 'x', method: 12 }, /Unsupported zip compression method/],
    [{ name: 'badcrc.mesh', data: 'x', crc: 1234 }, /checksum mismatch/]
  ];
  for (const [entry, pattern] of unsafeEntries) {
    const zip = makeZip([entry]);
    assert.throws(() => tryExtract(zip), pattern, JSON.stringify(entry));
  }
  const duplicate = makeZip([
    { name: 'a.mesh', data: '1' },
    { name: 'a.mesh', data: '2' }
  ]);
  assert.throws(() => tryExtract(duplicate), /Duplicate archive entry/);

  // Compression ratio bomb and explicit size/count limits.
  const bomb = makeZip([{ name: 'bomb.mesh', data: Buffer.alloc(1024 * 64), method: 8 }]);
  assert.throws(() => tryExtract(bomb, { maxCompressionRatio: 5 }), /compression ratio/);
  const big = makeZip([{ name: 'big.mesh', data: Buffer.alloc(2048) }]);
  assert.throws(() => tryExtract(big, { maxEntryBytes: 1024 }), /entry exceeds the size limit/);
  assert.throws(() => tryExtract(big, { maxTotalBytes: 1024 }), /total uncompressed size limit/);
  assert.throws(() => tryExtract(big, { maxEntries: 0 }), /too many entries/);
  assert.throws(
    () => tryExtract(Buffer.from('not a zip at all, definitely not')),
    error => error.code === 'DOWNLOAD_ARCHIVE_INVALID'
  );
});

test('tar.gz extraction is safe, strips the manifest root and rejects links/traversal/size bombs', async () => {
  const tarGz = makeTarGz([
    { name: 'tool-1.0/', type: '5' },
    { name: 'tool-1.0/bin/', type: '5' },
    { name: 'tool-1.0/bin/tool', data: '#!/bin/sh\necho ok\n', mode: 0o755 },
    { name: 'tool-1.0/LICENSE.txt', data: 'MIT' }
  ]);
  const effective = fixtureEffective(tarGz, {
    id: 'tar-tool',
    managedDir: 'dependencies/tar-tool',
    download: {
      url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip',
      size: tarGz.length,
      sha256: sha256(tarGz),
      archive: 'tar.gz',
      root: 'tool-1.0',
      executable: 'bin/tool',
      files: ['bin/tool', 'LICENSE.txt']
    }
  });
  const h = makeDownloader({ payload: tarGz });
  try {
    const result = await h.downloader.downloadAndInstall(effective);
    const root = path.join(h.dir, 'dependencies', 'tar-tool');
    assert.equal(result.managed.path, root);
    assert.equal(fs.readFileSync(path.join(root, 'LICENSE.txt'), 'utf8'), 'MIT');
    assert.equal(fs.existsSync(path.join(root, 'bin', 'tool')), true);
    if (process.platform !== 'win32') assert.equal(fs.statSync(path.join(root, 'bin', 'tool')).mode & 0o111, 0o111);
  } finally {
    h.cleanup();
  }

  const tryExtract = payload => {
    const dir = tempDir('demolab-dep-tar-');
    try {
      return extractTarGzArchive(payload, path.join(dir, 'out'));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  };
  assert.throws(() => tryExtract(makeTarGz([{ name: '../evil', data: 'x' }])), /Unsafe archive entry path/);
  assert.throws(() => tryExtract(makeTarGz([{ name: '/etc/evil', data: 'x' }])), /Unsafe archive entry path/);
  assert.deepEqual(
    tryExtract(
      makeTarGz([
        { name: 'lib/libobs.so', type: '2', linkname: 'libobs.so.30' },
        { name: 'lib/libobs.so.30', data: 'libobs' }
      ])
    ),
    ['lib/libobs.so.30'],
    'safe intra-tree symlink aliases are skipped, not materialized'
  );
  assert.throws(() => tryExtract(makeTarGz([{ name: 'lib/evil.so', type: '2', linkname: '../../outside' }])), /Unsafe tar symlink target/);
  assert.throws(() => tryExtract(makeTarGz([{ name: 'lib/evil.so', type: '2', linkname: '/etc/passwd' }])), /Unsafe tar symlink target/);
  assert.throws(() => tryExtract(makeTarGz([{ name: 'hard', type: '1', data: '' }])), /Unsupported tar entry type/);
  assert.throws(
    () =>
      tryExtract(
        makeTarGz([
          { name: 'a', data: 'x' },
          { name: 'a', data: 'y' }
        ])
      ),
    /Duplicate archive entry/
  );
  assert.throws(
    () => tryExtract(Buffer.from('not gzip data at all')),
    error => error.code === 'DOWNLOAD_ARCHIVE_INVALID'
  );
});

test('archive layout validation requires the exact pinned files and supports plain file targets', async () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const missing = fixtureEffective(payload, { download: { files: ['de_dust2.mesh', 'de_nuke.mesh'] } });
  const h = makeDownloader({ payload });
  try {
    await assert.rejects(h.downloader.downloadAndInstall(missing), error => {
      assert.equal(error.code, 'DOWNLOAD_LAYOUT_INVALID');
      assert.match(error.message, /missing a required file: de_nuke\.mesh/);
      return true;
    });
    assert.equal(fs.existsSync(path.join(h.dir, 'geometry')), false, 'no partial install');
  } finally {
    h.cleanup();
  }

  const plain = Buffer.from('binary-ish payload');
  const plainEff = fixtureEffective(plain, {
    id: 'tool',
    managedDir: 'dependencies/tool',
    download: {
      url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/tool.bin',
      size: plain.length,
      sha256: sha256(plain),
      archive: 'file',
      fileName: 'tool.bin',
      files: ['tool.bin']
    }
  });
  const h2 = makeDownloader({ payload: plain });
  try {
    const result = await h2.downloader.downloadAndInstall(plainEff);
    assert.equal(fs.readFileSync(path.join(h2.dir, 'dependencies', 'tool', 'tool.bin'), 'utf8'), 'binary-ish payload');
    assert.equal(result.ok, true);
  } finally {
    h2.cleanup();
  }
});

test('tar.xz and deb archives extract safely through injected decompressors', async () => {
  const rawTar = makeTar([
    { name: './usr/local/bin/obs', data: '#!/bin/sh\necho obs\n', mode: 0o755 },
    { name: './usr/local/lib/x86_64-linux-gnu/libobs.so', type: '2', linkname: 'libobs.so.30' },
    { name: './usr/local/lib/x86_64-linux-gnu/libobs.so.30', data: 'libobs' },
    { name: './usr/local/share/obs/LICENSE', data: 'GPL-2.0' }
  ]);
  const debPayload = makeDeb('data.tar.zst', Buffer.from('fake-zstd-stream'));
  const eff = fixtureEffective(debPayload, {
    id: 'obs',
    origin: 'obs',
    repository: 'obsproject/obs-studio',
    tag: '33.0.3',
    version: '33.0.3',
    source: 'https://github.com/obsproject/obs-studio/releases/tag/33.0.3',
    managedDir: 'dependencies/obs',
    download: {
      url: 'https://github.com/obsproject/obs-studio/releases/download/33.0.3/OBS-Studio-33.0.3-Ubuntu-26.04-x86_64.deb',
      size: debPayload.length,
      sha256: sha256(debPayload),
      archive: 'deb',
      executable: 'usr/local/bin/obs',
      files: ['usr/local/bin/obs']
    }
  });
  const h = makeDownloader({ payload: debPayload, decompressZstd: () => rawTar });
  try {
    const result = await h.downloader.downloadAndInstall(eff);
    assert.equal(result.ok, true);
    const obs = path.join(h.dir, 'dependencies', 'obs', 'usr', 'local', 'bin', 'obs');
    assert.equal(fs.existsSync(obs), true);
    if (process.platform !== 'win32') assert.equal(fs.statSync(obs).mode & 0o111, 0o111);
    assert.equal(fs.existsSync(path.join(h.dir, 'dependencies', 'obs', 'usr', 'local', 'lib', 'x86_64-linux-gnu', 'libobs.so.30')), true);
    assert.equal(
      fs.existsSync(path.join(h.dir, 'dependencies', 'obs', 'usr', 'local', 'lib', 'x86_64-linux-gnu', 'libobs.so')),
      false,
      'dev/SONAME symlink aliases are not materialized into the managed tree'
    );
  } finally {
    h.cleanup();
  }

  const dir = tempDir('demolab-dep-tarxz-');
  try {
    const dest = path.join(dir, 'out');
    const xzBytes = Buffer.alloc(32, 1);
    const files = extractTarXzArchive(xzBytes, dest, { decompressXz: () => rawTar });
    assert.deepEqual(files.sort(), ['usr/local/bin/obs', 'usr/local/lib/x86_64-linux-gnu/libobs.so.30', 'usr/local/share/obs/LICENSE']);
    const debDest = path.join(dir, 'deb');
    const debFiles = extractDebArchive(debPayload, debDest, { decompressZstd: () => rawTar });
    assert.deepEqual(debFiles.sort(), ['usr/local/bin/obs', 'usr/local/lib/x86_64-linux-gnu/libobs.so.30', 'usr/local/share/obs/LICENSE']);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('without an injected transport the executor reports DOWNLOAD_EXECUTOR_UNAVAILABLE and never fetches', async () => {
  const payload = makeZip([{ name: 'de_dust2.mesh', data: 'mesh' }]);
  const dir = tempDir('demolab-dep-notransport-');
  try {
    const store = createRuntimeDependencyStore({ userData: dir });
    const downloader = createRuntimeDependencyDownloader({ store, fetchImpl: null });
    assert.equal(downloader.hasTransport, false);
    await assert.rejects(downloader.downloadAndInstall(fixtureEffective(payload)), error => {
      assert.equal(error.code, 'DOWNLOAD_EXECUTOR_UNAVAILABLE');
      assert.match(error.message, /no network request was made/i);
      return true;
    });
    assert.equal(fs.existsSync(path.join(dir, 'geometry')), false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
  assert.ok(DEFAULT_LIMITS.maxEntries >= 1000);
});

test('install/extraction failures roll back and preserve the previous working installation', async () => {
  const dir = tempDir('demolab-dep-rollback-');
  const store = createRuntimeDependencyStore({ userData: dir });
  const existing = path.join(dir, 'geometry');
  fs.mkdirSync(existing, { recursive: true });
  fs.writeFileSync(path.join(existing, 'de_dust2.mesh'), 'old-working-mesh');
  fs.writeFileSync(path.join(existing, '.demolab-install.json'), JSON.stringify({ version: '2000955', old: true }));
  try {
    // Valid checksum but corrupt archive: extraction fails before touching the managed folder.
    const corrupt = Buffer.from('definitely not a zip archive');
    const corruptEff = fixtureEffective(corrupt);
    const d1 = createRuntimeDependencyDownloader({
      store,
      fetchImpl: async () => response(corrupt)
    });
    await assert.rejects(d1.downloadAndInstall(corruptEff), error => {
      assert.equal(error.code, 'DOWNLOAD_ARCHIVE_INVALID');
      return true;
    });
    assert.equal(fs.readFileSync(path.join(existing, 'de_dust2.mesh'), 'utf8'), 'old-working-mesh');
    assert.equal(fs.readdirSync(store.tempRoot).length, 0, 'staging cleaned after extraction failure');

    // Rename failure during the atomic swap restores the previous folder.
    const payload = makeZip([{ name: 'de_dust2.mesh', data: 'new-mesh' }]);
    const failingFs = {
      ...fs,
      renameSync(src, dst) {
        if (path.basename(src) === 'install') throw Object.assign(new Error('simulated disk full'), { code: 'ENOSPC' });
        return fs.renameSync(src, dst);
      }
    };
    const d2 = createRuntimeDependencyDownloader({
      store,
      fetchImpl: async () => response(payload),
      fs: failingFs
    });
    await assert.rejects(d2.downloadAndInstall(fixtureEffective(payload)), error => {
      assert.equal(error.code, 'DOWNLOAD_INSTALL_FAILED');
      assert.match(error.message, /simulated disk full/);
      return true;
    });
    assert.equal(fs.readFileSync(path.join(existing, 'de_dust2.mesh'), 'utf8'), 'old-working-mesh');
    assert.equal(fs.existsSync(path.join(existing, '.demolab-install.json')), true);
    assert.equal(fs.readdirSync(store.tempRoot).length, 0, 'staging cleaned after failed swap');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('OBS GitHub release redirects with signed encoded query parameters are allowlisted', async () => {
  const obsLocation =
    'https://release-assets.githubusercontent.com/github-production-release-asset-13233158/98e44fcc' +
    '?sp=r&sv=2018-11-09&sr=b&spr=https&se=2026-12-29T01%3A43%3A52Z' +
    '&rscd=attachment%3B+filename%3DOBS-Studio-33.0.3-Ubuntu-26.04-x86_64.deb' +
    '&rsct=application%2Foctet-stream&sig=abc%2Fdef%3D';
  assert.equal(isAllowedRedirectUrl(obsLocation, 'obs', '33.0.3'), true);
  assert.equal(
    isAllowedRedirectUrl('https://github.com/obsproject/obs-studio/releases/download/33.0.3/OBS-Studio.deb?x=1', 'obs', '33.0.3'),
    true
  );
  assert.equal(
    isAllowedRedirectUrl('https://release-assets.githubusercontent.com/github-production-release-asset/x%2F..%2Fevil', 'obs', '33.0.3'),
    false
  );
  assert.equal(
    isAllowedRedirectUrl('https://release-assets.githubusercontent.com/x?rsct=application%2Foctet-stream', 'evil', '33.0.3'),
    false
  );

  const payload = Buffer.from('fake OBS installer payload');
  const assetUrl = 'https://github.com/obsproject/obs-studio/releases/download/33.0.3/OBS-Studio-33.0.3-Windows-x64.zip';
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
      sha256: sha256(payload),
      archive: 'file',
      fileName: 'OBS-Studio-33.0.3-Windows-x64.zip'
    }
  };
  const h = makeDownloader({
    payload,
    fetchImpl: (url, init) => {
      assert.equal(init.redirect, 'manual');
      if (url === assetUrl) return response('', { status: 302, headers: { location: obsLocation } });
      assert.equal(url, obsLocation);
      return response(payload, { headers: { 'content-length': String(payload.length) } });
    }
  });
  try {
    const result = await h.downloader.downloadAndInstall(effective);
    assert.equal(result.ok, true);
    assert.deepEqual(
      h.calls.map(call => call.url),
      [assetUrl, obsLocation]
    );
    assert.equal(
      fs.readFileSync(path.join(h.dir, 'dependencies', 'obs', 'OBS-Studio-33.0.3-Windows-x64.zip'), 'utf8'),
      payload.toString('utf8')
    );
  } finally {
    h.cleanup();
  }
});
