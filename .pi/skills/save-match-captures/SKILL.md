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
- Read-only archive anomaly audit: `scripts/audit-match-archive.py`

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
     "captureFrames": 293,
     "captureFrameRange": [2201, 2493],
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
7. **Targeted demo ground truth (default for a newly saved match):** after the raw archive is
   complete, parse only the new demo and merge it into the existing gitignored index:

   ```bash
   node scripts/vision-demo-groundtruth.js --demo demos/<match>.dem
   ```

   `--demo` parses only that demo (~1 s for a normal demo) and preserves unchanged demo
   records/files. This must run before step 8: correlation uses the demo ground truth (map +
   round count) to select the right run in the raw payloads. Skip indexing if the user asked for
   raw-only or the machine is busy.

8. **Correlate the match payloads + capture coverage** (always do this for the archive):

   ```bash
   python3 scripts/correlate-match-capture.py \
     --capture eval/gsi-captures/<sessionId> \
     --demo demos/<match>.dem \
     --trim-outside-frames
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
     max round, live start time, run count, start round);
   - `captureCoverage` from `capture/manifest.json` correlation (`payloadSeq`/round/phase/
     timestamps): matched vs session frames, first/last retained frame round/phase, offset from
     live start, and `coverMatchStart` (a warmup-first frame counts as covering match start).

   **Trim outside-match screenshots (important for the economy/vision pipeline):** pass
   `--trim-outside-frames`. The helper identifies frames whose manifest correlation anchors to
   the selected match payload window and **removes only out-of-match frames** from the archived
   `capture/frames` + manifest: pre-match/main-menu/loading frames, post-gameover map-less menu
   waiting, and other-match frames. It records `captureTrim` in `match-link.json` (frames
   before/retained/trimmed, frame-id ranges, reasons, bytes, criteria/purpose). This keeps
   menu/loading/post-gameover screenshots from being retained or fed into the economy engine.
   **Keep every frame between match start and end**, even where GSI payloads are sparse or
   unchanged — do not trim in-between match frames based on payload gaps. Warmup frames at match
   start remain part of the retained match window for calibration context (economy evidence
   gating still excludes warmup/non-live states per ADR-002). Raw `payloads.ndjson` is untouched;
   match-scoped evals should use `payloads.match.ndjson`.

   **OBS captures may start late or lose early frames to retention/eviction.** Never claim a full
   match capture when `coverMatchStart` is false or the first retained frame is mid-match; record
   the actual round/phase span in `match-link.json`.

   **Run the automated archive anomaly audit** after correlation and frame trimming:

   ```bash
   python3 scripts/audit-match-archive.py --capture eval/gsi-captures/<sessionId>
   ```

   This reads the archived files only and writes the derived `archive-audit.json`. It checks:
   - frame IDs/files/byte sizes, monotonic screenshot/payload timestamps, and cadence outliers;
   - missing/non-monotonic frame correlation, excessive `outside_tolerance`, `stale`, or
     `boundary_ambiguous` rates, and high frame-to-GSI anchor ages;
   - raw payload sequence/count, sparse GSI receipt gaps, and whether the match payload file is an
     unchanged slice of the raw payloads;
   - linked demo ground truth (map/mode/health/final score/round count), including combined final
     score/round coverage across split-session fragments;
   - derived `payload.received` events versus raw payload metadata (effective-round differences,
     omitted scores, retained map after map-less payloads, duplicate gameover events);
   - OBS request failures and request/frame pairing, scoped to this capture's time window;
   - split-session fragments sharing a demo, so a mid-match fragment is not mistaken for a whole
     match with missing start coverage.

   Review every warning/error and include a concise summary in the import report. Common sparse-GSI
   timing profiles are reported as informational metrics; warnings are reserved for extreme rates,
   large gaps, or structural inconsistencies. These are review flags, not proof of corruption: sparse CS2 GSI commonly makes frame timing approximate, and
   `events.ndjson` is a normalized runtime view rather than a raw payload mirror. In particular,
   an effective 1-based round can differ from raw `map.round`, and a map-less post-game payload can
   retain the previous map in derived state. `payloads.ndjson` remains authoritative.

   The archived `gegenschlag.log` is app-lifetime and normally contains requests from many older
   sessions; never interpret its total request count as this match's capture count. If prior
   `archive-audit.json` reports exist, compare metrics for a sudden regression (for example new
   missing correlations or unmatched OBS requests). For unexpected outliers, inspect the relevant
   runtime module (`capture`, `capture_context`, session tracking, or `derive`) and record an
   actionable follow-up in `GGSC_TODO.md`; do not auto-fix runtime code or rewrite raw archived data
   as part of the import.

9. **Targeted corpus indexing (default for a newly saved match):** after correlation updates
   `match-link.json`, process only this capture session and merge its ROI crops/frame records/
   activity groups/overview pages into the existing corpus output:

   ```bash
   python3 crates/engine/scripts/vision/corpus_catalog.py --capture <sessionId>
   ```

   `--capture` (alias `--session`) skips unchanged sessions/screenshots; old session frame
   records and overview sheets are preserved, while global rankings/candidate sheets and summary
   are refreshed. Do not run the full rebuild just to add one match. Full parsing remains the
   default and should be used when there is no existing index/output yet, or after changing
   schema/ROI/extractor/parser logic or when explicitly verifying a full rebuild:

   ```bash
   node scripts/vision-demo-groundtruth.js
   python3 crates/engine/scripts/vision/corpus_catalog.py
   ```

   These commands only refresh gitignored `eval/vision/ground-truth/` and
   `eval/vision/corpus/`. They are allowed local prep, not calibration/evaluation; do not run
   OCR, calibration scripts, benchmarks, or test suites on the fresh capture unless separately
   requested.

10. **Report** what was archived: demo path/size, session ID/map/score/rounds, match payload
    match window (`seq`/line range + `payloads.match.ndjson`, starting at map/warmup),
    captured frame count/range, capture coverage caveats (`coverMatchStart`, first/last round),
    `match-link.json` path, archive-audit status/outliers and `archive-audit.json` path, and whether
    targeted ground-truth/corpus indexing was refreshed.
    Explicitly state that no OCR, calibration, evaluation, or test suite was run on the new
    capture.

## Do not

- Do not run OCR/probe scripts, scoreboard/economy calibrations, model evaluations/benchmarks,
  demo parser validation suites, or smoke/test suites automatically as part of saving. Only the
  targeted ground-truth/corpus indexing above (or a requested full verification rebuild) is
  allowed without asking.
- Do not delete or overwrite earlier captures/demos, and do not rewrite raw `payloads.ndjson`
  or in-match capture frames when correlating. The explicit `--trim-outside-frames` step may
  remove only out-of-match/menu/loading/post-gameover screenshots from the current archived
  capture tree/manifest; never trim in-between frames solely because GSI payloads are sparse.
- Do not commit anything under `demos/` or `eval/`.
