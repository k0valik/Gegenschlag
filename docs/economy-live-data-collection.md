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
   - In **Economy → GSI setup & connection**, click **Install / repair GSI config**. This writes
     `gamestate_integration_Gegenschlag.cfg` into the detected CS2 `game/csgo/cfg` folder.
   - Keep **Observer mode** off for normal live Competitive play. (It adds spectator-oriented
     sections and can change what arrives; use it only for GOTV/observer tests.)
   - **Restart CS2 after the cfg is written** (`requiresCs2Restart` becomes true after a new/updated
     config). CS2 only reads `gamestate_integration_*.cfg` at startup.
3. **Keep the sidecar running during matches.**
   - Leave the Gegenschlag app open while playing; its main process owns the sidecar and keeps the
     loopback GSI listener running. The pop-out companion is optional.
   - Optionally launch the app with `RUST_LOG=debug` for extra sidecar/capture debug lines in the
     app log. The detailed live capture data is the raw GSI session log, not the app log.
   - Confirm the GSI card shows a listener on `127.0.0.1:3791` and starts receiving payloads after
     joining a match (status becomes Live / Waiting for CS2 until the first payload).

OBS capture is not required for economy GSI collection. It is a separate subsystem that must be
started explicitly from the Economy page after the sidecar is running (it does not auto-start just
because CS2 is running); captured frames require a working OBS launch/connection and an active GSI
session.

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
        frames/frame-*.jpg         # captured frames, if capture was used
```

Windows uses `<userData>` = `%APPDATA%\Gegenschlag`; macOS uses
`~/Library/Application Support/Gegenschlag`.

- Each match/map boundary creates a session; sessions are kept locally by default
  (`retention.maxSessions` is `null` unless `GEGENSCHLAG_MAX_SESSIONS` is set).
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

For a normal live session, prefer the default minimal GSI sections; do not enable `allplayers_*` or
observer mode unless deliberately testing observer/GOTV behavior.
