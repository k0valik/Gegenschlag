const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createParserAdapter, normalizeHeader, parserBuild } = require('../src/lib/parserAdapter');

test('normalizes parser header fields and keeps parser identity', () => {
  assert.deepEqual(
    normalizeHeader({
      map_name: 'de_overpass',
      server_name: 'Valve Server',
      patch_version: 14202,
      game_directory: '/opt/srcds/cs2/csgo_v2000954/csgo',
      demo_version_name: 'valve_demo_2'
    }),
    {
      map: 'de_overpass',
      server: 'Valve Server',
      patchVersion: '14202',
      gameDirectory: '/opt/srcds/cs2/csgo_v2000954/csgo',
      demoVersion: 'valve_demo_2'
    }
  );
  assert.deepEqual(normalizeHeader({}), {
    map: null,
    server: null,
    patchVersion: null,
    gameDirectory: null,
    demoVersion: null
  });
});

test('adapter forwards the raw parser API and returns normalized headers', () => {
  const calls = [];
  const fake = {
    source: 'test',
    parseHeader(file) {
      calls.push(['header', file]);
      return { map_name: 'de_mirage', patch_version: 1 };
    },
    parseEvents(...args) {
      calls.push(['events', ...args]);
      return [{ event_name: 'round_start' }];
    },
    parseEvent(...args) {
      calls.push(['event', ...args]);
      return [{ event_name: 'player_death' }];
    },
    parseTicks(...args) {
      calls.push(['ticks', ...args]);
      return [{ tick: 1 }];
    },
    parsePlayerInfo(...args) {
      calls.push(['players', ...args]);
      return [{ steamid: '1', name: 'p' }];
    },
    parseGrenades(...args) {
      calls.push(['grenades', ...args]);
      return [{ grenade_type: 'CSmokeGrenadeProjectile' }];
    },
    parseWeapons(...args) {
      calls.push(['weapons', ...args]);
      return [{ weapon_name: 'weapon_ak47' }];
    },
    listGameEvents(...args) {
      calls.push(['gameEvents', ...args]);
      return ['player_death'];
    }
  };
  const adapter = createParserAdapter(fake, { build: 'abc123' });
  assert.deepEqual(adapter.info(), { source: 'test', build: 'abc123' });
  assert.deepEqual(adapter.parseHeader('x.dem'), {
    map: 'de_mirage',
    server: null,
    patchVersion: '1',
    gameDirectory: null,
    demoVersion: null
  });
  assert.deepEqual(adapter.parseEvents('x.dem', ['player_death'], ['X'], ['is_warmup_period']), [{ event_name: 'round_start' }]);
  assert.deepEqual(adapter.parseEvent('x.dem', 'player_death', ['team_num'], ['total_rounds_played']), [{ event_name: 'player_death' }]);
  assert.deepEqual(adapter.parseTicks('x.dem', ['X'], [1], null, true), [{ tick: 1 }]);
  assert.deepEqual(adapter.parsePlayerInfo('x.dem'), [{ steamid: '1', name: 'p' }]);
  assert.deepEqual(adapter.parseGrenades('x.dem', [], false), [{ grenade_type: 'CSmokeGrenadeProjectile' }]);
  assert.deepEqual(adapter.parseWeapons('x.dem'), [{ weapon_name: 'weapon_ak47' }]);
  assert.deepEqual(adapter.listGameEvents('x.dem'), ['player_death']);
  assert.equal(calls.length, 8);
  assert.deepEqual(calls[2], ['event', 'x.dem', 'player_death', ['team_num'], ['total_rounds_played']]);
  assert.deepEqual(calls[5], ['grenades', 'x.dem', [], false]);
});

test('adapter requires a parser implementation', () => {
  assert.throws(() => createParserAdapter(null), /parser is required/);
});

test('parser build reports the pinned @laihoe/demoparser2 package version', () => {
  const pkg = JSON.parse(fs.readFileSync(path.join(__dirname, '..', 'package.json'), 'utf8'));
  const pinned = pkg.dependencies['@laihoe/demoparser2'];
  assert.match(pinned, /^\d+\.\d+\.\d+/);
  assert.equal(parserBuild(), pinned);
});
