const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { loadCatalog, flattenCatalog } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'integrity-ui.js'), 'utf8');
const tableSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'table-ui.js'), 'utf8');
const catalog = flattenCatalog(loadCatalog());
const OLD_SIGNAL_KEYS = ['snaps', 'tracking', 'hiddenAim', 'contact', 'wallHits', 'reaction'];
const NEW_SIGNAL_KEYS = ['hiddenPreaim', 'isolatedSnaps', 'convergence', 'landing', 'fastTtd', 'irregular'];
const INFO_CATALOG_KEYS = {
  hiddenPreaim: 'communityBaseline.info_hidden_preaim',
  isolatedSnaps: 'communityBaseline.info_isolated_snaps',
  convergence: 'communityBaseline.info_convergence',
  landing: 'communityBaseline.info_landing',
  fastTtd: 'communityBaseline.info_ttd_sub100',
  irregular: 'communityBaseline.info_irregular'
};

function h(tag, attrs = {}, ...children) {
  return {
    tag,
    attrs: attrs || {},
    children: children.flat(Infinity).filter(c => c != null && c !== false),
    addEventListener() {},
    replaceWith() {}
  };
}

function findAll(node, predicate, out = []) {
  if (Array.isArray(node)) {
    for (const child of node) findAll(child, predicate, out);
    return out;
  }
  if (!node || typeof node !== 'object') return out;
  if (predicate(node)) out.push(node);
  for (const child of node.children || []) findAll(child, predicate, out);
  return out;
}

function loadIntegrity() {
  const signalKeys = [...OLD_SIGNAL_KEYS, ...NEW_SIGNAL_KEYS];
  const player = {
    steamid: 'p1',
    name: 'Alpha',
    team: 'T',
    mine: true,
    level: 'normal',
    signals: signalKeys.map(key => ({ key, label: key, display: '0', normal: '0', level: 'normal', tip: `${key} technical tip` })),
    context: { kills: 1, hsPct: 50, mouselessOther: 0 },
    moments: []
  };
  const state = {
    demo: { id: 'd1' },
    tab: 'integrity',
    integ: { id: 'd1', value: { players: [player], myTeam: 'T', lineOfSight: true } },
    integPlayer: 'p1',
    integMinor: false
  };
  const context = vm.createContext({
    state,
    api: { onIntegrityProgress() {} },
    h,
    trKey: key => key,
    trText: text => text,
    infoMark: text => (text ? h('span', { class: 'info-mark', title: text, 'aria-label': text, role: 'img' }, 'i') : null),
    icon: () => h('svg'),
    ICONS: { play: 'play' },
    spinner: () => h('span'),
    steamAvatar: (name, id) => h('span', {}, name || id),
    fmtDur: value => String(value),
    viewInCs2Button: () => h('button'),
    toggle: () => null,
    showInReplay() {},
    renderDetail() {},
    renderContent() {},
    toast() {},
    guard() {},
    copyText() {},
    DependencyActions: null
  });
  vm.runInContext(tableSource, context);
  vm.runInContext(`${source}\nthis.__integ = { SIGNAL_INFO, integrityView, integSortSpecs, integSignalSortValue };`, context);
  return { ...context.__integ, state };
}

test('Integrity headers annotate the new provisional signals with accessible one-liner markers', () => {
  const { SIGNAL_INFO, integrityView } = loadIntegrity();
  assert.deepEqual(Object.keys(SIGNAL_INFO).sort(), [...NEW_SIGNAL_KEYS].sort());
  assert.deepEqual(Object.keys(INFO_CATALOG_KEYS).sort(), [...NEW_SIGNAL_KEYS].sort(), 'every annotated signal has a catalog key mapping');
  for (const [key, text] of Object.entries(SIGNAL_INFO)) {
    assert.match(text, /not proof/i, `${key} one-liner states its limit`);
    const entry = catalog[INFO_CATALOG_KEYS[key]];
    assert.ok(entry, `${key} catalog entry exists`);
    assert.equal(entry.en, text, `${key} one-liner matches its English catalog entry`);
    assert.ok(entry.hu && entry.hu.trim(), `${key} catalog entry has Hungarian`);
  }

  const tree = integrityView();
  const headers = findAll(tree, node => node.tag === 'th');
  for (const key of OLD_SIGNAL_KEYS) {
    const header = headers.find(th => th.children[0] === key);
    assert.ok(header, `${key} existing signal header remains`);
    assert.equal(findAll(header, node => node.attrs?.class === 'info-mark').length, 0, `${key} old signal stays uncluttered`);
  }

  for (const [key, text] of Object.entries(SIGNAL_INFO)) {
    const header = headers.find(th => th.children[0] === key);
    assert.ok(header, `${key} header present`);
    assert.match(header.attrs.title, new RegExp(`${key} technical tip`), `${key} technical tooltip stays intact`);
    assert.match(header.attrs.title, /Normal: 0/, `${key} normal range stays in the header tooltip`);
    const marks = findAll(header, node => node.attrs?.class === 'info-mark');
    assert.equal(marks.length, 1, `${key} has one visible info marker`);
    assert.equal(marks[0].attrs.title, text);
    assert.equal(marks[0].attrs['aria-label'], text);
    assert.equal(marks[0].attrs.role, 'img');
    assert.equal(marks[0].children[0], 'i');
  }
});
