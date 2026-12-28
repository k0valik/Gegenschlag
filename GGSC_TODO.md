# Gegenschlag TODO tracker

Track tasks, follow-ups and TODO items here instead of editing `AGENTS.md`.

## Steam GC / recent-match downloads

- Retain the `steamgc` worker: native Steam ID retrieval is the chosen identity path. Do not
  re-open the "drop GC" option.
- It currently lives in `src/lib/matches.js` (GC mode) and `src/lib/gcWorker.js`, using `koffi` to
  load CS2's `steam_api64.dll`, speaking to the CS2 Game Coordinator for `RecentUserGames` and
  downloading the `.dem` + `.info` files into the local CS2 replays folder.
- Post-match use: validate `reservation.account_ids` from real `RecentUserGames` responses as an
  authoritative roster/reconciliation source alongside demo parsing.
- Live roster use: use SteamID64 retrieval through a native Steam worker (attach to the running
  Steam client library for Coplay, or a live GC request if `9154` answers). Do **not** initialize a
  second AppID-730 session from CS2's `steam_api64.dll` while CS2 is active — use the Steam-client
  library path for coexistence. Coplay remains useful for recovering SteamIDs for **all**
  participants, including friends/teammates: GSI local-party confirmation is incomplete, so do not
  assume GSI alone gives every teammate's ID. Resolve known friend/party IDs explicitly (Steam
  friends list, saved IDs, GSI facts, Coplay) to subtract them, group Coplay candidates by
  map-start/timestamp proximity, and keep a confidence-rated match roster ledger.
- OCR/name-level matching is **not** an identity source: names cannot reliably join to SteamID64
  and the feature requires SteamIDs for profile lookups. Do not add OCR name-matching to this path.

## Player behavior / roster enrichment (planned)

- [ ] Promote post-match behavior analysis into a more visible Matches view: unify the existing
      Integrity facts (snaps without mouse, hidden wall tracking, wall hits, pre-aim/contact),
      Aim mechanics, the scoreboard Behaviour lens, and local-pool baseline into a per-player
      behavior dossier. Keep the non-punitive “evidence/moments, not proof” framing; tune and
      validate heuristics against the local corpus before making thresholds prominent.
- [ ] Calibrate the provisional prior-art aim/integrity thresholds (pre-visibility aim, snap
      convergence, first-tick landing, sub-100 ms damage, isolated snaps, pre-aimed cover contacts,
      irregular kill context) against a real local corpus and review false positives; consider
      extending Profile Overview tiles and per-weapon baseline evidence once calibrated. Keep the
      evidence/context/not-proof framing.
- [ ] Optional external player metadata enrichment once a SteamID64 is known (Leetify, CSstats,
      Steam profile): verify acceptable public endpoints/ToS/rate limits first; add Electron-main
      provider adapters with explicit user action/opt-in, caching/TTL, provenance and timestamps,
      and clear unknown/error states. No hidden network calls or automatic uploads.
- [ ] During-match Economy view: display enemy players from the native SteamID roster ledger
      (Coplay/GC plus explicit local-party/friend IDs; GSI is authoritative for IDs it exposes but
      may be incomplete). Once the full roster and local-party IDs are resolved, derive
      `enemy = full roster - local party`; otherwise keep unresolved entries labeled. Reconcile
      live entries with post-match GC/demo identities.
- [ ] Validate whether GC `reservation.account_ids` provides an exact post-match roster from a real
      `RecentUserGames` response.

## Economy companion UI/UX rework (deferred)

The Economy companion/popout currently surfaces protocol/debug/machine-readable data intended for
LLM/agent consumption rather than a human-facing product UI. Once the live economy engine protocol
and companion feature set are finalized, treat this as one substantial UI/UX rework:

- [ ] Define the human-facing information hierarchy and labels.
- [ ] Replace raw agent-oriented dumps as the default view; keep raw protocol/debug data behind an
      explicit diagnostic/export path.
- [ ] Review visual polish in both the main Economy page and compact popout.
- [ ] Do not treat the present companion layout/content as final.

Track this as a follow-up to the live-economy stabilization work.

## Migration / rebranding cleanup

- [ ] Rebrand remaining visible `DemoLab` strings/titles (window title, top bar, onboarding, Windows
      launcher filename) to `Gegenschlag`.
