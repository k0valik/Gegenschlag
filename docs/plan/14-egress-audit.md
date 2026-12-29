# 14 — Network egress audit (current app/runtime)

Status: **audit / decision input** (2026-12-29, commit `6b6ccf8`, tree clean). Read-only audit; no
application code changed. Full repository scope: `src/`, `crates/`, `replay/`, `tools/`, `resources/`,
`docs/share/`, and build/maintenance `scripts/` (legacy checkouts under `legacy/` and `archive/`
intentionally not audited). Core local features are defined as demo analysis/review, local 2D/3D
replay, live economy/GSI, and local highlight generation.

## Implementation status (2026-12-29)

The privacy/egress hardening and defaults workstream has been implemented (audit below is kept as
the original baseline/evidence).

> **Post-audit update:** the static share page and app share-link constants now target
> `https://k0valik.github.io/Gegenschlag/`, link to `https://github.com/k0valik/Gegenschlag`, and
> bundle radar/OG assets locally under `docs/share/`. References below to `k0valik/demo_lab`
> describe the audited commit `6b6ccf8`.

- **No global offline mode** (explicitly skipped; per-feature opt-out/explicit actions used instead).
- **Auto-update defaults split:** `updates.autoCheck: true` keeps the startup/6-hour GitHub release
  check and the top-bar update pill/notification/dialog; `updates.autoDownload: false` keeps automatic
  installer download and silent install-on-quit off by default. Manual Download / Restart to update
  clicks remain required unless the user opts into automatic download+install. The updater now uses
  the manual-redirect fetch transport, validates the installer URL against the exact
  `https://github.com/k0valik/Gegenschlag/releases/download/<tag>/<asset>` prefix, validates the
  release page, allowlists per-hop GitHub/CDN redirects, and omits cookies.
- **`downloads.auto` defaults off:** the 20 s scheduler tick performs zero Steam Community hidden
  window / Valve GC / demo download traffic while off; enabling it explicitly still works and manual
  Check now/Download stay available. Demo downloads and redirects are restricted to HTTPS Valve
  replay hosts (`replay*.valve.net`).
- **Public Steam lookups retained:** official public profile/avatar and inventory lookups remain
  working without forcing Steam sign-in (profile/avatar and item image URLs are host-validated to
  official Steam CDNs; public image/market/profile fetches use `credentials: 'omit'`). Private/auth
  Storage/Community actions remain explicit only. Navigation guards restrict Steam sign-in/hidden
  scrape windows and HLTV windows to their allowed hosts.
- **Third-party skin/market providers trimmed:** `prices.csgotrader.app`, `api.skinport.com` and the
  unpinned ByMykel raw GitHub catalogue fetch are removed; price/rate/catalogue reads use only local
  cached files and degrade gracefully without network. Automatic background Steam Market sales
  scraping on Inventory open is disabled; explicit per-item Steam Market sales lookups remain.
- **No surprising automatic uploads:** `utility:save` / `utility:addImage` no longer upload screenshots
  to qu.ax in the background (explicit Share still backs up images/uploads the short code); opening
  Clips no longer runs `gallerySync`/uploads/shortens; the gallery dialog exposes explicit
  **Update page** / **Make short link** actions and explicit Publish/Sync still work. Catbox
  `userhash` is now encrypted via Electron `safeStorage` (stored as `userhashEnc`; legacy plaintext is
  read in memory and rewritten encrypted on next save). Renderer remote qu.ax image references were
  removed (local placeholder) and CSP now explicitly denies `connect-src`, `object-src`,
  `base-uri`, `form-action` and `frame-src`.
- **External-link validation:** update release page and Steam receipt links use parsed `new URL`
  origin/path checks; Steam Market/profile external links are constructed from exact origins.
- **CI/static + behavior guard:** `tests/egress-policy.test.js` asserts default settings, the source
  URL host allowlist, banned third-party hosts, allowlisted main-process network modules,
  offline renderer/CSP, no network on utility save / gallery page-open / cached inventory-investments
  paths, explicit upload/share still working, encrypted userhash, and avatar host validation.
- **Still open follow-ups:** old `k0vaclanker/*` runtime-manifest origins / OCR source metadata and
  PGP signature verification; optional UI to clear site-capture/HLTV partitions; HLTV/Steam
  session cookie retention controls; configure GitHub Pages for the new repo path.

## Executive summary

- **No telemetry, analytics, crash upload, or hidden data exfiltration was found.** `crashReporter`
  is explicitly disabled for uploads (`src/main.js:239`), no analytics SDKs are dependencies, no GSI
  token/OBS password/Steam password is sent anywhere except the user's local sidecar or Steam itself,
  and logs contain cookie names, not values. This is good.
- **There is substantial background egress enabled by default**, mostly inherited from the old
  `demo_lab` app: automatic GitHub self-update + installer download + install-on-quit, automatic
  Steam Community / Valve GC match checks and demo downloads every 30 minutes, automatic Steam
  profile/avatar lookups whenever player avatars are rendered, automatic inventory/investment price
  and market lookups on page open, and automatic qu.ax/catbox publishing/maintenance from the
  utility and highlights-gallery features.
- **Several uploads are surprising and not clearly user-initiated**: saving a lineup (or adding an
  image to one) uploads its screenshots to `qu.ax` in the background; opening the Clips page with a
  published gallery can upload changed theme/avatar/page data to `qu.ax`/`catbox.moe` and shorten
  links; the Inventory page immediately scrapes Steam Market sales for up to 40 items.
- **Credentials:** two independent Steam sign-in mechanisms exist. Steam Community uses persistent
  Chromium session cookies in partition `persist:steamcommunity`, re-saved with 60-day expiry;
  Steam storage uses `steam-session` + `steam-user` and saves an OS-encrypted refresh token in
  `steam-client.json`. Both talk only to Steam/Valve hosts, but cookie persistence and forced
  `steam.exe` termination are notable trust/privacy facts. Marketplace site-capture and HLTV have
  their own persistent partitions with no UI to clear them. Catbox `userhash` is stored plaintext in
  `gallery.json`.
- **Runtime-dependency downloads are well hardened and explicit**: exact pinned origin prefixes,
  HTTPS-only, manual per-hop redirect allowlist, size + SHA-256 verification, `credentials: 'omit'`,
  no startup/timer download. Upstream signature metadata is recorded but not cryptographically
  verified. Old `k0vaclanker/*` origins remain in the resolver allowlist but currently have no
  download targets.
- **App self-update is the opposite of that policy**: querying GitHub `releases/latest` on a timer,
  trusting the API-provided asset URL (no URL host allowlist on the download), relying on the API's
  `asset.digest`, and executing the installer automatically on app exit when `updates.auto` is on.
  This contradicts `AGENTS.md` (“No … upstream auto-updates”) and open decision D-023.
- **Static share page** (`docs/share/`) is browser-only, not desktop-app egress, but it loads data
  from catbox and media from qu.ax, loads radar images from the **old** `k0valik/demo_lab` GitHub
  repo over raw.githubusercontent.com, and links to the old repo. The desktop app also constructs
  share links against `https://k0valik.github.io/demo_lab/`.

## Default egress timeline (fresh install, Windows, `settings` defaults)

| When | What happens | Destination | Notes / gate |
| --- | --- | --- | --- |
| App boot | Local-only probes; `dependenciesManager.getState()` and a 1.5 s refresh with `includeHello:false` | none | Verified local-only probe (`src/lib/runtimeDependencyProbe.js:1-3`, `src/main.js:995,1001-1003`) |
| App boot, renderer first paint | `renderOverview()` / topbar / match lists call `avatar()` → batched `api.avatars(ids)` after rendering | `steamcommunity.com/profiles/<id>/` (and profile image URL, usually Steam CDN) | No setting/opt-out; 7-day TTL, 1-day failure retry (`src/renderer/app.js:173`, `src/renderer/overview.js:71-87`, `src/lib/avatars.js:102-145`) |
| ~15 s after ready | `Updater.check()` if Windows capability `updater` and `updates.auto` (default **true**) | `api.github.com/repos/k0valik/Gegenschlag/releases/latest` | Then auto-downloads installer if newer and installed; repeats every 6 h (`src/lib/downloadsService.js:68-82`, `src/lib/settings.js:34`, `src/lib/updater.js:72-133`) |
| ~20 s after ready, then every 30 min | `checkMatches(false)` if `downloads.auto` (default **true**) and a CS2 dir exists and no recording | `steamcommunity.com/my/gcpd/730/...` + `login.steampowered.com` (hidden BrowserWindow), and on Windows `gcWorker` → Steam/Valve GC | Even if never signed in to Steam Community, the hidden window still loads Steam pages; GC worker spawns while CS2 is closed and identifies as playing CS2. New matches are auto-downloaded from Valve replay URLs. Repeat interval fixed 30 min (`src/lib/downloadsService.js:38-90`, `src/lib/settings.js:26`, `src/lib/community.js:251-263,435-459`, `src/lib/matches.js:23-49`) |
| On app quit | If updater status `ready` and `updates.auto` still true, silently spawns the downloaded installer | local `.exe` (works from earlier GitHub download) | `src/main.js:1025-1036`, `src/lib/updater.js:194-200` |
| Page open: Inventory | `api.inventory()` → Steam inventory fetch; price list + FX rates; item pictures; background Steam Market sales fetch for up to 40 valuable items | `steamcommunity.com/inventory/...` (with Steam Community cookies), `prices.csgotrader.app` or `api.skinport.com`, `community.akamai.steamstatic.com`, `steamcommunity.com/market/listings/730/...` | No offline toggle; only runs when the user opens Inventory (`src/renderer/inventory.js:148-205`, `src/lib/inventory.js:479-562,579-691,734-740`) |
| Page open: Investments | `api.investments()` always fetches price list + FX rates; item icons | `prices.csgotrader.app` / `api.skinport.com`, item CDN icon URLs | Runs even with an empty investment list; no offline toggle (`src/renderer/investments.js:423-439,544-550`, `src/lib/investments.js:211-270`) |
| Page open: Clips (if a gallery exists and clips exist) | `loadGallery()` / `gallery:get`; if anything is “missing/changed”, `gallery:sync` runs in the background | `qu.ax` (assets/Discord copy), `catbox.moe` (gallery JSON), `is.gd`/`tinyurl.com` (fallback shorten) | `missing` is true for uploaded galleries too; sync is throttled to once/minute and only networks when unsynced data/assets exist. A changed theme/stats hash can trigger an upload on page open (`src/renderer/gallery.js:99-116,144-149`, `src/renderer/clips-ui.js:206`, `src/lib/clipsIpc.js:105-201`) |
| Page open: Economy | Spawns local sidecar; its GSI HTTP listener and OBS WebSocket are **loopback only**; managed OBS launched with isolated config and `--disable-updater` | `127.0.0.1` only | No app outbound HTTP (`src/lib/gegenschlagService.js:800-905`, `crates/engine/src/gsi/listener.rs:144-151,224-230`, `crates/engine/src/capture/config.rs:595-635`) |

## Host / destination matrix

| Destination | Port / scheme | Used by | Data sent | Notes |
| --- | --- | --- | --- | --- |
| `api.github.com` | HTTPS | `Updater.check` | GET `repos/k0valik/Gegenschlag/releases/latest`, `User-Agent: gegenschlag`, no auth | Background, default on (`src/lib/updater.js:14,72-133`) |
| `github.com` / GitHub release CDN (`objects.githubusercontent.com`, etc.) | HTTPS, redirects followed by Electron `net.fetch` | Updater installer download; runtime dependency downloads | GET installer or pinned archives; no cookies (updater uses default session; deps transport explicitly `credentials: 'omit'`) | Updater does **not** validate final URL host; deps do (`src/lib/updater.js:138-181`, `src/lib/runtimeDependencyDownload.js:95-130,648-708`) |
| `github.com` (pinned releases) | HTTPS | Runtime dependency manager (`hlae`, `ffmpeg`, `geometry`, `obs`) and upstream checksums (`ffmpeg`) | GET pinned URLs; manual redirects limited to GitHub hosts; `User-Agent` | Explicit `dependencies:update` only; size/SHA-256 verified (`src/lib/runtimeDependencyDownload.js:44-61,648-850`, manifest) |
| `nodejs.org/dist/...` | HTTPS | Build-time Node helper download (`scripts/node-vendor.js`) | GET `node.exe` + `SHASUMS256.txt` | Build-time only, not runtime (`scripts/node-vendor.js:1-12,145-170`, `scripts/recording-helper.js`) |
| `steamcommunity.com` | HTTPS | Steam Community match history scrape; market/history fetch; inventory; market listing pages; avatars | GET pages / `ses.fetch` with `credentials: 'include'` for market history; inventory uses `session.fromPartition('persist:steamcommunity').fetch`; avatars use default `net.fetch` (no Steam partition cookies) | Cookies/tokens go only to steamcommunity.com; avatar fetch has no login cookies (`src/lib/community.js:9-10,251-337`, `src/lib/inventory.js:479-500,646-669`, `src/lib/avatars.js:102-145`) |
| `login.steampowered.com` | HTTPS | Steam Community login/token refresh | Browser navigation with `redir=...`; session cookies | Triggered by explicit sign-in or silently during scrape/market history if cookies expired (`src/lib/community.js:257,302,366`, `src/lib/community.js:101-154`) |
| `store.steampowered.com` | HTTPS | Store purchase-history import; Steam store sign-in | Page load + same-origin POST `AjaxLoadMoreHistory` with `sessionid` and cursor; cookies | Explicit import/sign-in (`src/lib/community.js:22-23,216-231,358-431`) |
| `steamcommunity.com/market/listings/730/...` | HTTPS | Inventory sales history (background after inventory load), explicit `inventory:market`; external browser open | GET listing page; no auth from main `net.fetch`; external browser may carry browser session | `src/lib/inventory.js:646-669,579-658`; `src/lib/shellIpc.js:46-49` |
| `prices.csgotrader.app` | HTTPS | Inventory/investment price list (`steam` source) and currency rates | GET `/latest/steam.json`, `/latest/exchange_rates.json`; no auth | Page-open triggered; user can choose `skinport` (`src/lib/inventory.js:24-28,524-562`) |
| `api.skinport.com` | HTTPS | Inventory/investment price list when source `skinport` | GET `/v1/items?app_id=730&currency=USD&tradable=0`; no auth | Optional source; page-open triggered (`src/lib/inventory.js:26,524-545`) |
| `community.akamai.steamstatic.com` (and item `icon_url` hosts) | HTTPS | Inventory/investment item pictures | GET images; cached under userData | `icon` may be any `https://` URL from inventory data (`src/lib/inventory.js:23,734-740`) |
| `raw.githubusercontent.com/ByMykel/CSGO-API/main/...` | HTTPS | Item name catalogue (12 JSON files) | GET static JSON; no auth | Unpinned `main` branch, 7-day TTL; only when storage/catalogue needed (`src/lib/itemNames.js:4,108-131`) |
| `qu.ax` | HTTPS | Gallery uploads; utility screenshot background uploads; utility import/preview images | Multipart file uploads (clip web copies, thumbnails, avatars/theme art, gallery JSON? — JSON goes to catbox; utility screenshots), GET file downloads | Files kept permanently by qu.ax; no delete path for qu.ax (`src/lib/gallery.js:38,199-219,417-493,510-530,558-570`, `src/lib/utilityIpc.js:29-77,78-106`, `src/lib/trainingIpc.js` uses catbox only) |
| `catbox.moe` (`catbox.moe/user/api.php`, `files.catbox.moe`) | HTTPS | Gallery metadata JSON upload/delete; short-code JSON upload (lineups/scenarios); short-code downloads | Multipart file upload / URL-encoded delete with optional `userhash`; GET JSON on import | Explicit except gallery auto-sync; `userhash` stored plaintext in `gallery.json` (`src/lib/gallery.js:26,126-193,264-290,664-695`, `src/lib/utilityIpc.js:145-164`, `src/lib/trainingIpc.js:101-118`) |
| `is.gd`, `tinyurl.com` | HTTPS | Gallery link shortening (fallback when catbox upload/link unavailable) | GET `create.php?url=<full gallery link>` | The full link may contain deflated gallery data in the `#...` fragment, which becomes a query parameter to the shortener (`src/lib/gallery.js:49-52,249-263,685-694`, `src/lib/gallery.js:636-643`) |
| `hltv.org` (`www.hltv.org`) | HTTPS | Pro stats scrape (Compare page) | Browser navigation to players/teams stats pages; persistent partition `persist:hltv` | Explicit “Update from HLTV” only; 80 player pages + teams; no upload (`src/lib/hltv.js:12-13,81-179`, `src/renderer/review.js:1035-1065`) |
| `csfloat.com`, `skinport.com` (+ allowed Steam hosts) | HTTPS | Marketplace site capture window | Browser traffic to capture JSON trade history; persistent partitions `persist:site-csfloat` / `persist:site-skinport`; cookies can include marketplace/Steam logins | Explicit capture only; captures redacted local JSON; no app upload (`src/lib/siteCapture.js:5-9,227-394`) |
| Valve replay hosts (`replay*.valve.net` usually) | HTTP/HTTPS | Match demo download (auto or explicit) | GET demo files; follows up to 3 redirects to any host; no auth/cookies | URL comes from Steam Community link / GC protobuf; no host allowlist on URL or redirects (`src/lib/matches.js:254-321`) |
| Steam network / Game Coordinator (via installed Steam client) | Steam protocol (local IPC to Steam, then Valve CDN) | `gcWorker.js` (Windows) | Steam API `SteamAPI_InitFlat` with `SteamAppId=730`, `SteamGameId=730`; ClientHello with client version; `RecentUserGames` with account id; prints match list | Spawned by automatic match check; shows user as playing CS2; requires Steam running; `src/lib/matches.js:23-49`, `src/lib/gcWorker.js:1-110` |
| Steam network (via `steam-user` / `steam-session`) | Steam protocol | `storage:login`, `storage:read` (Windows only) | Login credentials/Steam Guard to Steam; refresh token logon; `gamesPlayed([730])`; GC casket requests; closes local `steam.exe` first | Explicit login/read; token encrypted with `safeStorage` (`src/lib/steamClient.js:19-37,152-155,158-224,227-295`) |
| `k0valik.github.io/demo_lab/...` | HTTPS | `gallery:open` external browser; static share page | Browser navigation to page; page itself fetches catbox/qu.ax/Steam CDN/raw.githubusercontent.com | External browser only; old repo path remains (`src/lib/gallery.js:43-44,55-56`, `src/lib/clipsIpc.js:243-246`, `docs/share/index.html:399-401,453,534,688,814-826`) |
| `help.steampowered.com/...` | HTTPS | `investments:storeReceipt` opens external browser | URL prefix-validated; no data beyond normal browser request | Explicit click (`src/lib/appIpc.js:205-208`, `src/renderer/investments.js:321`) |
| `github.com/k0valik/Gegenschlag` | HTTPS | `shell:github` fixed link; `update:page` opens release page (GitHub-origin prefix check) | Browser navigation | Explicit click (`src/lib/shellIpc.js:42-44`, `src/lib/appIpc.js:229-233`) |
| `steamcommunity.com/profiles/<id>` | HTTPS | `shell:steamProfile` external browser; share page link | Browser navigation; Steam profile link validated digits | Explicit click (`src/lib/shellIpc.js:51-54`, `src/renderer/overview.js:90-98`, `docs/share/index.html:826`) |
| `steam://url/CommunityFilePage/<id>` | Custom URI via `shell.openExternal` | Training workshop buttons | Fixed numeric workshop IDs in `DRILLS` | Launches Steam client; explicit click (`src/lib/trainingIpc.js:155`, `src/lib/drills.js:26,38`) |

## Full egress inventory

### A. Background / timer / startup egress

1. **App self-update (Windows only capability).**
   - Files: `src/lib/updater.js:14-15,72-133,138-200`; scheduler
     `src/lib/downloadsService.js:68-82`; wiring `src/main.js:899-906,996`;
     defaults `src/lib/settings.js:34`; quit install `src/main.js:1025-1036`; IPC
     `src/lib/appIpc.js:218-243`.
   - Destination: `https://api.github.com/repos/k0valik/Gegenschlag/releases/latest`, then the
     release asset matching `/^Gegenschlag-Setup-.+\.exe$/i` at `asset.browser_download_url`
     (normally `https://github.com/k0valik/Gegenschlag/releases/download/...`; redirects are
     followed by Electron `net.fetch` without host validation).
   - Trigger: 15 s after startup, every 6 h while running, manual Settings “Check now”.
     `updates.auto` defaults **true**; when a newer release exists and the app is installed, the
     installer is downloaded automatically. On `will-quit`, if the installer is `ready` and
     `updates.auto` is still true, it is spawned silently (`/S --updated`, optionally
     `--force-run`).
   - Verification: requires GitHub API `asset.digest` of form `sha256:<64 hex>`, enforces exact
     size + SHA-256 of the downloaded file (`src/lib/updater.js:87-100,138-191`). No URL host
     allowlist on `asset.browser_download_url`; trusts API response + digest. No code-signature
     verification.
   - Data: GET requests with `User-Agent: gegenschlag`; no cookies/token. OS/platform/version
     (through GitHub API user agent/IP) is visible to GitHub. Core local features do not need it;
     `docs/plan/01-decisions.md` D-023 prefers disabling self-update initially.

2. **Automatic match-list checks and demo downloads.**
   - Files: `src/lib/downloadsService.js:38-90`; `src/lib/community.js:173-263,435-459`;
     `src/lib/matches.js:23-49,96-225,254-321`; `src/lib/gcWorker.js:1-110`;
     `src/main.js:912-926,996`; defaults `src/lib/settings.js:26`.
   - Destinations: Steam Community (`steamcommunity.com/my/gcpd/730/?tab=...` and login redirects
     `login.steampowered.com/jwt/refresh`), Valve GC through installed Steam client (Windows,
     `steam_api64.dll` + `SteamAppId=730`), then replay URLs from the match data
     (`replay*.valve.net/730/...` usually) via node `http`/`https` with up to 3 arbitrary redirects.
   - Trigger: every 20 s tick checks whether `downloads.auto` and 30 min elapsed; first tick at
     ~20 s passes because `last = 0`, so a check runs shortly after startup. `checkMatches` calls
     `community.fetchAll()` (hidden BrowserWindow, loads Steam pages even when signed out; throws
     `SignedOut` after navigation) and on Windows, if CS2 is not running and no recording, spawns
     `gcWorker` (appears as playing CS2 via `SteamAppId=730`). New matches with `downloads.auto`
     true are enqueued and downloaded automatically to `<cs2>/game/csgo/replays` with `.info`.
   - Data: Steam Community session cookies in `persist:steamcommunity` sent to steamcommunity.com;
     Steam account id/client version to Steam GC; match replay GETs have no cookies; downloads
     write demo files into CS2's replay folder. Manual controls exist in Downloads tab; automatic
     check and auto-download share one `downloads.auto` setting (default true, UI toggle present in
     header when matches exist and in empty state at `src/renderer/downloads-ui.js:100,117,280`).
   - Core local features do not need automatic checks; the user can supply local demos. Manual
     Download is useful for official match replays.

3. **Avatar/profile picture lookups.**
   - Files: `src/lib/avatars.js:18-145`; wiring `src/main.js:860-865`;
     renderer `src/renderer/overview.js:71-87` (used by topbar, match/review/highlight pages).
   - Destination: `https://steamcommunity.com/profiles/<id>/` then XML fallback
     `...?xml=1`, then the extracted `https://...` image URL (normally Steam CDN, e.g.
     `avatars.fastly.steamstatic.com`).
   - Trigger: whenever renderer calls `avatar()` for a player (startup overview/topbar, match
     details, review, etc.) and the cache entry is missing/stale (7-day fresh TTL, 1-day failure
     retry); batched 2 at a time. No setting or opt-out.
   - Data: public profile GETs with no Steam partition cookies (main process `net.fetch` default
     session); player SteamID in URL; image bytes cached locally. The image URL is extracted from
     profile HTML and fetched without a host allowlist (`src/lib/avatars.js:102-121`).
   - Not needed for core analysis/replay/economy/highlights (cosmetic only).

4. **Gallery automatic sync on Clips page.**
   - Files: `src/lib/clipsIpc.js:105-128,197-201`; `src/lib/gallery.js:510-530,558-570,650-695`;
     `src/renderer/gallery.js:99-116,144-149`; `src/renderer/clips-ui.js:206`.
   - Destination: `qu.ax` (missing avatar/theme pictures, missing Discord copy), `catbox.moe`
     (gallery JSON short-link data), `is.gd`/`tinyurl.com` fallback.
   - Trigger: opening the Clips page when clips exist and a gallery has items; `gallery:get`
     computes `missing`, and if true `gallery:sync` runs in background (throttled once/minute).
     `missing` includes `!isTiny`, which is true for an uploaded gallery, so `gallerySync` is
     entered on page visits; it only performs network uploads if assets are missing, items lack
     `dc`/`ctx`, or the gallery data hash changed (e.g. stats/theme changed). Explicit publish
     (`gallery:publish`) always uploads the clip.
   - Data: video/thumbnail/avatar/theme pictures to qu.ax; gallery JSON (name, SteamID if shown,
     Steam avatar hash/file, theme, stats, clip titles/kills/round context) to catbox; full link
     to shortener if catbox fallback path is used. No upload consent prompt when this happens on
     page open for already-published items.

5. **Inventory page automatic lookups and background market sales scrape.**
   - Files: `src/renderer/inventory.js:148-169,178-205`; `src/lib/inventory.js:23-28,479-562,579-691,734-740`;
     `src/lib/appIpc.js:135-142`; wiring `src/main.js:866-873`.
   - Destinations: `steamcommunity.com/inventory/<steamid>/730/{2,16}` (with Steam Community
     cookies via `steamFetch`; context 16 is owner-only protected items), `prices.csgotrader.app` or
     `api.skinport.com`, `prices.csgotrader.app/latest/exchange_rates.json`,
     `community.akamai.steamstatic.com/economy/image/` or icon URLs, and
     `steamcommunity.com/market/listings/730/<name>` for up to `STEAM_ITEMS = 40` valuable items
     (`checkSales`, 3 s gap, pauses on 429). `inventory:market` also fetches a listing page.
   - Trigger: opening Inventory page (auto `loadInventory()` when no data/stale), refresh button,
     changing source/sticker settings, inventory image/sales update events. No offline mode.
   - Data: SteamID in URL; Steam Community cookies sent only to steamcommunity.com inventory;
     item names/market names in Steam Market URLs; no user data sent to price providers beyond
     IP/UA; images and price/sales data cached locally.
   - Not needed for core local features; prices/skins are an inherited feature (see D-022).

6. **Investments page automatic prices/rates/icons.**
   - Files: `src/renderer/investments.js:423-439,544-550`; `src/lib/investments.js:171-278`;
     `src/lib/appIpc.js:157-204`.
   - Destinations: same price sources + FX endpoint (`prices.csgotrader.app`,
     `api.skinport.com`), item icon URLs via inventory image queue (often Steam CDN), and
     `raw.githubusercontent.com/ByMykel/CSGO-API/main/...` when catalogue is needed
     (`src/lib/itemNames.js:4,108-131`).
   - Trigger: opening Investments page calls `api.investments()` even when empty (`get` → `prices`
     always fetches price list/rates; icons queued if present); changing inventory source; add/edit/
     search operations; store preview/add resolves catalogue icons. No offline toggle.
   - Data: GET price/rates/catalogue requests, item names in icon/price lookups; nothing user-
     specific sent to these hosts.

7. **Marketplace/history import (explicit but cookie-bearing).**
   - Files: `src/lib/community.js:263-431`; `src/lib/appIpc.js:163-204`;
     `src/renderer/investments.js` import actions; `src/lib/storeHistory.js`, `marketHistory.js`.
   - Destinations: `steamcommunity.com/market/myhistory/render/?...` via
     `session.fromPartition('persist:steamcommunity').fetch` with `credentials: 'include'` (sends
     Steam login cookies), plus `login.steampowered.com/jwt/refresh` if expired;
     `store.steampowered.com/account/history/?l=english` and same-origin POST
     `AjaxLoadMoreHistory` with `sessionid`/cursor (cookies).
   - Trigger: explicit user import buttons (`investments:importMarket`, `investments:storePreview`);
     also `community:signIn` / `community:signInStore` explicit login windows. Not automatic
     except the shared Steam Community match-history scrape in item 2.
   - Data: Steam login cookies/sessionid to Steam; purchase/market history parsed locally; nothing
     uploaded off Steam.

8. **Startup cookie persistence / logging (local-only).**
   - `watchCookies()` and `loginCookieSummary()` at `src/main.js:932-935` operate on local
     Chromium cookie store only; they do not perform network requests. `persistCookie` re-saves
     session cookies for `steamcommunity.com`/`steampowered.com` with 60-day expiry
     (`src/lib/community.js:42-91`). Logs cookie names/domains, never values.

9. **Runtime dependency status refresh (local-only, verified).**
   - `dependenciesManager.getState()` at startup (`src/main.js:995`) and 1.5 s refresh
     (`src/main.js:1001-1003`) use `includeHello:false`; `runtimeDependencyProbe.js` header states
     it never imports network APIs (`src/lib/runtimeDependencyProbe.js:1-3`); probes only read
     files/cached status/local `--version`/sidecar hello. `DependencyActions.load()` at boot
     (`src/renderer/app.js:171`) calls `dependencies:state` only. No automatic download.
   - Actual downloads only occur on explicit `dependencies:update` (see E).

### B. Explicit user-initiated egress

| Action | File / function / line | Destination | Data sent | Notes |
| --- | --- | --- | --- | --- |
| Check now / download matches | `src/lib/downloadsIpc.js:8-12`, `src/lib/downloadsService.js:38-65`, `src/lib/matches.js:254-321` | Steam Community/GC + Valve replay URL | Steam cookies (Community), account id (GC), GET demo | Manual check; `downloads.auto` controls whether new demos auto-enqueue on check |
| Sign in to Steam / Steam Store | `src/lib/downloadsIpc.js:13-17`, `src/lib/community.js:101-155` | `steamcommunity.com/login/...`, `store.steampowered.com/account/history/?l=english` (+ Steam login redirects) | User enters credentials only in Steam's page (app never sees password); cookies stored in partition | Login window has `setWindowOpenHandler` deny popups but no `will-navigate` allowlist; logs host+pathname |
| Sign out Steam Community | `src/lib/community.js:155-157`, `src/lib/downloadsIpc.js:18-22` | none | Clears `persist:steamcommunity` storage | Good cleanup path |
| Import Steam Market / CS2 Store history | `src/lib/appIpc.js:163-204`, `src/lib/community.js:263-431` | `steamcommunity.com/market/myhistory/render`, `store.steampowered.com/account/...` | Cookies + sessionid + cursor | Explicit; data starts/ends on Steam |
| Steam storage login / read | `src/lib/appIpc.js:144-155`, `src/lib/steamClient.js:158-295`, `src/lib/steamClient.js:19-37` | Steam login/CM/GC | Username/password/Guard to Steam; refresh token to Steam; gamesPlayed(730); casket requests | Windows only; closes `steam.exe` first; refresh token encrypted with `safeStorage` in `steam-client.json` (0600); no third party |
| Open Steam Market listing | `src/lib/shellIpc.js:46-49`, `src/renderer/inventory.js:1460` | `https://steamcommunity.com/market/listings/730/<encoded name>` | Browser navigation; name comes from item | Explicit click; host fixed |
| Open Steam profile | `src/lib/shellIpc.js:51-54`, `src/renderer/overview.js:90-98` | `https://steamcommunity.com/profiles/<steamid>` | Browser navigation | SteamID validated `/^7656\d{13}$/` |
| Open GitHub / release page | `src/lib/shellIpc.js:42-44`, `src/lib/appIpc.js:229-233` | `https://github.com/k0valik/Gegenschlag`; updater release page (prefix check `https://github.com/`) | Browser navigation | Explicit click; prefix check should be `new URL` origin check for hardening |
| Open Steam receipt help link | `src/lib/appIpc.js:205-208`, `src/renderer/investments.js:321` | `https://help.steampowered.com/...` | Browser navigation | Prefix check; URL comes from parsed Steam history; explicit click |
| Open highlights page | `src/lib/clipsIpc.js:243-246`, `src/lib/gallery.js:55-56` | `https://k0valik.github.io/demo_lab/` / `.../share/` or `is.gd`/`tinyurl.com` | Browser navigation | `isPageLink` validates allowed prefixes/shortener regex; page then loads catbox/qu.ax/Steam CDN (browser egress) |
| Publish clip to highlights page | `src/lib/clipsIpc.js:202-225`, `src/lib/gallery.js:417-493` | `qu.ax`, `catbox.moe`, `is.gd`/`tinyurl.com` | Full web clip, thumbnail, optional Discord copy, gallery JSON, optional catbox `userhash` | Explicit publish; qu.ax files permanent; catbox delete only if item `owned` + userhash |
| Remove clip from gallery | `src/lib/clipsIpc.js:227-230`, `src/lib/gallery.js:576-594` | `catbox.moe` (delete only for old catbox-owned files), `qu.ax` no delete | catbox `userhash` + file names | Old links persist; qu.ax cannot delete |
| Utility save / add image (implicit background backup) | `src/lib/utilityIpc.js:115-126`, `41-76`, `29-60`; renderer `src/renderer/utility-ui.js:1454,1487,1535` | `qu.ax/upload.php` | User lineup screenshots (CS2 F12 screenshots or pasted images) | **Automatic** on save/addImage for any existing unbacked images; no prompt; permanent public host; also `utility:code` calls `backupImages` |
| Utility share code / import code | `src/lib/utilityIpc.js:130-164`, `src/lib/utility.js:163-230`; renderer `src/renderer/review.js:1789,1824,1859` | `catbox.moe`, `files.catbox.moe`, `qu.ax` (imported pictures) | Lineup JSON (map/type/name/coords/notes/remote image ids) to catbox; GET short code JSON from catbox; GET images from qu.ax | Explicit share/import; long-code fallback is local only |
| Scenario share code / import code | `src/lib/trainingIpc.js:85-118`; renderer `src/renderer/scenarios.js:1639,1664` | `catbox.moe`, `files.catbox.moe` | Scenario JSON to catbox; GET short code JSON | Explicit share/import; fallback long code local |
| Update from HLTV | `src/lib/demoIpc.js:284`, `src/lib/hltv.js:81-179`; renderer `src/renderer/review.js:1035-1065` | `https://www.hltv.org` | Browser navigation + page scrapes (players table, up to 80 player pages, teams); persistent `persist:hltv` partition | Explicit click; strips Electron UA token; saves `hltv.json`; Cloudflare challenge window |
| Marketplace site capture | `src/lib/appIpc.js:210-214`, `src/lib/siteCapture.js:254-395`; renderer investments import menu | `csfloat.com` / `skinport.com` + allowed Steam hosts popups | Normal browser traffic; user may sign in; captures only JSON responses from site hosts with redaction; local `site-captures/*.json` | Explicit capture; navigation restricted to site + Steam hosts; no upload; partitions persist with no UI clear |
| Runtime dependency install/update | `src/lib/runtimeDependencyIpc.js:69-72`, `src/lib/runtimeDependencyManager.js:520-620`, `src/lib/runtimeDependencyDownload.js:648-850`; renderer `src/renderer/dependencies-preflight.js:452`, `src/renderer/dependencies.js:907-950` | Pinned GitHub release URLs (`advancedfx`, `FFmpeg-Builds`, `pnpxenopoulos/awpy-data`, `obsproject`) + FFmpeg `checksums.sha256` | GET pinned archives/checksum lists; `User-Agent`; no cookies (`credentials: 'omit'`); size/SHA-256 enforced before extract; redirect hosts allowlisted | Explicit install/update or geometry consent dialog; `signature` metadata is **not** cryptographically verified (`src/lib/runtimeDependencyDownload.js:795-810`) |
| Training workshop button | `src/lib/trainingIpc.js:155`, `src/renderer/training.js:383,536` | `steam://url/CommunityFilePage/<numeric id>` | Opens Steam client | Fixed workshop IDs in `src/lib/drills.js:26,38`; explicit click |

### C. Renderer / local UI egress notes

- Main window CSP (`src/renderer/index.html:6-7`) is
  `default-src 'self'; img-src 'self' file: data:; media-src file:; style-src 'self' 'unsafe-inline'; script-src 'self'`.
  It blocks renderer `fetch` to remote origins and blocks remote images. The economy popout CSP
  (`src/renderer/economy-popout.html:6-7`) is similarly offline (`default-src 'self'; img-src 'self' data:`).
- Two renderer code paths construct remote `https://qu.ax/x/...` image `src` values
  (`src/renderer/review.js:1890`, `src/renderer/utility-ui.js:75`). Under the current CSP they
  cannot load from the network (so no egress today), but if the CSP is relaxed they become direct
  third-party image loads; better to route through main or keep them local/served safely.
- No `fetch`/`XHR`/`WebSocket` calls exist in `src/renderer/**` (outside SVG namespace strings).
  Renderer is a thin IPC client; all egress goes through main handlers.

### D. IPC exposure (renderer can call these even if no visible button)

All handlers are exposed in `src/preload.js` via `contextBridge.exposeInMainWorld('api', ...)`.
Because the renderer is local content with a tight CSP and `contextIsolation: true`, this is lower
risk than remote content, but any renderer compromise/XSS could invoke network-capable handlers:

- `update:check`, `update:download`, `update:install`, `update:page` (`src/lib/appIpc.js:218-243`)
- `downloads:check`, `downloads:get`, `community:signIn`, `community:signInStore`
  (`src/lib/downloadsIpc.js:8-22`)
- `inventory:get`, `inventory:market`, `investments:get`, `investments:search`,
  `investments:importMarket`, `investments:storePreview`, `investments:storeReceipt`,
  `investments:captureSite`, `avatars:get` (`src/lib/appIpc.js:135-214`)
- `gallery:sync`, `gallery:publish`, `gallery:open` (`src/lib/clipsIpc.js:197-246`)
- `utility:save`, `utility:addImage`, `utility:code`, `utility:readCode`, `utility:import`
  (`src/lib/utilityIpc.js:115-203`)
- `scenario:code`, `scenario:readCode`, `training:workshop` (`src/lib/trainingIpc.js:85-155`)
- `hltv:refresh` (`src/lib/demoIpc.js:284`)
- `dependencies:update`, `dependencies:check` (`src/lib/runtimeDependencyIpc.js:69-72`)
- `storage:login`, `storage:read`, `storage:logout`, `storage:status` (`src/lib/appIpc.js:143-155`)
- `shell:github`, `shell:market`, `shell:steamProfile`, `shell:open` (`src/lib/shellIpc.js:41-54`);
  `shell:open` accepts an arbitrary file path and passes it to `shell.openPath` (no allowlist).

### E. Runtime dependency downloader details

- Manifest: `resources/runtime-dependencies/manifest.json`; resolver/origins:
  `src/lib/runtimeDependencyManifest.js:25-66,141-190,253-276`.
- Runtime download targets currently: `hlae` (win32-x64, advancedfx v2.193.2 zip, size/SHA-256,
  `.asc` signature metadata), `ffmpeg` (win32-x64 zip / linux-x64 tar.xz from FFmpeg-Builds
  autobuild, size/SHA-256 + upstream `checksums.sha256`), `geometry` (both platforms, awpy-data
  release 2000955 zip), `obs` (win32 zip / linux deb, obs-studio 33.0.3).
- `bundled` entries (`demoparser2`, `fraglight-engine`, `replay3d`, `gegenschlag-engine`,
  `recording-helper`) are local/package-verified; `external` entries (`ocr-small`, `ocr-medium`,
  `ocr-mnn`, `cs2`) are local-probed only — not downloaded by the app.
- Downloader accepts only exact `https://<origin.downloadPrefix><pin.tag>/...` URLs, rejects
  `releases/latest`, validates path traversal/credentials/query safety, follows redirects manually
  up to 5 hops restricted to `github.com`/`objects.githubusercontent.com`/
  `release-assets.githubusercontent.com`/`github-releases.githubusercontent.com` (or `nodejs.org`
  for node) (`src/lib/runtimeDependencyDownload.js:44-61,95-130,648-708`).
- Transport: `src/lib/electronFetchTransport.js:139-214` uses Electron `net.request` with
  `redirect: 'manual'`, `credentials: 'omit'`, `useSessionCookies: false`; no cookies/auth headers.
  `User-Agent` only.
- Verification: streamed `.part`, exact expected size + SHA-256 before extraction; upstream
  checksum list fetched and must match manifest hash before asset fetch for FFmpeg/Node; safe zip/
  tar/deb extractors with traversal/symlink/ratio limits; atomic managed install with rollback
  (`src/lib/runtimeDependencyDownload.js:714-850`).
- Gaps: PGP/minisign signature metadata is metadata-only and never fetched or verified
  (`src/lib/runtimeDependencyDownload.js:795-810`; documented in `docs/plan/04`). Old
  `k0vaclanker/FragLight`, `k0vaclanker/Gegenschlag`, `k0vaclanker/ocr-rs` origins remain in
  `ORIGINS` (`src/lib/runtimeDependencyManifest.js:37-45,62-65`) though no current download target
  uses them. `ocr-small`/`ocr-medium` `source` URLs also point to `k0vaclanker/ocr-rs`.

### F. Local-only / non-egress verification

- **Electron shell/services:** no `fetch`/HTTP client in local analysis, parser, replay, highlights,
  clip preview, recording execution, training GSI, or economy engine paths. `crashReporter.start({
  uploadToServer: false })` (`src/main.js:239`). No analytics/telemetry libraries in `package.json`.
  No `Authorization` headers in shipped code (only build/CI `scripts/check-upstream-dependencies.js`
  sends `GITHUB_TOKEN` to exact `api.github.com`; tests verify origin check).
- **GSI/HTTP listeners:** training GSI server binds `127.0.0.1:<port>` (`src/lib/training.js:96,116,143`);
  engine GSI listener rejects non-loopback bind (`crates/engine/src/gsi/listener.rs:144-151,224-230`);
  OBS WebSocket client connects to `127.0.0.1:<port>` (`crates/engine/src/capture/ws.rs:456`).
- **OBS managed launch:** isolated config under user data; args include `--portable --multi
  --minimize-to-tray --disable-missing-files-check --disable-updater --websocket_port <port>
  --websocket_ipv4_only` (`crates/engine/src/capture/config.rs:595-635`). External OBS process still
  has its own capabilities, but the app disables its updater and does not configure browser/network
  sources.
- **Rust crates:** workspace deps include `hyper` with server feature only (no HTTP client),
  `tokio` net for loopback listeners; no `reqwest`/`ureq`/client crate in `Cargo.lock`. Recording
  sidecar has a test asserting no download/network code/deps in record path
  (`crates/recording/src/main.rs:646-770`); `replay` uses `awpy` parser (no HTTP deps) and
  `replay/src/smoke/network.rs` is smoke-projectile voxel code, not networking.
- **Map export/radars/themes:** local VPK/CS2 file reads only; `tools/map-export` has no HTTP
  dependency; `scripts/extract-radars.js` runs a user-supplied Source2Viewer CLI locally.
- **Local app listeners / helper sockets:** HLAE console session `net.connect(port, '127.0.0.1')`
  (`src/lib/hlaeSession.js:89`) is loopback; `shell:reveal`/`openPath` local; dialog pickers local.
- **Build/test scripts:** `scripts/screenshots*.js` set `downloads: { auto: false }` and
  `updates: { auto: false }` in fake user data (`scripts/screenshots.js:1124-1133`,
  `scripts/screenshots-recording.js:250-252`, etc.); `smoke-gegenschlag.js`/`perf-bench.js` use
  loopback/CDP only. `scripts/node-vendor.js` + `scripts/pinned-download.js` download `node.exe`
  from `nodejs.org/dist/v26.15.1/` at build time only, verifying size/SHA-256 and upstream
  `SHASUMS256.txt`; `scripts/check-upstream-dependencies.js` queries GitHub/npm/nodejs for
  maintainer watch (auth token only to `api.github.com`); `scripts/release.js` pushes a git tag.
- **Steam/native deps:** `steam-user`, `globaloffensive`, `steam-session`, `koffi` are used only by
  the explicit Steam storage/GC features and talk only to Steam/Valve; no third-party endpoints.
- **Loopback/local network is not egress** but is visible to local processes; GSI/OBS password
  hardening is already documented (owner-only files, redacted logs, tokens not returned to
  renderer — `src/lib/gegenschlagService.js:1-70`, `src/lib/gegenschlagCapture.js:242-270`).

### G. Static web page (`docs/share/`) — browser-only, not desktop app

- `docs/share/index.html:453` fetches `${FILES}${id}.json` from `https://files.catbox.moe/`
  (or validated localhost override) with `credentials: 'omit'`, `referrerPolicy: 'no-referrer'`.
- Media/videos from `https://qu.ax/x/...` / `https://qu.ax/dc/...` and `https://files.catbox.moe/...`,
  validated by `docs/share/urls.js` (exact origins/paths/file shapes).
- Avatar fallback `https://avatars.fastly.steamstatic.com/<hash>_full.jpg`
  (`docs/share/index.html:534`); Steam profile link `https://steamcommunity.com/profiles/<steamid>`
  (`:826`).
- **Old-repo dependency:** radar thumbnails load from
  `https://raw.githubusercontent.com/k0valik/demo_lab/main/src/renderer/radar/`
  (`docs/share/index.html:401,688`), and the footer link is `https://github.com/k0valik/demo_lab`
  (`:399,857,980`); `og:image` points at `https://k0valik.github.io/demo_lab/share/og.jpg`.
  `docs/index.html` redirects to `share/` keeping the hash.
- The desktop app also uses `PAGE_URL`/`SHORT_URL` on `k0valik.github.io/demo_lab/`
  (`src/lib/gallery.js:43-44`). These are user-visible browser egress only (opened by explicit
  “Open in browser”), no app upload; keep them in mind when renaming/retiring the old repo.

### H. Secrets / credentials handling summary

| Secret/credential | Where stored | Where sent | Protection / notes |
| --- | --- | --- | --- |
| Steam Community session cookies (`steamLoginSecure`, `steamRefresh_steam`, `sessionid`, `steamCountry`) | Chromium partition `persist:steamcommunity` (`userData/Partitions/...`); session cookies re-saved with 60-day expiry (`src/lib/community.js:42-57`) | `steamcommunity.com` (market history `ses.fetch` with `credentials: include`; inventory `steamFetch`; hidden pages); `store.steampowered.com` same-origin requests in window; `login.steampowered.com` refresh | Never logged by value (cookie names/domains only); partition cleared by Sign out (`clearStorageData`). Not OS-keychain encrypted by app; persists in Chromium storage until sign-out/manual clear. |
| Steam account password / Steam Guard | Never persisted; entered in Steam's own sign-in window (Community) or passed to `steam-session` in main (Storage) | Steam only | `signIn` comment explicitly states app never sees password; `SteamClient` sends to Steam and does not log it; errors mapped to fixed messages. |
| Steam Storage refresh token | `<userData>/steam-client.json` (`0600`), `refreshToken` encrypted via Electron `safeStorage` (`src/lib/steamClient.js:152-155`, `src/main.js:877-882`) | Steam on `logOn` / renewal (`steam-user`) | `safeStorage` must be available or login fails; logout deletes file; token renewal re-encrypts. |
| Catbox `userhash` | `<userData>/gallery.json` plaintext `userhash` (`src/lib/gallery.js:17,400-409`) | Sent as multipart field / delete form field to `catbox.moe` only | Not returned to renderer (`galleryState` returns `hasUserhash` only); not logged. Could be moved to `safeStorage`. |
| OBS WebSocket password | `<userData>/gegenschlag/...` `capture.json` / isolated OBS `config.json`, hardened `0600` on Unix | Sent only to loopback OBS WebSocket during capture auth | Generated/stored by sidecar; never returned/logged; redacted in status (`src/lib/gegenschlagCapture.js:261-270`). |
| GSI auth token (training/engine) | Local config/`settings.json` (`training.gsiToken`) and engine data dir `gsi.json` (0600 docs) | Only local GSI listener auth; no outbound | Engine/service redacts token-shaped fields before renderer/logs (`src/lib/gegenschlagService.js:52-70`, `gegenschlagEconomy.js:44,288`). |
| Site capture cookies (csfloat/skinport/Steam popups) | Persistent partitions `persist:site-csfloat`, `persist:site-skinport` | Only to those site hosts / allowed Steam hosts | `signOutSite()` exists (`src/lib/siteCapture.js:398-402`) but is **not exposed via IPC/UI**; no automatic expiry from app; captures themselves redact sensitive fields and stay local. |
| HLTV partition cookies / Cloudflare clearance | `persist:hltv` | `www.hltv.org` only | No UI clear/sign-out; app-local only. |
| Clerk/other secrets | none found | — | No analytics keys, no API tokens in shipped code. |

## Notable risks and gaps

1. **Default background egress contradicts the “local-only / no upstream auto-updates” trust rule.**
   `updates.auto: true` drives GitHub API polling, background installer download, and silent install
   on quit; `downloads.auto: true` drives automatic Steam Community/Valve GC checks and demo
   downloads. A fresh install talks to GitHub API ~15 s after launch and to Steam/Valve ~20 s after
   launch without the user doing anything.
2. **Self-updater trusts GitHub API-supplied asset URL and has no redirect/host allowlist.**
   `asset.browser_download_url` is fetched with Electron `net.fetch` (auto redirects); only the
   API-provided digest is checked. Unlike runtime dependencies, there is no URL prefix validation or
   manual redirect allowlist, and it executes a downloaded `.exe` on quit. Windows-only trust chain
   relies on GitHub API + TLS + digest; no code signing check in app.
3. **Automatic uploads from local actions.**
   - `utility:save` and `utility:addImage` trigger `backgroundBackup` uploading all unbacked local
     lineup screenshots to `qu.ax` without a dialog or opt-out (`src/lib/utilityIpc.js:75-76,115-126`).
     qu.ax keeps files permanently (no delete API path in app). This is the most surprising upload.
   - Opening Clips with a published gallery can trigger background uploads of changed assets/page
     data/Discord copies (`src/renderer/gallery.js:99-116`, `src/lib/clipsIpc.js:180-195`); it is
     tied to previously published content, so less surprising, but still no confirmation.
   - Renderer displays remote qu.ax images in code (`review.js:1890`, `utility-ui.js:75`), currently
     blocked by CSP (no egress today), a latent risk if CSP is relaxed.
4. **Shortener privacy leak on catbox failure.** When `syncShort` cannot upload the gallery JSON to
   catbox, it sends the full `https://k0valik.github.io/demo_lab/share/#<deflated gallery data>`
   link as `url=` query parameter to `is.gd`/`tinyurl.com` (`src/lib/gallery.js:249-263,685-694`).
   The gallery data (stats, clip metadata, SteamID/avatar reference if enabled) is visible to the
   shortener.
5. **Unconsented/automatic Steam scraping & GC presence.**
   - Automatic match check opens a hidden BrowserWindow to Steam Community even when signed out and
     loads Steam login/refresh pages (`src/lib/community.js:251-263,435-459`).
   - On Windows, the GC worker sets `SteamAppId=730`/`SteamGameId=730`, temporarily appears to
     Steam friends as playing CS2, and requires closing CS2; triggered automatically every 30 min
     when `downloads.auto` is on.
   - Steam Storage forcibly terminates `steam.exe` (`taskkill /F /IM steam.exe`,
     `src/lib/steamClient.js:19-37`) before logging in as CS2 via `steam-user`.
6. **Cookie persistence / sensitive local storage.** Steam Community session cookies are
   re-saved for 60 days in a Chromium partition; marketplace site-capture/HLTV partitions persist
   with no UI clear; `site-captures/*.json` and `gallery.json`/`inventory/*`/`hltv.json` can hold
   personal trade history/Steam IDs in plain local files (redacted site capture but still local
   data). No user-facing “clear cookies/caches” control beyond Steam Community sign-out.
7. **HTTP/host validation gaps.**
   - `matches.js` downloader follows redirects (up to 3) to arbitrary hosts and permits `http://`
     URLs; initial URL comes from parsed Steam/GC data without host allowlist
     (`src/lib/matches.js:254-321`).
   - `avatars.js` fetches an image URL extracted by regex from profile HTML without restricting to
     Steam CDN hosts (`src/lib/avatars.js:102-121`).
   - `inventory.js` fetches `icon_url` values that may be arbitrary `https://` URLs from inventory
     data (`src/lib/inventory.js:734-740`).
   - `itemNames.js` follows `raw.githubusercontent.com/.../ByMykel/CSGO-API/main/...` (unpinned
     branch) — supply-chain freshness risk; should pin commit/tag or bundle catalogue.
   - `shell.openPath` accepts arbitrary renderer-supplied path; `update:page`/`storeReceipt` use
     `startsWith` rather than parsed URL origin (prefix includes trailing slash so lookalike host
     is blocked, but origin parsing is stricter/clearer).
   - `community.js` sign-in and HLTV windows do not restrict `will-navigate` to Steam/HLTV hosts
     (they rely on user not navigating arbitrary links; login partition holds Steam cookies).
8. **Page-open auto fetches without offline mode.** Inventory/Investments/avatars/background
   auto checks have no global offline switch; users with metered/private networks cannot prevent
   all egress except by blocking network or manually editing settings.json (no UI toggle for
   avatars, inventory/investments price fetches, gallery auto-sync, utility backup, HLTV/capture
   clearing).
9. **Signature verification gap in runtime dependencies.** HLAE `.asc` PGP signature is only
   recorded, never fetched/verified; manifest SHA-256 is the trust anchor. Acceptable if documented,
   but worth stating in trust notes; old `k0vaclanker/*` origins should be removed to reduce
   future-misconfiguration risk.
10. **Renderer remote-image references currently blocked by CSP** — functional bug/symptom of
    inherited remote-host coupling; keep CSP strict or route through controlled main IPC.
11. **Static share page has stale old-repo dependencies** (`raw.githubusercontent.com/k0valik/demo_lab/
    main/src/renderer/radar/`, old GitHub links/og image), and app share URLs still point to
    `k0valik.github.io/demo_lab/`; this leaks nothing new but affects trust/documentation and may
    break when old repo/Pages is retired.

## Recommendations

### 1. Introduce an explicit offline/local-only mode + central network policy
- Add a main-process network policy module (single seam for all egress) with settings such as:
  - `network.mode: 'offline' | 'local' | 'online'` (or `network.offline: boolean`),
  - per-feature background opt-ins (updates/auto, downloads/auto, avatars/auto, gallery/autoSync,
    utility/autoBackup, prices/auto).
- Enforce policy at the Electron boundaries: wrap/replace direct `net.fetch`, `net.request`,
  `session.fetch`, `shell.openExternal`, and remote `BrowserWindow.loadURL` calls, and short-circuit
  timers when offline/local. `offline` should block all non-loopback egress while keeping local
  demos/analysis/replay/GSI/highlights fully functional (only explicit local runtime-dependency
  install maybe prompted and allowed via user action, or deferred).
- Default recommendation for this friend-group app: **background egress off by default** (`updates.auto:
  false`, `downloads.auto: false`, `avatars.auto: false`, `gallery.autoSync: false`,
  `utility.autoBackup: false`, prices fetch on explicit action), with explicit prompts/buttons for
  online features. At minimum, add an “Offline / local-only” switch in Settings that also disables
  all timers/scrapes and shows what is blocked.
- Consider first-run consent/trust screen listing online features by destination, because inherited
  features currently default-on (Steam match history, HLTV, inventory/market prices, highlights
  hosting, marketplace capture).

### 2. Remove/disable or explicitly gate legacy non-core egress
Core local set (demo analysis/review, local replay, GSI/economy, highlights) needs **none** of
the following network features; they can be disabled/removed or kept behind explicit opt-in:
- **App self-updater**: disable self-update for now per D-023, or replace with manual “Check for
  updates / open release page” only. Do not auto-download/auto-install-on-quit without explicit
  consent. If kept, validate `asset.browser_download_url` against
  `https://github.com/k0valik/Gegenschlag/releases/download/<tag>/` and use the allowlisted
  downloader transport; never trust arbitrary redirect hosts.
- **Steam Community/GC downloads**: keep explicit “Check now/Download” as an online feature, but
  default automatic checking off; skip hidden-browser navigation when no signed-in cookie exists;
  do not spawn GC worker silently (it appears as CS2 to Steam); show separate checkbox for
  auto-check vs auto-download.
- **Inventory/Investments/skin prices**: inherited optional feature (D-022). Require explicit
  refresh/consent for price provider requests (`prices.csgotrader.app`, `api.skinport.com`) and
  catalogue (`ByMykel/CSGO-API`, pin commit or bundle); don't scrape Steam Market sales in the
  background on page open (make explicit button or opt-in), and add cached/offline display.
- **Avatars**: cosmetic; make opt-in/off (default cached-only) or at least add `avatars.auto`
  setting and restrict extracted image URL to allowed Steam CDN hosts.
- **Gallery/share hosting, utility screenshot backup, scenario/utility short codes, site capture,
  HLTV**: keep as explicit opt-in online features with clear destination + data disclosure before
  first use; ensure users can see/delete/clear what was uploaded/partitioned. Consider dropping
  qu.ax/catbox integration or replacing with local export (ZIP/HTML bundle) if minimality/trust is
  prioritized over share links.
- **Steam Storage login**: keep explicit only; consider not auto-renewing refresh token, document
  `taskkill steam.exe` behavior and Steam “playing CS2” indicator before login; keep `safeStorage`
  encryption; consider storing token under stronger OS keychain path where available.

### 3. Fix specific privacy/security gaps
- **Utility auto-backup**: remove `backgroundBackup()` from `utility:save`/`utility:addImage`; make
  image backup an explicit button when sharing, and warn that qu.ax files are permanent public and
  cannot be deleted by the app. If keeping qu.ax, disclose in UI and possibly add local-only export.
- **Gallery auto-sync**: require explicit “Update page/Upload changes” for asset/data re-uploads;
  do not run network uploads merely from opening Clips. Fix `missing` semantics so `!isTiny`
  doesn't cause sync entry when nothing changed.
- **Shortener fallback**: never send gallery payload fragments in shortener URLs. Either shorten
  only the catbox URL when uploaded, or require explicit user action with clear warning; consider
  dropping third-party shorteners (github.io link already sufficient).
- **Steam cookie hygiene**: consider session-only cookies (or shorter expiry) with explicit
  “remember sign-in” checkbox; add UI to clear site-capture/HLTV/Steam partitions and network
  caches; document cookie storage and `gallery.json` userhash plaintext (move userhash to
  `safeStorage`).
- **HTTP hardening**:
  - `matches.js`: restrict downloaded demo URLs and redirects to HTTPS + Valve replay host
    allowlist (e.g. exact `replay*.valve.net` pattern / explicit Valve CDN hosts), reject private/
    loopback addresses and non-HTTPS; cap redirects and validate each hop.
  - `avatars.js`/`inventory.js`: allowlist image hosts (`*.steamstatic.com`, `community.akamai.steamstatic.com`,
    `avatars.fastly.steamstatic.com`, etc.) instead of following arbitrary extracted URLs.
  - `itemNames.js`: pin ByMykel catalogue by commit/release tag or bundle a snapshot.
  - `shell:open`: restrict to paths under known user/output/replay folders or avoid exposing
    arbitrary `openPath`; parse URL origins with `new URL` exact-origin checks for
    `update:page`/`storeReceipt`; validate `training:workshop` id to known numeric keys.
  - `community.js`/`hltv.js` windows: attach `will-navigate`/`will-redirect` guards similar to
    `siteCapture.js` (Steam domains for Community, hltv.org for HLTV), deny non-allowed popups.
  - Renderer: keep CSP strict; add explicit `connect-src 'none'` and `object-src 'none'` where
    applicable; fix remote qu.ax image references (`review.js`, `utility-ui.js`) so they don't
    silently depend on CSP blocking them.
- **Updater**: move to allowlisted transport (`createElectronFetch` style manual redirects),
  validate asset URL prefix and repo/tag, require exact size + SHA-256, and do not install on quit
  without explicit user action. Consider no updater by default (D-023).
- **Runtime dependency manifest**: remove unused `k0vaclanker` origins and stale source URLs
  (update OCR source/docs to new org), align docs with Hugging Face/ocr-rs state; keep signature
  metadata clearly labeled metadata-only in UI/trust note (or add optional verification tool later).

### 4. Add egress regression tests / CI guard
- Add a repository-wide static egress audit test over shipped `src/**` (and Rust crates) that:
  - inventories every `fetch`, `net.request`, `session.fetch`, `http(s).request/get`, `shell.openExternal`,
    `loadURL`, `new BrowserWindow`, and raw `http(s)://` URL; asserts each is in an explicit allowlist
    with expected host and purpose (or fails CI on new unallowlisted egress).
  - asserts default settings keep background egress off (if policy adopted).
  - asserts renderer CSP blocks connect/media/remote images and that renderer has no network APIs.
  - asserts IPC network handlers are explicitly classified and require consent flags where
    applicable.
- Add behavior-level tests for `downloadsService` (no `checkMatches` when auto off; no hidden
  window when signed out), `utilityIpc` (save/addImage makes no network call), `gallery` (no sync
  network on load when unchanged), `updater` (host allowlist/refusal when auto off), and runtime
  dependency allowlist/redirect tests (existing tests already cover much of this).
- Add an Electron smoke test or dev aid that blocks network interfaces / injects failing fetch and
  verifies core local flows (demo analysis/review, replay, economy, highlights) still work.
- Existing guards (`tests/demo-service.test.js`, `tests/clip-preview-map.test.js`,
  `tests/runtime-dependency-probe.test.js`, `tests/runtime-dependency-manager.test.js`,
  `tests/geometry.test.js`, `tests/check-clip-preview-map-source.test.js`) are good module-level
  patterns; extend to a central egress policy test.

### 5. Documentation / trust note
- Add a user-facing trust/privacy note (in-app Settings/About plus README/docs) with a plain
  table of online features, destinations, what is uploaded, defaults, and how to turn each off;
  explicitly state: no telemetry/analytics/crash upload; local analysis/replay/economy/highlights
  work offline; runtime dependencies download only on explicit action and verify pinned hashes;
  auto-update/auto-download defaults and how to disable; Steam cookie/token storage locations and
  how to clear them; gallery/short-code/utility uploads are public/permanent.
- Update planning docs: D-023 updater disposition, `docs/plan/04` with egress/consent policy,
  replace stale `k0valik/demo_lab` share URLs / radar references (or document intentional legacy
  Pages hosting), and update `GGSC_TODO.md` with selected removal/opt-in tasks (remember to keep
  TODOs in `GGSC_TODO.md`, not AGENTS.md).

## Quick answers to “is this still here?” checks

- **HLTV demo downloads / stats**: stats scraper exists and is explicit (“Update from HLTV”, Compare
  page; `src/lib/hltv.js`, `src/lib/demoIpc.js:284`); **no HLTV demo downloading** in current code
  (only stats pages; demo source scope in docs is separate).
- **Skin prices / item catalogue**: yes, inherited Inventory/Investments features: Steam/Skinport
  price APIs (`prices.csgotrader.app`, `api.skinport.com`), Steam Market sales/market pages, Steam
  inventory + Storage GC, ByMykel CSGO-API catalogue (`raw.githubusercontent.com`, unpinned main).
- **Uploads**: yes for highlights gallery (`qu.ax`/`catbox.moe`), utility screenshot backup
  (`qu.ax`, automatic on save), lineup/scenario short codes (`catbox.moe`), site capture (local
  only, no upload), HLTV (no upload), training/utility (local only except short-code share).
- **Steam/community features**: yes: Steam Community login/session cookies, match-history scrape
  and collection/import, GC recent-match worker, Steam Storage login/read, inventory, profile
  avatars, Steam profile/market external links.
- **Auto-updater**: yes (Windows capability): GitHub releases latest API, installer matching
  `Gegenschlag-Setup-*.exe`, API SHA-256 digest, auto-download + auto-install on quit when
  `updates.auto` (default true). Cannot contact anything outside the GitHub API response URL (no
  fixed repo host validation beyond API), redirects followed by `net.fetch`.
- **Runtime dependency downloads**: yes, explicit only, pinned manifest origins, checksum + size
  verified, redirect allowlist, no cookies; origins include GitHub releases and nodejs.org (Node
  only at build time). No hidden runtime dependency probes/fetches at startup.
- **Telemetry/analytics/hidden upload**: none found; `crashReporter` disabled upload; logs local
  and never include cookie values/tokens; GSI/OBS/Steam passwords handled locally/redacted.

## Evidence appendix: existing local-only tests / guards

- `tests/clip-preview-map.test.js:804-841` forbids network/child_process APIs in map/preview paths.
- `tests/demo-service.test.js:378-396` asserts analysis does not trigger `net.fetch` and source
  contains no `ensureGeometry|net.fetch`.
- `tests/runtime-dependency-probe.test.js:171,236` and
  `tests/runtime-dependency-manager.test.js:137` assert no network imports/fetch in probes/manager;
  `tests/runtime-dependency-download.test.js` covers origin/redirect/checksum/phone-home failures.
- `tests/geometry.test.js:54`, `tests/check-clip-preview-map-source.test.js:218`,
  `tests/upstream-dependencies.test.js:59` guard local-only / token-origin behavior.
- No single repo-wide egress guard exists yet; adding one is recommended above.
