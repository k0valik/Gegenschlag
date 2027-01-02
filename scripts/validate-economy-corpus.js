#!/usr/bin/env node
// Economy validation harness for the synthetic GSI corpus + archived real capture.
//
// Feeds demo-derived synthetic GSI fixtures and the real captured dust2 session through the real
// engine (session.replay, session.smooth, and optionally live economy.estimate/forecast/observe),
// compares against independent demo ground truth extracted through src/lib/parserAdapter.js, and
// writes a machine-readable report under gitignored eval/gsi-analysis/. Read-only for demos,
// fixtures and captures; never mutates eval/gsi-corpus or eval/gsi-captures.
//
// Usage:
//   node scripts/validate-economy-corpus.js \
//     [--corpus eval/gsi-corpus] [--real-capture eval/gsi-captures/20261229T210545709Z-e05664] \
//     [--real-demo demos/match730_...dem] [--out-dir eval/gsi-analysis] \
//     [--engine target/debug/gegenschlag-engine] [--ground-truth-dir eval/gsi-analysis/ground-truth] \
//     [--refresh-ground-truth] [--demos <substring,...>] [--skip-live] [--skip-smooth] [--json]
const fs = require('fs');
const http = require('http');
const net = require('net');
const os = require('os');
const path = require('path');
const readline = require('readline');
const { spawn } = require('child_process');
const parserAdapter = require('../src/lib/parserAdapter');
const { isHalfStartRound, roundWinLabel } = require('../src/lib/syntheticGsi');

const ROOT = path.resolve(__dirname, '..');

const KILL_AWARDS = {
  glock: 300,
  usp_silencer: 300,
  usp: 300,
  elite: 300,
  p250: 300,
  tec9: 300,
  fiveseven: 300,
  cz75a: 300,
  deagle: 300,
  revolver: 300,
  mp9: 600,
  mac10: 600,
  mp7: 600,
  mp5sd: 600,
  ump45: 600,
  bizon: 600,
  p90: 300,
  ak47: 300,
  m4a1_silencer: 300,
  m4a1: 300,
  galilar: 300,
  famas: 300,
  ssg08: 300,
  sg556: 300,
  aug: 300,
  scar20: 300,
  g3sg1: 300,
  negev: 300,
  m249: 300,
  nova: 900,
  mag7: 900,
  sawedoff: 900,
  xm1014: 300,
  awp: 100,
  zeus: 100,
  taser: 100,
  zeusx27: 100,
  knife: 1500,
  knife_t: 1500,
  knife_ct: 1500,
  hegrenade: 300,
  inferno: 300,
  molotov: 300,
  incgrenade: 300,
  flashbang: 300,
  smokegrenade: 300,
  decoy: 300,
  planted_c4: 0,
  world: 0,
  '': 0
};
const RIFLE_RE = /^(AK-47|M4A1-S|M4A4|Galil AR|FAMAS|SSG 08|SG 553|AUG|G3SG1|SCAR-20)$/;
const AWP_RE = /^AWP$/;
const PRIMARY_RE =
  /^(AK-47|M4A1-S|M4A4|Galil AR|FAMAS|SSG 08|SG 553|AUG|G3SG1|SCAR-20|AWP|MP9|MAC-10|MP7|MP5-SD|UMP-45|P90|PP-Bizon|Nova|XM1014|MAG-7|Sawed-Off|Negev|M249)$/;
const TEAM_FROM_NUM = { 2: 'T', 3: 'CT' };

function parseArgs(argv) {
  const args = {
    corpus: path.join(ROOT, 'eval', 'gsi-corpus'),
    realCapture: path.join(ROOT, 'eval', 'gsi-captures', '20261229T210545709Z-e05664'),
    realDemo: null,
    outDir: path.join(ROOT, 'eval', 'gsi-analysis'),
    groundTruthDir: null,
    engine: pickEngine(),
    refreshGroundTruth: false,
    demos: null,
    skipLive: false,
    skipSmooth: false,
    skipReplay: false,
    skipObserve: false,
    skipLedgerSmooth: false,
    json: false,
    help: false
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`missing value for ${arg}`);
      return argv[++i];
    };
    if (arg === '--help' || arg === '-h') args.help = true;
    else if (arg === '--corpus') args.corpus = path.resolve(next());
    else if (arg === '--real-capture') args.realCapture = path.resolve(next());
    else if (arg === '--real-demo') args.realDemo = path.resolve(next());
    else if (arg === '--out-dir') args.outDir = path.resolve(next());
    else if (arg === '--ground-truth-dir') args.groundTruthDir = path.resolve(next());
    else if (arg === '--engine') args.engine = path.resolve(next());
    else if (arg === '--refresh-ground-truth') args.refreshGroundTruth = true;
    else if (arg === '--demos')
      args.demos = next()
        .split(',')
        .map(s => s.trim())
        .filter(Boolean);
    else if (arg === '--skip-live') args.skipLive = true;
    else if (arg === '--skip-smooth') args.skipSmooth = true;
    else if (arg === '--skip-replay') args.skipReplay = true;
    else if (arg === '--skip-observe') args.skipObserve = true;
    else if (arg === '--skip-ledger-smooth') args.skipLedgerSmooth = true;
    else if (arg === '--json') args.json = true;
    else throw new Error(`unknown argument: ${arg}`);
  }
  if (!args.groundTruthDir) args.groundTruthDir = path.join(args.outDir, 'ground-truth');
  return args;
}

function pickEngine() {
  for (const rel of ['target/debug/gegenschlag-engine', 'target/release/gegenschlag-engine']) {
    const abs = path.join(ROOT, rel);
    if (fs.existsSync(abs)) return abs;
  }
  return path.join(ROOT, 'target/debug/gegenschlag-engine');
}

function numOrNull(value) {
  if (value === null || value === undefined || value === '') return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
}

function round2(value) {
  return value == null || !Number.isFinite(value) ? null : Number(value.toFixed(2));
}

function sanitizeSlug(text) {
  return String(text)
    .replace(/\.dem$/i, '')
    .replace(/[^A-Za-z0-9_-]+/g, '_')
    .slice(0, 100);
}

function killAwardFor(weapon, isTeamkill) {
  if (isTeamkill) return -300;
  const key = String(weapon || '')
    .toLowerCase()
    .replace(/^weapon_/, '')
    .replace(/[- ]/g, '_');
  if (key === 'knife' || key.startsWith('knife_')) return 1500;
  if (key === 'hkp2000' || key === 'p2000') return 300;
  if (key === 'worldent') return 0;
  return Object.prototype.hasOwnProperty.call(KILL_AWARDS, key) ? KILL_AWARDS[key] : 0;
}

function playerObservedTag(row) {
  const items = row.inventory || [];
  const primary = items.some(i => PRIMARY_RE.test(i));
  const armor = row.armorValue > 0 || row.hasHelmet;
  const equip = row.equipValue;
  if (equip >= 4000 || (primary && armor && equip >= 3500)) return 'full';
  if (equip >= 2000 || (primary && armor)) return 'half';
  if (equip >= 1000 || primary) return 'force';
  return 'eco';
}

function teamStructureTag(players) {
  const n = players.length || 1;
  const prim = players.filter(p => p.inventory.some(i => PRIMARY_RE.test(i)));
  const rifles = players.filter(p => p.inventory.some(i => RIFLE_RE.test(i) || AWP_RE.test(i)));
  const armored = players.filter(p => p.equipValue > 0 && (p.hasHelmet || p.armorValue > 0));
  const avgEquip = players.reduce((s, p) => s + p.equipValue, 0) / n;
  const maxEquip = Math.max(0, ...players.map(p => p.equipValue));
  if (rifles.length >= 4 && armored.length >= 4) return 'full';
  if (rifles.length >= 2 || prim.length >= 3) return 'half';
  if (prim.length >= 2) return 'force';
  if (prim.length === 1 || maxEquip >= 2000 || avgEquip >= 1500) return 'force';
  return 'eco';
}

function startMoneyForRound(round) {
  if (round === 1 || round === 13) return 800;
  if (round >= 25 && (round - 25) % 3 === 0) return 12500;
  return null;
}

function createLossTracker() {
  return { ct: { lastPaid: null, consecutiveWins: 0 }, t: { lastPaid: null, consecutiveWins: 0 } };
}
function previewLoss(state, halfStart) {
  if (halfStart) return 1900;
  if (state.lastPaid == null) return 1400;
  if (state.consecutiveWins === 0) return Math.min(3400, state.lastPaid + 500);
  return Math.max(1400, state.lastPaid - 500 * state.consecutiveWins);
}
function recordLossRound(tracker, roundNumber, winner) {
  const halfReset = isHalfStartRound(roundNumber);
  if (halfReset) {
    tracker.ct = { lastPaid: null, consecutiveWins: 0 };
    tracker.t = { lastPaid: null, consecutiveWins: 0 };
  }
  let ctLossPaid = null;
  let tLossPaid = null;
  if (winner === 'CT') {
    tracker.ct.consecutiveWins += 1;
    const paid = previewLoss(tracker.t, halfReset);
    tracker.t.lastPaid = paid;
    tracker.t.consecutiveWins = 0;
    tLossPaid = paid;
  } else {
    tracker.t.consecutiveWins += 1;
    const paid = previewLoss(tracker.ct, halfReset);
    tracker.ct.lastPaid = paid;
    tracker.ct.consecutiveWins = 0;
    ctLossPaid = paid;
  }
  return { halfReset, ctLossPaid, tLossPaid };
}

function statsBefore(kills, playerId, tick) {
  let killsCount = 0;
  let assists = 0;
  let deaths = 0;
  let headshots = 0;
  for (const k of kills) {
    if (k.tick >= tick) continue;
    if (k.attacker === playerId && !k.teamkill && !k.suicide) {
      killsCount += 1;
      if (k.headshot) headshots += 1;
    }
    if (k.assister === playerId) assists += 1;
    if (k.victim === playerId) deaths += 1;
  }
  return { kills: killsCount, assists, deaths, headshots };
}

// Extract independent per-round ground truth from a demo through parserAdapter.
// All per-player/per-team economy totals are computed at freeze-end (post-buy) tick rows; income and
// end-cash use documented CS2 rules with observed next-round pre-buy where possible.
function extractDemoGroundTruth(demoPath, options = {}) {
  const parser = options.parser || parserAdapter;
  const header = parser.parseHeader(demoPath);
  const playerInfo = parser.parsePlayerInfo(demoPath) || [];
  const events =
    parser.parseEvents(
      demoPath,
      ['begin_new_match', 'round_start', 'round_freeze_end', 'round_end', 'bomb_planted', 'bomb_defused', 'bomb_exploded', 'player_death'],
      ['team_num'],
      ['is_warmup_period']
    ) || [];
  const beginTicks = events
    .filter(e => e.event_name === 'begin_new_match' && !e.is_warmup_period)
    .map(e => numOrNull(e.tick))
    .filter(v => v !== null);
  const matchStart = beginTicks.length ? Math.max(0, ...beginTicks) : 0;
  const live = events
    .filter(e => e && !e.is_warmup_period && numOrNull(e.tick) !== null && numOrNull(e.tick) >= matchStart)
    .map(e => ({ ...e, tick: numOrNull(e.tick) }))
    .sort((a, b) => a.tick - b.tick);
  const starts = live.filter(e => e.event_name === 'round_start').map(e => e.tick);
  const freezeEnds = live.filter(e => e.event_name === 'round_freeze_end');
  const ends = live.filter(e => e.event_name === 'round_end');
  const firstFreeze = freezeEnds.length ? freezeEnds[0].tick : Infinity;
  if (!starts.length || starts[0] > firstFreeze) starts.unshift(matchStart);

  const rounds = [];
  const warnings = [];
  for (let i = 0; i < starts.length; i++) {
    const startTick = starts[i];
    const nextStartTick = i + 1 < starts.length ? starts[i + 1] : null;
    const limit = nextStartTick === null ? Infinity : nextStartTick;
    const freeze = freezeEnds.find(e => e.tick >= startTick && e.tick < limit);
    const freezeTick = freeze ? freeze.tick : startTick;
    // Ignore stray/phantom round_end events that precede the round's freeze_end
    // (some HLTV/pro demos emit a null round_end at tick 1 before the real round).
    const end = ends.find(
      e =>
        e.tick >= startTick &&
        e.tick < limit &&
        e.tick >= freezeTick &&
        (String(e.winner || '').trim() !== '' || String(e.reason || '').trim() !== '')
    );
    if (!end) {
      warnings.push(`round starting at tick ${startTick} has no round_end; skipped`);
      continue;
    }
    rounds.push({
      number: rounds.length + 1,
      startTick,
      freezeEndTick: freezeTick,
      endTick: end.tick,
      nextStartTick,
      winner: String(end.winner || '').toUpperCase() === 'CT' ? 'CT' : String(end.winner || '').toUpperCase() === 'T' ? 'T' : null,
      reason: end.reason ? String(end.reason) : null,
      halfStart: isHalfStartRound(rounds.length + 1)
    });
  }
  const roundOfTick = tick => {
    for (let i = rounds.length - 1; i >= 0; i--) {
      if (tick < rounds[i].startTick) continue;
      if (tick < (rounds[i].nextStartTick ?? Infinity)) return rounds[i].number;
      return null;
    }
    return null;
  };
  const kills = live
    .filter(e => e.event_name === 'player_death')
    .map(e => {
      const attacker = e.attacker_steamid && String(e.attacker_steamid) !== '0' ? String(e.attacker_steamid) : null;
      const victim = e.user_steamid && String(e.user_steamid) !== '0' ? String(e.user_steamid) : null;
      const assister = e.assister_steamid && String(e.assister_steamid) !== '0' ? String(e.assister_steamid) : null;
      const attackerTeam = TEAM_FROM_NUM[e.attacker_team_num] || null;
      const victimTeam = TEAM_FROM_NUM[e.user_team_num] || null;
      const assisterTeam = TEAM_FROM_NUM[e.assister_team_num] || null;
      return {
        tick: e.tick,
        round: roundOfTick(e.tick),
        attacker,
        attackerName: e.attacker_name || null,
        attackerTeam,
        victim,
        victimName: e.user_name || null,
        victimTeam,
        assister,
        assisterName: e.assister_name || null,
        assisterTeam,
        weapon: e.weapon || null,
        headshot: !!e.headshot,
        teamkill: !!(attacker && victim && attackerTeam && victimTeam && attacker !== victim && attackerTeam === victimTeam),
        suicide: !!(attacker && victim && attacker === victim)
      };
    })
    .filter(k => k.round !== null);
  const bombEvents = live
    .filter(e => ['bomb_planted', 'bomb_defused', 'bomb_exploded'].includes(e.event_name))
    .map(e => ({
      tick: e.tick,
      round: roundOfTick(e.tick),
      type: e.event_name.slice(5),
      player: e.user_steamid && String(e.user_steamid) !== '0' ? String(e.user_steamid) : null,
      team: TEAM_FROM_NUM[e.user_team_num] || null,
      site: e.site ?? null
    }))
    .filter(b => b.round !== null);

  const tickSet = new Set();
  for (const r of rounds) {
    tickSet.add(r.freezeEndTick);
    if (r.endTick != null) tickSet.add(Math.max(1, r.endTick - 1));
    if (r.endTick != null) tickSet.add(r.endTick);
  }
  const ticks = [...tickSet].filter(t => Number.isFinite(t) && t >= 0).sort((a, b) => a - b);
  const tickFields = [
    'balance',
    'cash_spent_this_round',
    'current_equip_value',
    'armor_value',
    'has_helmet',
    'has_defuser',
    'inventory',
    'is_alive',
    'team_num',
    'health',
    'user_id'
  ];
  const parsedRows = ticks.length ? parser.parseTicks(demoPath, tickFields, ticks) || [] : [];
  const rowsByTick = new Map();
  for (const row of parsedRows) {
    const id = row.steamid ? String(row.steamid) : null;
    const side = TEAM_FROM_NUM[row.team_num] || null;
    if (!id || !side) continue;
    if (!rowsByTick.has(row.tick)) rowsByTick.set(row.tick, new Map());
    rowsByTick.get(row.tick).set(id, {
      steamid: id,
      name: row.name || null,
      side,
      balance: numOrNull(row.balance) ?? 0,
      cashSpent: numOrNull(row.cash_spent_this_round) ?? 0,
      equipValue: numOrNull(row.current_equip_value) ?? 0,
      armorValue: numOrNull(row.armor_value) ?? 0,
      hasHelmet: !!row.has_helmet,
      hasDefuser: !!row.has_defuser,
      inventory: Array.isArray(row.inventory) ? row.inventory.filter(Boolean) : [],
      alive: row.is_alive !== false && (numOrNull(row.health) ?? 1) > 0,
      health: numOrNull(row.health) ?? 0
    });
  }

  const tracker = createLossTracker();
  const outRounds = [];
  let score = { CT: 0, T: 0 };
  for (let ri = 0; ri < rounds.length; ri++) {
    const r = rounds[ri];
    const next = rounds[ri + 1] || null;
    const rowsFreeze = rowsByTick.get(r.freezeEndTick) || new Map();
    const rowsPreEnd = rowsByTick.get(Math.max(1, r.endTick - 1)) || rowsFreeze;
    const rowsNextFreeze = next ? rowsByTick.get(next.freezeEndTick) || new Map() : new Map();
    const roster = {};
    for (const [id, row] of rowsFreeze.entries()) roster[id] = row;
    const killsRound = kills.filter(k => k.round === r.number);
    for (const k of killsRound) {
      if (!k.attackerTeam && k.attacker) k.attackerTeam = roster[k.attacker]?.side || null;
      if (!k.victimTeam && k.victim) k.victimTeam = roster[k.victim]?.side || null;
      if (!k.assisterTeam && k.assister) k.assisterTeam = roster[k.assister]?.side || null;
    }
    const bombRound = bombEvents.filter(b => b.round === r.number);
    // Round-outcome bomb flags only include events at or before round_end. A planted bomb can
    // still detonate after the last CT dies (after round_end); that late post-round event is kept
    // in bombEvents for diagnostics but is not the round-ending objective.
    const byEnd = ev => ev && ev.tick != null && ev.tick <= r.endTick;
    const plantedEv = bombRound.find(b => b.type === 'planted' && byEnd(b)) || null;
    const defusedEv = bombRound.find(b => b.type === 'defused' && byEnd(b)) || null;
    const explodedEv = bombRound.find(b => b.type === 'exploded' && byEnd(b)) || null;
    for (const b of bombRound) {
      if (!b.team && b.player) b.team = roster[b.player]?.side || null;
    }
    const tDeaths = new Set();
    for (const k of killsRound) if (k.victimTeam === 'T') tDeaths.add(k.victim);
    const tDeathsCount = tDeaths.size;
    if (r.halfStart && r.number > 1) {
      // CS2 GSI team_ct/team_t scores are attached to the current sides; at half/OT start
      // the teams swap sides, so the side-attached scores swap too.
      score = { CT: score.T, T: score.CT };
    }
    const scoreBefore = { ...score };
    const lossUpdate = recordLossRound(tracker, r.number, r.winner);
    if (r.winner === 'CT') score.CT += 1;
    else if (r.winner === 'T') score.T += 1;
    const scoreAfter = { ...score };
    const objectiveWin = r.reason === 'bomb_exploded' || r.reason === 'bomb_defused';
    const teams = {};
    for (const side of ['CT', 'T']) {
      const sideRows = [...rowsFreeze.values()].filter(row => row.side === side);
      const players = {};
      for (const row of sideRows) {
        const id = row.steamid;
        const won = side === r.winner;
        const isPlanter = !!(plantedEv && plantedEv.player === id);
        const isDefuser = !!(defusedEv && defusedEv.player === id);
        const death = killsRound.find(k => k.victim === id && k.tick <= r.endTick);
        const aliveAtEnd = !death;
        const killEventsForPlayer = killsRound.filter(k => k.attacker === id && !k.suicide);
        const killAwards = killEventsForPlayer.reduce((s, k) => s + killAwardFor(k.weapon, k.teamkill), 0);
        const roundKills = killsRound.filter(k => k.attacker === id && !k.teamkill && !k.suicide);
        const lines = [];
        if (won) {
          const winAmount = objectiveWin ? 3500 : 3250;
          lines.push({ code: 'win.round', amount: winAmount });
          if (side === 'CT' && isDefuser) lines.push({ code: 'win.defuser', amount: 300 });
        } else {
          const timeoutZero = side === 'T' && r.reason === 'time_ran_out' && !plantedEv && aliveAtEnd;
          if (timeoutZero) {
            lines.push({ code: 'loss.timeout_zero', amount: 0 });
          } else {
            const lb = side === 'CT' ? lossUpdate.ctLossPaid : lossUpdate.tLossPaid;
            lines.push({ code: 'loss.bonus', amount: lb ?? 0 });
            if (side === 'T' && plantedEv && defusedEv) lines.push({ code: 'loss.t_defused', amount: 600 });
          }
        }
        if (isPlanter) lines.push({ code: 'plant.bonus', amount: 300 });
        if (side === 'CT' && tDeathsCount > 0) lines.push({ code: 'ct.team_kill_bonus', amount: 50 * tDeathsCount });
        if (killAwards !== 0) lines.push({ code: 'kill.awards', amount: killAwards });
        const totalRoundIncome = lines.reduce((s, l) => s + l.amount, 0);
        const roundEndIncome = lines.filter(l => l.code !== 'kill.awards' && l.code !== 'plant.bonus').reduce((s, l) => s + l.amount, 0);
        const lateKills = killsRound.filter(k => k.attacker === id && k.tick >= r.endTick && !k.suicide);
        const lateKillAwards = lateKills.reduce((s, k) => s + killAwardFor(k.weapon, k.teamkill), 0);
        const latePlantBonus = plantedEv && plantedEv.tick >= r.endTick && plantedEv.player === id ? 300 : 0;
        const preEndRow = rowsPreEnd.get(id) || row;
        const predictedNextMoney = Math.min(16000, Math.max(0, preEndRow.balance + lateKillAwards + latePlantBonus + roundEndIncome));
        const nextRow = next ? rowsNextFreeze.get(id) : null;
        const nextPreBuy = nextRow ? nextRow.balance + nextRow.cashSpent : null;
        const nextIsHalfStart = next ? next.halfStart : false;
        const endCashObserved = nextPreBuy != null && !nextIsHalfStart ? nextPreBuy : null;
        players[id] = {
          steamid: id,
          name: row.name,
          side,
          preBuyMoney: row.balance + row.cashSpent,
          postBuyMoney: row.balance,
          spent: row.cashSpent,
          equipValue: row.equipValue,
          inventory: row.inventory,
          armorValue: row.armorValue,
          hasHelmet: row.hasHelmet,
          hasDefuser: row.hasDefuser,
          actualTag: playerObservedTag(row),
          aliveAtEnd,
          roundKills: roundKills.length,
          roundHeadshots: roundKills.filter(k => k.headshot).length,
          killAwards,
          plantBonus: isPlanter ? 300 : 0,
          defuseBonus: side === 'CT' && isDefuser ? 300 : 0,
          totalRoundIncome,
          roundEndIncome,
          lateKillAwards,
          latePlantBonus,
          preEndMoney: preEndRow.balance,
          predictedNextMoney,
          nextPreBuy,
          endCashObserved,
          endCash: endCashObserved != null ? endCashObserved : predictedNextMoney,
          matchStatsBefore: statsBefore(kills, id, r.startTick),
          matchStatsAfter: statsBefore(kills, id, r.endTick)
        };
      }
      const plist = Object.values(players);
      const totals = {
        preBuyMoney: plist.reduce((s, p) => s + p.preBuyMoney, 0),
        postBuyMoney: plist.reduce((s, p) => s + p.postBuyMoney, 0),
        spent: plist.reduce((s, p) => s + p.spent, 0),
        equipValue: plist.reduce((s, p) => s + p.equipValue, 0),
        endCash: plist.reduce((s, p) => s + p.endCash, 0),
        teamIncome: plist.reduce((s, p) => s + p.totalRoundIncome, 0),
        playersKnown: plist.length
      };
      teams[side] = {
        side,
        players,
        totals,
        structureTag: teamStructureTag(plist),
        playerTagVotes: plist.reduce((acc, p) => {
          acc[p.actualTag] = (acc[p.actualTag] || 0) + 1;
          return acc;
        }, {})
      };
    }
    outRounds.push({
      round: r.number,
      halfStart: r.halfStart,
      overtime: r.number >= 25,
      startTick: r.startTick,
      freezeEndTick: r.freezeEndTick,
      endTick: r.endTick,
      nextStartTick: r.nextStartTick,
      winner: r.winner,
      reason: r.reason,
      roundWin: roundWinLabel(r.winner, r.reason),
      planted: !!plantedEv,
      plantedTick: plantedEv ? plantedEv.tick : null,
      planter: plantedEv ? plantedEv.player : null,
      defused: !!defusedEv,
      defusedTick: defusedEv ? defusedEv.tick : null,
      defuser: defusedEv ? defusedEv.player : null,
      exploded: !!explodedEv,
      explodedTick: explodedEv ? explodedEv.tick : null,
      tDeaths: [...tDeaths],
      tDeathsCount,
      lossBonusPaid: { CT: lossUpdate.ctLossPaid, T: lossUpdate.tLossPaid },
      scoreBefore,
      scoreAfter,
      expectedStartMoney: startMoneyForRound(r.number),
      kills: killsRound,
      bombEvents: bombRound,
      teams
    });
  }
  return {
    format: 0,
    generatedBy: 'scripts/validate-economy-corpus.js',
    demo: {
      file: path.basename(demoPath),
      map: header.map || null,
      server: header.server || null,
      patchVersion: header.patchVersion || null,
      rounds: outRounds.length,
      players: playerInfo.map(p => ({ steamid: String(p.steamid), name: p.name || null, team_number: p.team_number ?? null }))
    },
    warnings,
    rounds: outRounds
  };
}

// ---------------------------------------------------------------------------
// Engine protocol client
// ---------------------------------------------------------------------------

function createEngineClient(enginePath, dataDir, extraArgs = []) {
  const child = spawn(enginePath, ['--data-dir', dataDir, '--port', '0', '--no-auth', '--stdio', ...extraArgs], {
    stdio: ['pipe', 'pipe', 'pipe']
  });
  let stderr = '';
  child.stderr.on('data', chunk => {
    stderr += chunk.toString();
  });
  const rl = readline.createInterface({ input: child.stdout });
  let nextId = 1;
  const pending = new Map();
  rl.on('line', line => {
    if (!line.trim()) return;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      for (const { reject } of pending.values()) reject(new Error(`non-JSON engine output: ${line.slice(0, 200)}`));
      pending.clear();
      return;
    }
    if (msg.id != null && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.ok) resolve(msg.result);
      else reject(new Error(`${msg.error?.code || 'ERROR'}: ${msg.error?.message || 'engine error'}`));
    }
  });
  child.on('exit', code => {
    for (const { reject } of pending.values()) reject(new Error(`engine exited ${code}: ${stderr.slice(0, 500)}`));
    pending.clear();
  });
  return {
    request(method, params) {
      const id = nextId++;
      return new Promise((resolve, reject) => {
        pending.set(id, { resolve, reject });
        child.stdin.write(JSON.stringify({ id, method, params: params ?? {} }) + '\n');
      });
    },
    async close() {
      try {
        await this.request('shutdown', {});
      } catch {}
      child.stdin.end();
      await new Promise(resolve => {
        if (child.exitCode !== null) resolve();
        else child.once('exit', resolve);
      });
    }
  };
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

function postGsi(port, body) {
  return new Promise((resolve, reject) => {
    const data = JSON.stringify(body);
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        path: '/',
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'Content-Length': Buffer.byteLength(data) }
      },
      res => {
        let out = '';
        res.on('data', chunk => (out += chunk));
        res.on('end', () => resolve({ status: res.statusCode, body: out }));
      }
    );
    req.on('error', reject);
    req.end(data);
  });
}

async function postWithRetry(port, body, attempts = 50) {
  let lastErr = null;
  for (let i = 0; i < attempts; i++) {
    try {
      return await postGsi(port, body);
    } catch (err) {
      lastErr = err;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
  }
  throw lastErr;
}

// ---------------------------------------------------------------------------
// Ground-truth cache + inputs
// ---------------------------------------------------------------------------

function loadCorpusIndex(corpusDir) {
  return JSON.parse(fs.readFileSync(path.join(corpusDir, 'index.json'), 'utf8'));
}

function selectDemos(index, args) {
  let demos = index.demos.filter(d => d.status === 'ok');
  if (args.demos && args.demos.length) {
    demos = demos.filter(d => args.demos.some(s => d.demo.includes(s) || (d.map || '').includes(s)));
  }
  return demos;
}

function ensureGroundTruth(args, demos) {
  const gtDir = args.groundTruthDir;
  fs.mkdirSync(gtDir, { recursive: true });
  const indexPath = path.join(gtDir, 'index.json');
  let index = { schema: 'economy-validation-ground-truth-v1', demos: [] };
  if (fs.existsSync(indexPath) && !args.refreshGroundTruth) {
    try {
      index = JSON.parse(fs.readFileSync(indexPath, 'utf8'));
    } catch {}
  }
  const bySlug = new Map((index.demos || []).map(d => [d.slug, d]));
  for (const demo of demos) {
    const slug = sanitizeSlug(demo.demo);
    const outPath = path.join(gtDir, `${slug}.json`);
    const cached = bySlug.get(slug);
    const sourcePath = demo.sourcePath;
    if (!args.refreshGroundTruth && cached && fs.existsSync(outPath)) {
      try {
        const stat = fs.statSync(sourcePath);
        if (cached.sourceMtimeMs === stat.mtimeMs && cached.sourceSize === stat.size) continue;
      } catch {}
    }
    const stat = fs.existsSync(sourcePath) ? fs.statSync(sourcePath) : null;
    process.stderr.write(`ground-truth: ${demo.demo} ... `);
    const t0 = Date.now();
    const gt = extractDemoGroundTruth(sourcePath);
    fs.writeFileSync(outPath, JSON.stringify(gt));
    const entry = {
      slug,
      demo: demo.demo,
      sourcePath,
      map: gt.demo.map,
      rounds: gt.rounds.length,
      players: gt.demo.players.length,
      sourceMtimeMs: stat ? stat.mtimeMs : null,
      sourceSize: stat ? stat.size : null,
      elapsedMs: Date.now() - t0
    };
    bySlug.set(slug, entry);
    const existingIdx = (index.demos || []).findIndex(d => d.slug === slug);
    if (existingIdx >= 0) index.demos[existingIdx] = entry;
    else index.demos.push(entry);
    process.stderr.write(`${gt.rounds.length} rounds (${entry.elapsedMs}ms)\n`);
  }
  index.demos = [...bySlug.values()];
  fs.writeFileSync(indexPath, JSON.stringify(index, null, 2) + '\n');
  const result = new Map();
  for (const demo of demos) {
    const slug = sanitizeSlug(demo.demo);
    result.set(slug, JSON.parse(fs.readFileSync(path.join(gtDir, `${slug}.json`), 'utf8')));
  }
  return result;
}

// ---------------------------------------------------------------------------
// Metrics helpers
// ---------------------------------------------------------------------------

function newBandAcc() {
  return { n: 0, maeSum: 0, biasSum: 0, sqSum: 0, covered: 0, intervals: 0, widthSum: 0 };
}
function addBand(acc, truth, band) {
  if (truth == null || !Number.isFinite(truth) || !band || !Number.isFinite(band.point)) return;
  const err = band.point - truth;
  acc.n += 1;
  acc.maeSum += Math.abs(err);
  acc.biasSum += err;
  acc.sqSum += err * err;
  if (Number.isFinite(band.low) && Number.isFinite(band.high) && band.low <= band.high) {
    acc.intervals += 1;
    acc.widthSum += band.high - band.low;
    if (truth >= band.low && truth <= band.high) acc.covered += 1;
  }
}
function summarizeBand(acc) {
  if (!acc.n) return null;
  return {
    n: acc.n,
    mae: round2(acc.maeSum / acc.n),
    bias: round2(acc.biasSum / acc.n),
    rmse: round2(Math.sqrt(acc.sqSum / acc.n)),
    intervalCoverage: acc.intervals ? Number((acc.covered / acc.intervals).toFixed(4)) : null,
    meanIntervalWidth: acc.intervals ? round2(acc.widthSum / acc.intervals) : null
  };
}
function summarizeBandGroup(group) {
  return Object.fromEntries(Object.entries(group).map(([k, acc]) => [k, summarizeBand(acc)]));
}

function gtRoundMap(gt) {
  return new Map(gt.rounds.map(r => [r.round, r]));
}

function bandOf(obj) {
  if (!obj || typeof obj !== 'object') return null;
  if (!Number.isFinite(obj.point)) return null;
  return obj;
}

function valuesEqual(a, b, epsilon = 1e-6) {
  return Math.abs(a - b) <= epsilon;
}

function trackedValue(value) {
  if (value && typeof value === 'object' && !Array.isArray(value) && Object.prototype.hasOwnProperty.call(value, 'value')) {
    return value.value;
  }
  return value;
}

// ---------------------------------------------------------------------------
// Replay evaluation
// ---------------------------------------------------------------------------

function evaluateReplay(sessionId, replay, gt, localSteamId) {
  const gtByRound = gtRoundMap(gt);
  const recordedRounds = replay.rounds.map(r => r.round).sort((a, b) => a - b);
  const gtRounds = gt.rounds.map(r => r.round);
  const missing = gtRounds.filter(r => !recordedRounds.includes(r));
  const extra = recordedRounds.filter(r => !gtByRound.has(r));
  const roundChecks = [];
  const winnerMismatches = [];
  const bombMismatches = [];
  const localIncome = newBandAcc();
  const localIncomeSamples = [];
  const localDeltaSamples = [];
  for (const rec of replay.rounds) {
    const g = gtByRound.get(rec.round);
    if (!g) continue;
    const engineWinner = trackedValue(rec.winner) ?? null;
    if (engineWinner !== (g.winner || null)) {
      winnerMismatches.push({ round: rec.round, engine: engineWinner, demo: g.winner || null });
    }
    const engineBomb = trackedValue(rec.bombState) ?? trackedValue(rec.bomb) ?? null;
    const engineReason = trackedValue(rec.reason) ?? null;
    const gExploded = !!g.exploded;
    const gDefused = !!g.defused;
    const bombOk =
      gExploded === (engineBomb === 'exploded' || engineReason === 'bomb_exploded') &&
      gDefused === (engineBomb === 'defused' || engineReason === 'bomb_defused');
    if (!bombOk) {
      bombMismatches.push({
        round: rec.round,
        engine: { bomb: engineBomb, reason: engineReason },
        demo: { planted: !!g.planted, defused: gDefused, exploded: gExploded, reason: g.reason }
      });
    }
    roundChecks.push(rec.round);
    const player = (rec.players || []).find(p => String(p.steamId || p.steam_id || '') === String(localSteamId));
    const localGt = g.teams && localSteamId ? localGtEntry(g, localSteamId) : null;
    if (player && localGt) {
      const est = trackedValue(player.estimatedNextMoney);
      const truth = localGt.endCash;
      if (Number.isFinite(est) && Number.isFinite(truth)) {
        localIncome.n += 1;
        localIncome.maeSum += Math.abs(est - truth);
        localIncome.biasSum += est - truth;
        localIncome.sqSum += (est - truth) * (est - truth);
        localIncomeSamples.push({ round: rec.round, engine: est, demo: truth });
      }
      const delta = trackedValue(player.observedMoneyDelta);
      if (Number.isFinite(delta)) {
        localDeltaSamples.push({ round: rec.round, delta });
      }
    }
  }
  const observedDeltas = localDeltaSamples.map(s => s.delta);
  return {
    sessionId,
    payloadCount: replay.payloadCount,
    frames: replay.frames?.length ?? null,
    events: replay.events?.length ?? null,
    recordedRounds,
    gtRoundsCount: gtRounds.length,
    missingRounds: missing,
    extraRounds: extra,
    winnerMismatches,
    bombMismatches,
    roundChecks: roundChecks.length,
    summaryRounds: replay.summary?.rounds ?? null,
    postMatchSmoothingSummary: replay.postMatchSmoothing
      ? {
          available: replay.postMatchSmoothing.available,
          method: replay.postMatchSmoothing.method || null,
          roundCount: replay.postMatchSmoothing.roundCount ?? null,
          latestRound: replay.postMatchSmoothing.latestRound?.round ?? null
        }
      : null,
    localEstimatedNextMoney: {
      ...summarizeBand(localIncome),
      samples: localIncomeSamples.slice(0, 8)
    },
    localObservedMoneyDelta: {
      n: observedDeltas.length,
      nonzero: observedDeltas.filter(v => v !== 0).length,
      mean: observedDeltas.length ? round2(observedDeltas.reduce((s, v) => s + v, 0) / observedDeltas.length) : null,
      samples: localDeltaSamples.slice(0, 8)
    },
    snapshot: replay.snapshot
      ? {
          matchRound: replay.snapshot.match?.round?.value ?? null,
          matchPhase: replay.snapshot.match?.phase?.value ?? null,
          localMoney: replay.snapshot.localPlayer?.money?.value ?? null,
          ledgerRounds: replay.snapshot.projection?.ledger?.length ?? null,
          projectionNextRound: replay.snapshot.projection?.nextRound?.roundNumber?.value ?? null,
          economyEstimates: replay.snapshot.economyEstimates?.length ?? 0,
          economyForecasts: replay.snapshot.economyForecasts?.length ?? 0
        }
      : null
  };
}

function localGtEntry(g, localSteamId) {
  for (const side of ['CT', 'T']) {
    const team = g.teams && g.teams[side];
    if (team && team.players && team.players[localSteamId]) return team.players[localSteamId];
  }
  return null;
}

// ---------------------------------------------------------------------------
// Smoothing evaluation
// ---------------------------------------------------------------------------

function evaluateSmoothResult(group, sessionId, side, result, gt, localSteamId, scenario = 'raw_gsi') {
  const gtByRound = gtRoundMap(gt);
  const outByRound = new Map((result.rounds || []).map(r => [r.round, r]));
  const inputByRound = new Map((result.inputs || []).map(r => [r.round, r]));
  const acc = {
    team: {
      pre: newBandAcc(),
      post: newBandAcc(),
      spent: newBandAcc(),
      end: newBandAcc()
    },
    player: {
      pre: newBandAcc(),
      post: newBandAcc(),
      spent: newBandAcc(),
      end: newBandAcc()
    },
    income: { n: 0, exact: 0, maeSum: 0, biasSum: 0, under: 0, over: 0, zeroEstimate: 0 },
    observation: { n: 0, maeSum: 0, biasSum: 0, shiftedToNext: 0 }
  };
  const slices = {
    side: { CT: newBandAcc(), T: newBandAcc() },
    half: { first: newBandAcc(), second: newBandAcc() },
    roundKind: { pistol: newBandAcc(), eco: newBandAcc(), force: newBandAcc(), half: newBandAcc(), full: newBandAcc() },
    outcome: { win: newBandAcc(), loss: newBandAcc() },
    bomb: { none: newBandAcc(), planted: newBandAcc(), exploded: newBandAcc(), defused: newBandAcc() }
  };
  const roundRecords = [];

  for (const g of gt.rounds) {
    const row = outByRound.get(g.round);
    const input = inputByRound.get(g.round);
    if (!row) {
      continue;
    }
    const teamGt = g.teams && g.teams[side];
    if (!teamGt) continue;
    const truth = {
      pre: teamGt.totals.preBuyMoney,
      post: teamGt.totals.postBuyMoney,
      spent: teamGt.totals.spent,
      end: teamGt.totals.endCash
    };
    const pred = {
      pre: bandOf(row.preBuyMoney),
      post: bandOf(row.postBuyMoney),
      spent: bandOf(row.spent),
      end: bandOf(row.endCash)
    };
    for (const key of ['pre', 'post', 'spent', 'end']) addBand(acc.team[key], truth[key], pred[key]);
    addBand(slices.side[side], truth.pre, pred.pre);
    const halfKind = g.halfStart ? (g.round === 1 ? 'first' : 'second') : g.round >= 13 ? 'second' : 'first';
    addBand(slices.half[halfKind], truth.pre, pred.pre);
    const kind = g.halfStart ? 'pistol' : teamGt.structureTag || 'unknown';
    if (slices.roundKind[kind]) addBand(slices.roundKind[kind], truth.pre, pred.pre);
    addBand(slices.outcome[g.winner === side ? 'win' : 'loss'], truth.pre, pred.pre);
    const bombKind = g.exploded ? 'exploded' : g.defused ? 'defused' : g.planted ? 'planted' : 'none';
    addBand(slices.bomb[bombKind], truth.pre, pred.pre);

    // Income derivation comparison (engine input teamIncome vs demo rules-derived team income).
    if (input && Number.isFinite(input.teamIncome)) {
      acc.income.n += 1;
      const diff = input.teamIncome - teamGt.totals.teamIncome;
      acc.income.maeSum += Math.abs(diff);
      acc.income.biasSum += diff;
      if (Math.abs(diff) <= 0.5) acc.income.exact += 1;
      if (diff < -0.5) acc.income.under += 1;
      if (diff > 0.5) acc.income.over += 1;
      if (input.teamIncome === 0 && teamGt.totals.teamIncome !== 0) acc.income.zeroEstimate += 1;
      roundRecords.push({
        round: g.round,
        side,
        teamIncomeEngine: input.teamIncome,
        teamIncomeDemo: teamGt.totals.teamIncome,
        teamIncomeDiff: diff
      });
    }

    // Local player bands (only when the known local player belongs to this side and was observed).
    const localGt = localSteamId ? teamGt.players?.[localSteamId] : null;
    const players = Array.isArray(row.players) ? row.players : [];
    if (localGt && players.length) {
      const match = players.find(p => String(p.playerId || '') === String(localSteamId)) || null;
      if (match) {
        addBand(acc.player.pre, localGt.preBuyMoney, bandOf(match.preBuyMoney));
        addBand(acc.player.post, localGt.postBuyMoney, bandOf(match.postBuyMoney));
        addBand(acc.player.spent, localGt.spent, bandOf(match.spent));
        addBand(acc.player.end, localGt.endCash, bandOf(match.endCash));
      }
    }

    // Raw local observation alignment: compare first_live raw observation in inputs to local demo
    // post-buy money for this round (and next round for shift diagnostics).
    if (input && Array.isArray(input.playerObservations) && localSteamId) {
      const obs = input.playerObservations.find(o => String(o.playerId || '') === String(localSteamId));
      if (obs && Number.isFinite(obs.postBuyMoney)) {
        const localObsGt = teamGt.players?.[localSteamId] || localGt;
        if (localObsGt && localObsGt.side === side) {
          acc.observation.n += 1;
          const diff = obs.postBuyMoney - localObsGt.postBuyMoney;
          acc.observation.maeSum += Math.abs(diff);
          acc.observation.biasSum += diff;
          const nextGt = gtByRound.get(g.round + 1)?.teams?.[side]?.players?.[localSteamId];
          if (!valuesEqual(diff, 0) && nextGt && valuesEqual(obs.postBuyMoney, nextGt.postBuyMoney)) {
            acc.observation.shiftedToNext += 1;
          }
        }
      }
    }
  }
  return {
    sessionId,
    scenario,
    side,
    method: result.method,
    version: result.version,
    playerMode: result.playerMode,
    exactPlayerCaps: result.exactPlayerCaps,
    knownPlayers: result.knownPlayers,
    unknownSlots: result.unknownSlots,
    distinctKnownPlayers: result.distinctKnownPlayers,
    causalPriorSource: result.causalPriorSource ?? null,
    roundsReturned: result.rounds?.length ?? 0,
    gtRounds: gt.rounds.length,
    missingRounds: result.availableRounds
      ? gt.rounds.map(r => r.round).filter(r => !result.availableRounds.includes(r))
      : gt.rounds.map(r => r.round),
    segments: (result.segments || []).map(s => ({
      index: s.index,
      fromRound: s.fromRound,
      toRound: s.toRound,
      roundCount: s.roundCount,
      playerMode: s.playerMode,
      method: s.method,
      knownPlayers: s.knownPlayers,
      unknownSlots: s.unknownSlots
    })),
    evidence: result.evidence || null,
    team: summarizeBandGroup(acc.team),
    player: summarizeBandGroup(acc.player),
    slices: {
      side: summarizeBandGroup(slices.side),
      half: summarizeBandGroup(slices.half),
      roundKind: summarizeBandGroup(slices.roundKind),
      outcome: summarizeBandGroup(slices.outcome),
      bomb: summarizeBandGroup(slices.bomb)
    },
    income: {
      n: acc.income.n,
      exact: acc.income.exact,
      exactRate: acc.income.n ? Number((acc.income.exact / acc.income.n).toFixed(4)) : null,
      mae: acc.income.n ? round2(acc.income.maeSum / acc.income.n) : null,
      bias: acc.income.n ? round2(acc.income.biasSum / acc.income.n) : null,
      under: acc.income.under,
      over: acc.income.over,
      zeroEstimate: acc.income.zeroEstimate,
      samples: roundRecords.sort((a, b) => Math.abs(b.teamIncomeDiff) - Math.abs(a.teamIncomeDiff)).slice(0, 6)
    },
    observationAlignment: {
      n: acc.observation.n,
      mae: acc.observation.n ? round2(acc.observation.maeSum / acc.observation.n) : null,
      bias: acc.observation.n ? round2(acc.observation.biasSum / acc.observation.n) : null,
      shiftedToNextRound: acc.observation.shiftedToNext
    },
    unknowns: result.unknowns || [],
    assumptions: result.assumptions || []
  };
}

// ---------------------------------------------------------------------------
// Live path (listener + active session estimate/forecast/observe)
// ---------------------------------------------------------------------------

function effectiveRoundNumberForPayload(raw) {
  const map = raw && typeof raw === 'object' ? raw.map : null;
  const round = raw && typeof raw === 'object' ? raw.round : null;
  const mapRound = map ? numOrNull(map.round) : null;
  const mapPhase = map && typeof map.phase === 'string' ? map.phase : null;
  const roundPhase = round && typeof round.phase === 'string' ? round.phase : null;
  if (mapRound === null) return null;
  if (mapPhase === 'warmup') return null;
  if (mapPhase === 'gameover') return mapRound >= 1 ? mapRound : null;
  if (roundPhase === 'over') return mapRound >= 1 ? mapRound : null;
  if (roundPhase === 'freezetime' || roundPhase === 'live') return mapRound + 1;
  return mapRound >= 1 ? mapRound : null;
}

function selectLivePayloads(entries) {
  // Keep a compact deterministic subset per round: first live payload (post-buy), first payload
  // where bomb becomes planted/defused/exploded, and first over/gameover payload with a winner.
  // This mirrors the persisted-session evaluation cadence (live + over per round) while retaining
  // public bomb transitions that matter for income/forecast context.
  const byRound = new Map();
  const ensure = rn => {
    if (!byRound.has(rn)) {
      byRound.set(rn, {
        round: rn,
        live: null,
        bomb: null,
        over: null,
        overIdx: null,
        liveIdx: null,
        bombIdx: null
      });
    }
    return byRound.get(rn);
  };
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    const raw = entry && entry.raw && typeof entry.raw === 'object' ? entry.raw : entry;
    if (!raw || typeof raw !== 'object') continue;
    const rn = effectiveRoundNumberForPayload(raw);
    if (rn === null || rn < 1) continue;
    const rec = ensure(rn);
    const round = raw.round && typeof raw.round === 'object' ? raw.round : {};
    const phase = typeof round.phase === 'string' ? round.phase : null;
    const map = raw.map && typeof raw.map === 'object' ? raw.map : {};
    const mapPhase = typeof map.phase === 'string' ? map.phase : null;
    const winner = typeof round.win_team === 'string' && round.win_team ? round.win_team : null;
    if (phase === 'live' && rec.live === null) {
      // Prefer the first live payload with a player state if available; fall back to any live.
      if (raw.player || rec.liveIdx === null) {
        rec.live = entry;
        rec.liveIdx = i;
      }
    }
    const bomb = typeof round.bomb === 'string' ? round.bomb : null;
    if (bomb && bomb !== 'none' && rec.bomb === null) {
      rec.bomb = entry;
      rec.bombIdx = i;
    }
    if ((phase === 'over' && winner) || (mapPhase === 'gameover' && winner)) {
      if (rec.over === null || (mapPhase === 'gameover' && raw.player)) {
        rec.over = entry;
        rec.overIdx = i;
      }
    }
  }
  const ordered = [];
  const rounds = [...byRound.values()].sort((a, b) => a.round - b.round);
  for (const rec of rounds) {
    const picks = [
      { kind: 'live', entry: rec.live, idx: rec.liveIdx },
      { kind: 'bomb', entry: rec.bomb, idx: rec.bombIdx },
      { kind: 'over', entry: rec.over, idx: rec.overIdx }
    ]
      .filter(p => p.entry && p.idx !== null)
      .sort((a, b) => a.idx - b.idx);
    for (const p of picks) ordered.push({ round: rec.round, kind: p.kind, entry: p.entry });
  }
  return ordered;
}

function observationBatchesForRound(gtRound, sessionId) {
  const batches = [];
  if (!gtRound) return batches;
  // Objective flags only when the event happened by round end; late post-round
  // bomb events (e.g. after elimination) are not objective wins.
  const byEnd = tick => tick != null && gtRound.endTick != null && tick <= gtRound.endTick;
  const outcome = {
    type: 'roundOutcome',
    winner: gtRound.winner || undefined,
    reason: gtRound.reason || undefined,
    planted: gtRound.planted,
    defused: byEnd(gtRound.defusedTick) && gtRound.defused,
    exploded: byEnd(gtRound.explodedTick) && gtRound.exploded,
    planterId: gtRound.planter || undefined,
    defuserId: gtRound.defuser || undefined,
    source: 'gsi',
    confidence: 1.0
  };
  batches.push({
    batchId: `${sessionId}-outcome-r${gtRound.round}`,
    round: gtRound.round,
    moment: 'round_end',
    observedAtMs: 1767225600000 + gtRound.round * 1000,
    source: 'gsi',
    channel: 'public',
    confidence: 1.0,
    observations: [outcome]
  });
  const kills = (gtRound.kills || []).map(k => ({
    type: 'kill',
    attackerId: k.attacker || undefined,
    attackerName: k.attackerName || undefined,
    attackerSide: k.attackerTeam || undefined,
    victimId: k.victim || undefined,
    victimName: k.victimName || undefined,
    victimSide: k.victimTeam || undefined,
    weapon: k.weapon || undefined,
    headshot: Boolean(k.headshot),
    teamkill: Boolean(k.teamkill),
    suicide: Boolean(k.suicide),
    source: 'vision',
    confidence: 0.95
  }));
  if (kills.length) {
    batches.push({
      batchId: `${sessionId}-kills-r${gtRound.round}`,
      round: gtRound.round,
      moment: 'live',
      observedAtMs: 1767225600000 + gtRound.round * 1000 + 100,
      source: 'vision',
      channel: 'killfeed',
      confidence: 0.95,
      observations: kills
    });
  }
  return batches;
}

function metricValue(estimate, key) {
  const m = estimate && estimate.metrics && estimate.metrics[key];
  if (!m || !Number.isFinite(m.point)) return null;
  return m;
}

async function runLivePathForDemo(spec, args) {
  const { demo, sessionId, gt, localSteamId, payloadFile } = spec;
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-econ-live-'));
  const port = await getFreePort();
  const child = spawn(args.engine, ['--data-dir', dataDir, '--port', String(port), '--no-auth', '--stdio'], {
    stdio: ['pipe', 'pipe', 'pipe']
  });
  const cleanup = async () => {
    try {
      child.kill('SIGTERM');
    } catch {}
    await new Promise(resolve => setTimeout(resolve, 50));
    if (child.exitCode === null) {
      try {
        child.kill('SIGKILL');
      } catch {}
    }
    fs.rmSync(dataDir, { recursive: true, force: true });
  };
  let stderr = '';
  child.stderr.on('data', chunk => (stderr += chunk.toString()));
  const rl = readline.createInterface({ input: child.stdout });
  let nextId = 1;
  const pending = new Map();
  rl.on('line', line => {
    if (!line.trim()) return;
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      for (const { reject } of pending.values()) reject(new Error(`non-JSON engine output: ${line.slice(0, 200)}`));
      pending.clear();
      return;
    }
    if (msg.id != null && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.ok) resolve(msg.result);
      else reject(new Error(`${msg.error?.code || 'ERROR'}: ${msg.error?.message || 'engine error'}`));
    }
  });
  const request = (method, params) => {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      child.stdin.write(JSON.stringify({ id, method, params: params ?? {} }) + '\n');
    });
  };
  const entries = fs
    .readFileSync(payloadFile, 'utf8')
    .split(/\r?\n/)
    .filter(l => l.trim())
    .map(l => JSON.parse(l));
  const picks = selectLivePayloads(entries);
  const gtByRound = new Map(gt.rounds.map(r => [r.round, r]));
  const result = {
    demo: demo.demo,
    sessionId,
    map: demo.map,
    rounds: gt.rounds.length,
    payloadsFed: 0,
    selectedPayloads: picks.length,
    liveEstimates: [],
    overForecasts: [],
    liveForecasts: [],
    observeUpdates: 0,
    errors: []
  };
  const estimateAcc = {
    ownTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() },
    enemyTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() },
    localPlayer: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() }
  };
  const forecastAcc = {
    ownTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() },
    enemyTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() }
  };
  const liveForecastAcc = {
    ownTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() },
    enemyTeam: { pre: newBandAcc(), post: newBandAcc(), spent: newBandAcc(), equip: newBandAcc() }
  };
  const strategyAcc = {
    ownTeam: {},
    enemyTeam: {},
    localPlayer: {}
  };
  const strategyRoundCounts = { ownTeam: {}, enemyTeam: {}, localPlayer: {} };
  const ensureStrategy = (subject, strategy) => {
    if (!strategyAcc[subject][strategy]) {
      strategyAcc[subject][strategy] = {
        pre: newBandAcc(),
        post: newBandAcc(),
        spent: newBandAcc(),
        equip: newBandAcc()
      };
    }
    return strategyAcc[subject][strategy];
  };
  let lastObservationSummary = null;
  let lastAdaptivePolicy = null;
  let lastObservedPayloadCount = 0;

  async function waitProcessed(expectedCount) {
    const until = Date.now() + 10000;
    for (;;) {
      const state = await request('economy.getState', {});
      const pc = state?.gsi?.payloadCount ?? 0;
      if (pc >= expectedCount) return state;
      if (Date.now() > until) throw new Error(`timeout waiting for payload ${expectedCount} (at ${pc})`);
      await new Promise(resolve => setTimeout(resolve, 15));
    }
  }

  let firstSide = null;
  try {
    for (const pick of picks) {
      const raw = pick.entry.raw && typeof pick.entry.raw === 'object' ? pick.entry.raw : pick.entry;
      // Avoid re-posting identical object with auth; no-auth listener accepts raw payload directly.
      const response = await postWithRetry(port, raw);
      if (response.status !== 200) {
        result.errors.push({ round: pick.round, kind: pick.kind, status: response.status, body: String(response.body).slice(0, 200) });
        continue;
      }
      lastObservedPayloadCount += 1;
      result.payloadsFed += 1;
      const state = await waitProcessed(lastObservedPayloadCount);
      const liveSide = state?.localPlayer?.side?.value || null;
      if (!firstSide && liveSide) firstSide = liveSide;
      const g = gtByRound.get(pick.round);
      if (!g) continue;
      if (pick.kind === 'live') {
        try {
          const estResp = await request('economy.estimate', {
            subjects: ['ownTeam', 'enemyTeam', 'localPlayer']
          });
          const estBySubject = {};
          for (const subject of ['ownTeam', 'enemyTeam', 'localPlayer']) {
            const est = estResp.estimates.find(
              e => e.subject?.kind === subject || e.subject === subject || JSON.stringify(e.subject).includes(subject)
            );
            estBySubject[subject] = est || null;
          }
          const resolveEstimate = (subject, est) => {
            if (!est) return null;
            const resolved = est.resolved || {};
            const side = resolved.side || null;
            if (subject === 'localPlayer') {
              if (!localSteamId) return null;
              const gtEntry = localGtEntry(g, localSteamId);
              return {
                gt: gtEntry
                  ? {
                      pre: gtEntry.preBuyMoney,
                      post: gtEntry.postBuyMoney,
                      spent: gtEntry.spent,
                      equip: gtEntry.equipValue,
                      end: gtEntry.endCash
                    }
                  : null,
                side
              };
            }
            if (!side) return null;
            const teamGt = g.teams?.[side];
            return teamGt
              ? {
                  gt: {
                    pre: teamGt.totals.preBuyMoney,
                    post: teamGt.totals.postBuyMoney,
                    spent: teamGt.totals.spent,
                    equip: teamGt.totals.equipValue,
                    end: teamGt.totals.endCash
                  },
                  side
                }
              : null;
          };
          for (const subject of ['ownTeam', 'enemyTeam', 'localPlayer']) {
            const est = estBySubject[subject];
            const target = resolveEstimate(subject, est);
            if (!est || !target || !target.gt) continue;
            const strategy = est.versions?.strategyId || est.method || 'unknown';
            strategyRoundCounts[subject][strategy] = (strategyRoundCounts[subject][strategy] || 0) + 1;
            const strat = ensureStrategy(subject, strategy);
            const preBand = bandOf(metricValue(est, 'preBuyMoney'));
            const postBand = bandOf(metricValue(est, 'postBuyMoney'));
            const spentBand = bandOf(metricValue(est, 'spent'));
            const equipBand = bandOf(metricValue(est, 'equipValue'));
            addBand(estimateAcc[subject].pre, target.gt.pre, preBand);
            addBand(estimateAcc[subject].post, target.gt.post, postBand);
            addBand(estimateAcc[subject].spent, target.gt.spent, spentBand);
            addBand(estimateAcc[subject].equip, target.gt.equip, equipBand);
            addBand(strat.pre, target.gt.pre, preBand);
            addBand(strat.post, target.gt.post, postBand);
            addBand(strat.spent, target.gt.spent, spentBand);
            addBand(strat.equip, target.gt.equip, equipBand);
            result.liveEstimates.push({
              round: pick.round,
              subject,
              side: target.side,
              estimatedRound: estResp.round ?? null,
              strategyId: strategy,
              method: est.method || null,
              pre: round2(preBand?.point),
              preGt: target.gt.pre,
              post: round2(postBand?.point),
              postGt: target.gt.post,
              spent: round2(spentBand?.point),
              spentGt: target.gt.spent,
              equip: round2(equipBand?.point),
              equipGt: target.gt.equip
            });
          }
          // Live forecast for next round while current outcome is still unknown (speculative/calibrated).
          try {
            const fc = await request('economy.forecast', {
              subjects: ['ownTeam', 'enemyTeam'],
              options: { horizon: 1 }
            });
            const nextGt = gtByRound.get(g.round + 1);
            if (nextGt) {
              for (const f of fc.forecasts || []) {
                const side = f.resolved?.side;
                const teamGt = side ? nextGt.teams?.[side] : null;
                if (!teamGt) continue;
                const subject = f.subject?.kind === 'ownTeam' || JSON.stringify(f.subject).includes('ownTeam') ? 'ownTeam' : 'enemyTeam';
                const expected = f.expected || null;
                const pre = bandOf(metricValue(expected, 'nextRoundPreBuyMoney') || metricValue(expected, 'nextPreBuyMoney'));
                const post = bandOf(metricValue(expected, 'nextRoundPostBuyMoney'));
                const spent = bandOf(metricValue(expected, 'nextRoundSpent'));
                const equip = bandOf(metricValue(expected, 'nextRoundEquipValue'));
                addBand(liveForecastAcc[subject].pre, teamGt.totals.preBuyMoney, pre);
                addBand(liveForecastAcc[subject].post, teamGt.totals.postBuyMoney, post);
                addBand(liveForecastAcc[subject].spent, teamGt.totals.spent, spent);
                addBand(liveForecastAcc[subject].equip, teamGt.totals.equipValue, equip);
                result.liveForecasts.push({
                  round: pick.round,
                  targetRound: f.targetRound ?? g.round + 1,
                  subject,
                  side,
                  branches: (f.branches || []).length,
                  expectedPre: pre ? round2(pre.point) : null,
                  expectedPreGt: teamGt.totals.preBuyMoney
                });
              }
            }
          } catch (err) {
            result.errors.push({ round: pick.round, kind: 'liveForecast', error: err.message });
          }
        } catch (err) {
          result.errors.push({ round: pick.round, kind: 'estimate', error: err.message });
        }
      } else if (pick.kind === 'over') {
        // Feed GT-derived outcome/killfeed observations for this completed round (observe path).
        if (!args.skipObserve) {
          try {
            const batches = observationBatchesForRound(g, sessionId);
            if (batches.length) {
              const obs = await request('economy.observe', { batches });
              result.observeUpdates += obs.updatesScored || 0;
              if (obs.summary) lastObservationSummary = obs.summary;
              if (obs.adaptivePolicy) lastAdaptivePolicy = obs.adaptivePolicy;
            }
          } catch (err) {
            result.errors.push({ round: pick.round, kind: 'observe', error: err.message });
          }
        }
        // Forecast after observed outcome (next round).
        try {
          const fc = await request('economy.forecast', {
            subjects: ['ownTeam', 'enemyTeam'],
            options: { horizon: 1 }
          });
          const nextGt = gtByRound.get(g.round + 1);
          if (nextGt) {
            for (const f of fc.forecasts || []) {
              const side = f.resolved?.side;
              const teamGt = side ? nextGt.teams?.[side] : null;
              if (!teamGt) continue;
              const subject = JSON.stringify(f.subject).includes('ownTeam') ? 'ownTeam' : 'enemyTeam';
              const expected = f.expected || null;
              const pre = bandOf(metricValue(expected, 'nextRoundPreBuyMoney') || metricValue(expected, 'nextPreBuyMoney'));
              const post = bandOf(metricValue(expected, 'nextRoundPostBuyMoney'));
              const spent = bandOf(metricValue(expected, 'nextRoundSpent'));
              const equip = bandOf(metricValue(expected, 'nextRoundEquipValue'));
              addBand(forecastAcc[subject].pre, teamGt.totals.preBuyMoney, pre);
              addBand(forecastAcc[subject].post, teamGt.totals.postBuyMoney, post);
              addBand(forecastAcc[subject].spent, teamGt.totals.spent, spent);
              addBand(forecastAcc[subject].equip, teamGt.totals.equipValue, equip);
              result.overForecasts.push({
                round: pick.round,
                targetRound: f.targetRound ?? g.round + 1,
                subject,
                side,
                branches: (f.branches || []).length,
                expectedPre: pre ? round2(pre.point) : null,
                expectedPreGt: teamGt.totals.preBuyMoney
              });
            }
          }
        } catch (err) {
          result.errors.push({ round: pick.round, kind: 'forecast', error: err.message });
        }
      }
    }
  } catch (err) {
    result.errors.push({ fatal: err.message });
  } finally {
    try {
      await request('shutdown', {});
    } catch {}
    child.stdin.end();
    await new Promise(resolve => {
      if (child.exitCode !== null) resolve();
      else child.once('exit', resolve);
    });
    await cleanup();
  }
  return {
    demo: result.demo,
    sessionId: result.sessionId,
    map: result.map,
    rounds: result.rounds,
    selectedPayloads: result.selectedPayloads,
    payloadsFed: result.payloadsFed,
    firstSide,
    observeUpdates: result.observeUpdates,
    observationSummary: lastObservationSummary,
    adaptivePolicy: lastAdaptivePolicy,
    strategyRoundCounts,
    errors: result.errors,
    estimate: Object.fromEntries(Object.entries(estimateAcc).map(([subject, group]) => [subject, summarizeBandGroup(group)])),
    byStrategy: Object.fromEntries(
      Object.entries(strategyAcc).map(([subject, strategies]) => [
        subject,
        Object.fromEntries(Object.entries(strategies).map(([strategy, group]) => [strategy, summarizeBandGroup(group)]))
      ])
    ),
    forecastAfterOutcome: Object.fromEntries(Object.entries(forecastAcc).map(([subject, group]) => [subject, summarizeBandGroup(group)])),
    forecastLiveUnknownOutcome: Object.fromEntries(
      Object.entries(liveForecastAcc).map(([subject, group]) => [subject, summarizeBandGroup(group)])
    ),
    sampleEstimates: result.liveEstimates.slice(0, 8),
    sampleForecasts: result.overForecasts.slice(0, 6)
  };
}

// ---------------------------------------------------------------------------
// Main orchestration
// ---------------------------------------------------------------------------

async function main() {
  const args = parseArgs(process.argv.slice(2));
  if (args.help) {
    console.log(
      'Usage: node scripts/validate-economy-corpus.js [--corpus dir] [--real-capture dir] [--real-demo file] [--out-dir dir] [--engine path] [--ground-truth-dir dir] [--refresh-ground-truth] [--demos a,b] [--skip-live] [--skip-smooth] [--skip-replay] [--skip-observe] [--skip-ledger-smooth] [--json]'
    );
    return;
  }
  if (args.skipObserve === undefined) args.skipObserve = false;
  const corpusIndex = loadCorpusIndex(args.corpus);
  const demos = selectDemos(corpusIndex, args);
  if (!fs.existsSync(args.engine)) throw new Error(`engine binary not found: ${args.engine}`);

  const specs = [];
  for (const demo of demos) {
    const fixtureDir = path.resolve(args.corpus, demo.fixture);
    const meta = JSON.parse(fs.readFileSync(path.join(fixtureDir, 'meta.json'), 'utf8'));
    specs.push({
      demo,
      kind: 'synthetic',
      sessionId: meta.sessionId,
      fixtureDir,
      payloadFile: path.join(fixtureDir, 'payloads.ndjson'),
      localSteamId: meta.localSteamId ? String(meta.localSteamId) : null,
      side: meta.side || null
    });
  }
  // Archived real capture pair (dedup if its demo already selected; real capture has its own session).
  if (fs.existsSync(args.realCapture)) {
    let realDemoPath = args.realDemo;
    const matchLinkPath = path.join(args.realCapture, 'match-link.json');
    if (!realDemoPath && fs.existsSync(matchLinkPath)) {
      try {
        const link = JSON.parse(fs.readFileSync(matchLinkPath, 'utf8'));
        if (link.demo && fs.existsSync(path.resolve(ROOT, link.demo))) realDemoPath = path.resolve(ROOT, link.demo);
      } catch {}
    }
    if (!realDemoPath) {
      const candidate = path.join(ROOT, 'demos', 'match730_003862422159674572850_1176476364_445.dem');
      if (fs.existsSync(candidate)) realDemoPath = candidate;
    }
    if (realDemoPath && fs.existsSync(realDemoPath)) {
      const realMeta = JSON.parse(fs.readFileSync(path.join(args.realCapture, 'meta.json'), 'utf8'));
      const realSlug = sanitizeSlug(path.basename(realDemoPath));
      const realDemoRecord = {
        demo: path.basename(realDemoPath),
        sourcePath: realDemoPath,
        map: realMeta.mapName,
        mode: realMeta.mode,
        fixture: realCaptureRelativeToCorpus(args.realCapture, args.corpus),
        localSteamId: realMeta.localSteamId,
        sessionId: realMeta.sessionId
      };
      const already = demos.find(d => sanitizeSlug(d.demo) === realSlug);
      if (!already) demos.push(realDemoRecord);
      specs.push({
        demo: realDemoRecord,
        kind: 'real',
        sessionId: realMeta.sessionId,
        fixtureDir: args.realCapture,
        payloadFile: path.join(args.realCapture, 'payloads.ndjson'),
        localSteamId: realMeta.localSteamId ? String(realMeta.localSteamId) : null,
        side: realMeta.side || null,
        realSlug
      });
    }
  }

  // Ground truth for all demos (synthetic + real demo).
  const gtDemos = demos.map(d => ({
    demo: d.demo,
    sourcePath: d.sourcePath
  }));
  const gtBySlug = ensureGroundTruth(args, gtDemos);

  const workDir = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-econ-validate-'));
  const sessionsDir = path.join(workDir, 'sessions');
  fs.mkdirSync(sessionsDir, { recursive: true });
  for (const spec of specs) {
    const dest = path.join(sessionsDir, spec.sessionId);
    fs.cpSync(spec.fixtureDir, dest, { recursive: true });
    // Keep only files the engine reads; never write into original fixtures.
    for (const extra of ['synthetic.json', 'match-link.json', 'gegenschlag.log', 'events.ndjson', 'latest.json']) {
      const p = path.join(dest, extra);
      if (fs.existsSync(p)) fs.rmSync(p, { recursive: true, force: true });
    }
    const metaPath = path.join(dest, 'meta.json');
    if (fs.existsSync(metaPath)) {
      const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
      meta.sessionId = spec.sessionId;
      fs.writeFileSync(metaPath, JSON.stringify(meta, null, 2) + '\n');
    }
  }

  // Ledger-enriched session copies: inject demo-ground-truth outcome + killfeed observation
  // batches (perfect observer/vision style) to exercise observation ingestion -> ledger ->
  // income derivation -> smoothing. Label clearly as synthetic observations.
  const ledgerSpecs = [];
  if (!args.skipSmooth && !args.skipLedgerSmooth) {
    for (const spec of specs) {
      const gt = gtBySlug.get(sanitizeSlug(spec.demo.demo));
      if (!gt) continue;
      const enrichedId = `${spec.sessionId}-ledger`;
      const dest = path.join(sessionsDir, enrichedId);
      fs.cpSync(path.join(sessionsDir, spec.sessionId), dest, { recursive: true });
      const metaPath = path.join(dest, 'meta.json');
      const meta = JSON.parse(fs.readFileSync(metaPath, 'utf8'));
      meta.sessionId = enrichedId;
      fs.writeFileSync(metaPath, JSON.stringify(meta, null, 2) + '\n');
      const batches = [];
      for (const gRound of gt.rounds) {
        batches.push(...observationBatchesForRound(gRound, enrichedId));
      }
      fs.writeFileSync(
        path.join(dest, 'observations.ndjson'),
        batches.map(b => JSON.stringify(b)).join('\n') + (batches.length ? '\n' : '')
      );
      ledgerSpecs.push({ spec, sessionId: enrichedId, gt, batchCount: batches.length });
    }
  }

  const report = {
    schema: 'economy-corpus-validation-v1',
    generatedAt: new Date().toISOString(),
    engine: path.relative(ROOT, args.engine),
    synthetic: true,
    inputs: {
      corpus: path.relative(ROOT, args.corpus),
      realCapture: fs.existsSync(args.realCapture) ? path.relative(ROOT, args.realCapture) : null,
      demos: specs.map(s => ({ demo: s.demo.demo, kind: s.kind, sessionId: s.sessionId, map: s.demo.map }))
    },
    coverage: summarizeCoverage(specs.map(s => ({ spec: s, gt: gtBySlug.get(sanitizeSlug(s.demo.demo)) }))),
    groundTruth: {
      note:
        'Demo ground truth extracted independently through src/lib/parserAdapter.js (freeze-end tick rows + events). ' +
        'Synthetic payloads are derived from demo ticks/events, so local-player raw observations matching demo freeze-end ' +
        'values measure alignment/fidelity, not independent prediction accuracy. Enemy/team ground truth is independent of ' +
        'what a local-player GSI stream exposes.',
      demos: specs.map(s => {
        const gt = gtBySlug.get(sanitizeSlug(s.demo.demo));
        return {
          demo: s.demo.demo,
          kind: s.kind,
          map: gt?.demo?.map || null,
          rounds: gt?.rounds?.length || 0,
          warnings: gt?.warnings || []
        };
      })
    },
    ledgerEnriched: {
      enabled: !args.skipSmooth && !args.skipLedgerSmooth,
      note:
        'Synthetic observation batches (roundOutcome + killfeed kills) built from demo ground truth and ' +
        'ingested through session.smooth ledger path only; not present in raw synthetic fixtures or real capture.',
      sessions: ledgerSpecs.map(x => ({
        demo: x.spec.demo.demo,
        kind: x.spec.kind,
        sessionId: x.sessionId,
        batches: x.batchCount
      }))
    },
    replay: [],
    smoothing: [],
    live: [],
    protocolChecks: null
  };

  // Replay + smooth evaluation over persisted session copy.
  if (!args.skipReplay || !args.skipSmooth) {
    const client = createEngineClient(args.engine, workDir);
    try {
      for (const spec of specs) {
        const slug = sanitizeSlug(spec.demo.demo);
        const gt = gtBySlug.get(slug);
        if (!gt) continue;
        process.stderr.write(`replay/smooth: ${spec.demo.demo} ...\n`);
        if (!args.skipReplay) {
          try {
            const replay = await client.request('session.replay', { sessionId: spec.sessionId });
            report.replay.push({
              demo: spec.demo.demo,
              kind: spec.kind,
              map: spec.demo.map,
              ...evaluateReplay(spec.sessionId, replay, gt, spec.localSteamId)
            });
          } catch (err) {
            report.replay.push({ demo: spec.demo.demo, kind: spec.kind, error: err.message });
          }
        }
        if (!args.skipSmooth) {
          for (const side of ['CT', 'T']) {
            try {
              const smooth = await client.request('session.smooth', {
                sessionId: spec.sessionId,
                side,
                config: { useIntervalCalibration: true }
              });
              report.smoothing.push({
                demo: spec.demo.demo,
                kind: spec.kind,
                map: spec.demo.map,
                ...evaluateSmoothResult(null, spec.sessionId, side, smooth, gt, spec.localSteamId, 'raw_gsi')
              });
            } catch (err) {
              report.smoothing.push({
                demo: spec.demo.demo,
                kind: spec.kind,
                map: spec.demo.map,
                sessionId: spec.sessionId,
                scenario: 'raw_gsi',
                side,
                error: err.message
              });
            }
          }
        }
      }
      for (const item of ledgerSpecs) {
        const { spec, sessionId, gt } = item;
        for (const side of ['CT', 'T']) {
          try {
            const smooth = await client.request('session.smooth', {
              sessionId,
              side,
              config: { useIntervalCalibration: true }
            });
            report.smoothing.push({
              demo: spec.demo.demo,
              kind: spec.kind,
              map: spec.demo.map,
              ...evaluateSmoothResult(null, sessionId, side, smooth, gt, spec.localSteamId, 'ledger_enriched')
            });
          } catch (err) {
            report.smoothing.push({
              demo: spec.demo.demo,
              kind: spec.kind,
              map: spec.demo.map,
              sessionId,
              scenario: 'ledger_enriched',
              side,
              error: err.message
            });
          }
        }
      }
      // Determinism check on one session (first) for replay+smooth.
      if (specs.length) {
        const spec = specs[0];
        try {
          const a = await client.request('session.replay', { sessionId: spec.sessionId });
          const b = await client.request('session.replay', { sessionId: spec.sessionId });
          const sa = await client.request('session.smooth', { sessionId: spec.sessionId, side: 'CT' });
          const sb = await client.request('session.smooth', { sessionId: spec.sessionId, side: 'CT' });
          report.determinism = {
            demo: spec.demo.demo,
            replayIdentical: JSON.stringify(a) === JSON.stringify(b),
            smoothIdentical: JSON.stringify(sa) === JSON.stringify(sb)
          };
        } catch (err) {
          report.determinism = { demo: spec.demo.demo, error: err.message };
        }
      }
      // Targeted protocol error-handling checks.
      report.protocolChecks = await runProtocolChecks(client, specs[0]?.sessionId || null);
    } finally {
      await client.close();
    }
  }

  // Live path (listener POSTs + active-session estimate/forecast/observe).
  if (!args.skipLive) {
    for (const spec of specs) {
      const slug = sanitizeSlug(spec.demo.demo);
      const gt = gtBySlug.get(slug);
      if (!gt) continue;
      process.stderr.write(`live path: ${spec.demo.demo} ...\n`);
      try {
        const liveResult = await runLivePathForDemo(
          {
            demo: spec.demo,
            sessionId: spec.sessionId,
            gt,
            localSteamId: spec.localSteamId,
            payloadFile: spec.payloadFile,
            sideForLabels: spec.side
          },
          args
        );
        liveResult.kind = spec.kind;
        report.live.push(liveResult);
      } catch (err) {
        report.live.push({ demo: spec.demo.demo, kind: spec.kind, error: err.message });
      }
    }
  }

  fs.rmSync(workDir, { recursive: true, force: true });
  report.summary = buildSummary(report);
  const outPath = path.join(args.outDir, 'economy-validation-report.json');
  fs.mkdirSync(args.outDir, { recursive: true });
  fs.writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n');
  if (args.json) console.log(JSON.stringify(report.summary, null, 2));
  else {
    console.log(JSON.stringify({ out: outPath, summary: report.summary }, null, 2));
  }
}

function realCaptureRelativeToCorpus(realCapture, corpus) {
  return path.relative(corpus, realCapture).split(path.sep).join('/');
}

function summarizeCoverage(entries) {
  const byMap = {};
  const byRounds = {};
  const byKind = {};
  const seenDemos = new Set();
  const seenSources = new Set();
  let sessions = 0;
  let rounds = 0;
  let planted = 0;
  let exploded = 0;
  let defused = 0;
  let halfSwaps = 0;
  let overtimeRounds = 0;
  for (const { spec, gt } of entries) {
    if (!gt) continue;
    sessions += 1;
    byKind[spec.kind] = (byKind[spec.kind] || 0) + 1;
    const sourceKey = `${spec.demo.demo}|${spec.fixtureDir}`;
    if (seenSources.has(sourceKey)) continue;
    seenSources.add(sourceKey);
    const map = gt.demo.map || 'unknown';
    byMap[map] = (byMap[map] || 0) + 1;
    byRounds[gt.rounds.length] = (byRounds[gt.rounds.length] || 0) + 1;
    rounds += gt.rounds.length;
    for (const r of gt.rounds) {
      if (r.planted) planted += 1;
      if (r.exploded) exploded += 1;
      if (r.defused) defused += 1;
      if (r.overtime) overtimeRounds += 1;
    }
    if (seenDemos.has(spec.demo.demo)) continue;
    seenDemos.add(spec.demo.demo);
    const localId = spec.localSteamId;
    if (localId) {
      const sides = new Set();
      for (const r of gt.rounds) {
        for (const side of ['CT', 'T']) {
          if (r.teams?.[side]?.players?.[localId]) sides.add(side);
        }
      }
      if (sides.size > 1) halfSwaps += 1;
    }
  }
  return {
    demos: seenDemos.size,
    sessions,
    rounds,
    roundsWithPlanted: planted,
    roundsWithExploded: exploded,
    roundsWithDefused: defused,
    overtimeRounds,
    demosWithHalfSwap: halfSwaps,
    byKind,
    byMap,
    byRounds
  };
}

async function runProtocolChecks(client, sessionId) {
  const checks = {};
  const check = async (name, fn, expectError = true) => {
    try {
      const result = await fn();
      checks[name] = expectError
        ? { ok: false, expected: 'error', result: typeof result === 'object' ? JSON.stringify(result).slice(0, 160) : result }
        : { ok: true };
    } catch (err) {
      checks[name] = expectError ? { ok: true, code: (err.message.match(/^[A-Z_]+/) || [null])[0] } : { ok: false, error: err.message };
    }
  };
  if (!sessionId) return checks;
  await check('smooth_invalid_side', () => client.request('session.smooth', { sessionId, side: 'INVALID' }));
  await check('smooth_unknown_round', () => client.request('session.smooth', { sessionId, side: 'CT', rounds: [9999] }));
  await check('replay_missing_session', () => client.request('session.replay', { sessionId: 'missing-session-id' }));
  await check('forecast_horizon_out_of_range', () => client.request('economy.forecast', { sessionId, options: { horizon: 99 } }));
  await check('observe_empty_batches', () => client.request('economy.observe', { sessionId, batches: [] }));
  return checks;
}

function mergeAcc(target, source) {
  if (!source) return;
  target.n += source.n || 0;
  target.maeSum += (source.n || 0) * (source.mae || 0);
  target.biasSum += (source.n || 0) * (source.bias || 0);
  target.sqSum += (source.n || 0) * (source.rmse || 0) * (source.rmse || 0);
  if (source.intervalCoverage != null && source.n) {
    target.intervals += source.n;
    target.covered += source.n * source.intervalCoverage;
  }
  if (source.meanIntervalWidth != null && source.n) {
    target.widthSum += source.n * source.meanIntervalWidth;
  }
}
function finalizeMerged(target) {
  return summarizeBand({
    n: target.n,
    maeSum: target.maeSum,
    biasSum: target.biasSum,
    sqSum: target.sqSum,
    intervals: target.intervals,
    covered: target.covered,
    widthSum: target.widthSum
  });
}
function newRawAcc() {
  return { n: 0, maeSum: 0, biasSum: 0, sqSum: 0, intervals: 0, covered: 0, widthSum: 0 };
}
function mergeSummaries(list) {
  const out = {};
  for (const item of list) {
    for (const [key, stats] of Object.entries(item || {})) {
      if (!stats || !stats.n) continue;
      out[key] ||= newRawAcc();
      mergeAcc(out[key], stats);
    }
  }
  return Object.fromEntries(Object.entries(out).map(([k, v]) => [k, finalizeMerged(v)]));
}

function buildSummary(report) {
  const summary = {
    coverage: report.coverage,
    replay: null,
    smoothing: null,
    live: null,
    determinism: report.determinism || null,
    protocolChecks: report.protocolChecks || null
  };
  if (report.replay.length) {
    const missingFinal = report.replay.filter(r => r.missingRounds && r.missingRounds.length);
    summary.replay = {
      demos: report.replay.length,
      errors: report.replay.filter(r => r.error).length,
      demosWithMissingRounds: missingFinal.length,
      totalMissingRounds: missingFinal.reduce((s, r) => s + r.missingRounds.length, 0),
      missingRoundExamples: missingFinal.slice(0, 10).map(r => ({ demo: r.demo, kind: r.kind, missing: r.missingRounds })),
      winnerMismatches: report.replay.reduce((s, r) => s + (r.winnerMismatches?.length || 0), 0),
      bombMismatches: report.replay.reduce((s, r) => s + (r.bombMismatches?.length || 0), 0),
      ledgerRoundsMismatch: report.replay
        .filter(r => r.gtRoundsCount != null && r.recordedRounds && r.recordedRounds.length !== r.gtRoundsCount)
        .map(r => ({ demo: r.demo, recorded: r.recordedRounds.length, gt: r.gtRoundsCount }))
        .slice(0, 12),
      localObservedMoneyDelta: {
        nonzeroDemos: report.replay.filter(r => r.localObservedMoneyDelta?.nonzero > 0).length,
        syntheticNonzeroDemos: report.replay.filter(r => r.kind === 'synthetic' && r.localObservedMoneyDelta?.nonzero > 0).length,
        realNonzeroDemos: report.replay.filter(r => r.kind === 'real' && r.localObservedMoneyDelta?.nonzero > 0).length,
        sampleSynthetic: report.replay
          .filter(r => r.kind === 'synthetic')
          .slice(0, 3)
          .map(r => ({ demo: r.demo, delta: r.localObservedMoneyDelta })),
        sampleReal: report.replay.filter(r => r.kind === 'real').map(r => ({ demo: r.demo, delta: r.localObservedMoneyDelta }))
      }
    };
  }
  if (report.smoothing.length) {
    const valid = report.smoothing.filter(s => !s.error);
    const aggregate = list => ({
      team: mergeSummaries(list.map(s => s.team)),
      player: mergeSummaries(list.map(s => s.player)),
      slices: {
        side: mergeSummaries(list.map(s => s.slices?.side)),
        half: mergeSummaries(list.map(s => s.slices?.half)),
        roundKind: mergeSummaries(list.map(s => s.slices?.roundKind)),
        outcome: mergeSummaries(list.map(s => s.slices?.outcome)),
        bomb: mergeSummaries(list.map(s => s.slices?.bomb))
      },
      income: (() => {
        const n = list.reduce((s, x) => s + (x.income?.n || 0), 0);
        if (!n) return null;
        const exact = list.reduce((s, x) => s + (x.income?.exact || 0), 0);
        const mae = list.reduce((s, x) => s + (x.income?.mae || 0) * (x.income?.n || 0), 0) / n;
        const bias = list.reduce((s, x) => s + (x.income?.bias || 0) * (x.income?.n || 0), 0) / n;
        return {
          n,
          exact,
          exactRate: Number((exact / n).toFixed(4)),
          mae: round2(mae),
          bias: round2(bias),
          under: list.reduce((s, x) => s + (x.income?.under || 0), 0),
          over: list.reduce((s, x) => s + (x.income?.over || 0), 0),
          zeroEstimate: list.reduce((s, x) => s + (x.income?.zeroEstimate || 0), 0),
          samples: list
            .flatMap(x => x.income?.samples || [])
            .sort((a, b) => Math.abs(b.teamIncomeDiff) - Math.abs(a.teamIncomeDiff))
            .slice(0, 8)
        };
      })(),
      observationAlignment: (() => {
        const n = list.reduce((s, x) => s + (x.observationAlignment?.n || 0), 0);
        if (!n) return null;
        return {
          n,
          mae: round2(list.reduce((s, x) => s + (x.observationAlignment?.mae || 0) * (x.observationAlignment?.n || 0), 0) / n),
          bias: round2(list.reduce((s, x) => s + (x.observationAlignment?.bias || 0) * (x.observationAlignment?.n || 0), 0) / n),
          shiftedToNextRound: list.reduce((s, x) => s + (x.observationAlignment?.shiftedToNextRound || 0), 0)
        };
      })()
    });
    const scenarios = {};
    for (const scenario of new Set(valid.map(s => s.scenario || 'raw_gsi'))) {
      const list = valid.filter(s => (s.scenario || 'raw_gsi') === scenario);
      scenarios[scenario] = {
        results: list.length,
        synthetic: aggregate(list.filter(s => s.kind === 'synthetic')),
        real: aggregate(list.filter(s => s.kind === 'real')),
        bySide: {
          CT: aggregate(list.filter(s => s.side === 'CT')),
          T: aggregate(list.filter(s => s.side === 'T'))
        },
        missingRounds: list
          .filter(s => s.missingRounds && s.missingRounds.length)
          .map(s => ({ demo: s.demo, kind: s.kind, side: s.side, missing: s.missingRounds }))
          .slice(0, 20)
      };
    }
    const primary = scenarios.raw_gsi || scenarios[Object.keys(scenarios)[0]];
    summary.smoothing = {
      results: valid.length,
      errors: report.smoothing.filter(s => s.error).length,
      scenarios,
      all: primary.all,
      synthetic: primary.synthetic,
      real: primary.real,
      bySide: primary.bySide,
      missingRounds: primary.missingRounds
    };
  }
  if (report.live.length) {
    const valid = report.live.filter(s => !s.error);
    const aggregateByStrategy = list => {
      const out = {};
      for (const entry of list) {
        for (const [subject, strategies] of Object.entries(entry.byStrategy || {})) {
          out[subject] ||= {};
          for (const [strategy, group] of Object.entries(strategies || {})) {
            out[subject][strategy] ||= {
              pre: newRawAcc(),
              post: newRawAcc(),
              spent: newRawAcc(),
              equip: newRawAcc()
            };
            for (const key of ['pre', 'post', 'spent', 'equip']) {
              if (group?.[key]) mergeAcc(out[subject][strategy][key], group[key]);
            }
          }
        }
      }
      const final = {};
      for (const [subject, strategies] of Object.entries(out)) {
        final[subject] = Object.fromEntries(
          Object.entries(strategies).map(([name, group]) => [
            name,
            Object.fromEntries(Object.entries(group).map(([key, acc]) => [key, finalizeMerged(acc)]))
          ])
        );
      }
      return final;
    };
    const aggregateStrategyCounts = list => {
      const out = {};
      for (const entry of list) {
        for (const [subject, counts] of Object.entries(entry.strategyRoundCounts || {})) {
          out[subject] ||= {};
          for (const [strategy, n] of Object.entries(counts || {})) {
            out[subject][strategy] = (out[subject][strategy] || 0) + n;
          }
        }
      }
      return out;
    };
    const aggregateObs = list => {
      const out = {
        sessions: 0,
        rounds: 0,
        batches: 0,
        observationsAccepted: 0,
        observationsRejected: 0,
        duplicatesRejected: 0,
        killsObserved: 0,
        roundsCommitted: 0
      };
      for (const entry of list) {
        const s = entry.observationSummary;
        if (!s) continue;
        out.sessions += 1;
        out.rounds += Number(s.rounds || 0);
        out.batches += Number(s.batches || 0);
        const ev = s.evidence || {};
        out.observationsAccepted += Number(ev.observationsAccepted || 0);
        out.observationsRejected += Number(ev.observationsRejected || 0);
        out.duplicatesRejected += Number(ev.duplicatesRejected || 0);
        out.killsObserved += Number(ev.killsObserved || 0);
        out.roundsCommitted += Number(ev.roundsCommitted || 0);
      }
      return out;
    };
    const aggregateLive = list => ({
      estimate: {
        ownTeam: mergeSummaries(list.map(s => s.estimate?.ownTeam)),
        enemyTeam: mergeSummaries(list.map(s => s.estimate?.enemyTeam)),
        localPlayer: mergeSummaries(list.map(s => s.estimate?.localPlayer))
      },
      byStrategy: aggregateByStrategy(list),
      strategyRoundCounts: aggregateStrategyCounts(list),
      forecastAfterOutcome: {
        ownTeam: mergeSummaries(list.map(s => s.forecastAfterOutcome?.ownTeam)),
        enemyTeam: mergeSummaries(list.map(s => s.forecastAfterOutcome?.enemyTeam))
      },
      forecastLiveUnknownOutcome: {
        ownTeam: mergeSummaries(list.map(s => s.forecastLiveUnknownOutcome?.ownTeam)),
        enemyTeam: mergeSummaries(list.map(s => s.forecastLiveUnknownOutcome?.enemyTeam))
      },
      observations: aggregateObs(list),
      errors: list.reduce((s, x) => s + (x.errors?.length || 0), 0),
      observeUpdates: list.reduce((s, x) => s + (x.observeUpdates || 0), 0)
    });
    summary.live = {
      demos: valid.length,
      errors: report.live.filter(s => s.error).length,
      all: aggregateLive(valid),
      synthetic: aggregateLive(valid.filter(s => s.kind === 'synthetic')),
      real: aggregateLive(valid.filter(s => s.kind === 'real'))
    };
  }
  return summary;
}

if (require.main === module) {
  main().catch(err => {
    console.error(err.stack || String(err));
    process.exit(1);
  });
}

module.exports = {
  parseArgs,
  extractDemoGroundTruth,
  selectLivePayloads,
  effectiveRoundNumberForPayload,
  observationBatchesForRound,
  evaluateReplay,
  evaluateSmoothResult,
  buildSummary
};
