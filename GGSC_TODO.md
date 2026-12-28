# Gegenschlag TODO tracker

Track tasks, follow-ups and TODO items here instead of editing `AGENTS.md`.

## Steam GC recent-match downloads (pending decision)

- **Re-evaluation (2026-12-28):** The owner is considering dropping the Steam DLL reuse / recent-GC
  automatic match download path because it may not be worth the security/maintenance risk.
  Decision is pending; do not start new Linux GC feasibility work until this is settled.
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
