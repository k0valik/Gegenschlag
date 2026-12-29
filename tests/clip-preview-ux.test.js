const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const ClipPreview = require('../src/lib/clipPreview');
const ClipPreviewRender = require('../src/lib/clipPreviewRender');
const ClipPreview2D = require('../src/renderer/clip-preview-2d');
const RadarMaps = require('../src/lib/radarMaps');
const presets = require('../src/lib/recordingPresets');
const RecordingDirector = require('../src/renderer/recording-director');
const { loadCatalog, flattenCatalog, createTranslator } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const P1 = '76561190000000001';
const V1 = '76561190000000002';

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
    lineDashOffset: 0,
    save() {
      calls.push(['save']);
    },
    restore() {
      calls.push(['restore']);
    },
    translate() {},
    scale() {},
    rotate() {},
    setTransform() {},
    clearRect() {
      calls.push(['clearRect']);
    },
    fillRect() {
      calls.push(['fillRect']);
    },
    strokeRect() {
      calls.push(['strokeRect']);
    },
    beginPath() {},
    closePath() {},
    moveTo() {},
    lineTo() {},
    arc(...args) {
      calls.push(['arc', ...args]);
    },
    ellipse() {},
    fill() {
      calls.push(['fill']);
    },
    stroke() {
      calls.push(['stroke']);
    },
    fillText(text, x, y) {
      calls.push(['fillText', String(text), x, y]);
    },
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
    drawImage(image) {
      calls.push(['drawImage', image]);
    },
    setLineDash() {},
    roundRect() {}
  };
}

function sampleFrame(overrides = {}) {
  return {
    index: 4,
    frameCount: 12,
    tick: 1100,
    timeSec: 1.5,
    progress: 0.4,
    camera: {
      position: [200, 240, 110],
      yaw: 170,
      pitch: -18,
      fov: 80,
      mode: 'orbit',
      phase: 'preset',
      phaseIndex: 0,
      phaseCount: 2
    },
    players: [
      { steamid: P1, name: 'POV One', team: 'T', alive: true, health: 100, x: 180, y: 240, z: 64, yaw: 20, isPov: true },
      { steamid: V1, name: 'Victim One', team: 'CT', alive: false, health: 0, x: 220, y: 260, z: 64, yaw: 190, isPov: false }
    ],
    markers: {
      kills: [
        {
          tick: 1098,
          attacker: P1,
          victim: V1,
          attackerTeam: 'T',
          victimTeam: 'CT',
          attackerPosition: [180, 240, 64],
          position: [220, 260, 64]
        }
      ],
      tracers: [{ origin: [180, 240, 64], end: [220, 260, 64], steamid: P1 }],
      grenades: [{ type: 'smoke', thrower: P1, x: 200, y: 250, z: 64, phase: 'effect', progress: 0.4 }]
    },
    ...overrides
  };
}

function samplePlan(frame = sampleFrame()) {
  return {
    map: 'de_mirage',
    tickrate: 64,
    clip: { startTick: 1000, endTick: 1200, durationSec: 3.125 },
    frameCount: 12,
    cameraPlan: { mode: 'orbit', used: true, fallback: false },
    preset: { id: 'orbit-test', name: 'Orbit test' },
    players: [{ steamid: P1, name: 'POV One', team: 'T' }],
    events: {
      kills: [
        {
          tick: 1098,
          attacker: P1,
          victim: V1,
          attackerTeam: 'T',
          victimTeam: 'CT',
          attackerPosition: [180, 240, 64],
          position: [220, 260, 64]
        }
      ],
      nades: [{ type: 'smoke', thrower: P1, t0: 1020, t1: 1090, effectTicks: 160, path: [] }]
    },
    frames: [frame],
    warnings: [],
    notices: [],
    summary: { warnings: 0, notices: 0 }
  };
}

test('2D clip preview builds the shared radar model and draws the bundled map image', async () => {
  const frame = sampleFrame();
  const plan = samplePlan(frame);
  const model = ClipPreview2D.buildRadarModel(plan, frame);
  assert.equal(model.tick, 1100);
  assert.equal(model.map, 'de_mirage');
  assert.equal(model.camera.mode, 'orbit');
  assert.equal(model.camera.phaseIndex, 0);
  assert.equal(model.players.length, 2);
  assert.equal(model.players[0].color, ClipPreview2D.TEAM_COLOR.T);
  assert.equal(model.players[1].alive, false);
  assert.equal(model.kills.length, 1);
  assert.equal(model.tracers.length, 1);
  assert.equal(model.nades[0].type, 'smoke');

  const maps = { de_mirage: { x: -3230, y: 1713, scale: 5 } };
  const info = RadarMaps.resolveInfo(maps, 'de_mirage');
  const image = { fakeRadarImage: true };
  const context = await ClipPreview2D.resolveContext(plan, { RadarMaps, maps, mapInfo: info, image });
  assert.equal(context.frameInfo.src, 'radar/de_mirage.png');
  const canvas = { width: 520, height: 520 };
  const calls = [];
  const ctx = createFakeCtx(canvas, calls);
  const result = ClipPreview2D.drawRadar(ctx, plan, frame, context, { width: 520, height: 520, now: 0 });
  assert.equal(result.mode, 'radar');
  assert.equal(result.hasImage, true);
  assert.equal(result.tick, 1100);
  assert.equal(result.players, 2);
  assert.ok(
    calls.some(call => call[0] === 'drawImage' && call[1] === image),
    'draws the shared radar image'
  );
  assert.ok(calls.filter(call => call[0] === 'arc').length > 8, 'draws camera cone and player tokens');
  assert.ok(
    calls.some(call => call[0] === 'fillText' && call[1] === 'POV One'),
    'labels the POV player'
  );
  assert.ok(
    calls.some(call => call[0] === 'arc'),
    'draws death/kill arcs'
  );

  const schematicPlan = { ...plan, map: 'unknown_map' };
  const schematicCtx = createFakeCtx(canvas, []);
  const schematic = ClipPreview2D.drawRadar(
    schematicCtx,
    schematicPlan,
    frame,
    ClipPreview2D.buildMapContext(schematicPlan, null, { stats: { x0: -600, x1: 600, y0: -600, y1: 600, floorZ: 0 } }),
    {
      width: 520,
      height: 520,
      now: 0
    }
  );
  assert.equal(schematic.mode, 'schematic');
  assert.equal(schematic.hasImage, false);
  assert.ok(schematicCtx.calls.some(call => call[0] === 'strokeRect'));
});

test('replay-draw exposes shared RadarDraw primitives for the clip preview radar pane', () => {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'replay-draw.js'), 'utf8');
  assert.match(source, /globalThis\.RadarDraw\s*=/);
  const context = vm.createContext({ clamp: (v, a, b) => Math.max(a, Math.min(b, v)) });
  vm.runInContext(source, context);
  for (const name of ['rgba', 'fillCircle', 'drawDeath', 'drawSmokeCloud', 'drawFire', 'drawFlashPop', 'drawHePop']) {
    assert.equal(typeof context.RadarDraw[name], 'function', `RadarDraw.${name}`);
  }
  const clip2dSource = fs.readFileSync(path.join(root, 'src', 'renderer', 'clip-preview-2d.js'), 'utf8');
  assert.match(clip2dSource, /RadarDraw/);
  const html = fs.readFileSync(path.join(root, 'src', 'renderer', 'index.html'), 'utf8');
  assert.ok(html.indexOf('src="clip-preview-2d.js"') > html.indexOf('src="replay-draw.js"'), '2D preview loads after replay-draw');
  const styles = fs.readFileSync(path.join(root, 'src', 'renderer', 'styles.css'), 'utf8');
  assert.match(styles, /\.clip-preview-viewport\s*\{[\s\S]*grid-template-columns: minmax\(0, 1fr\)/);
  assert.match(styles, /\.clip-preview-radar-pane\s*\{/);
  assert.match(styles, /\.clip-preview-canvas/);
});

test('preview modal drives live canvas + synchronized 2D radar, speed control and optional 3D replay button', async () => {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'clip-preview.js'), 'utf8');
  const translator = createTranslator({ catalog: loadCatalog(), language: 'en' });
  const trKey = (key, vars) => translator.t(key, vars);
  const entries = flattenCatalog(loadCatalog());
  for (const key of [
    'clipPreview.speed_label',
    'clipPreview.radar_title',
    'clipPreview.open_replay3d',
    'clipPreview.replay3d_opened',
    'clipPreview.replay3d_unavailable',
    'clipPreview.camera_phases',
    'clipPreview.warn_camera_phase_skipped',
    'clipPreview.warn_camera_phase_overlap',
    'clipPreview.warn_camera_phases_invalid'
  ]) {
    assert.ok(entries[key], `${key} exists`);
    assert.ok(entries[key].en.trim() && entries[key].hu.trim(), `${key} localized`);
  }

  const canvasFrames = [];
  const radarCalls = [];
  const replay3dCalls = [];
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
  const allNodes = node => {
    if (!node || typeof node !== 'object') return [];
    const list = [node];
    for (const child of node.children || []) {
      if (child && typeof child === 'object') list.push(...allNodes(child));
    }
    return list;
  };
  let lastModal = null;
  let closedCount = 0;
  const RenderWrapper = {
    ...ClipPreviewRender,
    drawFrameCanvas: (ctx, plan, frame, options) => {
      canvasFrames.push({ index: frame.index, tick: frame.tick, timeSec: frame.timeSec });
      return ClipPreviewRender.drawFrameCanvas(ctx, plan, frame, options);
    }
  };
  const ClipPreview2DMock = {
    resolveContext: async () => ({ stats: { x0: -600, x1: 600, y0: -600, y1: 600, floorZ: 0 } }),
    drawRadar: (ctx, plan, frame) => {
      radarCalls.push({ index: frame.index, tick: frame.tick, timeSec: frame.timeSec });
      return { mode: 'schematic' };
    }
  };
  const catalog = {
    presets: presets.listBuiltinPresets(),
    builtinIds: presets.BUILTIN_PRESETS.map(p => p.id),
    defaultPresetId: 'pov-only',
    effectFields: presets.EFFECT_FIELDS,
    cameraFields: presets.CAMERA_FIELDS
  };
  const context = vm.createContext({
    state: { view: 'highlights', hl: { presetCatalog: null } },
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
      closedCount++;
      if (typeof cb === 'function') cb();
    },
    trKey,
    renderHighlights: () => {},
    RecordingDirector,
    ClipPreview,
    ClipPreviewRender: RenderWrapper,
    ClipPreview2D: ClipPreview2DMock,
    api: {
      presetsList: async () => ({ ...catalog }),
      previewPlan: async ({ preset }) => {
        const plan = ClipPreview.buildPreviewPlan({
          replay: {
            map: 'de_mirage',
            tickrate: 64,
            players: [{ steamid: P1, name: 'POV One' }],
            rounds: [],
            kills: [],
            shots: [],
            nades: [],
            track: null
          },
          highlight: { round: 1, tickrate: 64, segments: [{ start: 1000, end: 1128 }], kills: [] },
          player: { steamid: P1, name: 'POV One', slot: 1 },
          recordingMetadata: { roster: [], clips: [] },
          preset: presets.getBuiltinPreset(preset)
        });
        return {
          replay: {
            map: 'de_mirage',
            tickrate: 64,
            players: [{ steamid: P1, name: 'POV One' }],
            rounds: [],
            kills: [],
            shots: [],
            nades: [],
            track: null
          },
          highlight: { round: 1, tickrate: 64, segments: [{ start: 1000, end: 1128 }], kills: [] },
          player: { steamid: P1, name: 'POV One', slot: 1 },
          recordingMetadata: { roster: [], clips: [] },
          preset: presets.getBuiltinPreset(preset),
          demoPath: '/tmp/demo.dem',
          planForTest: plan
        };
      },
      replay3dOpen: async opts => {
        replay3dCalls.push(opts);
        return { started: true };
      },
      record: () => {
        throw new Error('preview must never call api.record');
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
  const ClipPreviewUI = context.__previewUI;
  const item = { demo: { id: 'demo-1', path: '/tmp/demo.dem' }, highlight: { id: 'cand-1', round: 1 }, map: 'de_mirage' };
  try {
    await ClipPreviewUI.open({ item, presetId: 'pov-only', catalog, onApply: () => {} });
    const nodes = allNodes(lastModal);
    const canvas = nodes.find(node => node.attrs?.class === 'clip-preview-canvas');
    const radarCanvas = nodes.find(node => node.attrs?.class === 'clip-preview-radar-canvas');
    const stage = nodes.find(node => String(node.attrs?.class || '').includes('clip-preview-stage'));
    const radarPane = nodes.find(node => node.attrs?.class === 'clip-preview-radar-pane');
    const speedSelect = nodes.find(node => node.attrs?.class === 'director-select clip-preview-speed-select');
    const playBtn = nodes.find(node => String(node.attrs?.class || '').includes('clip-preview-play'));
    assert.ok(canvas && canvas.getContext('2d'), 'live 3D canvas rendered');
    assert.ok(radarCanvas && radarCanvas.getContext('2d'), 'synchronized 2D radar canvas rendered');
    assert.ok(stage && String(stage.attrs.class).includes('is-live'));
    assert.ok(radarPane, '2D radar pane present');
    assert.ok(
      nodes.some(node => node.attrs?.class === 'clip-preview-radar-label'),
      '2D radar label present'
    );
    assert.ok(speedSelect, 'playback speed select rendered');
    assert.deepEqual(
      speedSelect.children.map(opt => opt.attrs.value),
      ['0.25', '0.5', '1', '1.5', '2']
    );
    assert.ok(
      speedSelect.children.some(opt => opt.attrs.value === '0.5'),
      '0.5x slowmo option present'
    );
    // Pause the auto-started playback before inspecting frame sync deterministically.
    playBtn.attrs.onclick();
    await new Promise(resolve => setTimeout(resolve, 0));
    const canvasBefore = canvasFrames.length;
    const radarBefore = radarCalls.length;
    assert.ok(canvasBefore >= 1 && radarBefore >= 1, 'initial frame drawn in both views');
    assert.equal(canvasFrames.at(-1).tick, radarCalls.at(-1).tick, 'initial frames share the same tick');
    assert.equal(canvasFrames.at(-1).index, radarCalls.at(-1).index);

    const slider = nodes.find(node => node.attrs?.class === 'clip-preview-slider');
    slider.attrs.oninput({ target: { value: '5' } });
    assert.ok(canvasFrames.length > canvasBefore && radarCalls.length > radarBefore, 'scrub redraws both views');
    assert.equal(canvasFrames.at(-1).index, 5);
    assert.equal(radarCalls.at(-1).index, 5);
    assert.equal(canvasFrames.at(-1).tick, radarCalls.at(-1).tick, 'scrub keeps both views synchronized');

    const replay3dBtn = nodes.find(node => String(node.attrs?.class || '').includes('clip-preview-replay3d'));
    assert.ok(replay3dBtn, 'optional native 3D replay button rendered');
    replay3dBtn.attrs.onclick();
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(replay3dCalls.length, 1);
    assert.equal(replay3dCalls[0].demo, '/tmp/demo.dem');
    assert.equal(replay3dCalls[0].map, 'de_mirage');
    assert.equal(replay3dCalls[0].tick, 1000);
    assert.equal(replay3dCalls[0].start, 1000);
    assert.equal(replay3dCalls[0].end, 1128);
    assert.equal(replay3dCalls[0].round, 1);
    assert.equal(replay3dCalls[0].steamid, P1);
    assert.ok(closedCount >= 0);
  } finally {
    ClipPreviewUI.close();
    for (const timer of timers) clearTimeout(timer);
  }
});
