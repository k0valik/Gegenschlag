const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { CATBOX_BASE, QUAX_BASE, isShareHost, filesBaseFromLocation, fileUrl, sharePageLink } = require('../docs/share/urls');

test('urls.js exposes ShareUrls as a browser classic script and the share page loads it first', () => {
  const source = fs.readFileSync(path.join(__dirname, '..', 'docs', 'share', 'urls.js'), 'utf8');
  const context = vm.createContext({ URL, URLSearchParams });
  vm.runInContext(source, context);
  assert.equal(typeof context.ShareUrls.fileUrl, 'function');
  assert.equal(context.ShareUrls.fileUrl('abc123.jpg'), 'https://files.catbox.moe/abc123.jpg');
  assert.equal(context.ShareUrls.fileUrl('javascript:alert(1)'), null);
  const html = fs.readFileSync(path.join(__dirname, '..', 'docs', 'share', 'index.html'), 'utf8');
  assert.ok(html.indexOf('<script src="urls.js"></script>') > 0, 'share page loads urls.js');
  assert.ok(html.indexOf('<script src="urls.js"></script>') < html.indexOf('ShareUrls'), 'urls.js loads before the page script');
});

const prodLocation = {
  hostname: 'k0valik.github.io',
  search: '',
  origin: 'https://k0valik.github.io',
  pathname: '/Gegenschlag/share/',
  href: 'https://k0valik.github.io/Gegenschlag/share/#abc123'
};

test('share page host allowlist is exact (no suffix/prefix tricks, no localhost)', () => {
  assert.equal(isShareHost('k0valik.github.io'), true);
  assert.equal(isShareHost('K0VALIK.GITHUB.IO'), true);
  assert.equal(isShareHost('evilgithub.io'), false);
  assert.equal(isShareHost('k0valik.github.io.evil.example'), false);
  assert.equal(isShareHost('evil-k0valik.github.io'), false);
  assert.equal(isShareHost('sub.k0valik.github.io'), false);
  assert.equal(isShareHost('github.io'), false);
  assert.equal(isShareHost('localhost'), false);
  assert.equal(isShareHost('127.0.0.1'), false);
  assert.equal(isShareHost(''), false);
  assert.equal(isShareHost(null), false);
});

test('files base is production https catbox unless a validated localhost dev override is present', () => {
  assert.equal(filesBaseFromLocation(prodLocation), CATBOX_BASE);
  assert.equal(filesBaseFromLocation({ hostname: 'k0valik.github.io', search: '?files=http%3A%2F%2Flocalhost%3A8787%2F' }), CATBOX_BASE);
  assert.equal(CATBOX_BASE, 'https://files.catbox.moe/');
  assert.equal(QUAX_BASE, 'https://qu.ax/');
  assert.equal(
    filesBaseFromLocation({ hostname: 'localhost', search: '?files=http%3A%2F%2Flocalhost%3A8787%2Ffiles' }),
    'http://localhost:8787/files/'
  );
  assert.equal(
    filesBaseFromLocation({ hostname: '127.0.0.1', search: '?files=https%3A%2F%2F127.0.0.1%3A9443%2F' }),
    'https://127.0.0.1:9443/'
  );
  for (const requested of [
    'https://evil.example/',
    'http://files.catbox.moe/',
    'javascript:alert(1)',
    'data:text/plain,hello',
    '//evil.example/',
    'http://localhost@evil.example/',
    'http://user:pass@localhost:8787/',
    'http://localhost.evil.example/',
    'http://127.0.0.1.evil.example/',
    'not a url'
  ]) {
    assert.equal(
      filesBaseFromLocation({ hostname: 'localhost', search: `?files=${encodeURIComponent(requested)}` }),
      CATBOX_BASE,
      requested
    );
  }
});

test('fileUrl generates production, local-dev and Discord URLs for valid file references', () => {
  assert.equal(fileUrl('abc123.jpg'), 'https://files.catbox.moe/abc123.jpg');
  assert.equal(fileUrl('abc123.png'), 'https://files.catbox.moe/abc123.png');
  assert.equal(fileUrl('q/AbC123.mp4'), 'https://qu.ax/x/AbC123.mp4');
  assert.equal(fileUrl('q/AbC123.mp4', { discord: true }), 'https://qu.ax/dc/AbC123.mp4');
  assert.equal(fileUrl('abc123.jpg', { base: CATBOX_BASE }), 'https://files.catbox.moe/abc123.jpg');
  assert.equal(fileUrl('abc123.jpg', { base: 'http://localhost:8787/files/' }), 'http://localhost:8787/files/abc123.jpg');
  assert.equal(fileUrl('q/AbC123.mp4', { base: 'http://localhost:8787/' }), 'https://qu.ax/x/AbC123.mp4');
});

test('fileUrl rejects non-file references, hostile schemes/hosts and unexpected bases/ports', () => {
  for (const value of [
    'javascript:alert(1)',
    'data:image/png;base64,AAAA',
    '//evil.example/abc123.jpg',
    'https://evil.example/abc123.jpg',
    'http://files.catbox.moe/abc123.jpg',
    'abc123.jpg?x=1',
    'abc123.jpg#frag',
    'abc123.jpg/',
    '../abc123.jpg',
    'sub/abc123.jpg',
    'abc123.exe',
    'ABC123.jpg',
    'q/ab.mp4',
    'q/AbC12345678901234.mp4',
    'q/AbC123.exe',
    'q/AbC123.mp4?x=1',
    'q/../AbC123.mp4',
    '',
    null,
    {},
    42
  ]) {
    assert.equal(fileUrl(value), null, String(value));
  }
  for (const base of [
    'https://files.catbox.moe.evil.example/',
    'https://files.catbox.moe:8443/',
    'http://files.catbox.moe/',
    'https://qu.ax/',
    'https://evil.example/',
    '//files.catbox.moe/',
    'javascript:alert(1)',
    'http://localhost.evil.example/',
    'http://user:pass@localhost:8787/'
  ]) {
    assert.equal(fileUrl('abc123.jpg', { base }), null, base);
  }
});

test('share page links keep short GitHub Pages form only on the exact deployed host and repo path', () => {
  assert.equal(
    sharePageLink({ ...prodLocation, pathname: '/Gegenschlag/share/index.html' }, 'abc123'),
    'https://k0valik.github.io/Gegenschlag/#abc123'
  );
  assert.equal(sharePageLink(prodLocation, 'abc123', 2), 'https://k0valik.github.io/Gegenschlag/#abc123!2');
  assert.equal(
    sharePageLink(
      {
        ...prodLocation,
        hostname: 'evilgithub.io',
        origin: 'https://evilgithub.io',
        pathname: '/Gegenschlag/share/',
        href: 'https://evilgithub.io/Gegenschlag/share/#abc123'
      },
      'abc123'
    ),
    'https://evilgithub.io/Gegenschlag/share/#abc123'
  );
  assert.equal(
    sharePageLink(
      {
        ...prodLocation,
        hostname: 'k0valik.github.io.evil.example',
        origin: 'https://k0valik.github.io.evil.example',
        pathname: '/Gegenschlag/share/',
        href: 'https://k0valik.github.io.evil.example/Gegenschlag/share/#abc123'
      },
      'abc123'
    ),
    'https://k0valik.github.io.evil.example/Gegenschlag/share/#abc123'
  );
  assert.equal(
    sharePageLink(
      {
        ...prodLocation,
        hostname: 'localhost',
        origin: 'http://localhost:8080',
        pathname: '/share/',
        href: 'http://localhost:8080/share/#abc123'
      },
      'abc123'
    ),
    'http://localhost:8080/share/#abc123'
  );
  for (const pathname of ['/other-repo/share/', '/Gegenschlag/elsewhere/']) {
    assert.equal(
      sharePageLink({ ...prodLocation, pathname, href: `https://k0valik.github.io${pathname}#abc123` }, 'abc123'),
      `https://k0valik.github.io${pathname}#abc123`,
      'other paths on the share host keep their own URL'
    );
  }
  assert.equal(sharePageLink(prodLocation, 'not-a-code'), 'https://k0valik.github.io/Gegenschlag/share/#not-a-code');
});

test('share page assets are bundled under docs/share and use local references', () => {
  const root = path.join(__dirname, '..');
  const html = fs.readFileSync(path.join(root, 'docs', 'share', 'index.html'), 'utf8');
  const redirect = fs.readFileSync(path.join(root, 'docs', 'index.html'), 'utf8');

  // OG preview and script are local app-owned files; metadata uses the new repo Pages URL.
  for (const file of ['docs/share/og.jpg', 'docs/share/urls.js']) {
    const stat = fs.statSync(path.join(root, file));
    assert.ok(stat.size > 0, `${file} exists`);
  }
  assert.match(html, /<script src="urls\.js"><\/script>/);
  assert.match(html, /property="og:image" content="https:\/\/k0valik\.github\.io\/Gegenschlag\/share\/og\.jpg"/);
  assert.match(html, /property="og:url" content="https:\/\/k0valik\.github\.io\/Gegenschlag\/share\/"/);
  assert.match(redirect, /property="og:image" content="https:\/\/k0valik\.github\.io\/Gegenschlag\/share\/og\.jpg"/);
  assert.match(redirect, /property="og:url" content="https:\/\/k0valik\.github\.io\/Gegenschlag\/"/);

  // Radar overview thumbnails are copied from the app's radar set and referenced relatively.
  assert.match(html, /const RADAR = 'radar\/';/);
  const maps = JSON.parse(fs.readFileSync(path.join(root, 'src', 'renderer', 'radar', 'maps.json'), 'utf8'));
  assert.match(html, /de_cbble: \['Cobblestone', '#b99b7a'\]/);
  for (const map of Object.keys(maps)) {
    const bundled = path.join(root, 'docs', 'share', 'radar', `${map}.png`);
    const source = path.join(root, 'src', 'renderer', 'radar', `${map}.png`);
    assert.ok(fs.statSync(bundled).size > 0, `bundled radar/${map}.png exists`);
    assert.equal(fs.statSync(bundled).size, fs.statSync(source).size, `radar/${map}.png matches source`);
  }

  // The share page uses system fonts only and has no old repo/raw asset references.
  assert.doesNotMatch(html, /@import|@font-face|fonts\.googleapis|fonts\.gstatic/);
  assert.doesNotMatch(redirect, /@import|@font-face|fonts\.googleapis|fonts\.gstatic/);
});

test('share page and gallery constants point at the Gegenschlag repo, not demo_lab', () => {
  const root = path.join(__dirname, '..');
  const read = rel => fs.readFileSync(path.join(root, rel), 'utf8');
  const { PAGE_URL, SHORT_URL, isPageLink } = require('../src/lib/gallery');

  assert.equal(PAGE_URL, 'https://k0valik.github.io/Gegenschlag/share/');
  assert.equal(SHORT_URL, 'https://k0valik.github.io/Gegenschlag/');
  assert.equal(isPageLink(PAGE_URL), true);
  assert.equal(isPageLink(`${SHORT_URL}#a1b2c3`), true);
  assert.equal(isPageLink('https://k0valik.github.io/demo_lab/share/#abc123'), false);
  assert.equal(isPageLink('https://k0valik.github.io/demo_lab/#abc123'), false);

  for (const rel of ['docs/share/index.html', 'docs/share/urls.js', 'docs/index.html', 'src/lib/gallery.js']) {
    const text = read(rel);
    assert.doesNotMatch(text, /demo_lab/, rel);
    assert.doesNotMatch(text, /k0valik\.github\.io\/demo_lab/, rel);
    assert.doesNotMatch(text, /github\.com\/k0valik\/demo_lab/, rel);
    assert.doesNotMatch(text, /raw\.githubusercontent\.com\/k0valik\/demo_lab/, rel);
  }
  const html = read('docs/share/index.html');
  assert.match(html, /const GITHUB = 'https:\/\/github\.com\/k0valik\/Gegenschlag';/);
  assert.match(html, /const RADAR = 'radar\/';/);
  assert.doesNotMatch(html, /raw\.githubusercontent\.com/);
});
