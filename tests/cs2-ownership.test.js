const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { OWNER_MODES, ACTIVE_MODES, createCs2Ownership } = require('../src/lib/cs2Ownership');
const { requiresCs2AssetGuard, blockedReasonForAsset } = require('../src/lib/runtimeDependencyGuard');
test('CS2 ownership exposes the single-owner lifecycle modes and starts idle', () => {
  assert.deepEqual(OWNER_MODES, ['idle', 'watch', 'practice', 'training', 'scenarioRecord', 'recording', 'assetUpdate']);
  assert.deepEqual(ACTIVE_MODES, ['watch', 'practice', 'training', 'scenarioRecord', 'recording', 'assetUpdate']);
  const ownership = createCs2Ownership();
  assert.equal(ownership.mode, 'idle');
  assert.equal(ownership.current(), 'idle');
  assert.equal(ownership.isIdle(), true);
  assert.equal(ownership.isBusy(), false);
  assert.equal(ownership.canClaim('idle'), false);
  assert.equal(ownership.canClaim('recording'), true);
  assert.throws(() => ownership.claim('idle'), /Cannot claim idle/);
  assert.throws(() => ownership.claim('bogus'), /Unknown CS2 owner mode/);
  assert.throws(() => ownership.release('watch'), /CS2 is idle/);
  assert.equal(ownership.release(), 'idle');
});

test('every mode claims from idle and releases cleanly', () => {
  for (const mode of ACTIVE_MODES) {
    const ownership = createCs2Ownership();
    assert.equal(ownership.claim(mode), mode);
    assert.equal(ownership.mode, mode);
    assert.equal(ownership.is(mode), true);
    assert.equal(ownership.isIdle(), false);
    assert.equal(ownership.isBusy(), true);
    assert.equal(ownership.canClaim(mode), false);
    assert.equal(ownership.assert(mode), mode);
    assert.throws(
      () => ownership.assertIdle(),
      error => error.code === 'CS2_OWNER_BUSY' && error.owner === mode
    );
    assert.equal(ownership.release(mode), mode);
    assert.equal(ownership.isIdle(), true);
    assert.equal(ownership.assertIdle(), true);
  }
});

test('ownership matrix: no two owners can claim at the same time', () => {
  for (const ownerMode of ACTIVE_MODES) {
    for (const requested of ACTIVE_MODES) {
      const ownership = createCs2Ownership();
      ownership.claim(ownerMode);
      assert.throws(
        () => ownership.claim(requested),
        error => {
          assert.equal(error.code, 'CS2_OWNER_CONFLICT');
          assert.equal(error.owner, ownerMode);
          assert.equal(error.requested, requested);
          return true;
        },
        `${requested} must not claim while ${ownerMode} owns CS2`
      );
      assert.equal(ownership.canClaim(requested), false);
      assert.throws(
        () => ownership.assertCanClaim(requested),
        error => error.code === 'CS2_OWNER_CONFLICT'
      );
      assert.equal(ownership.mode, ownerMode, 'failed claims leave the current owner unchanged');
      if (requested !== ownerMode) {
        assert.throws(() => ownership.release(requested), /Cannot release/);
        assert.equal(ownership.mode, ownerMode);
      }
      assert.equal(ownership.release(), ownerMode);
      assert.equal(ownership.mode, 'idle');
      assert.equal(ownership.canClaim(requested), true);
    }
  }
});

test('record vs training/watch/practice/scenarioRecord/assetUpdate conflicts follow the guard rules', () => {
  for (const other of ['training', 'watch', 'practice', 'scenarioRecord', 'assetUpdate']) {
    const ownership = createCs2Ownership();
    ownership.claim(other);
    assert.throws(
      () => ownership.claim('recording'),
      error => error.code === 'CS2_OWNER_CONFLICT' && error.owner === other
    );
    ownership.assert(other);
    ownership.release(other);
    assert.equal(ownership.claim('recording'), 'recording');
    assert.equal(ownership.is('recording'), true);
    assert.throws(
      () => ownership.claim(other),
      error => error.code === 'CS2_OWNER_CONFLICT' && error.owner === 'recording',
      `${other} must be rejected while recording`
    );
    ownership.release('recording');
  }
  // training and scenarioRecord are mutually exclusive and both reject any other active owner.
  for (const active of ACTIVE_MODES) {
    for (const target of ['training', 'scenarioRecord']) {
      const ownership = createCs2Ownership();
      if (active !== target) {
        ownership.claim(active);
        assert.throws(
          () => ownership.claim(target),
          error => error.code === 'CS2_OWNER_CONFLICT'
        );
        ownership.release(active);
      }
    }
  }
});

test('runtime dependency updates use the shared assetUpdate ownership claim and CS2 pid safety', () => {
  const ownership = createCs2Ownership();
  const main = fs.readFileSync(path.join(__dirname, '../src/main.js'), 'utf8');
  assert.match(main, /claimUpdate:\s*\([^)]*\)\s*=>/);
  assert.match(main, /cs2Ownership\.claim\('assetUpdate'\)/);
  assert.match(main, /cs2Ownership\.release\('assetUpdate'\)/);
  assert.match(main, /Close CS2 before updating recording assets\./);
  assert.doesNotMatch(main, /recordingAssetBridge/);
  assert.equal(fs.existsSync(path.join(__dirname, '../src/lib/recordingAssetBridge.js')), false);
  assert.equal(fs.existsSync(path.join(__dirname, '../src/lib/recordingAssets.js')), false);

  // The manager is guarded by getBlockedReason before update and releases through claimUpdate.
  let pids = [77];
  const claimUpdate = () => {
    if (!ownership.canClaim('assetUpdate') || pids.length > 0) throw new Error('Close CS2 before updating recording assets.');
    ownership.claim('assetUpdate');
    return () => ownership.release('assetUpdate');
  };
  assert.throws(() => claimUpdate(), /Close CS2 before updating recording assets/);
  pids = [];
  ownership.claim('recording');
  assert.throws(() => claimUpdate(), /Close CS2 before updating recording assets/);
  ownership.release('recording');
  const release = claimUpdate();
  assert.equal(ownership.mode, 'assetUpdate');
  assert.equal(ownership.canClaim('watch'), false);
  release();
  assert.equal(ownership.mode, 'idle');
});

test('main wires the single-owner guard, awaited viewer stop and consistent CS2-running checks', () => {
  const main = fs.readFileSync(path.join(__dirname, '../src/main.js'), 'utf8');
  const appIpc = fs.readFileSync(path.join(__dirname, '../src/lib/appIpc.js'), 'utf8');
  const recIpc = fs.readFileSync(path.join(__dirname, '../src/lib/recordingIpc.js'), 'utf8');
  const sessionIpc = fs.readFileSync(path.join(__dirname, '../src/lib/sessionIpc.js'), 'utf8');
  const trainingService = fs.readFileSync(path.join(__dirname, '../src/lib/trainingService.js'), 'utf8');
  const finishKey = fs.readFileSync(path.join(__dirname, '../src/lib/finishKey.js'), 'utf8');
  const record = recIpc.slice(recIpc.indexOf("handle('record:start'"), recIpc.indexOf("handle('record:cancel'"));
  assert.match(record, /cs2Ownership\.is\('training'\)/);
  assert.match(record, /cs2Ownership\.is\('scenarioRecord'\)/);
  assert.match(record, /cs2Ownership\.claim\('recording'\)/);
  assert.match(record, /await sessions\.stop\(\{ timeoutMs: 1500 \}\)/);
  assert.ok(record.indexOf('await sessions.stop') < record.indexOf('runRecording('), 'viewer session stops before sidecar start');
  assert.match(record, /cs2Ownership\.release\('recording'\)/);
  assert.doesNotMatch(record, /viewer\?\.session\.sock\?\.destroy\(\)/);
  assert.doesNotMatch(record, /viewer = null/);

  const watch = sessionIpc.slice(sessionIpc.indexOf("handle('demo:watch'"), sessionIpc.indexOf("handle('practice:goto'"));
  assert.match(watch, /cs2Ownership\.is\('practice'\)/);
  assert.match(watch, /cs2Ownership\.claim\('watch'\)/);
  assert.match(watch, /setWatching\(open\)/);
  assert.match(watch, /prepareWatchCommands\(/);
  assert.match(watch, /sessions\.session\(\)/);

  const practice = sessionIpc.slice(sessionIpc.indexOf("handle('practice:goto'"), sessionIpc.indexOf('\n}\n\nmodule.exports'));
  assert.match(practice, /cs2Ownership\.canClaim\('practice'\)/);
  assert.match(practice, /cs2Ownership\.claim\('practice'\)/);
  assert.match(practice, /setWatching\(open\)/);
  assert.match(practice, /preparePracticeLoadCommands\(\)/);
  assert.match(practice, /preparePracticeServerCommands\(side\)/);
  assert.match(practice, /preparePracticeGotoCommands\(/);

  const training = trainingService.slice(
    trainingService.indexOf('async function startTraining('),
    trainingService.indexOf('async function startRecorder(')
  );
  assert.match(training, /cs2Ownership\.canClaim\('training'\)/);
  assert.match(training, /cs2Ownership\.claim\('training'\)/);
  assert.match(training, /sessions\.session\(\)/);
  assert.match(training, /cs2Ownership\.release\('training'\)/);
  // Claim is synchronous immediately after canClaim, before any await/GSI work; sync errors release.
  const trainingClaim = training.indexOf("cs2Ownership.claim('training')");
  const trainingCan = training.indexOf("cs2Ownership.canClaim('training')");
  assert(trainingCan >= 0 && trainingClaim > trainingCan, 'training claims after canClaim');
  assert.equal(/\bawait\b/.test(training.slice(trainingCan, trainingClaim)), false, 'no await between canClaim and claim');
  assert(trainingClaim < training.indexOf('gsiServer()'), 'training claims before gsiServer start');
  assert(trainingClaim < training.indexOf('await g.start()'), 'training claims before GSI start await');
  assert(trainingClaim < training.indexOf('g.install('), 'training claims before GSI install');
  assert.match(training, /catch \(error\) \{[\s\S]*?cs2Ownership\.release\('training'\);[\s\S]*?throw error;/);

  const recorder = trainingService.slice(
    trainingService.indexOf('async function startRecorder('),
    trainingService.indexOf('// Moves the session')
  );
  assert.match(recorder, /cs2Ownership\.canClaim\('scenarioRecord'\)/);
  assert.match(recorder, /cs2Ownership\.claim\('scenarioRecord'\)/);
  assert.match(recorder, /await sessions\.stop\(\{ timeoutMs: 1000 \}\)/);
  assert.match(recorder, /cs2Ownership\.release\('scenarioRecord'\)/);
  const recorderClaim = recorder.indexOf("cs2Ownership.claim('scenarioRecord')");
  const recorderCan = recorder.indexOf("cs2Ownership.canClaim('scenarioRecord')");
  assert(recorderCan >= 0 && recorderClaim > recorderCan, 'scenario record claims after canClaim');
  assert.equal(/\bawait\b/.test(recorder.slice(recorderCan, recorderClaim)), false, 'no await between canClaim and claim');
  assert(recorderClaim < recorder.indexOf('gsiServer()'), 'scenario record claims before gsiServer start');
  assert(recorderClaim < recorder.indexOf('await g.start()'), 'scenario record claims before GSI start await');
  assert(recorderClaim < recorder.indexOf('g.install('), 'scenario record claims before GSI install');
  assert.match(recorder, /catch \(error\) \{[\s\S]*?cs2Ownership\.release\('scenarioRecord'\);[\s\S]*?throw error;/);

  assert.match(
    main,
    /function isCs2Running\(\) \{\s*return cs2Ownership\.isBusy\(\) \|\| sessions\.isActive\(\) \|\| hlae\.cs2Pids\(\)\.length > 0;/
  );
  assert.match(appIpc, /cs2Running: isCs2Running\(\)/);
  assert.match(main, /isGameRunning: \(\) => isCs2Running\(\)/);
  assert.doesNotMatch(main, /getCs2Running:/);
  assert.match(main, /claimUpdate: \([^)]*\) => \{/);
  assert.match(main, /app\.on\('window-all-closed', async \(\) => \{[\s\S]*?await sessions\.stop\(\{ timeoutMs: 1500 \}\)/);
  const finish = finishKey.slice(finishKey.indexOf('async function finishNow('), finishKey.indexOf('function sync('));
  assert.match(finish, /await sessions\.stop\(\)/);
  assert.match(finish, /sessions\.isActive\(\)/);
  assert.match(main, /createTrainingService\(/);
  assert.match(main, /createFinishKey\(/);
});

test('recording/CS2 update guards apply only to recording feature-gated assets', () => {
  const manifest = require('../resources/runtime-dependencies/manifest.json');
  const { resolvePlatform } = require('../src/lib/runtimeDependencyManifest');
  const hlae = resolvePlatform(manifest, 'hlae', 'win32-x64');
  const ffmpeg = resolvePlatform(manifest, 'ffmpeg', 'win32-x64');
  const obs = resolvePlatform(manifest, 'obs', 'linux-x64');
  const geometry = resolvePlatform(manifest, 'geometry', 'win32-x64');
  const ocr = resolvePlatform(manifest, 'ocr-small', 'win32-x64');
  const cs2 = resolvePlatform(manifest, 'cs2', 'win32-x64');
  const fraglightEngine = resolvePlatform(manifest, 'fraglight-engine', 'win32-x64');
  assert.equal(requiresCs2AssetGuard(hlae), true);
  assert.equal(requiresCs2AssetGuard(ffmpeg), true);
  assert.equal(requiresCs2AssetGuard(obs), false);
  assert.equal(requiresCs2AssetGuard(geometry), false);
  assert.equal(requiresCs2AssetGuard(ocr), false);
  assert.equal(requiresCs2AssetGuard(cs2), false, 'external prerequisites are never updated by download');
  assert.equal(requiresCs2AssetGuard(fraglightEngine), false, 'bundled components are never updated by download');
  assert.equal(blockedReasonForAsset(hlae, { recordingActive: true, cs2Running: true }), 'Wait until the recording is finished.');
  assert.equal(blockedReasonForAsset(hlae, { cs2Running: true }), 'Close CS2 before updating recording assets.');
  assert.equal(blockedReasonForAsset(hlae, {}), '');
  assert.equal(blockedReasonForAsset(obs, { recordingActive: true, cs2Running: true }), '');
  assert.equal(blockedReasonForAsset(geometry, { cs2Running: true }), '');
  assert.equal(blockedReasonForAsset(ocr, { cs2Running: true }), '');
});
