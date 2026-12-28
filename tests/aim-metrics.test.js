const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { AimCollector, AIM_VERSION, summarizeAim, aimTotals, freshTicks } = require('../src/lib/aim');
const { ALIVE, CT, T, NOCMD } = require('../src/lib/sight');
const { validateAimFacts } = require('../src/lib/aimValidation');

const A = '76561190000000001',
  B = '76561190000000002',
  C = '76561190000000003';

function makeP(ids, maxTick) {
  return ids.map(() => ({
    x: new Float32Array(maxTick).fill(NaN),
    y: new Float32Array(maxTick).fill(NaN),
    z: new Float32Array(maxTick).fill(NaN),
    pitch: new Float32Array(maxTick).fill(NaN),
    yaw: new Float32Array(maxTick).fill(NaN),
    speed: new Float32Array(maxTick).fill(NaN),
    flags: new Uint8Array(maxTick)
  }));
}

function setP(P, p, t, { x = 0, y = 0, z = 0, yaw = 0, pitch = 0, flags, speed = 0 }) {
  const a = P[p];
  a.x[t] = x;
  a.y[t] = y;
  a.z[t] = z;
  a.yaw[t] = yaw;
  a.pitch[t] = pitch;
  a.speed[t] = speed;
  a.flags[t] = flags;
}

test('AimCollector sight: an enemy visible outside the FOV does not consume the appearance event', () => {
  const maxTick = 200;
  const P = makeP([A, B, C], maxTick);
  // A on CT, B/C on T. A starts facing +x (B), then turns to +y (C) at tick 20.
  for (let t = 0; t < maxTick; t++) {
    const yaw = t >= 20 ? 90 : 0;
    setP(P, 0, t, { x: 0, y: 0, z: 0, yaw, pitch: 0, flags: ALIVE | CT });
    setP(P, 1, t, { x: 100, y: 0, z: 0, yaw: 180, pitch: 0, flags: ALIVE | T });
    setP(P, 2, t, { x: 0, y: 100, z: 0, yaw: 180, pitch: 0, flags: ALIVE | T });
  }
  const los = (p, q, t) => !(q === 2 && t >= 23 && t <= 81);
  const collector = new AimCollector({
    ids: [A, B, C],
    P,
    tr: 64,
    los,
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  for (const t of [10, 12, 14, 16, 18]) {
    collector.sight(0, 1, t, true); // B in front
    collector.sight(0, 2, t, true); // C visible but 90° to the side
  }
  collector.sight(0, 2, 20, true); // A turns to C: this is C "coming into view"
  collector.sight(0, 2, 22, true); // still in view: no duplicate
  collector.sight(0, 2, 82, true); // out of sight > 0.5 s, then visible again
  const eng = collector.eng[0];
  const times = eng.map(e => [e[0], e[1]]);
  assert.deepEqual(times, [
    [9, 1],
    [20, 2],
    [82, 2]
  ]); // B refinement t-1, C first in-view tick, C after gap
  assert.equal(eng[0][2], 1.1); // head is 2 units lower than eye over 100 units
  assert.equal(eng[0][3], 100);
});

test('AimCollector finish: kill-tick body aim, real velocity, target matching and gun-only strict TTD', () => {
  const maxTick = 200;
  const P = makeP([A, B, C], maxTick);
  for (let t = 4; t < maxTick; t++) {
    setP(P, 0, t, { x: 0, y: 0, z: 0, yaw: 0, pitch: 0, flags: ALIVE | CT, speed: 50 });
    setP(P, 1, t, { x: 200, y: 0, z: 0, yaw: 180, pitch: 0, flags: ALIVE | T, speed: 0 });
    setP(P, 2, t, { x: 0, y: 200, z: 0, yaw: 180, pitch: 0, flags: ALIVE | T, speed: 0 });
  }
  // B is killed on the shot tick: server tick arrays already show B dead at t=10.
  setP(P, 1, 10, { x: 200, y: 0, z: 0, yaw: 180, pitch: 0, flags: T, speed: 0 });
  const collector = new AimCollector({
    ids: [A, B, C],
    P,
    tr: 64,
    los: () => true,
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  collector.sight(0, 1, 4, true);
  collector.eng[0].push([4, 2, 0, 200]); // C appeared too, but the shot is aimed at B
  const events = [
    { event_name: 'player_hurt', tick: 5, attacker_steamid: A, user_steamid: B, weapon: 'hegrenade', hitgroup: 'generic' },
    { event_name: 'weapon_fire', tick: 10, user_steamid: A, weapon: 'weapon_ak47' },
    { event_name: 'player_hurt', tick: 10, attacker_steamid: A, user_steamid: B, weapon: 'ak47', hitgroup: 'head' },
    { event_name: 'player_death', tick: 10, attacker_steamid: A, user_steamid: B, weapon: 'ak47' },
    { event_name: 'player_hurt', tick: 12, attacker_steamid: B, user_steamid: A, weapon: 'ak47', hitgroup: 'chest' }
  ];
  const facts = { ...collector.finish(events, maxTick), los: true };
  assert.equal(facts.version, AIM_VERSION);
  const shot = facts.players[A].shots[0];
  assert.deepEqual(shot, [10, 0, 50, 8, 255, 2, B]);
  const eng = facts.players[A].eng;
  assert.equal(eng.length, 2);
  const b = eng.find(e => e[1] === B);
  assert.equal(b[0], 4);
  assert.equal(b[4], 6); // gun hurt at 10 - appearance at 4
  assert.equal(b[5], 1); // A gun-damaged first (utility at 5 ignored, enemy gun at 12 later)
  assert.equal(eng.find(e => e[1] === C)[5], 0);

  const core = {
    tickrate: 64,
    map: 'de_test',
    players: [
      { steamid: A, name: 'Alpha' },
      { steamid: B, name: 'Bravo' },
      { steamid: C, name: 'Charlie' }
    ],
    rounds: [
      {
        num: 1,
        startTick: 0,
        freezeEndTick: 1,
        endTick: 190,
        winner: 'CT',
        roster: {
          [A]: { team: 'CT', alive: true },
          [B]: { team: 'T', alive: true },
          [C]: { team: 'T', alive: true }
        }
      }
    ],
    kills: []
  };
  const summary = summarizeAim(facts, core, A);
  const alpha = summary.players.find(p => p.steamid === A);
  assert.equal(summary.visibility, 'geometry');
  assert.equal(alpha.reactionN, 1); // only B, not the unrelated C appearance
  assert.equal(alpha.reaction, Math.round((6 * 1000) / 64));
  assert.equal(alpha.timeToDamageN, 1);
  assert.equal(alpha.timeToDamage, Math.round((6 * 1000) / 64));
  assert.equal(alpha.firstBulletN, 1);
  assert.equal(alpha.firstBullet, 1);
  assert.equal(alpha.counterStrafe, 1);
  assert.equal(alpha.hits, 1);
  assert.equal(alpha.headHits, 1);

  // Same-tick gun damage on both sides is a trade, not "hit first": no TTD sample.
  const tieCollector = new AimCollector({
    ids: [A, B],
    P,
    tr: 64,
    los: () => true,
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  tieCollector.eng[0].push([4, 1, 0, 200]);
  const tie = tieCollector.finish(
    [
      { event_name: 'weapon_fire', tick: 10, user_steamid: A, weapon: 'weapon_ak47' },
      { event_name: 'player_hurt', tick: 10, attacker_steamid: A, user_steamid: B, weapon: 'ak47', hitgroup: 'chest' },
      { event_name: 'player_hurt', tick: 10, attacker_steamid: B, user_steamid: A, weapon: 'ak47', hitgroup: 'chest' }
    ],
    maxTick
  );
  assert.equal(tie.players[A].eng[0][5], 0);
  assert.equal(aimTotals({ ...tie, los: true }, A).ttd.length, 0);
});

test('radar fallback suppresses anomaly warnings and keeps los=false through totals/validation', () => {
  const core = {
    tickrate: 64,
    map: 'de_test',
    players: [
      { steamid: A, name: 'Alpha' },
      { steamid: B, name: 'Bravo' }
    ],
    rounds: [
      {
        num: 1,
        startTick: 0,
        freezeEndTick: 1,
        endTick: 1000,
        winner: 'CT',
        roster: { [A]: { team: 'CT', alive: true }, [B]: { team: 'T', alive: true } }
      }
    ],
    kills: []
  };
  const shots = [],
    eng = [];
  for (let i = 0; i < 20; i++) {
    const t = 100 + i * 100;
    eng.push([t, B, 1, 500, 2, 1, 1]);
    shots.push([t + 1, 0, 0, 8, 255, 1, B]);
  }
  const facts = { version: AIM_VERSION, tickrate: 64, weapons: ['ak47'], los: false, players: { [A]: { shots, eng } } };
  const summary = summarizeAim(facts, core, A);
  assert.equal(summary.visibility, 'radar');
  assert.deepEqual(summary.players[0].odd, {});
  assert.equal(aimTotals(facts, A).los, false);
  const result = validateAimFacts({ core, aim: facts });
  assert.equal(result.ok, true);
  assert.equal(result.visibility, 'radar');
  assert.equal(result.pooled.reaction.n, 20);
});

test('overview aggregation drops radar-fallback timing samples and keeps geometry samples', () => {
  const { aggregate, TILES } = require('../src/renderer/overview-stats');
  const match = (aim, date = 1) => ({ date, rounds: 10, kills: 5, deaths: 5, clutches: {}, multi: {}, weapons: {}, aim });
  const matches = [
    match({ los: true, reaction: [300, 400], ttd: [350, 450] }),
    match({ los: false, reaction: [0, 10], ttd: [1, 2] }),
    match({ reaction: [500], ttd: [550] }) // legacy/unknown vis treated as normal
  ];
  const totals = aggregate(matches);
  assert.equal(totals.aimFallback, 1);
  assert.deepEqual(Array.from(totals.aim.reaction), [300, 400, 500]);
  assert.deepEqual(Array.from(totals.aim.ttd), [350, 450, 550]);
  const reaction = TILES.find(t => t.k === 'Reaction time');
  const damage = TILES.find(t => t.k === 'Time to Damage');
  assert.equal(reaction.m(matches[1]), null);
  assert.equal(damage.m(matches[1]), null);
  assert.equal(reaction.t(totals), 400);
  assert.equal(reaction.samples(totals), 3);
  assert.equal(damage.t(totals), 450);
  assert.equal(damage.samples(totals), 3);
  assert.equal(freshTicks(64), 32);
  assert.equal(freshTicks(128), 64);
});

test('reactionsOf ignores radar-fallback aim facts and wrong-target shots', () => {
  const { reactionsOf } = require('../src/lib/killMoves');
  const core = {
    tickrate: 64,
    kills: [
      {
        tick: 1100,
        attacker: A,
        attackerTeam: 'T',
        victim: B,
        victimTeam: 'CT',
        weapon: 'ak47'
      }
    ]
  };
  const aim = {
    tickrate: 64,
    los: true,
    players: {
      [A]: {
        eng: [[1000, B, 2, 500, 10, 1, 1]],
        shots: [
          [1004, 0, 0, 8, 255, 0, C], // aimed at another enemy
          [1008, 0, 0, 8, 255, 1, B]
        ]
      }
    }
  };
  assert.deepEqual(reactionsOf(aim, core), [125]);
  assert.deepEqual(reactionsOf({ ...aim, los: false }, core), [null]);
});

test('AimCollector stores pre-visibility aim, snap convergence and validates new facts', () => {
  const maxTick = 200;
  const P = makeP([A, B], maxTick);
  for (let t = 0; t < maxTick; t++) {
    // Target B sits exactly at head height (+2 z means head z = 64 = eye z) 200 units along +x.
    const yaw = t < 100 ? 10 : t <= 108 ? 20 : 0;
    setP(P, 0, t, { x: 0, y: 0, z: 0, yaw, pitch: 0, flags: ALIVE | CT });
    setP(P, 1, t, { x: 200, y: 0, z: 2, yaw: 180, pitch: 0, flags: ALIVE | T });
  }
  const collector = new AimCollector({
    ids: [A, B],
    P,
    tr: 64,
    los: (p, q, t) => t !== 99, // do not refine the appearance back one tick
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  collector.sight(0, 1, 100, true);
  const hurt = { event_name: 'player_hurt', tick: 110, attacker_steamid: A, user_steamid: B, weapon: 'ak47', hitgroup: 'head' };
  const fire = { event_name: 'weapon_fire', tick: 110, user_steamid: A, weapon: 'weapon_ak47' };
  const facts = { ...collector.finish([hurt, fire], maxTick), los: true };
  const f = facts.players[A];
  assert.equal(f.pre.length, f.eng.length);
  assert.ok(Math.abs(f.pre[0] - 10) < 0.6, `pre-visibility aim ~10°, got ${f.pre[0]}`);
  const k = f.kin[0];
  assert.equal(k.valid, true);
  assert.ok(k.snapStepDeg > 15, `snap step ~20°, got ${k.snapStepDeg}`);
  assert.ok(k.snapBeforeErrDeg > 15);
  assert.ok(k.snapAfterErrDeg < 0.5);
  assert.ok(k.snapFinalErrDeg < 0.5);
  assert.equal(k.snapJitterFlips, 0);
  const { convergenceClass } = require('../src/lib/aim');
  assert.equal(convergenceClass(k), 'strong');
  assert.equal(convergenceClass({ ...k, snapJitterFlips: 1 }), null);

  const core = {
    tickrate: 64,
    map: 'de_test',
    players: [
      { steamid: A, name: 'Alpha' },
      { steamid: B, name: 'Bravo' }
    ],
    rounds: [
      {
        num: 1,
        startTick: 0,
        freezeEndTick: 1,
        endTick: 190,
        winner: 'CT',
        roster: { [A]: { team: 'CT', alive: true }, [B]: { team: 'T', alive: true } }
      }
    ],
    kills: []
  };
  const summary = summarizeAim(facts, core, A);
  const alpha = summary.players.find(p => p.steamid === A);
  assert.ok(Math.abs(alpha.preAim - 10) < 0.6);
  assert.equal(alpha.preAimN, 1);
  assert.equal(alpha.convergenceN, 1);
  assert.equal(alpha.convergenceEligibleN, 1);
  assert.equal(alpha.convergenceShare, 1);
  assert.equal(alpha.convergenceStrongN, 1);
  assert.equal(alpha.convergenceSubtleN, 0);
  assert.equal(alpha.landingInstantN, 0);
  assert.equal(alpha.landingInstantShare, 0);
  assert.equal(alpha.ttdSub100, 0);
  assert.equal(alpha.rounds[0].length, 15);
  assert.equal(alpha.rounds[0][10].length, 1);
  assert.equal(alpha.rounds[0][11].length, 1);
  assert.equal(alpha.rounds[0][12], 1);
  assert.deepEqual(alpha.rounds[0][13], []);
  assert.deepEqual(alpha.rounds[0][14], []);
  const totals = aimTotals(facts, A);
  assert.equal(totals.convergenceN, 1);
  assert.equal(totals.convergenceEligibleN, 1);
  assert.equal(totals.convergenceShare, 1);
  assert.equal(totals.convergenceStrongN, 1);
  assert.equal(totals.convergenceSubtleN, 0);
  assert.equal(totals.preAimSamples.length, 1);
  assert.equal(totals.preAimN, 1);
  assert.equal(totals.landingInstantShare, 0);
  assert.equal(totals.convergence[0].class, 'strong');
  const result = validateAimFacts({ core, aim: facts });
  assert.equal(result.ok, true, result.issues.join('\n'));

  // Facts validation catches misaligned pre arrays and out-of-range raw snap fields.
  const broken = {
    ...facts,
    players: {
      [A]: {
        ...facts.players[A],
        pre: [10, 20],
        kin: facts.players[A].kin.map(k => ({ ...k, snapStepDeg: 200 }))
      }
    }
  };
  const bad = validateAimFacts({ core, aim: broken });
  assert.equal(bad.ok, false);
  assert(bad.issues.some(x => /pre must be an array aligned with eng/.test(x)));
  assert(bad.issues.some(x => /snapStepDeg out of range/.test(x)));
});

test('AimCollector marks first-tick landed shots and 100 ms TTD share', () => {
  const maxTick = 200;
  const P = makeP([A, B], maxTick);
  for (let t = 0; t < maxTick; t++) {
    setP(P, 0, t, { x: 0, y: 0, z: 0, yaw: 0, pitch: 0, flags: ALIVE | CT });
    setP(P, 1, t, { x: 200, y: 0, z: 2, yaw: 180, pitch: 0, flags: ALIVE | T });
  }
  const collector = new AimCollector({
    ids: [A, B],
    P,
    tr: 64,
    los: (p, q, t) => t !== 99,
    F: { ALIVE, CT, T, SCOPED: 16, DUCK: 32, AIR: 128, NOCMD }
  });
  collector.sight(0, 1, 100, true);
  const events = [
    { event_name: 'weapon_fire', tick: 100, user_steamid: A, weapon: 'weapon_ak47' },
    { event_name: 'player_hurt', tick: 100, attacker_steamid: A, user_steamid: B, weapon: 'ak47', hitgroup: 'chest' }
  ];
  const facts = { ...collector.finish(events, maxTick), los: true };
  const core = {
    tickrate: 64,
    map: 'de_test',
    players: [
      { steamid: A, name: 'Alpha' },
      { steamid: B, name: 'Bravo' }
    ],
    rounds: [
      {
        num: 1,
        startTick: 0,
        freezeEndTick: 1,
        endTick: 190,
        winner: 'CT',
        roster: { [A]: { team: 'CT', alive: true }, [B]: { team: 'T', alive: true } }
      }
    ],
    kills: []
  };
  const summary = summarizeAim(facts, core, A);
  const alpha = summary.players.find(p => p.steamid === A);
  assert.equal(alpha.landingInstantN, 1);
  assert.equal(alpha.landingFastN, 1);
  assert.equal(alpha.landingInstantShare, 1);
  assert.equal(alpha.ttdSub100, 1);
  assert.equal(alpha.rounds[0][13].length, 1);
  assert.equal(alpha.rounds[0][14].length, 1);
  const totals = aimTotals(facts, A);
  assert.equal(totals.landingInstantN, 1);
  assert.equal(totals.landingInstant[0].reactionMs, 0);
  assert.equal(totals.landingInstantShare, 1);
  assert.equal(totals.landingFastN, 1);
  assert.equal(totals.landingFast.length, 1);
  assert.equal(totals.ttdSub100, 1); // first damage on the same tick as the appearance
});
