# 11 — Parser capabilities and interesting-fact catalogue

Status: **exploratory draft** (2026-12-29). Seeds ADR-S15 (parser capability map / fact inventory)
and the post-MVP Interesting Facts feature. Re-verify against `scripts/audit-parser-contract.js`
before designing tables; this document was compiled by inspecting the installed JS addon,
`node_modules/@laihoe/demoparser2/index.d.ts`, the Rust `awpy 3.7.0` crate source and one local
demo (no player data recorded). It also folds in the still-relevant findings from legacy
`legacy/demo_lab/fork_docs/demoparser.md` and `adr/0006-demoparser-rebuild.md` (read-only
references; history/decisions now live in the new plan, not in `legacy/`).

## Demo source scope

This app is for the owner's friend group playing **official CS2 matchmaking (Valve GOTV)** and
**FACEIT** matches, with **HLTV** downloads (hltv.org) used at most for validation / easier
cross-checking. Those three sources are the supported demo scope. Exotic/regional platform demo
formats or variants are **not** a requirement and should not drive parser capability, fixture or
schema work (do not add compatibility branches for them). Within scope, availability of optional
events/props can still differ by source and CS2 patch — record it per source in the capability map
and corpus audit (e.g. Valve MM GOTV vs FACEIT vs HLTV/ESL demos).

## Two parser stacks

| | JS canonical (`@laihoe/demoparser2@0.42.3`) | Rust (`awpy = "=3.7.0"`, `replay/`) |
| --- | --- | --- |
| Used by | `src/lib/parserAdapter.js` → app extraction (`demo.js`, etc.), recording `hud.cjs` | `replay/` 3D/2D replay crate; currently uses `Parser`, `PlayerState`, `GameEvent` subsets |
| Style | Requested events/props at once; simple NAPI tables | Streaming entity/tick context + higher-level datasets |
| Header/info | `parseHeader` (map, server, patch_version, game_directory, demo_version_name, ...) | `file_header`, `file_info`, `messages`, `convars` |
| Roster | `parsePlayerInfo` (name, steamid, team_number) | `players()` (steamid, name, side, clan name) |
| Event discovery | `listGameEvents(file)` → events present in demo (49 observed on one local demo); `listUpdatedFields(file)` → demo-version-specific fields | `events()` / `events_shared()`, `event_ticks(names)` |
| Arbitrary events | `parseEvents(file, names, playerExtra, otherExtra)` / `parseEvent`; player extras incl. `X/Y/Z/team_num/pitch/yaw`, other props (`is_warmup_period`) | `events()` raw `GameEvent`; `events_with_players(names)` enriches with player state positions/angles |
| Tick state | `parseTicks(file, wantedProps, wantedTicks, wantedPlayers, structOfArrays, orderBySteamid, propStates)` — 44 props probed in fixture (positions, velocity, pitch/yaw, health/armor/helmet/defuser, inventory, active weapon, money/equipment value, spent, place name, rank, crosshair code, buttons, duck, scoped, airborne, alive, team, walking, ...) | `snapshot(tick)` / `snapshots_query(...)` → `PlayerState` with positions, velocity, pitch/yaw, health, armor, helmet, defuser, bomb, active/primary/secondary weapon, grenade counts, inventory, equipment value, round-start equipment value, money, crouched/walking/jumping, in bomb zone, scoped, reloading/silent reloading, defusing, blinded, flash duration; plus `run_to_end`, `parse_to_tick` streaming, `parse_send_tables` for raw entity fields |
| Grenades | `parseGrenades(file, extra, grenades)` → projectile trajectories + types/positions/ticks | `grenades()`, `fires()`, `smokes()`, `projectiles()` → trajectories + start/end ticks, thrower |
| Weapons | `parseWeapons(file, extra, ticks)` → weapon entities/positions/owner; `parsePlayerSkins` (skins, out of scope) | `shots()` (weapon_fire enriched: side, scoped, inaccuracy proxy, ammo), `item_events()` (buy/drop/pickup, cost, near_buy_zone, original owner) |
| Round data | raw `round_start`/`round_end`/`freeze_end` events (some demos omit them) | `rounds()` reconstructed from `CCSGameRulesProxy` (start/freeze-end/end/official end, winner, reason, knife round) — robust when round events are missing; `round_economy()` (side, equipment value, buy_type eco/force/full); `round_coverage()` |
| Combat datasets | raw `player_death`, `player_hurt`, `weapon_fire`, `player_blind`, `flashbang_detonate`, bomb events, `fire_bullets`, `bullet_damage` | `kills()`, `damages()`, `bomb()`, `blinds()`, `shots()` or all in one pass `event_datasets_selected(...)`; enriched with sides, positions, health pre/post, hitgroups, `is_trade`/`revenge`/`dominated`, `assist_flash` |
| Blinds | `player_blind` event (present in local demos via `parseEvent`; fixture currently wrongly says absent-local) | `blinds()` reconstructed from pawn `m_flFlashDuration` rising edges + `flashbang_detonate`, so works even when `player_blind` is absent |
| Chat | not exposed | `chat()` à la `SayText`/`SayText2` (tick, name, message, channel) — privacy-sensitive, optional |
| Geometry/vision/nav | not exposed | `geometry::Mesh`/`VisibilityMesh` (`is_visible`/`is_occluded`), `nav::Nav` (`find_path`, `travel_time`, reachability), `map_control` (vision/reachability/raycast control) |
| Aggregate stats | not exposed | `PlayerStats`: kills/deaths/assists, KAST, ADR, opening kills/deaths, traded deaths, multi-kill buckets, clutches played/won 1v1..1v5, utility damage, flash assists, flashes thrown/enemies flashed/flash duration dealt |

Observed local game events (49 in one demo, via `listGameEvents`): `item_pickup, player_death,
decoy_detonate, player_team, round_announce_match_point, bomb_exploded, cs_round_start_beep,
player_hurt, server_cvar, inferno_startburn, fire_bullets, hltv_versioninfo, player_footstep,
bomb_beginplant, player_bullet_hit, flashbang_detonate, hegrenade_detonate, bomb_begindefuse,
bomb_defused, round_announce_last_round_half, cs_win_panel_match, rank_update, bomb_planted,
round_time_warning, round_officially_ended, item_equip, weapon_fire, round_freeze_end,
buytime_ended, other_death, bomb_dropped, begin_new_match, player_blind, announce_phase_end,
bullet_damage, bomb_pickup, round_prestart, cs_round_final_beep, cs_pre_restart, player_disconnect,
round_announce_match_start, smokegrenade_detonate, round_poststart, smokegrenade_expired,
weapon_reload, inferno_expire, weapon_zoom, player_spawn, decoy_started`.

### Important notes / caveats

- **Two extraction providers = duplication risk.** JS extraction and awpy datasets overlap but
  differ in coverage and semantics (e.g. blinds reconstructed, rounds from game rules, economy
  datasets, chat). The fact inventory must name one canonical provider per fact. Long-term D-010
  may collapse this; until then do not silently extract the same fact twice with different rules.
- `player_blind` availability is **corpus/source-dependent**, not a parser bug: the 2026-12-26
  legacy 12-demo ESL GOTV probe found 0 rows on all 12 (`parseEvent`/`parseEvents` empty, event
  table omitted it), while the current 10-demo local corpus (demo_lab/demos, Valve MM GOTV) yields
  63–202 blinds/match in cached `events.json` and direct `parseEvent` returned 115 rows on one
  demo. So the fixture and local extraction are not necessarily stale — they describe different
  corpora/demo sources. `awpy::blinds()` reconstructs blinds from pawn `m_flFlashDuration` rising
  edges + `flashbang_detonate`, which works regardless of whether `player_blind` is emitted; keep
  requesting the event, treat empty blinds as valid, and decide one canonical provider/reconstruction
  rule in the fact inventory.
- `damage` health capping: raw `player_hurt` has `dmg_health`/`health`; awpy adds health/armor
  pre/post estimates (not exact historical values). Current JS extraction caps per hit at tracked
  remaining HP; keep the definition explicit in the fact inventory.
- CS2 patch/demo-version differences are real: `bullet_damage` is CS:GO-era and absent in tested
  CS2 GOTV demos; `fire_bullets` is present instead; `player_footstep`/`player_jump`/`bomb_beginplant`
  etc. are listed as source-confirmed but absent in some local probes. Always verify per demo via
  `listGameEvents` / capability audit.
- Per-tick stats (movement, time scoped, bomb carrying, site occupancy, alive counts, loadout at
  death, econ at round end, ninja defuses) require entity/tick passes, not just discrete events.
  If demos may be deleted, they must be stored as derived per-match summary facts (versioned)
  or not be offered; they cannot be recomputed from event tables alone.
- Not obtainable from demos: voice/comms, client config, exact human intent, hidden UI state,
  true per-shot inaccuracy (only network penalty proxies) or anything after the demo ends.

## Prior findings folded from legacy `fork_docs/demoparser.md`

Condensed durability notes; see the legacy doc for full history (old vendored binaries, CI rebuild
from commit `857808f`, ADR-0006). New-plan decisions supersede old ones where they differ (D-007:
prefer pinned upstream published npm `@laihoe/demoparser2@0.42.3`, no vendored build unless a local
patch is truly needed).

- Parser identity: `LaihoE/demoparser` Rust crate + NAPI binding. `src/lib/parserAdapter.js` is the
  only JS seam; `parserBuild()` records the package/pin for health/failure invalidation. Old
  `DEMOLAB_PARSER`/vendor-vs-npm fallback is gone.
- Integration shape (still valid): one extraction request per pass returns all facts needed; worker
  modes (`default`, `moves`, `integrity`, `track`, `rounds`, `meta`); never spawn a parser per
  query; a standalone parser executable is only worth considering later for crash isolation/memory
  control/process boundary.
- `parseHealth` after a successful parse checks for silent/partial breakage: missing core facts
  (players/rounds/kills/rosters), missing expected events, missing/changed raw fields, missing
  extracted arrays, empty combat facts. Failures and health warnings are keyed by extraction version
  + parser build so a parser bump invalidates old warnings like failures. Top-bar diagnostics exist
  in `parserHealth.js`; diagnostics stay local (no upload/polling).
- Contract-audit findings (legacy 2026-12-26, 12-demo corpus; fixture
  `tests/fixtures/parser-contract/demoparser-contract.json`, audit `scripts/audit-parser-contract.js`,
  probe output under gitignored `eval/local-corpus/parser-contract-12.json`):
  - Confirmed on all 12: `player_death`, `player_hurt`, `weapon_fire`, `round_start`,
    `round_freeze_end`, `round_end`, bomb events (`planted/defused/exploded/dropped/pickup`),
    `fire_bullets`, smoke/flash/HE/inferno detonate+expire, `server_cvar`, all 44 requested tick
    props, and `parsePlayerInfo` (`name/steamid/team_number`).
  - Optional/absent on that corpus: `player_blind`, `bomb_beginplant`, `bomb_begindefuse`,
    `bomb_abortdefuse`, `player_footstep`, `player_jump`, `weapon_reload`. Extraction/health must
    tolerate absence and never fabricate rows (e.g. track jump/defuse-start/plant-start metadata
    empty; planted/defused/exploded states still come from events).
  - `bullet_damage` was legacy/absent; `fire_bullets` is the real CS2 firing event, but
    `player_inair`/`player_scoped` were null in all 30,736 legacy rows; do not invent
    victim/penetration/distance/inaccuracy components.
  - `listGameEvents` omitted parser-generated `round_start`/`round_end` on local demos while
    `parseEvents` returned them → use source/fixture for generated rounds, do not rely on
    `listGameEvents` alone for round event availability.
  - Unknown `parseTicks` properties are **silently omitted** (no throw): renamed/removed props
    degrade extraction quietly. `parseHealth`'s `missing_tick_props` catches this for requested
    roster props; keep requested prop lists locked by the contract fixture/audit.
  - `server_cvar` had `tick=-1`/null `is_warmup_period` on early rows (consume `name`/`value` only);
    `game_time` is `net_tick as f32 / 64.0` (linear with `tick/64` plus a per-demo offset —
    `recordingAnchors` `gameTimeOffset` validated on 12 demos); `attacker_*`/`weapon` fields are
    nullable on world/self-damage rows (handle null); overlapping bomb pickup/drop events from
    demo and track facts are deduped by `buildReplayPayload`.
- Legacy ADR-0006 kept the Rust NAPI parser + adapter seam and deferred Go/standalone parsers;
  D-007 keeps the seam and uses upstream published packages. The old vendored binary hash policy is
  historical (new repo removed vendored binaries).

## Candidate "interesting facts" (friend-group cross-match metrics)

This is a brainstorm to show the breadth after the teammate-flash example; each metric is a
definition over facts, not a new schema column. Tags: **E** = event facts only (cheap, works from
stored events); **T** = needs tick/entity pass (derive summary per match if demo may be deleted);
**A** = needs awpy-only dataset/geometry; **J** = available from JS demoparser2 directly.

### Flash / utility mayhem
- Most flashes thrown; most enemies flashed; most **teammates flashed**; most **self-flashes**.
- Longest / average / median / p95 **teammate blind duration**; total teammate blind time.
- Best/worst enemy-flash efficiency (enemy blind-seconds per flash thrown); teamflash ratio.
- Flash assists; kills on blinded victims (`attackerblind`); kills while blind.
- "Flash tax": flashes thrown at start of round that blind no one; flashes that preceded own death.
- Most "wasted" utility (molotovs/HE dealing 0 damage; smokes with no one crossing? harder).

### Grenades / smokes / fire
- Utility damage per round (HE + molotov), HE kills, molotov kills, post-burn damage.
- Molotov/HE **team damage** and self-damage; grenades thrown per round; money spent on grenades.
- Smoke count and average smoke duration; molotov burn duration; grenade trajectories/distance.
- "Nade bankruptcy" (most spent on utility per kill); "who never buys flash".

### Combat / aim / weapons
- Weapon-specific kills and accuracy (shots per kill from `weapon_fire`/`fire_bullets` + hits/kills);
  headshot %, no-scope, wallbang (`penetrated > 0`), through-smoke, in-air, blind kills.
- Longest kill distance; kill with 1 HP remaining; dry deaths (0 damage dealt before dying).
- Opening kills/deaths and opening-duel win rate; trades and traded deaths (awpy `is_trade` or
  compute from kill timeline/window); revenge kills; multi-kill rounds (2k–5k).
- Clutches played/won 1v1..1v5 (awpy `PlayerStats` or compute from alive counts — T for exact).
- KAST, ADR, utility damage, damage without kills, most assists; friendly-fire damage.
- "Spray inefficiency" (shots fired vs damage dealt); "AWP whiffs"; pistol-round hero; knife/zeus
  kills; eco-round killer (needs buy_type **A**).

### Economy / buying
- Buy type per side per round (`eco`/`force`/`full` from awpy `round_economy` **A**); win rate by
  buy type; eco/force upsets; average equipment value.
- Money saved/left unspent at round end (**T**); loadout value lost without a kill (**T**).
- Item purchases (`awpy item_events` **A**): who buys defuse kits, armor, grenades; most expensive
  single purchase; dropped/picked-up items; buy-zone violations if present.
- Pistol-round buy choices; "eco terrorist" (breaks enemy economy).

### Movement / positioning
- Distance travelled per match/round; average speed; most walking/crouching/jumping/airtime (**T**).
- Most time scoped ("AWP turret"), most time with knife out, time holding bomb (**T**).
- Bombsite occupancy / site anchor, rotations between sites, entry timing (**T**).
- Crosshair placement level (pitch/yaw vs enemy head height at encounters) — aim/integrity pass.
- Time dead per round, time in spawn, post-plant positions (**T**).

### Bomb / rounds / match
- Plants/defuses per player and site; A/B preference; plant round win rate; post-plant win rate;
  retake success; defuses with/without kit (kit state **T** from pawn).
- Ninja defuse (defuse while enemies alive) and 0-second defuse (**T** from defuse ticks/state).
- Bomb carrier deaths, bomb drops/pickups, time carrying bomb (**T**).
- Knife round / overtime / side win rate by map; match duration; round win streaks; server region
  (from `server_name`), patch version, weekday/time-of-day stats.

### Social / head-to-head / fun
- Kills/assists together; traded each other; "nemesis" (most killed by / killed); dominated/revenge
  pairs (awpy fields); most time alive together; win rate with each friend; duo combinations.
- Most chat messages / "gg" counts (`awpy chat()` **A**, privacy-sensitive → opt-in/local only).
- Most deaths in a round; fastest match; longest match; "who never buys armor"; "who always buys
  flash"; "most damage without a kill"; "most self-flashes".

### What a query layer needs from this
- Event-only metrics (E/J) need only canonical fact tables → cheap, query on demand.
- Tick-derived metrics (T) need either a per-match derived-summary fact table (versioned with the
  extraction pass) or retained demos + replay; decide at MVP. They must not silently disappear when
  a demo is deleted.
- Metrics tagged **A** currently need the Rust `awpy` stack; either port the needed extraction to the
  canonical JS/parser side or expose awpy data via a sidecar dataset before promising these in the
  Interesting Facts UI.
