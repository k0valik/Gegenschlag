# 10 — Storage and persistence (ADR set, deferred)

Status: **DEFERRED / exploratory** (recorded 2026-12-29). None of the ADRs below are implemented.
They exist so pre-MVP work does not close off the direction, and so a future implementation starts
from a vetted design instead of re-litigating it.

## Trigger and timing

The current app persists structured data as JSON/NDJSON files everywhere:

- `src/lib/store.js` (`DemoStore`): per-demo `{id}.json`, `{id}.events.json`, `{id}.rounds.json`,
  `{id}.moves.json`, `{id}.snapshots.json`, `{id}.integrity.json`, `{id}.aim.json`, plus
  `index.json`, `names.json`, `failures.json`, `health.json`, `derived.json`, and `{id}.track.bin`.
- `crates/engine/src/store.rs`: per-session `meta.json`, `payloads.ndjson`, `observations.ndjson`,
  `events.ndjson`, `overrides.json`, `adaptive_policy.json`, `latest.json`, `capture/manifest.json`
  + frame PNGs.

The driver for changing this is **not** tidiness. It is the planned post-MVP feature: a cross-match /
cross-player "Interesting Facts" query builder over a friend-group corpus where parsed demos may be
deleted after ingestion (e.g. "who flashes teammates the longest", median/p95 blind duration,
filtered by group/map/date). That requires facts to be stored at event grain, indexed, and queryable
across matches — not pre-computed summaries read by scanning JSON.

**Timing decision (locked for now):** do **not** implement this until the MVP is done and the full
set of collected facts is known. Defining a relational schema while extraction is still discovering
which facts exist would force constant migrations during active development, add overhead, and risk
locking agents into a bad schema. Deferring does not forbid small preparatory hygiene (see "How
current work should consider this" below). Pre-release version resets are still fine; do **not**
import demos you intend to delete before this lands.

## Facts that shaped the decisions

- Electron 44.9.1 bundles Node **24.22.0**, where `node:sqlite` is built in and stable (verified via
  `ELECTRON_RUN_AS_NODE=1 electron -e "require('node:sqlite')"`). So an Electron-main-owned SQLite DB
  needs **no native addon, no ABI rebuild, no packaging risk**.
- The parser already produces per-event facts (kills, damage, shots, flashes with thrower/victim/
  teams/duration, grenades, bomb, round economy) and separates extraction **passes** (core, events,
  rounds, moves, snapshots, integrity, aim), each independently version-gated by `DemoStore`.
- Per-tick positions are huge: ~200 demos × ~40 min × 64 tick × 10 players ≈ 3 billion rows. They
  must never become relational rows.

---

## ADR-S01 — SQLite for parsed demo facts; not Protobuf; JSON stays

**Status:** PROPOSED (deferred).

Use SQLite as the canonical structured store for parsed demo facts and cross-match analytics. Do not
migrate everything to Protobuf, and do not eliminate JSON.

- **SQLite:** demo/match/player/round metadata, event facts, round economy, player-level derived
  facts, highlight metadata, parser health/failures, user annotations/custom names.
- **JSON:** settings, manifests, IPC/NDJSON protocol, saved query definitions, test fixtures,
  configuration, human-editable artifacts.
- **Protobuf:** only where an external wire protocol demands it (Steam GC via `src/lib/proto.js`).
  Not a persistence format for internal facts. Protobuf is a serialization format, not a database;
  storing one blob per match would still leave indexing, querying, transactions and invalidation
  unsolved.
- **Binary files on disk:** 2D replay `.track.bin`, screenshots, video, runtime dependencies, capture
  frames. The DB may hold their paths/metadata, not their bytes.

Rationale: `DemoStore` is currently a hand-rolled database on the filesystem (multi-file writes,
non-transactional across artifacts, full-file reads for aggregation). SQLite replaces those
mechanisms with transactions, indexes and joins while preserving the good existing concepts
(content fingerprint identity, versioned lazy passes).

## ADR-S02 — One database file, one writer process

**Status:** PROPOSED (deferred).

- Single DB file owned and opened **only** by the Electron main process (or one worker thread it
  owns); renderers query via IPC. Use WAL mode + `busy_timeout`, and batch each demo ingestion in one
  transaction.
- **Do not** move `crates/engine/src/store.rs` to SQLite as part of this. Live sessions are bounded,
  append-only, debug-oriented telemetry where NDJSON is appropriate (inspectable, streamable,
  replayable). Adding `rusqlite` would add a second schema, migration system and DB owner for little
  gain.
- Avoid two runtimes independently writing one SQLite file. If the engine ever needs to contribute
  facts, it sends them over the existing protocol to Electron main.

## ADR-S03 — Facts vs derived: store event grain, compute aggregations on demand

**Status:** PROPOSED (deferred).

Store canonical facts at consistent grain, not pre-computed answers. Build the Interesting Facts
filter UI on a fixed metric/dimension registry, not raw SQL.

- Example grain: **one row per (flash, blinded player)** — thrower, victim, team relation, duration,
  tick, round, demo. That single fact set answers most flashes, longest/average/median/p95 teammate
  blind, who gets team-flashed most, etc.
- Three levels: raw facts (authoritative, extractor-written), derived facts (expensive/deterministic
  recomputable outputs, versioned), aggregations (computed on read; cached only if a query becomes
  expensive, never the source of truth).
- UI emits a declarative query definition (JSON: source/metric, aggregation, group-by, filters,
  scope); Electron main validates it against the registry and generates parameterized SQL. Never
  expose arbitrary SQL to the renderer. Saved queries are JSON.

## ADR-S04 — Relational rows only for discrete facts; keep tick data binary

**Status:** PROPOSED (deferred).

Discrete gameplay events and metadata go into typed tables (plus a JSON payload column where
evidence is nested and rarely filtered, e.g. highlight candidates). High-frequency per-tick player
state stays in `{id}.track.bin` (or a future schema'd binary artifact); snapshots/highlight evidence
may be SQLite rows or versioned artifacts depending on the fact inventory. Selecting individual
columns/indexes for these is deferred until the fact inventory exists.

## ADR-S05 — Versioning and the demo-delete gate

**Status:** PROPOSED (deferred).

Deleting the `.dem` makes the DB the **only** copy. Three consequences:

1. **Version mismatch must not mean "invisible".** Today `readCore`/`readExtra` return `null` on a
   version mismatch and the demo is reparsed. After deletion that would silently drop data. Keep
   facts readable and tag rows with the extraction version they were produced with.
2. **Separate version domains:** DB **schema** version (`PRAGMA user_version` / numbered migration
   table) is independent of the existing **per-pass extraction versions** (core/events/rounds/…
   and parser build). A ranking/analysis change must not invalidate extracted facts. Do not collapse
   them into one DB version.
3. **Delete gate:** track per demo, per pass, the extraction version + completeness. A demo is safe
   to delete only when all queryable passes are complete at a known version. Deletion should be
   explicit/user-confirmed with a completeness report, not automatic.
4. Because history cannot be re-extracted after deletion, the **canonical fact set** is a permanent
   commitment: decide upfront what raw inputs every future statistic may need and keep them. An
   optional raw GSI NDJSON log can remain as an append-only diagnostic record even when normalized
   state moves to SQLite.
5. Ingestion must be idempotent, keyed on the existing content `fingerprint()`; re-importing a demo
   must not duplicate facts. Define precedence when a new demo matches an existing match.

When implemented, amend the `AGENTS.md` "no migrations" hard rule to: no migrations from pre-release
formats, but the DB schema uses numbered migrations from its first release.

## ADR-S06 — Single read path: no JSON/SQL dual implementation

**Status:** PROPOSED (deferred).

Do not keep a parallel JSON artifact path for demos that are not yet ingested. Flow: demo appears →
parse → ingest transactionally → all queries (including single-match views) read from SQLite. The
old per-demo JSON artifacts stop existing for ingested demos. This avoids maintaining two query
implementations indefinitely.

## ADR-S07 — Target shape and rollout order (when it starts)

**Status:** PROPOSED (deferred).

```
<userData>/
  gegenschlag.sqlite3        # demos, players, rounds, events, derived, health/failures, names
  tracks/<demo-id>.bin       # opaque per-tick replay data
  captures/, dependencies/, settings/manifests (JSON)   # unchanged, filesystem
```

Suggested first slice after MVP (proves ingestion, versioning, delete gate and one metric):

0. Pre-work prerequisites (before any schema): persistence inventory (ADR-S14) and parser capability
   map + canonical fact inventory (ADR-S15).
1. Schema + migrations scaffolding; `demos`, `players`, `rounds`, `flash_events`.
2. Flux: parse → transactional ingest → read flash data from SQLite; update `DemoStore` consumers.
3. Delete gate + completeness report; old-version facts stay readable.
4. Kills/damage/grenades/economy; move cross-match aggregates (`profile`, `lobby`, weapons,
   community baseline, heat) off JSON scans.
5. Interesting Facts metric registry + query-builder UI.
6. Highlights/snapshots metadata; leave `crates/engine/src/store.rs` on NDJSON.

## ADR-S08 — Schema ownership: one home, facts not features

**Status:** PROPOSED (deferred).

The schema defines **raw facts only**. Analysis, metrics, rankings, filters and UI are code. This is
what keeps the schema small and stops it from churning when features are added.

- **One home for DDL.** All table/index/view definitions live under `src/lib/db/schema/`
  (proposed layout below). No feature module, service, test or migration-free helper runs `CREATE`,
  `ALTER` or `DROP`. Feature code goes through repositories in `src/lib/db/`.
- **No raw SQL outside the db layer.** Renderer never sees SQL or table names; Electron main exposes
  semantic IPC/query methods. Only `src/lib/db/` holds SQL strings.
- **Metrics are not schema.** Adding/changing an Interesting Facts metric, filter, grouping,
  aggregation, ranking rule, highlight heuristic, profile tile or UI view must require **zero**
  schema and **zero** migration work. If a statistic needs a raw input the extractor never stored,
  that is a new **fact** (see the change matrix below), not a new metric column.
- **`src/lib/db/README.md` is the authority** on how to change storage: schema layout, change matrix,
  dev-reset behavior, migration rules, how to add a fact, how to add a metric. `AGENTS.md` points at
  it instead of growing storage rules inline.
- **`src/lib/db/fact-inventory.md`** is the canonical list of every raw fact extracted per pass and
  the future facts we commit to keep. A schema change that is not reflected in the inventory is
  incomplete.

### Proposed layout (when implemented)

```
src/lib/db/
  README.md              # schema governance: how to change storage, change matrix
  connection.js          # open DB, WAL, busy_timeout, foreign_keys, dev-reset vs migrations
  schema/
    baseline.sql         # current full schema (single source of truth pre-release)
    migrations/          # post-release only: immutable numbered forward migrations
    snapshot.json        # optional CI snapshot of tables/indexes
  fact-inventory.md      # canonical raw-fact list; schema must cover it
  passes.js              # pass names + extraction versions (single registry for demo_passes)
  ingest/                # transactional per-demo, per-pass ingestion
  repos/                 # typed read/write helpers per domain (demos, players, flashes, ...)
  queries/registry.js    # metric/dimension definitions for Interesting Facts
  test/                  # in-memory schema, ingest and query tests
```

## ADR-S09 — Schema lifecycle: disposable pre-release, frozen + migrations post-release

**Status:** PROPOSED (deferred).

This is the concrete answer to "agents treat it as production and keep touching the schema".
While the app is pre-release there is **no data to preserve** and no reason to accumulate migrations.

- `connection.js` carries an explicit phase constant (e.g. `SCHEMA_PHASE = 'pre-release'`) recorded
  in the DB (`PRAGMA user_version` plus maybe a `schema_meta` row).
- **Pre-release (`SCHEMA_PHASE = 'pre-release'`):** the DB is disposable. `user_version` mismatch on
  open means **delete and recreate the file from `baseline.sql`** (log a dev-reset message). Schema
  changes are made by editing `baseline.sql` and bumping the schema number; no migration files are
  ever written or kept during this phase. `baseline.sql` remains the single readable source of truth.
- **Frozen (first release that ships SQLite as the authoritative store, or MVP/1.0):** flip the
  constant to `'frozen'`, materialize the baseline as `migrations/0001_init.sql`, and from then on:
  1. migrations are append-only numbered files; an applied migration is never edited;
  2. fresh install = run all migrations in order; a CI snapshot test asserts the migrated schema
     equals `baseline.sql` / `snapshot.json`;
  3. a migration test upgrades a fixture DB from the previous released schema;
  4. schema changes during development after freezing DO need a migration, but metric/analysis work
     still never touches schema (ADR-S08).
- Pre-release still has **no migration from old JSON artifacts** (existing D-014 rule): first open
  of the SQLite store starts empty and demos are re-ingested; users/agents never keep JSON and SQL in
  sync.

### Version domains (do not conflate)

| Version | Where | Bump invalidates |
| --- | --- | --- |
| DB schema version | `PRAGMA user_version` / migration id | DB file shape; pre-release = reset, frozen = migrate |
| Parser build | `parserBuild()` (upstream package/patch) | extraction validity of all passes; parse failure/health cache |
| Extraction pass version | `DATA_VERSION`, `ROUNDS_VERSION`, `AIM_VERSION`, ... (central registry in `passes.js`) | only that pass's facts; recorded per demo in `demo_passes` |
| Derived analysis version | `PROFILE_VERSION`, ranking/analysis constants | cached derived/analysis results only; never raw facts |
| Engine protocol version | `PROTOCOL_VERSION` | sidecar IPC compatibility only |

Today these constants are scattered across extractor modules; that is fine, but when SQLite lands the
pass versions are listed in one registry so `demo_passes` can be populated and audited. A schema
change is **not** an extraction version bump, and an extraction change is **not** a schema migration.

### Change matrix (what an agent should do)

| Change | Schema/DB work needed? |
| --- | --- |
| New/edited metric, filter, grouping, aggregation, Interesting Facts entry | **None** — add to `queries/registry.js` |
| New/edited derived analysis, ranking, highlight heuristic, profile tile | **None** (derived computed/cached in code, versioned separately) |
| New raw fact that extraction already produces but wasn't stored | Add to `fact-inventory.md`; pre-release edit `baseline.sql` + bump schema number; add ingest/repo/tests |
| New raw fact that requires new parser/extraction output | Update extractor + bump that pass version; then as above |
| Change meaning/computation of an existing fact | Bump owning pass version (re-extract where demo exists; old rows stay flagged) |
| Add a new extractor pass | Register pass in `passes.js`, add `demo_passes` entry, fact tables, completeness rule |
| Schema restructure post-release | New numbered migration + snapshot + upgrade test; never edit shipped migrations |

## ADR-S10 — Fact table conventions and initial data model

**Status:** PROPOSED (deferred).

### Conventions

- **Identifiers:** `demo_id` = existing content fingerprint (`fingerprint()`); `steam_id` stored as
  `TEXT` (never JS `Number`, 64-bit IDs lose precision); `round_number` 1-based from extraction;
  `tick` INTEGER; timestamps in ms INTEGER; positions as REAL columns only where a query needs them
  (heatmaps), otherwise part of a JSON payload.
- **One owning pass per fact table.** A fact table's rows are replaced as a unit when its pass is
  re-ingested. Do not mix facts owned by different passes in one table.
- **Idempotency by full-pass replacement, not fragile upserts.** Ingesting a pass = in one
  transaction: delete rows for `(demo_id, pass)` → insert the batch → update `demo_passes`. No need
  for unique constraints over CS2 events (which legitimately share tick/actor and have no natural
  key), and re-running ingestion can never duplicate facts.
- **Provenance lives per pass, not per row.** `demo_passes(demo_id, pass, extract_version,
  completeness, completed_at_ms)` records what produced the rows. No per-row version column.
- **Columns vs JSON payload.** Any field filtered/joined/sorted/grouped/aggregated in the query
  registry is a column with an index where the query needs it. Rare nested evidence that is only
  read back whole (e.g. highlight candidate evidence) stays in a JSON `payload` column with a small
  number of indexed columns around it. Do not normalize fields nobody queries; do not hide fields
  that metrics need inside JSON.
- **Indexes only for supported queries.** Start with the minimal indexes for registered queries and
  verify with `EXPLAIN QUERY PLAN`; do not blanket-index every column (write/ingest cost).
- **Percentiles:** SQLite has no built-in `percentile()`; compute median/p95 with window functions
  or in the JS query runtime from the fetched sample. Do not depend on a loadable extension unless
  verified available in `node:sqlite` on both platforms.

### Core sketch

```sql
CREATE TABLE demos (
  id                  TEXT PRIMARY KEY,          -- content fingerprint
  source_name         TEXT,
  source_path         TEXT,                      -- last known path
  map_name            TEXT,
  server_name         TEXT,
  match_started_at_ms INTEGER,
  tickrate            REAL,
  parser_build        TEXT NOT NULL,
  ingested_at_ms      INTEGER NOT NULL,
  file_deleted_at_ms  INTEGER                    -- set once the .dem is removed
);

CREATE TABLE demo_passes (
  demo_id         TEXT NOT NULL REFERENCES demos(id) ON DELETE CASCADE,
  pass            TEXT NOT NULL,                 -- core | events | rounds | moves | snapshots | integrity | aim
  extract_version INTEGER NOT NULL,
  completeness    TEXT NOT NULL,                 -- complete | partial | failed
  completed_at_ms INTEGER,
  PRIMARY KEY (demo_id, pass)
);

CREATE TABLE players (
  steam_id     TEXT PRIMARY KEY,
  first_name   TEXT
);

CREATE TABLE demo_players (
  demo_id  TEXT NOT NULL REFERENCES demos(id) ON DELETE CASCADE,
  steam_id TEXT NOT NULL REFERENCES players(steam_id),
  team     INTEGER,
  slot     INTEGER,
  name     TEXT,
  PRIMARY KEY (demo_id, steam_id)
);

CREATE TABLE rounds (
  demo_id       TEXT NOT NULL REFERENCES demos(id) ON DELETE CASCADE,
  round_number  INTEGER NOT NULL,
  start_tick    INTEGER,
  freeze_end_tick INTEGER,
  end_tick      INTEGER,
  winner_team   INTEGER,
  PRIMARY KEY (demo_id, round_number)
);

CREATE TABLE flash_events (                      -- one row per (flash, blinded player)
  id               INTEGER PRIMARY KEY,
  demo_id          TEXT NOT NULL REFERENCES demos(id),
  round_number     INTEGER NOT NULL,
  tick             INTEGER NOT NULL,
  thrower_steam_id TEXT,                          -- NULL when unknown/world
  victim_steam_id  TEXT NOT NULL,
  thrower_team     TEXT,                          -- pick one convention app-wide ('T'/'CT' currently)
  victim_team      TEXT,
  team_relation    TEXT NOT NULL,                 -- teammate | enemy | unknown, computed at ingest
  duration_ms      REAL NOT NULL,
  victim_x REAL, victim_y REAL, victim_z REAL
);

CREATE INDEX idx_flash_thrower ON flash_events(thrower_steam_id, demo_id);
CREATE INDEX idx_flash_victim  ON flash_events(victim_steam_id, demo_id);
CREATE INDEX idx_flash_demo_round ON flash_events(demo_id, round_number);
```

This is illustrative, not final: field conventions in the app currently differ (e.g. `demo.js`
`blinds` uses `attacker`/`victim`/`duration` and 'T'/'CT'; `ROUNDS_VERSION` stores economy separately).
Decide conventions once during implementation and keep them consistent. Later tables: `kills`,
`damage_events`, `shot_events`, `grenade_events`, `bomb_events`, `round_economy`, custom names
(`demo_names`), failures/health; snapshots/highlights evidence per ADR-S04/S05. Per-tick positions
never become rows.

## ADR-S11 — Ingestion and demo lifecycle

**Status:** PROPOSED (deferred).

1. Discover demo → compute fingerprint → ensure `demos` row (same content twice is the same demo).
2. Run each extraction pass → inside one transaction per pass: delete that `(demo_id, pass)` rows,
   insert fact rows, upsert `demo_passes` with version + completeness.
3. A demo is **deletable only when every required pass is `complete`**; surface this in the UI as a
   completeness report and require explicit confirmation.
4. Deletion removes the `.dem` file and sets `file_deleted_at_ms`; fact rows stay untouched.
5. If a demo is still on disk and a pass version changed, re-extract and replace that pass; if the
   demo is gone, old-version rows remain queryable (a corpus may be mixed-version; expose that in
   query metadata rather than hiding rows).
6. `VACUUM INTO` is the consistent backup/export mechanism while the DB is open (WAL-safe); it also
   produces the single-file bundle for sharing cross-match data with the friend group.

## ADR-S12 — Testing and CI guardrails

**Status:** PROPOSED (deferred).

- Schema, ingestion idempotency/replacement, delete gate and query-registry tests use an in-memory
  `DatabaseSync(':memory:')`; demo fixture parsing is only needed where extraction changes.
- Guardrails: snapshot test that `baseline.sql`/migrations produce the expected schema; schema-
  version mismatch with `'frozen'` must run a migration (test fails if it would reset); grep/lint
  check that DDL/SQL does not exist outside `src/lib/db/`; each extraction pass has a registry entry
  and a completeness rule.
- A dev-only fixture helper can reset/seed the DB for e2e smoke runs without adding production code.

## ADR-S13 — Demo archive vs extracted facts: keep demos as an optional source archive

**Status:** PROPOSED (deferred).

Question: extracted data is a lossy subset of the demo; aren't we just making other large blobs, and
wouldn't it be simpler to keep the demos and parse them again?

Measured 2026-12-29 on the local corpus:

- 10 CS2 GOTV demos: **2,026 MB total, avg ~203 MB each** (147–272 MB).
- Current extracted artifacts in `~/.config/Gegenschlag/demo-data`: **44 MB for 17 demos**, ~10 MB
  of that is `track.bin`. Per full match: **~2–3 MB** of events/core/rounds/snapshots/aim, plus
  ~2 MB track → roughly **1–2% of the demo size** (50–100× smaller). 200 demos ≈ **~40 GB of
  `.dem`** vs **~0.5–0.8 GB** of extracted facts (SQLite overhead included still well under 1 GB).
- Extraction is strictly a **lossy subset**. A demo's size is the full delta-compressed entity/network
  stream every tick (all entities/props/weapons/movement/sounds); extraction keeps ~29 named game
  events, a few tick props at selected ticks, and a handful of derived passes. Extracting *all* tick
  props per tick would be far larger than the demo — curation is what keeps extracted data tiny.
- Demos are the only **lossless** source: they allow new facts, improved extractors, and expensive
  passes (aim/integrity/snapshots/3D replay) to be derived later. After deletion those are gone
  (ADR-S05).

Consequences:

- **SQLite is the query/analytics layer, not a replacement archive.** Demos cannot answer
  cross-match/group questions interactively: a parse takes seconds (full tick passes much longer),
  so 200 demos = minutes/hours per statistic plus requiring the parser on every query; no
  joins/indexes across matches. Stored facts answer these in milliseconds.
- **Keep demos when disk allows; deletion is an opt-in retention decision, not a design requirement.**
  The DB must remain fully functional after deletion (delete gate, ADR-S05), but default behavior
  should be "keep demo", with explicit user-confirmed deletion (after ingest, disk pressure, or
  retention). A friend-group corpus can share the small fact DB without shipping 200 MB demos each.
- Keep re-extraction working when a demo is present and a pass version changed; rows for deleted
  demos are fixed historical facts. Do not build a JSON/SQL dual path either way.

## ADR-S14 — Pre-implementation prerequisite: persistence inventory

**Status:** PROPOSED (deferred).

Before schema work, inventory **every** persistent/cached/staged location and classify it. Today it
is scattered across userData: `settings.json`, `matches.json`, `match-stacks.json`, `avatars/`,
`inventory/`, `hltv.json`, `theme-art/`, `training/`, `dependencies/`, engine sessions under
`gegenschlag/` (NDJSON), `demo-data/` artifacts and tracks, geometry/maps3d caches, gallery/clip
outputs, perf logs, site captures, etc. (verify the complete list during the inventory).

Produce `docs/plan/12-persistence-inventory.md` (first-pass investigation already drafted there,
including the staged migration proposal and a wider found-store list: Chromium partitions/
localStorage, engine `gsi.json`/`vision.json`/sessions/capture, replay OS cache, output-dir library
and media, updates, CS2-installed configs, encrypted `steam-client.json`, etc.) with one row per store:

| Column | Meaning |
| --- | --- |
| Location / owner module | file/dir and the code that writes it |
| Kind | user settings/config · canonical fact · derived cache · external TTL cache · binary artifact · append-only log · reference asset |
| Rebuildable? | from demo / from network / from analysis / never |
| Retention | permanent / user-controlled / TTL / disposable |
| Candidate home | SQLite / JSON / file on disk / remove |

Disposition rules:

- Canonical facts and cross-match analytics → SQLite.
- Derived caches recomputable from facts → keep versioned cache/JSON or compute on read; move only
  if they are queried relationally.
- External TTL caches (avatars, HLTV, market) → keep JSON unless a concrete query need appears; do
  not blanket-migrate.
- Binary opaque data (tracks, captures, images, clips, models) → files; DB stores metadata/paths only.
- Settings, manifests, shipped reference data → JSON/JS.
- Live engine session logs → stay NDJSON.

This inventory is the map of "all the caching/staged persistence" and prevents designing SQLite for
things that should stay files or be removed.

## ADR-S15 — Pre-implementation prerequisite: parser capability map and canonical fact inventory

**Status:** PROPOSED (deferred).

The full map of what can be extracted is not in one place, and it moves with parser versions and CS2
updates. Before choosing the fact schema, build it.

Current sources:

- **JS canonical parser:** `@laihoe/demoparser2@0.42.3` behind `src/lib/parserAdapter.js`. API
  (`node_modules/@laihoe/demoparser2/index.d.ts`): `parseHeader`, `parseEvents`, `parseEvent`,
  `parseTicks`, `parsePlayerInfo`, `parseGrenades`, `parseWeapons`, `parsePlayerSkins`,
  `listGameEvents(pathOrBuf)` (events actually present in a demo), `listUpdatedFields(pathOrBuf)`
  (demo-version-specific fields). `parseEvents`/`parseTicks` take requested events, props, ticks,
  player extras (`X`, `Y`, `Z`, `team_num`, ...).
- **Rust replay stack:** `replay/Cargo.toml` pins `awpy = "=3.7.0"` (its own parser/dataset
  selection; D-010 plans replacing it). The recording sidecar's `hud.cjs` also uses demoparser2 via
  Node. The capability map must state which stack supplies which fact.
- **Existing contract probe:** `tests/fixtures/parser-contract/demoparser-contract.json`
  (29 events, 44 tick properties, playerInfo fields, per-field `consumers`, local-corpus aggregate)
  + `scripts/audit-parser-contract.js` (static check against upstream source, optional local-demo
  probe). Good seed, but **not reliable enough to build a schema from as-is**: the fixture's
  12-demo ESL corpus probe reports `player_blind` as `absent-local` (0 rows), while the current
  10-demo local corpus (`demo_lab/demos`, Valve MM GOTV) yields 63–202 blinds/match in cached
  `events.json` and direct `parseEvent` returned 115 rows on one demo; `listGameEvents` reports 49
  events and omits parser-generated `round_start`/`round_end` that `parseEvents` returns. So
  event/prop availability is **corpus/source-dependent**; the fixture must be rerun per corpus and
  the fact inventory must record availability conditions.

Proposed pre-work:

1. Rerun/extend the contract audit against the current local corpus and parser pin; emit a
   **machine-readable capability map**: every event and tick property, which parser supplies it,
   observed availability per demo, and its consumers/facts.
2. Add a **fact-source table**: every canonical fact candidate → source (event+field, tick prop,
   computed pass, or GSI/live), owning extraction pass, derivability from a demo, and whether the
   current extraction actually stores it.
3. Record dynamic per-demo provenance at ingestion (`listGameEvents`/`listUpdatedFields` results or
   counts) — not to vary the schema per demo, but to know what a demo actually contained.
4. Feed the results into `fact-inventory.md`; design tables only after this exists.

A first capability summary + brainstormed Interesting Facts catalogue is drafted in
[`11-parser-capabilities.md`](11-parser-capabilities.md), which also folds in the still-relevant
findings from legacy `fork_docs/demoparser.md` (availability caveats, parseHealth behavior,
`listGameEvents`/`parseTicks` pitfalls, historical vendoring decisions). Key findings: the Rust
`awpy` stack already
exposes richer structured datasets (rounds from game rules, reconstructed blinds, round economy,
item events, chat, projectiles with durations, enriched PlayerState, PlayerStats, geometry/vision/
nav) than the current JS extraction; the JS `demoparser2` stack is the app's canonical parser but
lacks those higher-level datasets; facts must name one canonical provider and many fun metrics are
tick-derived (movement, scoped time, econ at round end, ninja defuse) and therefore need a
precomputed per-match summary if demos can be deleted.

## ADR-S16 — One SQLite database with logical schema modules; split only on ownership/lifecycle

**Status:** PROPOSED (deferred).

Use **one** SQLite file (`gegenschlag.sqlite3` in userData, with its WAL/SHM sidecars) for all
Electron-main-owned canonical facts, query definitions/user annotations, and any derived tables we
decide to keep. Organize domains as tables/modules inside that file, not as separate database files.

Rationale:

- Cross-domain queries are the point: events ↔ players ↔ rounds ↔ demos ↔ annotations/query results.
  SQLite has no cheap cross-database joins (ATTACH + multi-db transaction/visibility caveats), and
  multiple DBs multiply migrations, backups, backup consistency, file lifecycle and version-skew
  debugging for no benefit at this scale.
- Table count is irrelevant to SQLite; 200 demos ≈ ~0.5–1 GB total, and adding tables/indexes is
  normal. Splitting by domain (`players.sqlite`, `matches.sqlite`) would only hurt.
- One migration chain / schema version, one `VACUUM INTO` backup/share file, one connection owner
  (Electron main), one place to reason about pre-release reset vs frozen migrations (ADR-S09).
- Table ownership is conceptual: each table is owned by one module in `src/lib/db/` (naming/prefix
  by domain in README), even though they share the file. All DDL still lives in one schema home.

When a separate DB file *would* be justified (decide later, only if a concrete need appears):

- **Different process/owner:** e.g. the Rust engine or a standalone tool writing its own DB. Today
  the engine stays on NDJSON/JSON (ADR-S02), so this does not apply.
- **Disposable/rebuildable cache split:** if derived caches or tick-derived summaries grow large and
  would bloat the canonical fact file/export, move them to an optional `cache.sqlite3` (or keep as
  files). Start with one DB; split only if export/backup size becomes a real problem.
- **Read-only shipped reference data:** prefer JS/JSON/SQL seed files; no separate DB needed.
- **Not** justified: separate DB per feature/parser/domain, per-user DBs, or a network-shared DB
  (SQLite over network filesystems is unsafe).

## Open questions (resolve before implementing)

- What exactly is the canonical fact set we commit to keeping forever? (Needs the full inventory of
  what extraction produces and what future stats might need.)
- Do snapshots/highlight evidence live in SQLite rows or stay versioned artifacts?
- Is demo deletion always user-confirmed, or opt-in auto-delete after N days / after ingest?
- Should the friend-group dataset be exportable/shareable as a standalone `.sqlite`/JSON bundle?
- Confirm retention default: keep demos unless the user explicitly deletes (ADR-S13), and what
  retention UX (per-demo, age, disk budget) is wanted.
- Flashes include **self-blinds** (samples show `victim == thrower` rows, e.g. 0.93s). Decide
  `team_relation` values (`self` / `teammate` / `enemy` / `unknown`) and whether teammate-flash
  metrics exclude self rows by default.
- Where do derived/cached aggregates live (SQLite table vs in-memory) once queries get expensive?

## How current work should consider this (pre-MVP hygiene)

Cheap habits that keep the deferred design viable without implementing it:

- Keep extraction passes separable and independently versioned; don't merge them into one monolith.
- Keep facts in code/structures at discrete event grain where practical; avoid burying raw facts only
  inside presentation-specific precomputed summaries.
- Record new collected facts/fields somewhere discoverable (e.g. the parser seam / fact inventory
  notes) so the future canonical schema can be derived from a complete list.
- Avoid adding new JSON artifact families or filesystem-as-database patterns beyond what exists;
  don't add in-memory "all demos stay resident" assumptions that only exist to work around JSON
  scanning.
- Do not build the Interesting Facts UI on hardcoded stats; define metrics as named definitions over
  facts so they can later compile to SQL.
- Don't start schema work or partial migrations before the MVP fact inventory is complete.
