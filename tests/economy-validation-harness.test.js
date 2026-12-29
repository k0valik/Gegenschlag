const test = require('node:test');
const assert = require('node:assert/strict');
const { effectiveRoundNumberForPayload, observationBatchesForRound, selectLivePayloads } = require('../scripts/validate-economy-corpus');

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
