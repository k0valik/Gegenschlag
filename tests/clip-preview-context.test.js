const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { spawnSync } = require('node:child_process');
const ClipPreview = require('../src/lib/clipPreview');
const ClipPreviewRender = require('../src/lib/clipPreviewRender');
const { previewFocusRegion, previewLocationContext } = require('../src/lib/previewIpc');
const RecordingDirector = require('../src/renderer/recording-director');
const presets = require('../src/lib/recordingPresets');
const { loadCatalog, createTranslator } = require('../src/lib/i18n');

const root = path.join(__dirname, '..');
const P1 = '76561190000000001';
const V1 = '76561190000000002';
const FAR = '76561190000000003';

function buildTrack() {
  const firstTick = 1000;
  const step = 8;
  const samples = 40;
  const players = [P1, V1, FAR];
  const rec = 10;
  const buf = Buffer.alloc(samples * players.length * rec);
  for (let s = 0; s < samples; s++) {
    const tick = firstTick + s * step;
    const t = (tick - firstTick) / 64;
    const rows = [
      { x: 100 + t * 20, y: 200 + t * 5, z: 0, yaw: 0, health: 100, alive: true, team: 'T' },
      { x: 120 + t * 10, y: 230, z: 0, yaw: 180, health: 100, alive: true, team: 'CT' },
      { x: 6000, y: 6000, z: 500, yaw: 0, health: 100, alive: true, team: 'T' }
    ];
    rows.forEach((row, p) => {
      const o = (s * players.length + p) * rec;
      buf.writeInt16LE(row.x, o);
      buf.writeInt16LE(row.y, o + 2);
      buf.writeInt16LE(row.z, o + 4);
      buf[o + 6] = 0;
      buf[o + 7] = row.health;
      buf[o + 8] = 0;
      buf[o + 9] = 1 | 2 | (row.team === 'CT' ? 4 : 0);
    });
  }
  return {
    header: { version: 2, step, rec, firstTick, samples, players, weapons: [], extra: {} },
    data: new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
  };
}

test('previewFocusRegion bounds geometry around the highlighted player and falls back to all players', () => {
  const replay = { map: 'de_nuke', tickrate: 64, track: buildTrack(), rounds: [] };
  const highlight = { round: 7, tickrate: 64, segments: [{ start: 1000, end: 1200 }] };
  const focus = previewFocusRegion(replay, highlight, { steamid: P1 });
  assert.ok(focus);
  assert.ok(focus.minX <= 100 - 1000 && focus.maxX >= 150 + 1000);
  assert.ok(focus.maxX < 5000 && focus.maxY < 5000, 'far unrelated players are not the focus center');
  assert.ok(focus.minZ <= -100 && focus.maxZ >= 200);

  const fallback = previewFocusRegion(replay, highlight, { steamid: '76561190000000099' });
  assert.ok(fallback);
  assert.ok(fallback.maxX >= 6000 && fallback.maxY >= 6000, 'missing POV track falls back to all players');
  assert.equal(previewFocusRegion({ map: 'de_nuke', track: null }, highlight, { steamid: P1 }), null);
});

test('previewLocationContext prefers kill snapshots and falls back to cached round callout facts', () => {
  const rawWithSnapshot = {
    members: [{ before: { attacker: { place: 'Hut' }, victim: { place: 'BombsiteA' } } }]
  };
  assert.deepEqual(
    previewLocationContext({
      raw: rawWithSnapshot,
      core: {},
      replay: {},
      highlight: { round: 7, segments: [{ start: 1000, end: 1200 }] },
      player: { steamid: P1 },
      roundFacts: null
    }),
    { location: 'Hut', targetLocation: 'BombsiteA' }
  );

  const core = { kills: [{ round: 7, tick: 1100, attacker: P1, victim: V1 }], rounds: [{ num: 7, freezeEndTick: 1000 }] };
  const roundFacts = {
    places: ['Control', 'Admin', 'Lobby'],
    killPlaces: [[0, 1]],
    rounds: [{ num: 7, pos: { [P1]: [0, 1, 2] } }],
    sample: 64
  };
  const fallback = previewLocationContext({
    raw: { members: [] },
    core,
    replay: { rounds: [] },
    highlight: { round: 7, segments: [{ start: 1000, end: 1200 }] },
    player: { steamid: P1 },
    roundFacts
  });
  assert.deepEqual(fallback, { location: 'Control', targetLocation: 'Admin' });

  const posOnly = previewLocationContext({
    raw: { members: [] },
    core: { kills: [], rounds: [{ num: 7, freezeEndTick: 1000 }] },
    replay: { rounds: [] },
    highlight: { round: 7, segments: [{ start: 1064, end: 1200 }] },
    player: { steamid: P1 },
    roundFacts: { ...roundFacts, killPlaces: [] }
  });
  assert.equal(posOnly.location, 'Admin', 'round position samples provide a callout fallback');
  assert.equal(posOnly.targetLocation, null);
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

test('Clip Preview layout puts the larger 2D pane above the summary cards and renders location context', async () => {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'clip-preview.js'), 'utf8');
  const translator = createTranslator({ catalog: loadCatalog(), language: 'en' });
  const trKey = (key, vars) => translator.t(key, vars);
  let modalRoot = null;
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
      node.getContext = () => createFakeCtx(node, []);
    }
    node.children = children.flat(Infinity).filter(child => child != null && child !== false);
    return node;
  }
  const allNodes = node => {
    if (!node || typeof node !== 'object') return [];
    return [node, ...(node.children || []).filter(child => typeof child === 'object').flatMap(allNodes)];
  };
  const allText = node => {
    if (typeof node === 'string') return [node];
    if (!node || typeof node !== 'object') return [];
    return [node.textContent || '', ...(node.children || []).flatMap(allText)];
  };
  const hasClass = (node, cls) =>
    String(node?.attrs?.class || '')
      .split(/\s+/)
      .includes(cls);
  const catalog = {
    presets: presets.listBuiltinPresets(),
    builtinIds: presets.BUILTIN_PRESETS.map(p => p.id),
    defaultPresetId: 'pov-only',
    effectFields: presets.EFFECT_FIELDS,
    cameraFields: presets.CAMERA_FIELDS
  };
  const replay = {
    map: 'de_nuke',
    tickrate: 64,
    players: [{ steamid: P1, name: 'POV One' }],
    rounds: [],
    kills: [],
    shots: [],
    nades: [],
    track: null
  };
  const highlight = { round: 7, tickrate: 64, segments: [{ start: 1000, end: 1128 }], kills: [] };
  const player = { steamid: P1, name: 'POV One', slot: 1 };
  const context = vm.createContext({
    state: { view: 'highlights', hl: { presetCatalog: catalog } },
    h: fakeNode,
    hL: fakeNode,
    loc: (key, vars) => trKey(key, vars),
    locFn: fn => fn(),
    trKey,
    icon: svg => fakeNode('svg', { svg }),
    ICONS: { x: 'x', check: 'check', play: 'play' },
    toast: () => {},
    spinner: px => fakeNode('span', { class: 'spinner', size: px }),
    modal: content => {
      modalRoot = content;
      return content;
    },
    closeModal: () => {},
    mapName: map => (map === 'de_nuke' ? 'Nuke' : map),
    renderHighlights: () => {},
    RecordingDirector,
    ClipPreview,
    ClipPreviewRender,
    ClipPreview2D: {
      resolveContext: async () => ({ stats: { x0: -600, x1: 600, y0: -600, y1: 600, floorZ: 0 }, roomLabel: null }),
      drawRadar: () => ({ mode: 'schematic' })
    },
    api: {
      presetsList: async () => catalog,
      previewPlan: async ({ preset }) => {
        const presetObj = presets.getBuiltinPreset(preset);
        return {
          replay,
          highlight,
          player,
          recordingMetadata: { roster: [], clips: [] },
          preset: presetObj,
          demoPath: '/tmp/demo.dem',
          mapSource: { status: 'loaded', mapName: 'de_nuke', format: 'AWMH', stats: { vertices: 100, renderedTriangles: 20 } },
          mapBlockout: null,
          previewContext: { location: 'Control', targetLocation: 'Admin' }
        };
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
  try {
    await ui.open({
      item: { demo: { id: 'demo-1', path: '/tmp/demo.dem' }, highlight: { id: 'cand-1', round: 7 }, map: 'de_nuke' },
      presetId: 'pov-only',
      catalog
    });
    const nodes = allNodes(modalRoot);
    const body = nodes.find(node => hasClass(node, 'clip-preview-body'));
    assert.ok(body, 'modal body exists');
    const viewer = body.children.find(node => hasClass(node, 'clip-preview-viewer'));
    const side = body.children.find(node => hasClass(node, 'clip-preview-side'));
    assert.ok(viewer && side, '3D viewer and 2D/card side column are body children');
    assert.equal(viewer.children[0].attrs.class, 'clip-preview-viewport');
    const viewportStage = viewer.children[0].children.find(node => hasClass(node, 'clip-preview-stage'));
    assert.ok(viewportStage, '3D stage stays inside the viewer');
    assert.equal(side.children.length, 2);
    assert.ok(hasClass(side.children[0], 'clip-preview-radar-pane'), '2D radar pane is the first side item');
    assert.ok(hasClass(side.children[1], 'clip-preview-side-panels'), 'summary/warnings panel group sits beneath the radar');
    assert.equal(
      side.children[1].children.filter(node => hasClass(node, 'clip-preview-panel')).length,
      2,
      'preset summary and warnings cards moved below the radar'
    );

    const contextOverlay = nodes.find(node => hasClass(node, 'clip-preview-context'));
    assert.ok(contextOverlay, 'context overlay is inside the 3D stage');
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-map')))
        .join(' ')
        .includes('Nuke')
    );
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-round')))
        .join(' ')
        .includes('Round 7')
    );
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-preset')))
        .join(' ')
        .includes('POV only')
    );
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-perspective')))
        .join(' ')
        .includes('POV: POV One')
    );
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-camera')))
        .join(' ')
        .includes('POV baseline')
    );
    assert.ok(
      allText(nodes.find(node => hasClass(node, 'clip-preview-context-location')))
        .join(' ')
        .includes('Control → Admin'),
      'player and target callouts are shown'
    );
    const radarLabel = nodes.find(node => hasClass(node, 'clip-preview-radar-label'));
    assert.ok(
      allText(radarLabel)
        .join(' ')
        .includes(translator.t('clipPreview.radar_context', { map: 'Nuke', round: 7 }))
    );
    assert.ok(allText(radarLabel).join(' ').includes('Control → Admin'));

    const orbitInfo = ui.previewContextInfo(
      { map: 'de_nuke', round: 7, povPlayer: { name: 'POV One' }, cameraPlan: { mode: 'pov' }, context: null },
      { camera: { mode: 'orbit', phase: 'preset' } },
      { id: 'death-orbit', name: 'Death orbit' },
      { roomLabel: 'Party room' }
    );
    assert.equal(orbitInfo.perspective, translator.t('clipPreview.context_camera_player', { mode: 'orbit', player: 'POV One' }));
    assert.equal(orbitInfo.cameraLabel, translator.t('clipPreview.camera_preset', { mode: 'orbit' }));
    assert.equal(orbitInfo.location.long, translator.t('clipPreview.context_location', { place: 'Party room' }));
  } finally {
    ui.close();
    for (const timer of timers) clearTimeout(timer);
    timers.clear();
  }
});

test('Clip Preview responsive layout styles and focused screenshot script are documented', () => {
  const styles = fs.readFileSync(path.join(root, 'src', 'renderer', 'styles.css'), 'utf8');
  const readme = fs.readFileSync(path.join(root, 'README.md'), 'utf8');
  const script = path.join(root, 'scripts', 'screenshots-clip-preview.js');
  assert.ok(fs.existsSync(script));
  assert.match(styles, /\.clip-preview-body\s*\{[\s\S]*?grid-template-columns:\s*minmax\(0, 1fr\)\s+clamp\(300px, 28vw, 440px\)/);
  assert.match(styles, /\.clip-preview-radar-pane\s*\{[\s\S]*?width:\s*min\(100%, 380px\)/);
  assert.match(styles, /\.clip-preview-side-panels\s*\{[\s\S]*?display:\s*flex/);
  assert.match(styles, /\.clip-preview-context\s*\{[\s\S]*?position:\s*absolute/);
  assert.match(styles, /\.clip-preview-radar-label\s*\{/);
  assert.match(
    styles,
    /@media \(max-width: 1180px\)[\s\S]*?\.clip-preview-side\s*\{[\s\S]*?grid-template-columns:\s*minmax\(240px, 340px\)/
  );
  assert.match(styles, /@media \(max-width: 860px\)[\s\S]*?\.clip-preview-side\s*\{[\s\S]*?flex-direction:\s*column/);
  assert.match(readme, /screenshots-clip-preview\.js/);
  assert.match(readme, /docs\/screenshots\/clip-preview/);
  const help = spawnSync(process.execPath, [script, '--help'], { encoding: 'utf8' });
  assert.equal(help.status, 0, help.stderr);
  assert.match(help.stdout, /--demos/);
  assert.match(help.stdout, /--seed-userdata/);
  assert.match(help.stdout, /--geometry/);
  const sample = path.join(root, 'docs', 'screenshots', 'clip-preview', 'pov-only.png');
  const victim = path.join(root, 'docs', 'screenshots', 'clip-preview', 'victim-pov.png');
  for (const file of [sample, victim]) {
    assert.ok(fs.existsSync(file), `${path.relative(root, file)} sample screenshot exists`);
    assert.ok(fs.statSync(file).size > 10000, `${path.basename(file)} is a real capture`);
  }
});
