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

1. Schema + migrations scaffolding; `demos`, `players`, `rounds`, `flash_events`.
2. Flux: parse → transactional ingest → read flash data from SQLite; update `DemoStore` consumers.
3. Delete gate + completeness report; old-version facts stay readable.
4. Kills/damage/grenades/economy; move cross-match aggregates (`profile`, `lobby`, weapons,
   community baseline, heat) off JSON scans.
5. Interesting Facts metric registry + query-builder UI.
6. Highlights/snapshots metadata; leave `crates/engine/src/store.rs` on NDJSON.

## Open questions (resolve before implementing)

- What exactly is the canonical fact set we commit to keeping forever? (Needs the full inventory of
  what extraction produces and what future stats might need.)
- Do snapshots/highlight evidence live in SQLite rows or stay versioned artifacts?
- Is demo deletion always user-confirmed, or opt-in auto-delete after N days / after ingest?
- Should the friend-group dataset be exportable/shareable as a standalone `.sqlite`/JSON bundle?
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
