// Correlation between a synthetic demo-derived GSI payload stream and a real captured GSI session.
// Both streams are reduced to round/game-timeline facts (no wall-clock alignment), then compared:
// map/mode, round numbering, winners, round_wins labels, team scores, loss-streak counters, bomb
// planted/exploded/defused, local player side/activity, round/map phase sets and match stats.
// Used by scripts/correlate-gsi.js and unit-tested without real demos/captures.
const fs = require('fs');
const path = require('path');

function normalizeSide(value) {
  const text = String(value == null ? '' : value)
    .trim()
    .toUpperCase();
  if (text === 'CT') return 'CT';
  if (text === 'T') return 'T';
  return null;
}

function roundWinSide(label) {
  const text = String(label == null ? '' : label)
    .trim()
    .toLowerCase();
  if (!text) return null;
  if (text.startsWith('ct') || text.includes('ct_win')) return 'CT';
  if (text.startsWith('t') || text.includes('t_win')) return 'T';
  return null;
}

function numOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
}

function rawOf(entry) {
  if (!entry || typeof entry !== 'object') return null;
  const raw = entry.raw !== undefined ? entry.raw : entry;
  if (typeof raw === 'string') {
    try {
      return JSON.parse(raw);
    } catch {
      return null;
    }
  }
  return raw && typeof raw === 'object' ? raw : null;
}

function readPayloadEntries(input) {
  const resolved = path.resolve(input);
  let file = resolved;
  if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) {
    file = path.join(resolved, 'payloads.ndjson');
  }
  const text = fs.readFileSync(file, 'utf8');
  const entries = [];
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    try {
      entries.push(JSON.parse(line));
    } catch (error) {
      throw new Error(`invalid JSON at ${file}:${i + 1}: ${error.message}`);
    }
  }
  return entries;
}

function summarizeStream(entries, options = {}) {
  const localSteamId = options.localSteamId ? String(options.localSteamId) : null;
  const rounds = new Map();
  const activities = {};
  const mapPhaseCounts = {};
  const roundPhaseCounts = {};
  let mapName = null;
  let mode = null;
  let finalRoundWins = {};

  const ensureRound = number => {
    let round = rounds.get(number);
    if (!round) {
      round = {
        number,
        observed: false,
        winner: null,
        winnerSource: null,
        scores: null,
        loss: null,
        bomb: { planted: false, defused: false, exploded: false },
        roundPhases: new Set(),
        mapPhases: new Set(),
        localSides: new Set(),
        activities: new Set(),
        localActivities: new Set(),
        statsAtRoundEnd: null,
        statsSource: null
      };
      rounds.set(number, round);
    }
    return round;
  };

  for (const entry of entries || []) {
    const raw = rawOf(entry);
    if (!raw) continue;
    const map = raw.map && typeof raw.map === 'object' ? raw.map : null;
    const round = raw.round && typeof raw.round === 'object' ? raw.round : null;
    const player = raw.player && typeof raw.player === 'object' ? raw.player : null;

    if (map) {
      if (typeof map.name === 'string' && map.name) mapName = map.name;
      if (typeof map.mode === 'string' && map.mode) mode = map.mode;
      if (typeof map.phase === 'string' && map.phase) {
        mapPhaseCounts[map.phase] = (mapPhaseCounts[map.phase] || 0) + 1;
      }
      if (map.round_wins && typeof map.round_wins === 'object' && !Array.isArray(map.round_wins)) {
        finalRoundWins = { ...map.round_wins };
      }
    }
    if (round && typeof round.phase === 'string' && round.phase) {
      roundPhaseCounts[round.phase] = (roundPhaseCounts[round.phase] || 0) + 1;
    }

    const mapRound = map ? numOrNull(map.round) : null;
    const mapPhase = map && typeof map.phase === 'string' ? map.phase : null;
    const roundPhase = round && typeof round.phase === 'string' ? round.phase : null;
    const bombRaw = round && typeof round.bomb === 'string' ? round.bomb : null;
    const winTeamRaw = round && round.win_team ? round.win_team : null;

    let roundNum = null;
    if (map && mapRound !== null && round) {
      if (mapPhase === 'warmup') roundNum = 0;
      else if (mapPhase === 'gameover') roundNum = mapRound;
      else if (roundPhase === 'over') roundNum = mapRound;
      else if (roundPhase === 'freezetime' || roundPhase === 'live') roundNum = mapRound + 1;
      else if (roundPhase) roundNum = mapRound + (roundPhase === 'over' ? 0 : 1);
    }

    if (roundNum !== null && roundNum >= 1) {
      const rr = ensureRound(roundNum);
      rr.observed = true;
      if (mapPhase) rr.mapPhases.add(mapPhase);
      if (roundPhase) rr.roundPhases.add(roundPhase);
      const completedPhase = roundPhase === 'over' || mapPhase === 'gameover';
      if (completedPhase) {
        const winner = normalizeSide(winTeamRaw);
        if (winner) {
          rr.winner = winner;
          rr.winnerSource = 'round_payload';
        }
        if (map) {
          const ctScore = numOrNull(map.team_ct?.score);
          const tScore = numOrNull(map.team_t?.score);
          if (ctScore !== null && tScore !== null) rr.scores = { CT: ctScore, T: tScore };
          const ctLoss = numOrNull(map.team_ct?.consecutive_round_losses);
          const tLoss = numOrNull(map.team_t?.consecutive_round_losses);
          if (ctLoss !== null && tLoss !== null) rr.loss = { CT: ctLoss, T: tLoss };
        }
      }
      if (bombRaw) {
        if (bombRaw === 'planted') rr.bomb.planted = true;
        else if (bombRaw === 'exploded') rr.bomb.exploded = true;
        else if (bombRaw === 'defused') rr.bomb.defused = true;
      }
      if (winTeamRaw && !rr.winner) {
        const winner = normalizeSide(winTeamRaw);
        if (winner) {
          rr.winner = winner;
          rr.winnerSource = 'round_payload';
        }
      }
      if (player) {
        const activity = typeof player.activity === 'string' && player.activity ? player.activity : null;
        if (activity) {
          if (!(mapPhase === 'gameover' && (activity === 'menu' || activity === 'textinput'))) {
            rr.activities.add(activity);
          }
          activities[activity] = (activities[activity] || 0) + 1;
        }
        const pSteam = player.steamid ? String(player.steamid) : '';
        const isLocal = !localSteamId || pSteam === localSteamId;
        if (isLocal) {
          // Synthetic fixtures are derived from match play and cannot model a post-gameover
          // return to menu/textinput; ignore those UI-only activities on gameover payloads.
          const comparableActivity = activity && !(mapPhase === 'gameover' && (activity === 'menu' || activity === 'textinput'));
          if (comparableActivity) rr.localActivities.add(activity);
          const side = normalizeSide(player.team);
          if (side) rr.localSides.add(side);
          if (player.match_stats && typeof player.match_stats === 'object') {
            const stats = {
              kills: numOrNull(player.match_stats.kills),
              deaths: numOrNull(player.match_stats.deaths),
              assists: numOrNull(player.match_stats.assists),
              mvps: numOrNull(player.match_stats.mvps),
              score: numOrNull(player.match_stats.score)
            };
            if (completedPhase) {
              if (!rr.statsAtRoundEnd || rr.statsSource === 'next_freezetime') {
                rr.statsAtRoundEnd = stats;
                rr.statsSource = 'round_end';
              }
            } else if (roundPhase === 'freezetime' && mapRound !== null && mapRound >= 1) {
              const prev = ensureRound(mapRound);
              if (!prev.statsAtRoundEnd) {
                prev.statsAtRoundEnd = stats;
                prev.statsSource = 'next_freezetime';
              }
            }
          }
        }
      }
    } else if (player && typeof player.activity === 'string' && player.activity) {
      activities[player.activity] = (activities[player.activity] || 0) + 1;
    }
  }

  const winKeys = Object.keys(finalRoundWins)
    .map(k => Number(k))
    .filter(n => Number.isInteger(n) && n > 0);
  const observedKeys = [...rounds.keys()].filter(n => n > 0);
  const roundCount = Math.max(0, ...winKeys, ...observedKeys);
  const outRounds = {};
  for (let n = 1; n <= roundCount; n++) {
    const rr = rounds.get(n) || ensureRound(n);
    const label = finalRoundWins[String(n)] != null ? String(finalRoundWins[String(n)]) : null;
    const winner = rr.winner || roundWinSide(label);
    outRounds[String(n)] = {
      number: n,
      observed: rr.observed,
      winner,
      winnerSource: rr.winner ? rr.winnerSource : label ? 'round_wins' : null,
      roundWinsLabel: label,
      scores: rr.scores,
      loss: rr.loss,
      bomb: { ...rr.bomb },
      roundPhases: [...rr.roundPhases].sort(),
      mapPhases: [...rr.mapPhases].sort(),
      localSides: [...rr.localSides].sort(),
      activities: [...rr.activities].sort(),
      localActivities: [...rr.localActivities].sort(),
      statsAtRoundEnd: rr.statsAtRoundEnd,
      statsSource: rr.statsSource
    };
  }
  return {
    payloadCount: entries.length,
    mapName,
    mode,
    mapPhases: Object.keys(mapPhaseCounts).sort(),
    mapPhaseCounts,
    roundPhases: Object.keys(roundPhaseCounts).sort(),
    roundPhaseCounts,
    activities,
    roundCount,
    rounds: outRounds,
    roundWins: { ...finalRoundWins }
  };
}

function sortedUnique(values) {
  return [...new Set(values)].sort();
}

function arraysEqual(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

function correlateStreamSummaries(syn, real, options = {}) {
  const checks = {};
  const makeCheck = (name, description) => {
    const check = { name, description, compared: 0, matched: 0, mismatched: 0, skipped: 0, mismatches: [] };
    checks[name] = check;
    return check;
  };
  const record = (check, ok, item) => {
    check.compared += 1;
    if (ok) check.matched += 1;
    else {
      check.mismatched += 1;
      if (check.mismatches.length < 100) check.mismatches.push(item);
    }
  };
  const maxRound = Math.max(syn.roundCount, real.roundCount);

  const mapCheck = makeCheck('map', 'map name matches');
  record(mapCheck, syn.mapName === real.mapName, { synthetic: syn.mapName, real: real.mapName });
  const modeCheck = makeCheck('mode', 'game mode matches');
  record(modeCheck, syn.mode === real.mode, { synthetic: syn.mode, real: real.mode });
  const roundCountCheck = makeCheck('round_count', 'number of rounds matches');
  record(roundCountCheck, syn.roundCount === real.roundCount, { synthetic: syn.roundCount, real: real.roundCount });

  const winnersCheck = makeCheck('round_winners', 'per-round winner side matches');
  const labelsCheck = makeCheck('round_wins_labels', 'per-round round_wins reason label matches');
  const scoresCheck = makeCheck('team_scores_by_round', 'post-round CT/T scores match');
  const lossCheck = makeCheck('team_loss_streaks_by_round', 'post-round consecutive_round_losses CT/T match');
  const plantedCheck = makeCheck('bomb_planted', 'rounds with bomb planted match');
  const explodedCheck = makeCheck('bomb_exploded', 'rounds with bomb exploded match');
  const defusedCheck = makeCheck('bomb_defused', 'rounds with bomb defused match');
  const sideCheck = makeCheck('player_side_by_round', 'local player side per round matches');
  const activityCheck = makeCheck('player_activity_by_round', 'player activity set per round matches');
  const roundPhaseCheck = makeCheck('round_phase_sets_by_round', 'round.phase values observed per round match');
  const mapPhaseCheck = makeCheck('map_phase_sets_by_round', 'map.phase values observed per round match');
  const statsCheck = makeCheck('player_match_stats_by_round', 'local player match_stats at round end match');

  for (let n = 1; n <= maxRound; n++) {
    const s = syn.rounds[String(n)];
    const r = real.rounds[String(n)];
    if (!s || !r) {
      for (const c of [
        winnersCheck,
        labelsCheck,
        scoresCheck,
        lossCheck,
        plantedCheck,
        explodedCheck,
        defusedCheck,
        sideCheck,
        activityCheck,
        statsCheck
      ]) {
        c.skipped += 1;
      }
      continue;
    }
    if (s.winner && r.winner) {
      record(winnersCheck, s.winner === r.winner, { round: n, synthetic: s.winner, real: r.winner });
    } else winnersCheck.skipped += 1;

    const sLabel = s.roundWinsLabel;
    const rLabel = r.roundWinsLabel;
    if (sLabel || rLabel) {
      record(labelsCheck, sLabel === rLabel, { round: n, synthetic: sLabel, real: rLabel });
    } else labelsCheck.skipped += 1;

    if (s.scores && r.scores) {
      const ok = s.scores.CT === r.scores.CT && s.scores.T === r.scores.T;
      record(scoresCheck, ok, { round: n, synthetic: s.scores, real: r.scores });
    } else scoresCheck.skipped += 1;

    if (s.loss && r.loss) {
      const ok = s.loss.CT === r.loss.CT && s.loss.T === r.loss.T;
      record(lossCheck, ok, { round: n, synthetic: s.loss, real: r.loss });
    } else lossCheck.skipped += 1;

    record(plantedCheck, s.bomb.planted === r.bomb.planted, { round: n, synthetic: s.bomb.planted, real: r.bomb.planted });
    record(explodedCheck, s.bomb.exploded === r.bomb.exploded, { round: n, synthetic: s.bomb.exploded, real: r.bomb.exploded });
    record(defusedCheck, s.bomb.defused === r.bomb.defused, { round: n, synthetic: s.bomb.defused, real: r.bomb.defused });

    if (s.localSides.length && r.localSides.length) {
      const ok = s.localSides.length === 1 && r.localSides.length === 1 && s.localSides[0] === r.localSides[0];
      record(sideCheck, ok, { round: n, synthetic: s.localSides, real: r.localSides });
    } else sideCheck.skipped += 1;

    if (s.activities.length && r.activities.length) {
      record(activityCheck, arraysEqual(s.activities, r.activities), { round: n, synthetic: s.activities, real: r.activities });
    } else activityCheck.skipped += 1;

    if (s.roundPhases.length && r.roundPhases.length) {
      record(roundPhaseCheck, arraysEqual(s.roundPhases, r.roundPhases), { round: n, synthetic: s.roundPhases, real: r.roundPhases });
    } else roundPhaseCheck.skipped += 1;

    if (s.mapPhases.length && r.mapPhases.length) {
      record(mapPhaseCheck, arraysEqual(s.mapPhases, r.mapPhases), { round: n, synthetic: s.mapPhases, real: r.mapPhases });
    } else mapPhaseCheck.skipped += 1;

    if (s.statsAtRoundEnd && r.statsAtRoundEnd) {
      const fields = ['kills', 'deaths', 'assists', 'mvps', 'score'];
      const diffs = {};
      for (const field of fields) {
        if (s.statsAtRoundEnd[field] !== r.statsAtRoundEnd[field]) {
          diffs[field] = { synthetic: s.statsAtRoundEnd[field], real: r.statsAtRoundEnd[field] };
        }
      }
      record(statsCheck, Object.keys(diffs).length === 0, {
        round: n,
        synthetic: s.statsAtRoundEnd,
        real: r.statsAtRoundEnd,
        diffs,
        realSource: r.statsSource
      });
    } else statsCheck.skipped += 1;
  }

  const checkList = Object.values(checks);
  const totals = checkList.reduce(
    (acc, c) => ({
      compared: acc.compared + c.compared,
      matched: acc.matched + c.matched,
      mismatched: acc.mismatched + c.mismatched,
      skipped: acc.skipped + c.skipped
    }),
    { compared: 0, matched: 0, mismatched: 0, skipped: 0 }
  );

  const limitations = [
    'Alignment is by round/game timeline and map.round/round.phase semantics; synthetic timestamps come from demo ticks on a fixed synthetic epoch, not live wall-clock time.',
    'Synthetic payload cadence is configurable and typically lower than the real capture; repeated/heartbeat live snapshots are not reproduced, but all round/phase/bomb/score/player transitions are preserved.',
    'Synthetic streams always emit the selected local player block and full snapshots with a synthesized previously/added diff; live captured streams can switch to spectated teammates, use sparse delta payloads, and include menu/chat/UI activity.',
    'Fields unavailable from demos (menu/textinput activity, exact flashed/smoked/burning, ammo counts, skins/paintkit, positions/forward, live spectating target, chat) are absent or placeholder-defaulted in synthetic output.',
    'The captured real session includes pre-match menu and warmup payloads and post-gameover menu payloads; synthetic fixtures cover match play from round 1 through the gameover payload.',
    'The final round mirrors the captured CS2 gameover quirk (map.phase=gameover with round.phase=freezetime and win_team set, instead of a normal round.phase=over payload).'
  ];

  return {
    schema: 'synthetic-gsi-correlation-v1',
    alignment: {
      method: 'round/game timeline (map.round completed-round semantics + round.phase + round_wins)',
      wallClockAligned: false
    },
    summary: {
      checks: checks,
      totals
    },
    rounds: {
      synthetic: syn.roundCount,
      real: real.roundCount
    },
    findings: {
      synthetic: {
        map: syn.mapName,
        mode: syn.mode,
        payloadCount: syn.payloadCount,
        roundCount: syn.roundCount,
        mapPhases: syn.mapPhases,
        roundPhases: syn.roundPhases,
        activities: syn.activities
      },
      real: {
        map: real.mapName,
        mode: real.mode,
        payloadCount: real.payloadCount,
        roundCount: real.roundCount,
        mapPhases: real.mapPhases,
        roundPhases: real.roundPhases,
        activities: real.activities
      }
    },
    limitations,
    options: options.note ? { note: options.note } : undefined
  };
}

function summarizeCadence(entries) {
  const times = (entries || [])
    .map(entry => numOrNull(entry?.receivedAtMs))
    .filter(t => t !== null)
    .sort((a, b) => a - b);
  const count = times.length;
  if (!count) return { messages: 0, durationMs: null, intervalMedianMs: null, intervalMeanMs: null };
  const intervals = [];
  for (let i = 1; i < count; i++) intervals.push(times[i] - times[i - 1]);
  intervals.sort((a, b) => a - b);
  const durationMs = times[count - 1] - times[0];
  const median = intervals.length ? intervals[Math.floor(intervals.length / 2)] : null;
  const mean = intervals.length ? Math.round(intervals.reduce((a, b) => a + b, 0) / intervals.length) : null;
  return {
    messages: (entries || []).length,
    firstReceivedAtMs: times[0],
    lastReceivedAtMs: times[count - 1],
    durationMs,
    durationSec: durationMs / 1000,
    intervalMedianMs: median,
    intervalMeanMs: mean
  };
}

function correlateGsiStreams(syntheticEntries, realEntries, options = {}) {
  const localSteamId = options.localSteamId || null;
  const syn = summarizeStream(syntheticEntries, { localSteamId });
  const real = summarizeStream(realEntries, { localSteamId });
  const report = correlateStreamSummaries(syn, real, options);
  const synCadence = summarizeCadence(syntheticEntries);
  const realCadence = summarizeCadence(realEntries);
  report.cadence = {
    synthetic: synCadence,
    real: realCadence,
    payloadRatio: realCadence.messages ? Math.round((synCadence.messages / realCadence.messages) * 1000) / 1000 : null,
    note: 'Synthetic fixtures sample at a configurable cadence plus transition/local-event payloads; real GSI includes repeated/heartbeat snapshots.'
  };
  return report;
}

function correlateGsiFiles({ synthetic, real, localSteamId, note } = {}) {
  const syntheticEntries = readPayloadEntries(synthetic);
  const realEntries = readPayloadEntries(real);
  const report = correlateGsiStreams(syntheticEntries, realEntries, { localSteamId, note });
  const synthMeta = readJsonIfExists(path.join(path.dirname(resolvePayloadFile(synthetic)), 'meta.json'));
  const realMeta = readJsonIfExists(path.join(path.dirname(resolvePayloadFile(real)), 'meta.json'));
  if (synthMeta)
    report.findings.synthetic.meta = {
      sessionId: synthMeta.sessionId,
      mapName: synthMeta.mapName,
      mode: synthMeta.mode,
      localSteamId: synthMeta.localSteamId
    };
  if (realMeta)
    report.findings.real.meta = {
      sessionId: realMeta.sessionId,
      mapName: realMeta.mapName,
      mode: realMeta.mode,
      localSteamId: realMeta.localSteamId
    };
  report.inputs = {
    synthetic: path.resolve(synthetic),
    real: path.resolve(real),
    localSteamId: localSteamId || realMeta?.localSteamId || synthMeta?.localSteamId || null
  };
  return report;
}

function resolvePayloadFile(input) {
  const resolved = path.resolve(input);
  try {
    if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) return path.join(resolved, 'payloads.ndjson');
  } catch {}
  return resolved;
}

function readJsonIfExists(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch {
    return null;
  }
}

function formatCorrelationSummary(report) {
  const lines = [];
  lines.push(`GSI correlation: synthetic ${report.inputs?.synthetic || '?'} vs real ${report.inputs?.real || '?'}`);
  lines.push(
    `  map=${report.findings.synthetic.map} vs ${report.findings.real.map}; ` +
      `mode=${report.findings.synthetic.mode} vs ${report.findings.real.mode}; ` +
      `rounds=${report.rounds.synthetic} vs ${report.rounds.real}`
  );
  if (report.cadence) {
    const c = report.cadence;
    lines.push(
      `  payloads: synthetic ${c.synthetic.messages} / real ${c.real.messages} (ratio ${c.payloadRatio}); ` +
        `median interval ${c.synthetic.intervalMedianMs ?? '?'}ms vs ${c.real.intervalMedianMs ?? '?'}ms`
    );
  }
  for (const check of Object.values(report.summary.checks)) {
    const status = check.mismatched ? 'MISMATCH' : 'PASS';
    lines.push(`  ${status} ${check.name}: ${check.matched}/${check.compared}` + (check.skipped ? ` (${check.skipped} skipped)` : ''));
    if (check.mismatched) {
      for (const item of check.mismatches.slice(0, 5))
        lines.push(`      round ${item.round}: synthetic=${JSON.stringify(item.synthetic)} real=${JSON.stringify(item.real)}`);
      if (check.mismatched > 5) lines.push(`      ... ${check.mismatched - 5} more mismatch(es)`);
    }
  }
  lines.push(
    `  total: ${report.summary.totals.matched}/${report.summary.totals.compared} matched, ` +
      `${report.summary.totals.mismatched} mismatch(es), ${report.summary.totals.skipped} skipped`
  );
  return lines.join('\n');
}

module.exports = {
  roundWinSide,
  readPayloadEntries,
  summarizeStream,
  correlateStreamSummaries,
  summarizeCadence,
  correlateGsiStreams,
  correlateGsiFiles,
  formatCorrelationSummary,
  sortedUnique
};
