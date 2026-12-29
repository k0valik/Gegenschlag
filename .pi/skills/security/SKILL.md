---
name: security
description: >-
  Security and supply-chain vetting for Gegenschlag egress, credentials, runtime
  dependencies, workflows and releases. Use when changing network, upload, updater
  or auth behavior; bumping runtime manifest pins, npm/Cargo lockfiles or GitHub
  Action SHAs; editing release/upstream workflows; or reviewing what the app
  connects to. Not for feature work with no network, dependency or release impact.
---

# Security — execution protocol

North star: **friends trust the owner and the repo, not a certificate**. Real exposure is GitHub
account/release compromise and unreviewed upstream runtime releases. Minimize and disclose egress,
default to explicit consent, pin and verify downloads, and vet every pin bump. Skip enterprise
compliance ceremony.

## Vocabulary

- **Trusted source**: this repo/installer assets, CS2 game files, official Valve/Steam endpoints
  (including public profile/avatar/inventory data without login).
- **Explicit action**: user-clicked login, HLTV update, upload/publish/share, installer download,
  runtime dependency install, external link. No background/login-gated surprises.
- **Pin bump**: any change to runtime manifest release/URL/size/SHA-256, npm/Cargo lockfiles, or
  GitHub Action SHA pins.

## Pick a branch

1. **Network/egress/credentials change** → follow _Egress branch_.
2. **Pin bump** (runtime tool, npm, Cargo, Action SHA) → read
   [`references/vetting-checklist.md`](references/vetting-checklist.md) before editing anything;
   execute that checklist.
3. **Release/workflow change** → follow _Release branch_.
4. **Orientation / posture question** → read [`references/posture.md`](references/posture.md).

## Non-negotiables (all branches)

- No telemetry/analytics/crash upload/hidden uploads; GSI/economy/OBS loopback stays local; tokens
  and OBS passwords stay local and out of logs; GSI auth stripped from persisted payloads.
- Update **checking** + top-bar pill/notification stay enabled by default; automatic
  download/install-on-quit (`updates.autoDownload`) defaults **off**; explicit Download/Restart/OK.
- `downloads.auto` defaults **off**: no background Steam Community/GC/hidden-window auto demo checks
  or downloads. Manual Check/Download remains.
- Public Steam profile/avatar + inventory lookups to official Steam/Valve hosts work without login;
  never add auto-login or require Steam sign-in for core app use. Explicit Steam/Hist/Storage/HLTV/
  site-capture/gallery share actions remain user-triggered.
- No automatic background uploads/gallery sync; explicit publish/update/shorten buttons only.
  Catbox `userhash` stays encrypted via `safeStorage`.
- Do not delete features just to harden; trim only risky/replaceable egress (e.g. third-party price/
  catalogue providers), keep official Steam/Valve and game-file features.
- No global offline mode (conflicts with features); no SBOM/compliance packet; no paid code signing/
  self-signed certs.
- New network endpoints require `src/lib/networkPolicy.js` allowlist + `tests/egress-policy.test.js`
  updates; parsed `new URL` origin/path validation; no prefix/substring matching; no secrets in
  URLs/logs/commits.

## Egress branch

1. Locate the call site and trigger (startup/timer/page-open/click). Background/page-open egress must
   be explicit or default off unless it is trusted official Steam/game-file lookup.
2. Add/validate exact allowlist entry in `networkPolicy`; use `credentials: 'omit'` unless official
   Steam auth requires cookies for that exact origin; validate redirects.
3. Add regression tests: default-settings assertion, no-network behavior for background/page-open
   paths, and explicit action still works. Update `docs/plan/14-egress-audit.md` if posture changes.
   **Done:** `pnpm run check` passes; no default-on background/login-required egress; audit/tests reflect change.

## Release branch

- Builds run from pinned tag via `.github/workflows/release.yml` with provenance attestation; never
  hand-upload local builds.
- Verify tag matches `package.json` and runtime manifest `release.version`.
- Inspect both artifacts' contents when bundle/packaging changes; Windows must include app resources,
  licenses/notices, runtime manifest, production deps, engine/replay/recording sidecars/helper;
  runtime-download items (HLAE/FFmpeg/OBS/OCR/geometry) must stay out. Linux basic build sanity only.
- `upstream-watch.yml` is notification-only; its issue requires manual pin vetting.
  **Done:** `gh run` target workflow green; artifact contents/checksums verified before publish.

## When stuck

Cannot verify upstream provenance/hash/license, tests fail, or a change would add hidden/background
egress without clear consent: stop, do not bump/merge, report exact file/check/evidence and ask.

## Anti-patterns

- Auto-download/install updates or demos by default, or install-on-quit while auto is off.
- Background uploads on save/page-open; auto-shortening URLs with full gallery data.
- Prefix/substring URL checks (`startsWith`, `endsWith`) instead of parsed origins.
- Broad feature deletion or blocking official Valve/Steam endpoints “for security”.
- Auto-updating pins from upstream-watch or adding unpinned `latest`/raw-branch fetches.
- Committing real tokens, `gsi.json`, `capture.json`, personal sessions/logs/demos.

## Done state

Relevant `pnpm run check` + targeted tests pass; egress allowlist/default tests updated; docs/audit/
TODO updated when posture changes; pin bumps have recorded manual vetting evidence; no secrets staged.
