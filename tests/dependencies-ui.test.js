const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..');
const modelSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'dependencies.js'), 'utf8');
const uiSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'dependencies-ui.js'), 'utf8');
const catalog = JSON.parse(fs.readFileSync(path.join(root, 'src', 'locales', 'en-hu.json'), 'utf8'));
const entries = {};
for (const [group, values] of Object.entries(catalog)) {
  if (group.startsWith('_') || !values || typeof values !== 'object' || Array.isArray(values)) continue;
  for (const [key, value] of Object.entries(values)) {
    if (key.startsWith('_') || !value || typeof value !== 'object' || typeof value.en !== 'string') continue;
    entries[`${group}.${key}`] = value;
  }
}
const interpolate = (text, vars) =>
  String(text).replace(/\{([A-Za-z0-9_]+)\}/g, (match, name) => (vars && vars[name] !== undefined ? String(vars[name]) : match));

function makeState(id, patch = {}) {
  return {
    id,
    title: id,
    optional: false,
    delivery: 'download',
    executor: 'builtin-download',
    version: '1.0.0',
    pinned: {
      version: '1.0.0',
      sha256: 'a'.repeat(64),
      size: 1024 * 1024,
      url: `https://example.invalid/${id}.zip`,
      path: '',
      source: '',
      license: 'MIT'
    },
    installed: null,
    state: 'ready',
    provenance: 'managed',
    action: null,
    needsAction: false,
    blocked: false,
    blockedReason: '',
    reason: '',
    error: '',
    operation: null,
    probe: null,
    license: 'MIT',
    source: `https://github.com/example/${id}`,
    featureGates: ['feature.' + id],
    ...patch
  };
}

function sampleData() {
  const states = [
    makeState('cs2', {
      delivery: 'prerequisite',
      executor: 'external-probe',
      provenance: 'prerequisite',
      version: '14160',
      source: 'https://store.steampowered.com/app/730/',
      pinned: { version: 'installed', sha256: '', size: 0, url: '', path: '', source: '', license: 'Valve' }
    }),
    makeState('demoparser2', { delivery: 'bundled', executor: 'bundled-verify', provenance: 'bundled', version: '0.42.3' }),
    makeState('fraglight-engine', {
      delivery: 'bundled',
      executor: 'bundled-verify',
      provenance: 'bundled',
      version: '0.28.0',
      state: 'incompatible',
      reason: 'protocol-mismatch',
      action: { type: 'reinstall-app' },
      needsAction: true
    }),
    makeState('hlae', {
      state: 'outdated',
      version: 'v2.193.2',
      installed: { version: 'v2.193.1', path: '/userdata/hlae/HLAE.exe', source: 'managed' },
      probe: { ok: true, version: 'v2.193.1', missingFiles: [] },
      action: { type: 'update', reason: 'version-mismatch' },
      needsAction: true,
      pinned: {
        version: 'v2.193.2',
        sha256: 'a'.repeat(64),
        size: 9137061,
        url: 'https://github.com/advancedfx/advancedfx/releases/download/v2.193.2/hlae_2_193_2.zip',
        path: '',
        source: '',
        license: 'MIT'
      },
      source: 'https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2'
    }),
    makeState('ffmpeg', {
      state: 'missing',
      version: 'N-130505-g065ec55e1d',
      action: { type: 'install', reason: 'not-installed' },
      needsAction: true,
      pinned: {
        version: 'N-130505-g065ec55e1d',
        sha256: 'b'.repeat(64),
        size: 92959975,
        url: 'https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-21-12-44/ffmpeg-N-130505-g065ec55e1d-win64-gpl-shared.zip',
        path: '',
        source: '',
        license: 'GPLv3'
      }
    }),
    makeState('recording-helper', {
      delivery: 'bundled',
      executor: 'bundled-verify',
      provenance: 'bundled',
      optional: true,
      version: '26.15.1',
      state: 'missing',
      action: { type: 'reinstall-app' },
      needsAction: false
    }),
    makeState('replay3d', { delivery: 'bundled', executor: 'bundled-verify', provenance: 'bundled', optional: true, version: '0.1.0' }),
    makeState('geometry', {
      optional: true,
      executor: 'builtin-download',
      version: '2000955',
      state: 'missing',
      provenance: null,
      action: { type: 'install' },
      needsAction: false
    }),
    makeState('gegenschlag-engine', {
      delivery: 'external',
      executor: 'external-probe',
      provenance: 'external',
      optional: true,
      version: '0.1.0',
      state: 'ready',
      source: 'https://github.com/k0vaclanker/Gegenschlag'
    }),
    makeState('obs', {
      delivery: 'external',
      executor: 'external-probe',
      provenance: 'external',
      optional: true,
      version: '33.0.3',
      state: 'missing',
      action: { type: 'configure-external' },
      needsAction: false
    }),
    makeState('ocr-small', {
      delivery: 'external',
      executor: 'external-probe',
      provenance: 'external',
      optional: true,
      version: '664a945',
      state: 'declined',
      action: { type: 'enable' },
      needsAction: false
    }),
    makeState('ocr-medium', {
      delivery: 'external',
      executor: 'external-probe',
      provenance: 'external',
      optional: true,
      version: '664a945',
      state: 'missing',
      action: { type: 'configure-external' },
      needsAction: false
    }),
    makeState('ocr-mnn', {
      delivery: 'external',
      executor: 'external-probe',
      provenance: 'external',
      optional: true,
      version: '3.6.1',
      state: 'missing',
      action: { type: 'configure-external' },
      needsAction: false
    })
  ];
  const byId = Object.fromEntries(states.map(state => [state.id, state]));
  return {
    platformKey: 'win32-x64',
    release: { name: 'CS2 DemoLab', version: '1.0.1' },
    checkedAt: 1700000000000,
    states,
    summary: { overall: 'attention', attentionCount: 2, attentionRequired: 2, attentionOptional: 0, byId },
    errors: { hlae: 'local check failed once' }
  };
}

function fakeEl(id) {
  const classes = new Set();
  return {
    id,
    children: [],
    attrs: {},
    classList: {
      toggle(name, on) {
        if (on === undefined) classes.has(name) ? classes.delete(name) : classes.add(name);
        else if (on) classes.add(name);
        else classes.delete(name);
      },
      contains: name => classes.has(name)
    },
    setAttribute(name, value) {
      this.attrs[name] = String(value);
    },
    replaceChildren(...nodes) {
      this.children = nodes.flat(Infinity).filter(node => node !== null && node !== undefined && node !== false);
    },
    querySelector() {
      return null;
    },
    focus() {},
    scrollIntoView() {}
  };
}

function loadUi({ language = 'en' } = {}) {
  const state = {
    env: {},
    view: 'overview',
    dependencies: {
      data: sampleData(),
      loaded: true,
      loading: false,
      open: true,
      focus: 'all',
      busy: false,
      checking: false,
      progress: {},
      logs: {},
      lastErrors: {}
    }
  };
  const elements = new Map([
    ['#status', fakeEl('status')],
    ['#dependencyCenter', fakeEl('dependencyCenter')],
    ['#settingsDependenciesBody', fakeEl('settingsDependenciesBody')]
  ]);
  const listeners = new Map();
  const apiCalls = [];
  const preferenceCalls = [];
  const api = {
    onDependenciesUpdate: () => () => {},
    dependenciesState: async () => sampleData(),
    dependenciesCheck: async () => sampleData(),
    dependenciesUpdate: async input => {
      apiCalls.push(input);
      return { updated: input.ids || [], failed: [], results: {}, state: sampleData() };
    },
    dependenciesSetPreference: async input => {
      preferenceCalls.push(input);
      return sampleData();
    }
  };
  const toasts = [];
  let modalContent = null;
  let copied = '';
  const context = {
    state,
    api,
    trKey: (key, vars) => {
      const entry = entries[key];
      assert.ok(entry, `catalog key ${key} exists`);
      return interpolate(language === 'hu' ? entry.hu : entry.en, vars);
    },
    loc: key => ({ __i18nKey: key }),
    hL: (tag, attrs = {}, ...children) => ({
      tag,
      attrs: attrs || {},
      children: children.flat(Infinity).filter(child => child !== null && child !== undefined && child !== false)
    }),
    icon: d => ({ icon: d }),
    ICONS: { x: 'x' },
    toast: (msg, kind) => toasts.push({ msg, kind }),
    copyText: async text => {
      copied = text;
    },
    renderDetail: () => {},
    modal: content => {
      modalContent = content;
    },
    closeModal: () => {
      modalContent = null;
    },
    document: {
      querySelector: sel => elements.get(sel) || null,
      addEventListener: (name, fn) => listeners.set(name, fn)
    },
    console
  };
  context.globalThis = context;
  vm.createContext(context);
  vm.runInContext(modelSource, context);
  vm.runInContext(`${uiSource}\nthis.__ui = DependencyUI; this.__renderCard = renderDependenciesSettingsCard;`, context);
  const ui = context.__ui;
  const model = context.DependencyModel;
  const actions = context.DependencyActions;
  const textOf = node => {
    if (node === null || node === undefined) return '';
    if (typeof node === 'string') return node;
    if (node.__i18nKey) return context.trKey(node.__i18nKey, node.vars);
    if (Array.isArray(node)) return node.map(textOf).join(' ');
    return (node.children || []).map(textOf).join(' ');
  };
  const all = (node, pred, out = []) => {
    if (!node || typeof node !== 'object') return out;
    if (pred(node)) out.push(node);
    for (const child of node.children || []) all(child, pred, out);
    return out;
  };
  return {
    context,
    ui,
    model,
    actions,
    state,
    elements,
    listeners,
    apiCalls,
    preferenceCalls,
    toasts,
    textOf,
    all,
    getModal: () => modalContent,
    getCopied: () => copied
  };
}

test('Dependency Center renders chips, popover groups, provenance, actions and progress/log/error states', () => {
  const h = loadUi();
  const status = h.elements.get('#status');
  h.ui.renderTopbar(status, h.state);
  assert.equal(status.children.length, 7);
  assert.equal(status.attrs['aria-label'], 'Dependencies');
  const rec = status.children.find(chip => chip.attrs['data-chip'] === 'rec');
  assert.equal(rec.attrs['aria-haspopup'], 'dialog');
  assert.match(h.textOf(rec), /Rec/);
  assert.equal(rec.attrs['aria-label'], rec.attrs.title);
  assert.match(rec.attrs.title, /incompatible|missing|attention|feature|Rec:/i);
  const deps = status.children.find(chip => chip.attrs['data-chip'] === 'deps');
  assert.equal(
    deps.children.some(child => child.attrs?.class?.includes('dep-chip-count')),
    true
  );
  assert.equal(h.textOf(deps).includes('2'), true);

  h.state.dependencies.focus = 'recording';
  h.ui.renderPopover();
  const center = h.elements.get('#dependencyCenter');
  assert.equal(center.classList.contains('hidden'), false);
  const popText = h.textOf(center.children);
  assert.match(popText, /Dependencies/);
  assert.match(popText, /Pinned by Gegenschlag 1\.0\.1/);
  assert.match(popText, /Check again \(local\)/);
  assert.match(popText, /Install\/update selected \(2\)/);
  assert.match(popText, /2 selected · 97\.4 MB/);
  assert.match(popText, /Update to v2\.193\.2/);
  assert.match(popText, /Install N-130505-g065ec55e1d/);
  assert.match(popText, /Included with Gegenschlag/);
  assert.match(popText, /Nothing is downloaded automatically/);
  const rows = h.all(
    center,
    node => node.tag === 'div' && typeof node.attrs?.class === 'string' && node.attrs.class.split(' ').includes('dep-row')
  );
  assert.equal(rows.length, 13);
  const hlaeRow = rows.find(row => row.attrs['data-dep-id'] === 'hlae');
  assert.match(h.textOf(hlaeRow), /HLAE \(Windows recording injector\)/);
  assert.match(h.textOf(hlaeRow), /Installed v2\.193\.1/);
  assert.match(h.textOf(hlaeRow), /local check failed once/);
  const updateBtn = h.all(hlaeRow, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'update')[0];
  assert.ok(updateBtn);
  assert.equal(updateBtn.attrs.disabled, undefined);
  const geometryRow = rows.find(row => row.attrs['data-dep-id'] === 'geometry');
  const geometryBtns = h.all(geometryRow, node => node.tag === 'button');
  assert.equal(geometryBtns[0].attrs['data-dep-action'], 'update');
  assert.equal(geometryBtns[0].attrs.disabled, undefined);
  assert.equal(geometryBtns[1].attrs['data-dep-action'], 'decline');
  assert.match(h.textOf(geometryRow), /Optional/);
  assert.match(h.textOf(geometryRow), /SHA-256/);

  h.state.dependencies.progress.hlae = { progress: 0.5, step: 'download' };
  h.state.dependencies.logs.hlae = ['verified bytes'];
  h.state.dependencies.data.states.find(state => state.id === 'hlae').operation = { phase: 'downloading', progress: 0.5, step: 'download' };
  h.state.dependencies.data.states.find(state => state.id === 'hlae').state = 'updating';
  h.ui.renderPopover();
  const updatingText = h.textOf(h.elements.get('#dependencyCenter').children);
  assert.match(updatingText, /Updating… 50%/);
  assert.match(updatingText, /verified bytes/);
  assert.equal(h.all(h.elements.get('#dependencyCenter'), node => node.attrs?.class === 'dep-progress-fill').length > 0, true);
});

test('Dependency Center supports Hungarian copy, Settings card body and consent confirmation modal', async () => {
  const h = loadUi({ language: 'hu' });
  h.ui.renderPopover();
  const popText = h.textOf(h.elements.get('#dependencyCenter').children);
  assert.match(popText, /Függőségek/);
  assert.match(popText, /Utolsó helyi ellenőrzés/);
  assert.match(popText, /Újraellenőrzés \(helyi\)/);
  assert.match(popText, /HLAE \(Windows felvételi injector\)/);
  assert.match(popText, /Külső telepítés/);

  const card = h.context.renderDependenciesSettingsCard();
  assert.equal(card.attrs.id, 'settingsDependenciesBody');
  assert.match(h.textOf(card), /A Gegenschlag 1\.0\.1 rögzíti/);
  assert.match(h.textOf(card), /Utolsó helyi ellenőrzés/);
  h.elements.get('#settingsDependenciesBody').replaceChildren(...card.children);

  h.ui.confirmUpdate(['hlae', 'ffmpeg', 'geometry']);
  const modal = h.getModal();
  assert.ok(modal, 'confirmation modal built');
  assert.match(h.textOf(modal), /Telepítsük\/frissítsük a kijelölt függőségeket/);
  const boxes = h.all(modal, node => node.tag === 'input');
  assert.equal(boxes.length, 3, 'required and optional downloadable candidates are offered');
  assert.equal(boxes.filter(box => box.attrs.checked === true).length, 3, 'explicitly selected items start checked in the confirmation');
  const geometryBox = boxes.find(box => box.attrs['data-dep-pick'] === 'geometry');
  assert.ok(geometryBox, 'checkbox is tied to the dependency id');
  geometryBox.attrs.onchange({ target: { checked: false } });
  const total = h.all(modal, node => node.attrs?.['data-dep-selected-total'] === 'true')[0];
  assert.match(total.textContent, /2 kijelölve/);
  const submit = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'confirm-update-submit')[0];
  assert.ok(submit);
  await submit.attrs.onclick();
  assert.equal(h.apiCalls.length, 1);
  assert.deepEqual(Array.from(h.apiCalls[0].ids), ['hlae', 'ffmpeg']);
  assert.equal(h.state.dependencies.busy, false);

  h.state.dependencies.data.states.find(state => state.id === 'ffmpeg').state = 'ready';
  h.state.dependencies.data.states.find(state => state.id === 'ffmpeg').action = null;
  h.ui.updateSettingsCard();
  assert.equal(h.elements.get('#settingsDependenciesBody').children.length > 0, true);

  const escape = h.listeners.get('keydown');
  h.state.dependencies.open = true;
  escape({ key: 'Escape' });
  assert.equal(h.state.dependencies.open, false);
  const outside = h.listeners.get('mousedown');
  h.state.dependencies.open = true;
  outside({ target: { closest: () => null } });
  assert.equal(h.state.dependencies.open, false);
});

test('onboarding dialog shows required/optional items with provenance, preselects only required and skips cleanly', async () => {
  const h = loadUi();
  const data = sampleData();
  data.release = { name: 'CS2 DemoLab', version: '1.0.1' };
  data.preferences = { onboarded: false, lastSeenRelease: '', declined: [], dismissedRelease: '' };
  data.capabilities = { builtinDownload: true };
  data.onboarding = {
    pending: true,
    onboarded: false,
    items: [
      {
        kind: 'download',
        id: 'hlae',
        title: 'HLAE (Windows recording injector)',
        required: true,
        optional: false,
        state: 'missing',
        needsAction: true,
        available: true,
        action: 'install',
        version: 'v2.193.2',
        size: 9137061,
        license: 'MIT',
        source: 'https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2',
        url: 'https://github.com/advancedfx/advancedfx/releases/download/v2.193.2/hlae_2_193_2.zip',
        sha256: 'e'.repeat(64),
        selectedDefault: true
      },
      {
        kind: 'download',
        id: 'geometry',
        title: 'Map collision geometry (awpy-data)',
        required: false,
        optional: true,
        state: 'missing',
        needsAction: true,
        available: true,
        action: 'install',
        version: '2000955',
        size: 47446596,
        license: 'MIT',
        source: 'https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955',
        url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip',
        sha256: 'f'.repeat(64),
        selectedDefault: false
      }
    ]
  };
  h.state.dependencies.data = data;
  h.state.dependencies.loaded = true;
  h.ui.showOnboarding();
  const modal = h.getModal();
  assert.ok(modal, 'onboarding dialog opened');
  const text = h.textOf(modal);
  assert.match(text, /Set up Gegenschlag 1\.0\.1/);
  assert.match(text, /HLAE \(Windows recording injector\)/);
  assert.match(text, /Required component/);
  assert.match(text, /Optional/);
  assert.match(text, /8\.7 MB/);
  assert.match(text, /License: MIT/);
  assert.match(text, /advancedfx\/advancedfx\/releases\/tag\/v2\.193\.2/);
  assert.match(text, /eeeeeeee/);
  assert.match(text, /Nothing is downloaded automatically/);
  const boxes = h.all(modal, node => node.tag === 'input' && node.attrs.type === 'checkbox');
  assert.equal(boxes.length, 2);
  assert.equal(boxes[0].attrs['data-dep-pick'], 'hlae');
  assert.equal(boxes[0].attrs.checked, true);
  assert.equal(boxes[1].attrs['data-dep-pick'], 'geometry');
  assert.equal(boxes[1].attrs.checked, false, 'optional items are unchecked by default');
  const install = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'onboarding-install')[0];
  assert.ok(install);
  await install.attrs.onclick();
  assert.equal(h.apiCalls.length, 1);
  assert.deepEqual(Array.from(h.apiCalls[0].ids), ['hlae'], 'only preselected required item is installed');
  assert.deepEqual(JSON.parse(JSON.stringify(h.preferenceCalls.at(-1))), { onboarded: true });
  assert.equal(h.getModal(), null, 'dialog closed after confirming');
  assert(h.toasts.some(t => /Dependencies updated/.test(t.msg) && t.kind === 'ok'));

  // Skip for now persists onboarding without any update call.
  const h2 = loadUi();
  h2.state.dependencies.data = data;
  h2.ui.showOnboarding();
  const skip = h2.all(h2.getModal(), node => node.tag === 'button' && node.attrs['data-dep-action'] === 'onboarding-skip')[0];
  await skip.attrs.onclick();
  assert.equal(h2.apiCalls.length, 0);
  assert.deepEqual(JSON.parse(JSON.stringify(h2.preferenceCalls.at(-1))), { onboarded: true });
  assert.equal(h2.getModal(), null);

  // Hungarian copy for the onboarding dialog resolves every keyed string.
  const hu = loadUi({ language: 'hu' });
  hu.state.dependencies.data = data;
  hu.ui.showOnboarding();
  assert.match(hu.textOf(hu.getModal()), /Gegenschlag 1\.0\.1 beállítása/);
  assert.match(hu.textOf(hu.getModal()), /Kötelező komponens/);
});

test('post-update manifest diff dialog separates bundled/download/external/removed items and honours dismiss/confirm', async () => {
  const h = loadUi();
  const data = sampleData();
  data.release = { name: 'CS2 DemoLab', version: '1.0.1' };
  data.preferences = { onboarded: true, lastSeenRelease: '1.0.0', declined: [], dismissedRelease: '' };
  data.capabilities = { builtinDownload: true };
  data.releaseUpdate = {
    changed: true,
    pending: true,
    dismissed: false,
    previousRelease: '1.0.0',
    currentRelease: '1.0.1',
    diffAvailable: true,
    items: [
      {
        kind: 'bundled',
        id: 'fraglight-engine',
        title: 'FragLight recording engine',
        version: '0.28.0',
        fromVersion: '0.27.0',
        toVersion: '0.28.0',
        includedInApp: true,
        needsAction: false
      },
      {
        kind: 'download',
        id: 'hlae',
        title: 'HLAE (Windows recording injector)',
        required: true,
        optional: false,
        needsAction: true,
        available: true,
        selectedDefault: true,
        state: 'outdated',
        version: 'v2.193.2',
        fromVersion: 'v2.192.0',
        toVersion: 'v2.193.2',
        size: 9137061,
        license: 'MIT',
        source: 'https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2',
        url: 'https://github.com/advancedfx/advancedfx/releases/download/v2.193.2/hlae_2_193_2.zip',
        sha256: 'a'.repeat(64)
      },
      {
        kind: 'download',
        id: 'geometry',
        title: 'Map collision geometry (awpy-data)',
        required: false,
        optional: true,
        needsAction: true,
        available: true,
        selectedDefault: false,
        state: 'missing',
        version: '2000955',
        fromVersion: '',
        toVersion: '2000955',
        size: 47446596,
        license: 'MIT',
        source: 'https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955',
        sha256: 'b'.repeat(64)
      },
      {
        kind: 'external',
        id: 'obs',
        title: 'OBS Studio (display capture)',
        optional: true,
        source: 'https://github.com/obsproject/obs-studio/releases/tag/33.0.3',
        license: 'GPL-2.0-or-later',
        needsAction: false
      },
      { kind: 'removed', id: 'old-asset', title: 'Old pinned asset', fromVersion: '1.0.0' }
    ]
  };
  h.state.dependencies.data = data;
  h.state.dependencies.loaded = true;
  h.ui.showReleaseUpdate();
  let modal = h.getModal();
  assert.ok(modal, 'release diff dialog opened');
  const text = h.textOf(modal);
  assert.match(text, /Gegenschlag 1\.0\.0 → 1\.0\.1: pinned component changes/);
  assert.match(text, /Included in this Gegenschlag release/);
  assert.match(text, /FragLight recording engine/);
  assert.match(text, /0\.27\.0 → 0\.28\.0/);
  assert.match(text, /updated automatically, no download needed/);
  assert.match(text, /Pinned downloads/);
  assert.match(text, /v2\.192\.0 → v2\.193\.2/);
  assert.match(text, /External or system components/);
  assert.match(text, /No longer pinned/);
  assert.match(text, /existing files are not deleted automatically/);
  assert.equal(h.all(modal, node => node.attrs?.['data-dep-release-group'] === 'bundled')[0].children.length > 0, true);
  const boxes = h.all(modal, node => node.tag === 'input' && node.attrs.type === 'checkbox');
  assert.equal(boxes.length, 2, 'only downloadable items get checkboxes');
  assert.equal(boxes[0].attrs.checked, true, 'required update preselected');
  assert.equal(boxes[1].attrs.checked, false, 'optional item unchecked');

  const confirm = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'release-confirm')[0];
  await confirm.attrs.onclick();
  assert.equal(h.apiCalls.length, 1);
  assert.deepEqual(Array.from(h.apiCalls[0].ids), ['hlae']);
  assert.deepEqual(JSON.parse(JSON.stringify(h.preferenceCalls.at(-1))), { releaseSeen: true });
  assert.equal(h.getModal(), null);

  const h2 = loadUi();
  h2.state.dependencies.data = data;
  h2.ui.showReleaseUpdate();
  modal = h2.getModal();
  const dismiss = h2.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'release-dismiss')[0];
  await dismiss.attrs.onclick();
  assert.equal(h2.apiCalls.length, 0, 'dismissing never downloads');
  assert.deepEqual(JSON.parse(JSON.stringify(h2.preferenceCalls.at(-1))), { dismissRelease: true });

  const h3 = loadUi();
  h3.state.dependencies.data = data;
  h3.ui.showReleaseUpdate();
  modal = h3.getModal();
  const later = h3.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'release-later')[0];
  await later.attrs.onclick();
  assert.equal(h3.preferenceCalls.length, 0, 'Later persists nothing');
  assert.equal(h3.getModal(), null);

  // The header keeps a way to reopen the manifest changes even after dismissal.
  h.state.dependencies.data = data;
  h.state.dependencies.open = true;
  data.releaseUpdate.pending = false;
  data.releaseUpdate.dismissed = true;
  h.ui.renderPopover();
  const center = h.elements.get('#dependencyCenter');
  assert.match(h.textOf(center), /What changed in 1\.0\.1/);
  const copy = h.all(center, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'copy-diagnostics')[0];
  assert.ok(copy);
  h.ui.copyDiagnostics(h.model.model(data, {}));
  await new Promise(resolve => setImmediate(resolve));
  assert.match(h.getCopied(), /Gegenschlag runtime dependencies report/);
  assert(h.toasts.some(t => /Dependency diagnostics copied/.test(t.msg)));
});

test('geometry first-use consent dialog shows pinned size/SHA-256/origin and wires explicit choices', async () => {
  const h = loadUi({ language: 'hu' });
  const data = sampleData();
  data.capabilities = { builtinDownload: true };
  const geo = data.states.find(item => item.id === 'geometry');
  geo.pinned = {
    ...geo.pinned,
    version: '2000955',
    size: 47446596,
    sha256: 'c'.repeat(64),
    url: 'https://github.com/pnxenopoulos/awpy-data/releases/download/2000955/geometry.zip',
    source: 'https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955',
    license: 'MIT'
  };
  geo.source = 'https://github.com/pnxenopoulos/awpy-data/releases/tag/2000955';
  geo.license = 'MIT';
  h.state.dependencies.data = data;
  h.state.dependencies.loaded = true;
  const choices = [];
  h.ui.showGeometryConsent({
    reason: 'integrity',
    onDownload: () => choices.push('download'),
    onDecline: () => choices.push('decline'),
    onLater: () => choices.push('later')
  });
  const modal = h.getModal();
  assert.ok(modal, 'geometry consent dialog opened');
  const text = h.textOf(modal);
  assert.match(text, /térképütközés-geometriát/);
  assert.match(text, /45\.2 MB/);
  assert.match(text, /SHA-256 cccccccc/);
  assert.match(text, /awpy-data\/releases\/tag\/2000955/);
  assert.match(text, /radar/);
  const download = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'geometry-download')[0];
  assert.ok(download);
  await download.attrs.onclick();
  assert.deepEqual(choices, ['download']);
  assert.equal(h.getModal(), null);

  // Each button acts only once per dialog and wiring fires the right callback.
  for (const [action, expected] of [
    ['geometry-decline', 'decline'],
    ['geometry-later', 'later']
  ]) {
    const h2 = loadUi();
    h2.state.dependencies.data = data;
    const got = [];
    h2.ui.showGeometryConsent({
      onDownload: () => got.push('download'),
      onDecline: () => got.push('decline'),
      onLater: () => got.push('later')
    });
    const btn = h2.all(h2.getModal(), node => node.tag === 'button' && node.attrs['data-dep-action'] === action)[0];
    await btn.attrs.onclick();
    assert.deepEqual(got, [expected]);
  }

  // Declining/enabling from a row action uses the narrow preference IPC.
  const h3 = loadUi();
  h3.state.dependencies.data = data;
  h3.state.dependencies.open = true;
  h3.ui.renderPopover();
  const center = h3.elements.get('#dependencyCenter');
  const declineBtn = h3.all(
    center,
    node => node.tag === 'button' && node.attrs['data-dep-action'] === 'decline' && node.attrs['data-dep-id'] === 'geometry'
  )[0];
  assert.ok(declineBtn);
  declineBtn.attrs.onclick();
  assert.deepEqual(JSON.parse(JSON.stringify(h3.preferenceCalls.at(-1))), { id: 'geometry', declined: true });
});

test('geometry consent dialog shows live progress and retryable errors without closing on failure', async () => {
  const h = loadUi();
  const data = sampleData();
  const geo = data.states.find(item => item.id === 'geometry');
  geo.pinned = { ...geo.pinned, version: '2000955', size: 47446596, sha256: 'c'.repeat(64) };
  h.state.dependencies.data = data;
  let resolveDownload;
  let attempts = 0;
  h.ui.showGeometryConsent({
    onDownload: () => {
      attempts++;
      return new Promise(resolve => {
        resolveDownload = resolve;
      });
    },
    onDecline: () => {},
    onLater: () => {}
  });
  const downloadBtn = h.all(h.getModal(), node => node.tag === 'button' && node.attrs['data-dep-action'] === 'geometry-download')[0];
  const pending = downloadBtn.attrs.onclick();
  assert.equal(attempts, 1);
  let modal = h.getModal();
  assert.match(h.textOf(modal), /Downloading and verifying map geometry/);
  const busyBtn = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'geometry-download')[0];
  assert.equal(busyBtn.attrs.disabled, true);
  // Progress events re-render the modal with the current percentage.
  h.state.dependencies.progress.geometry = { progress: 0.5, step: 'download', phase: 'downloading' };
  h.ui.renderAll();
  modal = h.getModal();
  assert.match(h.textOf(modal), /download \(50%\)/);
  resolveDownload({ ok: false, error: 'checksum mismatch' });
  await pending;
  modal = h.getModal();
  assert.ok(modal, 'dialog stays open after a failed download so the user can retry');
  assert.match(h.textOf(modal), /checksum mismatch/);
  const retryBtn = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'geometry-download')[0];
  assert.equal(retryBtn.attrs.disabled, undefined);
  const later = h.all(modal, node => node.tag === 'button' && node.attrs['data-dep-action'] === 'geometry-later')[0];
  await later.attrs.onclick();
  assert.equal(h.getModal(), null, 'Not now closes the dialog and analysis falls back to radar');
});

test('closing the geometry consent dialog (Escape/backdrop/cancel) resolves analysis without downloading', () => {
  const h = loadUi();
  let later = 0;
  let downloaded = 0;
  h.ui.showGeometryConsent({
    onDownload: () => {
      downloaded++;
    },
    onDecline: () => {},
    onLater: () => {
      later++;
    }
  });
  assert.ok(h.getModal());
  h.ui.closeActiveDialogs();
  assert.equal(h.getModal(), null);
  assert.equal(downloaded, 0);
  assert.equal(later, 1);
});

const textOutsideDetails = (node, ctx) => {
  if (node === null || node === undefined) return '';
  if (typeof node === 'string') return node;
  if (node.__i18nKey) return ctx.trKey(node.__i18nKey, node.vars);
  if (Array.isArray(node)) return node.map(child => textOutsideDetails(child, ctx)).join(' ');
  if (node.tag === 'details') return '';
  return (node.children || []).map(child => textOutsideDetails(child, ctx)).join(' ');
};

test('Dependency Center groups attention first, separates optional/not-needed states and collapses technical details', () => {
  const h = loadUi();
  const data = h.state.dependencies.data;
  data.states.push(
    makeState('legacy', {
      state: 'blocked',
      blocked: true,
      blockedReason: 'Close CS2 before updating recording assets.',
      action: { type: 'install', reason: 'not-installed', blocked: true },
      needsAction: true
    }),
    makeState('legacy-os', {
      state: 'unsupported',
      delivery: 'download',
      executor: 'external-probe',
      optional: false,
      action: null,
      needsAction: false
    })
  );
  h.ui.renderPopover();
  const center = h.elements.get('#dependencyCenter');
  const sections = h.all(center, node => node.tag === 'section' && node.attrs?.class?.includes('dep-group'));
  assert.deepEqual(
    sections.map(section => section.attrs['data-dep-group']),
    ['attention', 'optional', 'ready', 'not-needed']
  );
  assert.match(h.textOf(sections[0]), /Needs attention/);
  assert.match(h.textOf(sections[1]), /Optional components/);
  assert.match(h.textOf(sections[2]), /Ready/);
  assert.match(h.textOf(sections[3]), /Not needed on this OS/);

  const rowIn = (section, id) =>
    h.all(
      section,
      node => node.tag === 'div' && node.attrs?.['data-dep-id'] === id && node.attrs?.class?.split(' ').includes('dep-row')
    )[0];
  assert.ok(rowIn(sections[0], 'hlae'));
  assert.ok(rowIn(sections[0], 'ffmpeg'));
  assert.ok(rowIn(sections[0], 'legacy'));
  assert.ok(rowIn(sections[1], 'geometry'));
  assert.ok(rowIn(sections[2], 'cs2'));
  assert.ok(rowIn(sections[3], 'legacy-os'));

  const inputs = h.all(center, node => node.tag === 'input' && node.attrs?.['data-dep-select']);
  const byId = Object.fromEntries(inputs.map(input => [input.attrs['data-dep-select'], input]));
  assert.equal(byId.hlae.attrs.checked, true, 'required actionable components are preselected');
  assert.equal(byId.ffmpeg.attrs.checked, true);
  assert.equal(byId.geometry.attrs.checked, false, 'optional components are not preselected');
  assert.equal(byId.geometry.attrs.type, 'checkbox');
  assert.match(byId.hlae.attrs['aria-label'], /HLAE/);
  assert.equal(byId.legacy, undefined, 'blocked items are not selectable');
  assert.equal(byId.obs, undefined, 'external items without a download action are not selectable');
  assert.equal(byId.cs2, undefined, 'ready items are not selectable');

  const hlaeRow = rowIn(sections[0], 'hlae');
  const details = h.all(hlaeRow, node => node.tag === 'details' && node.attrs?.class?.includes('dep-details'));
  assert.equal(details.length, 1, 'technical detail is collapsed in a Details disclosure');
  assert.equal(details[0].attrs.open, undefined, 'details start collapsed');
  assert.match(h.textOf(h.all(details[0], node => node.tag === 'summary')[0]), /Details/);
  const detailText = h.textOf(details[0]);
  assert.match(detailText, /https:\/\/github\.com\/advancedfx\/advancedfx\/releases\/tag\/v2\.193\.2/);
  assert.match(detailText, /hlae_2_193_2\.zip/);
  assert.match(detailText, /aaaaaaaa/);
  assert.match(detailText, /\/userdata\/hlae\/HLAE\.exe/);
  assert.match(detailText, /local check failed once/);
  const visibleText = textOutsideDetails(hlaeRow, h.context);
  assert.match(visibleText, /HLAE \(Windows recording injector\)/);
  assert.match(visibleText, /Update available/);
  assert.match(visibleText, /Installed v2\.193\.1 · pinned v2\.193\.2/);
  assert.match(visibleText, /Update to v2\.193\.2/);
  assert.doesNotMatch(visibleText, /https:\/\/github\.com/);
  assert.doesNotMatch(visibleText, /\/userdata\/hlae/);
  assert.doesNotMatch(visibleText, /local check failed once/);
});

test('blocked/error rows stay concise with full diagnostics in Details, and unavailable downloads are not dead buttons', () => {
  const h = loadUi();
  const data = h.state.dependencies.data;
  const longError = `Network request failed: ${'x'.repeat(180)} FULL-ERROR-TAIL`;
  const hlae = data.states.find(state => state.id === 'hlae');
  Object.assign(hlae, {
    state: 'error',
    error: longError,
    operation: { phase: 'error', error: longError },
    action: { type: 'update', reason: 'retry' },
    needsAction: true
  });
  const longBlocked = `Close CS2 before updating recording assets. ${'BLOCKED-DETAIL '.repeat(16)}FULL-BLOCKED-TAIL`;
  const geometry = data.states.find(state => state.id === 'geometry');
  Object.assign(geometry, {
    state: 'blocked',
    blocked: true,
    blockedReason: longBlocked,
    reason: longBlocked,
    action: { type: 'install', reason: longBlocked, blocked: true },
    needsAction: true
  });
  h.ui.renderPopover();
  const center = h.elements.get('#dependencyCenter');
  const attention = h.all(center, node => node.attrs?.['data-dep-group'] === 'attention')[0];
  const optional = h.all(center, node => node.attrs?.['data-dep-group'] === 'optional')[0];
  const findRow = (root, id) =>
    h.all(root, node => node.tag === 'div' && node.attrs?.['data-dep-id'] === id && node.attrs?.class?.split(' ').includes('dep-row'))[0];
  assert.ok(findRow(attention, 'hlae'));
  assert.equal(findRow(attention, 'geometry'), undefined, 'optional blocked items do not jump into required attention');
  assert.ok(findRow(optional, 'geometry'));

  const hlaeRow = findRow(attention, 'hlae');
  const hlaeStatus = h.all(hlaeRow, node => node.attrs?.class?.includes('dep-row-status'))[0];
  const hlaeStatusText = h.textOf(hlaeStatus);
  assert.equal(hlaeStatusText.endsWith('…'), true);
  assert.equal(hlaeStatusText.length <= 96, true);
  assert.doesNotMatch(hlaeStatusText, /FULL-ERROR-TAIL/);
  const retry = h.all(hlaeRow, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'update')[0];
  assert.ok(retry);
  assert.match(h.textOf(retry), /Retry/);
  const hlaeDetails = h.all(hlaeRow, node => node.tag === 'details')[0];
  assert.match(h.textOf(hlaeDetails), /FULL-ERROR-TAIL/);
  assert.doesNotMatch(textOutsideDetails(hlaeRow, h.context), /FULL-ERROR-TAIL/);

  const geometryRow = findRow(optional, 'geometry');
  assert.match(h.textOf(geometryRow), /Blocked/);
  const geoStatusText = h.textOf(h.all(geometryRow, node => node.attrs?.class?.includes('dep-row-status'))[0]);
  assert.equal(geoStatusText.endsWith('…'), true);
  assert.equal(geoStatusText.length <= 96, true);
  assert.doesNotMatch(geoStatusText, /FULL-BLOCKED-TAIL/);
  assert.match(h.textOf(h.all(geometryRow, node => node.tag === 'details')[0]), /FULL-BLOCKED-TAIL/);
  assert.equal(h.all(geometryRow, node => node.tag === 'input' && node.attrs?.['data-dep-select']).length, 0);

  const h2 = loadUi();
  h2.state.dependencies.data.capabilities = { builtinDownload: false };
  h2.ui.renderPopover();
  const center2 = h2.elements.get('#dependencyCenter');
  const hlaeRow2 = h2.all(center2, node => node.attrs?.['data-dep-id'] === 'hlae' && node.attrs?.class?.split(' ').includes('dep-row'))[0];
  const unavailable = h2.all(hlaeRow2, node => node.attrs?.['data-dep-unavailable'] === 'hlae')[0];
  assert.ok(unavailable);
  assert.match(h2.textOf(unavailable), /Not available/);
  assert.equal(
    h2.all(hlaeRow2, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'update').length,
    0,
    'unavailable download shows a status label instead of a disabled Install button'
  );
  assert.match(h2.textOf(h2.all(hlaeRow2, node => node.tag === 'details')[0]), /No verified download transport/);
});

test('main list checkboxes drive bulk selection, header action, confirmation checkboxes and total', async () => {
  const h = loadUi();
  h.ui.renderPopover();
  let center = h.elements.get('#dependencyCenter');
  let summary = h.all(center, node => node.attrs?.['data-dep-selection-summary'] === 'true')[0];
  assert.equal(h.textOf(summary), '2 selected · 97.4 MB');
  let bulk = h.all(center, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update')[0];
  assert.ok(bulk);
  assert.equal(h.textOf(bulk), 'Install/update selected (2)');

  const geometryBox = h.all(center, node => node.tag === 'input' && node.attrs?.['data-dep-select'] === 'geometry')[0];
  assert.ok(geometryBox);
  geometryBox.attrs.onchange({ target: { checked: true } });
  center = h.elements.get('#dependencyCenter');
  summary = h.all(center, node => node.attrs?.['data-dep-selection-summary'] === 'true')[0];
  assert.match(h.textOf(summary), /^3 selected/);
  bulk = h.all(center, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update')[0];
  assert.equal(h.textOf(bulk), 'Install/update selected (3)');

  bulk.attrs.onclick();
  const modal = h.getModal();
  assert.ok(modal);
  assert.match(h.textOf(modal), /Install\/update selected dependencies\?/);
  const modalBoxes = h.all(modal, node => node.tag === 'input' && node.attrs?.type === 'checkbox');
  assert.deepEqual(
    modalBoxes.map(box => box.attrs['data-dep-pick']),
    ['hlae', 'ffmpeg', 'geometry'],
    'the confirmation lists the same selected items from the list view'
  );
  assert.equal(
    modalBoxes.every(box => box.attrs.checked === true),
    true
  );
  const total = h.all(modal, node => node.attrs?.['data-dep-selected-total'] === 'true')[0];
  assert.match(total.textContent, /^3 selected/);
  const ffmpegBox = modalBoxes.find(box => box.attrs['data-dep-pick'] === 'ffmpeg');
  ffmpegBox.attrs.onchange({ target: { checked: false } });
  assert.match(total.textContent, /^2 selected/);
  const submit = h.all(modal, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update-submit')[0];
  assert.equal(h.textOf(submit), 'Install/update selected');
  await submit.attrs.onclick();
  assert.deepEqual(Array.from(h.apiCalls.at(-1).ids), ['hlae', 'geometry']);

  h.ui.confirmUpdate(['hlae']);
  assert.match(h.textOf(h.getModal()), /Update selected dependencies\?/);
  assert.equal(
    h.textOf(h.all(h.getModal(), node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update-submit')[0]),
    'Update selected'
  );
  h.ui.confirmUpdate(['geometry']);
  assert.match(h.textOf(h.getModal()), /Install selected dependencies\?/);
  assert.equal(
    h.textOf(h.all(h.getModal(), node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update-submit')[0]),
    'Install selected'
  );

  const h2 = loadUi();
  h2.ui.renderPopover();
  let center2 = h2.elements.get('#dependencyCenter');
  const clear = h2.all(center2, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'clear-selection')[0];
  assert.ok(clear);
  clear.attrs.onclick();
  center2 = h2.elements.get('#dependencyCenter');
  assert.equal(h2.all(center2, node => node.attrs?.['data-dep-action'] === 'confirm-update').length, 0);
  assert.match(h2.textOf(h2.all(center2, node => node.attrs?.['data-dep-selection-summary'] === 'true')[0]), /Tick components/);
  const selectAll = h2.all(center2, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'select-all')[0];
  assert.ok(selectAll);
  selectAll.attrs.onclick();
  center2 = h2.elements.get('#dependencyCenter');
  const bulk2 = h2.all(center2, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'confirm-update')[0];
  assert.equal(h2.textOf(bulk2), 'Install/update selected (3)');
});

test('onboarding dialog groups required/optional, collapses details and blocks confirmation with nothing selected', () => {
  const h = loadUi();
  const data = sampleData();
  data.capabilities = { builtinDownload: true };
  data.onboarding = {
    pending: true,
    onboarded: false,
    items: [
      {
        kind: 'download',
        id: 'hlae',
        title: 'HLAE (Windows recording injector)',
        required: true,
        optional: false,
        state: 'missing',
        needsAction: true,
        available: true,
        action: 'install',
        version: 'v2.193.2',
        size: 1024 * 1024,
        license: 'MIT',
        source: 'https://source.example/hlae',
        url: 'https://dl.example/hlae.zip',
        sha256: 'e'.repeat(64),
        selectedDefault: true
      },
      {
        kind: 'download',
        id: 'geometry',
        title: 'Map collision geometry (awpy-data)',
        required: false,
        optional: true,
        state: 'missing',
        needsAction: true,
        available: true,
        action: 'install',
        version: '2000955',
        size: 45 * 1024 * 1024,
        selectedDefault: false
      },
      {
        kind: 'download',
        id: 'obs',
        title: 'OBS Studio (display capture)',
        required: false,
        optional: true,
        state: 'blocked',
        needsAction: true,
        available: true,
        blocked: true,
        blockedReason: 'Close CS2 before updating recording assets.',
        selectedDefault: false
      },
      {
        kind: 'download',
        id: 'ocr-small',
        title: 'PP-OCRv6 small OCR models',
        required: false,
        optional: true,
        state: 'missing',
        needsAction: true,
        available: false,
        selectedDefault: false
      }
    ]
  };
  h.state.dependencies.data = data;
  h.ui.showOnboarding();
  const modal = h.getModal();
  assert.ok(modal);
  const groups = h.all(modal, node => node.attrs?.['data-dep-onboarding-group']);
  assert.deepEqual(
    groups.map(group => group.attrs['data-dep-onboarding-group']),
    ['required', 'optional']
  );
  assert.match(h.textOf(groups[0]), /Required components/);
  assert.match(h.textOf(groups[1]), /Optional components/);
  const row = (root, id) => h.all(root, node => node.attrs?.['data-dep-id'] === id && node.attrs?.class?.includes('dep-consent-row'))[0];
  const hlaeRow = row(groups[0], 'hlae');
  assert.ok(hlaeRow);
  const hlaeBox = h.all(hlaeRow, node => node.tag === 'input')[0];
  assert.equal(hlaeBox.attrs.checked, true);
  assert.match(hlaeBox.attrs['aria-label'], /HLAE/);
  const hlaeDetails = h.all(hlaeRow, node => node.tag === 'details')[0];
  assert.ok(hlaeDetails, 'onboarding technical details are collapsed');
  assert.match(h.textOf(hlaeDetails), /https:\/\/source\.example\/hlae/);
  assert.match(h.textOf(hlaeDetails), /https:\/\/dl\.example\/hlae\.zip/);
  assert.match(h.textOf(hlaeDetails), /eeeeeeee/);
  assert.doesNotMatch(textOutsideDetails(hlaeRow, h.context), /https:\/\/source\.example\/hlae/);
  assert.match(textOutsideDetails(hlaeRow, h.context), /1 MB/);
  assert.match(textOutsideDetails(hlaeRow, h.context), /License: MIT/);

  const geometryRow = row(groups[1], 'geometry');
  assert.ok(geometryRow);
  assert.equal(h.all(geometryRow, node => node.tag === 'input')[0].attrs.checked, false);
  const obsRow = row(groups[1], 'obs');
  assert.match(h.textOf(obsRow), /Blocked/);
  assert.equal(h.all(obsRow, node => node.tag === 'input').length, 0, 'blocked onboarding items cannot be selected');
  const ocrRow = row(groups[1], 'ocr-small');
  assert.match(h.textOf(ocrRow), /Not available/);
  assert.equal(h.all(ocrRow, node => node.tag === 'input').length, 0, 'unavailable onboarding items cannot be selected');

  const total = h.all(modal, node => node.attrs?.['data-dep-selected-total'] === 'true')[0];
  const confirm = h.all(modal, node => node.tag === 'button' && node.attrs?.['data-dep-action'] === 'onboarding-install')[0];
  assert.equal(total.textContent, '1 selected · 1 MB');
  assert.equal(confirm.attrs.disabled, undefined);
  hlaeBox.attrs.onchange({ target: { checked: false } });
  assert.equal(total.textContent, '0 selected · 0 KB');
  assert.equal(confirm.attrs.disabled, true, 'confirmation cannot continue with nothing selected');
  h.all(geometryRow, node => node.tag === 'input')[0].attrs.onchange({ target: { checked: true } });
  assert.equal(total.textContent, '1 selected · 45 MB');
  assert.equal(confirm.attrs.disabled, undefined);
});
