# Gegenschlag security posture (reference)

## Threat model (accepted)

- Friend-group app; users trust owner `k0valik`, the `k0valik/Gegenschlag` repo and tag-driven
  releases. No paid Authenticode signing; SmartScreen unknown-publisher warning expected. Self-signed
  certs do not help. Trust anchors: source/repo, release checksums, SLSA provenance attestation,
  pinned builds, explicit consent.
- Realistic exposures: compromised GitHub account/release pipeline, and an unreviewed upstream
  release of a pinned runtime dependency (HLAE, OBS, FFmpeg, geometry/awpy-data, Node, demoparser2,
  OCR/MNN).
- Official Valve/Steam endpoints and CS2 game files are trusted/allowed. Public Steam profile/avatar
  and inventory lookups should work without login. Authenticated Steam/GC/Storage actions require
  deliberate user sign-in/action.

## Current defaults and controls

- **Updates**: `updates.autoCheck: true` checks GitHub Releases (startup/6h) and shows update pill/
  toast/dialog; `updates.autoDownload: false` disables background installer download and silent
  install-on-quit. User must explicitly Download/Restart to update (unless they opt in). Installer
  URL validated against exact `github.com/k0valik/Gegenschlag/releases/download/<tag>/<asset>`
  prefix, GitHub CDN redirect allowlist, GitHub digest size+SHA-256 enforced, no cookies.
- **Auto demo download**: `downloads.auto: false`; no background Steam Community hidden window,
  Valve GC worker spawn, or auto demo downloads unless enabled. Manual Check/Download remains;
  demo URLs/redirects limited to HTTPS `replay*.valve.net`.
- **Steam**: public profile/avatar/inventory features kept; image hosts validated to official Steam
  CDNs; public fetches use `credentials: 'omit'`; no forced login. Steam/HLTV/site-capture windows
  have navigation/popup allowlists. Auth/private actions are explicit.
- **Uploads**: lineup save/add-image never uploads screenshots to `qu.ax`; opening Clips doesn't
  auto-sync/upload gallery data or shorten links. Explicit Share / Update page / Make short link
  remain. Catbox `userhash` encrypted with Electron `safeStorage` (`userhashEnc`; legacy plaintext
  read and rewritten encrypted on save).
- **Trimmed egress**: third-party `prices.csgotrader.app`, `api.skinport.com`, unpinned ByMykel raw
  catalogue fetch and automatic Steam Market scraping on Inventory open removed; cached/local data
  degrades gracefully. Official Steam explicit lookups/HLTV explicit download stay.
- **Hardening**: allowlists in `src/lib/networkPolicy.js`; parsed URL origin/path validation for
  external links; renderer CSP denies connect/object/base/form/frame; main and auth windows block
  arbitrary navigation/popups; runtime downloader uses pinned HTTPS origins, size+SHA-256, redirect
  allowlist, safe extraction, atomic install; no startup runtime downloads.
- **Secrets/local data**: GSI/economy/OBS loopback only (`127.0.0.1`), auth stripped from persisted
  payloads, tokens/OBS passwords never logged/shared; GSI/OBS secrets local only. Do not commit
  `gsi.json`, `capture.json`, tokens, `.dem`/sessions/logs from real play.
- **Release/CI**: CodeQL 0 open alerts (after remediation); `pnpm audit --audit-level high` passes;
  OSV/Trivy/guarddog are external maintainer tools; Dependabot medium Pillow is validation-only OCR
  tooling, not shipped. Release workflow builds both platforms from tag, attests provenance and
  publishes checksums/assets. Windows bundle verification checks helper manifest 24/24, bundled
  binaries/deps/licenses, absence of runtime-download items. Linux build check is compile sanity.
- **Share page**: app-owned static assets (radar PNGs/OG) bundled under `docs/share/`, repo/page
  links target `k0valik/Gegenschlag`; user content still uses explicit catbox/qu.ax/Steam CDN links.
- **Static guard**: `tests/egress-policy.test.js` + `tests/share-page-urls.test.js` assert defaults,
  banned hosts, allowlisted modules/URLs, CSP/offline renderer, no network on save/page-open paths,
  and explicit actions. Full baseline/evidence: `docs/plan/14-egress-audit.md`.

## Accepted non-goals

- No offline/local-only mode (conflicts with normal features).
- No enterprise SBOM/compliance packet.
- No paid code signing or self-signed cert.
- No egress monitoring CI job (not overboard); static allowlist tests + code review suffice.
- No global blocking of official Valve/Steam endpoints or removal of inherited features merely for
  hardening.
