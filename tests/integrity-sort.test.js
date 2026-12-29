const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..');
const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'integrity-ui.js'), 'utf8');
const tableSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'table-ui.js'), 'utf8');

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
const textOf = node => {
  if (Array.isArray(node)) return node.map(textOf).join('');
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (!node || typeof node !== 'object') return '';
  return (node.children || []).map(textOf).join('');
};

function makePlayer(steamid, name, { level, points, signals, kills = 1, hsPct = 20, mine = false }) {
  return {
    steamid,
    name,
    team: 'T',
    mine,
    level,
    points,
    signals: signals.map(s => ({
      key: s.key,
      label: s.key,
      display: s.display,
      normal: '0',
      level: s.level || 'normal',
      tip: `${s.key} tip`
    })),
    context: { kills, hsPct, mouselessOther: 0 },
    moments: []
  };
}

function loadIntegrity(state) {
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
    renderDetail() {
      state.renders = (state.renders || 0) + 1;
    },
    renderContent() {},
    toast() {},
    guard() {},
    copyText() {},
    DependencyActions: null
  });
  vm.runInContext(tableSource, context);
  vm.runInContext(`${source}\nthis.__integ = { SIGNAL_INFO, integrityView, integSignalSortValue, INTEG_SORT_DEFAULT };`, context);
  return context.__integ;
}

function tableRows(tree) {
  const rows = findAll(tree, n => n.tag === 'tr');
  return rows.slice(1); // skip header row
}

test('Integrity headers are sortable with aria-sort and update state.integSort', () => {
  const players = [
    makePlayer('p1', 'Alpha', {
      level: 'normal',
      points: 0,
      signals: [
        { key: 'snaps', display: '0', level: 'normal' },
        { key: 'tracking', display: '2', level: 'normal' },
        { key: 'hiddenAim', display: '1.0×', level: 'normal' },
        { key: 'contact', display: '1.0×', level: 'normal' },
        { key: 'wallHits', display: '1', level: 'normal' },
        { key: 'reaction', display: '5%', level: 'normal' },
        { key: 'hiddenPreaim', display: '0', level: 'normal' },
        { key: 'isolatedSnaps', display: '0', level: 'normal' },
        { key: 'convergence', display: '0%', level: 'normal' },
        { key: 'landing', display: '0%', level: 'normal' },
        { key: 'fastTtd', display: '0%', level: 'normal' },
        { key: 'irregular', display: '0', level: 'normal' }
      ]
    }),
    makePlayer('p2', 'Bravo', {
      level: 'very',
      points: 4,
      kills: 9,
      hsPct: 60,
      signals: [
        { key: 'snaps', display: '2', level: 'very' },
        { key: 'tracking', display: '5', level: 'unusual' },
        { key: 'hiddenAim', display: '2.0×', level: 'normal' },
        { key: 'contact', display: '2.0×', level: 'normal' },
        { key: 'wallHits', display: '2', level: 'normal' },
        { key: 'reaction', display: '15%', level: 'normal' },
        { key: 'hiddenPreaim', display: '0', level: 'normal' },
        { key: 'isolatedSnaps', display: '0', level: 'normal' },
        { key: 'convergence', display: '0%', level: 'normal' },
        { key: 'landing', display: '0%', level: 'normal' },
        { key: 'fastTtd', display: '0%', level: 'normal' },
        { key: 'irregular', display: '0', level: 'normal' }
      ]
    })
  ];
  const state = {
    demo: { id: 'd1' },
    tab: 'integrity',
    integ: { id: 'd1', value: { players, myTeam: 'T', lineOfSight: true } },
    integPlayer: 'p1',
    integMinor: false
  };
  const { integrityView } = loadIntegrity(state);
  const tree = integrityView();
  const headers = findAll(tree, n => n.tag === 'th');
  for (const header of headers) {
    assert.ok(['ascending', 'descending', 'none'].includes(header.attrs['aria-sort']), `header ${header.attrs['aria-sort']}`);
  }
  const playerHeader = headers.find(th => textOf(th).includes('Player'));
  const overallHeader = headers.find(th => textOf(th).startsWith('Overall'));
  assert.equal(overallHeader.attrs['aria-sort'], 'descending');
  assert.equal(state.integSort, undefined);
  // Default order: higher overall first.
  assert.match(textOf(tableRows(tree)[0]), /Bravo/);

  // Click Player header: sorts A-Z and updates state.integSort.
  playerHeader.attrs.onclick();
  assert.equal(JSON.stringify(state.integSort), JSON.stringify({ col: 'player', dir: 1 }));
  const byPlayer = integrityView();
  assert.match(textOf(tableRows(byPlayer)[0]), /Alpha/);
  const playerHeader2 = findAll(byPlayer, n => n.tag === 'th').find(th => textOf(th).includes('Player'));
  assert.equal(playerHeader2.attrs['aria-sort'], 'ascending');
  assert.match(textOf(playerHeader2), /▴/);

  // Click a signal header: parses the numeric value from the display and sorts descending.
  const signalHeader = findAll(byPlayer, n => n.tag === 'th').find(th => th.children[0] === 'tracking');
  signalHeader.attrs.onclick();
  assert.equal(JSON.stringify(state.integSort), JSON.stringify({ col: 'tracking', dir: -1 }));
  const bySignal = integrityView();
  assert.match(textOf(tableRows(bySignal)[0]), /Bravo/);
  const signalHeader2 = findAll(bySignal, n => n.tag === 'th').find(th => th.children[0] === 'tracking');
  assert.equal(signalHeader2.attrs['aria-sort'], 'descending');
  // Clicking the same header toggles to ascending.
  signalHeader2.attrs.onclick();
  assert.equal(JSON.stringify(state.integSort), JSON.stringify({ col: 'tracking', dir: 1 }));
  assert.match(textOf(tableRows(integrityView())[0]), /Alpha/);

  // Row click selection behavior is preserved.
  const rows = tableRows(integrityView());
  const rendersBefore = state.renders || 0;
  rows.find(r => textOf(r).includes('Bravo')).attrs.onclick();
  assert.equal(state.integPlayer, 'p2');
  assert.equal(state.renders, rendersBefore + 1);
});
