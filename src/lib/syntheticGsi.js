// Reconstruct a synthetic, single-player live-GSI payload stream from a real CS2 GOTV demo via the
// canonical parserAdapter seam. Output mirrors the observed Competitive live schema (provider / map /
// round / player + previously/added diffs) but is clearly labelled synthetic and keeps field
// provenance/limitations in synthetic.json + meta.json. Used by scripts/generate-gsi-corpus.js.
//
// What is reconstructed from demo facts:
//  - map/mode/map phase/round numbering/round phase; team scores, round wins/reasons, CS2-GSI loss
//    streak counters (empirical formula matching captured CS2 GSI), bomb planted/exploded/defused;
//  - local player's side/state/money/equipment/weapons/match stats (kills/deaths/assists computed
//    from player_death, mvps + score from demo tick fields, health/armor/loadout from sampled ticks).
// What is intentionally absent/placeholder (live-only or not in demos): menu/warmup activity,
// spectated/followed player switching, chat/textinput, flashed/smoked/burning, health_c4_preview,
// ammo counts, skins/paintkit (default placeholder), positions/forward, true wall-clock timing and
// CS2's exact sparse delta emission. Full snapshots are emitted with a synthesized previous/added diff.
const fs = require('fs');
const path = require('path');
const defaultParser = require('./parserAdapter');

const SYNTHETIC_MARKER = 'synthetic-demo-gsi-v1';
const DEFAULT_BASE_TIME_MS = Date.UTC(2026, 0, 1);
const DEFAULT_SAMPLE_SECONDS = 2;
const DEFAULT_TICKRATE = 64;
const PREFERRED_LOCAL_STEAM_ID = '76561199876027514';
const RULESET_VERSION = 'cs2-2025.12';
const ENGINE_VERSION = '0.1.0';

const EVENT_NAMES = [
  'begin_new_match',
  'round_start',
  'round_freeze_end',
  'round_end',
  'round_officially_ended',
  'bomb_beginplant',
  'bomb_planted',
  'bomb_defused',
  'bomb_exploded',
  'bomb_begindefuse',
  'bomb_abortdefuse',
  'bomb_dropped',
  'bomb_pickup',
  'player_death',
  'player_hurt',
  'player_team'
];

const TICK_PROPS = [
  'team_num',
  'health',
  'is_alive',
  'balance',
  'current_equip_value',
  'armor_value',
  'has_helmet',
  'has_defuser',
  'inventory',
  'active_weapon_name',
  'user_id',
  'mvps',
  'score'
];

const WEAPON_DISPLAY = {
  'glock-18': ['weapon_glock', 'Pistol'],
  glock: ['weapon_glock', 'Pistol'],
  'usp-s': ['weapon_usp_silencer', 'Pistol'],
  p2000: ['weapon_hkp2000', 'Pistol'],
  'dual berettas': ['weapon_elite', 'Pistol'],
  p250: ['weapon_p250', 'Pistol'],
  'tec-9': ['weapon_tec9', 'Pistol'],
  'five-seven': ['weapon_fiveseven', 'Pistol'],
  'cz75-auto': ['weapon_cz75a', 'Pistol'],
  'desert eagle': ['weapon_deagle', 'Pistol'],
  'r8 revolver': ['weapon_revolver', 'Pistol'],
  mp9: ['weapon_mp9', 'Submachine Gun'],
  'mac-10': ['weapon_mac10', 'Submachine Gun'],
  mp7: ['weapon_mp7', 'Submachine Gun'],
  'mp5-sd': ['weapon_mp5sd', 'Submachine Gun'],
  'ump-45': ['weapon_ump45', 'Submachine Gun'],
  p90: ['weapon_p90', 'Submachine Gun'],
  'pp-bizon': ['weapon_bizon', 'Submachine Gun'],
  'galil ar': ['weapon_galilar', 'Rifle'],
  galil: ['weapon_galilar', 'Rifle'],
  famas: ['weapon_famas', 'Rifle'],
  'ak-47': ['weapon_ak47', 'Rifle'],
  m4a4: ['weapon_m4a1', 'Rifle'],
  'm4a1-s': ['weapon_m4a1_silencer', 'Rifle'],
  aug: ['weapon_aug', 'Rifle'],
  'sg 553': ['weapon_sg556', 'Rifle'],
  awp: ['weapon_awp', 'SniperRifle'],
  'ssg 08': ['weapon_ssg08', 'SniperRifle'],
  g3sg1: ['weapon_g3sg1', 'SniperRifle'],
  'scar-20': ['weapon_scar20', 'SniperRifle'],
  nova: ['weapon_nova', 'Shotgun'],
  xm1014: ['weapon_xm1014', 'Shotgun'],
  'mag-7': ['weapon_mag7', 'Shotgun'],
  'sawed-off': ['weapon_sawedoff', 'Shotgun'],
  m249: ['weapon_m249', 'Machine Gun'],
  negev: ['weapon_negev', 'Machine Gun'],
  'high explosive grenade': ['weapon_hegrenade', 'Grenade'],
  he: ['weapon_hegrenade', 'Grenade'],
  flashbang: ['weapon_flashbang', 'Grenade'],
  'smoke grenade': ['weapon_smokegrenade', 'Grenade'],
  molotov: ['weapon_molotov', 'Grenade'],
  'incendiary grenade': ['weapon_incgrenade', 'Grenade'],
  incendiary: ['weapon_incgrenade', 'Grenade'],
  'decoy grenade': ['weapon_decoy', 'Grenade'],
  'zeus x27': ['weapon_taser', 'StackableItem'],
  zeus: ['weapon_taser', 'StackableItem'],
  'c4 explosive': ['weapon_c4', 'C4']
};

const KNIFE_RE =
  /(knife|bayonet|karambit|talon|ursus|falchion|kukri|butterfly|huntsman|bowie|flip|gut|m9|skeleton|stiletto|navaja|nomad|paracord|survival|classic|shadow daggers|daggers)/i;

function normalizeName(value) {
  return String(value == null ? '' : value)
    .trim()
    .toLowerCase()
    .replace(/\s+/g, ' ');
}

function normalizeSide(value) {
  const text = String(value == null ? '' : value)
    .trim()
    .toUpperCase();
  if (text === 'CT') return 'CT';
  if (text === 'T') return 'T';
  return null;
}

function numOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
}

function roundOrZero(value) {
  const n = numOrNull(value);
  return n === null ? 0 : Math.round(n);
}

function isHalfStartRound(round) {
  return round === 1 || round === 13 || (round >= 25 && (round - 25) % 3 === 0);
}

function roundWinLabel(winner, reason) {
  const side = normalizeSide(winner);
  const why = normalizeName(reason);
  if (side === 'CT') {
    if (why.includes('defuse')) return 'ct_win_defuse';
    if (why.includes('time') || why.includes('saved')) return 'ct_win_time';
    return 'ct_win_elimination';
  }
  if (side === 'T') {
    if (why.includes('bomb') || why.includes('explode')) return 't_win_bomb';
    if (why.includes('time')) return 't_win_time';
    return 't_win_elimination';
  }
  return null;
}

function weaponEntryForDisplay(display, side) {
  const key = normalizeName(display);
  if (!key) return null;
  if (KNIFE_RE.test(key)) {
    return { name: side === 'T' ? 'weapon_knife_t' : 'weapon_knife', type: 'Knife', rank: 0 };
  }
  const known = WEAPON_DISPLAY[key];
  if (known) {
    const [name, type] = known;
    const rank = type === 'Pistol' ? 1 : type === 'Grenade' ? 3 : type === 'C4' ? 2.5 : 2;
    return { name, type, rank };
  }
  // Keep an honest fallback for an unmapped display name instead of dropping the item.
  const slug = key.replace(/[^a-z0-9]+/g, '_').replace(/^_+|_+$/g, '');
  return { name: `weapon_${slug || 'unknown'}`, type: null, rank: 4 };
}

function inventoryToWeapons(inventory, activeWeaponName, side) {
  const list = Array.isArray(inventory) ? inventory : [];
  const activeKey = normalizeName(activeWeaponName);
  const entries = [];
  for (let i = 0; i < list.length; i++) {
    const display = String(list[i] ?? '').trim();
    if (!display) continue;
    const weapon = weaponEntryForDisplay(display, side);
    if (!weapon) continue;
    entries.push({ display, key: normalizeName(display), order: i, ...weapon });
  }
  entries.sort((a, b) => a.rank - b.rank || a.order - b.order);
  let activeAssigned = false;
  const seenNames = new Set();
  let slotIndex = 0;
  const weapons = {};
  for (let i = 0; i < entries.length; i++) {
    const item = entries[i];
    // Real CS2 GSI exposes one weapon entry per weapon identity, coalescing stacked grenades
    // (for example two flashbangs) instead of repeating the same weapon_* type in multiple slots.
    if (seenNames.has(item.name)) continue;
    seenNames.add(item.name);
    let state = 'holstered';
    if (activeKey && !activeAssigned && item.key === activeKey) {
      state = 'active';
      activeAssigned = true;
    }
    const slot = {
      name: item.name,
      paintkit: 'default',
      state
    };
    if (item.type) slot.type = item.type;
    weapons[`weapon_${slotIndex++}`] = slot;
  }
  return weapons;
}

function pickLocalPlayer(playerInfo, preferredSteamId) {
  const roster = Array.isArray(playerInfo) ? playerInfo.filter(p => p && p.steamid) : [];
  if (!roster.length) throw new Error('demo parser returned no players');
  const byId = new Map(roster.map(p => [String(p.steamid), p]));
  if (preferredSteamId) {
    const found = byId.get(String(preferredSteamId));
    if (!found) throw new Error(`requested local player ${preferredSteamId} is not in the demo roster`);
    return found;
  }
  if (byId.has(PREFERRED_LOCAL_STEAM_ID)) return byId.get(PREFERRED_LOCAL_STEAM_ID);
  const sorted = [...roster].sort((a, b) => String(a.steamid).localeCompare(String(b.steamid)));
  return sorted[0];
}

function buildRoundHistory(rounds) {
  let scores = { CT: 0, T: 0 };
  let loss = { CT: 1, T: 1 };
  let previousWinner = null;
  const winsBefore = {};
  const winsThrough = {};
  let winsAccum = {};
  const history = [];
  for (const round of rounds) {
    if (isHalfStartRound(round.number)) {
      // Teams swap sides at half/OT boundaries: CS2 GSI team_ct/team_t scores follow the current
      // side, so the side-attached scores swap with the sides; loss counters reset to 1/1.
      if (round.number > 1) scores = { CT: scores.T, T: scores.CT };
      loss = { CT: 1, T: 1 };
      previousWinner = null;
    }
    const preScores = { ...scores };
    const preLoss = { ...loss };
    const before = { ...winsAccum };
    winsBefore[round.number] = before;
    const winner = normalizeSide(round.winner);
    if (winner === 'CT' || winner === 'T') {
      const loser = winner === 'CT' ? 'T' : 'CT';
      scores[winner] += 1;
      // Empirically observed CS2 GSI `consecutive_round_losses` transitions on both archived real
      // streams: the losing side increments without a cap; the winning side drops by 2 (clamped to
      // 0..3) on the first win after a loss, and by 1 per additional consecutive win.
      const decrement = previousWinner === winner ? 1 : 2;
      loss[winner] = previousWinner === winner ? Math.max(0, loss[winner] - decrement) : Math.min(3, Math.max(0, loss[winner] - decrement));
      loss[loser] += 1;
      previousWinner = winner;
    }
    const postScores = { ...scores };
    const postLoss = { ...loss };
    if (round.roundWin) winsAccum = { ...winsAccum, [String(round.number)]: round.roundWin };
    const through = { ...winsAccum };
    winsThrough[round.number] = through;
    history.push({
      ...round,
      preScores,
      postScores,
      preLoss,
      postLoss,
      winsBefore: before,
      winsThrough: through
    });
  }
  return history;
}

function extractDemoFacts(demoPath, options = {}) {
  const parser = options.parser || defaultParser;
  const tickrate = options.tickrate || DEFAULT_TICKRATE;
  const sampleSeconds = options.sampleSeconds || DEFAULT_SAMPLE_SECONDS;
  const header = parser.parseHeader(demoPath);
  if (!header || !header.map) throw new Error('parser header has no map name');
  let playerInfo = parser.parsePlayerInfo(demoPath) || [];
  const events = parser.parseEvents(demoPath, EVENT_NAMES, [], ['is_warmup_period']) || [];
  const warnings = [];

  const beginTicks = events.filter(e => e.event_name === 'begin_new_match' && !e.is_warmup_period).map(e => numOrNull(e.tick));
  const matchStart = beginTicks.some(t => t !== null) ? Math.max(0, ...beginTicks.filter(t => t !== null)) : 0;
  const live = events
    .filter(e => e && !e.is_warmup_period && numOrNull(e.tick) !== null && e.tick >= matchStart)
    .map(e => ({ ...e, tick: numOrNull(e.tick) }))
    .sort((a, b) => a.tick - b.tick);

  // Some downloaded demo parts omit the player-info table but still contain full player_death
  // events. Recover a deterministic roster from those events instead of failing the whole part.
  if (!playerInfo.length) {
    const roster = new Map();
    for (const event of live) {
      if (event.event_name !== 'player_death') continue;
      for (const [id, name] of [
        [event.attacker_steamid, event.attacker_name],
        [event.user_steamid, event.user_name],
        [event.assister_steamid, event.assister_name]
      ]) {
        if (id) roster.set(String(id), name || roster.get(String(id)) || String(id));
      }
    }
    playerInfo = [...roster].map(([steamid, name]) => ({ steamid, name, team_number: null }));
    if (playerInfo.length) warnings.push('player-info table missing; roster reconstructed from player_death events');
  }

  const localPlayer = pickLocalPlayer(playerInfo, options.localSteamId || null);
  const localSteamId = String(localPlayer.steamid);

  const starts = live.filter(e => e.event_name === 'round_start');
  const freezeEnds = live.filter(e => e.event_name === 'round_freeze_end');
  const ends = live.filter(e => e.event_name === 'round_end');
  const startTicks = starts.map(e => e.tick);
  const firstFreeze = freezeEnds.length ? freezeEnds[0].tick : Infinity;
  if (!startTicks.length || startTicks[0] > firstFreeze) {
    startTicks.unshift(matchStart);
    starts.unshift({ tick: matchStart, round: null });
  }

  const rounds = [];
  const missingRounds = [];
  for (let i = 0; i < startTicks.length; i++) {
    const startEvent = starts[i];
    const startTick = startEvent.tick;
    const startRound = numOrNull(startEvent.round);
    const nextStartTick = i + 1 < startTicks.length ? startTicks[i + 1] : null;
    const limit = nextStartTick === null ? Infinity : nextStartTick;
    const freeze = freezeEnds.find(e => e.tick >= startTick && e.tick < limit);
    const end = ends.find(
      e =>
        e.tick > startTick &&
        e.tick < limit &&
        normalizeSide(e.winner) &&
        (startRound === null ||
          numOrNull(e.round) === startRound ||
          numOrNull(e.round) === startRound + 1 ||
          numOrNull(e.round) === startRound + 2)
    );
    if (!end) {
      const label = startRound === null ? `at tick ${startTick}` : String(startRound);
      missingRounds.push(label);
      warnings.push(`round ${label} has no matching round_end event; skipped`);
      continue;
    }
    const inRound = e => e.tick >= startTick && e.tick < limit;
    const planted = live.find(e => e.event_name === 'bomb_planted' && inRound(e));
    const defused = live.find(e => e.event_name === 'bomb_defused' && inRound(e));
    const exploded = live.find(e => e.event_name === 'bomb_exploded' && inRound(e));
    const winner = normalizeSide(end.winner);
    if (!winner) warnings.push(`round ${end.round} round_end has no recognized winner (${end.winner})`);
    const demoRound = numOrNull(end.round);
    rounds.push({
      number: demoRound ?? rounds.length + 1,
      demoRound,
      startTick,
      freezeEndTick: freeze ? freeze.tick : startTick,
      endTick: end.tick,
      nextStartTick,
      winner,
      reason: end.reason ? String(end.reason) : null,
      roundWin: roundWinLabel(winner, end.reason),
      plantedTick: planted ? planted.tick : null,
      defusedTick: defused ? defused.tick : null,
      explodedTick: exploded ? exploded.tick : null
    });
  }
  if (!rounds.length) throw new Error('no complete rounds found in demo events');
  const firstDemoRound = rounds.find(round => round.demoRound !== null)?.demoRound ?? null;
  const partialFragment = missingRounds.length > 0 || (firstDemoRound !== null && firstDemoRound > 1);

  const localEvents = [];
  for (const e of live) {
    if (e.event_name === 'player_death') {
      const attacker = e.attacker_steamid ? String(e.attacker_steamid) : '';
      const victim = e.user_steamid ? String(e.user_steamid) : '';
      const assister = e.assister_steamid ? String(e.assister_steamid) : '';
      if (attacker === localSteamId && victim !== localSteamId) {
        localEvents.push({ tick: e.tick, kind: 'kill', headshot: !!e.headshot });
      }
      if (victim === localSteamId) localEvents.push({ tick: e.tick, kind: 'death' });
      if (assister === localSteamId && attacker !== localSteamId && victim !== localSteamId) {
        localEvents.push({ tick: e.tick, kind: 'assist' });
      }
    }
  }
  localEvents.sort((a, b) => a.tick - b.tick);
  const localEventTicks = [...new Set(localEvents.map(e => e.tick))];
  const localHurtTicks = live.filter(e => e.event_name === 'player_hurt' && String(e.user_steamid || '') === localSteamId).map(e => e.tick);
  const extraLocalTicks = [...new Set([...localEventTicks, ...localHurtTicks])].sort((a, b) => a - b);

  const history = buildRoundHistory(rounds);
  const rosterName = localPlayer.name || localSteamId;
  return {
    demoPath: path.resolve(demoPath),
    sourceDemo: path.basename(demoPath),
    header,
    players: playerInfo,
    localPlayer: { steamid: localSteamId, name: rosterName, finalTeamNumber: numOrNull(localPlayer.team_number) },
    matchStart,
    rounds: history,
    partialFragment,
    firstDemoRound,
    missingRounds,
    localEvents,
    extraLocalTicks,
    eventCounts: Object.fromEntries(
      [...new Set(events.map(e => e.event_name))].sort().map(n => [n, events.filter(e => e.event_name === n).length])
    ),
    options: { tickrate, sampleSeconds },
    warnings
  };
}

function bombStateAt(tick, round) {
  if (round.explodedTick !== null && tick >= round.explodedTick) return 'exploded';
  if (round.defusedTick !== null && tick >= round.defusedTick) return 'defused';
  if (round.plantedTick !== null && tick >= round.plantedTick) return 'planted';
  return null;
}

function overBombState(round) {
  // The round-end/gameover payload describes the moment at round_end, so late bomb events after
  // endTick (e.g. a post-elimination detonation) must not be reported as the round-end bomb state.
  if (round.endTick !== null && round.endTick !== undefined) {
    const state = bombStateAt(round.endTick, round);
    if (state) return state;
  }
  const reason = normalizeName(round.reason);
  if (reason.includes('explode') || reason.includes('bomb_exploded')) return 'exploded';
  if (reason.includes('defuse')) return 'defused';
  return null;
}

function buildMoments(facts, options = {}) {
  const tickrate = options.tickrate || facts.options?.tickrate || DEFAULT_TICKRATE;
  const sampleSeconds = options.sampleSeconds || facts.options?.sampleSeconds || DEFAULT_SAMPLE_SECONDS;
  const intervalTicks = Math.max(1, Math.round(sampleSeconds * tickrate));
  const momentsByTick = new Map();
  const priorityOf = kind => (kind === 'gameover' ? 4 : kind === 'over' ? 3 : kind === 'live' ? 2 : 1);

  const addMoment = moment => {
    const existing = momentsByTick.get(moment.tick);
    if (!existing || priorityOf(moment.kind) > priorityOf(existing.kind)) {
      momentsByTick.set(moment.tick, moment);
    }
  };

  const extraTicks = facts.extraLocalTicks || [];
  const addExtraInRange = (from, to, makeMoment) => {
    for (const tick of extraTicks) {
      if (tick >= from && tick < to) addMoment(makeMoment(tick));
    }
  };

  const lastRoundNumber = facts.rounds[facts.rounds.length - 1]?.number ?? 0;
  for (const round of facts.rounds) {
    const isLast = round.number === lastRoundNumber;
    const halfEnd = isHalfStartRound(round.number + 1);
    const playMapRound = round.number - 1;
    const freezeMoment = tick => ({
      tick,
      kind: 'freezetime',
      round,
      mapRound: playMapRound,
      mapPhase: 'live',
      roundPhase: 'freezetime',
      winner: null,
      scores: round.preScores,
      loss: round.preLoss,
      wins: round.winsBefore,
      bomb: null
    });
    const liveMoment = tick => ({
      tick,
      kind: 'live',
      round,
      mapRound: playMapRound,
      mapPhase: 'live',
      roundPhase: 'live',
      winner: null,
      scores: round.preScores,
      loss: round.preLoss,
      wins: round.winsBefore,
      bomb: bombStateAt(tick, round)
    });
    const overMoment = tick => ({
      tick,
      kind: 'over',
      round,
      mapRound: round.number,
      mapPhase: halfEnd ? 'intermission' : 'live',
      roundPhase: 'over',
      winner: round.winner,
      scores: round.postScores,
      loss: round.postLoss,
      wins: round.winsThrough,
      bomb: overBombState(round)
    });
    const gameoverMoment = tick => ({
      tick,
      kind: 'gameover',
      round,
      mapRound: round.number,
      mapPhase: 'gameover',
      roundPhase: 'freezetime',
      winner: round.winner,
      scores: round.postScores,
      loss: round.postLoss,
      wins: round.winsThrough,
      bomb: overBombState(round)
    });

    const freezeEnd = Math.max(round.freezeEndTick, round.startTick);
    if (freezeEnd > round.startTick) {
      for (let t = round.startTick; t < freezeEnd; t += intervalTicks) addMoment(freezeMoment(t));
      addExtraInRange(round.startTick, freezeEnd, freezeMoment);
    }
    const liveStart = freezeEnd;
    for (let t = liveStart; t < round.endTick; t += intervalTicks) addMoment(liveMoment(t));
    if (round.plantedTick !== null && round.plantedTick >= liveStart && round.plantedTick < round.endTick) {
      addMoment(liveMoment(round.plantedTick));
    }
    if (round.defusedTick !== null && round.defusedTick >= liveStart && round.defusedTick < round.endTick) {
      addMoment(liveMoment(round.defusedTick));
    }
    if (round.explodedTick !== null && round.explodedTick >= liveStart && round.explodedTick < round.endTick) {
      addMoment(liveMoment(round.explodedTick));
    }
    addExtraInRange(liveStart, round.endTick, liveMoment);

    if (isLast) {
      addMoment(gameoverMoment(round.endTick));
      const after = round.endTick + intervalTicks;
      for (const tick of extraTicks) {
        if (tick > round.endTick && tick < after * 4) addMoment(gameoverMoment(tick));
      }
    } else {
      const overEnd = round.nextStartTick ?? round.endTick + intervalTicks;
      for (let t = round.endTick; t < overEnd; t += intervalTicks) addMoment(overMoment(t));
      addExtraInRange(round.endTick, overEnd, overMoment);
    }
  }

  return [...momentsByTick.values()].sort((a, b) => a.tick - b.tick);
}

function cumulativeStatsAt(localEvents, tick) {
  let kills = 0;
  let deaths = 0;
  let assists = 0;
  for (const e of localEvents) {
    if (e.tick > tick) break;
    if (e.kind === 'kill') kills += 1;
    else if (e.kind === 'death') deaths += 1;
    else if (e.kind === 'assist') assists += 1;
  }
  return { kills, deaths, assists, score: 2 * kills + assists };
}

function roundKillsAt(localEvents, round, tick) {
  const endLimit = round.nextStartTick ?? Infinity;
  let kills = 0;
  let headshots = 0;
  for (const e of localEvents) {
    if (e.tick < round.startTick) continue;
    if (e.tick >= endLimit || e.tick > tick) break;
    if (e.kind === 'kill') {
      kills += 1;
      if (e.headshot) headshots += 1;
    }
  }
  return { kills, headshots };
}

function deepClone(value) {
  return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
}

function buildGsiDiff(previousWatched, currentWatched) {
  const previously = {};
  const added = {};
  const setNested = (root, keys, value) => {
    let node = root;
    for (let i = 0; i < keys.length - 1; i++) {
      if (!node[keys[i]] || typeof node[keys[i]] !== 'object') node[keys[i]] = {};
      node = node[keys[i]];
    }
    node[keys[keys.length - 1]] = deepClone(value);
  };
  const walk = (oldValue, newValue, keys) => {
    if (oldValue === undefined) {
      if (newValue !== undefined) setNested(added, keys, true);
      return;
    }
    if (newValue === undefined) {
      setNested(previously, keys, oldValue);
      return;
    }
    const oldIsObject = oldValue && typeof oldValue === 'object' && !Array.isArray(oldValue);
    const newIsObject = newValue && typeof newValue === 'object' && !Array.isArray(newValue);
    if (oldIsObject && newIsObject) {
      const allKeys = new Set([...Object.keys(oldValue), ...Object.keys(newValue)]);
      for (const key of allKeys) walk(oldValue[key], newValue[key], [...keys, key]);
      return;
    }
    if (JSON.stringify(oldValue) !== JSON.stringify(newValue)) {
      setNested(previously, keys, oldValue);
    }
  };
  if (currentWatched) {
    for (const section of ['map', 'round', 'player']) {
      walk(previousWatched?.[section], currentWatched[section], [section]);
    }
  }
  const hasPrev = Object.keys(previously).length > 0;
  const hasAdded = Object.keys(added).length > 0;
  if (!hasPrev && !hasAdded) return null;
  const out = {};
  if (hasPrev) out.previously = previously;
  if (hasAdded) out.added = added;
  return out;
}

function sanitizeSessionId(demoPath) {
  const base = path.basename(demoPath, path.extname(demoPath)).replace(/[^A-Za-z0-9_-]+/g, '_');
  return `synthetic-${base}`.slice(0, 128);
}

function buildSyntheticPayloads(facts, tickRows, payloadOptions = {}) {
  const tickrate = payloadOptions.tickrate || facts.options?.tickrate || DEFAULT_TICKRATE;
  const sampleSeconds = payloadOptions.sampleSeconds || facts.options?.sampleSeconds || DEFAULT_SAMPLE_SECONDS;
  const baseTimeMs = payloadOptions.baseTimeMs ?? DEFAULT_BASE_TIME_MS;
  const localSteamId = facts.localPlayer.steamid;
  const localName = facts.localPlayer.name || localSteamId;
  const moments = buildMoments(facts, { tickrate, sampleSeconds });
  const rowsByTick = new Map();
  for (const row of tickRows || []) {
    if (!row || String(row.steamid || '') !== localSteamId) continue;
    const tick = numOrNull(row.tick);
    if (tick !== null) rowsByTick.set(tick, row);
  }
  if (!moments.length) throw new Error('no payload moments could be built');
  const firstTick = moments[0].tick;
  const providerVersion = numOrNull(facts.header?.patchVersion) || 0;
  const warnings = [...(facts.warnings || [])];
  const missingTicks = [];
  const payloads = [];
  let previousWatched = null;
  let lastSide = null;
  let lastMvps = 0;
  const roundSides = new Map();

  for (const moment of moments) {
    const row = rowsByTick.get(moment.tick);
    if (!row) {
      missingTicks.push(moment.tick);
      warnings.push(`no local-player tick state at tick ${moment.tick}; moment skipped`);
      continue;
    }
    const sideFromTick = row.team_num === 2 ? 'T' : row.team_num === 3 ? 'CT' : null;
    const side = sideFromTick || lastSide || 'T';
    lastSide = side;
    const roundStats = cumulativeStatsAt(facts.localEvents, moment.tick);
    const roundKills = roundKillsAt(facts.localEvents, moment.round, moment.tick);
    const mvps = Number.isFinite(Number(row.mvps)) ? Number(row.mvps) : lastMvps;
    lastMvps = mvps;
    const tickScore = numOrNull(row.score);
    const matchScore = tickScore !== null ? tickScore : roundStats.score;
    const userId = numOrNull(row.user_id);
    const observerSlot = userId === null ? null : Math.round(userId) + (side === 'T' ? 5 : 0);
    const alive = row.is_alive === false ? false : true;
    const health = alive ? Math.max(0, roundOrZero(row.health)) : 0;
    const inventory = Array.isArray(row.inventory) ? row.inventory : [];
    const weapons = inventoryToWeapons(inventory, row.active_weapon_name, side);
    const receivedAtMs = baseTimeMs + Math.round(((moment.tick - firstTick) * 1000) / tickrate);
    const provider = {
      name: 'Counter-Strike: Global Offensive',
      appid: 730,
      version: providerVersion,
      steamid: localSteamId,
      timestamp: Math.floor(receivedAtMs / 1000)
    };
    const map = {
      mode: 'competitive',
      name: String(facts.header.map),
      phase: moment.mapPhase,
      round: moment.mapRound,
      team_ct: {
        score: moment.scores.CT,
        consecutive_round_losses: moment.loss.CT,
        timeouts_remaining: 1,
        matches_won_this_series: 0
      },
      team_t: {
        score: moment.scores.T,
        consecutive_round_losses: moment.loss.T,
        timeouts_remaining: 1,
        matches_won_this_series: 0
      },
      num_matches_to_win_series: 0
    };
    const winKeys = Object.keys(moment.wins || {});
    if (winKeys.length) {
      map.round_wins = {};
      for (const key of winKeys.sort((a, b) => Number(a) - Number(b))) map.round_wins[key] = moment.wins[key];
    }
    const round = { phase: moment.roundPhase };
    if (moment.bomb) round.bomb = moment.bomb;
    if (moment.winner && (moment.kind === 'over' || moment.kind === 'gameover')) round.win_team = moment.winner;
    const player = {
      steamid: localSteamId,
      name: row.name ? String(row.name) : localName,
      activity: 'playing',
      observer_slot: observerSlot,
      team: side,
      state: {
        health,
        armor: Math.max(0, roundOrZero(row.armor_value)),
        helmet: !!row.has_helmet,
        defusekit: !!row.has_defuser,
        money: Math.max(0, roundOrZero(row.balance)),
        round_kills: roundKills.kills,
        round_killhs: roundKills.headshots,
        equip_value: Math.max(0, roundOrZero(row.current_equip_value))
      },
      match_stats: {
        kills: roundStats.kills,
        assists: roundStats.assists,
        deaths: roundStats.deaths,
        mvps,
        score: matchScore
      },
      weapons
    };
    if (observerSlot === null) delete player.observer_slot;
    const watched = { map, round, player };
    const diff = buildGsiDiff(previousWatched, watched);
    const raw = { provider, ...watched };
    if (diff) Object.assign(raw, diff);
    previousWatched = deepClone(watched);
    if (roundSides.has(moment.round.number)) {
      if (side) roundSides.get(moment.round.number).add(side);
    } else if (side) {
      roundSides.set(moment.round.number, new Set([side]));
    }
    payloads.push({ seq: payloads.length + 1, receivedAtMs, raw });
  }
  if (!payloads.length) throw new Error('no payloads were emitted (local player missing from all sampled ticks)');
  if (missingTicks.length)
    warnings.push(`${missingTicks.length} moment tick(s) lacked local-player rows: ${missingTicks.slice(0, 10).join(',')}`);
  const roundsSummary = facts.rounds.map(round => ({
    number: round.number,
    startTick: round.startTick,
    freezeEndTick: round.freezeEndTick,
    endTick: round.endTick,
    nextStartTick: round.nextStartTick,
    winner: round.winner,
    reason: round.reason,
    roundWin: round.roundWin,
    scores: round.postScores,
    consecutiveRoundLosses: round.postLoss,
    bomb: {
      planted: round.plantedTick !== null,
      defused: round.defusedTick !== null,
      exploded: round.explodedTick !== null
    },
    localSides: [...(roundSides.get(round.number) || [])].sort()
  }));
  return { payloads, roundsSummary, warnings, moments, tickrate, sampleSeconds };
}

function sourceMetadata(sourceKind) {
  const kind = typeof sourceKind === 'string' ? sourceKind.trim() : '';
  return kind ? { sourceKind: kind, isProMatch: kind === 'pro-hltv' } : {};
}

function buildSyntheticInfo(facts, built, options = {}) {
  const parserInfo = typeof options.parser?.info === 'function' ? options.parser.info() : options.parserInfo || null;
  const baseTimeMs = options.baseTimeMs ?? DEFAULT_BASE_TIME_MS;
  return {
    schema: SYNTHETIC_MARKER,
    synthetic: true,
    ...sourceMetadata(options.sourceKind),
    generatedBy: 'scripts/generate-gsi-corpus.js',
    sessionId: options.sessionId,
    sourceDemo: {
      file: facts.sourceDemo,
      path: facts.demoPath
    },
    parser: parserInfo || { source: 'unknown', build: 'unknown' },
    demoHeader: {
      map: facts.header.map,
      server: facts.header.server || null,
      patchVersion: facts.header.patchVersion || null,
      demoVersion: facts.header.demoVersion || null
    },
    localPlayer: facts.localPlayer,
    timing: {
      tickrate: built.tickrate,
      sampleIntervalSeconds: built.sampleSeconds,
      sampleIntervalTicks: Math.max(1, Math.round(built.sampleSeconds * built.tickrate)),
      baseTimeMs,
      firstTick: built.moments[0]?.tick ?? null,
      lastTick: built.moments[built.moments.length - 1]?.tick ?? null,
      provenance:
        'synthetic timestamps derive from demo tick deltas at tickrate 64 mapped onto a fixed synthetic epoch; not live wall-clock timing'
    },
    counts: {
      payloadCount: built.payloads.length,
      rounds: built.roundsSummary.length,
      plantedRounds: built.roundsSummary.filter(r => r.bomb.planted).length,
      explodedRounds: built.roundsSummary.filter(r => r.bomb.exploded).length,
      defusedRounds: built.roundsSummary.filter(r => r.bomb.defused).length,
      localEvents: facts.localEvents.length,
      eventCounts: facts.eventCounts
    },
    rounds: built.roundsSummary,
    fieldProvenance: {
      derived: {
        'provider.appid/name': 'observed CS2 GSI constants (730 / Counter-Strike: Global Offensive)',
        'provider.version': 'parser.parseHeader().patchVersion',
        'provider.steamid': 'selected local roster player via parser.parsePlayerInfo()',
        'provider.timestamp': 'derived from synthetic receivedAtMs (seconds)',
        'map.name': 'parser.parseHeader().map',
        'map.mode': 'assumed competitive (Valve matchmaking replay; mode not exposed by parser)',
        'map.phase/round': 'derived from round_start/round_end events and CS2 GSI map.round semantics',
        'map.team_*.score': 'derived from round_end winner sequence',
        'map.team_*.consecutive_round_losses': 'derived from round outcomes using observed CS2 GSI counter behaviour',
        'map.round_wins': 'derived from round_end winner + reason',
        'round.phase/bomb/win_team': 'derived from round_freeze_end/round_end and bomb_planted/defused/exploded events',
        'player.team': 'parser.parseTicks().team_num at sampled tick (2=T,3=CT)',
        'player.activity': 'assumed playing inside the recorded match (menu/textinput not available from demos)',
        'player.observer_slot': 'derived from parseTicks().user_id and side (team offset 0 CT / +5 T)',
        'player.state.*': 'parseTicks() health/armor_value/has_helmet/has_defuser/balance/current_equip_value',
        'player.state.round_kills/round_killhs': 'derived from player_death events in the current round',
        'player.match_stats.kills/deaths/assists': 'derived from player_death attacker/assister/victim',
        'player.match_stats.score': 'parseTicks().score when available; fallback 2*kills+assists',
        'player.match_stats.mvps': 'parseTicks().mvps',
        'player.weapons':
          'parseTicks().inventory + active_weapon_name mapped to unique weapon_* names/types (stacked duplicates coalesced like real GSI)',
        'previously/added': 'synthesized recursive diff of consecutive full synthetic snapshots (not CS2 sparse delta emission)'
      },
      unavailable: [
        'exact live wall-clock timestamps, network cadence, heartbeats and duplicate/repeated snapshots',
        'menu/warmup transitions, player.activity menu/textinput, chat and UI state',
        'spectated/followed player block switching after local death (always local player block)',
        'flashed/smoked/burning/round_totaldmg/health_c4_preview state fields',
        'weapon ammo_clip/ammo_clip_max/ammo_reserve and reloading state',
        'real weapon paintkit/skins and custom weapon skin names',
        'position/forward vectors, allplayers, root bomb, phase_countdowns, grenades',
        'true CS2 delta omission semantics and exact previously/added quirk handling'
      ],
      placeholders: {
        'player.weapons.*.paintkit': 'default (cosmetics not reconstructed)',
        'player.activity': 'playing',
        'provider.name': 'Counter-Strike: Global Offensive',
        'map.mode': 'competitive'
      },
      assumptions: [
        'demos are 64-tick Valve matchmaking recordings',
        'first sampled moment is the first complete round_start (or match start)',
        'local player prefers owner SteamID if present, otherwise deterministic first roster SteamID',
        'sampling cadence is configurable and typically lower than live captured GSI to remove heartbeat redundancy while preserving transitions',
        'final round uses CS2 gameover payload shape (map.phase gameover, round.phase freezetime, win_team set) mirroring the real capture quirk'
      ]
    },
    warnings: built.warnings
  };
}

function generateSyntheticGsiFromDemo(demoPath, options = {}) {
  const parser = options.parser || defaultParser;
  const facts = extractDemoFacts(demoPath, { ...options, parser });
  const moments = buildMoments(facts, {
    tickrate: options.tickrate || facts.options.tickrate,
    sampleSeconds: options.sampleSeconds || facts.options.sampleSeconds
  });
  const ticks = moments.map(m => m.tick);
  let rows = ticks.length ? parser.parseTicks(demoPath, TICK_PROPS, ticks, [facts.localPlayer.steamid]) : [];
  const present = new Set((rows || []).filter(r => String(r.steamid || '') === facts.localPlayer.steamid).map(r => numOrNull(r.tick)));
  const missing = ticks.filter(t => !present.has(t));
  if (missing.length) {
    const fallbackRows = parser.parseTicks(demoPath, TICK_PROPS, missing) || [];
    rows = [...rows, ...fallbackRows.filter(r => String(r.steamid || '') === facts.localPlayer.steamid)];
  }
  const built = buildSyntheticPayloads(facts, rows, {
    tickrate: options.tickrate || facts.options.tickrate,
    sampleSeconds: options.sampleSeconds || facts.options.sampleSeconds,
    baseTimeMs: options.baseTimeMs ?? DEFAULT_BASE_TIME_MS
  });
  const sessionId = options.sessionId || sanitizeSessionId(demoPath);
  const info = buildSyntheticInfo(facts, built, {
    parser,
    sessionId,
    baseTimeMs: options.baseTimeMs ?? DEFAULT_BASE_TIME_MS,
    sourceKind: options.sourceKind
  });
  const firstMs = built.payloads[0].receivedAtMs;
  const lastMs = built.payloads[built.payloads.length - 1].receivedAtMs;
  const finalSide = built.payloads[built.payloads.length - 1].raw.player.team || null;
  const meta = {
    format: 0,
    sessionId,
    mapName: String(facts.header.map),
    mode: 'competitive',
    createdAtMs: firstMs,
    updatedAtMs: lastMs,
    lastPayloadAtMs: lastMs,
    payloadCount: built.payloads.length,
    roundsSeen: built.roundsSummary.length,
    localSteamId: facts.localPlayer.steamid,
    side: finalSide,
    endedAtMs: null,
    rulesetVersion: RULESET_VERSION,
    engineVersion: ENGINE_VERSION,
    synthetic: true,
    syntheticMarker: SYNTHETIC_MARKER,
    ...sourceMetadata(options.sourceKind),
    ...(facts.partialFragment ? { partialFragment: true, firstDemoRound: facts.firstDemoRound, missingRounds: facts.missingRounds } : {}),
    sourceDemoFile: facts.sourceDemo,
    provenanceFile: 'synthetic.json'
  };
  return {
    sessionId,
    meta,
    payloads: built.payloads,
    synthetic: info,
    facts,
    warnings: built.warnings
  };
}

function writeSyntheticFixture(outDir, result) {
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(path.join(outDir, 'meta.json'), `${JSON.stringify(result.meta, null, 2)}\n`);
  fs.writeFileSync(path.join(outDir, 'synthetic.json'), `${JSON.stringify(result.synthetic, null, 2)}\n`);
  const lines = result.payloads.map(entry => JSON.stringify(entry)).join('\n');
  fs.writeFileSync(path.join(outDir, 'payloads.ndjson'), `${lines}\n`);
  return {
    dir: outDir,
    meta: path.join(outDir, 'meta.json'),
    synthetic: path.join(outDir, 'synthetic.json'),
    payloads: path.join(outDir, 'payloads.ndjson'),
    payloadCount: result.payloads.length
  };
}

module.exports = {
  SYNTHETIC_MARKER,
  DEFAULT_BASE_TIME_MS,
  DEFAULT_SAMPLE_SECONDS,
  DEFAULT_TICKRATE,
  PREFERRED_LOCAL_STEAM_ID,
  EVENT_NAMES,
  TICK_PROPS,
  isHalfStartRound,
  roundWinLabel,
  normalizeSide,
  inventoryToWeapons,
  pickLocalPlayer,
  buildRoundHistory,
  extractDemoFacts,
  buildMoments,
  buildSyntheticPayloads,
  buildSyntheticInfo,
  generateSyntheticGsiFromDemo,
  writeSyntheticFixture,
  sanitizeSessionId,
  buildGsiDiff,
  cumulativeStatsAt,
  roundKillsAt
};
