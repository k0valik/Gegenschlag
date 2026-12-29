# 09 — Open questions / remaining decisions

These are tracked so bootstrap work can proceed without blocking on them. Update/remove as decisions
are made.

## 1. `steamGc` / `koffi` — retained

**Decision:** Keep `steamGc` on the Windows path. It lives in `src/lib/matches.js` (GC mode) and
`src/lib/gcWorker.js`, using `koffi` to load CS2's `steam_api64.dll`, speak to the CS2 Game
Coordinator for `RecentUserGames`, and download `.dem`/`.info` files, and it provides the
post-match roster/reconciliation path (validate `reservation.account_ids`).

Live roster identity also comes from SteamID64 retrieval through a native Steam worker (Coplay via
the running Steam client library, or GC live request if it works), not OCR/name matching. Coplay
remains useful for recovering SteamIDs of all match participants, including friends/teammates,
because GSI does not reliably expose the complete local party; friend/party IDs still need to be
resolved explicitly to subtract them. See [`../../GGSC_TODO.md`](../../GGSC_TODO.md).

## 2. `steamStorage` / inventory/investments scope

`steamClient.js` logs in via `steam-session`/`steam-user`/`globaloffensive` to read storage units and
currently has app-level Windows guards (and closing CS2 behavior). Decide whether these inherited
inventory/investments/marketplace features remain in scope; if yes, audit whether storage unit scan
can work on Linux (JS libs likely cross-platform, app guards/Steam task handling need checking) or
document as Windows-only/guarded. If not in scope, archive/remove the stack and its dependencies.

## 3. `hud: "game"` / patched POV DLL

Decided: keep out of production path; production uses official HLAE release. Patch/DLL/README kept as
an experimental artifact for later evaluation. Open only if/when someone revisits:
- Does the in-game HUD mode add enough value to justify maintaining a patched HLAE DLL across HLAE
  updates?
- If revived, document/build procedure and isolate it from the official HLAE update flow.

## 4. ReShade / bodycam / UE (nice-to-have)

Deferred. Evaluate after the clean app/replay/recording consolidation:
- ReShade: check `core/src/rec/reshade.rs` dependencies/assets, optional upstream release pin,
  Windows-only injection path, request/sidecar contract.
- Bodycam/UE: estimate port effort of `core/src/bodycam`, `scripts/bodycam*.cjs`, `ue/CS2Cine` and
  required assets/formats; likely larger and dependent on external Unreal workflow; keep archived
  until then.

## 5. Single central demoparser endpoint / `hud.cjs`

- TODO (tracked in `03-parser-and-replay.md`): the recording sidecar still invokes a Node helper
  (`crates/recording/scripts/hud.cjs`) using `@laihoe/demoparser2` for `hud:"match"`/`keys` frames.
  Decide later whether to precompute HUD/keys frames in Electron or port the helper to Rust using the
  demoparser Rust crate, so there is one parser implementation and one parsing endpoint.

## 6. Replay `awpy` replacement / data feed

Still need to choose the final approach and timing:
- Port needed demo parsing to demoparser Rust crate/source (one parser).
- Or feed a pre-parsed compact replay dataset from Electron/parser layer to the replay crate.
- Or keep `awpy` temporarily if replacements fail parity.
Run after bootstrap as a focused spike with real demo fixtures; keep `awpy` isolated and pinned until
then. Also decide whether `map-export`/clip-preview geometry/cache should fully merge into the replay
crate/tooling.

## 6. OBS Linux managed artifact

Target is central downloader-managed pinned OBS release for Windows + Linux/Ubuntu. Old docs note
OBS 33.0.3 Linux artifact was Ubuntu 26.04 `.deb` only (no official AppImage/tarball) and local
validation used apt OBS 32.1.0. Verify which pinned upstream release/packaging can be downloaded and
launched portably on target Ubuntu/Linux systems, or decide manager supports extracting `.deb`/using
system OBS fallback; keep external-process isolation and version warnings.

## 6b. Economy companion UI/UX rework (deferred)

Tracked as a TODO in [`../../GGSC_TODO.md`](../../GGSC_TODO.md): the current companion/popout shows
machine/agent-oriented debug data and needs a human-facing UI/UX pass after the live economy
protocol is finalized.


## 6c. Storage / persistence — deferred post-MVP

Deferred by **D-025/D-026**: move parsed demo facts from JSON artifacts to a single SQLite DB owned
by Electron main (`node:sqlite`), with cross-match Interesting Facts queries and a demo-delete gate.
Start only after the MVP and the canonical fact inventory exist. See
[`10-storage-persistence.md`](10-storage-persistence.md).

## 7. Archive policy

- Where to keep old docs/logs? Proposal: `archive/` in repo for useful markdown/logs/notes;
  old repos remain as separate archives; drop large promo videos/screenshots/site media.
- Confirm whether `FragLight/docs/screenshots`, `demo_lab/docs/screenshots`, `site/` media, `ue/` etc.
  can be dropped or need a small curated subset. (Current assumption: drop media; keep text notes.)

## 8. Naming details / license

- Decide new package/appId/productName/artifact prefix and userData directory name (`Gegenschlag` /
  `com.k0valik.gegenschlag` or similar).
- Rename local old `Gegenschlag` folder (e.g. `legacy/Gegenschlag-engine`) and optionally GitHub repo
  `k0vaclanker/Gegenschlag` to avoid product/engine name confusion.
- Choose explicit license for the new repository; retain all third-party notices. Note demo_lab's
  upstream fork has no LICENSE file; keep attribution note/provenance and avoid assuming rights over
  upstream code if distributing publicly.
- New app version starting point (e.g. `0.1.0` or `1.0.0`).
