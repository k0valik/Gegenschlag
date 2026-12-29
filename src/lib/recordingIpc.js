'use strict';

const { geometryDirFor } = require('./runtimePaths');
const { expandQueueItems } = require('./recordingQueue');
// Recording start/cancel + preset catalog IPC handlers (extracted from main.js). CS2 ownership guard
// ordering, awaited viewer-session stop and recording helper plumbing are preserved verbatim.

function registerRecordingIpc(ctx) {
  const {
    handle,
    fs,
    path,
    app,
    s,
    log,
    send,
    ffmpeg,
    hlae,
    hlaeDir,
    store,
    library,
    presetCatalog,
    ClipTiming,
    runRecording,
    buildRecordingJob,
    readCustomPresets,
    resolveRecordingHelperInfo,
    matchDate,
    parseDemo,
    candidatePoolOf,
    outputDir,
    requireCapability,
    cs2Ownership,
    sessions,
    downloader,
    trMain,
    Cancelled,
    repoRoot,
    getRecorder,
    setRecorder,
    getEnv,
    getTraining,
    getWatching,
    getFfmpegFound
  } = ctx;

  handle('record:start', async (items, steamid, opts = {}) => {
    requireCapability('recording', 'Recording with HLAE is only supported on Windows.');
    if (getRecorder()) throw new Error('A recording is already running.');
    if (getTraining() || cs2Ownership.is('training') || cs2Ownership.is('scenarioRecord'))
      throw new Error('A training session is already running.');
    if (getWatching()) throw new Error('CS2 is still opening a demo for watching. Try again in a moment.');
    if (!cs2Ownership.canClaim('recording')) throw new Error('CS2 is still busy with the previous request. Wait a moment.');
    cs2Ownership.claim('recording');
    let keepOwner = false;
    try {
      // Await the Watch/Practice HLAE session stop before the sidecar launches its own; the sidecar
      // still sends closeRunningCs2 as a backstop.
      try {
        await sessions.stop({ timeoutMs: 1500 });
      } catch (e) {
        log('record: stop viewer session failed', e.message);
      }
      // Never let CS2 start while the Steam helper is pretending to be CS2.
      while (downloader.checking) await new Promise(r => setTimeout(r, 500));
      if (!getEnv().csgoDir) throw new Error('CS2 installation not found. Set it in Settings.');
      if (!getFfmpegFound()) {
        const managedFfmpeg = path.join(app.getPath('userData'), 'ffmpeg', 'bin', process.platform === 'win32' ? 'ffmpeg.exe' : 'ffmpeg');
        throw new Error(
          `FFMPEG_MISSING: FFmpeg is not installed or incomplete in ${managedFfmpeg}. Click "Install recording components" in Settings → Dependencies or the recording prompt to install the pinned FFmpeg build.`
        );
      }
      const missing = hlae.missingFiles(hlaeDir());
      if (missing.length) {
        let listing = '';
        try {
          listing = fs.readdirSync(hlaeDir()).length + ' entries';
        } catch (e) {
          listing = e.code;
        }
        log('HLAE check failed in', hlaeDir(), '- missing/unreadable:', missing.join(', '), '- folder:', listing);
        throw new Error(
          `HLAE_MISSING: HLAE is not installed or incomplete in ${hlaeDir()} (missing or unreadable: ${missing.join(', ')}). If it was installed before, an antivirus may have removed or locked it. Click "Install recording components" in Settings → Dependencies or the recording prompt to install the pinned HLAE build.`
        );
      }

      const clipTiming = ClipTiming.normalize(opts.clipTiming ?? s().clipTiming);
      log(`record: clip timing ${clipTiming.beforeSec}s before / ${clipTiming.afterSec}s after`);
      const customPresets = readCustomPresets({ dir: app.getPath('userData') });
      const cachedGeometryDir = geometryDirFor({ userData: app.getPath('userData') });
      const preparedItems = (Array.isArray(items) ? items : []).map(it => {
        const refs = Array.isArray(it.presetIds) ? it.presetIds : Array.isArray(it.presets) ? it.presets : null;
        if (refs && refs.length) return { ...it, presetIds: refs };
        const preset =
          it.preset !== undefined && it.preset !== null
            ? it.preset
            : it.presetId !== undefined && it.presetId !== null
              ? it.presetId
              : it.highlight?.preset !== undefined && it.highlight?.preset !== null
                ? it.highlight.preset
                : it.highlight?.presetId;
        return { ...it, preset };
      });
      const entries = expandQueueItems(preparedItems, { customPresets });
      if (!entries.length) throw new Error('Nothing to record.');
      const demoCache = new Map();
      const demoFacts = demoPath => {
        if (!demoPath) return Promise.reject(new Error('A queued highlight has no demo file.'));
        if (!demoCache.has(demoPath)) {
          demoCache.set(
            demoPath,
            (async () => {
              const data = await parseDemo(demoPath);
              const pool = await candidatePoolOf(demoPath, data);
              const demoId = store.idOf(demoPath);
              const events = store.readEvents(demoId);
              const demoDate = matchDate(demoPath, fs.statSync(demoPath));
              return { data, pool, demoId, events, demoDate };
            })()
          );
        }
        return demoCache.get(demoPath);
      };
      const jobs = [];
      const batches = [];
      const batchByKey = new Map();
      const loggedTargets = new Set();
      for (const entry of entries) {
        const facts = await demoFacts(entry.demoPath);
        const raw = facts.pool.find(c => c.id === entry.candidateId);
        if (!raw) throw new Error('A queued highlight changed or is no longer available. Refresh Highlights and select it again.');
        const { job, player } = buildRecordingJob({
          item: { ...entry.item, demoPath: entry.demoPath },
          data: facts.data,
          events: facts.events,
          raw,
          clipTiming,
          preset: entry.preset,
          demoId: facts.demoId,
          demoDate: facts.demoDate,
          customPresets,
          geometryDir: cachedGeometryDir
        });
        if (entry.outputSuffix) job.outputSuffix = entry.outputSuffix;
        const targetKey = `${entry.presetId}\u0000${player.steamid || player.name || ''}`;
        if (!loggedTargets.has(targetKey)) {
          loggedTargets.add(targetKey);
          log(
            `record: POV target ${player.name || '?'} (${player.steamid || '?'})` +
              (player.slot ? ` slot ${player.slot}` : ' no numeric slot - name fallback')
          );
        }
        jobs.push(job);
        let batch = batchByKey.get(entry.batchKey);
        if (!batch) {
          batch = { key: entry.batchKey, presetId: entry.presetId, preset: entry.preset, jobs: [] };
          batchByKey.set(entry.batchKey, batch);
          batches.push(batch);
        }
        batch.jobs.push(job);
      }
      if (!jobs.length) throw new Error('Nothing to record.');

      const helperInfo = resolveRecordingHelperInfo({
        settings: s(),
        resourcesPath: process.resourcesPath,
        repoRoot,
        env: getEnv(),
        platform: process.platform
      });
      const recordingHelper = helperInfo.helper;
      if (recordingHelper) {
        log(`record: recording helper ${recordingHelper.nodePath} (${recordingHelper.source})`);
      } else {
        log('recording helper not found; hud:"match"/keys will warn and fall back');
      }

      const recordingSettings = { ...s(), outputDir: outputDir(), hlae: { ...s().hlae, path: hlaeDir() }, targetMB: +opts.mb || 0 };
      const recordingPaths = {
        ffmpegPath: getFfmpegFound(),
        hlaeDir: hlaeDir(),
        resourcesPath: process.resourcesPath,
        presetDir: app.getPath('userData'),
        customPresets,
        node: recordingHelper ? { path: recordingHelper.nodePath, parserDir: recordingHelper.parserDir } : undefined
      };
      let cancelled = false;
      let activeRun = null;
      const recorderHandle = {
        cancel() {
          cancelled = true;
          try {
            activeRun?.cancel();
          } catch {}
        }
      };
      setRecorder(recorderHandle);
      send('record:update', { state: 'running', total: jobs.length, step: 'Starting…', progress: 0 });
      const localizedCodes = new Set(['EFFECTS_V2_UNSUPPORTED', 'CAMERA_V2_UNSUPPORTED', 'HUD_NONE_UNSUPPORTED']);
      const runBatches = async () => {
        const saved = [];
        for (let index = 0; index < batches.length; index++) {
          if (cancelled) throw new Cancelled('Cancelled');
          const batch = batches[index];
          if (batches.length > 1) {
            send('record:update', {
              log: `Recording batch ${index + 1}/${batches.length}: preset "${batch.presetId}" (${batch.jobs.length} clip${batch.jobs.length === 1 ? '' : 's'})`
            });
          }
          const run = runRecording({
            jobs: batch.jobs,
            settings: recordingSettings,
            env: getEnv(),
            emit: u => {
              const update = { ...u };
              if (batches.length > 1 && typeof update.progress === 'number') {
                update.progress = Math.min(1, (index + Math.max(0, Math.min(1, update.progress))) / batches.length);
              }
              send('record:update', update);
            },
            paths: recordingPaths
          });
          activeRun = run;
          if (cancelled) run.cancel();
          try {
            const clips = await run.done;
            const lib = library();
            clips.forEach(c => lib.add(c));
            saved.push(...clips);
          } finally {
            if (activeRun === run) activeRun = null;
          }
        }
        return saved;
      };
      runBatches()
        .then(clips => {
          send('record:update', {
            state: 'done',
            clips: clips.length,
            progress: 1,
            step: `Done – ${clips.length} clip${clips.length === 1 ? '' : 's'} saved`
          });
        })
        .catch(err => {
          if (err instanceof Cancelled || cancelled) {
            send('record:update', { state: 'cancelled', step: 'Cancelled' });
            return;
          }
          const message = err && localizedCodes.has(err.code) ? trMain(err.message) : err?.message || String(err);
          send('record:update', { state: 'error', error: message, step: 'Failed' });
        })
        .finally(() => {
          setRecorder(null);
          cs2Ownership.release('recording');
        });
      keepOwner = true;
      return { started: true, count: jobs.length };
    } finally {
      if (!keepOwner) cs2Ownership.release('recording');
    }
  });

  handle('record:cancel', () => {
    getRecorder()?.cancel();
    return true;
  });

  // Declarative camera/effect preset catalog for the Highlight studio recording director. Built-ins
  // are defined in code and read-only; custom presets live in <userData>/camera-presets.json.
  handle('presets:list', () => presetCatalog.listCatalog({ dir: app.getPath('userData') }));
  handle('presets:save', preset => presetCatalog.savePreset(preset, { dir: app.getPath('userData') }));
  handle('presets:delete', id => presetCatalog.deletePreset(id, { dir: app.getPath('userData') }));
}

module.exports = { registerRecordingIpc };
