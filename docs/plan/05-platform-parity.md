# 05 — Windows / Linux parity

## Target support matrix

| Area | Windows | Linux | Notes |
| --- | --- | --- | --- |
| Electron UI / renderer / IPC | Yes | Yes | Same app; remove platform assumptions where feasible |
| Demo discovery / parsing (`demoparser2`) | Yes | Yes | Upstream N-API package per platform; Linux package already exists |
| Stats / heatmaps / 2D replay / review / highlights UI | Yes | Yes | Pure JS/local files |
| Clip preview / highlight preview | Yes | Yes | JS preview + map/geometry path must work on Linux release |
| 3D replay viewer (`dust-replay`) | Yes | Yes | Already builds/tests on Linux (X11/Wayland, ALSA libs); packaged binary |
| Economy / GSI engine | Yes | Yes | Pure Rust; builds/tests both; Linux release binary |
| OBS capture | Yes | Yes | External OBS; central manager pins per-platform release; validate local X11/Windows |
| FFmpeg operations | Yes | Yes | Pinned FFmpeg-Builds win/linux downloaded by central manager |
| Geometry / line-of-sight (awpy-data) | Yes | Yes | Downloaded pinned asset, same data both |
| Vision/OCR (optional) | Yes | Yes | Models/MNN external; validation tooling separate |
| HLAE recording / highlight recording | Yes | **No** | Windows-only exception; Linux UI disables/gates with clear capability state |
| Recording HUD `game` (patched POV DLL) | Experimental | No | Not production path; archived artifact |
| Watch/Practice/Training/Scenario live in CS2 | Yes (Windows) | **No** | HLAE/CS2 Windows flow; keep Linux static lineup/quiz features |
| Steam Community match history/download | Yes | Yes | Electron hidden BrowserWindow; cross-platform |
| Steam GC recent matches (`gcWorker.js`) | Yes | No (currently) | Uses `koffi` + `steam_api64.dll`; required Windows feature, Linux feasibility tracked in `GGSC_TODO.md` |
| Steam storage/inventory (`steamClient.js`) | Guarded | Guarded | JS libs cross-platform but Windows-gated; investigate/decide |
| Updater | Windows-only currently | No | Prefer disable on both; central dependency manager is separate |
| Launchers | `.bat` currently | Need desktop/shell entry | Replace/add Linux launcher; keep dev scripts platform-neutral |

## Linux release requirements

- Build and publish a Linux package (AppImage is already configured in `demo_lab/package.json` and
  `scripts/dist.js`; final artifact format can be decided during packaging work).
- Include in Linux package: Electron app, `replay` Linux binary, `gegenschlag-engine` Linux binary,
  demoparser Linux N-API binary, resources, license notices. Do **not** include Windows recording
  sidecar/helper/pov.
- Runtime external manager handles Linux FFmpeg, geometry, OBS, optional OCR; HLAE entries are
  Windows-only and hidden on Linux.
- Highlight recording UI must show as unsupported/Windows-only on Linux; highlight viewing, replay,
  preview, analysis, export via FFmpeg must work.
- CI must run tests on `ubuntu-latest` and `windows-latest`; release workflow must build both
  artifacts (Linux AppImage + Windows NSIS installer).

## Audit list: current Windows-only paths to resolve

Based on `demo_lab/src/lib/capabilities.js` and related modules:

1. **`recording` / `hlae`** — accepted Windows-only exception. Keep capability gating; remove
   dependency on old sidecar asset download UI (central manager replaces it). Recording helper/Node
   only needed on Windows.
2. **`steamGc`** (`matches.js` GC mode + `gcWorker.js`, `koffi`, `steam_api64.dll`) — fetches recent
   official Valve matches via Steam Game Coordinator and downloads their demos. **Required feature;
   keep the Windows path and `koffi`.** Linux feasibility (Steam API shared library or JS/Rust GC
   route) is tracked in `GGSC_TODO.md`; until then it is capability-gated on Linux.
3. **`steamStorage`** (`steamClient.js` storage-unit/inventory scan) — JS `steam-user`/
   `globaloffensive` flow; currently blocked on Linux due to app-level guards/closeSteam. Investigate
   whether it can work on Linux; otherwise document/gate. Depends on whether inventory/investments
   features remain in scope.
4. **Updater** (`updater.js`) — Windows-only install-on-quit flow pointed at old release repo. Prefer
   disabling/removing for both platforms initially; replacing with manual release download or a
   simple cross-platform update path later. Central runtime dependency manager is not app self-update.
5. **Path discovery** (`steam.js`, `ffmpeg.js`, `replay3d.js`) — already has Linux branches/local
   validation; keep tests and verify new userData/dependency paths cross-platform.
6. **Launchers** (`Start DemoLab.bat`, `Start 3D Replay.bat`) — provide Linux `.desktop`/shell
   equivalents or document `pnpm start`; rename to Gegenschlag.
7. **Runtime data paths** — new Gegenschlag `app.getPath('userData')`; remove legacy `cs2-demolab` /
   `cs2-clipmaker` migration code and path assumptions.
8. **Steam API native bits** — `koffi` is only needed by GC worker; removing GC removes a native
   build/prebuilt dependency and simplifies Linux packaging.

## Highlight preview on Linux

- `src/lib/clipPreview*` (pure JS timeline/SVG blockout) must remain Linux-compatible and tested.
- If 3D preview later uses the unified `replay` crate/offscreen rendering, ensure it has a Linux
  binary/headless path; the standalone 3D viewer already supports Linux X11/Wayland.
- Do not make preview depend on Windows-only map extraction/cache generation; include or download
  needed geometry assets through the central manager or local CS2 path.
