const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { createParserAdapter } = require('../src/lib/parserAdapter');
const {
  extractDemoGroundTruth,
  writeDemoGroundTruth,
  extractGroundTruthCorpus,
  buildDemoLinks,
  summarizeAvailability
} = require('../src/lib/visionGroundTruth');

const P1 = '76561190000000001';
const P2 = '76561190000000002';

function fakeRawParser({ failFor = null } = {}) {
  const events = [
    { event_name: 'begin_new_match', tick: 11, is_warmup_period: false },
    { event_name: 'round_start', tick: 10, round: 1, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 20, is_warmup_period: false },
    {
      event_name: 'player_death',
      tick: 5,
      user_steamid: P2,
      user_name: 'Victim',
      user_team_num: 3,
      attacker_steamid: P1,
      attacker_name: 'POV',
      attacker_team_num: 2,
      weapon: 'ak47',
      headshot: true,
      is_warmup_period: true
    },
    {
      event_name: 'player_death',
      tick: 30,
      user_steamid: P2,
      user_name: 'Victim',
      user_team_num: 3,
      user_X: 1.5,
      user_Y: 2.5,
      user_Z: 3.5,
      attacker_steamid: P1,
      attacker_name: 'POV',
      attacker_team_num: 2,
      attacker_X: 4.5,
      attacker_Y: 5.5,
      attacker_Z: 6.5,
      assister_steamid: null,
      assister_name: null,
      assister_team_num: null,
      assister_X: null,
      assister_Y: null,
      assister_Z: null,
      weapon: 'ak47',
      headshot: true,
      noscope: false,
      penetrated: 1,
      thrusmoke: false,
      attackerblind: true,
      attackerinair: false,
      assistedflash: false,
      distance: 10.5,
      dmg_health: 100,
      dmg_armor: 0,
      hitgroup: 'head',
      dominated: 0,
      revenge: 0,
      noreplay: false,
      wipe: 0,
      weapon_itemid: '0',
      weapon_fauxitemid: '123',
      weapon_originalowner_xuid: '',
      custom_payload_field: 'kept',
      is_warmup_period: false
    },
    {
      event_name: 'player_death',
      tick: 120,
      user_steamid: P1,
      user_name: 'POV',
      user_team_num: 2,
      attacker_steamid: null,
      attacker_name: null,
      attacker_team_num: null,
      assister_steamid: null,
      assister_name: null,
      assister_team_num: null,
      weapon: 'world',
      headshot: null,
      noscope: null,
      penetrated: null,
      thrusmoke: null,
      attackerblind: null,
      attackerinair: null,
      assistedflash: null,
      distance: null,
      dmg_health: 0,
      dmg_armor: 0,
      hitgroup: null,
      dominated: 0,
      revenge: 0,
      noreplay: null,
      wipe: 0,
      is_warmup_period: false
    },
    { event_name: 'player_hurt', tick: 25, user_steamid: P2, attacker_steamid: P1, dmg_health: 25, is_warmup_period: false },
    { event_name: 'weapon_fire', tick: 24, user_steamid: P1, weapon: 'weapon_ak47', is_warmup_period: false },
    {
      event_name: 'player_team',
      tick: 60,
      user_steamid: P1,
      user_name: 'POV',
      user_team_num: 2,
      team: 3,
      oldteam: 2,
      silent: false,
      isbot: false,
      disconnect: false,
      is_warmup_period: false
    },
    { event_name: 'bomb_planted', tick: 35, user_steamid: P1, user_name: 'POV', user_team_num: 2, site: 97, is_warmup_period: false },
    { event_name: 'bomb_defused', tick: 40, user_steamid: P2, user_name: 'Victim', user_team_num: 3, site: 97, is_warmup_period: false },
    { event_name: 'round_end', tick: 50, round: 1, winner: 'CT', reason: 'bomb_defused', is_warmup_period: false },
    { event_name: 'round_start', tick: 100, round: 2, is_warmup_period: false },
    { event_name: 'round_freeze_end', tick: 110, is_warmup_period: false },
    { event_name: 'bomb_exploded', tick: 140, site: 96, is_warmup_period: false },
    { event_name: 'round_end', tick: 150, round: 2, winner: 'T', reason: 'bomb_exploded', is_warmup_period: false },
    {
      event_name: 'item_purchase',
      tick: 5,
      steamid: P1,
      name: 'POV',
      user_team_num: 2,
      item_name: 'Flashbang',
      cost: 200,
      was_sold: false,
      inventory_slot: 1,
      skin: null,
      skin_id: null,
      custom_name: null,
      paint_seed: null,
      float: null,
      stickers: [],
      custom_item_extra: 'warmup',
      is_warmup_period: true
    },
    {
      event_name: 'item_purchase',
      tick: 15,
      steamid: P1,
      name: 'POV',
      user_team_num: 2,
      item_name: 'Smoke Grenade',
      cost: 300,
      was_sold: false,
      inventory_slot: 2,
      skin: null,
      skin_id: null,
      custom_name: null,
      paint_seed: null,
      float: null,
      stickers: [],
      custom_item_extra: 'live',
      is_warmup_period: false
    },
    {
      event_name: 'item_pickup',
      tick: 12,
      user_steamid: P1,
      user_name: 'POV',
      user_team_num: 2,
      item: 'knife',
      defindex: 42,
      silent: false,
      is_warmup_period: false
    },
    {
      event_name: 'item_equip',
      tick: 12,
      user_steamid: P1,
      user_name: 'POV',
      user_team_num: 2,
      item: 'knife',
      defindex: 42,
      weptype: 0,
      canzoom: false,
      hassilencer: false,
      hastracers: false,
      ispainted: false,
      issilenced: false,
      is_warmup_period: false
    }
  ];
  return {
    source: 'fake',
    parseHeader(file) {
      if (failFor && String(file).includes(failFor)) throw new Error('simulated parse failure');
      return {
        map_name: 'de_test',
        server_name: 'Test Server',
        patch_version: 14202,
        game_directory: '/csgo',
        demo_version_name: 'valve_demo_2'
      };
    },
    parsePlayerInfo() {
      return [
        { name: 'POV', steamid: P1, team_number: 2 },
        { name: 'Victim', steamid: P2, team_number: 3 }
      ];
    },
    listGameEvents() {
      // item_purchase, round_start, round_end, bomb_* are parser-generated and omitted here.
      return ['item_pickup', 'item_equip', 'player_team', 'player_death', 'player_hurt', 'weapon_fire', 'round_freeze_end'];
    },
    parseEvents(_file, requestedNames) {
      const wanted = new Set(requestedNames);
      return events.filter(event => wanted.has(event.event_name));
    },
    parseTicks(_file, props, ticks) {
      return (ticks || []).flatMap(tick => [
        {
          tick,
          steamid: P1,
          name: 'POV',
          user_id: 0,
          team_num: 2,
          is_alive: true,
          health: 100,
          armor_value: 100,
          has_helmet: true,
          has_defuser: false,
          balance: 800,
          current_equip_value: 850,
          inventory: ['knife_t', 'Smoke Grenade', 'AK-47'],
          active_weapon_name: 'AK-47',
          score: 2
        },
        {
          tick,
          steamid: P2,
          name: 'Victim',
          user_id: 1,
          team_num: 3,
          is_alive: true,
          health: 100,
          armor_value: 0,
          has_helmet: false,
          has_defuser: true,
          balance: 700,
          current_equip_value: 650,
          inventory: ['knife', 'USP-S', 'Defuse Kit'],
          active_weapon_name: 'USP-S',
          score: 1
        }
      ]);
    }
  };
}

function adapter(options = {}) {
  return createParserAdapter(fakeRawParser(options), { build: 'test-build' });
}

test('extracts normalized rounds, kills, item events, snapshots and parser gaps through the adapter seam', () => {
  const result = extractDemoGroundTruth('fake_match.dem', {
    parser: adapter(),
    links: {
      syntheticSessions: [
        { source: 'eval/gsi-corpus/index.json', map: 'de_test', mode: 'competitive', fixture: 'sessions/synthetic-fake_match' }
      ],
      captures: [{ source: 'eval/gsi-captures/s1/match-link.json', sessionId: 's1', map: 'de_test', mode: 'competitive' }]
    },
    sourcePath: 'demos/fake_match.dem'
  });

  assert.deepEqual(result.meta.parser, { source: 'fake', build: 'test-build' });
  assert.equal(result.meta.map, 'de_test');
  assert.equal(result.meta.mode, 'competitive');
  assert.equal(result.meta.header.patchVersion, '14202');
  assert.deepEqual(
    result.meta.roster.map(player => ({ steamid: player.steamid, name: player.name, team: player.team, teams: player.observedTeams })),
    [
      { steamid: P1, name: 'POV', team: 'T', teams: [{ teamNum: 2, side: 'T' }] },
      { steamid: P2, name: 'Victim', team: 'CT', teams: [{ teamNum: 3, side: 'CT' }] }
    ]
  );
  assert.deepEqual(result.meta.roster[0].aliases, ['POV']);
  assert.deepEqual(result.meta.roster[0].userIds, [0]);

  assert.equal(result.rounds.length, 2);
  assert.deepEqual(
    result.rounds.map(round => ({
      num: round.num,
      startTick: round.startTick,
      freezeEndTick: round.freezeEndTick,
      endTick: round.endTick,
      nextStartTick: round.nextStartTick,
      liveSampleTick: round.liveSampleTick,
      winner: round.winner,
      reason: round.reason,
      plantedTick: round.plantedTick,
      defusedTick: round.defusedTick,
      explodedTick: round.explodedTick,
      preScores: round.preScores,
      postScores: round.postScores
    })),
    [
      {
        num: 1,
        startTick: 10,
        freezeEndTick: 20,
        endTick: 50,
        nextStartTick: 100,
        liveSampleTick: 35,
        winner: 'CT',
        reason: 'bomb_defused',
        plantedTick: 35,
        defusedTick: 40,
        explodedTick: null,
        preScores: { CT: 0, T: 0 },
        postScores: { CT: 1, T: 0 }
      },
      {
        num: 2,
        startTick: 100,
        freezeEndTick: 110,
        endTick: 150,
        nextStartTick: null,
        liveSampleTick: 130,
        winner: 'T',
        reason: 'bomb_exploded',
        plantedTick: null,
        defusedTick: null,
        explodedTick: 140,
        preScores: { CT: 1, T: 0 },
        postScores: { CT: 1, T: 1 }
      }
    ]
  );

  // Warmup death filtered out; two live kills with nullable/boolean fields preserved.
  assert.equal(result.kills.length, 2);
  const [firstKill, secondKill] = result.kills;
  assert.equal(firstKill.tick, 30);
  assert.equal(firstKill.round, 1);
  assert.deepEqual(firstKill.attacker, {
    steamid: P1,
    name: 'POV',
    team: 'T',
    teamNum: 2,
    position: [4.5, 5.5, 6.5]
  });
  assert.deepEqual(firstKill.victim.position, [1.5, 2.5, 3.5]);
  assert.equal(firstKill.assister.steamid, null);
  assert.equal(firstKill.assister.position, null);
  assert.equal(firstKill.weapon, 'ak47');
  assert.equal(firstKill.headshot, true);
  assert.equal(firstKill.noscope, false);
  assert.equal(firstKill.penetrated, 1);
  assert.equal(firstKill.wallbang, true);
  assert.equal(firstKill.throughSmoke, false);
  assert.equal(firstKill.attackerBlind, true);
  assert.equal(firstKill.attackerInAir, false);
  assert.equal(firstKill.assistedFlash, false);
  assert.equal(firstKill.distance, 10.5);
  assert.equal(firstKill.extra.custom_payload_field, 'kept');
  assert.equal(secondKill.tick, 120);
  assert.equal(secondKill.round, 2);
  assert.equal(secondKill.attacker.steamid, null);
  assert.equal(secondKill.headshot, null);
  assert.equal(secondKill.noscope, null);
  assert.equal(secondKill.wallbang, null);
  assert.equal(secondKill.throughSmoke, null);
  assert.equal(secondKill.attackerBlind, null);
  assert.equal(secondKill.distance, null);

  // Warmup item purchase dropped; item_drop absent and recorded as a gap, never fabricated.
  assert.deepEqual(result.itemEvents.item_purchase, [
    {
      event: 'item_purchase',
      tick: 15,
      round: 1,
      steamid: P1,
      name: 'POV',
      team: 'T',
      teamNum: 2,
      position: null,
      item: 'Smoke Grenade',
      cost: 300,
      wasSold: false,
      inventorySlot: 2,
      skin: null,
      skinId: null,
      customName: null,
      paintSeed: null,
      float: null,
      stickers: [],
      extra: { custom_item_extra: 'live' }
    }
  ]);
  assert.equal(result.itemEvents.item_pickup.length, 1);
  assert.equal(result.itemEvents.item_equip.length, 1);
  assert.deepEqual(result.itemEvents.item_drop, []);
  assert.equal(result.playerTeam.length, 1);
  assert.equal(result.playerTeam[0].team, 'CT');
  assert.equal(result.playerTeam[0].oldTeam, 'T');
  assert.equal(result.playerTeam[0].userTeam, 'T');

  // Two snapshots per round (freeze_end + live midpoint) for both players.
  assert.equal(result.snapshots.length, 8);
  assert.deepEqual(
    [...new Set(result.snapshots.map(row => `${row.round}:${row.phase}:${row.tick}`))],
    ['1:freeze_end:20', '1:live:35', '2:freeze_end:110', '2:live:130']
  );
  const povFreeze = result.snapshots.find(row => row.steamid === P1 && row.round === 1 && row.phase === 'freeze_end');
  assert.deepEqual(povFreeze, {
    round: 1,
    phase: 'freeze_end',
    tick: 20,
    steamid: P1,
    name: 'POV',
    teamNum: 2,
    side: 'T',
    alive: true,
    health: 100,
    armor: 100,
    helmet: true,
    defuser: false,
    balance: 800,
    equipValue: 850,
    inventory: ['knife_t', 'Smoke Grenade', 'AK-47'],
    activeWeapon: 'AK-47',
    userId: 0,
    mvps: null,
    score: 2
  });

  // parseTicks silently omitted `mvps`; record the gap explicitly.
  assert.equal(result.availability.tickProps.observed.includes('mvps'), false);
  assert.deepEqual(result.availability.tickProps.missing, ['mvps']);
  assert.equal(result.availability.tickProps.ticksRequested, 4);
  assert.equal(result.availability.tickProps.ticksWithRows, 4);
  assert.equal(result.availability.events.item_purchase.status, 'available-generated');
  assert.equal(result.availability.events.item_purchase.rows, 2);
  assert.equal(result.availability.events.item_purchase.liveRows, 1);
  assert.equal(result.availability.events.item_purchase.warmupRows, 1);
  assert.equal(result.availability.events.item_drop.status, 'absent');
  assert.equal(result.availability.events.item_drop.rows, 0);
  assert.equal(result.availability.events.player_death.nullableFields.includes('assister_steamid'), true);
  assert.equal(result.availability.events.player_death.fields.includes('custom_payload_field'), true);
  assert(result.gaps.some(gap => gap.code === 'missing_tick_props' && gap.fields.includes('mvps')));
  assert(result.gaps.some(gap => gap.code === 'event_absent' && gap.event === 'item_drop'));
  assert(result.warnings.some(warning => warning.includes('parseHealth:missing_tick_props')));
  assert.equal(result.health.level, 'warn');
  assert.deepEqual(summarizeAvailability(result.availability).missingExpectedFields, {});
});

test('writes normalized files and links synthetic/capture sessions while isolating demo errors', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'vision-groundtruth-'));
  try {
    const demoDir = path.join(root, 'demos');
    const outDir = path.join(root, 'eval', 'vision', 'ground-truth');
    const corpusIndexPath = path.join(root, 'eval', 'gsi-corpus', 'index.json');
    const capturesDir = path.join(root, 'eval', 'gsi-captures');
    fs.mkdirSync(demoDir, { recursive: true });
    fs.mkdirSync(path.dirname(corpusIndexPath), { recursive: true });
    fs.mkdirSync(path.join(capturesDir, 'cap-split-a'), { recursive: true });
    fs.mkdirSync(path.join(capturesDir, 'cap-split-b'), { recursive: true });
    fs.mkdirSync(path.join(capturesDir, 'cap-unmatched'), { recursive: true });
    fs.writeFileSync(path.join(demoDir, 'match_good.dem'), '');
    fs.writeFileSync(path.join(demoDir, 'match_bad.dem'), '');
    fs.writeFileSync(
      corpusIndexPath,
      JSON.stringify({
        schema: 'synthetic-gsi-corpus-v1',
        generatedAt: '2026-01-01T00:00:00.000Z',
        demos: [
          {
            demo: 'match_good.dem',
            fixture: 'sessions/synthetic-match_good',
            map: 'de_test',
            mode: 'competitive',
            localSteamId: P1,
            side: 'T',
            rounds: 2,
            payloadCount: 10,
            status: 'ok',
            verification: { status: 'verified-against-real-capture' }
          }
        ]
      })
    );
    fs.writeFileSync(
      path.join(capturesDir, 'cap-split-a', 'match-link.json'),
      JSON.stringify({ sessionId: 'cap-split-a', demo: 'demos/match_good.dem', map: 'de_test', mode: 'competitive', roundsSeen: 1 })
    );
    fs.writeFileSync(
      path.join(capturesDir, 'cap-split-b', 'match-link.json'),
      JSON.stringify({ sessionId: 'cap-split-b', demo: 'demos/match_good.dem', map: 'de_test', mode: 'competitive', roundsSeen: 1 })
    );

    const links = buildDemoLinks({ root, corpusIndexPath, capturesDir });
    assert.equal(links.byDemo.get('match_good.dem').syntheticSessions.length, 1);
    assert.equal(links.byDemo.get('match_good.dem').captures.length, 2);
    assert.deepEqual(links.unmatchedCaptures, [{ sessionId: 'cap-unmatched', reason: 'no match-link.json' }]);

    const result = extractGroundTruthCorpus(
      {
        root,
        demoDir,
        outDir,
        corpusIndexPath,
        capturesDir
      },
      { parser: adapter({ failFor: 'match_bad.dem' }) }
    );
    assert.equal(result.index.counts.demos, 2);
    assert.equal(result.index.counts.ok, 1);
    assert.equal(result.index.counts.errors, 1);
    assert.equal(result.index.links.demosWithSyntheticSessions, 1);
    assert.equal(result.index.links.demosWithCaptures, 1);
    assert.equal(result.index.links.unmatchedCaptures.length, 1);
    assert.equal(result.index.errors[0].demo, 'match_bad.dem');
    const badEntry = result.index.demos.find(entry => entry.demo === 'match_bad.dem');
    assert.equal(badEntry.status, 'error');
    assert.match(badEntry.error, /simulated parse failure/);
    assert.equal(fs.existsSync(path.join(outDir, 'match_bad')), false);

    const goodEntry = result.index.demos.find(entry => entry.demo === 'match_good.dem');
    assert.equal(goodEntry.status, 'ok');
    assert.equal(goodEntry.map, 'de_test');
    assert.equal(goodEntry.mode, 'competitive');
    assert.equal(goodEntry.links.syntheticSessions.length, 1);
    assert.equal(goodEntry.links.captures.length, 2);
    assert.equal(goodEntry.counts.rounds, 2);
    assert.equal(goodEntry.counts.kills, 2);
    assert.equal(goodEntry.outputs.itemDrops, null);
    assert.equal(goodEntry.eventAvailability.generated.includes('item_purchase'), true);
    assert.equal(goodEntry.eventAvailability.absent.includes('item_drop'), true);
    assert.equal(goodEntry.timings.totalMs >= 0, true);

    const dir = path.join(outDir, 'match_good');
    assert.equal(fs.existsSync(path.join(dir, 'meta.json')), true);
    assert.equal(fs.existsSync(path.join(dir, 'rounds.json')), true);
    assert.equal(fs.existsSync(path.join(dir, 'availability.json')), true);
    assert.equal(fs.existsSync(path.join(dir, 'kills.jsonl')), true);
    assert.equal(fs.existsSync(path.join(dir, 'snapshots.jsonl')), true);
    assert.equal(fs.existsSync(path.join(dir, 'item-drops.jsonl')), false);
    const meta = JSON.parse(fs.readFileSync(path.join(dir, 'meta.json'), 'utf8'));
    assert.equal(meta.schema, 'vision-demo-groundtruth-meta-v1');
    assert.equal(meta.counts.snapshots, 8);
    assert.equal(meta.playerTeamChanges.file, 'player-team.jsonl');
    const roundsFile = JSON.parse(fs.readFileSync(path.join(dir, 'rounds.json'), 'utf8'));
    assert.equal(roundsFile.schema, 'vision-demo-groundtruth-rounds-v1');
    assert.equal(roundsFile.rounds.length, 2);
    const kills = fs
      .readFileSync(path.join(dir, 'kills.jsonl'), 'utf8')
      .trim()
      .split('\n')
      .map(line => JSON.parse(line));
    assert.equal(kills.length, 2);
    const availability = JSON.parse(fs.readFileSync(path.join(dir, 'availability.json'), 'utf8'));
    assert.equal(availability.schema, 'vision-demo-groundtruth-availability-v1');
    assert.deepEqual(availability.tickProps.missing, ['mvps']);
    const index = JSON.parse(fs.readFileSync(path.join(outDir, 'index.json'), 'utf8'));
    assert.equal(index.schema, 'vision-demo-groundtruth-v1');
    assert.equal(index.generator.script, 'scripts/vision-demo-groundtruth.js');
    assert.equal(index.settings.excludesWarmupEvents, true);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('targeted merge parses only selected demo and preserves the rest of the index', () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'vision-groundtruth-merge-'));
  try {
    const demoDir = path.join(root, 'demos');
    const outDir = path.join(root, 'eval', 'vision', 'ground-truth');
    const corpusIndexPath = path.join(root, 'eval', 'gsi-corpus', 'index.json');
    const capturesDir = path.join(root, 'eval', 'gsi-captures');
    fs.mkdirSync(demoDir, { recursive: true });
    fs.mkdirSync(path.dirname(corpusIndexPath), { recursive: true });
    fs.mkdirSync(capturesDir, { recursive: true });
    for (const name of ['match_a.dem', 'match_b.dem']) {
      fs.writeFileSync(path.join(demoDir, name), '');
    }
    const raw = fakeRawParser();
    const parsed = [];
    const originalParseHeader = raw.parseHeader;
    raw.parseHeader = file => {
      parsed.push(path.basename(String(file)));
      return originalParseHeader(file);
    };
    const parser = createParserAdapter(raw, { build: 'test-build' });
    const full = extractGroundTruthCorpus({ root, demoDir, outDir, corpusIndexPath, capturesDir }, { parser });
    assert.equal(full.index.counts.demos, 2);
    assert.deepEqual(parsed, ['match_a.dem', 'match_b.dem']);
    const oldA = full.index.demos.find(entry => entry.demo === 'match_a.dem');
    const oldAMeta = fs.readFileSync(path.join(outDir, 'match_a', 'meta.json'), 'utf8');
    fs.writeFileSync(path.join(demoDir, 'match_c.dem'), '');
    fs.mkdirSync(path.join(capturesDir, 'cap-c'), { recursive: true });
    fs.writeFileSync(
      path.join(capturesDir, 'cap-c', 'match-link.json'),
      JSON.stringify({ sessionId: 'cap-c', demo: 'demos/match_c.dem', map: 'de_test', mode: 'competitive' })
    );
    parsed.length = 0;
    const merged = extractGroundTruthCorpus(
      {
        root,
        demoDir,
        outDir,
        corpusIndexPath,
        capturesDir,
        demos: [path.join(demoDir, 'match_c.dem')],
        mergeExisting: true
      },
      { parser }
    );
    assert.deepEqual(parsed, ['match_c.dem']);
    assert.deepEqual(
      merged.index.demos.map(entry => entry.demo),
      ['match_a.dem', 'match_b.dem', 'match_c.dem']
    );
    assert.equal(merged.index.counts.demos, 3);
    assert.equal(merged.index.counts.ok, 3);
    assert.equal(merged.index.counts.rounds, 6);
    assert.equal(merged.index.links.demosWithCaptures, 1);
    assert.deepEqual(
      merged.index.demos.find(entry => entry.demo === 'match_a.dem'),
      oldA
    );
    assert.equal(fs.readFileSync(path.join(outDir, 'match_a', 'meta.json'), 'utf8'), oldAMeta);
    const cEntry = merged.index.demos.find(entry => entry.demo === 'match_c.dem');
    assert.equal(cEntry.links.captures.length, 1);
    assert.equal(cEntry.links.captures[0].sessionId, 'cap-c');
    // Full rebuild still parses all demos.
    parsed.length = 0;
    const fullAgain = extractGroundTruthCorpus({ root, demoDir, outDir, corpusIndexPath, capturesDir }, { parser });
    assert.deepEqual(parsed, ['match_a.dem', 'match_b.dem', 'match_c.dem']);
    assert.equal(fullAgain.index.counts.demos, 3);
    // Schema mismatch refuses silent merge.
    const indexPath = path.join(outDir, 'index.json');
    const broken = JSON.parse(fs.readFileSync(indexPath, 'utf8'));
    broken.schema = 'vision-demo-groundtruth-v0';
    fs.writeFileSync(indexPath, JSON.stringify(broken));
    assert.throws(
      () =>
        extractGroundTruthCorpus(
          {
            root,
            demoDir,
            outDir,
            corpusIndexPath,
            capturesDir,
            demos: [path.join(demoDir, 'match_a.dem')],
            mergeExisting: true
          },
          { parser }
        ),
      /schema mismatch/
    );
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test('writeDemoGroundTruth removes stale files for a re-extracted demo', () => {
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'vision-groundtruth-write-'));
  try {
    const result = extractDemoGroundTruth('fake_match.dem', { parser: adapter() });
    const first = writeDemoGroundTruth(outDir, result.demoKey, result);
    assert.equal(first.kills, `${result.demoKey}/kills.jsonl`);
    assert.equal(fs.existsSync(path.join(outDir, first.kills)), true);
    const emptyResult = { ...result, kills: [], playerTeam: [], snapshots: [] };
    const second = writeDemoGroundTruth(outDir, result.demoKey, emptyResult);
    assert.equal(second.kills, null);
    assert.equal(fs.existsSync(path.join(outDir, first.kills)), false);
  } finally {
    fs.rmSync(outDir, { recursive: true, force: true });
  }
});
