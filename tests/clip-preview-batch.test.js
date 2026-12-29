const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ClipPreview = require('../src/lib/clipPreview');
const ClipPreviewRender = require('../src/lib/clipPreviewRender');
const ClipPreviewBatch = require('../src/lib/clipPreviewBatch');
const presets = require('../src/lib/recordingPresets');
const RecordingDirector = require('../src/renderer/recording-director');
const ClipTiming = require('../src/lib/clipTiming');
const { loadCatalog, flattenCatalog, createTranslator } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const P1 = '76561190000000001';

function builtinCatalog(extra = []) {
  return {
    presets: [...presets.listBuiltinPresets(), ...extra],
    builtinIds: presets.BUILTIN_PRESETS.map(preset => preset.id),
    defaultPresetId: 'pov-only',
    effectFields: presets.EFFECT_FIELDS,
    cameraFields: presets.CAMERA_FIELDS
  };
}

function customPreset(id, effects) {
  return presets.normalizePreset({ id, name: `Custom ${id}`, effects });
}

function itemFor(candidateId, overrides = {}) {
  return {
    demo: { id: `demo-${candidateId}`, path: `/demos/${candidateId}.dem`, date: 1, customName: null },
    map: 'de_mirage',
    score: null,
    player: { steamid: P1, name: 'POV One' },
    highlight: { id: candidateId, round: 1 },
    ...overrides
  };
}

function minimalReplay() {
  return {
    map: 'de_mirage',
    tickrate: 64,
    players: [{ steamid: P1, name: 'POV One' }],
    rounds: [],
    kills: [],
    shots: [],
    nades: [],
    track: null
  };
}

function sourceFor(item, preset) {
  const highlight = {
    round: item.highlight?.round ?? 1,
    tickrate: 64,
    segments: [{ start: 1000, end: 1128 }],
    kills: []
  };
  return {
    replay: minimalReplay(),
    highlight,
    player: item.player || { steamid: P1, name: 'POV One', slot: 1 },
    recordingMetadata: { roster: [], clips: [] },
    preset,
    demoPath: item.demo?.path || item.demoPath || '',
    mapSource: { status: 'missing', mapName: 'de_mirage' },
    mapBlockout: null
  };
}

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

async function waitFor(predicate, label = 'condition', tries = 400) {
  for (let i = 0; i < tries; i++) {
    if (predicate()) return;
    await new Promise(resolve => setTimeout(resolve, 2));
  }
  throw new Error(`Timed out waiting for ${label}`);
}

function samplePlan(name = 'fake') {
  return {
    version: 1,
    map: 'de_mirage',
    frames: [{ index: 0, tick: 1000, timeSec: 0, players: [] }],
    players: [],
    clip: { startTick: 1000, endTick: 1064, durationSec: 1 },
    preset: { id: name }
  };
}

test('preview cache keys bind highlight identity, effective preset and plan fingerprint', () => {
  const itemA = itemFor('cand-a');
  const itemB = itemFor('cand-b');
  const presetA = presets.getBuiltinPreset('death-orbit');
  const presetB = presets.getBuiltinPreset('frag-pop');
  const fp1 = ClipPreviewBatch.planFingerprint({
    previewVersion: ClipPreview.PREVIEW_VERSION,
    clipTiming: { beforeSec: 2, afterSec: 2 }
  });
  const fp2 = ClipPreviewBatch.planFingerprint({
    previewVersion: ClipPreview.PREVIEW_VERSION,
    clipTiming: { beforeSec: 3, afterSec: 2 }
  });
  const key = overrides =>
    ClipPreviewBatch.cacheKey({
      item: itemA,
      preset: presetA,
      presetId: 'death-orbit',
      planFingerprint: fp1,
      ...overrides
    });
  const base = key({});
  assert.equal(key({}), base, 'same identity/preset/plan is stable');
  assert.notEqual(key({ item: itemB }), base, 'different highlight identity changes key');
  assert.notEqual(key({ item: { ...itemA, demo: { ...itemA.demo, path: '/demos/other.dem' } } }), base, 'different demo path changes key');
  assert.notEqual(key({ item: { ...itemA, player: { ...itemA.player, steamid: '76561190000000099' } } }), base);
  assert.notEqual(key({ preset: presetB, presetId: 'frag-pop' }), base, 'different preset changes key');
  assert.notEqual(
    key({ preset: { ...presetA, effects: { ...presetA.effects, slowmo: false } } }),
    base,
    'edited effective effects change key even with same preset id'
  );
  assert.notEqual(
    key({ preset: { ...presetA, camera: { ...presetA.camera, distance: 99 } } }),
    base,
    'edited effective camera changes key even with same preset id'
  );
  assert.notEqual(key({ planFingerprint: fp2 }), base, 'clip timing/plan fingerprint changes key');
  assert.equal(key({ preset: JSON.parse(JSON.stringify(presetA)) }), base, 'equivalent cloned preset keeps the same key');
});

test('preview cache is bounded by entry count and bytes with LRU eviction', () => {
  const cache = ClipPreviewBatch.createPreviewCache({ maxEntries: 2, maxBytes: 1024 * 1024 });
  cache.set('a', { plan: samplePlan('a') });
  cache.set('b', { plan: samplePlan('b') });
  assert.equal(cache.size(), 2);
  assert.ok(cache.get('a'), 'get touches a');
  cache.set('c', { plan: samplePlan('c') });
  assert.equal(cache.size(), 2);
  assert.equal(cache.peek('a')?.plan.preset.id, 'a');
  assert.equal(cache.peek('b'), null, 'least recently used entry evicted');
  assert.equal(cache.peek('c')?.plan.preset.id, 'c');

  const byteCache = ClipPreviewBatch.createPreviewCache({ maxEntries: 10, maxBytes: 3000 });
  byteCache.set('one', { plan: samplePlan('one') }, 2000);
  byteCache.set('two', { plan: samplePlan('two') }, 2000);
  assert.equal(byteCache.size(), 1);
  assert.equal(byteCache.peek('two')?.plan.preset.id, 'two');
  assert.equal(byteCache.peek('one'), null);
  assert.ok(byteCache.bytes() <= 3000);
});

test('batch runner reports progress, reuses cached entries, handles failures and keeps completed work on cancel', async () => {
  const cache = ClipPreviewBatch.createPreviewCache();
  const itemA = itemFor('cand-a');
  const itemB = itemFor('cand-b');
  const itemC = itemFor('cand-c');
  const itemD = itemFor('cand-d');
  const preset = presets.getBuiltinPreset('pov-only');
  const fp = ClipPreviewBatch.planFingerprint({ previewVersion: 1, clipTiming: null });
  const keyFor = item => ClipPreviewBatch.cacheKey({ item, preset, presetId: 'pov-only', planFingerprint: fp });
  const calls = [];
  let deferredB = deferred();
  let deferredD = deferred();
  const runner = ClipPreviewBatch.createBatchRunner({
    cache,
    yieldFn: () => new Promise(resolve => setTimeout(resolve, 0)),
    previewPlan: async ({ item }) => {
      const id = item.highlight.id;
      calls.push(id);
      if (id === 'cand-b') return deferredB.promise;
      if (id === 'cand-d') return deferredD.promise;
      if (id === 'cand-c') throw new Error('broken clip');
      return sourceFor(item, preset);
    },
    buildPlan: ({ source }) =>
      ClipPreview.buildPreviewPlan({
        replay: source.replay,
        highlight: source.highlight,
        player: source.player,
        recordingMetadata: source.recordingMetadata,
        preset: source.preset
      }),
    prepare: async () => ({ scene: { prepared: true }, radarContext: { radar: true } })
  });
  const snapshots = [];
  const jobs = [itemA, itemB, itemC, itemD].map(item => ({
    item,
    presetId: 'pov-only',
    preset,
    key: keyFor(item)
  }));
  const controller = runner.start(jobs, {
    planFingerprint: fp,
    onProgress: snapshot => snapshots.push(snapshot)
  });
  await waitFor(() => calls.includes('cand-b'), 'second job to start');
  assert.equal(cache.peek(keyFor(itemA))?.plan?.frames?.length > 0, true, 'first clip completed before cancel');
  assert.equal(snapshots.at(-1).processed, 1);
  controller.cancel();
  await controller.promise;
  assert.equal(controller.state.status, 'cancelled');
  assert.equal(cache.peek(keyFor(itemA))?.scene?.prepared, true, 'completed entry preserved on cancel');
  deferredB.resolve(sourceFor(itemB, preset));
  await new Promise(resolve => setTimeout(resolve, 15));
  assert.equal(cache.peek(keyFor(itemB)), null, 'in-flight cancelled job is not committed');
  assert.equal(calls.includes('cand-c'), false, 'pending failed/cancelled jobs are not started');
  assert.equal(calls.includes('cand-d'), false, 'pending jobs after cancel are not started');

  // Re-running reuses completed A, generates B, records C's failure and keeps D pending until resolved.
  deferredB = deferred();
  deferredD = deferred();
  calls.length = 0;
  const rerunSnapshots = [];
  const rerun = runner.start(
    [itemA, itemB, itemC, itemD].map(item => ({ item, presetId: 'pov-only', preset, key: keyFor(item) })),
    {
      planFingerprint: fp,
      onProgress: snapshot => rerunSnapshots.push(snapshot)
    }
  );
  await waitFor(() => calls.includes('cand-b'), 're-run B request');
  assert.equal(calls.includes('cand-a'), false, 'cached clip A is reused without calling previewPlan');
  deferredB.resolve(sourceFor(itemB, preset));
  await waitFor(() => calls.includes('cand-c'), 'failed clip C to be attempted');
  await waitFor(() => calls.includes('cand-d'), 'last clip D to start');
  deferredD.resolve(sourceFor(itemD, preset));
  await rerun.promise;
  assert.equal(rerun.state.status, 'done');
  assert.equal(rerun.state.total, 4);
  assert.equal(rerun.state.processed, 4);
  assert.equal(rerun.state.generated, 2, 'B and D generated');
  assert.equal(rerun.state.reused, 1, 'A reused from cache');
  assert.equal(rerun.state.failed, 1, 'C failed without aborting the batch');
  assert.equal(rerun.state.errors.length, 1);
  assert.match(rerun.state.errors[0].message, /broken clip/);
  assert.equal(cache.peek(keyFor(itemB))?.scene?.prepared, true);
  assert.equal(cache.peek(keyFor(itemC)), null);
  assert.equal(rerunSnapshots[0].status, 'running');
  assert.equal(rerunSnapshots.at(-1).status, 'done');
});

function createFakeCtx(canvas, calls = []) {
  const gradient = { addColorStop() {} };
  return {
    canvas,
    calls,
    globalAlpha: 1,
    fillStyle: '#000',
    strokeStyle: '#000',
    lineWidth: 1,
    font: '',
    textAlign: 'center',
    textBaseline: 'alphabetic',
    shadowBlur: 0,
    shadowColor: '',
    lineCap: 'round',
    lineJoin: 'round',
    save() {},
    restore() {},
    translate() {},
    scale() {},
    rotate() {},
    setTransform() {},
    clearRect() {},
    fillRect() {},
    strokeRect() {},
    beginPath() {},
    closePath() {},
    moveTo() {},
    lineTo() {},
    arc() {},
    ellipse() {},
    fill() {},
    stroke() {},
    fillText() {},
    strokeText() {},
    measureText(text) {
      return { width: String(text || '').length * 5 };
    },
    createLinearGradient() {
      return gradient;
    },
    createRadialGradient() {
      return gradient;
    },
    drawImage() {},
    setLineDash() {},
    roundRect() {}
  };
}

function createPreviewUISetup({ previewPlan, catalog = builtinCatalog() }) {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'clip-preview.js'), 'utf8');
  const translator = createTranslator({ catalog: loadCatalog(), language: 'en' });
  const trKey = (key, vars) => translator.t(key, vars);
  let lastModal = null;
  const timers = new Set();
  function fakeNode(tag, attrs = {}, ...children) {
    const node = {
      tag,
      attrs: { ...attrs },
      children: [],
      textContent: '',
      value: attrs.value,
      src: attrs.src,
      setAttribute(key, value) {
        this.attrs[key] = value;
      },
      querySelector(sel) {
        const cls = sel.startsWith('.') ? sel.slice(1) : sel;
        const stack = [...this.children];
        while (stack.length) {
          const item = stack.shift();
          if (item && typeof item === 'object') {
            const classes = String(item.attrs?.class || '').split(/\s+/);
            if (classes.includes(cls)) return item;
            if (Array.isArray(item.children)) stack.push(...item.children);
          }
        }
        return null;
      },
      replaceChildren(...next) {
        this.children = next.flat(Infinity).filter(child => child != null && child !== false);
      }
    };
    if (tag === 'canvas') {
      node.width = Number(attrs.width) || 960;
      node.height = Number(attrs.height) || 540;
      const calls = [];
      node.calls = calls;
      node.getContext = () => createFakeCtx(node, calls);
    }
    node.children = children.flat(Infinity).filter(child => child != null && child !== false);
    return node;
  }
  const counts = { prepareScene: 0, resolveContext: 0, drawRadar: 0, apiPlan: 0 };
  const radarDrawContexts = [];
  const RenderWrapper = {
    ...ClipPreviewRender,
    prepareScene: (plan, options) => {
      counts.prepareScene++;
      return ClipPreviewRender.prepareScene(plan, options);
    }
  };
  const ClipPreview2DMock = {
    resolveContext: async () => {
      counts.resolveContext++;
      return { resolvedContext: true, stats: { x0: -600, x1: 600, y0: -600, y1: 600, floorZ: 0 } };
    },
    drawRadar: (ctx, plan, frame, context) => {
      counts.drawRadar++;
      radarDrawContexts.push(context);
      return { mode: 'schematic' };
    }
  };
  const state = {
    view: 'highlights',
    settings: { clipTiming: { beforeSec: 2, afterSec: 2 } },
    hl: { presetCatalog: catalog, queue: new Map(), presetByKey: new Map(), defaultPresetId: 'pov-only' }
  };
  const context = vm.createContext({
    state,
    h: fakeNode,
    hL: fakeNode,
    loc: (key, vars) => trKey(key, vars),
    locFn: fn => fn(),
    icon: svg => fakeNode('svg', { svg }),
    ICONS: { x: 'x', check: 'check', play: 'play' },
    toast: () => {},
    spinner: px => fakeNode('span', { class: 'spinner', size: px }),
    modal: content => {
      lastModal = content;
      return content;
    },
    closeModal: cb => {
      if (typeof cb === 'function') cb();
    },
    trKey,
    renderHighlights: () => {},
    RecordingDirector,
    ClipPreview,
    ClipPreviewRender: RenderWrapper,
    ClipPreview2D: ClipPreview2DMock,
    ClipPreviewBatch,
    ClipTiming,
    api: {
      presetsList: async () => ({ ...catalog }),
      previewPlan: async payload => {
        counts.apiPlan++;
        return previewPlan(payload);
      },
      record: () => {
        throw new Error('preview batch must never call api.record');
      }
    },
    setTimeout: (fn, ms) => {
      const timer = setTimeout(fn, ms);
      timers.add(timer);
      return timer;
    },
    clearTimeout: timer => {
      timers.delete(timer);
      clearTimeout(timer);
    },
    console
  });
  vm.runInContext(`${source}\nthis.__previewUI = ClipPreviewUI;`, context);
  const ui = context.__previewUI;
  return {
    ui,
    state,
    trKey,
    counts,
    radarDrawContexts,
    lastModal: () => lastModal,
    cleanup: () => {
      ui.close();
      for (const timer of timers) clearTimeout(timer);
      timers.clear();
    }
  };
}

test('queued preview batch caches generated plans and cached Preview open skips IPC and scene preparation', async () => {
  const catalog = builtinCatalog();
  const itemA = itemFor('cand-a');
  const itemB = itemFor('cand-b');
  const setup = createPreviewUISetup({
    catalog,
    previewPlan: async ({ item, preset }) =>
      sourceFor(
        item,
        catalog.presets.find(entry => entry.id === preset)
      )
  });
  try {
    const snapshots = [];
    const controller = await setup.ui.generateBatch({
      jobs: [
        { item: itemA, presetId: 'death-orbit' },
        { item: itemB, presetId: 'pov-only' }
      ],
      catalog,
      onUpdate: snapshot => snapshots.push(snapshot)
    });
    await controller.promise;
    assert.equal(setup.counts.apiPlan, 2);
    assert.equal(setup.counts.prepareScene, 2, 'batch prepares each scene');
    assert.equal(setup.counts.resolveContext, 2, 'batch resolves each 2D radar context');
    assert.equal(snapshots[0].status, 'running');
    assert.equal(snapshots[0].total, 2);
    assert.equal(snapshots.at(-1).status, 'done');
    assert.equal(snapshots.at(-1).processed, 2);
    assert.equal(snapshots.at(-1).generated, 2);
    assert.equal(setup.ui.batchStatus().status, 'done');
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'death-orbit', catalog }), 'ready', 'first queued item ready');
    assert.equal(setup.ui.previewState({ item: itemB, presetId: 'pov-only', catalog }), 'ready');
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'frag-pop', catalog }), 'none');

    await setup.ui.open({ item: itemA, presetId: 'death-orbit', catalog });
    assert.ok(setup.lastModal(), 'preview modal opened from cache');
    assert.equal(setup.counts.apiPlan, 2, 'cached Preview open does not call previewPlan again');
    assert.equal(setup.counts.prepareScene, 2, 'cached Preview open reuses prepared scene');
    assert.equal(setup.counts.resolveContext, 2, 'cached Preview open reuses radar context');
    assert.ok(
      setup.radarDrawContexts.some(context => context && context.resolvedContext === true),
      'cached radar context is used when drawing the 2D pane'
    );
  } finally {
    setup.cleanup();
  }
});

test('cancelling a preview batch keeps completed previews and stops pending work', async () => {
  const catalog = builtinCatalog();
  const itemA = itemFor('cand-a');
  const itemB = itemFor('cand-b');
  const itemC = itemFor('cand-c');
  const calls = [];
  const pendingB = deferred();
  let holdB = true;
  const setup = createPreviewUISetup({
    catalog,
    previewPlan: async ({ item, preset }) => {
      const id = item.highlight.id;
      calls.push(id);
      if (id === 'cand-b' && holdB) return pendingB.promise;
      return sourceFor(
        item,
        catalog.presets.find(entry => entry.id === preset)
      );
    }
  });
  try {
    const jobs = [
      { item: itemA, presetId: 'pov-only' },
      { item: itemB, presetId: 'pov-only' },
      { item: itemC, presetId: 'pov-only' }
    ];
    const controller = await setup.ui.generateBatch({ jobs, catalog });
    await waitFor(() => calls.includes('cand-b'), 'batch to reach the second clip');
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'pov-only', catalog }), 'ready');
    assert.equal(setup.ui.previewState({ item: itemB, presetId: 'pov-only', catalog }), 'pending');

    setup.ui.cancelBatch();
    await controller.promise;
    assert.equal(setup.ui.batchStatus().status, 'cancelled');
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'pov-only', catalog }), 'ready');

    pendingB.resolve(
      sourceFor(
        itemB,
        catalog.presets.find(entry => entry.id === 'pov-only')
      )
    );
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(setup.ui.previewState({ item: itemB, presetId: 'pov-only', catalog }), 'none');
    assert.equal(calls.includes('cand-c'), false, 'pending clip was never started');

    // The completed first clip still opens from cache; the next batch reuses it and generates B.
    await setup.ui.open({ item: itemA, presetId: 'pov-only', catalog });
    assert.equal(calls.filter(id => id === 'cand-a').length, 1, 'completed preview reused on open');
    holdB = false;
    const rerun = await setup.ui.generateBatch({
      jobs: [
        { item: itemA, presetId: 'pov-only' },
        { item: itemB, presetId: 'pov-only' }
      ],
      catalog
    });
    await rerun.promise;
    assert.equal(rerun.state.reused, 1);
    assert.equal(rerun.state.generated, 1);
    assert.equal(calls.filter(id => id === 'cand-a').length, 1, 'reused cached preview in rerun');
    assert.equal(setup.ui.previewState({ item: itemB, presetId: 'pov-only', catalog }), 'ready');
  } finally {
    setup.cleanup();
  }
});

test('preset edits and pending invalidation never serve stale previews', async () => {
  const presetA = customPreset('custom-look', { slowmo: false });
  const presetB = customPreset('custom-look', { slowmo: true });
  const catalogA = builtinCatalog([presetA]);
  const catalogB = builtinCatalog([presetB]);
  const itemA = itemFor('cand-a');
  const itemB = itemFor('cand-b');
  const calls = [];
  const pendingB = deferred();
  let holdB = false;
  let activeCatalog = catalogA;
  const setup = createPreviewUISetup({
    catalog: catalogA,
    previewPlan: async ({ item, preset }) => {
      const id = item.highlight.id;
      calls.push(`${id}:${preset}`);
      if (id === 'cand-b' && holdB) return pendingB.promise;
      const presetDef = activeCatalog.presets.find(entry => entry.id === preset);
      return sourceFor(item, presetDef);
    }
  });
  try {
    const first = await setup.ui.generateBatch({
      jobs: [{ item: itemA, presetId: 'custom-look' }],
      catalog: catalogA
    });
    await first.promise;
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'custom-look', catalog: catalogA }), 'ready');
    assert.equal(
      setup.ui.previewState({ item: itemA, presetId: 'custom-look', catalog: catalogB }),
      'none',
      'edited preset key misses old cache'
    );

    // Opening with the edited preset regenerates the preview instead of serving the stale plan.
    activeCatalog = catalogB;
    setup.state.hl.presetCatalog = catalogB;
    await setup.ui.open({ item: itemA, presetId: 'custom-look', catalog: catalogB });
    assert.equal(calls.filter(call => call === 'cand-a:custom-look').length, 2);
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'custom-look', catalog: catalogB }), 'ready');

    // Pending batch work is stopped on preset change/invalidation, while ready previews stay cached.
    holdB = true;
    const pendingController = await setup.ui.generateBatch({
      jobs: [{ item: itemB, presetId: 'pov-only' }],
      catalog: catalogB
    });
    await waitFor(() => calls.includes('cand-b:pov-only'), 'pending job before preset change');
    setup.ui.invalidatePending();
    await pendingController.promise;
    assert.equal(setup.ui.batchStatus().status, 'cancelled');
    pendingB.resolve(
      sourceFor(
        itemB,
        catalogB.presets.find(p => p.id === 'pov-only')
      )
    );
    await new Promise(resolve => setTimeout(resolve, 20));
    assert.equal(setup.ui.previewState({ item: itemB, presetId: 'pov-only', catalog: catalogB }), 'none');
    assert.equal(setup.ui.previewState({ item: itemA, presetId: 'custom-look', catalog: catalogB }), 'ready');
  } finally {
    setup.cleanup();
  }
});

test('recording director preset changes stop pending preview batch generation', async () => {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'recording-director.js'), 'utf8');
  const catalog = builtinCatalog();
  const item = itemFor('cand-a');
  let invalidations = 0;
  const state = {
    view: 'library',
    hl: {
      queue: new Map(),
      presetByKey: new Map(),
      defaultPresetId: 'pov-only',
      presetCatalog: catalog,
      presetsLoading: false,
      presetsError: null
    }
  };
  const context = vm.createContext({
    state,
    ClipPreviewUI: {
      invalidatePending: () => {
        invalidations++;
      }
    },
    loc: key => key,
    trKey: key => key,
    toast: () => {},
    renderHighlights: () => {},
    api: {
      presetsList: async () => catalog
    },
    console
  });
  vm.runInContext(`${source}\nthis.__director = RecordingDirector;`, context);
  const director = context.__director;
  const key = RecordingDirector.queueKey(item);
  state.hl.queue.set(key, item);
  state.hl.presetByKey.set(key, ['frag-pop']);

  assert.deepEqual([...director.toggleQueuedPreset(item, 'clean-plate')], ['frag-pop', 'clean-plate']);
  assert.equal(invalidations, 1);
  director.applyDefaultToAll();
  assert.equal(invalidations, 2);
  director.applyPresetToQueue('frag-pop');
  assert.equal(invalidations, 3);
  director.assignQueuedPreset(item, 'pov-only');
  assert.equal(invalidations, 4);
  director.assignQueuedPresets(item, ['frag-pop', 'clean-plate']);
  assert.equal(invalidations, 5);
  director.setDefaultPreset('frag-pop');
  assert.equal(invalidations, 6);
  await director.loadCatalog(true);
  assert.equal(invalidations, 7, 'preset catalog save/delete refresh also invalidates pending previews');
});

test('highlight queue wires the batch preview controls and localization', () => {
  const highlights = fs.readFileSync(path.join(root, 'src', 'renderer', 'highlights.js'), 'utf8');
  const helper = fs.readFileSync(path.join(root, 'src', 'renderer', 'queue-preview-controls.js'), 'utf8');
  const html = fs.readFileSync(path.join(root, 'src', 'renderer', 'index.html'), 'utf8');
  const entries = flattenCatalog(loadCatalog());
  assert.match(highlights, /function hlGenerateQueuePreviews\(\)/);
  assert.match(highlights, /QueuePreviewControls\.renderActionNodes\(/);
  assert.match(highlights, /QueuePreviewControls\.renderPreviewButton\(/);
  assert.match(helper, /recordingDirector\.generate_previews/);
  assert.match(helper, /ClipPreviewUI\.generateBatch\(/);
  assert.match(helper, /preview\.cancelBatch\(\)/);
  assert.match(helper, /preview\.previewState\(/);
  assert.ok(html.indexOf('src="../lib/clipPreviewBatch.js"') > html.indexOf('src="../lib/clipPreviewRender.js"'));
  assert.ok(html.indexOf('src="../lib/clipPreviewBatch.js"') < html.indexOf('src="clip-preview.js"'));
  assert.ok(html.indexOf('src="queue-preview-controls.js"') > html.indexOf('src="clip-preview.js"'));
  assert.ok(html.indexOf('src="queue-preview-controls.js"') < html.indexOf('src="highlights.js"'));
  for (const key of [
    'recordingDirector.generate_previews',
    'recordingDirector.generate_previews_title',
    'recordingDirector.generating_previews',
    'recordingDirector.cancel_previews',
    'recordingDirector.previews_progress',
    'recordingDirector.previews_done',
    'recordingDirector.previews_done_with_errors',
    'recordingDirector.previews_cancelled',
    'recordingDirector.preview_cached_title'
  ]) {
    assert.ok(entries[key], `${key} exists`);
    assert.ok(entries[key].en.trim() && entries[key].hu.trim(), `${key} localized`);
  }
});
