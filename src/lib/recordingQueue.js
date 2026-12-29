// Pure queue/job expansion for highlight clip recording. A queued highlight may select one or
// more presets; each highlight × resolved preset becomes its own output. Outputs sharing the same
// demo and effective resolved preset are grouped into one batch so a recording run can handle them
// together, and remaining presets/demos run afterwards in deterministic first-seen order.
'use strict';

const { resolvePreset, DEFAULT_PRESET_ID } = require('./recordingPresets');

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
  return JSON.stringify(stableValue(value));
}

function presetKeyFor(preset) {
  const effective = preset && typeof preset === 'object' ? preset : {};
  return stableStringify({
    id: typeof effective.id === 'string' ? effective.id : DEFAULT_PRESET_ID,
    version: effective.version,
    effects: effective.effects && typeof effective.effects === 'object' ? effective.effects : {},
    camera: effective.camera && typeof effective.camera === 'object' ? effective.camera : null
  });
}

function presetRefsFromItem(item) {
  if (!item || typeof item !== 'object' || Array.isArray(item)) return [DEFAULT_PRESET_ID];
  const list = Array.isArray(item.presetIds) ? item.presetIds : Array.isArray(item.presets) ? item.presets : null;
  if (list && list.length) return list;
  const ref =
    item.preset !== undefined && item.preset !== null
      ? item.preset
      : item.presetId !== undefined && item.presetId !== null
        ? item.presetId
        : item.highlight?.preset !== undefined && item.highlight?.preset !== null
          ? item.highlight.preset
          : item.highlight?.presetId;
  return [ref === undefined || ref === null ? DEFAULT_PRESET_ID : ref];
}

function demoPathOf(item) {
  if (!item || typeof item !== 'object') return '';
  return typeof item.demoPath === 'string' && item.demoPath ? item.demoPath : item.demo?.path || '';
}

function candidateIdOf(item) {
  if (!item || typeof item !== 'object') return null;
  const value = item.candidateId ?? item.highlight?.candidateId ?? item.highlight?.id;
  return value === undefined ? null : value;
}

function expandQueueItems(items, { customPresets = [], maxDepth } = {}) {
  if (!Array.isArray(items)) return [];
  const entries = [];
  const seen = new Set();
  for (let itemIndex = 0; itemIndex < items.length; itemIndex++) {
    const item = items[itemIndex];
    if (!item || typeof item !== 'object' || Array.isArray(item)) continue;
    const demoPath = demoPathOf(item);
    const candidateId = candidateIdOf(item);
    const refs = presetRefsFromItem(item);
    for (const ref of refs) {
      const preset = resolvePreset(ref, { customPresets, ...(maxDepth ? { maxDepth } : {}) });
      const presetKey = presetKeyFor(preset);
      const dedupeKey = `${demoPath}\u0000${candidateId}\u0000${presetKey}`;
      if (seen.has(dedupeKey)) continue;
      seen.add(dedupeKey);
      entries.push({
        item,
        itemIndex,
        entryIndex: entries.length,
        demoPath,
        candidateId,
        preset,
        presetId: preset.id,
        presetKey,
        batchKey: `${demoPath}\u0000${presetKey}`,
        outputSuffix: null
      });
    }
  }
  // Two presets for the same highlight need distinguishable output names; a single output keeps
  // the existing filename shape unchanged.
  const byEvent = new Map();
  for (const entry of entries) {
    const eventKey = `${entry.demoPath}\u0000${entry.candidateId}`;
    if (!byEvent.has(eventKey)) byEvent.set(eventKey, []);
    byEvent.get(eventKey).push(entry);
  }
  for (const list of byEvent.values()) {
    if (list.length <= 1) continue;
    for (const entry of list) entry.outputSuffix = entry.presetId;
  }
  return entries;
}

function groupRecordingBatches(entries) {
  if (!Array.isArray(entries)) return [];
  const batches = [];
  const byKey = new Map();
  for (const entry of entries) {
    const key = entry.batchKey || `${entry.demoPath}\u0000${entry.presetKey || presetKeyFor(entry.preset)}`;
    let batch = byKey.get(key);
    if (!batch) {
      batch = {
        key,
        demoPath: entry.demoPath,
        presetId: entry.presetId ?? entry.preset?.id ?? DEFAULT_PRESET_ID,
        preset: entry.preset,
        entries: []
      };
      byKey.set(key, batch);
      batches.push(batch);
    }
    batch.entries.push(entry);
  }
  return batches;
}

function planRecordingBatches(items, options = {}) {
  const entries = expandQueueItems(items, options);
  return { entries, batches: groupRecordingBatches(entries) };
}

module.exports = {
  stableStringify,
  presetKeyFor,
  presetRefsFromItem,
  expandQueueItems,
  groupRecordingBatches,
  planRecordingBatches
};
