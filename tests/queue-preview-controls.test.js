const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const presets = require('../src/lib/recordingPresets');
const RecordingDirector = require('../src/renderer/recording-director');
const { loadCatalog, flattenCatalog, createTranslator } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const read = file => fs.readFileSync(path.join(root, file), 'utf8');
const P1 = '76561190000000001';

function fakeH(tag, attrs = {}, ...children) {
  const node = {
    tag,
    attrs: { ...(attrs || {}) },
    children: children.flat(Infinity).filter(child => child != null && child !== false)
  };
  node.getAttribute = name => (name in node.attrs ? String(node.attrs[name]) : null);
  node.setAttribute = (name, value) => {
    node.attrs[name] = String(value);
  };
  node.classList = {
    toggle: (name, force) => {
      const classes = new Set(
        String(node.attrs.class || '')
          .split(/\s+/)
          .filter(Boolean)
      );
      const add = force === undefined ? !classes.has(name) : !!force;
      if (add) classes.add(name);
      else classes.delete(name);
      node.attrs.class = [...classes].join(' ');
      return add;
    }
  };
  return node;
}

const allNodes = node => {
  if (!node || typeof node !== 'object') return [];
  return [node, ...(node.children || []).filter(child => typeof child === 'object').flatMap(allNodes)];
};
const allText = node =>
  typeof node === 'string' ? [node] : node && typeof node === 'object' ? (node.children || []).flatMap(allText) : [];
const findBy = (tree, predicate) => allNodes(tree).filter(predicate);
const hasClass = (node, cls) =>
  String(node && node.attrs && node.attrs.class ? node.attrs.class : '')
    .split(/\s+/)
    .includes(cls);

function catalogData(extra = []) {
  return {
    presets: [...presets.listBuiltinPresets(), ...extra],
    builtinIds: presets.BUILTIN_PRESETS.map(preset => preset.id),
    defaultPresetId: 'pov-only',
    effectFields: presets.EFFECT_FIELDS,
    cameraFields: presets.CAMERA_FIELDS
  };
}

function queueItem(id = 'cand-a') {
  return {
    demo: { id: `demo-${id}`, path: `/demos/${id}.dem`, name: `${id}.dem`, customName: null, date: 1767225600000 },
    map: 'de_mirage',
    score: null,
    player: { steamid: P1, name: 'POV One' },
    highlight: { id, round: 1, title: '3K', kills: [], tags: [], weapons: ['ak47'] }
  };
}

function helperContext(translator, clipPreviewUI) {
  const toasts = [];
  const context = vm.createContext({
    hL: fakeH,
    loc: (key, vars) => translator.t(key, vars),
    locFn: fn => fn(),
    icon: svg => fakeH('svg', { svg }),
    ICONS: { play: 'play', x: 'x' },
    toast: (message, kind) => toasts.push({ message, kind }),
    ClipPreviewUI: clipPreviewUI,
    console
  });
  vm.runInContext(`${read('src/renderer/queue-preview-controls.js')}\nthis.QueuePreviewControls = QueuePreviewControls;`, context);
  return { context, controls: context.QueuePreviewControls, toasts };
}

test('shared queue preview helper renders progress/cancel/ready states and wires batch actions', () => {
  const catalog = catalogData();
  const translator = createTranslator({ catalog: loadCatalog(), language: 'en' });
  const item = queueItem();
  let batchState = { status: 'idle', total: 1, processed: 0, generated: 0, reused: 0, failed: 0, errors: [] };
  let previewState = 'ready';
  const generateCalls = [];
  const updateCalls = [];
  let cancelCalls = 0;
  let previewClicks = 0;
  const clipPreviewUI = {
    previewState: () => previewState,
    batchStatus: () => batchState,
    generateBatch: payload => {
      generateCalls.push(payload);
      payload.onUpdate({ status: 'done', total: 1, processed: 1, generated: 1, reused: 0, failed: 0, errors: [] });
      return Promise.resolve({});
    },
    cancelBatch: () => {
      cancelCalls++;
    }
  };
  const { controls, toasts } = helperContext(translator, clipPreviewUI);
  assert.equal(controls.available(), true);

  const idle = controls.renderActionNodes({
    jobs: () => [{ item, presetId: 'frag-pop' }],
    catalog,
    onUpdate: snapshot => updateCalls.push(snapshot),
    className: 'custom-generate'
  });
  assert.equal(idle.length, 1);
  const generateButton = idle[0];
  assert.equal(generateButton.tag, 'button');
  assert.ok(hasClass(generateButton, 'queue-preview-generate'));
  assert.ok(hasClass(generateButton, 'custom-generate'));
  assert.equal(generateButton.attrs.disabled, false);
  assert.equal(generateButton.attrs.title, translator.t('recordingDirector.generate_previews_title'));
  assert.ok(allText(generateButton).join(' ').includes(translator.t('recordingDirector.generate_previews')));
  generateButton.attrs.onclick();
  assert.equal(generateCalls.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(generateCalls[0].jobs.map(job => [job.item.highlight.id, job.presetId]))), [
    ['cand-a', 'frag-pop']
  ]);
  assert.equal(generateCalls[0].catalog, catalog);
  assert.equal(updateCalls.at(-1).status, 'done');
  assert.equal(toasts.at(-1).kind, 'ok');
  assert.equal(toasts.at(-1).message, translator.t('recordingDirector.previews_done', { ready: 1, total: 1 }));

  batchState = { status: 'running', total: 3, processed: 1, generated: 0, reused: 0, failed: 0, errors: [] };
  const running = controls.renderActionNodes({
    jobs: () => [{ item, presetId: 'frag-pop' }],
    catalog
  });
  assert.equal(running.length, 3);
  assert.equal(running[0].attrs.disabled, true, 'generate is disabled while running');
  assert.ok(hasClass(running[1], 'queue-preview-batch-status'));
  assert.equal(running[1].attrs.role, 'status');
  assert.ok(
    allText(running[1])
      .join(' ')
      .includes(translator.t('recordingDirector.previews_progress', { done: 1, total: 3 }))
  );
  assert.ok(hasClass(running[2], 'queue-preview-cancel'));
  running[2].attrs.onclick();
  assert.equal(cancelCalls, 1);

  const readyButton = controls.renderPreviewButton({
    item,
    presetId: 'frag-pop',
    catalog,
    className: 'hl-queue-preview',
    iconSvg: 'play',
    ariaLabel: ready => `${ready ? 'cached' : 'plain'}: cand-a`,
    onClick: () => previewClicks++
  });
  assert.ok(hasClass(readyButton, 'queue-preview-button'));
  assert.ok(hasClass(readyButton, 'hl-queue-preview'));
  assert.ok(hasClass(readyButton, 'is-ready'));
  assert.equal(readyButton.attrs.title, translator.t('recordingDirector.preview_cached_title'));
  assert.ok(readyButton.children.some(child => child && hasClass(child, 'queue-preview-ready')));
  readyButton.attrs.onclick();
  assert.equal(previewClicks, 1);

  previewState = 'none';
  const plainButton = controls.renderPreviewButton({
    item,
    presetId: 'frag-pop',
    catalog,
    className: 'hl-queue-preview',
    iconSvg: 'play',
    onClick: () => {}
  });
  assert.equal(hasClass(plainButton, 'is-ready'), false);
  assert.equal(
    plainButton.children.some(child => child && hasClass(child, 'queue-preview-ready')),
    false
  );
  assert.equal(plainButton.attrs.title, translator.t('recordingDirector.preview_title'));
});

test('highlights clip queue action row shows Generate previews, prominent Recording director and ready state', () => {
  const catalog = catalogData();
  const translator = createTranslator({ catalog: loadCatalog(), language: 'en' });
  const item = queueItem();
  const key = RecordingDirector.queueKey(item);
  let batchState = { status: 'idle', total: 1, processed: 0, generated: 0, reused: 0, failed: 0, errors: [] };
  let previewState = 'ready';
  const generateCalls = [];
  let cancelCalls = 0;
  let directorOpens = 0;
  const openCalls = [];
  const clipPreviewUI = {
    previewState: () => previewState,
    batchStatus: () => batchState,
    generateBatch: payload => {
      generateCalls.push(payload);
      return Promise.resolve({});
    },
    cancelBatch: () => {
      cancelCalls++;
    },
    open: payload => openCalls.push(payload)
  };
  const RecordingDirectorCtx = {
    ...RecordingDirector,
    open: () => {
      directorOpens++;
    }
  };
  const state = {
    view: 'highlights',
    hl: {
      queue: new Map(),
      presetByKey: new Map(),
      queueOpen: false,
      presetCatalog: catalog,
      defaultPresetId: 'pov-only',
      director: false
    },
    recording: null,
    recordStarting: false,
    clips: []
  };
  const context = vm.createContext({
    state,
    h: fakeH,
    hL: fakeH,
    loc: (key, vars) => translator.t(key, vars),
    locFn: fn => fn(),
    trKey: (key, vars) => translator.t(key, vars),
    trText: (text, vars) => translator.tr(text, vars),
    icon: svg => fakeH('svg', { svg }),
    ICONS: { play: 'play', x: 'x', rec: 'rec', check: 'check', film: 'film' },
    PICK_ICONS: { star: 'star' },
    RecordingDirector: RecordingDirectorCtx,
    ClipPreviewUI: clipPreviewUI,
    HighlightRating: { starsForScore: () => 3 },
    mapThumb: map => fakeH('img', { class: 'map-thumb', map }),
    avatar: name => fakeH('span', { class: 'avatar' }, name),
    mapName: map => map,
    fmtShort: value => `date-${value}`,
    toast: () => {},
    $: () => null,
    api: {},
    document: { querySelector: () => null, querySelectorAll: () => [], activeElement: null },
    window: { addEventListener() {}, innerWidth: 1920, innerHeight: 1080 },
    navigator: { clipboard: { writeText: async () => {} } },
    renderContent: () => {},
    renderKeyedContent: () => {},
    navConsumePendingScroll: () => {},
    console
  });
  vm.runInContext(`${read('src/renderer/queue-preview-controls.js')}\nthis.QueuePreviewControls = QueuePreviewControls;`, context);
  vm.runInContext(
    `${read('src/renderer/highlights.js')}\nthis.__hlQueueBar = hlQueueBar; this.__hlRefreshQueueBar = hlRefreshQueueBar;`,
    context
  );
  Object.assign(state.hl, {
    queue: new Map([[key, item]]),
    presetByKey: new Map([[key, ['frag-pop', 'clean-plate']]]),
    presetCatalog: catalog
  });
  const tree = context.__hlQueueBar();
  const buttons = findBy(tree, node => node.tag === 'button');
  const generate = buttons.find(button => hasClass(button, 'queue-preview-generate'));
  assert.ok(generate, 'Generate previews button is in the Highlights queue action row');
  assert.ok(hasClass(generate, 'hl-queue-generate'));
  assert.equal(generate.attrs.title, translator.t('recordingDirector.generate_previews_title'));
  generate.attrs.onclick();
  assert.equal(generateCalls.length, 1);
  assert.deepEqual(
    JSON.parse(JSON.stringify(generateCalls[0].jobs.map(job => [job.item.highlight.id, job.presetId]))),
    [['cand-a', 'frag-pop']],
    'batch uses the first/active preset like the row Preview button'
  );

  const director = buttons.find(button => hasClass(button, 'hl-queue-director'));
  assert.ok(director, 'Recording director button is in the Highlights queue action row');
  assert.ok(hasClass(director, 'hl-director-btn'), 'uses the prominent accent director style');
  assert.ok(allText(director).join(' ').includes(translator.t('recordingDirector.open')));
  director.attrs.onclick();
  assert.equal(directorOpens, 1);

  const rowPreview = buttons.find(button => hasClass(button, 'hl-queue-preview'));
  assert.ok(rowPreview, 'queued row Preview button renders');
  assert.ok(hasClass(rowPreview, 'queue-preview-button'));
  assert.ok(hasClass(rowPreview, 'is-ready'));
  assert.ok(rowPreview.children.some(child => child && hasClass(child, 'queue-preview-ready')));
  rowPreview.attrs.onclick();
  assert.equal(openCalls.length, 1);
  assert.equal(openCalls[0].presetId, 'frag-pop');

  batchState = { status: 'running', total: 2, processed: 1, generated: 0, reused: 0, failed: 0, errors: [] };
  const runningTree = context.__hlQueueBar();
  const runningButtons = findBy(runningTree, node => node.tag === 'button');
  assert.equal(runningButtons.find(button => hasClass(button, 'queue-preview-generate')).attrs.disabled, true);
  const status = findBy(runningTree, node => hasClass(node, 'queue-preview-batch-status'))[0];
  assert.ok(status);
  assert.ok(
    allText(status)
      .join(' ')
      .includes(translator.t('recordingDirector.previews_progress', { done: 1, total: 2 }))
  );
  const cancel = runningButtons.find(button => hasClass(button, 'queue-preview-cancel'));
  assert.ok(cancel);
  cancel.attrs.onclick();
  assert.equal(cancelCalls, 1);

  // Batch updates while the Recording director subpage is open refresh that view too.
  let rendered = 0;
  context.renderHighlights = () => {
    rendered++;
  };
  context.$ = () => ({ querySelector: () => null });
  state.hl.director = true;
  context.__hlRefreshQueueBar();
  assert.equal(rendered, 1, 'highlights refresh helper repaints the active Recording director view');
});

test('Recording director queue panel shows the same Generate previews/progress/cancel/ready controls', () => {
  const catalog = catalogData();
  const translator = createTranslator({ catalog: loadCatalog(), language: 'hu' });
  const item = queueItem();
  const key = RecordingDirector.queueKey(item);
  let batchState = { status: 'idle', total: 1, processed: 0, generated: 0, reused: 0, failed: 0, errors: [] };
  let previewState = 'ready';
  const generateCalls = [];
  const openCalls = [];
  let cancelCalls = 0;
  const ClipPreviewUI = {
    previewState: () => previewState,
    batchStatus: () => batchState,
    generateBatch: payload => {
      generateCalls.push(payload);
      return Promise.resolve({});
    },
    cancelBatch: () => {
      cancelCalls++;
    },
    open: payload => openCalls.push(payload)
  };
  const state = {
    view: 'highlights',
    hl: {
      queue: new Map(),
      presetByKey: new Map(),
      defaultPresetId: 'pov-only',
      presetCatalog: catalog,
      presetsLoading: false,
      presetsError: null,
      director: true,
      directorEditing: null,
      directorEditorError: '',
      directorSaving: false
    }
  };
  const context = vm.createContext({
    state,
    h: fakeH,
    hL: fakeH,
    loc: (keyName, vars) => translator.t(keyName, vars),
    locFn: fn => fn(),
    trKey: (keyName, vars) => translator.t(keyName, vars),
    trText: (text, vars) => translator.tr(text, vars),
    icon: svg => fakeH('svg', { svg }),
    ICONS: { x: 'x', trash: 'trash', film: 'film', check: 'check', rec: 'rec' },
    toast: () => {},
    spinner: px => fakeH('span', { class: 'spinner', size: px }),
    modal: content => content,
    closeModal: () => {},
    mapThumb: map => fakeH('img', { class: 'map-thumb', map }),
    avatar: (name, steamid) => fakeH('span', { class: 'avatar', name, steamid }),
    mapName: map => map,
    fmtShort: ms => `date-${ms}`,
    fmtDate: ms => `date-${ms}`,
    renderHighlights: () => {},
    navBatch: fn => fn(),
    ClipPreviewUI,
    api: {
      presetsList: async () => catalog,
      presetsSave: async payload => payload,
      presetsDelete: async () => true
    },
    console
  });
  vm.runInContext(`${read('src/renderer/queue-preview-controls.js')}\nthis.QueuePreviewControls = QueuePreviewControls;`, context);
  vm.runInContext(`${read('src/renderer/recording-director.js')}\nthis.__director = RecordingDirector;`, context);
  const director = context.__director;
  state.hl.queue.set(key, item);
  state.hl.presetByKey.set(key, ['frag-pop', 'clean-plate']);

  let tree = director.render();
  const actionsRow = findBy(tree, node => hasClass(node, 'director-queue-actions'))[0];
  assert.ok(actionsRow, 'Recording director queue has a shared preview action row');
  const generate = findBy(tree, node => node.tag === 'button' && hasClass(node, 'queue-preview-generate'))[0];
  assert.ok(generate, 'Generate previews button is visible in Recording director');
  assert.ok(hasClass(generate, 'director-queue-generate'));
  assert.equal(generate.attrs.title, translator.t('recordingDirector.generate_previews_title'));
  generate.attrs.onclick();
  assert.equal(generateCalls.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(generateCalls[0].jobs.map(job => [job.item.highlight.id, job.presetId]))), [
    ['cand-a', 'frag-pop']
  ]);

  const rowPreview = findBy(tree, node => node.tag === 'button' && hasClass(node, 'director-queue-preview'))[0];
  assert.ok(rowPreview);
  assert.ok(hasClass(rowPreview, 'queue-preview-button'));
  assert.ok(hasClass(rowPreview, 'is-ready'));
  assert.ok(rowPreview.children.some(child => child && hasClass(child, 'queue-preview-ready')));
  rowPreview.attrs.onclick();
  assert.equal(openCalls.length, 1);
  assert.equal(openCalls[0].presetId, 'frag-pop');

  batchState = { status: 'running', total: 4, processed: 2, generated: 1, reused: 1, failed: 0, errors: [] };
  tree = director.render();
  const status = findBy(tree, node => hasClass(node, 'queue-preview-batch-status'))[0];
  assert.ok(status, 'progress shown in Recording director');
  assert.ok(
    allText(status)
      .join(' ')
      .includes(translator.t('recordingDirector.previews_progress', { done: 2, total: 4 }))
  );
  const cancel = findBy(tree, node => node.tag === 'button' && hasClass(node, 'queue-preview-cancel'))[0];
  assert.ok(cancel, 'cancel shown in Recording director');
  cancel.attrs.onclick();
  assert.equal(cancelCalls, 1);
  const runningGenerate = findBy(tree, node => node.tag === 'button' && hasClass(node, 'queue-preview-generate'))[0];
  assert.equal(runningGenerate.attrs.disabled, true);

  // Empty queue keeps the action visible but disabled in the director panel too.
  batchState = { status: 'done', total: 0, processed: 0, generated: 0, reused: 0, failed: 0, errors: [] };
  state.hl.queue.clear();
  tree = director.render();
  const emptyGenerate = findBy(tree, node => node.tag === 'button' && hasClass(node, 'queue-preview-generate'))[0];
  assert.ok(emptyGenerate);
  assert.equal(emptyGenerate.attrs.disabled, true);
});

test('queue preview action row styles and script load order support both tabs', () => {
  const html = read('src/renderer/index.html');
  const highlights = read('src/renderer/highlights.js');
  const director = read('src/renderer/recording-director.js');
  const styles = read('src/renderer/styles.css');
  const entries = flattenCatalog(loadCatalog());
  assert.ok(html.indexOf('src="clip-preview.js"') < html.indexOf('src="queue-preview-controls.js"'));
  assert.ok(html.indexOf('src="queue-preview-controls.js"') < html.indexOf('src="highlights.js"'));
  assert.match(highlights, /QueuePreviewControls\.renderActionNodes\(/);
  assert.match(highlights, /QueuePreviewControls\.renderPreviewButton\(/);
  assert.match(highlights, /hl-director-btn hl-queue-director/);
  assert.match(director, /QueuePreviewControls\.renderActionNodes\(/);
  assert.match(director, /QueuePreviewControls\.renderPreviewButton\(/);
  assert.match(styles, /\.hl-director-btn\s*\{[\s\S]*?var\(--accent\)[\s\S]*?\}/);
  assert.match(styles, /\.hl-director-btn\s*\{[\s\S]*?linear-gradient/);
  assert.match(styles, /\.director-queue-actions\s*\{[\s\S]*?flex-wrap:\s*wrap/);
  assert.match(styles, /\.queue-preview-batch-status\s*\{/);
  assert.match(styles, /\.queue-preview-button\.is-ready\s*\{/);
  assert.match(styles, /\.queue-preview-ready\s*\{/);
  for (const key of [
    'recordingDirector.open',
    'recordingDirector.open_title',
    'recordingDirector.generate_previews',
    'recordingDirector.generate_previews_title',
    'recordingDirector.generating_previews',
    'recordingDirector.cancel_previews',
    'recordingDirector.previews_progress',
    'recordingDirector.preview_cached_title'
  ]) {
    assert.ok(entries[key], `${key} exists`);
    assert.ok(entries[key].en.trim() && entries[key].hu.trim(), `${key} is localized EN/HU`);
  }
});
