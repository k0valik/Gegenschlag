---
name: save-match-captures
description: >-
  Save a finished CS2 match's demo, GSI session, and OBS capture frames into the
  local gitignored demos/ and eval/gsi-captures/ archive with a correlated
  match-link.json (match payload window + capture coverage). Use when the user
  says they finished a match and asks to save the demo/GSI/OBS captures locally
  for later evaluation.
---

# Save match demo + GSI + OBS captures

Goal: archive the raw local match inputs so later eval work can point at them. Ground-truth and
corpus extraction may run after the raw archive is saved; **do not run OCR, calibrations, model
benchmarks/evaluations, or smoke/test suites against the fresh capture unless the user explicitly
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
    (+ correlated `payloads.match.ndjson`)
- Correlation helper: `scripts/correlate-match-capture.py`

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
   - **Do not assume `payloads.ndjson` equals one match.** GSI sessions keep logging menu/wait
     payloads after gameover and may contain back-to-back matches/maps; archive the raw session
     snapshot untouched, then correlate the target match window in step 8.
5. **Write the base `match-link.json`** in the archived session directory, e.g.:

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
7. **Optional local indexing (allowed, not required right away):** after the raw archive is
   complete you may refresh the gitignored indexes. For a newly added match, use the targeted
   single-demo / single-capture merge path so unchanged demos/screenshots are not reparsed:

   ```bash
   node scripts/vision-demo-groundtruth.js --demo demos/<match>.dem
   python3 crates/engine/scripts/vision/corpus_catalog.py --capture <sessionId>
   ```

   `--demo` parses only that demo and merges it into the existing ground-truth index; `--capture`
   (alias `--session`) processes only that capture session's ROI crops/metadata and merges them
   into the existing corpus index (old session records and overview sheets are preserved).
   If there is no existing index/output yet, or you changed schema/ROI/extractor/parser logic and
   need a full verification rebuild, run the full commands instead:

   ```bash
   node scripts/vision-demo-groundtruth.js
   python3 crates/engine/scripts/vision/corpus_catalog.py
   ```

   These only refresh `eval/vision/ground-truth/` (demo facts/links) and `eval/vision/corpus/`
   (frame/ROI index/contact sheets). They are allowed local prep, not calibration/evaluation.
   Skip them if the user asked for raw-only or the machine is busy; do not run OCR, calibration
   scripts, benchmarks, or test suites.

8. **Correlate the match payloads + capture coverage** (always do this for the archive):

   ```bash
   python3 scripts/correlate-match-capture.py \
     --capture eval/gsi-captures/<sessionId> \
     --demo demos/<match>.dem
   ```

   The helper splits raw payloads into logical match runs by map/mode + map.phase/round
   chronology (separating back-to-back matches and ignoring post-gameover waiting), selects the
   run matching demo ground truth (map + round count) or the latest complete run, and writes the
   selected raw lines unchanged to `payloads.match.ndjson`. **Start at the first map-bearing
   payload (`map` is not None) and keep contiguous map/warmup/early-match payloads through
   gameover** — warmup gives a useful startup/calibration lead-in; if collection joined mid-match
   the slice starts at the first observed live round and records that partial start. Map-less
   loading/client payloads before map start are optional and not required; post-gameover waiting
   stays in raw only.
   It updates `match-link.json` with:
   - `payloadsFile: "payloads.match.ndjson"` and `matchWindow` (`startSeq`/`endSeq`, 1-based
     `startLine`/`endLine`, matched vs raw line counts, excluded before/after, start/end phases,
     max round, live start time, run count);
   - `captureCoverage` from `capture/manifest.json` correlation (`payloadSeq`/round/phase/
     timestamps): matched vs session frames, first/last retained frame round/phase, offset from
     live start, and `coverMatchStart`.

   **OBS captures may start late or lose early frames to retention/eviction.** Never claim a full
   match capture when `coverMatchStart` is false or the first retained frame is mid-match; record
   the actual round/phase span in `match-link.json`. Keep raw `payloads.ndjson` untouched as the
   full session snapshot; match-scoped evals should use `payloads.match.ndjson`.

9. **Report** what was archived: demo path/size, session ID/map/score/rounds, match payload
   match window (`seq`/line range + `payloads.match.ndjson`, starting at map/warmup),
   captured frame count/range, capture coverage caveats (`coverMatchStart`, first/last round),
   `match-link.json` path, and whether ground-truth/corpus indexing was refreshed. Explicitly
   state that no OCR, calibration, evaluation, or test suite was run on the new capture.

## Do not

- Do not run OCR/probe scripts, scoreboard/economy calibrations, model evaluations/benchmarks,
  demo parser validation suites, or smoke/test suites automatically as part of saving. Only the
  optional ground-truth/corpus indexing above is allowed without asking.
- Do not delete or overwrite earlier captures/demos, and do not rewrite raw `payloads.ndjson`
  or capture frames when correlating; write the match slice and metadata beside them.
- Do not commit anything under `demos/` or `eval/`.
