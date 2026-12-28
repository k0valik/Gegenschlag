# 09 — Open questions / remaining decisions

These are tracked so bootstrap work can proceed without blocking on them. Update/remove as decisions
are made.

## 1. `steamGc` / `koffi` — Windows path required; Linux tracked

**Decision (previous):** Keep `steamGc` on the Windows path. It is the inherited `matches.js` GC
mode + `gcWorker.js` feature that loads CS2's `steam_api64.dll` via `koffi`, asks Valve's CS2 Game
Coordinator for recent official matches, and downloads their `.dem`/`.info` files. Keep `koffi`.
Linux feasibility for the same flow is tracked in [`../../GGSC_TODO.md`](../../GGSC_TODO.md).

**Re-evaluation (2026-12-28):** The owner is considering dropping the Steam DLL reuse / recent-GC
match download feature because reusing CS2's `steam_api64.dll` via FFI may not be worth the
security/maintenance risk. Decision is pending after UI/migration verification; if dropped, remove
`matches.js` GC mode + `gcWorker.js`, the `koffi` dependency, `capabilities.steamGc`, related UI
strings/tests, and do not invest in Linux GC feasibility work.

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

The Economy companion/popout currently surfaces protocol/debug/machine-readable data intended for
LLM/agent consumption rather than a human-facing product UI. Once the live economy engine protocol
and companion feature set are finalized, treat this as one substantial UI/UX rework: define the
human-facing information hierarchy and labels, replace raw agent-oriented dumps as the default view
(keep raw protocol/debug data behind an explicit diagnostic/export path), and review visual polish
in both the main Economy page and compact popout. Do not treat the present companion layout/content
as final. Track as a follow-up to the live-economy stabilization work.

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
