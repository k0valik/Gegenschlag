# Live economy debug data collection

Use this when playing real matches and collecting local raw GSI/session data for the Economy
engine, calibration, and post-match replay/smoothing work. Everything stays local; no hidden
uploads or network calls are involved.

## Before playing

1. **Run the app with the sidecar reachable.**
   - From source, either build the engine (`cargo build --locked -p gegenschlag-engine`) or stage a
     dev build under `build/gegenschlag-engine/gegenschlag-engine`. The app checks
     `build/gegenschlag-engine`, `target/release`, and `target/debug` in source/dev mode, and the
     packaged resources path in installs.
   - Open **Economy**. The page should not show “Gegenschlag engine binary not found”; status should
     move to running/idle or “Waiting for CS2”.
2. **Install the GSI config once.**
   - `gamestate_integration_Gegenschlag.cfg` is written into the detected CS2 `game/csgo/cfg`
     folder by the sidecar's `gsi.configure` call (normally via **Economy → GSI setup & connection →
     Install / repair GSI config**).
   - Timing/delta settings currently used: `timeout 5.0`, `buffer 0.1`, `throttle 0.1`,
     `heartbeat 15.0`. GSI sends `previously`/`added` blocks for changed/added data when the endpoint
     acknowledges payloads; keep the sidecar running so CS2 gets HTTP 2xx responses.
   - For the initial live debug-collection pass, the cfg is deliberately configured with **all 18
     known GSI sections** so we can see what CS2 actually emits: `provider`, `map`,
     `map_round_wins`, `round`, `player_id`, `player_state`, `player_match_stats`,
     `player_weapons`, `player_position`, `phase_countdowns`, `allplayers_id`, `allplayers_state`,
     `allplayers_match_stats`, `allplayers_weapons`, `allplayers_position`, `allgrenades`, `bomb`,
     `tournamentdraft`.
   - Per Valve's docs, `allplayers_*`, `player_position`, `phase_countdowns`, `allgrenades` and
     `bomb` are spectator/observer/GOTV-oriented and may be empty or absent in normal live
     Competitive play; leave them enabled for this pass and trim the cfg based on real captured
     payloads later.
   - **Note:** the Economy UI's **Install / repair GSI config** button currently writes the default
     minimal live profile (8 sections, or the observer profile when its Observer-mode checkbox is
     on). Do not press it during this debug pass after installing the all-sections profile, or it
     will overwrite the broad cfg; keep `gsi.json`/the cfg untouched until after the matches.
   - **Example all-sections cfg in repo:** copy
     [`docs/examples/gamestate_integration_Gegenschlag.cfg`](../examples/gamestate_integration_Gegenschlag.cfg)
     to `<CS2>/game/csgo/cfg/gamestate_integration_Gegenschlag.cfg` (find the CS2 folder via your
     Steam library), replace `REPLACE_WITH_TOKEN_FROM_gsi.json` with the `token` value from
     `gsi.json` (open Economy once so the sidecar creates `gsi.json`), and start/restart CS2.
     Keep the port `3791` matching `gsi.json`/Economy config if you changed it.
   - **Restart CS2 after the cfg is written** (CS2 only reads `gamestate_integration_*.cfg` at
     startup). Reference extracts are saved at
     `prior-art/gsi-research/gsi-valve-wiki.md` and
     `prior-art/gsi-research/gsi-reddit-explanation.md` (the latter documents the field shapes
     behind the sections in more detail).
3. **Keep the sidecar running during matches.**
   - Leave the Gegenschlag app open while playing; its main process owns the sidecar and keeps the
     loopback GSI listener running. The pop-out companion is optional.
   - For OBS screenshot collection, launch the app with `RUST_LOG=debug` (e.g.
     `RUST_LOG=debug pnpm exec electron . --no-sandbox`). Raw frame persistence is debug-only and
     bounded (`maxFrames: 6000` by default); without non-empty `RUST_LOG`, `capture.start` is refused
     with `CAPTURE_DEBUG_MODE_REQUIRED` and no raw frame files are written. The detailed live
     capture data is still the raw GSI session log, not the app log.
   - Confirm the GSI card shows a listener on `127.0.0.1:3791` and starts receiving payloads after
     joining a match (status becomes Live / Waiting for CS2 until the first payload).

OBS capture is not required for economy GSI collection. It is a separate subsystem; GSI
ingestion/session logging always runs independently. Captured frames still require a working OBS
launch/connection and an active GSI session, and raw persistence remains debug-only (`RUST_LOG`)
until the in-memory frame path exists. [ADR-012](adr/EXTENSIBLE-012-opt-in-gsi-driven-obs-capture-lifecycle.md)
is implemented as an explicit one-time opt-in toggle (`autoStart`, default off) in the Economy top
status row / capture settings: when enabled it starts OBS at supported match warmup/live, avoids
main-menu/map-less payloads, stops after a short gameover grace (or map-removal/grace/stale
guard), records compact `capture/lifecycle.json` metadata, and keeps manual start/stop overrides.
The archive correlation/trim flow remains a defensive fallback for unexpected spills.

## What is collected automatically

The app passes `--data-dir <userData>/gegenschlag` to the sidecar. On Linux that is normally:

```text
~/.config/Gegenschlag/gegenschlag/
  gsi.json                         # listener settings + auth token (secret; do not share)
  capture.json                     # OBS capture config + WebSocket password (secret; do not share)
  sessions/
    <sessionId>/
      meta.json                    # map/mode/timestamps/counts/engine+ruleset versions
      payloads.ndjson              # append-only raw GSI payloads (auth/token stripped)
      events.ndjson                # derived session/round/transition events
      overrides.json               # manual overrides, if used
      latest.json                  # optional derived resume snapshot
      capture/
        manifest.json              # OBS frame manifest, if capture was used
        lifecycle.json             # compact manual/auto capture start/stop metadata
        frames/frame-*.jpg         # captured frames, if capture was used
```

Windows uses `<userData>` = `%APPDATA%\Gegenschlag`; macOS uses
`~/Library/Application Support/Gegenschlag`.

- Each match/map boundary creates a session; sessions are kept locally by default
  (`retention.maxSessions` is `null` unless `GEGENSCHLAG_MAX_SESSIONS` is set). There is currently
  **no byte/age cap** and the all-sections debug profile can produce very large `payloads.ndjson`
  files (possibly hundreds of MB after long sessions). This broad capture is a debug/testing mode,
  not the intended default for friends' installs; bounded production retention/trimming is tracked
  in `GGSC_TODO.md` under “Economy live GSI capture / persistence”.
- Raw GSI payloads are stored with the `auth` block stripped before persistence. The sidecar never
  writes tokens/passwords into payloads or logs.
- App diagnostics are appended to `<userData>/gegenschlag.log` (Linux:
  `~/.config/Gegenschlag/gegenschlag.log`), including sidecar stderr lines prefixed with `economy:`.
  `gsi.json` and `capture.json` DO contain secrets and should not be included in debug bundles.

## After playing

Archive the session store and app log for offline analysis/replay. Do not include `gsi.json` or
`capture.json`:

```bash
cd ~/.config/Gegenschlag
tar -czf ~/gegenschlag-economy-debug-$(date +%Y%m%d-%H%M).tar.gz \
  gegenschlag/sessions gegenschlag.log
```

Quick sanity check that matches were actually stored:

```bash
find ~/.config/Gegenschlag/gegenschlag/sessions -maxdepth 2 -name payloads.ndjson -printf '%h %s bytes\n'
```

The stored sessions are the primary dataset for:

- offline `session.replay` / `session.smooth` checks against real live GSI,
- enemy-economy/forecast/ledger analysis and threshold calibration,
- post-match review/highlight evidence linking by map/round/time.

## Windows (packaged app / test collection)

- Install the Windows release installer, launch **Gegenschlag**, and open **Economy** once. The
  packaged app bundles `gegenschlag-engine.exe` under its resources, so the sidecar should start
  without a separate Cargo build. Verify the engine is running and the GSI listener is on
  `127.0.0.1:3791`; this also creates `gsi.json` with the auth token.
- Copy `docs/examples/gamestate_integration_Gegenschlag.cfg` to the CS2 cfg folder, e.g.
  `C:\Program Files (x86)\Steam\steamapps\common\Counter-Strike Global Offensive\game\csgo\cfg\`
  (use the actual Steam library/install folder), replace the token placeholder with the `token`
  from `%APPDATA%\Gegenschlag\gegenschlag\gsi.json`, and start/restart CS2. Do not press
  Economy's **Install / repair GSI config** after the manual all-sections file is in place.
- Play matches with the app open. Sessions and the app log live under
  `%APPDATA%\Gegenschlag\gegenschlag\sessions\` and
  `%APPDATA%\Gegenschlag\gegenschlag.log`. Archive only `sessions` + `gegenschlag.log` (never
  `gsi.json` or `capture.json`) for analysis, e.g. zip those two paths from
  `%APPDATA%\Gegenschlag`.
For a normal live session, the eventual trimmed config should prefer the minimal live-player
sections; during this initial debug pass the all-sections profile is intentional so we can compare
what CS2 emits in real play and what only appears in observer/GOTV contexts.
