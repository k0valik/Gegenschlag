// Normalized per-demo ground truth for the vision/OCR evaluation track.
//
// Reads local CS2 `.dem` files in place through the canonical `parserAdapter` seam and writes
// compact normalized JSON/JSONL facts under a gitignored output root (`eval/vision/ground-truth`).
// The goal is an honest, inspectable ground-truth corpus: keep parser facts that actually exist,
// preserve nullable fields, record per-demo event/property availability and parser-schema gaps,
// and never fabricate missing events or properties.
const fs = require('fs');
const path = require('path');
const defaultParser = require('./parserAdapter');
const { checkParseHealth } = require('./parseHealth');
const { buildRoundHistory, roundWinLabel, normalizeSide } = require('./syntheticGsi');

const SCHEMA = 'vision-demo-groundtruth-v1';
const META_SCHEMA = 'vision-demo-groundtruth-meta-v1';
const ROUNDS_SCHEMA = 'vision-demo-groundtruth-rounds-v1';
const AVAILABILITY_SCHEMA = 'vision-demo-groundtruth-availability-v1';

const REQUESTED_EVENTS = [
  'begin_new_match',
  'round_start',
  'round_freeze_end',
  'round_end',
  'round_officially_ended',
  'player_death',
  'player_hurt',
  'weapon_fire',
  'player_team',
  'bomb_beginplant',
  'bomb_planted',
  'bomb_begindefuse',
  'bomb_abortdefuse',
  'bomb_defused',
  'bomb_exploded',
  'bomb_dropped',
  'bomb_pickup',
  'item_purchase',
  'item_pickup',
  'item_equip',
  'item_drop'
];

const CORE_EXPECTED_EVENTS = ['begin_new_match', 'round_start', 'round_freeze_end', 'round_end', 'player_death'];

const SNAPSHOT_TICK_PROPS = [
  'steamid',
  'name',
  'user_id',
  'team_num',
  'is_alive',
  'health',
  'armor_value',
  'has_helmet',
  'has_defuser',
  'balance',
  'current_equip_value',
  'inventory',
  'active_weapon_name',
  'mvps',
  'score'
];

const PLAYER_EXTRAS = ['X', 'Y', 'Z', 'team_num'];
const OTHER_EXTRAS = ['is_warmup_period'];
const TEAM_LETTER = { 2: 'T', 3: 'CT' };

// Raw parser field names that must exist (as keys) on at least one row when an event is present.
// Entries can be a string or an array of accepted alternatives.
const EXPECTED_EVENT_FIELDS = {
  round_start: ['tick'],
  round_freeze_end: ['tick'],
  round_end: ['tick', 'winner', 'reason'],
  player_death: [
    'tick',
    'user_steamid',
    'user_name',
    'user_team_num',
    'attacker_steamid',
    'attacker_name',
    'attacker_team_num',
    'assister_steamid',
    'weapon',
    'headshot',
    'noscope',
    'penetrated',
    'thrusmoke',
    'attackerblind',
    'attackerinair',
    'assistedflash',
    'distance'
  ],
  player_hurt: ['user_steamid', 'dmg_health'],
  weapon_fire: ['user_steamid', 'weapon'],
  player_team: ['tick', 'user_steamid', 'team', 'oldteam'],
  bomb_planted: ['tick', ['user_steamid', 'steamid']],
  bomb_defused: ['tick', ['user_steamid', 'steamid']],
  bomb_exploded: ['tick'],
  item_purchase: ['tick', 'item_name', 'cost', ['steamid', 'user_steamid']],
  item_pickup: ['tick', 'item', ['user_steamid', 'steamid']],
  item_equip: ['tick', 'item', ['user_steamid', 'steamid']],
  item_drop: ['tick', 'item', ['user_steamid', 'steamid']]
};

const DEATH_RAW_KEYS = new Set([
  'tick',
  'assistedflash',
  'assister_X',
  'assister_Y',
  'assister_Z',
  'assister_name',
  'assister_steamid',
  'assister_team_num',
  'attacker_X',
  'attacker_Y',
  'attacker_Z',
  'attacker_name',
  'attacker_steamid',
  'attacker_team_num',
  'attackerblind',
  'attackerinair',
  'distance',
  'dmg_armor',
  'dmg_health',
  'dominated',
  'headshot',
  'hitgroup',
  'noreplay',
  'noscope',
  'penetrated',
  'revenge',
  'thrusmoke',
  'user_X',
  'user_Y',
  'user_Z',
  'user_name',
  'user_steamid',
  'user_team_num',
  'weapon',
  'weapon_fauxitemid',
  'weapon_itemid',
  'weapon_originalowner_xuid',
  'wipe'
]);

const ITEM_BASE_RAW_KEYS = [
  'tick',
  'steamid',
  'user_steamid',
  'name',
  'user_name',
  'team_num',
  'user_team_num',
  'X',
  'Y',
  'Z',
  'user_X',
  'user_Y',
  'user_Z'
];

const ITEM_RAW_KEYS = {
  item_purchase: new Set([
    ...ITEM_BASE_RAW_KEYS,
    'item_name',
    'cost',
    'was_sold',
    'inventory_slot',
    'skin',
    'skin_id',
    'custom_name',
    'paint_seed',
    'float',
    'stickers'
  ]),
  item_pickup: new Set([...ITEM_BASE_RAW_KEYS, 'item', 'defindex', 'silent']),
  item_equip: new Set([
    ...ITEM_BASE_RAW_KEYS,
    'item',
    'defindex',
    'weptype',
    'canzoom',
    'hassilencer',
    'hastracers',
    'ispainted',
    'issilenced'
  ]),
  item_drop: new Set([...ITEM_BASE_RAW_KEYS, 'item', 'defindex', 'silent'])
};

const PLAYER_TEAM_RAW_KEYS = new Set([...ITEM_BASE_RAW_KEYS, 'team', 'oldteam', 'silent', 'isbot', 'disconnect']);

function numOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
}

function strOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  return String(value);
}

function boolOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  if (typeof value === 'boolean') return value;
  return Boolean(value);
}

function rawOrNull(value) {
  return value === undefined ? null : value;
}

function sid(value) {
  const s = strOrNull(value);
  return s && s !== '0' ? s : null;
}

function teamOfNum(value) {
  const n = numOrNull(value);
  return TEAM_LETTER[n] || null;
}

function readField(event, prefix, field) {
  if (prefix) {
    const prefixed = `${prefix}_${field}`;
    if (event && prefixed in event) return event[prefixed];
  }
  if (event && field in event) return event[field];
  return undefined;
}

function positionOf(event, prefix) {
  const x = numOrNull(readField(event, prefix, 'X'));
  const y = numOrNull(readField(event, prefix, 'Y'));
  const z = numOrNull(readField(event, prefix, 'Z'));
  if (x === null && y === null && z === null) return null;
  return [x, y, z];
}

function identityOf(event, prefix) {
  const teamNum = numOrNull(readField(event, prefix, 'team_num'));
  return {
    steamid: sid(readField(event, prefix, 'steamid')),
    name: strOrNull(readField(event, prefix, 'name')),
    team: teamOfNum(teamNum),
    teamNum,
    position: positionOf(event, prefix)
  };
}

function extraFields(event, consumed) {
  const extra = {};
  for (const [key, value] of Object.entries(event || {})) {
    if (key === 'event_name' || key === 'is_warmup_period') continue;
    if (consumed.has(key)) continue;
    extra[key] = value;
  }
  return Object.keys(extra).length ? extra : undefined;
}

function normalizeDeath(event, round) {
  const tick = numOrNull(event.tick);
  const penetrated = numOrNull(event.penetrated);
  const record = {
    tick,
    round,
    attacker: identityOf(event, 'attacker'),
    victim: identityOf(event, 'user'),
    assister: identityOf(event, 'assister'),
    weapon: rawOrNull(event.weapon),
    headshot: boolOrNull(event.headshot),
    noscope: boolOrNull(event.noscope),
    penetrated,
    wallbang: penetrated === null ? null : penetrated > 0,
    throughSmoke: boolOrNull(event.thrusmoke),
    attackerBlind: boolOrNull(event.attackerblind),
    attackerInAir: boolOrNull(event.attackerinair),
    assistedFlash: boolOrNull(event.assistedflash),
    distance: numOrNull(event.distance),
    dmgHealth: numOrNull(event.dmg_health),
    dmgArmor: numOrNull(event.dmg_armor),
    hitgroup: rawOrNull(event.hitgroup),
    dominated: numOrNull(event.dominated),
    revenge: numOrNull(event.revenge),
    noReplay: boolOrNull(event.noreplay),
    wipe: numOrNull(event.wipe),
    weaponItemId: rawOrNull(event.weapon_itemid),
    weaponFauxItemId: rawOrNull(event.weapon_fauxitemid),
    weaponOriginalOwnerXuid: rawOrNull(event.weapon_originalowner_xuid)
  };
  const extra = extraFields(event, DEATH_RAW_KEYS);
  if (extra) record.extra = extra;
  return record;
}

function normalizeItemEvent(eventName, event, round) {
  const tick = numOrNull(event.tick);
  const player = identityOf(event, 'user');
  const record = {
    event: eventName,
    tick,
    round,
    steamid: player.steamid,
    name: player.name,
    team: player.team,
    teamNum: player.teamNum,
    position: player.position
  };
  if (eventName === 'item_purchase') {
    record.item = rawOrNull(event.item_name);
    record.cost = numOrNull(event.cost);
    record.wasSold = boolOrNull(event.was_sold);
    record.inventorySlot = numOrNull(event.inventory_slot);
    record.skin = rawOrNull(event.skin);
    record.skinId = numOrNull(event.skin_id);
    record.customName = rawOrNull(event.custom_name);
    record.paintSeed = numOrNull(event.paint_seed);
    record.float = numOrNull(event.float);
    record.stickers = Array.isArray(event.stickers) ? event.stickers : rawOrNull(event.stickers);
  } else {
    record.item = rawOrNull(event.item);
    record.defindex = numOrNull(event.defindex);
    if (eventName === 'item_pickup' || eventName === 'item_drop') record.silent = boolOrNull(event.silent);
    if (eventName === 'item_equip') {
      record.weptype = numOrNull(event.weptype);
      record.canZoom = boolOrNull(event.canzoom);
      record.hasSilencer = boolOrNull(event.hassilencer);
      record.hasTracers = boolOrNull(event.hastracers);
      record.isPainted = boolOrNull(event.ispainted);
      record.isSilenced = boolOrNull(event.issilenced);
    }
  }
  const extra = extraFields(event, ITEM_RAW_KEYS[eventName] || new Set(ITEM_BASE_RAW_KEYS));
  if (extra) record.extra = extra;
  return record;
}

function normalizePlayerTeam(event, round) {
  const tick = numOrNull(event.tick);
  const player = identityOf(event, 'user');
  const teamNum = numOrNull(event.team);
  const oldTeamNum = numOrNull(event.oldteam);
  const record = {
    tick,
    round,
    steamid: player.steamid,
    name: player.name,
    userTeamNum: player.teamNum,
    userTeam: player.team,
    teamNum,
    team: teamOfNum(teamNum),
    oldTeamNum,
    oldTeam: teamOfNum(oldTeamNum),
    silent: boolOrNull(event.silent),
    isBot: boolOrNull(event.isbot),
    disconnect: boolOrNull(event.disconnect),
    position: player.position
  };
  const extra = extraFields(event, PLAYER_TEAM_RAW_KEYS);
  if (extra) record.extra = extra;
  return record;
}

function normalizeSnapshotRow(row, spec) {
  const teamNum = numOrNull(row.team_num);
  return {
    round: spec.round,
    phase: spec.phase,
    tick: numOrNull(row.tick) ?? spec.tick,
    steamid: sid(row.steamid),
    name: strOrNull(row.name),
    teamNum,
    side: teamOfNum(teamNum),
    alive: boolOrNull(row.is_alive),
    health: numOrNull(row.health),
    armor: numOrNull(row.armor_value),
    helmet: boolOrNull(row.has_helmet),
    defuser: boolOrNull(row.has_defuser),
    balance: numOrNull(row.balance),
    equipValue: numOrNull(row.current_equip_value),
    inventory: Array.isArray(row.inventory) ? row.inventory : rawOrNull(row.inventory),
    activeWeapon: rawOrNull(row.active_weapon_name),
    userId: numOrNull(row.user_id),
    mvps: numOrNull(row.mvps),
    score: numOrNull(row.score)
  };
}

function groupByEvent(events) {
  const grouped = new Map();
  for (const event of events) {
    const name = event && event.event_name;
    if (!name) continue;
    if (!grouped.has(name)) grouped.set(name, []);
    grouped.get(name).push(event);
  }
  return grouped;
}

function fieldSummary(rows) {
  const stats = new Map();
  for (const row of rows) {
    for (const [key, value] of Object.entries(row || {})) {
      let entry = stats.get(key);
      if (!entry) {
        entry = { nonNull: 0, nullish: 0 };
        stats.set(key, entry);
      }
      if (value === null || value === undefined || value === '') entry.nullish++;
      else entry.nonNull++;
    }
  }
  const fields = [...stats.keys()].sort();
  const nullableFields = fields.filter(key => stats.get(key).nullish > 0);
  const alwaysNullFields = fields.filter(key => stats.get(key).nonNull === 0);
  return { fields, nullableFields, alwaysNullFields };
}

function missingExpectedFields(eventName, rows) {
  const spec = EXPECTED_EVENT_FIELDS[eventName];
  if (!spec || !rows.length) return [];
  const keys = new Set();
  for (const row of rows) for (const key of Object.keys(row || {})) keys.add(key);
  const missing = [];
  for (const expected of spec) {
    if (Array.isArray(expected)) {
      if (!expected.some(key => keys.has(key))) missing.push(expected.join('|'));
    } else if (!keys.has(expected)) {
      missing.push(expected);
    }
  }
  return missing;
}

function sanitizeDemoKey(name) {
  return String(name || 'demo')
    .replace(/\.dem$/i, '')
    .replace(/[^A-Za-z0-9_-]+/g, '_')
    .slice(0, 128);
}

function relativeTo(root, target) {
  return path.relative(root, target).split(path.sep).join('/');
}

function msSince(start) {
  return Math.round((performance.now() - start) * 10) / 10;
}

function resolveLinkMetadata(links, header, warnings) {
  const synthetic = Array.isArray(links?.syntheticSessions) ? links.syntheticSessions : [];
  const captures = Array.isArray(links?.captures) ? links.captures : [];
  const all = [...synthetic, ...captures];
  const modes = [];
  const sources = [];
  for (const link of all) {
    const mode = strOrNull(link.mode);
    if (!mode) continue;
    if (!modes.includes(mode)) modes.push(mode);
    if (link.source && !sources.includes(link.source)) sources.push(link.source);
  }
  let mode = null;
  let modeSource = null;
  if (modes.length === 1) {
    mode = modes[0];
    modeSource = sources.join(',');
  } else if (modes.length > 1) {
    warnings.push(`mode_conflict:${modes.join(',')}`);
  }
  const linkedMaps = [...new Set(all.map(link => strOrNull(link.map)).filter(Boolean))];
  if (header.map && linkedMaps.some(map => map !== header.map)) {
    warnings.push(`map_mismatch:parser=${header.map},links=${linkedMaps.join(',')}`);
  }
  return { mode, modeSource };
}

// Extract normalized ground-truth facts for one demo through an adapter-shaped parser.
function extractDemoGroundTruth(file, options = {}) {
  const parser = options.parser || defaultParser;
  const demo = options.demo || path.basename(file);
  const demoKey = options.demoKey || sanitizeDemoKey(demo);
  const links = options.links || { syntheticSessions: [], captures: [] };
  const warnings = [];
  const timings = {};
  const totalStart = performance.now();

  let started = performance.now();
  const header = parser.parseHeader(file);
  timings.headerMs = msSince(started);

  started = performance.now();
  const parsedPlayerInfo = parser.parsePlayerInfo(file);
  const playerInfo = Array.isArray(parsedPlayerInfo) ? parsedPlayerInfo : [];
  timings.playerInfoMs = msSince(started);

  let listGameEventsError = null;
  let listedEventNames = [];
  started = performance.now();
  try {
    const listed = parser.listGameEvents(file);
    listedEventNames = Array.isArray(listed) ? [...new Set(listed.map(String))].sort() : [];
  } catch (error) {
    listGameEventsError = error && error.message ? error.message : String(error);
    warnings.push(`listGameEvents_failed:${listGameEventsError}`);
  }
  timings.listGameEventsMs = msSince(started);
  const listOk = !listGameEventsError;
  const listedSet = new Set(listedEventNames);

  started = performance.now();
  const parsedEvents = parser.parseEvents(file, REQUESTED_EVENTS, PLAYER_EXTRAS, OTHER_EXTRAS);
  const rawEvents = Array.isArray(parsedEvents) ? parsedEvents : [];
  timings.eventsMs = msSince(started);

  const tickOf = event => numOrNull(event?.tick);
  const nonWarmup = rawEvents.filter(event => event && !event.is_warmup_period && tickOf(event) !== null);
  const beginTicks = nonWarmup.filter(event => event.event_name === 'begin_new_match').map(tickOf);
  const startsForMatch = nonWarmup.filter(event => event.event_name === 'round_start').map(tickOf);
  const matchCandidates = [...beginTicks, ...startsForMatch];
  const matchStart = matchCandidates.length ? Math.min(...matchCandidates) : 0;
  const liveEvents = nonWarmup.filter(event => tickOf(event) >= matchStart).sort((a, b) => tickOf(a) - tickOf(b));

  const rawByEvent = groupByEvent(rawEvents);
  const liveByEvent = groupByEvent(liveEvents);
  const ofLive = name => liveByEvent.get(name) || [];

  // Rounds: intervals between consecutive live round_start events. Bomb ticks come from the
  // corresponding bomb events inside the round interval; score trajectory is derived from the
  // winner sequence using shared GSI half/OT side-swap rules.
  const freezeEnds = ofLive('round_freeze_end');
  const roundEnds = ofLive('round_end');
  const starts = ofLive('round_start').map(tickOf);
  if (!starts.length || (freezeEnds.length && starts[0] > tickOf(freezeEnds[0]))) {
    starts.unshift(matchStart);
    warnings.push('round_start_missing_for_first_round_using_match_start');
  }
  const rounds = [];
  for (let i = 0; i < starts.length; i++) {
    const startTick = starts[i];
    const nextStartTick = i + 1 < starts.length ? starts[i + 1] : null;
    const limit = nextStartTick === null ? Infinity : nextStartTick;
    const freeze = freezeEnds.find(event => tickOf(event) >= startTick && tickOf(event) < limit);
    const end = roundEnds.find(event => tickOf(event) >= startTick && tickOf(event) < limit);
    if (!end) {
      warnings.push(`round_start_at_${startTick}_missing_round_end_skipped`);
      continue;
    }
    if (!freeze) warnings.push(`round_${rounds.length + 1}_missing_freeze_end_using_start`);
    const freezeEndTick = freeze ? tickOf(freeze) : startTick;
    const endTick = tickOf(end);
    const inRound = event => {
      const tick = tickOf(event);
      return tick >= startTick && tick < limit;
    };
    const planted = ofLive('bomb_planted').find(inRound);
    const defused = ofLive('bomb_defused').find(inRound);
    const exploded = ofLive('bomb_exploded').find(inRound);
    const winner = normalizeSide(end.winner);
    const reason = strOrNull(end.reason);
    if (!winner) warnings.push(`round_${rounds.length + 1}_missing_winner`);
    const liveSampleTick = endTick > freezeEndTick + 1 ? freezeEndTick + Math.floor((endTick - freezeEndTick) / 2) : null;
    rounds.push({
      num: rounds.length + 1,
      demoRound: numOrNull(end.round),
      startTick,
      freezeEndTick,
      endTick,
      nextStartTick,
      liveSampleTick,
      winner,
      reason,
      roundWin: roundWinLabel(winner, reason),
      plantedTick: planted ? tickOf(planted) : null,
      defusedTick: defused ? tickOf(defused) : null,
      explodedTick: exploded ? tickOf(exploded) : null
    });
  }
  const history = rounds.length ? buildRoundHistory(rounds.map(round => ({ ...round, number: round.num }))) : [];
  const roundsOut = rounds.map((round, index) => {
    const entry = history[index] || {};
    return {
      ...round,
      preScores: entry.preScores || null,
      postScores: entry.postScores || null
    };
  });

  const roundOf = tick => {
    if (tick === null || !roundsOut.length) return null;
    for (let i = roundsOut.length - 1; i >= 0; i--) {
      const round = roundsOut[i];
      if (tick >= round.startTick && (round.nextStartTick === null || tick < round.nextStartTick)) return round.num;
    }
    return null;
  };

  const kills = ofLive('player_death').map(event => normalizeDeath(event, roundOf(tickOf(event))));
  const itemEvents = {};
  for (const eventName of ['item_purchase', 'item_pickup', 'item_equip', 'item_drop']) {
    itemEvents[eventName] = ofLive(eventName).map(event => normalizeItemEvent(eventName, event, roundOf(tickOf(event))));
  }
  const playerTeam = ofLive('player_team').map(event => normalizePlayerTeam(event, roundOf(tickOf(event))));

  // Per-round freeze-end/live snapshots from parseTicks. parseTicks silently drops unknown
  // property names, so remember which requested columns were actually returned.
  const snapshotSpecs = [];
  for (const round of roundsOut) {
    if (round.freezeEndTick !== null) snapshotSpecs.push({ round: round.num, phase: 'freeze_end', tick: round.freezeEndTick });
    if (round.liveSampleTick !== null) snapshotSpecs.push({ round: round.num, phase: 'live', tick: round.liveSampleTick });
  }
  const snapshotTicks = [...new Set(snapshotSpecs.map(spec => spec.tick))].sort((a, b) => a - b);
  started = performance.now();
  let tickRows = [];
  let snapshotError = null;
  if (snapshotTicks.length) {
    try {
      const parsedTicks = parser.parseTicks(file, SNAPSHOT_TICK_PROPS, snapshotTicks);
      tickRows = Array.isArray(parsedTicks) ? parsedTicks : [];
    } catch (error) {
      snapshotError = error && error.message ? error.message : String(error);
      warnings.push(`parseTicks_failed:${snapshotError}`);
    }
  }
  timings.ticksMs = msSince(started);

  const observedKeys = new Set();
  for (const row of tickRows) for (const key of Object.keys(row || {})) observedKeys.add(key);
  const observedTickProps = [...observedKeys].sort();
  let tickPropsMissing = [];
  if (snapshotTicks.length && tickRows.length) {
    tickPropsMissing = SNAPSHOT_TICK_PROPS.filter(prop => !observedKeys.has(prop));
  } else if (snapshotTicks.length) {
    tickPropsMissing = [...SNAPSHOT_TICK_PROPS];
  }

  const rowsByTick = new Map();
  for (const row of tickRows) {
    const tick = numOrNull(row?.tick);
    const id = sid(row?.steamid);
    if (tick === null || !id) continue;
    if (!rowsByTick.has(tick)) rowsByTick.set(tick, new Map());
    rowsByTick.get(tick).set(id, row);
  }
  const ticksWithRows = snapshotTicks.filter(tick => rowsByTick.has(tick) && rowsByTick.get(tick).size > 0);
  const ticksWithRowsSet = new Set(ticksWithRows);
  const missingTicks = snapshotTicks.filter(tick => !ticksWithRowsSet.has(tick));
  const snapshots = [];
  for (const spec of snapshotSpecs) {
    const rows = rowsByTick.get(spec.tick);
    if (!rows) continue;
    const ordered = [...rows.values()].sort(
      (a, b) =>
        (numOrNull(a.team_num) ?? 99) - (numOrNull(b.team_num) ?? 99) || String(a.steamid || '').localeCompare(String(b.steamid || ''))
    );
    for (const row of ordered) snapshots.push(normalizeSnapshotRow(row, spec));
  }

  // Roster with observed names/aliases, sides/teams and userinfo slots.
  const rosterMap = new Map();
  const notePlayer = (steamidRaw, nameRaw, teamNumRaw, userIdRaw, preferred = false) => {
    const steamid = sid(steamidRaw);
    if (!steamid) return null;
    let entry = rosterMap.get(steamid);
    if (!entry) {
      entry = { steamid, preferredName: null, names: new Set(), teamNums: new Set(), lastTeamNum: null, userIds: new Set() };
      rosterMap.set(steamid, entry);
    }
    const name = strOrNull(nameRaw);
    if (name) {
      entry.names.add(name);
      if (preferred && !entry.preferredName) entry.preferredName = name;
    }
    const teamNum = numOrNull(teamNumRaw);
    if (teamNum !== null) {
      entry.teamNums.add(teamNum);
      entry.lastTeamNum = teamNum;
    }
    const userId = numOrNull(userIdRaw);
    if (userId !== null) entry.userIds.add(userId);
    return entry;
  };
  for (const player of playerInfo) notePlayer(player?.steamid, player?.name, player?.team_number, null, true);
  for (const kill of kills) {
    for (const person of [kill.attacker, kill.victim, kill.assister]) {
      if (person) notePlayer(person.steamid, person.name, person.teamNum, null);
    }
  }
  for (const rows of Object.values(itemEvents)) {
    for (const row of rows) notePlayer(row.steamid, row.name, row.teamNum, null);
  }
  for (const row of playerTeam) notePlayer(row.steamid, row.name, row.userTeamNum, null);
  for (const row of snapshots) notePlayer(row.steamid, row.name, row.teamNum, row.userId);

  const roster = [...rosterMap.values()]
    .sort((a, b) => a.steamid.localeCompare(b.steamid))
    .map(entry => {
      const names = [...entry.names];
      const teamNums = [...entry.teamNums].sort((a, b) => a - b);
      return {
        steamid: entry.steamid,
        name: entry.preferredName || names[0] || entry.steamid,
        aliases: names.sort((a, b) => a.localeCompare(b)),
        team: teamOfNum(entry.lastTeamNum),
        teamNum: entry.lastTeamNum,
        observedTeams: teamNums.map(num => ({ teamNum: num, side: teamOfNum(num) })),
        userIds: [...entry.userIds].sort((a, b) => a - b)
      };
    });

  const freezeRosterByRound = new Map();
  for (const row of snapshots) {
    if (row.phase !== 'freeze_end' || !row.steamid) continue;
    if (!freezeRosterByRound.has(row.round)) freezeRosterByRound.set(row.round, {});
    freezeRosterByRound.get(row.round)[row.steamid] = {
      team: row.side,
      alive: row.alive,
      name: row.name,
      userId: row.userId
    };
  }

  // Event availability + schema gaps for every requested event.
  const eventsAvailability = {};
  const gaps = [];
  for (const eventName of REQUESTED_EVENTS) {
    const allRows = rawByEvent.get(eventName) || [];
    const liveRows = liveByEvent.get(eventName) || [];
    const inList = listedSet.has(eventName);
    const summary = fieldSummary(allRows);
    let status;
    if (allRows.length > 0) status = listOk && !inList ? 'available-generated' : 'available';
    else if (listOk && inList) status = 'listed-no-rows';
    else if (listOk) status = 'absent';
    else status = 'unknown';
    const missingFields = missingExpectedFields(eventName, allRows);
    eventsAvailability[eventName] = {
      requested: true,
      inListGameEvents: listOk ? inList : null,
      rows: allRows.length,
      liveRows: liveRows.length,
      warmupRows: allRows.filter(event => !!event.is_warmup_period).length,
      status,
      fields: summary.fields,
      nullableFields: summary.nullableFields,
      alwaysNullFields: summary.alwaysNullFields,
      missingExpectedFields: missingFields
    };
    if (CORE_EXPECTED_EVENTS.includes(eventName) && allRows.length === 0) {
      gaps.push({ code: 'core_event_missing', event: eventName, inListGameEvents: listOk ? inList : null });
    } else if (status === 'absent') {
      gaps.push({ code: 'event_absent', event: eventName, inListGameEvents: false });
    }
    if (missingFields.length) {
      gaps.push({ code: 'missing_event_fields', event: eventName, fields: missingFields });
    }
  }
  if (tickPropsMissing.length) gaps.push({ code: 'missing_tick_props', fields: tickPropsMissing });
  if (snapshotTicks.length && tickRows.length === 0) gaps.push({ code: 'snapshot_rows_empty', ticks: snapshotTicks.length });
  if (snapshotError) gaps.push({ code: 'snapshot_parse_error', message: snapshotError });
  if (missingTicks.length) {
    gaps.push({ code: 'snapshot_ticks_missing', count: missingTicks.length, sample: missingTicks.slice(0, 10) });
  }

  // Reuse the existing parseHealth schema checks with our normalized core plus the requested
  // combat events (player_hurt/weapon_fire) so silent parser field/event breakage stays visible.
  const healthRounds = roundsOut.map(round => ({
    num: round.num,
    startTick: round.startTick,
    freezeEndTick: round.freezeEndTick,
    endTick: round.endTick,
    nextStartTick: round.nextStartTick,
    winner: round.winner,
    roster: freezeRosterByRound.get(round.num) || {}
  }));
  const healthKills = kills.map(kill => ({
    tick: kill.tick,
    round: kill.round,
    attacker: kill.attacker?.steamid ?? null,
    victim: kill.victim?.steamid ?? null,
    weapon: kill.weapon
  }));
  const healthEvents = {
    damage: ofLive('player_hurt'),
    shots: ofLive('weapon_fire'),
    throws: [],
    blinds: [],
    grenades: [],
    bomb: liveEvents.filter(event => String(event.event_name || '').startsWith('bomb_')),
    bulletDamage: [],
    fireBullets: []
  };
  const health = checkParseHealth({
    header,
    rawEvents: liveEvents,
    core: {
      players: roster.map(player => ({ steamid: player.steamid, name: player.name })),
      rounds: healthRounds,
      kills: healthKills
    },
    events: healthEvents,
    tickProbe: { props: SNAPSHOT_TICK_PROPS, observed: observedTickProps, rows: tickRows.length }
  });
  for (const issue of health.issues || []) {
    const detail = [issue.event, (issue.fields || []).join(','), (issue.events || []).join(',')].filter(Boolean).join(':');
    warnings.push(`parseHealth:${issue.code}${detail ? `:${detail}` : ''}`);
  }

  const linkMeta = resolveLinkMetadata(links, header, warnings);
  timings.totalMs = msSince(totalStart);

  const counts = {
    rounds: roundsOut.length,
    kills: kills.length,
    playerTeamEvents: playerTeam.length,
    itemPurchases: itemEvents.item_purchase.length,
    itemPickups: itemEvents.item_pickup.length,
    itemEquips: itemEvents.item_equip.length,
    itemDrops: itemEvents.item_drop.length,
    snapshots: snapshots.length
  };

  const parserInfo = typeof parser.info === 'function' ? parser.info() : { source: 'unknown', build: null };
  const meta = {
    schema: META_SCHEMA,
    demo,
    demoKey,
    sourcePath: options.sourcePath || null,
    header,
    map: header.map || null,
    mode: linkMeta.mode,
    modeSource: linkMeta.modeSource,
    parser: parserInfo,
    links,
    roster,
    counts,
    playerTeamChanges: {
      count: playerTeam.length,
      file: playerTeam.length ? 'player-team.jsonl' : null
    }
  };

  const availability = {
    schema: AVAILABILITY_SCHEMA,
    demo,
    demoKey,
    parser: parserInfo,
    listGameEvents: {
      ok: listOk,
      error: listGameEventsError,
      count: listedEventNames.length,
      names: listedEventNames
    },
    requestedEvents: REQUESTED_EVENTS,
    events: eventsAvailability,
    tickProps: {
      requested: SNAPSHOT_TICK_PROPS,
      observed: observedTickProps,
      missing: tickPropsMissing,
      rows: tickRows.length,
      ticksRequested: snapshotTicks.length,
      ticksWithRows: ticksWithRows.length,
      missingTickCount: missingTicks.length,
      missingTicks: missingTicks.slice(0, 50),
      error: snapshotError
    },
    gaps,
    warnings,
    health
  };

  return {
    demo,
    demoKey,
    meta,
    rounds: roundsOut,
    kills,
    playerTeam,
    itemEvents,
    snapshots,
    availability,
    health,
    warnings,
    gaps,
    timings
  };
}

function writeJson(file, value) {
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
}

function writeNdjson(file, rows) {
  fs.writeFileSync(file, rows.length ? `${rows.map(row => JSON.stringify(row)).join('\n')}\n` : '');
}

function writeDemoGroundTruth(outDir, demoKey, result) {
  const dir = path.join(outDir, demoKey);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  const rel = file => relativeTo(outDir, file);
  const metaPath = path.join(dir, 'meta.json');
  const roundsPath = path.join(dir, 'rounds.json');
  const availabilityPath = path.join(dir, 'availability.json');
  writeJson(metaPath, result.meta);
  writeJson(roundsPath, {
    schema: ROUNDS_SCHEMA,
    demo: result.demo,
    demoKey,
    rounds: result.rounds
  });
  writeJson(availabilityPath, result.availability);
  const outputs = {
    dir: demoKey,
    meta: rel(metaPath),
    rounds: rel(roundsPath),
    availability: rel(availabilityPath),
    kills: null,
    playerTeam: null,
    itemPurchases: null,
    itemPickups: null,
    itemEquips: null,
    itemDrops: null,
    snapshots: null
  };
  const writeList = (key, file, rows) => {
    if (!rows || !rows.length) return;
    const target = path.join(dir, file);
    writeNdjson(target, rows);
    outputs[key] = rel(target);
  };
  writeList('kills', 'kills.jsonl', result.kills);
  writeList('playerTeam', 'player-team.jsonl', result.playerTeam);
  writeList('itemPurchases', 'item-purchases.jsonl', result.itemEvents.item_purchase);
  writeList('itemPickups', 'item-pickups.jsonl', result.itemEvents.item_pickup);
  writeList('itemEquips', 'item-equips.jsonl', result.itemEvents.item_equip);
  writeList('itemDrops', 'item-drops.jsonl', result.itemEvents.item_drop);
  writeList('snapshots', 'snapshots.jsonl', result.snapshots);
  return outputs;
}

function readJsonFile(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch {
    return null;
  }
}

// Map demo filenames to the synthetic GSI corpus session(s) and real capture session(s) that link
// to them. Captures without match-link.json (or with an invalid one) are reported separately.
function buildDemoLinks({ root, corpusIndexPath, capturesDir } = {}) {
  const resolvedRoot = root ? path.resolve(root) : path.resolve(__dirname, '../..');
  const byDemo = new Map();
  const ensure = demoRaw => {
    const demo = path.basename(String(demoRaw || ''));
    if (!demo) return null;
    if (!byDemo.has(demo)) byDemo.set(demo, { syntheticSessions: [], captures: [] });
    return byDemo.get(demo);
  };
  const sources = { corpusIndex: null, capturesDir: null };
  const unmatchedCaptures = [];

  if (corpusIndexPath && fs.existsSync(corpusIndexPath)) {
    const corpus = readJsonFile(corpusIndexPath);
    if (corpus && Array.isArray(corpus.demos)) {
      sources.corpusIndex = {
        path: relativeTo(resolvedRoot, corpusIndexPath),
        schema: corpus.schema || null,
        generatedAt: corpus.generatedAt || null,
        demos: corpus.demos.length
      };
      for (const entry of corpus.demos) {
        if (!entry || !entry.demo) continue;
        const link = ensure(entry.demo);
        if (!link) continue;
        link.syntheticSessions.push({
          source: relativeTo(resolvedRoot, corpusIndexPath),
          fixture: entry.fixture || null,
          map: entry.map || null,
          mode: entry.mode || null,
          localSteamId: entry.localSteamId || null,
          side: entry.side || null,
          rounds: entry.rounds ?? null,
          payloadCount: entry.payloadCount ?? null,
          status: entry.status || null,
          verificationStatus: entry.verification?.status || null
        });
      }
    }
  }
  if (capturesDir && fs.existsSync(capturesDir) && fs.statSync(capturesDir).isDirectory()) {
    const sessionDirs = fs
      .readdirSync(capturesDir, { withFileTypes: true })
      .filter(entry => entry.isDirectory())
      .map(entry => entry.name)
      .sort();
    let linked = 0;
    for (const sessionId of sessionDirs) {
      const linkPath = path.join(capturesDir, sessionId, 'match-link.json');
      if (!fs.existsSync(linkPath)) {
        unmatchedCaptures.push({ sessionId, reason: 'no match-link.json' });
        continue;
      }
      const data = readJsonFile(linkPath);
      if (!data || !data.demo) {
        unmatchedCaptures.push({ sessionId, reason: 'invalid match-link.json' });
        continue;
      }
      const link = ensure(data.demo);
      if (!link) {
        unmatchedCaptures.push({ sessionId, reason: 'match-link.json has no demo' });
        continue;
      }
      link.captures.push({
        source: relativeTo(resolvedRoot, linkPath),
        sessionId: data.sessionId || sessionId,
        map: data.map || null,
        mode: data.mode || null,
        localSteamId: data.localSteamId || null,
        side: data.side || null,
        payloadCount: data.payloadCount ?? null,
        roundsSeen: data.roundsSeen ?? null,
        score: data.score ?? null,
        captureFrames: data.captureFrames ?? null,
        captureFrameRange: data.captureFrameRange ?? null,
        note: data.note || null
      });
      linked++;
    }
    sources.capturesDir = {
      path: relativeTo(resolvedRoot, capturesDir),
      sessions: sessionDirs.length,
      linked,
      unmatched: unmatchedCaptures.length
    };
  }
  return { byDemo, unmatchedCaptures, sources };
}

function listDemoFiles(dir) {
  const resolved = path.resolve(dir);
  if (!fs.existsSync(resolved) || !fs.statSync(resolved).isDirectory()) throw new Error(`Demo directory not found: ${dir}`);
  return fs
    .readdirSync(resolved, { withFileTypes: true })
    .filter(entry => entry.isFile() && /\.dem$/i.test(entry.name))
    .map(entry => path.join(resolved, entry.name))
    .sort();
}

function collectDemoFiles(options = {}) {
  const paths = [];
  for (const file of options.demos || []) {
    const resolved = path.resolve(file);
    if (!fs.existsSync(resolved)) throw new Error(`Demo file not found: ${file}`);
    if (fs.statSync(resolved).isDirectory()) paths.push(...listDemoFiles(resolved));
    else paths.push(resolved);
  }
  const dirs = options.demoDirs || (options.demoDir ? [options.demoDir] : []);
  for (const dir of dirs) paths.push(...listDemoFiles(dir));
  const seen = new Set();
  const unique = [];
  for (const file of paths) {
    const resolved = path.resolve(file);
    if (seen.has(resolved)) continue;
    seen.add(resolved);
    unique.push(resolved);
  }
  return unique;
}

function summarizeAvailability(availability) {
  const statuses = availability?.events || {};
  const available = [];
  const generated = [];
  const absent = [];
  const listedNoRows = [];
  const unknown = [];
  const missingExpectedFields = {};
  for (const [name, entry] of Object.entries(statuses)) {
    if (entry.status === 'available') available.push(name);
    else if (entry.status === 'available-generated') {
      available.push(name);
      generated.push(name);
    } else if (entry.status === 'listed-no-rows') listedNoRows.push(name);
    else if (entry.status === 'absent') absent.push(name);
    else unknown.push(name);
    if (entry.missingExpectedFields?.length) missingExpectedFields[name] = entry.missingExpectedFields;
  }
  return {
    available,
    generated,
    absent,
    listedNoRows,
    unknown,
    missingExpectedFields,
    tickPropsMissing: availability?.tickProps?.missing || []
  };
}

function extractGroundTruthCorpus(options = {}, deps = {}) {
  const root = options.root ? path.resolve(options.root) : path.resolve(__dirname, '../..');
  const outDir = path.resolve(options.outDir || path.join(root, 'eval', 'vision', 'ground-truth'));
  const demoDir = path.resolve(options.demoDir || path.join(root, 'demos'));
  const corpusIndexPath = path.resolve(options.corpusIndexPath || path.join(root, 'eval', 'gsi-corpus', 'index.json'));
  const capturesDir = path.resolve(options.capturesDir || path.join(root, 'eval', 'gsi-captures'));
  const parser = deps.parser || options.parser || defaultParser;
  const files = collectDemoFiles({
    demos: options.demos,
    demoDirs: options.demoDirs !== undefined ? options.demoDirs : options.demos && options.demos.length ? [] : [demoDir]
  });
  const linkData = buildDemoLinks({ root, corpusIndexPath, capturesDir });
  fs.mkdirSync(outDir, { recursive: true });
  const parserInfo = typeof parser.info === 'function' ? parser.info() : { source: 'unknown', build: null };
  const indexFilePath = path.join(outDir, 'index.json');
  const mergeExisting = Boolean(options.mergeExisting);
  const existingIndex = mergeExisting ? readJsonFile(indexFilePath) : null;
  if (mergeExisting && existingIndex && existingIndex.schema !== SCHEMA) {
    throw new Error(`Existing ground-truth index schema mismatch (${existingIndex.schema || 'unknown'} != ${SCHEMA}); run a full rebuild`);
  }
  const selectedDemoNames = new Set(files.map(file => path.basename(file)));
  const existingDemos = existingIndex && Array.isArray(existingIndex.demos) ? existingIndex.demos : [];
  const preservedDemos = existingDemos.filter(entry => !selectedDemoNames.has(entry.demo));
  const demos = [];
  const errors = [];
  const totals = {
    rounds: 0,
    kills: 0,
    playerTeamEvents: 0,
    itemPurchases: 0,
    itemPickups: 0,
    itemEquips: 0,
    itemDrops: 0,
    snapshots: 0
  };
  let totalMs = 0;

  for (const file of files) {
    const demo = path.basename(file);
    const demoKey = sanitizeDemoKey(demo);
    const links = linkData.byDemo.get(demo) || { syntheticSessions: [], captures: [] };
    const record = {
      demo,
      demoKey,
      sourcePath: relativeTo(root, file),
      map: null,
      mode: null,
      parser: parserInfo,
      status: 'ok',
      timings: null,
      counts: null,
      links,
      eventAvailability: null,
      gaps: [],
      warnings: [],
      outputs: null
    };
    try {
      const result = extractDemoGroundTruth(file, {
        parser,
        demo,
        demoKey,
        links,
        sourcePath: relativeTo(root, file)
      });
      const outputs = writeDemoGroundTruth(outDir, demoKey, result);
      record.map = result.meta.map;
      record.mode = result.meta.mode;
      record.timings = result.timings;
      record.counts = result.meta.counts;
      record.health = { level: result.health.level, issues: result.health.issues };
      record.eventAvailability = { ...summarizeAvailability(result.availability), file: outputs.availability };
      record.gaps = result.gaps;
      record.warnings = result.warnings;
      record.outputs = outputs;
      for (const key of Object.keys(totals)) totals[key] += result.meta.counts[key] || 0;
      totalMs += result.timings.totalMs || 0;
      demos.push(record);
    } catch (error) {
      const message = error && error.message ? error.message : String(error);
      record.status = 'error';
      record.error = message;
      record.warnings = [message];
      const staleDir = path.join(outDir, demoKey);
      fs.rmSync(staleDir, { recursive: true, force: true });
      errors.push({ demo, sourcePath: relativeTo(root, file), error: message });
      demos.push(record);
    }
  }

  const mergedDemos = mergeExisting
    ? [...preservedDemos, ...demos].sort((a, b) => String(a.sourcePath || a.demo).localeCompare(String(b.sourcePath || b.demo)))
    : demos;
  const mergedTotals = {
    rounds: 0,
    kills: 0,
    playerTeamEvents: 0,
    itemPurchases: 0,
    itemPickups: 0,
    itemEquips: 0,
    itemDrops: 0,
    snapshots: 0
  };
  let mergedTotalMs = 0;
  for (const entry of mergedDemos) {
    if (entry.status !== 'ok' || !entry.counts) continue;
    for (const key of Object.keys(mergedTotals)) {
      mergedTotals[key] += entry.counts[key] || 0;
    }
    mergedTotalMs += entry.timings?.totalMs || 0;
  }
  const mergedErrors = mergedDemos
    .filter(entry => entry.status === 'error')
    .map(entry => ({
      demo: entry.demo,
      sourcePath: entry.sourcePath,
      error: entry.error
    }));
  const index = {
    schema: SCHEMA,
    generatedAt: new Date().toISOString(),
    generator: {
      script: 'scripts/vision-demo-groundtruth.js',
      module: 'src/lib/visionGroundTruth.js',
      parser: parserInfo
    },
    settings: {
      demoDir: relativeTo(root, demoDir),
      outputRoot: relativeTo(root, outDir),
      eventsRequested: REQUESTED_EVENTS,
      tickPropsRequested: SNAPSHOT_TICK_PROPS,
      snapshotPhases: ['freeze_end', 'live'],
      excludesWarmupEvents: true,
      roundTiming:
        'round_start..next round_start; round_end winner/reason; freeze_end; bomb_planted/defused/exploded ticks; score trajectory via shared round-history rules',
      tickPropertyPolicy: 'parseTicks silently omits unknown properties; tickProps.missing records parser gaps'
    },
    links: {
      corpusIndex: linkData.sources.corpusIndex,
      capturesDir: linkData.sources.capturesDir,
      unmatchedCaptures: linkData.unmatchedCaptures,
      demosWithSyntheticSessions: mergedDemos.filter(entry => entry.links?.syntheticSessions?.length).length,
      demosWithCaptures: mergedDemos.filter(entry => entry.links?.captures?.length).length
    },
    counts: {
      demosRequested: mergeExisting ? mergedDemos.length : files.length,
      parsedThisRun: files.length,
      demos: mergedDemos.length,
      ok: mergedDemos.filter(entry => entry.status === 'ok').length,
      errors: mergedErrors.length,
      ...mergedTotals,
      totalMs: Math.round(mergedTotalMs * 10) / 10
    },
    demos: mergedDemos,
    errors: mergedErrors
  };
  writeJson(indexFilePath, index);
  return { index, outDir };
}

function formatSummary(index, outDir) {
  const parsedNote =
    index.counts.parsedThisRun !== undefined && index.counts.parsedThisRun !== index.counts.demos
      ? ` (${index.counts.parsedThisRun} parsed this run, merged into existing index)`
      : '';
  const lines = [
    `Vision demo ground truth: ${index.counts.ok}/${index.counts.demos} demo(s) parsed${parsedNote}, ` +
      `${index.counts.rounds} rounds, ${index.counts.kills} kills, ` +
      `${index.counts.itemPurchases} purchases, ${index.counts.itemPickups} pickups, ` +
      `${index.counts.itemEquips} equips, ${index.counts.snapshots} snapshots, ` +
      `${index.counts.errors} error(s), ${index.counts.totalMs} ms`
  ];
  for (const demo of index.demos) {
    if (demo.status === 'ok') {
      const gaps = demo.gaps.map(gap => (gap.event ? `${gap.code}:${gap.event}` : gap.code)).join(',');
      lines.push(
        `  OK ${demo.demo} -> ${demo.demoKey} (${demo.map}, ${demo.mode || 'mode?'}, ` +
          `${demo.counts.rounds} rounds, ${demo.counts.kills} kills, ` +
          `${demo.counts.itemPurchases}/${demo.counts.itemPickups}/${demo.counts.itemEquips} item events, ` +
          `${demo.counts.snapshots} snapshots, ${demo.timings.totalMs} ms` +
          `${gaps ? `, gaps: ${gaps}` : ''})`
      );
      if (demo.warnings.length) lines.push(`     warnings: ${demo.warnings.join('; ')}`);
    } else {
      lines.push(`  ERROR ${demo.demo}: ${demo.error}`);
    }
  }
  lines.push(`  index: ${path.join(outDir, 'index.json')}`);
  return lines.join('\n');
}

module.exports = {
  SCHEMA,
  META_SCHEMA,
  ROUNDS_SCHEMA,
  AVAILABILITY_SCHEMA,
  REQUESTED_EVENTS,
  CORE_EXPECTED_EVENTS,
  SNAPSHOT_TICK_PROPS,
  extractDemoGroundTruth,
  writeDemoGroundTruth,
  buildDemoLinks,
  collectDemoFiles,
  summarizeAvailability,
  extractGroundTruthCorpus,
  formatSummary,
  sanitizeDemoKey
};
