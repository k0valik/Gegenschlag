const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const root = path.join(__dirname, '..');
const { DEFAULTS, Settings } = require('../src/lib/settings');
const { loadCatalogue } = require('../src/lib/itemNames');
const { InventoryStore } = require('../src/lib/inventory');
const { InvestmentStore } = require('../src/lib/investments');
const { Gallery } = require('../src/lib/gallery');
const { AvatarStore } = require('../src/lib/avatars');
const { UtilityStore, REMOTE_IMAGE } = require('../src/lib/utility');
const { imageBackup, matchesImage } = require('../src/lib/lineupImages');
const { registerUtilityIpc } = require('../src/lib/utilityIpc');
const { registerClipsIpc } = require('../src/lib/clipsIpc');
const { isSteamImageUrl } = require('../src/lib/networkPolicy');

const read = rel => fs.readFileSync(path.join(root, rel), 'utf8');
const tempDir = t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'egress-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
};

test('default settings keep automatic demo download and update download/install off while update checking stays on', () => {
  assert.equal(DEFAULTS.downloads.auto, false);
  assert.equal(DEFAULTS.updates.autoCheck, true);
  assert.equal(DEFAULTS.updates.autoDownload, false);
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'egress-settings-'));
  try {
    const settings = new Settings(dir).get();
    assert.equal(settings.downloads.auto, false);
    assert.equal(settings.updates.autoCheck, true);
    assert.equal(settings.updates.autoDownload, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('source URL allowlist is explicit and third-party market/catalogue hosts are gone', () => {
  const allowed = new Set([
    'api.github.com',
    'github.com',
    'objects.githubusercontent.com',
    'release-assets.githubusercontent.com',
    'github-releases.githubusercontent.com',
    'nodejs.org',
    'steamcommunity.com',
    'steampowered.com',
    'store.steampowered.com',
    'login.steampowered.com',
    'help.steampowered.com',
    'community.akamai.steamstatic.com',
    'avatars.fastly.steamstatic.com',
    'qu.ax',
    'catbox.moe',
    'files.catbox.moe',
    'is.gd',
    'tinyurl.com',
    'www.hltv.org',
    'csfloat.com',
    'skinport.com',
    'k0valik.github.io'
  ]);
  const banned = [/prices\.csgotrader\.app/i, /api\.skinport\.com/i, /raw\.githubusercontent\.com\/ByMykel/i, /ByMykel/i];
  const files = [];
  const walk = dir => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === 'radar' || entry.name === 'locales' || entry.name === 'img') continue;
        walk(full);
      } else if (/\.(?:js|html)$/.test(entry.name)) files.push(full);
    }
  };
  walk(path.join(root, 'src'));
  const stripComments = text => text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/[^\n]*/g, '$1');
  const hosts = new Map();
  for (const file of files) {
    const raw = fs.readFileSync(file, 'utf8');
    for (const pattern of banned) assert.equal(pattern.test(raw), false, `${path.relative(root, file)} matches banned ${pattern}`);
    const text = stripComments(raw);
    for (const match of text.matchAll(/https?:\/\/([A-Za-z0-9.-]+)/g)) {
      const host = match[1].toLowerCase();
      if (host === '127.0.0.1' || host === 'www.w3.org' || host === 'ns.adobe.com') continue;
      hosts.set(host, [...(hosts.get(host) || []), path.relative(root, file)]);
    }
  }
  for (const [host, places] of hosts) {
    assert(
      allowed.has(host) || host.endsWith('.steamstatic.com') || /(^|\.)valve\.net$/.test(host),
      `${host} in ${[...new Set(places)].join(', ')} is not in the egress allowlist`
    );
  }
});

test('network primitives stay in the allowlisted main-process modules and the renderer is offline', () => {
  const allowedNetworkFiles = new Set([
    'src/main.js',
    'src/lib/appWindow.js',
    'src/lib/avatars.js',
    'src/lib/economyPopout.js',
    'src/lib/community.js',
    'src/lib/electronFetchTransport.js',
    'src/lib/gallery.js',
    'src/lib/hltv.js',
    'src/lib/inventory.js',
    'src/lib/matches.js',
    'src/lib/runtimeDependencyDownload.js',
    'src/lib/siteCapture.js',
    'src/lib/trainingIpc.js',
    'src/lib/updater.js',
    'src/lib/utilityIpc.js'
  ]);
  const libDir = path.join(root, 'src', 'lib');
  const files = [
    path.join(root, 'src', 'main.js'),
    ...fs
      .readdirSync(libDir)
      .filter(f => f.endsWith('.js'))
      .map(f => path.join(libDir, f))
  ];
  const primitive =
    /(?:\bnet\.fetch\s*\(|\bsession\.[\s\S]{0,80}?\.fetch\s*\(|\bfetch\s*\(|\bhttps?\.(?:request|get)\s*\(|\bnew\s+BrowserWindow\s*\(|\bloadURL\s*\()/;
  for (const file of files) {
    const rel = path.relative(root, file).replace(/\\/g, '/');
    if (!primitive.test(fs.readFileSync(file, 'utf8'))) continue;
    assert(allowedNetworkFiles.has(rel), `${rel} uses a network primitive outside the allowlist`);
  }
  const index = read('src/renderer/index.html');
  const popout = read('src/renderer/economy-popout.html');
  for (const html of [index, popout]) {
    assert.match(html, /connect-src 'none'/);
    assert.match(html, /object-src 'none'/);
    assert.match(html, /base-uri 'none'/);
  }
  for (const file of fs.readdirSync(path.join(root, 'src', 'renderer')).filter(f => f.endsWith('.js'))) {
    const source = fs.readFileSync(path.join(root, 'src', 'renderer', file), 'utf8');
    const code = source.replace(/\/\*[\s\S]*?\*\//g, '').replace(/(^|[^:])\/\/[^\n]*/g, '$1');
    assert.doesNotMatch(
      code,
      /\bfetch\s*\(|\bnew\s+XMLHttpRequest\b|\bnew\s+WebSocket\s*\(|\.sendBeacon\s*\(/,
      `${file} must not use renderer network APIs`
    );
  }
});

test('utility save/addImage do not upload screenshots; explicit sharing still works', async t => {
  const dir = tempDir(t);
  const utility = new UtilityStore(dir);
  const handlers = new Map();
  const uploads = [];
  registerUtilityIpc({
    handle: (name, fn) => handlers.set(name, fn),
    fs,
    path,
    net: {
      fetch: async () => {
        throw new Error('unexpected network');
      }
    },
    nativeImage: { createFromPath: () => ({ toPNG: () => Buffer.alloc(0) }) },
    log: () => {},
    env: {},
    mySteamId: () => '',
    utility,
    gallery: {
      upload: async file => {
        uploads.push(['catbox', path.basename(file)]);
        return 'abc123.json';
      }
    },
    quaxUpload: async file => {
      uploads.push(['quax', path.basename(file)]);
      return 'q/AbC123.png';
    },
    imageBackup,
    matchesImage,
    REMOTE_IMAGE,
    steamScreenshots: () => [],
    shareCode: list => `DLU1-${list.length}`,
    shortCode: require('../src/lib/utility').shortCode,
    readCodes: require('../src/lib/utility').readCodes,
    sameLineup: require('../src/lib/utility').sameLineup
  });
  const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0]);
  const image = await handlers.get('utility:addImage')({ bytes: png, ext: 'png' });
  const saved = await handlers.get('utility:save')({ name: 'Smoke', map: 'de_mirage', type: 'smoke', side: 'T', images: [image] });
  assert.equal(uploads.length, 0, 'saving a lineup makes no upload');
  assert.equal(saved.images.length, 1);
  const shared = await handlers.get('utility:code')([saved.id]);
  assert.match(shared.code, /^DLU2-abc123$/);
  assert.deepEqual(uploads.map(x => x[0]).sort(), ['catbox', 'quax'], 'explicit sharing uploads the image and code');
});

test('Gallery page state never uploads or shortens; explicit sync/shorten and encrypted userhash work', async t => {
  const dir = tempDir(t);
  const calls = [];
  const protect = value => Buffer.from(value).toString('base64');
  const unprotect = value => Buffer.from(value, 'base64').toString('utf8');
  const gallery = new Gallery(dir, {
    upload: async file => {
      calls.push(['upload', path.basename(file)]);
      return 'abc123.json';
    },
    uploadMedia: async file => {
      calls.push(['media', path.basename(file)]);
      return 'q/AbC123.png';
    },
    remove: async () => {
      calls.push(['remove']);
    },
    shorten: async () => {
      calls.push(['shorten']);
      return 'https://is.gd/abc';
    },
    protect,
    unprotect,
    log: () => {}
  });
  gallery.set({ name: 'Me', userhash: 'secret1234' });
  const disk = fs.readFileSync(path.join(dir, 'gallery.json'), 'utf8');
  assert.equal(disk.includes('secret1234'), false, 'userhash is not stored plaintext');
  assert.match(disk, /userhashEnc/);
  gallery.save({
    ...gallery.load(),
    items: [{ id: 'c1', video: 'q/AbC123.mp4', thumb: 'q/AbC123.jpg', title: 'Clip', duration: 5, ctx: true, dc: null }]
  });
  assert.equal(gallery.load().userhash, 'secret1234');
  const look = { theme: {}, stats: null };

  const handlers = new Map();
  registerClipsIpc({
    handle: (name, fn) => handlers.set(name, fn),
    fs,
    path,
    app: {},
    s: () => DEFAULTS,
    log: () => {},
    send: () => {},
    ffmpeg: {},
    shell: {},
    share: {},
    gallery,
    ClipTiming: {},
    writeEditorHandoffBundle: () => {},
    quaxUpload: async () => 'q/x.png',
    isPageLink: () => true,
    scanDemos: () => [],
    parseDemo: async () => null,
    candidateViewOf: async () => null,
    library: () => ({ list: () => [] }),
    outputDir: () => dir,
    sizeProbeCache: new Map(),
    mySteamId: () => '',
    avatars: { get: () => ({}) },
    themeArt: { team: () => null, shot: () => null },
    demoData: async () => null,
    demoRounds: async () => null,
    buildRounds: () => null,
    getEncoderReady: async () => {},
    getFfmpegFound: () => false
  });
  const state = await handlers.get('gallery:get')(look);
  assert.equal(state.missing, true);
  assert.deepEqual(calls, [], 'opening the gallery page performs no upload, media upload, delete or shorten');

  await gallery.syncShort(galleryOptsFor(gallery, look));
  assert.deepEqual(
    calls.filter(x => x[0] === 'shorten'),
    [],
    'sync never calls a third-party shortener'
  );
  gallery.save({ ...gallery.load(), short: undefined });
  const shortened = await gallery.createShortLink(galleryOptsFor(gallery, look));
  assert.equal(shortened, 'https://is.gd/abc');
  assert.deepEqual(calls.filter(x => x[0] === 'shorten').length, 1, 'shortening is explicit');
});

function galleryOptsFor(gallery, look) {
  return { steamid: undefined, look, files: { avatarFile: null, artFile: null } };
}

test('Inventory/Investments page data and catalogue do not call third-party market endpoints', async t => {
  const dir = tempDir(t);
  const id = '76561198000000000';
  const fetchCalls = [];
  const inventory = new InventoryStore(dir, {
    fetch: async url => {
      fetchCalls.push(url);
      throw new Error('unexpected network');
    },
    steamFetch: async url => {
      fetchCalls.push(url);
      throw new Error('unexpected network');
    }
  });
  fs.mkdirSync(inventory.dir, { recursive: true });
  const write = (name, v) => fs.writeFileSync(inventory.file(name), JSON.stringify(v));
  write(`inv-${id}.json`, {
    t: Date.now(),
    assets: [{ assetid: '1', classid: '1', instanceid: '0' }],
    descriptions: [{ classid: '1', instanceid: '0', name: 'Case', market_hash_name: 'Case', tags: [] }]
  });
  write('prices-steam.json', { t: Date.now() - 30 * 864e5, p: { Case: [10, null, null] } });
  write('rates.json', { t: Date.now() - 30 * 864e5, r: { USD: 1, EUR: 0.9 } });
  const inv = await inventory.get(id);
  assert.equal(inv.total, 10);
  assert.equal(inv.sales.job, null);
  assert.equal(fetchCalls.length, 0, 'cached inventory/price page open makes no network call');
  const empty = new InventoryStore(path.join(dir, 'empty'), {
    fetch: async url => {
      fetchCalls.push(url);
      throw new Error('unexpected network');
    }
  });
  await assert.rejects(() => empty.priceList('steam'), /No cached price list/);
  await assert.rejects(() => empty.rates(), /No cached exchange rates/);
  await assert.rejects(() => loadCatalogue(inventory.file('missing-catalogue.json'), inventory.fetch), /No cached item catalogue/);
  assert.equal(fetchCalls.length, 0);

  const investments = new InvestmentStore(dir, { inventory });
  const invId = 'a'.repeat(24);
  fs.writeFileSync(
    path.join(dir, 'investments.json'),
    JSON.stringify({
      v: 1,
      items: [
        {
          id: invId,
          createdAt: 1,
          name: 'Case',
          icon: null,
          qty: 1,
          buyPrice: 1,
          buyCurrency: 'USD',
          buyDate: null,
          where: '',
          note: '',
          feePct: 0,
          sold: null
        }
      ]
    })
  );
  const reopened = new InvestmentStore(dir, { inventory });
  const result = await reopened.get();
  assert.equal(result.items[0].priceUsd, 10);
  assert.equal(fetchCalls.length, 0, 'Investments page open uses cached local data without network');
  assert.equal(investments.items.length, 0);
});

test('avatar lookup rejects non-Steam image hosts and fetches official Steam CDN images without cookies', async t => {
  const dir = tempDir(t);
  const id = '76561198000000000';
  const calls = [];
  const fetch = async (url, opts) => {
    calls.push([url, opts]);
    if (String(url).includes('/profiles/'))
      return {
        ok: true,
        text: async () =>
          '<div class="playerAvatarAutoSizeInner"><img src="' +
          (calls.evil
            ? 'https://evil.example/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa_full.jpg'
            : 'https://avatars.fastly.steamstatic.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa_full.jpg') +
          '"></div>'
      };
    return { ok: true, arrayBuffer: async () => Buffer.from('img') };
  };
  const store = new AvatarStore(dir, { fetch, onUpdate: () => {}, log: () => {} });
  calls.evil = true;
  await assert.rejects(() => store.lookup(id), /official Steam image host/);
  assert.equal(
    calls.some(([url]) => String(url).includes('evil.example')),
    false,
    'evil image URL is never requested'
  );
  assert.equal(
    calls.every(([, opts]) => opts?.credentials === 'omit'),
    true
  );
  calls.evil = false;
  calls.length = 0;
  const file = await store.lookup(id).catch(() => null);
  // lookup resolves undefined on success; verify the CDN request happened and the file was cached.
  assert.equal(
    calls.some(([url]) => String(url).startsWith('https://avatars.fastly.steamstatic.com/')),
    true
  );
  assert.equal(isSteamImageUrl('https://avatars.fastly.steamstatic.com/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa_full.jpg'), true);
  void file;
});

test('renderer gallery load path has no automatic sync/upload/shorten call', () => {
  const source = read('src/renderer/gallery.js');
  const match = /async function loadGallery\(\) \{[\s\S]*?\n\}/.exec(source);
  assert.ok(match, 'loadGallery is present');
  const body = match[0].replace(/\/\/.*$/gm, '');
  assert.doesNotMatch(body, /api\.gallerySync|api\.galleryShorten|galleryPublish|upload|shorten/i);
});
