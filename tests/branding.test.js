const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { loadCatalog, flattenCatalog } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const read = rel => fs.readFileSync(path.join(root, rel), 'utf8');

test('visible Electron shell branding uses Gegenschlag', () => {
  const html = read('src/renderer/index.html');
  assert.match(html, /<title>Gegenschlag<\/title>/);
  assert.match(html, /<span class="brand-name"><span class="bn-demo">GEGEN<\/span><span class="bn-lab">SCHLAG<\/span><\/span>/);
  assert.match(html, /title="Gegenschlag on GitHub"/);
  assert.match(html, /aria-label="Gegenschlag on GitHub"/);
  assert.doesNotMatch(html, /DemoLab/);

  const appWindow = read('src/lib/appWindow.js');
  assert.match(appWindow, /title: 'Gegenschlag'/);
  assert.doesNotMatch(appWindow, /title: 'CS2 DemoLab'/);
});

test('locale catalog has no remaining visible DemoLab branding and keeps localized labels', () => {
  const raw = read('src/locales/en-hu.json');
  assert.doesNotMatch(raw, /DemoLab/);
  const entries = flattenCatalog(loadCatalog());
  assert.equal(entries['nav.github'].en, 'Gegenschlag on GitHub');
  assert.equal(entries['nav.github'].hu, 'Gegenschlag a GitHubon');
  assert.equal(entries['themes.demolab'].en, 'Gegenschlag');
  assert.equal(entries['themes.demolab'].hu, 'Gegenschlag');
  assert.equal(entries['main.open_it_in_demolab'].en, 'Open it in Gegenschlag');
  assert.equal(entries['main.open_it_in_demolab'].hu, 'Nyisd meg a Gegenschlagban');
});

test('highlights share pages and launcher use Gegenschlag branding', () => {
  for (const file of ['docs/index.html', 'docs/share/index.html']) {
    const html = read(file);
    assert.doesNotMatch(html, /DemoLab/);
    assert.match(html, /Gegenschlag/);
  }
  const readme = read('README.md');
  assert.match(readme, /Start Gegenschlag\.bat/);
  assert.doesNotMatch(readme, /Start DemoLab\.bat/);
  assert.equal(fs.existsSync(path.join(root, 'Start Gegenschlag.bat')), true);
  assert.equal(fs.existsSync(path.join(root, 'Start DemoLab.bat')), false);
});
