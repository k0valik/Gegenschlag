const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const {
  inventoryToWeapons,
  roundWinLabel,
  buildRoundHistory,
  generateSyntheticGsiFromDemo,
  writeSyntheticFixture,
  SYNTHETIC_MARKER
} = require('../src/lib/syntheticGsi');
const { summarizeStream, correlateGsiStreams, correlateStreamSummaries, formatCorrelationSummary } = require('../src/lib/gsiCorrelation');
const { parseArgs: parseGenerateArgs, generateCorpus } = require('../scripts/generate-gsi-corpus');
const { parseArgs: parseCorrelateArgs } = require('../scripts/correlate-gsi');

function fakeDemoParser() {
  const local = '76561198000000001';
  const rival = '76561198000000002';
  const events = [
    { event_name: 'begin_new_match', tick: 10, is_warmup_period: false },
    { event_name: 'round_start', round: 1, tick: 10, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 100, is_warmup_period: false },
    {
      event_name: 'player_death',
      tick: 80,
      attacker_steamid: local,
      user_steamid: rival,
      assister_steamid: null,
      headshot: true,
      is_warmup_period: false
    },
    {
      event_name: 'player_hurt',
      tick: 90,
      attacker_steamid: rival,
      user_steamid: local,
      is_warmup_period: false
    },
    {
      event_name: 'player_death',
      tick: 105,
      attacker_steamid: rival,
      user_steamid: local,
      assister_steamid: null,
      headshot: false,
      is_warmup_period: false
    },
    { event_name: 'round_end', round: 1, tick: 110, winner: 'T', reason: 'ct_killed', is_warmup_period: false },
    { event_name: 'round_start', round: 2, tick: 200, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 300, is_warmup_period: false },
    {
      event_name: 'player_death',
      tick: 310,
      attacker_steamid: rival,
      user_steamid: '76561198000000003',
      assister_steamid: local,
      headshot: false,
      is_warmup_period: false
    },
    { event_name: 'bomb_planted', tick: 320, user_steamid: rival, is_warmup_period: false },
    { event_name: 'bomb_defused', tick: 340, user_steamid: local, is_warmup_period: false },
    { event_name: 'round_end', round: 2, tick: 340, winner: 'CT', reason: 'bomb_defused', is_warmup_period: false },
    { event_name: 'round_start', round: 3, tick: 400, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 500, is_warmup_period: false },
    {
      event_name: 'player_death',
      tick: 505,
      attacker_steamid: local,
      user_steamid: rival,
      assister_steamid: null,
      headshot: false,
      is_warmup_period: false
    },
    { event_name: 'round_end', round: 3, tick: 510, winner: 'T', reason: 'ct_killed', is_warmup_period: false }
  ];
  return {
    info: () => ({ source: 'fake', build: 'test' }),
    parseHeader: () => ({
      map: 'de_mirage',
      server: 'Test server',
      patchVersion: '14202',
      gameDirectory: '/csgo',
      demoVersion: 'valve_demo_2'
    }),
    parsePlayerInfo: () => [
      { name: 'k0wapowa', steamid: local, team_number: 2 },
      { name: 'rival', steamid: rival, team_number: 3 }
    ],
    parseEvents: () => events,
    parseTicks: (_file, _props, ticks, wantedPlayers) => {
      const only = Array.isArray(wantedPlayers) && wantedPlayers.length ? String(wantedPlayers[0]) : local;
      return (ticks || []).map(tick => {
        const round = tick < 200 ? 1 : tick < 400 ? 2 : 3;
        const frozen = tick < (round === 1 ? 100 : round === 2 ? 300 : 500);
        const alive = !(round === 1 && tick >= 105 && tick < 150);

        const inventory = round === 2 && tick >= 320 && alive ? ['knife', 'USP-S', 'Smoke Grenade'] : alive ? ['knife', 'USP-S'] : [];
        return {
          tick,
          steamid: only,
          name: 'k0wapowa',
          team_num: 3,
          health: alive ? (round === 1 && tick >= 90 && tick < 105 ? 55 : 100) : 0,
          is_alive: alive,
          armor_value: round >= 2 && alive ? 100 : 0,
          has_helmet: round >= 2 && alive,
          has_defuser: round === 2,
          balance: frozen ? 800 : 1200 + round * 100,
          current_equip_value: alive ? (inventory.length > 2 ? 700 : 200) : 0,
          inventory,
          active_weapon_name: frozen ? 'knife' : alive ? 'USP-S' : null,
          user_id: 2,
          mvps: round >= 2 ? 1 : 0
        };
      });
    }
  };
}

test('inventory mapping produces GSI weapon names, types, slots and active state', () => {
  const weapons = inventoryToWeapons(['AK-47', 'knife_t', 'Flashbang', 'USP-S', 'C4 Explosive'], 'AK-47', 'T');
  assert.deepEqual(Object.keys(weapons), ['weapon_0', 'weapon_1', 'weapon_2', 'weapon_3', 'weapon_4']);
  assert.equal(weapons.weapon_0.name, 'weapon_knife_t');
  assert.equal(weapons.weapon_0.type, 'Knife');
  assert.equal(weapons.weapon_1.name, 'weapon_usp_silencer');
  assert.equal(weapons.weapon_1.type, 'Pistol');
  assert.equal(weapons.weapon_2.name, 'weapon_ak47');
  assert.equal(weapons.weapon_2.type, 'Rifle');
  assert.equal(weapons.weapon_2.state, 'active');
  assert.equal(weapons.weapon_3.name, 'weapon_c4');
  assert.equal(weapons.weapon_3.type, 'C4');
  assert.equal(weapons.weapon_4.name, 'weapon_flashbang');
  assert.equal(weapons.weapon_4.type, 'Grenade');
  assert.equal(weapons.weapon_0.state, 'holstered');
  assert.deepEqual(inventoryToWeapons([], null, 'CT'), {});
});

test('stacked duplicate grenades coalesce into one GSI weapon entry like real captures', () => {
  const weapons = inventoryToWeapons(
    ['Flashbang', 'Flashbang', 'Smoke Grenade', 'Smoke Grenade', 'High Explosive Grenade', 'Flashbang'],
    'Flashbang',
    'T'
  );
  assert.deepEqual(Object.keys(weapons), ['weapon_0', 'weapon_1', 'weapon_2']);
  assert.deepEqual(
    Object.values(weapons).map(weapon => weapon.name),
    ['weapon_flashbang', 'weapon_smokegrenade', 'weapon_hegrenade']
  );
  assert.equal(weapons.weapon_0.state, 'active');
  assert.equal(Object.values(weapons).filter(weapon => weapon.state === 'active').length, 1);
});

test('round win labels map demo reasons to CS2 GSI round_wins values', () => {
  assert.equal(roundWinLabel('CT', 'bomb_defused'), 'ct_win_defuse');
  assert.equal(roundWinLabel('CT', 't_killed'), 'ct_win_elimination');
  assert.equal(roundWinLabel('T', 'bomb_exploded'), 't_win_bomb');
  assert.equal(roundWinLabel('T', 'ct_killed'), 't_win_elimination');
  assert.equal(roundWinLabel('CT', 'target_saved'), 'ct_win_time');
  assert.equal(roundWinLabel(null, 'ct_killed'), null);
});

test('loss-streak counter formula reproduces the observed captured dust2 sequence', () => {
  const winners = [
    'T',
    'T',
    'T',
    'T',
    'CT',
    'CT',
    'CT',
    'CT',
    'CT',
    'CT',
    'T',
    'T',
    'T',
    'T',
    'T',
    'T',
    'CT',
    'T',
    'T',
    'CT',
    'CT',
    'CT',
    'T'
  ];
  const rounds = winners.map((winner, i) => ({
    number: i + 1,
    winner,
    reason: winner === 'CT' ? 't_killed' : 'ct_killed',
    roundWin: winner === 'CT' ? 'ct_win_elimination' : 't_win_elimination'
  }));
  const history = buildRoundHistory(rounds);
  const loss = n => history[n - 1].postLoss;
  assert.deepEqual(loss(1), { CT: 2, T: 0 });
  assert.deepEqual(loss(4), { CT: 5, T: 0 });
  assert.deepEqual(loss(5), { CT: 3, T: 1 });
  assert.deepEqual(loss(10), { CT: 0, T: 6 });
  assert.deepEqual(loss(11), { CT: 1, T: 3 });
  // Half reset before round 13 (captured freezetime after intermission shows 1,1).
  assert.deepEqual(history[12].preLoss, { CT: 1, T: 1 });
  assert.deepEqual(loss(13), { CT: 2, T: 0 });
  assert.deepEqual(loss(22), { CT: 1, T: 3 });
});

test('half-time score swap and loss-streak transitions match the real inferno capture', () => {
  const winners = ['CT', 'CT', 'T', 'T', 'T', 'T', 'CT', 'CT', 'T', 'T', 'T', 'CT', 'T', 'T', 'CT', 'CT', 'CT', 'CT', 'CT', 'T', 'CT'];
  const rounds = winners.map((winner, i) => ({
    number: i + 1,
    winner,
    reason: winner === 'CT' ? 't_killed' : 'ct_killed',
    roundWin: winner === 'CT' ? 'ct_win_elimination' : 't_win_elimination'
  }));
  const history = buildRoundHistory(rounds);
  assert.deepEqual(history[11].postScores, { CT: 5, T: 7 });
  assert.deepEqual(history[12].preScores, { CT: 7, T: 5 }, 'half-time payload swaps side-attached scores');
  assert.deepEqual(history[12].postScores, { CT: 7, T: 6 });
  assert.deepEqual(history[20].postScores, { CT: 13, T: 8 });
  assert.deepEqual(history[12].preLoss, { CT: 1, T: 1 });
  assert.deepEqual(history[2].postLoss, { CT: 1, T: 1 });
  assert.deepEqual(history[6].postLoss, { CT: 2, T: 1 });
  assert.deepEqual(history[7].postLoss, { CT: 1, T: 2 });
  assert.deepEqual(history[8].postLoss, { CT: 2, T: 0 });
  assert.deepEqual(history[14].postLoss, { CT: 1, T: 1 });
  assert.deepEqual(history[19].postLoss, { CT: 1, T: 3 });
  assert.deepEqual(history[20].postLoss, { CT: 0, T: 4 });
});

test('late post-round bomb explosion is not reported as the round-end bomb state', () => {
  const base = fakeDemoParser();
  const parser = {
    ...base,
    parseEvents: () => [
      ...base.parseEvents(),
      { event_name: 'bomb_planted', tick: 80, user_steamid: '76561198000000002', is_warmup_period: false },
      { event_name: 'bomb_exploded', tick: 120, user_steamid: '76561198000000002', is_warmup_period: false }
    ]
  };
  const result = generateSyntheticGsiFromDemo('fake-demo.dem', { parser, sampleSeconds: 0.5 });
  const r1Over = result.payloads.find(p => p.raw.map.round === 1 && p.raw.round.phase === 'over').raw;
  assert.equal(r1Over.round.bomb, 'planted');
});

test('player match_stats.score uses the demo tick score when available', () => {
  const base = fakeDemoParser();
  const parser = {
    ...base,
    parseTicks: (...args) => base.parseTicks(...args).map(row => ({ ...row, score: 42 }))
  };
  const result = generateSyntheticGsiFromDemo('fake-demo.dem', { parser, sampleSeconds: 0.5 });
  const r1Over = result.payloads.find(p => p.raw.map.round === 1 && p.raw.round.phase === 'over').raw;
  assert.equal(r1Over.player.match_stats.score, 42);
});

test('generator reconstructs phases, rounds, bombs, scores, player state and provenance from a demo', () => {
  const parser = fakeDemoParser();
  const result = generateSyntheticGsiFromDemo('fake-demo.dem', {
    parser,
    sampleSeconds: 0.5,
    baseTimeMs: 1700000000000
  });
  assert.equal(result.sessionId, 'synthetic-fake-demo');
  assert.equal(result.meta.synthetic, true);
  assert.equal(result.meta.syntheticMarker, SYNTHETIC_MARKER);
  assert.equal(result.meta.mapName, 'de_mirage');
  assert.equal(result.meta.mode, 'competitive');
  assert.equal(result.meta.roundsSeen, 3);
  assert.equal(result.meta.payloadCount, result.payloads.length);
  assert.ok(result.payloads.length > 10);
  assert.equal(result.warnings.length, 0);
  for (let i = 0; i < result.payloads.length; i++) {
    assert.equal(result.payloads[i].seq, i + 1);
    if (i) assert.ok(result.payloads[i].receivedAtMs > result.payloads[i - 1].receivedAtMs);
  }

  const first = result.payloads[0].raw;
  assert.equal(first.provider.appid, 730);
  assert.equal(first.provider.version, 14202);
  assert.equal(first.provider.steamid, '76561198000000001');
  assert.equal(first.map.round, 0);
  assert.equal(first.map.phase, 'live');
  assert.equal(first.map.name, 'de_mirage');
  assert.equal(first.round.phase, 'freezetime');
  assert.equal(first.player.team, 'CT');
  assert.equal(first.player.observer_slot, 2);
  assert.equal(first.player.activity, 'playing');
  assert.equal(first.player.state.money, 800);
  assert.equal(first.player.weapons.weapon_0.name, 'weapon_knife');
  assert.equal(first.player.weapons.weapon_0.state, 'active');
  assert.equal(first.player.weapons.weapon_1.name, 'weapon_usp_silencer');
  assert.equal(first.player.weapons.weapon_1.state, 'holstered');

  const r1Over = result.payloads.find(p => p.raw.map.round === 1 && p.raw.round.phase === 'over').raw;
  assert.equal(r1Over.map.phase, 'live');
  assert.equal(r1Over.round.win_team, 'T');
  assert.equal(r1Over.map.team_t.score, 1);
  assert.equal(r1Over.map.team_ct.score, 0);
  assert.deepEqual(r1Over.map.round_wins, { 1: 't_win_elimination' });
  assert.equal(r1Over.round.bomb, undefined);
  assert.equal(r1Over.player.match_stats.kills, 1);
  assert.equal(r1Over.player.match_stats.deaths, 1);
  assert.equal(r1Over.player.match_stats.score, 2);
  assert.equal(r1Over.player.state.round_kills, 1);
  assert.equal(r1Over.player.state.round_killhs, 1);
  assert.equal(r1Over.player.state.health, 0);

  const r2Over = result.payloads.find(p => p.raw.map.round === 2 && p.raw.round.phase === 'over').raw;
  assert.equal(r2Over.round.win_team, 'CT');
  assert.equal(r2Over.round.bomb, 'defused');
  assert.equal(r2Over.map.team_ct.score, 1);
  assert.equal(r2Over.map.team_t.score, 1);
  assert.deepEqual(r2Over.map.round_wins, { 1: 't_win_elimination', 2: 'ct_win_defuse' });
  assert.equal(r2Over.player.match_stats.assists, 1);
  assert.equal(r2Over.player.match_stats.score, 3);
  assert.equal(r2Over.player.state.defusekit, true);
  assert.equal(r2Over.player.weapons.weapon_2.name, 'weapon_smokegrenade');
  assert.equal(r2Over.player.weapons.weapon_2.paintkit, 'default');

  const planted = result.payloads.find(p => p.raw.round?.bomb === 'planted').raw;
  assert.equal(planted.round.phase, 'live');
  assert.equal(planted.map.round, 1);

  const final = result.payloads[result.payloads.length - 1].raw;
  assert.equal(final.map.phase, 'gameover');
  assert.equal(final.map.round, 3);
  assert.equal(final.map.team_t.score, 2);
  assert.equal(final.map.team_ct.score, 1);
  assert.equal(final.round.phase, 'freezetime');
  assert.equal(final.round.win_team, 'T');
  assert.equal(final.round.bomb, undefined);
  assert.equal(final.map.round_wins['3'], 't_win_elimination');

  const withDiff = result.payloads.find(p => p.raw.previously || p.raw.added);
  assert.ok(withDiff, 'synthetic snapshots include synthesized previously/added diff metadata');
  const info = result.synthetic;
  assert.equal(info.synthetic, true);
  assert.equal(info.sourceDemo.path.endsWith('fake-demo.dem'), true);
  assert.equal(info.rounds.length, 3);
  assert.deepEqual(info.rounds[1].bomb, { planted: true, defused: true, exploded: false });
  assert.ok(info.fieldProvenance.unavailable.some(text => text.includes('menu')));
  assert.ok(info.fieldProvenance.unavailable.some(text => text.includes('ammo')));
});

test('writeSyntheticFixture writes engine-compatible fixture files and metadata', () => {
  const parser = fakeDemoParser();
  const result = generateSyntheticGsiFromDemo('fake-demo.dem', { parser });
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-syn-gsi-'));
  try {
    const written = writeSyntheticFixture(dir, result);
    assert.equal(written.payloadCount, result.payloads.length);
    const meta = JSON.parse(fs.readFileSync(path.join(dir, 'meta.json'), 'utf8'));
    assert.equal(meta.synthetic, true);
    assert.equal(meta.sessionId, 'synthetic-fake-demo');
    const info = JSON.parse(fs.readFileSync(path.join(dir, 'synthetic.json'), 'utf8'));
    assert.equal(info.schema, SYNTHETIC_MARKER);
    const lines = fs.readFileSync(path.join(dir, 'payloads.ndjson'), 'utf8').trim().split('\n');
    assert.equal(lines.length, result.payloads.length);
    const parsed = JSON.parse(lines[0]);
    assert.deepEqual(Object.keys(parsed), ['seq', 'receivedAtMs', 'raw']);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('correlation matches a stream against itself and reports mutations accurately', () => {
  const parser = fakeDemoParser();
  const baseline = generateSyntheticGsiFromDemo('fake-demo.dem', { parser, sampleSeconds: 0.5 }).payloads;
  const clean = correlateGsiStreams(baseline, baseline, { localSteamId: '76561198000000001' });
  assert.equal(clean.summary.totals.mismatched, 0);
  assert.equal(clean.summary.checks.round_winners.matched, 3);
  assert.equal(clean.summary.checks.team_scores_by_round.matched, 3);
  assert.equal(clean.summary.checks.player_match_stats_by_round.matched, 3);
  assert.equal(clean.summary.checks.player_side_by_round.matched, 3);
  assert.equal(clean.summary.checks.bomb_planted.matched, 3);
  assert.equal(clean.summary.checks.bomb_defused.matched, 3);
  assert.equal(clean.cadence.payloadRatio, 1);

  // Build a "real" stream with a few deliberate differences to test mismatch reporting.
  const tampered = JSON.parse(JSON.stringify(baseline));
  const r1Overs = tampered.filter(p => p.raw.map.round === 1 && p.raw.round.phase === 'over');
  assert.ok(r1Overs.length > 0);
  for (const payload of r1Overs) payload.raw.round.win_team = 'CT';
  r1Overs[0].raw.player.activity = 'textinput';
  r1Overs[0].raw.player.match_stats.kills = 9;
  const r2Planted = tampered.filter(p => p.raw.map.round === 1 && p.raw.round.phase === 'live' && p.raw.round.bomb === 'planted');
  assert.ok(r2Planted.length > 0);
  for (const payload of r2Planted) delete payload.raw.round.bomb;
  const last = tampered[tampered.length - 1];
  last.raw.map.team_t.consecutive_round_losses = 5;
  const realSummary = summarizeStream(tampered, { localSteamId: '76561198000000001' });
  const report = correlateStreamSummaries(summarizeStream(baseline, { localSteamId: '76561198000000001' }), realSummary);
  assert.ok(report.summary.checks.round_winners.mismatched >= 1);
  assert.ok(report.summary.checks.player_activity_by_round.mismatched >= 1);
  assert.ok(report.summary.checks.player_match_stats_by_round.mismatched >= 1);
  assert.ok(report.summary.checks.bomb_planted.mismatched >= 1);
  assert.ok(report.summary.checks.team_loss_streaks_by_round.mismatched >= 1);
  const summaryText = formatCorrelationSummary(report);
  assert.match(summaryText, /MISMATCH round_winners/);
  assert.match(summaryText, /MISMATCH bomb_planted/);
});

test('correlation ignores post-gameover menu activity that synthetic fixtures cannot model', () => {
  const parser = fakeDemoParser();
  const baseline = generateSyntheticGsiFromDemo('fake-demo.dem', { parser, sampleSeconds: 0.5 }).payloads;
  const withGameoverMenu = JSON.parse(JSON.stringify(baseline));
  const last = withGameoverMenu[withGameoverMenu.length - 1];
  last.raw.map.phase = 'gameover';
  last.raw.round.phase = 'freezetime';
  last.raw.round.win_team = 'T';
  last.raw.player.activity = 'menu';
  const report = correlateGsiStreams(baseline, withGameoverMenu, { localSteamId: '76561198000000001' });
  assert.equal(report.summary.checks.player_activity_by_round.mismatched, 0);
});

test('round matching ignores spurious same-tick and mismatched round_end events', () => {
  const base = fakeDemoParser();
  const parser = {
    ...base,
    parseEvents: () => [
      { event_name: 'round_end', tick: 10, round: 0, winner: null, reason: null, is_warmup_period: false },
      ...base.parseEvents(),
      { event_name: 'round_end', tick: 105, round: 99, winner: 'CT', reason: 'ct_killed', is_warmup_period: false }
    ]
  };
  const result = generateSyntheticGsiFromDemo('fake-boundary.dem', { parser, sampleSeconds: 0.5 });
  assert.equal(result.meta.roundsSeen, 3);
  assert.equal(result.facts.rounds[0].number, 1);
  assert.equal(result.facts.rounds[0].winner, 'T');
  assert.equal(result.warnings.length, 0);
});

test('round matching accepts pro-demo completed-count round offsets', () => {
  const base = fakeDemoParser();
  for (const offset of [1, 2]) {
    const parser = {
      ...base,
      parseEvents: () =>
        base.parseEvents().map(event => (event.event_name === 'round_end' ? { ...event, round: event.round + offset } : event))
    };
    const result = generateSyntheticGsiFromDemo('fake-pro-offset.dem', { parser, sampleSeconds: 0.5 });
    assert.equal(result.meta.roundsSeen, 3);
    assert.deepEqual(
      result.facts.rounds.map(round => round.winner),
      ['T', 'CT', 'T']
    );
    assert.equal(result.warnings.length, 0);
  }
});

test('missing player-info table falls back to roster from death events', () => {
  const base = fakeDemoParser();
  const parser = { ...base, parsePlayerInfo: () => [] };
  const result = generateSyntheticGsiFromDemo('fake-no-player-info.dem', { parser, sampleSeconds: 0.5 });
  assert.equal(result.meta.localSteamId, '76561198000000001');
  assert.ok(result.warnings.some(warning => /roster reconstructed/.test(warning)));
  assert.ok(result.payloads.length > 0);
});

test('synthetic source kind marks professional HLTV demos in session metadata', () => {
  const result = generateSyntheticGsiFromDemo('fake-pro.dem', {
    parser: fakeDemoParser(),
    sourceKind: 'pro-hltv'
  });
  assert.equal(result.meta.sourceKind, 'pro-hltv');
  assert.equal(result.meta.isProMatch, true);
  assert.equal(result.synthetic.sourceKind, 'pro-hltv');
  assert.equal(result.synthetic.isProMatch, true);
});

test('corpus generator merges sessions and avoids same-basename fixture collisions', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-syn-merge-'));
  try {
    const firstDir = path.join(dir, 'series-a');
    const secondDir = path.join(dir, 'series-b');
    const thirdDir = path.join(dir, 'series-c');
    for (const folder of [firstDir, secondDir, thirdDir]) fs.mkdirSync(folder);
    const first = path.join(firstDir, 'same-map.dem');
    const second = path.join(secondDir, 'same-map.dem');
    const third = path.join(thirdDir, 'another-map.dem');
    fs.writeFileSync(first, 'first-demo');
    fs.writeFileSync(second, 'second-demo');
    fs.writeFileSync(third, 'third-demo');
    const outDir = path.join(dir, 'corpus');
    const options = {
      demos: [],
      demoDirs: [firstDir, secondDir],
      out: outDir,
      sampleSeconds: 2,
      baseTimeMs: 1700000000000,
      tickrate: 64,
      player: null,
      sourceKind: 'pro-hltv',
      json: false,
      help: false
    };
    const firstRun = generateCorpus(options, { parser: fakeDemoParser() }).index;
    assert.equal(firstRun.counts.demos, 2);
    assert.equal(firstRun.counts.ok, 2);
    assert.notEqual(firstRun.demos[0].fixture, firstRun.demos[1].fixture);
    for (const demo of firstRun.demos) {
      assert.equal(demo.sourceKind, 'pro-hltv');
      assert.equal(demo.isProMatch, true);
      const meta = JSON.parse(fs.readFileSync(path.join(outDir, demo.meta), 'utf8'));
      assert.equal(meta.sourceKind, 'pro-hltv');
      assert.equal(meta.isProMatch, true);
    }
    const secondRun = generateCorpus({ ...options, demoDirs: [thirdDir], sourceKind: null }, { parser: fakeDemoParser() }).index;
    assert.equal(secondRun.counts.demos, 3);
    assert.equal(secondRun.counts.ok, 3);
    assert.equal(secondRun.demos.filter(d => d.sourceKind === 'pro-hltv').length, 2);
    assert.equal(secondRun.demos.find(d => d.sourcePath === third).sourceKind, undefined);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('corpus generator writes index and deduplicates identical demo basename+size inputs', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gg-syn-corpus-'));
  try {
    const demoDir = path.join(dir, 'replays');
    fs.mkdirSync(demoDir, { recursive: true });
    const demoA = path.join(demoDir, 'fake-demo.dem');
    fs.writeFileSync(demoA, 'demo-bytes');
    const copyDir = path.join(dir, 'other');
    fs.mkdirSync(copyDir);
    const demoCopy = path.join(copyDir, 'fake-demo.dem');
    fs.writeFileSync(demoCopy, 'demo-bytes');
    const result = generateSyntheticGsiFromDemo(demoA, { parser: fakeDemoParser() });
    const outDir = path.join(dir, 'corpus');
    const { index } = generateCorpus(
      {
        demos: [demoA, demoCopy],
        demoDirs: [],
        out: outDir,
        sampleSeconds: 2,
        baseTimeMs: 1700000000000,
        tickrate: 64,
        player: null,
        json: false,
        help: false
      },
      {
        parser: fakeDemoParser(),
        generate: () => result,
        writeFixture: writeSyntheticFixture
      }
    );
    assert.equal(index.counts.demos, 1);
    assert.equal(index.counts.ok, 1);
    assert.equal(index.counts.errors, 0);
    assert.equal(index.demos[0].alsoSeenAt.length, 1);
    assert.equal(index.demos[0].verification.status, 'not-run');
    assert.equal(fs.existsSync(path.join(outDir, 'index.json')), true);
    assert.equal(fs.existsSync(path.join(outDir, index.demos[0].fixture, 'payloads.ndjson')), true);
    const parsed = parseGenerateArgs(['--demo', demoA, '--sample-seconds', '3', '--out', outDir]);
    assert.equal(parsed.sampleSeconds, 3);
    assert.equal(parsed.sourceKind, null);
    assert.equal(parseGenerateArgs(['--source-kind', 'pro-hltv']).sourceKind, 'pro-hltv');
    assert.throws(() => parseGenerateArgs(['--source-kind', 'Bad Label']), /source-kind/);
    assert.throws(() => parseGenerateArgs(['--sample-seconds', '0']), /sample-seconds/);
    const corrArgs = parseCorrelateArgs(['--synthetic', outDir, '--real', demoDir, '--strict']);
    assert.equal(corrArgs.strict, true);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
