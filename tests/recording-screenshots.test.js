const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { PAGE_DEFS, ACTIONS, WAITS, buildRecordingShotPlan } = require('../scripts/recording-screenshot-plan');

const root = path.join(__dirname, '..');
const hostileText = `'); globalThis.__pwned = true; // \`\${process.exit(1)}\`\n</script><script>alert("x")</script>\\`;
const hostileSeed = {
  outputDir: `C:\\Users\\x'\"\`\${bad}\`\\n</script>`,
  hlae: { dir: hostileText, exe: 'HLAE.exe', version: `v1.0\`\${x}\``, source: 'managed' },
  ffmpeg: { path: `C:\\ff\\it's \"\`\${x}\`${'\n'}</script>.exe`, version: 'N-1', source: 'managed' },
  queue: {
    presets: [hostileText, 'pov-only', '</script>\n`${process.exit(1)}`', 'back\\slash"quote'],
    defaultPresetId: hostileText
  },
  customPreset: {
    id: `id'); throw new Error('x') //`,
    name: hostileText,
    effects: { hud: '</script><script>alert(1)</script>' }
  },
  progressPreview: {
    step: hostileText,
    progress: 0.42,
    logs: [hostileText, 'line1\nline2', '`${x}`', 'back\\slash']
  },
  update: { asset: 'hlae', log: [hostileText] }
};

test('recording screenshot plan uses only allowlisted action/wait names and keeps seed data inert', () => {
  const plan = buildRecordingShotPlan({ selected: PAGE_DEFS, seed: hostileSeed, out: '/tmp/ignored-out' });
  assert.equal(plan.shots.length, PAGE_DEFS.length);
  assert.deepEqual(plan.seed, hostileSeed);
  for (const shot of plan.shots) {
    assert.equal(Object.hasOwn(shot, 'eval'), false, `${shot.name} has no generated eval source`);
    assert.equal(Object.hasOwn(shot, 'waitForExpression'), false);
    assert(ACTIONS.includes(shot.action), `${shot.action} is allowlisted`);
    assert(WAITS.includes(shot.waitFor), `${shot.waitFor} is allowlisted`);
    assert.equal(typeof shot.action, 'string');
    assert.equal(typeof shot.waitFor, 'string');
    assert.equal(Object.keys(shot).sort().join(','), 'action,name,timeout,wait,waitFor');
  }
  const roundtrip = JSON.parse(JSON.stringify(plan));
  assert.deepEqual(roundtrip.seed, hostileSeed);
  assert.equal(
    roundtrip.shots.some(shot => String(shot.action).includes(';')),
    false
  );
  assert.equal(
    roundtrip.shots.some(shot => String(shot.waitFor).includes('(')),
    false
  );
});

test('recording screenshot plan rejects unknown action or wait names', () => {
  assert.throws(
    () =>
      buildRecordingShotPlan({
        selected: [{ name: 'x', action: 'seedQueue(); throw new Error(1)', waitFor: 'queueSeeded', timeout: 1, wait: 1 }],
        seed: hostileSeed,
        out: '/tmp/x'
      }),
    /Unknown screenshot action/
  );
  assert.throws(
    () =>
      buildRecordingShotPlan({
        selected: [{ name: 'x', action: 'seedQueue', waitFor: 'Boolean(state.hl)', timeout: 1, wait: 1 }],
        seed: hostileSeed,
        out: '/tmp/x'
      }),
    /Unknown screenshot wait/
  );
});

test('renderer runner passes hostile seed values as data, never as code', async () => {
  const source = fs.readFileSync(path.join(root, 'src', 'renderer', 'recording-shots.js'), 'utf8');
  const queue = new Map();
  const presetByKey = new Map();
  const state = {
    env: {},
    view: '',
    settings: { outputDir: '' },
    hl: {
      loading: false,
      items: [{ id: 'only', map: 'de_mirage' }],
      queue,
      presetByKey,
      queueOpen: false,
      director: {},
      presetCatalog: [{}],
      presetsLoading: false
    }
  };
  const context = vm.createContext({
    console,
    state,
    RecordingDirector: {
      queueKey: item => `key-${item.id}`,
      open() {},
      close() {},
      startCreate() {}
    },
    renderHighlights() {},
    showView(view) {
      state.view = view;
    },
    document: {
      querySelector(selector) {
        return selector === '.hl-queue-list[open]' ? {} : null;
      },
      querySelectorAll(selector) {
        return selector === '.hl-queue-row' ? new Array(queue.size).fill({}) : [];
      },
      getElementById() {
        return { classList: { contains: () => false } };
      }
    }
  });
  vm.runInContext(source, context);
  assert.deepEqual(Array.from(context.RecordingShots.actions), ACTIONS);
  assert.deepEqual(Array.from(context.RecordingShots.waits), WAITS);

  const ready = await context.RecordingShots.runShot({
    action: 'seedQueue',
    waitFor: 'queueSeeded',
    timeout: 200,
    data: { seed: hostileSeed }
  });
  assert.equal(ready, true);
  assert.equal(context.__pwned, undefined);
  assert.deepEqual(Array.from(presetByKey.get('key-only')), [hostileText]);
  assert.equal(state.hl.defaultPresetId, hostileText);
  assert.equal(state.hl.queue.get('key-only').map, 'de_mirage');

  await assert.rejects(
    () =>
      context.RecordingShots.runShot({
        action: "seedQueue'; globalThis.__pwned = true; //",
        waitFor: 'queueSeeded',
        timeout: 50,
        data: { seed: hostileSeed }
      }),
    /Unknown shot action/
  );
  await assert.rejects(
    () =>
      context.RecordingShots.runShot({
        action: 'seedQueue',
        waitFor: 'state.hl || (globalThis.__pwned = true)',
        timeout: 50,
        data: { seed: hostileSeed }
      }),
    /Unknown shot waitFor/
  );
  assert.equal(context.__pwned, undefined);
});
