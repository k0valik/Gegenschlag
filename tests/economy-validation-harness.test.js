const test = require('node:test');
const assert = require('node:assert/strict');
const {
  extractDemoGroundTruth,
  effectiveRoundNumberForPayload,
  observationBatchesForRound,
  selectLivePayloads
} = require('../scripts/validate-economy-corpus');

test('effectiveRoundNumberForPayload follows real CS2 map.round completed-round semantics', () => {
  // Round 1 freezetime/live: map.round=0.
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'live', round: '0' }, round: { phase: 'freezetime' } }), 1);
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'live', round: '0' }, round: { phase: 'live' } }), 1);
  // Round 1 over reports map.round=1 (completed count).
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'live', round: '1' }, round: { phase: 'over', win_team: 'CT' } }), 1);
  // Round 2 freezetime/live still reports map.round=1.
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'live', round: '1' }, round: { phase: 'freezetime' } }), 2);
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'live', round: '1' }, round: { phase: 'live' } }), 2);
  // Gameover quirk: map.phase=gameover with round.phase=freezetime at final round number.
  assert.equal(
    effectiveRoundNumberForPayload({
      map: { phase: 'gameover', round: '23' },
      round: { phase: 'freezetime', win_team: 'T' }
    }),
    23
  );
  assert.equal(effectiveRoundNumberForPayload({ map: { phase: 'warmup', round: '0' }, round: { phase: 'freezetime' } }), null);
});

test('observationBatchesForRound only marks by-end bomb objectives', () => {
  const round = {
    round: 4,
    endTick: 19728,
    winner: 'T',
    reason: 'ct_killed',
    planted: true,
    plantedTick: 17497,
    defused: false,
    defusedTick: null,
    exploded: true,
    explodedTick: 20121, // late post-elimination detonation
    planter: 'p1',
    defuser: null,
    kills: [
      {
        attacker: 'a1',
        attackerName: 'a1',
        attackerTeam: 'T',
        victim: 'v1',
        victimName: 'v1',
        victimTeam: 'CT',
        weapon: 'ak47',
        headshot: false,
        teamkill: false,
        suicide: false
      }
    ]
  };
  const batches = observationBatchesForRound(round, 's');
  const outcome = batches[0].observations[0];
  assert.equal(outcome.type, 'roundOutcome');
  assert.equal(outcome.winner, 'T');
  assert.equal(outcome.reason, 'ct_killed');
  assert.equal(outcome.planted, true);
  assert.equal(outcome.exploded, false, 'late detonation after round end is not an objective win');
  assert.equal(batches[1].observations[0].type, 'kill');

  const defusedLate = observationBatchesForRound(
    { ...round, winner: 'CT', reason: 't_killed', exploded: false, explodedTick: null, defused: true, defusedTick: 30000 },
    's'
  );
  assert.equal(defusedLate[0].observations[0].defused, false);
});

test('selectLivePayloads keeps live, bomb transition and over/gameover moments per round', () => {
  const mk = (seq, mapRound, mapPhase, roundPhase, extra = {}) => ({
    seq,
    raw: {
      map: { phase: mapPhase, round: String(mapRound) },
      round: { phase: roundPhase, ...extra.round },
      player: { steamid: 'p' }
    }
  });
  const entries = [
    mk(1, 0, 'live', 'freezetime'),
    mk(2, 0, 'live', 'live', { round: { bomb: 'planted' } }),
    mk(3, 1, 'live', 'over', { round: { win_team: 'T', bomb: 'exploded' } }),
    mk(4, 1, 'live', 'freezetime'),
    mk(5, 1, 'live', 'live'),
    mk(6, 3, 'gameover', 'freezetime', { round: { win_team: 'T' } })
  ];
  const picks = selectLivePayloads(entries);
  assert.deepEqual(
    picks.map(p => [p.round, p.kind, p.entry.seq]),
    [
      [1, 'live', 2],
      [1, 'bomb', 2],
      [1, 'over', 3],
      [2, 'live', 5],
      [3, 'over', 6]
    ]
  );
});

test('extractDemoGroundTruth separates late post-round bomb events from round objective flags', () => {
  const ct = '76561198000000001';
  const t = '76561198000000002';
  const events = [
    { event_name: 'begin_new_match', tick: 1, is_warmup_period: false },
    { event_name: 'round_start', tick: 10, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 20, is_warmup_period: false },
    { event_name: 'bomb_planted', tick: 80, user_steamid: t, user_team_num: 2, is_warmup_period: false },
    { event_name: 'round_end', tick: 110, winner: 'T', reason: 'ct_killed', is_warmup_period: false },
    { event_name: 'bomb_exploded', tick: 120, user_steamid: t, user_team_num: 2, is_warmup_period: false },
    { event_name: 'round_start', tick: 200, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 210, is_warmup_period: false },
    { event_name: 'round_end', tick: 250, winner: 'CT', reason: 't_killed', is_warmup_period: false }
  ];
  const parser = {
    parseHeader: () => ({ map: 'de_test' }),
    parsePlayerInfo: () => [
      { steamid: ct, name: 'ct' },
      { steamid: t, name: 't' }
    ],
    parseEvents: () => events,
    parseTicks: (_file, _fields, ticks) =>
      ticks.flatMap(tick => [
        {
          tick,
          steamid: ct,
          name: 'ct',
          team_num: 3,
          balance: 800,
          cash_spent_this_round: 0,
          current_equip_value: 0,
          armor_value: 0,
          has_helmet: false,
          has_defuser: false,
          inventory: [],
          is_alive: true,
          health: 100,
          user_id: 0
        },
        {
          tick,
          steamid: t,
          name: 't',
          team_num: 2,
          balance: 800,
          cash_spent_this_round: 0,
          current_equip_value: 0,
          armor_value: 0,
          has_helmet: false,
          has_defuser: false,
          inventory: [],
          is_alive: true,
          health: 100,
          user_id: 1
        }
      ])
  };
  const gt = extractDemoGroundTruth('fake.dem', { parser });
  const round = gt.rounds[0];
  assert.equal(round.reason, 'ct_killed');
  assert.equal(round.planted, true);
  assert.equal(round.exploded, false, 'detonation after round_end is not the round ending');
  assert.equal(
    round.bombEvents.some(b => b.type === 'exploded'),
    true,
    'late event retained for diagnostics'
  );
});

test('extractDemoGroundTruth swaps side-attached scores at half start', () => {
  const events = [{ event_name: 'begin_new_match', tick: 1, is_warmup_period: false }];
  for (let round = 1; round <= 14; round++) {
    const base = round * 100;
    const winner = round <= 12 ? 'CT' : 'T';
    events.push(
      { event_name: 'round_start', tick: base, is_warmup_period: false },
      { event_name: 'round_freeze_end', tick: base + 10, is_warmup_period: false },
      {
        event_name: 'round_end',
        tick: base + 50,
        winner,
        reason: round <= 12 ? 't_killed' : 'ct_killed',
        is_warmup_period: false
      }
    );
  }
  const parser = {
    parseHeader: () => ({ map: 'de_test' }),
    parsePlayerInfo: () => [],
    parseEvents: () => events,
    parseTicks: () => []
  };
  const gt = extractDemoGroundTruth('fake.dem', { parser });
  assert.equal(gt.rounds.length, 14);
  assert.deepEqual(gt.rounds[11].scoreAfter, { CT: 12, T: 0 });
  assert.deepEqual(gt.rounds[12].scoreBefore, { CT: 0, T: 12 });
  assert.deepEqual(gt.rounds[12].scoreAfter, { CT: 0, T: 13 });
  assert.deepEqual(gt.rounds[13].scoreAfter, { CT: 0, T: 14 });
});
