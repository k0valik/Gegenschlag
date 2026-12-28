const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const { aimOddity, summarizeAim } = require('../src/lib/aim');
const { buildMatchStats } = require('../src/lib/stats');
const { scoreIntegrity } = require('../src/lib/integrity');

const A = '76561190000000001',
  B = '76561190000000002',
  C = '76561190000000003';
const core = {
  tickrate: 64,
  players: [
    { steamid: A, name: 'Ann' },
    { steamid: B, name: 'Bob' },
    { steamid: C, name: 'Cat' }
  ],
  rounds: [
    {
      num: 1,
      startTick: 0,
      freezeEndTick: 100,
      endTick: 50000,
      winner: 'T',
      roster: { [A]: { team: 'T', alive: true }, [B]: { team: 'T', alive: true }, [C]: { team: 'CT', alive: true } }
    }
  ],
  kills: []
};

test('aimOddity flags only numbers past the thresholds, and only with enough samples', () => {
  assert.deepEqual(
    aimOddity({
      reaction: 450,
      reactionN: 30,
      fastReactions: 0.05,
      timeToDamage: 520,
      timeToDamageN: 20,
      crosshair: 5,
      crosshairN: 40,
      firstBullet: 0.3,
      firstBulletN: 30
    }),
    {}
  );
  assert.deepEqual(
    aimOddity({ reaction: 330, reactionN: 30, fastReactions: 0.25, crosshair: 1.5, crosshairN: 40, timeToDamage: 350, timeToDamageN: 12 }),
    { reaction: 'unusual', fastReactions: 'very', crosshair: 'very', timeToDamage: 'unusual' }
  );
  assert.deepEqual(aimOddity({ reaction: 200, reactionN: 14, fastReactions: 0.9, firstBullet: 0.9, firstBulletN: 3 }), {});
});

test('match stats count utility thrown and harm done to teammates, per side too', () => {
  const events = {
    damage: [
      { attacker: A, attackerTeam: 'T', victim: C, victimTeam: 'CT', dmg: 40, weapon: 'hegrenade' },
      { attacker: A, attackerTeam: 'T', victim: C, victimTeam: 'CT', dmg: 20, weapon: 'inferno' },
      { attacker: A, attackerTeam: 'T', victim: B, victimTeam: 'T', dmg: 30, weapon: 'ak47' },
      { attacker: A, attackerTeam: 'T', victim: B, victimTeam: 'T', dmg: 15, weapon: 'hegrenade' },
      { attacker: A, attackerTeam: 'T', victim: B, victimTeam: 'T', dmg: 8, weapon: 'molotov' },
      { attacker: A, attackerTeam: 'T', victim: A, victimTeam: 'T', dmg: 50, weapon: 'hegrenade' }
    ],
    blinds: [
      { attacker: A, attackerTeam: 'T', victim: C, victimTeam: 'CT', duration: 2.5 },
      { attacker: A, attackerTeam: 'T', victim: C, victimTeam: 'CT', duration: 0.3 },
      { attacker: A, attackerTeam: 'T', victim: B, victimTeam: 'T', duration: 1.25 },
      { attacker: A, attackerTeam: 'T', victim: A, victimTeam: 'T', duration: 3 }
    ],
    throws: [
      [200, 1, A, 0, 0, 0, 'flashbang'],
      [300, 1, A, 0, 0, 0, 'hegrenade'],
      [400, 1, A, 0, 0, 0, 'incgrenade'],
      [500, 1, A, 0, 0, 0, 'smokegrenade'],
      [600, 1, C, 0, 0, 0, 'molotov']
    ]
  };
  const st = buildMatchStats(core, events, A, { sides: true });
  const a = st.teams.flatMap(t => t.players).find(p => p.steamid === A);
  assert.equal(a.damage, 60);
  assert.equal(a.heDamage, 40);
  assert.equal(a.fireDamage, 20);
  assert.equal(a.teamDamage, 53);
  assert.equal(a.teamHeDamage, 15);
  assert.equal(a.teamFireDamage, 8);
  assert.equal(a.enemiesFlashed, 1);
  assert.equal(a.enemyBlindTime, 2.5);
  assert.equal(a.teamFlashed, 1);
  assert.equal(a.teamBlindTime, 1.25);
  assert.deepEqual(a.thrown, { flash: 1, he: 1, fire: 1, smoke: 1, decoy: 0 });
  const ct = st.sides.CT.teams.flatMap(t => t.players);
  assert.equal(ct.find(p => p.steamid === A)?.thrown.flash ?? 0, 0);
  assert.equal(ct.find(p => p.steamid === C).thrown.fire, 1);
});

// 20 enemies coming into view, each shot at `delay` ticks later with a fresh, aimed first bullet.
function aimFacts(delay) {
  const eng = [],
    shots = [];
  for (let i = 0; i < 20; i++) {
    const t = 1000 + i * 1000;
    eng.push([t, C, 3, 800, -1, 0, 0]);
    shots.push([t + delay, 0, 0, 8, 255, 0, C]);
  }
  return { version: 2, los: true, tickrate: 64, weapons: ['ak47'], players: { [A]: { shots, eng }, [B]: { shots: [], eng: [] } } };
}
const facts = () => {
  const p = () => ({
    aliveTicks: 40000,
    kills: 5,
    hs: 2,
    snaps: { big: 0, list: [] },
    hidden: { on: 0, n: 0, tracks: [] },
    contact: { on: 0, n: 0, list: [] },
    wallHits: []
  });
  return { tickrate: 64, los: true, players: { [A]: p(), [B]: p(), [C]: p() } };
};

test('instant reactions raise the integrity level; normal ones do not, and no aim data shows —', () => {
  const sig = (aim, id = A) => scoreIntegrity(facts(), core, A, aim).players.find(p => p.steamid === id);
  const fast = sig(aimFacts(6)); // 94 ms
  assert.equal(fast.signals.find(s => s.key === 'reaction').level, 'very');
  assert.equal(fast.level, 'very');
  assert.match(fast.signals.find(s => s.key === 'reaction').display, /^100% · median 94 ms$/);
  const human = sig(aimFacts(28)); // 438 ms
  assert.equal(human.signals.find(s => s.key === 'reaction').level, 'normal');
  assert.equal(human.level, 'normal');
  assert.equal(sig(null).signals.find(s => s.key === 'reaction').display, '—');
  assert.equal(sig(aimFacts(6), B).signals.find(s => s.key === 'reaction').display, '—');
});

test('the Aim summary carries reaction time and its warnings', () => {
  const p = summarizeAim(aimFacts(6), core, A).players.find(x => x.steamid === A);
  assert.equal(p.reaction, 94);
  assert.equal(p.reactionN, 20);
  assert.equal(p.fastReactions, 1);
  assert.deepEqual(p.odd, { reaction: 'very', fastReactions: 'very' });
  assert.equal(p.rounds[0][9].length, 20);
});

test('scoreboard behaviour flags and integrity warnings', () => {
  const source = fs.readFileSync(require.resolve('../src/renderer/match-stats.js'), 'utf8');
  const context = vm.createContext({ WARN_LABEL: { unusual: 'Unusual', very: 'Very unusual' } });
  vm.runInContext(`${source}\nthis.__ms = { SB_BEHAVIOUR, SB_UTILITY, integWarn };`, context);
  const { SB_BEHAVIOUR, SB_UTILITY, integWarn } = context.__ms;
  const flag = (k, p) => SB_BEHAVIOUR.find(c => c[0] === k)[5](p);
  assert.equal(flag('TDMG', { teamDamage: 99 }), null);
  assert.equal(flag('TDMG', { teamDamage: 100 }), 'unusual');
  assert.equal(flag('TK', { teamKills: 1 }), 'unusual');
  assert.equal(flag('TF', { teamFlashed: 7 }), null);
  const blind = SB_UTILITY.find(c => c[0] === 'Blind');
  assert.equal(blind[3]({ enemyBlindTime: 5, enemiesFlashed: 2 }), '2.50 s');
  assert.equal(blind[3]({ enemyBlindTime: 0, enemiesFlashed: 0 }), '—');
  assert.equal(integWarn({ level: 'normal', signals: [] }), null);
  const w = integWarn({
    level: 'very',
    signals: [
      { label: 'Instant reactions', display: '40%', level: 'very' },
      { label: 'Wall hits', display: '0', level: 'normal' }
    ]
  });
  assert.equal(w.level, 'very');
  assert.match(w.text, /Instant reactions: 40%/);
  assert.doesNotMatch(w.text, /Wall hits/);
});

test('hidden tracking requires target motion and pre-aimed-from-cover is counted separately', () => {
  const { isTracking } = require('../src/lib/integrity');
  const tr = 64;
  assert.equal(isTracking({ tick: 0, end: 64, sweep: 10, move: 0 }, tr), false, 'static target is not tracked');
  assert.equal(isTracking({ tick: 0, end: 64, sweep: 10, move: 25 }, tr), true, 'moving target is tracked');
  assert.equal(isTracking({ tick: 0, end: 64, sweep: 1, move: 100 }, tr), false, 'slow view drift is not tracking');
  assert.equal(isTracking({ tick: 0, end: 64, sweep: 10 }, tr), true, 'legacy track without move keeps old rule');

  const f = facts();
  f.players[A].contact = {
    n: 25,
    on: 6,
    fromHidden: 2,
    list: [{ tick: 1500, target: C, err: 0.8, dist: 500, fromHidden: true, hiddenSec: 1.4 }]
  };
  f.players[A].hidden.tracks = [{ tick: 1000, end: 1500, target: C, sweep: 12, move: 0 }]; // static: filtered out
  const scored = scoreIntegrity(f, core, A).players.find(p => p.steamid === A);
  const hp = scored.signals.find(s => s.key === 'hiddenPreaim');
  assert.equal(hp.value, 2);
  assert.equal(hp.level, 'unusual');
  assert.equal(hp.display, '2 of 25 cover appearances');
  assert.equal(scored.signals.find(s => s.key === 'tracking').value, 0);
  const m = scored.moments.find(x => x.kind === 'contact');
  assert.equal(m.strong, true);
  assert.match(m.text, /behind cover for 1\.4 s/);

  // One contact stays normal even with enough appearances; too few appearances is unavailable.
  const one = facts();
  one.players[A].contact = { n: 25, on: 1, fromHidden: 1, list: [] };
  const oneHp = scoreIntegrity(one, core, A)
    .players.find(p => p.steamid === A)
    .signals.find(s => s.key === 'hiddenPreaim');
  assert.equal(oneHp.value, 1);
  assert.equal(oneHp.level, 'normal');
  const lowDenominator = facts();
  lowDenominator.players[A].contact = { n: 19, on: 5, fromHidden: 3, list: [] };
  const lowHp = scoreIntegrity(lowDenominator, core, A)
    .players.find(p => p.steamid === A)
    .signals.find(s => s.key === 'hiddenPreaim');
  assert.equal(lowHp.value, null);
  assert.equal(lowHp.level, 'normal');
  assert.equal(lowHp.display, '—');
  assert.equal(lowDenominator.players[A].contact.fromHidden, 3, 'raw count stays in facts');
  const three = facts();
  three.players[A].contact = { n: 25, on: 5, fromHidden: 3, list: [] };
  const threeHp = scoreIntegrity(three, core, A)
    .players.find(p => p.steamid === A)
    .signals.find(s => s.key === 'hiddenPreaim');
  assert.equal(threeHp.level, 'very');
});

test('isolated no-mouse snaps consume beforeErr/isolated, are sample-gated and enrich snap moments', () => {
  const f = facts();
  const snap = over => ({
    tick: 1000,
    deg: 12,
    mouse: 0.4,
    target: C,
    err: 0.4,
    beforeErr: 9,
    isolated: true,
    shot: true,
    scoped: false,
    ...over
  });
  f.players[A].snaps = {
    big: 12,
    list: [
      snap({ tick: 1000 }), // clean isolated snap
      snap({ tick: 1100, isolated: false }), // neighboring motion: not clean
      snap({ tick: 1200, beforeErr: 0.5 }), // did not start off target
      snap({ tick: 1300, err: 4 }) // did not land on target
    ]
  };
  const scored = scoreIntegrity(f, core, A).players.find(p => p.steamid === A);
  const iso = scored.signals.find(s => s.key === 'isolatedSnaps');
  assert.equal(iso.value, 1);
  assert.equal(iso.level, 'normal');
  const moment = scored.moments.find(m => m.kind === 'snap' && m.tick === 1000);
  assert.equal(moment.isolated, true);
  assert.equal(moment.beforeErr, 9);
  assert.match(moment.text, /9° → 0\.4° aim error/);
  assert.match(moment.text, /on a quiet tick/);

  f.players[A].snaps.list.push(snap({ tick: 1400 }));
  const two = scoreIntegrity(f, core, A).players.find(p => p.steamid === A);
  assert.equal(two.signals.find(s => s.key === 'isolatedSnaps').value, 2);
  assert.equal(two.signals.find(s => s.key === 'isolatedSnaps').level, 'unusual');

  const lowSample = facts();
  lowSample.players[A].snaps = { big: 9, list: [snap({ tick: 1000 }), snap({ tick: 1400 })] };
  const low = scoreIntegrity(lowSample, core, A)
    .players.find(p => p.steamid === A)
    .signals.find(s => s.key === 'isolatedSnaps');
  assert.equal(low.value, null);
  assert.equal(low.level, 'normal');
  assert.equal(lowSample.players[A].snaps.list[0].isolated, true, 'raw snap facts stay untouched');
});

test('irregular kill context counts only risky enemy gun kills and needs a sample gate', () => {
  const { IRREGULAR, irregularKillEvidence, scoreIntegrity } = require('../src/lib/integrity');
  const kill = (over = {}) => ({
    tick: 1000,
    round: 1,
    attacker: A,
    attackerTeam: 'T',
    victim: C,
    victimTeam: 'CT',
    weapon: 'ak47',
    headshot: true,
    inAir: true,
    distance: 25,
    ...over
  });
  const three = {
    ...core,
    kills: [
      kill({ tick: 1000 }),
      kill({ tick: 1100 }),
      kill({ tick: 1200 }),
      kill({ tick: 1300, inAir: false, wallbang: true }), // plain wallbang is too common
      kill({ tick: 1400, victimTeam: 'T' }) // team kill ignored
    ]
  };
  const irr = irregularKillEvidence(three);
  assert.equal(irr[A].count, 3);
  assert.equal(irr[A].points, 3 * (IRREGULAR.basePoints + IRREGULAR.airPoints + IRREGULAR.headshotPoints + IRREGULAR.longPoints));
  const f = facts();
  const sig = scoreIntegrity(f, three, A).players.find(p => p.steamid === A);
  const irrSig = sig.signals.find(s => s.key === 'irregular');
  assert.equal(irrSig.value, 15);
  assert.equal(irrSig.level, 'very');
  assert.equal(sig.moments.filter(m => m.kind === 'irregular').length, 3);

  const one = { ...core, kills: [kill({ tick: 1000 })] };
  const oneSig = scoreIntegrity(f, one, A)
    .players.find(p => p.steamid === A)
    .signals.find(s => s.key === 'irregular');
  assert.equal(oneSig.value, 0);
  assert.equal(oneSig.level, 'normal');
  assert.equal(oneSig.display, '1 kill · 5 pts');
});

test('integrity surfaces convergence and landing evidence from aim facts', () => {
  const aim = {
    version: 4,
    los: true,
    tickrate: 64,
    weapons: ['ak47'],
    players: {
      [A]: {
        eng: Array.from({ length: 16 }, (_, i) => [1000 + i * 200, C, 1, 500, -1, 0, 0]),
        shots: Array.from({ length: 16 }, (_, i) => [1000 + i * 200, 0, 0, 8, 255, 1, C]),
        kin: Array.from({ length: 16 }, () => ({
          valid: true,
          shotTick: 1000,
          reactionMs: 0,
          snapStepDeg: 8,
          snapBeforeErrDeg: 10,
          snapAfterErrDeg: 0.2,
          snapFinalErrDeg: 0.2,
          snapJitterFlips: 0,
          snapWindowTicks: 10
        }))
      }
    }
  };
  for (let i = 0; i < 16; i++) aim.players[A].kin[i].shotTick = aim.players[A].shots[i][0];
  const sig = scoreIntegrity(facts(), core, A, aim).players.find(p => p.steamid === A);
  assert.equal(sig.signals.find(s => s.key === 'convergence').value, 16);
  assert.equal(sig.signals.find(s => s.key === 'landing').value, 16);
  assert.equal(sig.moments.filter(m => m.kind === 'convergence').length, 16);
  assert.equal(sig.moments.filter(m => m.kind === 'landing').length, 16);
});
