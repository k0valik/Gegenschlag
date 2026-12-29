const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  expandQueueItems,
  groupRecordingBatches,
  planRecordingBatches,
  presetKeyFor,
  presetRefsFromItem
} = require('../src/lib/recordingQueue');
const presets = require('../src/lib/recordingPresets');
const ClipTiming = require('../src/lib/clipTiming');
const { registerRecordingIpc } = require('../src/lib/recordingIpc');

test('expandQueueItems supports single or multiple presets, dedupes and flags colliding outputs', () => {
  const itemA = { demoPath: '/demos/a.dem', candidateId: 'cand-a', presetIds: ['frag-pop', 'death-orbit', 'frag-pop'] };
  const itemB = { demoPath: '/demos/a.dem', candidateId: 'cand-b', presetId: 'frag-pop' };
  const itemC = { demoPath: '/demos/b.dem', candidateId: 'cand-c', presetId: 'frag-pop' };
  assert.deepEqual(presetRefsFromItem({ presetIds: ['frag-pop', 'clean-plate'] }), ['frag-pop', 'clean-plate']);
  assert.deepEqual(presetRefsFromItem({ highlight: { presetId: 'victim-pov' } }), ['victim-pov']);

  const entries = expandQueueItems([itemA, itemB, itemC]);
  assert.deepEqual(
    entries.map(entry => [entry.demoPath, entry.candidateId, entry.presetId, entry.outputSuffix]),
    [
      ['/demos/a.dem', 'cand-a', 'frag-pop', 'frag-pop'],
      ['/demos/a.dem', 'cand-a', 'death-orbit', 'death-orbit'],
      ['/demos/a.dem', 'cand-b', 'frag-pop', null],
      ['/demos/b.dem', 'cand-c', 'frag-pop', null]
    ]
  );
  const duplicate = expandQueueItems([itemA, itemA]);
  assert.equal(duplicate.length, 2, 'identical highlight x preset entries are deduplicated across items');
  for (const entry of entries) {
    assert.equal(entry.preset.version, presets.PRESET_VERSION);
    assert.equal(entry.presetKey, presetKeyFor(entry.preset));
  }
});

test('recording batches group outputs by demo and resolved preset in first-seen order', () => {
  const items = [
    { demoPath: '/demos/a.dem', candidateId: 'cand-1', presetIds: ['frag-pop', 'death-orbit'] },
    { demoPath: '/demos/b.dem', candidateId: 'cand-2', presetId: 'frag-pop' },
    { demoPath: '/demos/a.dem', candidateId: 'cand-3', presetId: 'frag-pop' }
  ];
  const plan = planRecordingBatches(items);
  assert.equal(plan.entries.length, 4);
  assert.deepEqual(
    plan.batches.map(batch => [batch.demoPath, batch.presetId, batch.entries.map(entry => entry.candidateId)]),
    [
      ['/demos/a.dem', 'frag-pop', ['cand-1', 'cand-3']],
      ['/demos/a.dem', 'death-orbit', ['cand-1']],
      ['/demos/b.dem', 'frag-pop', ['cand-2']]
    ]
  );
  assert.deepEqual(
    groupRecordingBatches(plan.entries).map(batch => batch.key),
    plan.batches.map(batch => batch.key)
  );
  // Entries for the same candidate with two presets keep distinguishable suffix ids.
  assert.equal(plan.entries.find(entry => entry.candidateId === 'cand-1' && entry.presetId === 'frag-pop').outputSuffix, 'frag-pop');
  assert.equal(plan.entries.find(entry => entry.candidateId === 'cand-3').outputSuffix, null);

  // Same resolved preset configuration groups together; different effective configuration does not.
  const customPresets = [
    presets.normalizePreset({ id: 'custom-frag', name: 'Custom frag', base: 'frag-pop', effects: { slowmo: false } }),
    presets.normalizePreset({ id: 'custom-hud', name: 'Custom hud', base: 'frag-pop', effects: { hud: 'none' } })
  ];
  const composed = planRecordingBatches(
    [{ demoPath: '/demos/a.dem', candidateId: 'cand-1', presetIds: ['custom-frag', 'custom-frag', 'custom-hud'] }],
    { customPresets }
  );
  assert.equal(composed.entries.length, 2);
  assert.deepEqual(
    composed.batches.map(batch => batch.presetId),
    ['custom-frag', 'custom-hud']
  );
  assert.deepEqual(composed.entries[0].preset.effects, {
    slowmo: false,
    killFlash: true,
    flashColor: 'pink',
    hsZoom: true
  });
  assert.deepEqual(composed.entries[1].preset.effects, {
    slowmo: true,
    hud: 'none',
    killFlash: true,
    flashColor: 'pink',
    hsZoom: true
  });
});

test('expansion rejects invalid composed presets with stable validation codes', () => {
  const customPresets = [
    presets.normalizePreset({ id: 'bad-camera', name: 'Bad camera', base: 'death-orbit', effects: {}, camera: { mode: 'pan' } })
  ];
  assert.throws(
    () => expandQueueItems([{ demoPath: '/demos/a.dem', candidateId: 'cand-1', presetId: 'bad-camera' }], { customPresets }),
    error => error.code === 'preset_camera_conflict' && /Conflicting camera modes/.test(error.message)
  );
  assert.throws(
    () =>
      expandQueueItems([{ demoPath: '/demos/a.dem', candidateId: 'cand-1', presetId: 'missing-base' }], {
        customPresets: [{ id: 'missing-base', base: 'does-not-exist', effects: {} }]
      }),
    error => error.code === 'preset_base_not_found'
  );
});

test('main record:start expands multi-preset queue items and runs one batch per demo/preset group', async () => {
  const handlers = {};
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'gegenschlag-batch-ipc-'));
  const updates = [];
  const addedClips = [];
  const runCalls = [];
  const fakeClips = [];
  const ctx = {
    handle: (name, fn) => {
      handlers[name] = fn;
    },
    fs: Object.assign(Object.create(fs), { statSync: () => ({}) }),
    path,
    app: { getPath: name => (name === 'userData' ? tempDir : tempDir) },
    s: () => ({ hlae: { width: 1920, height: 1080, fps: 60 }, clipTiming: { beforeSec: 2, afterSec: 2 } }),
    log: () => {},
    send: (channel, payload) => {
      if (channel === 'record:update') updates.push(payload);
    },
    ffmpeg: {},
    hlae: { missingFiles: () => [] },
    hlaeDir: () => '/hlae',
    store: { idOf: demoPath => path.basename(demoPath, '.dem'), readEvents: () => ({ damage: [], shots: [] }) },
    library: () => ({ add: clip => addedClips.push(clip) }),
    presetCatalog: {},
    ClipTiming,
    runRecording: options => {
      runCalls.push({ jobs: options.jobs });
      const jobs = options.jobs;
      const done = Promise.resolve(
        jobs.map((job, index) => {
          const clip = {
            id: `clip-${runCalls.length}-${index}`,
            kind: 'clip',
            file: `/tmp/clip-${runCalls.length}-${index}.mp4`,
            presetId: job.preset.id,
            candidateId: job.highlight.id
          };
          fakeClips.push(clip);
          return clip;
        })
      );
      return {
        done,
        cancel: () => {
          runCalls[runCalls.length - 1].cancelled = true;
        }
      };
    },
    buildRecordingJob: ({ item, preset, demoId, demoDate }) => {
      const resolved = presets.resolvePreset(preset);
      return {
        job: {
          demoPath: item.demoPath,
          demoId,
          demoDate,
          map: 'de_mirage',
          player: { steamid: item.steamid, name: 'P', slot: 1 },
          highlight: { id: item.candidateId, round: 1, segments: [{ start: 1, end: 2 }], kills: [] },
          preset: resolved
        },
        player: { steamid: item.steamid, name: 'P', slot: 1 }
      };
    },
    readCustomPresets: () => [],
    resolveRecordingHelperInfo: () => ({ helper: null }),
    matchDate: () => Date.UTC(2026, 0, 2),
    parseDemo: async () => ({ map: 'de_mirage' }),
    candidatePoolOf: async (_demoPath, _data) => [{ id: 'cand-a' }, { id: 'cand-b' }],
    outputDir: () => path.join(tempDir, 'clips'),
    requireCapability: () => {},
    cs2Ownership: {
      is: () => false,
      canClaim: () => true,
      claim: () => {},
      release: () => {}
    },
    sessions: { stop: async () => {} },
    downloader: { checking: false },
    trMain: text => text,
    Cancelled: class Cancelled extends Error {},
    repoRoot: tempDir,
    getRecorder: () => null,
    setRecorder: () => {},
    getEnv: () => ({ csgoDir: '/CS2/game/csgo', cs2Dir: '/CS2' }),
    getTraining: () => null,
    getWatching: () => null,
    getFfmpegFound: () => '/ffmpeg'
  };
  registerRecordingIpc(ctx);
  const result = await handlers['record:start'](
    [
      {
        demoPath: '/demos/a.dem',
        candidateId: 'cand-a',
        steamid: '76561197991925227',
        presetIds: ['frag-pop', 'death-orbit']
      },
      {
        demoPath: '/demos/a.dem',
        candidateId: 'cand-b',
        steamid: '76561197991925227',
        presetId: 'frag-pop'
      },
      {
        demoPath: '/demos/b.dem',
        candidateId: 'cand-a',
        steamid: '76561197991925227',
        presetId: 'death-orbit'
      }
    ],
    null,
    {}
  );
  assert.deepEqual(result, { started: true, count: 4 });
  await new Promise(resolve => setImmediate(resolve));
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(runCalls.length, 3, 'one recording run per demo + resolved preset group');
  assert.deepEqual(
    runCalls.map(call => call.jobs.map(job => [job.demoPath, job.preset.id, job.highlight.id, job.outputSuffix ?? null])),
    [
      [
        ['/demos/a.dem', 'frag-pop', 'cand-a', 'frag-pop'],
        ['/demos/a.dem', 'frag-pop', 'cand-b', null]
      ],
      [['/demos/a.dem', 'death-orbit', 'cand-a', 'death-orbit']],
      [['/demos/b.dem', 'death-orbit', 'cand-a', null]]
    ]
  );
  assert.equal(addedClips.length, 4);
  assert.deepEqual(
    addedClips.map(clip => clip.presetId),
    ['frag-pop', 'frag-pop', 'death-orbit', 'death-orbit']
  );
  assert(updates.some(update => update.state === 'done' && update.clips === 4));
  fs.rmSync(tempDir, { recursive: true, force: true });
});
