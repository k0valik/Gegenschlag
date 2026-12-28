# Gegenschlag TODO tracker

Track tasks, follow-ups and TODO items here instead of editing `AGENTS.md`.

## Steam GC recent-match downloads (pending decision)

- **Re-evaluation (2026-12-28):** Decision pending. The owner was considering dropping the Steam
  DLL reuse / recent-GC automatic match download path because of security/maintenance risk, but
  `docs/detecting-active-players.md` also identifies GC recent-match data as a strong post-match
  roster/reconciliation source (potential `reservation.account_ids`) for the player-identity and
  behavior-analysis plans below. Validate that roster path and settle the native Steam FFI policy
  before keeping or dropping GC; do not start new Linux GC feasibility work until then.
- Previous decision: keep `steamGc` on the Windows path. It lives in `src/lib/matches.js` (GC mode)
  and `src/lib/gcWorker.js`, using `koffi` to load CS2's `steam_api64.dll`, speaking to the CS2 Game
  Coordinator for `RecentUserGames` and downloading the `.dem` + `.info` files into the local CS2
  replays folder.
- If dropped: remove GC mode/`gcWorker.js`, `koffi`, `capabilities.steamGc`, related UI strings/tests,
  and archive/remove this section.

## Steam GC — Linux feasibility (only if retained)

- [ ] Investigate whether the same recent-official-match flow can work on Linux.
  - Check whether Valve ships a Linux Steam API shared library usable by `koffi`/FFI (e.g.
    `steam_api.so`/`libsteam_api.so` or equivalent) and whether CS2's Linux install exposes it.
  - Check whether the existing `steam-session` + `steam-user` + `globaloffensive` JS stack can
    request the same GC match list/messages on Linux without `steam_api64.dll` (preferred if feasible).
  - Check whether a Rust implementation using an existing Steamworks/GC library is cleaner
    long-term if JS FFI is not viable on Linux.
  - Verify required protobuf messages (`ClientHello` 4006, `ClientWelcome` 4004,
    `RecentUserGames` 9141, `MatchList` 9139) and CS2 client version handling on Linux.
- [ ] Define Linux capability gating if the flow cannot be supported cleanly: UI should show a clear
      unsupported/alternative path rather than failing late.
- [ ] Add tests/fixtures for GC response decoding and a manual/integration validation note for both
      platforms once implemented.
- [ ] Revisit after the monorepo dependency/parser pass; don't let this block the initial Windows
      path migration.

## Player behavior / roster enrichment (planned)

- [ ] Promote post-match behavior analysis into a more visible Matches view: unify the existing
      Integrity facts (snaps without mouse, hidden wall tracking, wall hits, pre-aim/contact),
      Aim mechanics, the scoreboard Behaviour lens, and local-pool baseline into a per-player
      behavior dossier. Keep the non-punitive “evidence/moments, not proof” framing; tune and
      validate heuristics against the local corpus before making thresholds prominent.
- [ ] Optional external player metadata enrichment once a SteamID64 is known (Leetify, CSstats,
      Steam profile): verify acceptable public endpoints/ToS/rate limits first; add Electron-main
      provider adapters with explicit user action/opt-in, caching/TTL, provenance and timestamps,
      and clear unknown/error states. No hidden network calls or automatic uploads.
- [ ] During-match Economy view: display enemy players only from a confidence-rated roster ledger
      as described in `docs/detecting-active-players.md` (GSI facts + Coplay/OCR/manual evidence);
      derive `enemy = full roster - confirmed local team` only at high confidence. Reconcile
      live entries with post-match GC/demo identities.
- [ ] Validate whether GC `reservation.account_ids` provides an exact post-match roster from a real
      `RecentUserGames` response; use the result in the steamGc keep/drop decision.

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
