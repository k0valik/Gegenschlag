---
name: save-match-captures
description: >-
  Save a finished CS2 match's demo, GSI session, and OBS capture frames into the
  local gitignored demos/ and eval/gsi-captures/ archive with a match-link.json.
  Use when the user says they finished a match and asks to save the demo/GSI/OBS
  captures locally for later evaluation.
---

# Save match demo + GSI + OBS captures

Goal: archive the raw local match inputs so later eval work can point at them. **Do not run
calibrations, OCR, OCR benchmarks, corpus cataloguing, ground-truth extraction, demo parsing,
smoke tests, or other evaluation/testing against the fresh capture unless the user explicitly
asks for that separately.**

The user usually runs the app themselves with:

```bash
RUST_LOG=debug pnpm exec electron . --no-sandbox
```

and CS2 is the Steam snap install.

## Paths

- CS2 replays (latest match demo):
  `/home/k0valik/snap/steam/common/.local/share/Steam/steamapps/common/Counter-Strike Global Offensive/game/csgo/replays/`
- Live app sessions (GSI payloads + OBS capture):
  `/home/k0valik/.config/Gegenschlag/gegenschlag/sessions/<sessionId>/`
- App log: `/home/k0valik/.config/Gegenschlag/gegenschlag.log`
- Local gitignored archive targets:
  - `demos/` — `.dem` and `.dem.info`
  - `eval/gsi-captures/<sessionId>/` — GSI files + `capture/` + `match-link.json`

Both `demos/` and `eval/` are gitignored; never `git add` raw match files, frames, logs, or names.

## Procedure

1. **Find the newest demo** in the CS2 replays folder (ignore `*.dem.info` when picking):
   newest `match730_*.dem` by mtime. Confirm its same-basename `.dem.info` exists.
2. **Copy both files to `demos/`** with `shutil.copy2`/`cp -p`. If the destination already exists,
   verify same size/content first; do not overwrite silently.
3. **Find the matching latest session** under
   `~/.config/Gegenschlag/gegenschlag/sessions/` (newest by `capture/`/`meta.json` mtime and map
   matching the demo). Read `meta.json` and `latest.json`:
   - session/map/mode/side/localSteamId/roundsSeen/payloadCount
   - latest map phase/round and `match.score` (`ct`/`t` values)
   - `capture/manifest.json` frame list and `captureFrameRange`.
     If the app restarted mid-match, archive every recent session whose match-link belongs to the
     same demo/map/time window (each session gets its own directory and `match-link.json`, with a
     note explaining the split).
4. **Archive the session** to `eval/gsi-captures/<sessionId>/`:
   - copy `meta.json`, `events.ndjson`, `payloads.ndjson`, `latest.json`
   - copy the whole `capture/` tree (`manifest.json` + `frames/*.jpg`) when present
   - copy the current `~/.config/Gegenschlag/gegenschlag.log` as `gegenschlag.log`
   - Snapshot while the app is idle; if source mtimes change during copy, recopy the changed small
     files and re-verify consistency. Preserve bytes/timestamps; do not transcode frames.
5. **Write `match-link.json`** in the archived session directory, e.g.:

   ```json
   {
     "sessionId": "20261231T192453596Z-aec1ec",
     "map": "de_inferno",
     "mode": "competitive",
     "localSteamId": "76561197991925227",
     "side": "CT",
     "payloadCount": 1405,
     "roundsSeen": 21,
     "score": { "ct": 13, "t": 8 },
     "demo": "demos/match730_003862781175990845522_1066156745_441.dem",
     "captureFrames": 300,
     "captureFrameRange": [2201, 2500],
     "note": "Local-only archive under gitignored eval/ and demos/; not committed."
   }
   ```

   Derive fields from the archived files, not guesses. Omit `score` if unavailable; omit
   `captureFrames`/`captureFrameRange` when there are no OBS frames. Include a short note for
   split sessions or partial captures (frame range/observed rounds).

6. **Light archive sanity checks only** (not evaluation):
   - source and copied demo sizes match (optionally `cmp`/checksum)
   - archived `meta.json` sessionId matches directory name
   - every manifest frame `filePath` exists and has matching `bytes`; report frame count/range
   - do not print token values while checking; never copy/commit secrets.
7. **Report** what was archived: demo path/size, session ID/map/score/rounds, captured frame
   count/range, `match-link.json` path, and explicitly state that no calibration/evaluation/tests
   were run on the new capture.

## Do not

- Do not run `corpus_catalog.py`, `vision-demo-groundtruth.js`, OCR/probe scripts, scoreboard/economy
  calibrations, demos parser validations, or smoke/test suites as part of saving.
- Do not delete or overwrite earlier captures/demos.
- Do not commit anything under `demos/` or `eval/`.
