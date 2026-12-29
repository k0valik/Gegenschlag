'use strict';

const { geometryDirFor } = require('./runtimePaths');
const ClipPreview = require('./clipPreview');
// Local read-only preview plan IPC handler (extracted from main.js). Never launches CS2/HLAE/recording.

function clipSpan(replay, highlight) {
  const seg = Array.isArray(highlight?.segments) && highlight.segments[0] ? highlight.segments[0] : null;
  let start = Number(seg?.start);
  let end = Number(seg?.end);
  if (Number.isFinite(start) && Number.isFinite(end) && end > start) return { start, end, exact: true };
  const round = (Array.isArray(replay?.rounds) ? replay.rounds : []).find(r => Number(r.num) === Number(highlight?.round));
  if (round) {
    start = Number(round.freezeEndTick ?? round.startTick);
    end = Number(round.endTick);
    if (Number.isFinite(start) && Number.isFinite(end) && end > start) return { start, end, exact: false };
  }
  return null;
}

// Local world focus for cached map geometry: bounds around the highlighted player's clip path.
// Used only to prioritize nearby walls/floors in the bounded preview triangle sample.
function previewFocusRegion(replay, highlight, player) {
  const reader = ClipPreview.createTrackReader(replay?.track);
  if (!reader) return null;
  const span = clipSpan(replay, highlight);
  const start = span ? span.start : reader.firstTick;
  const end = span ? span.end : reader.firstTick + Math.max(1, reader.samples - 1) * reader.step;
  const focusId = String(player?.steamid || highlight?.player?.steamid || '');
  let minX = Infinity;
  let minY = Infinity;
  let minZ = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  let maxZ = -Infinity;
  let count = 0;
  const add = (x, y, z) => {
    if (![x, y, z].every(Number.isFinite)) return;
    if (x < minX) minX = x;
    if (y < minY) minY = y;
    if (z < minZ) minZ = z;
    if (x > maxX) maxX = x;
    if (y > maxY) maxY = y;
    if (z > maxZ) maxZ = z;
    count++;
  };
  const steps = 24;
  if (focusId && reader.indexBySteamid && reader.indexBySteamid.has(focusId)) {
    for (let i = 0; i <= steps; i++) {
      const row = reader.playerAt(focusId, start + ((end - start) * i) / steps);
      if (row) add(row.x, row.y, row.z);
    }
  }
  if (!count) {
    for (let i = 0; i <= steps; i++) {
      for (const row of reader.sampleAt(start + ((end - start) * i) / steps)) add(row.x, row.y, row.z);
    }
  }
  if (!count) return null;
  const padXY = 1200;
  const padDown = 160;
  const padUp = 300;
  return {
    minX: Math.round(minX - padXY),
    maxX: Math.round(maxX + padXY),
    minY: Math.round(minY - padXY),
    maxY: Math.round(maxY + padXY),
    minZ: Math.round(minZ - padDown),
    maxZ: Math.round(maxZ + padUp)
  };
}

function cleanCallout(value) {
  if (typeof value !== 'string') return null;
  const trimmed = value.trim();
  return trimmed ? trimmed.slice(0, 48) : null;
}

// Callout context for the preview overlay: prefers the highlighted player's kill snapshot place
// (already stored in the candidate snapshots), then falls back to cached per-round callout facts.
function previewLocationContext({ raw, core, replay, highlight, player, roundFacts }) {
  let location = null;
  let targetLocation = null;
  const members = Array.isArray(raw?.members) ? raw.members : [];
  for (const member of members) {
    const attackerPlace = cleanCallout(member?.before?.attacker?.place);
    const victimPlace = cleanCallout(member?.before?.victim?.place);
    if (attackerPlace) location = attackerPlace;
    if (victimPlace) targetLocation = victimPlace;
  }
  if (roundFacts) {
    const places = Array.isArray(roundFacts.places) ? roundFacts.places : [];
    const pairs = Array.isArray(roundFacts.killPlaces) ? roundFacts.killPlaces : [];
    const kills = Array.isArray(core?.kills) ? core.kills : [];
    const pid = String(player?.steamid || '');
    const span = clipSpan(replay, highlight);
    if (!location || !targetLocation) {
      for (let i = kills.length - 1; i >= 0; i--) {
        const kill = kills[i];
        if (Number(kill.round) !== Number(highlight?.round)) continue;
        if (span) {
          const tick = Number(kill.tick);
          if (Number.isFinite(tick) && (tick < span.start - 64 || tick > span.end + 64)) continue;
        }
        const pair = pairs[i];
        if (!Array.isArray(pair)) continue;
        if (pid && String(kill.attacker) !== pid) continue;
        const attacker = pair[0] >= 0 ? cleanCallout(places[pair[0]]) : null;
        const victim = pair[1] >= 0 ? cleanCallout(places[pair[1]]) : null;
        if (!location && attacker) location = attacker;
        if (!targetLocation && victim) targetLocation = victim;
        if (location || targetLocation) break;
      }
    }
    if (!location && player?.steamid) {
      const round = (Array.isArray(roundFacts.rounds) ? roundFacts.rounds : []).find(r => Number(r.num) === Number(highlight?.round));
      const seq = round?.pos?.[player.steamid];
      if (Array.isArray(seq) && seq.length) {
        const sample = Number(roundFacts.sample) || 64;
        const coreRound = (Array.isArray(core?.rounds) ? core.rounds : []).find(r => Number(r.num) === Number(highlight?.round));
        const origin = Number(coreRound?.freezeEndTick) || 0;
        const start = span ? span.start : origin;
        let idx = Math.max(0, Math.min(seq.length - 1, Math.floor((start - origin) / sample)));
        for (let j = idx; j < seq.length && !location; j++) {
          if (seq[j] >= 0) location = cleanCallout(places[seq[j]]);
        }
        for (let j = idx; j >= 0 && !location; j--) {
          if (seq[j] >= 0) location = cleanCallout(places[seq[j]]);
        }
      }
    }
  }
  return { location, targetLocation };
}

function registerPreviewIpc(ctx) {
  const {
    handle,
    fs,
    path,
    app,
    s,
    store,
    ClipTiming,
    ClipPreviewMap,
    buildRecordingJob,
    readCustomPresets,
    resolvePreset,
    matchDate,
    demoData,
    demoRounds,
    candidatePoolOf,
    replayPayload
  } = ctx;

  // Local animated clip-preview look-ahead. Read-only: builds the same recording job/anchor metadata
  // the recorder would send, plus the cached replay track, and never launches CS2/HLAE or recording.
  handle('preview:plan', async ({ item, preset, clipTiming } = {}) => {
    if (!item || typeof item !== 'object') throw new Error('A queued highlight is required.');
    const demoPath = typeof item.demoPath === 'string' && item.demoPath ? item.demoPath : item.demo?.path;
    if (typeof demoPath !== 'string' || !demoPath) throw new Error('This highlight has no demo file.');
    const { core: data, events } = await demoData(demoPath);
    const pool = await candidatePoolOf(demoPath, data);
    const candidateId = item.candidateId ?? item.highlight?.candidateId ?? item.highlight?.id;
    const raw = pool.find(c => c.id === candidateId);
    if (!raw) throw new Error('A queued highlight changed or is no longer available. Refresh Highlights and select it again.');
    const demoId = store.idOf(demoPath);
    const customPresets = readCustomPresets({ dir: app.getPath('userData') });
    const presetRef =
      preset !== undefined && preset !== null
        ? preset
        : item.preset !== undefined && item.preset !== null
          ? item.preset
          : item.presetId !== undefined && item.presetId !== null
            ? item.presetId
            : item.highlight?.preset !== undefined && item.highlight?.preset !== null
              ? item.highlight.preset
              : item.highlight?.presetId;
    const resolvedPreset = resolvePreset(presetRef, { customPresets });
    const { player, highlight, recordingMetadata } = buildRecordingJob({
      item: { ...item, demoPath },
      data,
      events,
      raw,
      clipTiming: ClipTiming.normalize(clipTiming ?? s().clipTiming),
      preset: resolvedPreset,
      demoId,
      demoDate: matchDate(demoPath, fs.statSync(demoPath)),
      customPresets,
      geometryDir: geometryDirFor({ userData: app.getPath('userData') })
    });
    const replay = await replayPayload(demoPath);
    const focus = previewFocusRegion(replay, highlight, player);
    const mapLoad = ClipPreviewMap.loadLocalMapBlockout({
      mapName: replay.map || data.map || '',
      mapsRoot: path.join(app.getPath('userData'), 'maps3d'),
      geometryRoot: geometryDirFor({ userData: app.getPath('userData') }),
      focus
    });
    let roundFacts = null;
    if (typeof demoRounds === 'function') {
      try {
        roundFacts = await demoRounds(demoPath);
      } catch {}
    }
    const previewContext = previewLocationContext({ raw, core: data, replay, highlight, player, roundFacts });
    const mapSource = {
      status: mapLoad.status,
      mapName: mapLoad.mapName ?? null,
      code: mapLoad.code ?? null,
      message: mapLoad.message || '',
      format: mapLoad.format ?? null,
      stats: mapLoad.stats || null
    };
    return {
      replay,
      highlight,
      player,
      recordingMetadata,
      preset: resolvedPreset,
      demoPath,
      mapSource,
      mapBlockout: mapLoad.ok ? mapLoad.blockout : null,
      previewContext
    };
  });
}

module.exports = { registerPreviewIpc, previewFocusRegion, previewLocationContext };
