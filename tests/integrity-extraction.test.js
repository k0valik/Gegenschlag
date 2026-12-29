const test = require('node:test');
const assert = require('node:assert/strict');
const parser = require('../src/lib/parserAdapter');
const { extractIntegrity, INTEGRITY_VERSION } = require('../src/lib/integrity');
const { AIM_VERSION } = require('../src/lib/aim');

const A = '76561190000000001',
  B = '76561190000000002';

test('extractIntegrity links a hidden track to the following appearance and stores raw snap evidence', () => {
  const endTick = 90;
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
        freezeEndTick: 0,
        endTick,
        winner: 'CT',
        roster: { [A]: { team: 'CT', alive: true }, [B]: { team: 'T', alive: true } }
      }
    ],
    kills: []
  };

  const originalParseTicks = parser.parseTicks;
  const originalParseEvents = parser.parseEvents;
  const rows = [];
  for (let t = 0; t <= endTick; t++) {
    // B is hidden and silent behind cover until tick 44, moving across the crosshair while A tracks.
    const hidden = t <= 42;
    const bY = t <= 40 ? -60 + (120 * t) / 40 : 60;
    const aYaw = t <= 44 ? (Math.atan2(bY, 500) * 180) / Math.PI : t < 61 ? 0 : 20;
    const bX = t <= 44 ? 500 : 500;
    const bPosY = t <= 44 ? bY : 182;
    const spottedByA = t >= 44 ? [A] : [];
    // player A
    rows.push({
      tick: t,
      steamid: A,
      X: 0,
      Y: 0,
      Z: 0,
      velocity_X: 0,
      velocity_Y: 0,
      usercmd_viewangle_x: 0,
      usercmd_viewangle_y: aYaw,
      usercmd_mouse_dx: 0,
      usercmd_mouse_dy: 0,
      is_alive: true,
      team_num: 3,
      duck_amount: 0,
      usercmd_consumed_server_angle_changes: false,
      approximate_spotted_by: [],
      is_scoped: false,
      is_airborne: false
    });
    // player B (height offset so the body centre matches eye level)
    rows.push({
      tick: t,
      steamid: B,
      X: bX,
      Y: bPosY,
      Z: 14,
      velocity_X: 0,
      velocity_Y: hidden ? 192 : 0,
      usercmd_viewangle_x: 0,
      usercmd_viewangle_y: 180,
      usercmd_mouse_dx: 0,
      usercmd_mouse_dy: 0,
      is_alive: true,
      team_num: 2,
      duck_amount: 0,
      usercmd_consumed_server_angle_changes: false,
      approximate_spotted_by: spottedByA,
      is_scoped: false,
      is_airborne: false
    });
  }
  const columns = [
    'tick',
    'steamid',
    'X',
    'Y',
    'Z',
    'velocity_X',
    'velocity_Y',
    'usercmd_viewangle_x',
    'usercmd_viewangle_y',
    'usercmd_mouse_dx',
    'usercmd_mouse_dy',
    'is_alive',
    'team_num',
    'duck_amount',
    'usercmd_consumed_server_angle_changes',
    'approximate_spotted_by',
    'is_scoped',
    'is_airborne'
  ];
  parser.parseTicks = (file, props, ticks) => {
    const wanted = new Set(ticks);
    const picked = rows.filter(r => wanted.has(r.tick));
    const out = {};
    for (const c of columns) out[c] = picked.map(r => r[c]);
    return out;
  };
  parser.parseEvents = () => [{ event_name: 'weapon_fire', tick: 62, user_steamid: A, weapon: 'weapon_ak47' }];
  try {
    const facts = extractIntegrity('synthetic.dem', core, { geometry: null, lowEnd: true });
    const aim = facts.aim;
    assert.equal(facts.version, INTEGRITY_VERSION);
    assert.equal(aim.version, AIM_VERSION);
    const p = facts.players[A];
    assert(p.hidden.tracks.length >= 1, 'a hidden tracking segment is closed');
    const track = p.hidden.tracks[0];
    assert(track.samples >= 8);
    assert(track.move > 0, 'raw target travel is stored for the read-time motion gate');
    assert.equal(p.contact.n, 1);
    assert.equal(p.contact.on, 1);
    assert.equal(p.contact.fromHidden, 1);
    assert.equal(p.contact.list[0].fromHidden, true);
    assert(p.contact.list[0].hiddenSec > 0);
    const snap = p.snaps.list[0];
    assert.equal(snap.tick, 60);
    assert.equal(snap.target, B);
    assert.equal(snap.shot, true);
    assert.equal(snap.isolated, true);
    assert(snap.beforeErr > 15, `starts off target, got ${snap.beforeErr}`);
    assert(snap.err < 3, `lands on target, got ${snap.err}`);
  } finally {
    parser.parseTicks = originalParseTicks;
    parser.parseEvents = originalParseEvents;
  }
});

test('extractIntegrity does not count a stationary hidden angle-hold as pre-aimed from cover', () => {
  const endTick = 70;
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
        freezeEndTick: 0,
        endTick,
        winner: 'CT',
        roster: { [A]: { team: 'CT', alive: true }, [B]: { team: 'T', alive: true } }
      }
    ],
    kills: []
  };
  const originalParseTicks = parser.parseTicks;
  const originalParseEvents = parser.parseEvents;
  const rows = [];
  for (let t = 0; t <= endTick; t++) {
    // B stays stationary behind cover until tick 44 while A already holds the common angle.
    const spotted = t >= 44 ? [A] : [];
    rows.push({
      tick: t,
      steamid: A,
      X: 0,
      Y: 0,
      Z: 0,
      velocity_X: 0,
      velocity_Y: 0,
      usercmd_viewangle_x: 0,
      usercmd_viewangle_y: 6.84,
      usercmd_mouse_dx: 0,
      usercmd_mouse_dy: 0,
      is_alive: true,
      team_num: 3,
      duck_amount: 0,
      usercmd_consumed_server_angle_changes: false,
      approximate_spotted_by: [],
      is_scoped: false,
      is_airborne: false
    });
    rows.push({
      tick: t,
      steamid: B,
      X: 500,
      Y: 60,
      Z: 14,
      velocity_X: 0,
      velocity_Y: 0,
      usercmd_viewangle_x: 0,
      usercmd_viewangle_y: 180,
      usercmd_mouse_dx: 0,
      usercmd_mouse_dy: 0,
      is_alive: true,
      team_num: 2,
      duck_amount: 0,
      usercmd_consumed_server_angle_changes: false,
      approximate_spotted_by: spotted,
      is_scoped: false,
      is_airborne: false
    });
  }
  const columns = [
    'tick',
    'steamid',
    'X',
    'Y',
    'Z',
    'velocity_X',
    'velocity_Y',
    'usercmd_viewangle_x',
    'usercmd_viewangle_y',
    'usercmd_mouse_dx',
    'usercmd_mouse_dy',
    'is_alive',
    'team_num',
    'duck_amount',
    'usercmd_consumed_server_angle_changes',
    'approximate_spotted_by',
    'is_scoped',
    'is_airborne'
  ];
  parser.parseTicks = (file, props, ticks) => {
    const wanted = new Set(ticks);
    const picked = rows.filter(r => wanted.has(r.tick));
    const out = {};
    for (const c of columns) out[c] = picked.map(r => r[c]);
    return out;
  };
  parser.parseEvents = () => [];
  try {
    const facts = extractIntegrity('stationary.dem', core, { geometry: null, lowEnd: true });
    const p = facts.players[A];
    assert.equal(p.contact.n, 1);
    assert.equal(p.contact.on, 1);
    assert.equal(p.contact.fromHidden, 0, 'stationary angle-holding is not tracked from cover');
  } finally {
    parser.parseTicks = originalParseTicks;
    parser.parseEvents = originalParseEvents;
  }
});
