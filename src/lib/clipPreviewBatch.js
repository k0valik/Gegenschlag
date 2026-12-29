// In-memory bounded preview cache + background batch runner for Clip Preview plans.
//
// Clip preview generation is deterministic from the queued highlight identity, the resolved
// effective preset and the plan context (preview schema version + clip timing). Batch generation
// runs in small async chunks, yields between steps so the renderer stays responsive, and commits a
// cache entry only after the plan (and optional prepared scene/radar context) is fully built.
// Cancelling a batch stops pending work and leaves completed entries in the cache untouched.
// No disk persistence: plans are session-scoped and regenerated after an app restart.
const ClipPreviewBatch = (() => {
  const CACHE_SCHEMA_VERSION = 1;
  const DEFAULT_MAX_ENTRIES = 20;
  const DEFAULT_MAX_BYTES = 48 * 1024 * 1024;
  const KEY_SEPARATOR = '\u0001';

  function stableValue(value) {
    if (Array.isArray(value)) return value.map(stableValue);
    if (!value || typeof value !== 'object') return value;
    const out = {};
    for (const key of Object.keys(value).sort()) {
      if (value[key] !== undefined) out[key] = stableValue(value[key]);
    }
    return out;
  }

  function stableStringify(value) {
    try {
      return JSON.stringify(stableValue(value));
    } catch {
      return String(value);
    }
  }

  function normalizePresetBag(value) {
    return value && typeof value === 'object' && !Array.isArray(value) ? value : null;
  }

  // Highlight identity mirrors the queue's identity inputs (demo path + candidate id) and also
  // includes round/player so two views of the same candidate cannot collide across players.
  function highlightIdentity(item) {
    const highlight = item && typeof item.highlight === 'object' && !Array.isArray(item.highlight) ? item.highlight : {};
    const demoPath =
      item && typeof item.demoPath === 'string' && item.demoPath
        ? item.demoPath
        : item && item.demo && typeof item.demo.path === 'string'
          ? item.demo.path
          : '';
    const candidateId = item && item.candidateId !== undefined ? item.candidateId : (highlight.candidateId ?? highlight.id ?? null);
    const player = item && item.player && typeof item.player === 'object' ? item.player : {};
    return stableStringify({
      demoPath,
      candidateId: candidateId === undefined ? null : candidateId,
      round: highlight.round ?? null,
      steamid: player.steamid ?? null
    });
  }

  // Effective preset fingerprint: only fields that affect plan/rendering or displayed metadata.
  // A preset edited in place (same id, changed effects/camera/name) produces a different key.
  function presetFingerprint(preset, presetId = null) {
    const effective = preset && typeof preset === 'object' && !Array.isArray(preset) ? preset : {};
    const out = {
      id: typeof effective.id === 'string' && effective.id ? effective.id : presetId || 'pov-only',
      effects: normalizePresetBag(effective.effects) || {},
      camera: normalizePresetBag(effective.camera)
    };
    if (effective.version !== undefined && effective.version !== null) out.version = effective.version;
    for (const key of ['nameKey', 'descriptionKey', 'name', 'description']) {
      if (effective[key] !== undefined && effective[key] !== null && effective[key] !== '') out[key] = effective[key];
    }
    return stableStringify(out);
  }

  function planFingerprint({ previewVersion = 1, clipTiming = null } = {}) {
    const timing = clipTiming && typeof clipTiming === 'object' && !Array.isArray(clipTiming) ? clipTiming : null;
    return stableStringify({
      schema: CACHE_SCHEMA_VERSION,
      previewVersion: Number.isFinite(Number(previewVersion)) ? Number(previewVersion) : 1,
      clipTiming: timing
    });
  }

  function cacheKey({ item, preset = null, presetId = null, planFingerprint: planFp = '' } = {}) {
    const fp = typeof planFp === 'string' && planFp ? planFp : stableStringify(planFp);
    return [highlightIdentity(item), presetFingerprint(preset, presetId), fp].join(KEY_SEPARATOR);
  }

  function estimateEntryBytes(entry) {
    const plan = entry && entry.plan;
    let bytes = 2048;
    if (plan && Array.isArray(plan.frames)) {
      bytes += plan.frames.length * 900;
      for (const frame of plan.frames) {
        if (!frame || typeof frame !== 'object') continue;
        bytes += (Array.isArray(frame.players) ? frame.players.length : 0) * 180;
        const markers = frame.markers || {};
        bytes +=
          (Array.isArray(markers.tracers) ? markers.tracers.length : 0) * 90 +
          (Array.isArray(markers.kills) ? markers.kills.length : 0) * 140 +
          (Array.isArray(markers.grenades) ? markers.grenades.length : 0) * 90;
      }
    }
    if (plan && Array.isArray(plan.players)) bytes += plan.players.length * 140;
    const triangles = entry && entry.mapBlockout && Array.isArray(entry.mapBlockout.triangles) ? entry.mapBlockout.triangles.length : 0;
    bytes += triangles * 96;
    if (entry && entry.scene) bytes += Math.max(2048, Math.round(bytes * 0.4));
    return bytes;
  }

  function createPreviewCache(options = {}) {
    const maxEntries = Number.isInteger(options.maxEntries) && options.maxEntries > 0 ? options.maxEntries : DEFAULT_MAX_ENTRIES;
    const maxBytes = Number.isFinite(options.maxBytes) && options.maxBytes > 0 ? options.maxBytes : DEFAULT_MAX_BYTES;
    const entries = new Map();
    let usedBytes = 0;

    function evict() {
      while (entries.size > 0 && (entries.size > maxEntries || usedBytes > maxBytes)) {
        const oldestKey = entries.keys().next().value;
        const oldest = entries.get(oldestKey);
        entries.delete(oldestKey);
        usedBytes -= oldest.bytes || 0;
      }
    }

    function get(key) {
      if (!key || !entries.has(key)) return null;
      const entry = entries.get(key);
      entries.delete(key);
      entries.set(key, entry);
      return entry;
    }

    // Non-mutating lookup for render status checks (does not disturb LRU order).
    function peek(key) {
      return key && entries.has(key) ? entries.get(key) : null;
    }

    function has(key) {
      return !!key && entries.has(key);
    }

    function set(key, value, explicitBytes) {
      if (!key) return null;
      if (entries.has(key)) {
        const previous = entries.get(key);
        entries.delete(key);
        usedBytes -= previous.bytes || 0;
      }
      const entry = { ...(value || {}), key };
      entry.bytes = Number.isFinite(explicitBytes) && explicitBytes > 0 ? explicitBytes : estimateEntryBytes(entry);
      entries.set(key, entry);
      usedBytes += entry.bytes;
      evict();
      return entry;
    }

    function patch(key, patchValue) {
      if (!key || !entries.has(key)) return null;
      const entry = entries.get(key);
      entries.delete(key);
      usedBytes -= entry.bytes || 0;
      Object.assign(entry, patchValue || {});
      entry.bytes = estimateEntryBytes(entry);
      entries.set(key, entry);
      usedBytes += entry.bytes;
      evict();
      return entries.has(key) ? entry : null;
    }

    function remove(key) {
      if (!key || !entries.has(key)) return false;
      const entry = entries.get(key);
      entries.delete(key);
      usedBytes -= entry.bytes || 0;
      return true;
    }

    function clear() {
      entries.clear();
      usedBytes = 0;
    }

    return {
      maxEntries,
      maxBytes,
      get,
      peek,
      has,
      set,
      patch,
      delete: remove,
      clear,
      size: () => entries.size,
      bytes: () => usedBytes,
      keys: () => [...entries.keys()]
    };
  }

  function publicSnapshot(state) {
    return {
      status: state.status,
      total: state.total,
      processed: state.processed,
      completed: state.completed,
      failed: state.failed,
      reused: state.reused,
      generated: state.generated,
      cancelled: state.cancelled,
      currentIndex: state.currentIndex,
      currentKey: state.currentKey,
      errors: state.errors.map(error => ({ ...error }))
    };
  }

  function sourceMeta(source, item) {
    const demoPath =
      source && typeof source.demoPath === 'string' && source.demoPath
        ? source.demoPath
        : item && typeof item.demoPath === 'string' && item.demoPath
          ? item.demoPath
          : item && item.demo && typeof item.demo.path === 'string'
            ? item.demo.path
            : '';
    const round =
      source && source.highlight && source.highlight.round !== undefined
        ? source.highlight.round
        : item && item.highlight && item.highlight.round !== undefined
          ? item.highlight.round
          : null;
    return { demoPath, highlight: { round } };
  }

  function createBatchRunner(deps = {}) {
    const cache = deps.cache || createPreviewCache();
    const previewPlan = deps.previewPlan;
    const buildPlan = deps.buildPlan;
    const prepare = deps.prepare;
    const yieldFn = typeof deps.yieldFn === 'function' ? deps.yieldFn : () => Promise.resolve();
    let current = null;

    async function safeYield() {
      try {
        await yieldFn();
      } catch {}
    }

    function start(jobs, options = {}) {
      if (current) current.cancel();
      const list = Array.isArray(jobs) ? jobs.filter(job => job && job.item) : [];
      const planFp = typeof options.planFingerprint === 'string' ? options.planFingerprint : '';
      const onProgress = typeof options.onProgress === 'function' ? options.onProgress : null;
      const state = {
        status: 'running',
        total: list.length,
        processed: 0,
        completed: 0,
        failed: 0,
        reused: 0,
        generated: 0,
        cancelled: false,
        currentIndex: -1,
        currentKey: null,
        errors: [],
        pendingKeys: new Set(),
        doneKeys: new Set()
      };
      let settled = false;
      let resolvePromise = null;
      const promise = new Promise(resolve => {
        resolvePromise = resolve;
      });
      const controller = {
        promise,
        state,
        get cancelled() {
          return state.cancelled;
        },
        cancel() {
          if (settled || state.cancelled) return;
          state.cancelled = true;
          state.pendingKeys.clear();
          finalize('cancelled');
        }
      };
      current = controller;
      const emit = () => {
        if (onProgress) onProgress(publicSnapshot(state));
      };
      const finalize = status => {
        if (settled) return;
        settled = true;
        state.status = status;
        state.currentIndex = -1;
        state.currentKey = null;
        state.pendingKeys.clear();
        if (current === controller) current = null;
        emit();
        resolvePromise(publicSnapshot(state));
      };

      const jobKeyFor = (job, preset, fallbackPresetId) =>
        typeof job.key === 'string' && job.key
          ? job.key
          : cacheKey({
              item: job.item,
              preset: preset || job.preset || null,
              presetId: fallbackPresetId || job.presetId || null,
              planFingerprint: planFp
            });

      (async () => {
        emit();
        try {
          for (let index = 0; index < list.length; index++) {
            if (settled || state.cancelled) break;
            const job = list[index];
            const initialKey = jobKeyFor(job);
            if (initialKey) state.pendingKeys.add(initialKey);
            state.currentIndex = index;
            state.currentKey = initialKey || null;
            if (initialKey) {
              const cached = cache.get(initialKey);
              if (cached && cached.plan && Array.isArray(cached.plan.frames) && cached.plan.frames.length) {
                state.pendingKeys.delete(initialKey);
                state.processed++;
                state.completed++;
                state.reused++;
                state.doneKeys.add(initialKey);
                state.currentKey = null;
                emit();
                await safeYield();
                continue;
              }
            }
            emit();
            await safeYield();
            if (settled || state.cancelled) break;
            let effectiveKey = null;
            try {
              if (typeof previewPlan !== 'function') throw new Error('Preview planner is unavailable.');
              const source = await previewPlan({ item: job.item, presetId: job.presetId, preset: job.presetId });
              if (settled || state.cancelled) break;
              const preset =
                source && source.preset && typeof source.preset === 'object' && !Array.isArray(source.preset)
                  ? source.preset
                  : job.preset || { id: job.presetId, effects: {}, camera: null };
              effectiveKey = cacheKey({
                item: job.item,
                preset,
                presetId: job.presetId,
                planFingerprint: planFp
              });
              const existing = cache.get(effectiveKey);
              if (existing && existing.plan && Array.isArray(existing.plan.frames) && existing.plan.frames.length) {
                if (initialKey) state.pendingKeys.delete(initialKey);
                state.pendingKeys.delete(effectiveKey);
                state.processed++;
                state.completed++;
                state.reused++;
                state.doneKeys.add(effectiveKey);
                state.currentKey = null;
                emit();
                await safeYield();
                continue;
              }
              if (typeof buildPlan !== 'function') throw new Error('Preview plan builder is unavailable.');
              const plan = buildPlan({ source, preset, item: job.item });
              if (!plan || !Array.isArray(plan.frames) || !plan.frames.length) {
                const error = new Error('No preview frames were generated.');
                error.code = 'no_preview_frames';
                throw error;
              }
              if (settled || state.cancelled) break;
              await safeYield();
              if (settled || state.cancelled) break;
              const prepared = typeof prepare === 'function' ? await prepare({ plan, source, preset, item: job.item }) : null;
              if (settled || state.cancelled) break;
              if (initialKey) state.pendingKeys.delete(initialKey);
              state.pendingKeys.delete(effectiveKey);
              cache.set(effectiveKey, {
                plan,
                preset,
                source: sourceMeta(source, job.item),
                mapBlockout: source && source.mapBlockout ? source.mapBlockout : null,
                scene: prepared && prepared.scene ? prepared.scene : null,
                radarContext: prepared && prepared.radarContext ? prepared.radarContext : null
              });
              state.processed++;
              state.completed++;
              state.generated++;
              state.doneKeys.add(effectiveKey);
              state.currentKey = null;
              emit();
              await safeYield();
            } catch (error) {
              if (settled || state.cancelled) break;
              if (initialKey) state.pendingKeys.delete(initialKey);
              if (effectiveKey) state.pendingKeys.delete(effectiveKey);
              const message = error && error.message ? error.message : String(error);
              state.failed++;
              state.processed++;
              state.errors.push({
                index,
                key: initialKey || null,
                code: error && typeof error.code === 'string' ? error.code : null,
                message
              });
              state.currentKey = null;
              emit();
              await safeYield();
            }
          }
          if (!settled) finalize(state.cancelled ? 'cancelled' : 'done');
        } catch (error) {
          if (!settled) {
            state.failed++;
            state.errors.push({
              index: state.currentIndex,
              key: state.currentKey || null,
              code: error && typeof error.code === 'string' ? error.code : null,
              message: error && error.message ? error.message : String(error)
            });
            finalize('failed');
          }
        }
      })();

      return controller;
    }

    return {
      cache,
      start,
      cancel: () => {
        if (current) current.cancel();
      }
    };
  }

  return {
    CACHE_SCHEMA_VERSION,
    DEFAULT_MAX_ENTRIES,
    DEFAULT_MAX_BYTES,
    stableStringify,
    highlightIdentity,
    presetFingerprint,
    planFingerprint,
    cacheKey,
    estimateEntryBytes,
    createPreviewCache,
    createBatchRunner
  };
})();
if (typeof module !== 'undefined' && module.exports) module.exports = ClipPreviewBatch;
