const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { loadCatalog, flattenCatalog } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const html = fs.readFileSync(path.join(root, 'src', 'renderer', 'index.html'), 'utf8');
const navigationSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'navigation.js'), 'utf8');
const entries = flattenCatalog(loadCatalog());

function topnavHtml() {
  const start = html.indexOf('<nav class="topnav">');
  const end = html.indexOf('</nav>', start);
  return html.slice(start, end);
}
function groupHtml(name) {
  const nav = topnavHtml();
  const at = nav.indexOf(`data-group="${name}"`);
  if (at < 0) return '';
  return nav.slice(at, nav.indexOf('</div>\n        </div>', at) >= 0 ? nav.indexOf('</div>\n        </div>', at) : undefined);
}

function fakeClassList(initial = []) {
  const set = new Set(initial);
  return {
    set,
    toggle(name, on) {
      if (on === undefined ? !set.has(name) : on) set.add(name);
      else set.delete(name);
    },
    add(name) {
      set.add(name);
    },
    remove(name) {
      set.delete(name);
    },
    contains(name) {
      return set.has(name);
    }
  };
}
function fakeButton(view) {
  return { dataset: { view }, classList: fakeClassList(), addEventListener() {} };
}
function fakeGroup(name, views, defaultView) {
  const items = views.map(v => ({ view: v, el: fakeButton(v) }));
  const head = { dataset: { view: defaultView }, classList: fakeClassList(), addEventListener() {}, focus() {} };
  const group = {
    name,
    head,
    items,
    dataset: { group: name },
    classList: fakeClassList(),
    addEventListener() {},
    contains: () => false,
    querySelectorAll(sel) {
      if (sel === '.nav-item') return items.map(i => i.el);
      return [];
    },
    querySelector(sel) {
      if (sel === '.nav-head') return head;
      const m = /\.nav-item\[data-view="([^"]+)"\]/.exec(sel);
      if (m) return items.find(i => i.view === m[1])?.el || null;
      return null;
    }
  };
  return group;
}

test('top bar folds Training, Inventory and Investments into one More menu and keeps other routes', () => {
  const nav = topnavHtml();
  assert.ok(nav, 'topnav exists');
  assert.match(nav, /data-group="more"/);
  assert.doesNotMatch(nav, /data-group="skins"/);
  assert.doesNotMatch(nav, /data-i18n="nav\.skins"/);
  assert.doesNotMatch(nav, /class="nav-btn" data-view="training"/, 'Training is no longer a top-level button');
  assert.match(nav, /data-i18n="nav\.more"/);
  assert.match(nav, /data-i18n="nav\.review"/);
  assert.match(nav, /class="nav-btn" data-view="review"/);
  assert.match(nav, /class="nav-btn" data-view="clips"/);
  assert.match(nav, /data-group="matches"/);
  assert.match(nav, /data-group="stats"/);
  assert.match(nav, /data-view="aim"/);

  const more = groupHtml('more');
  assert.ok(more, 'More group markup found');
  assert.match(more, /data-view="training"[\s\S]*id="utilCount"/);
  assert.match(more, /role="menuitem"[^>]*data-view="training"|data-view="training"[^>]*role="menuitem"/);
  assert.match(more, /role="menuitem"[^>]*data-view="inventory"|data-view="inventory"[^>]*role="menuitem"/);
  assert.match(more, /role="menuitem"[^>]*data-view="investments"|data-view="investments"[^>]*role="menuitem"/);
  assert.match(more, /class="nav-btn nav-head"[^>]*aria-haspopup="menu"/);

  assert.match(html, /<section class="view" id="view-review"><\/section>/);
  for (const key of ['nav.more', 'nav.review']) {
    assert.ok(entries[key], `${key} exists`);
    assert.ok(entries[key].en.trim() && entries[key].hu.trim(), `${key} has EN and HU`);
  }
  assert.ok(html.indexOf('src="review-page.js"') > html.indexOf('src="app.js"'));
  assert.ok(html.indexOf('src="review-page.js"') > html.indexOf('src="review.js"'));
  assert.ok(html.indexOf('src="table-ui.js"') > 0);
  assert.ok(html.indexOf('src="ui-scale.js"') > 0 && html.indexOf('src="ui-scale.js"') < html.indexOf('src="app.js"'));
});

test('markNav activates the More group for Training, Inventory and Investments and Review directly', () => {
  const buttons = [fakeButton('overview'), fakeButton('highlights'), fakeButton('review'), fakeButton('economy'), fakeButton('clips')];
  const groups = [
    fakeGroup('matches', ['matches', 'downloads'], 'matches'),
    fakeGroup('stats', ['aim', 'maps', 'compare'], 'aim'),
    fakeGroup('more', ['training', 'inventory', 'investments'], 'training')
  ];
  const doc = {
    addEventListener() {},
    querySelectorAll(sel) {
      if (sel === '.nav-btn, .brand') return buttons;
      if (sel === '.nav-group') return groups;
      if (sel === '.topnav > .nav-btn, .nav-item') return [...buttons, ...groups.flatMap(g => g.items.map(i => i.el))];
      return [];
    },
    querySelector: () => null,
    activeElement: null
  };
  const state = { view: 'overview', nav: { stack: [], index: -1, applying: false, suppress: 0, pendingScroll: null } };
  const ctx = vm.createContext({
    state,
    $: () => ({ classList: fakeClassList(), addEventListener() {}, disabled: false }),
    document: doc,
    scrollMemory: new Map(),
    applyPageView() {},
    showView() {},
    openDemo() {},
    loadOther() {},
    renderMeCard() {}
  });
  vm.runInContext(`${navigationSource}\nthis.__markNav = markNav;`, ctx);
  const markNav = ctx.__markNav;
  const more = groups[2];
  const matches = groups[0];

  markNav('inventory');
  assert.equal(more.classList.contains('active'), true);
  assert.equal(more.head.classList.contains('active'), true);
  assert.equal(more.head.dataset.view, 'inventory');
  assert.equal(matches.classList.contains('active'), false);
  assert.equal(more.items.find(i => i.view === 'inventory').el.classList.contains('active'), true);

  // Utility is the Training page card: markNav maps utility -> training.
  markNav('utility');
  assert.equal(more.classList.contains('active'), true);
  assert.equal(more.head.dataset.view, 'training');
  assert.equal(more.items.find(i => i.view === 'training').el.classList.contains('active'), true);

  markNav('investments');
  assert.equal(more.head.dataset.view, 'investments');
  markNav('review');
  assert.equal(buttons.find(b => b.dataset.view === 'review').classList.contains('active'), true);
  assert.equal(more.classList.contains('active'), false);
  assert.equal(more.head.classList.contains('active'), false);
});
