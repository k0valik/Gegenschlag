# 04 — Runtime dependencies and centralized manager

## Two dependency layers

### Build-time / packaged dependencies

- Rust crates: single workspace `[workspace.dependencies]` + `Cargo.lock`, built into the app's
  binaries (engine, recording, replay, tools) in CI.
- npm packages: single root `package.json` + `pnpm-lock.yaml` (Electron, demoparser2 N-API package,
  JS libraries). A new app release bumps lockfiles deliberately after vetting/testing.
- Our own binaries (Electron app, `gegenschlag-engine`, `fraglight-engine`, `dust-replay`, recording
  helper scripts/package) are built from this monorepo and packaged with the installer.

### Runtime external binaries/assets (one manager)

Everything not built from this monorepo and needed at runtime moves behind one Electron-main
dependency manager:

- One embedded manifest at `resources/runtime-dependencies/manifest.json` per app release (single
  source of truth for versions, URLs, sizes, hashes, layouts, platform availability, licenses).
- One UI/state model (Dependency Center/preflight/prompt) and one download/verify/install executor.
- One centralized install root under the new Gegenschlag Electron userData directory
  (`dependencies/<id>/...` or similar), with records/preferences. No scattered per-sidecar asset dirs.
- Sidecars never download/update external assets. The recording sidecar's `assets.check`/
  `assets.update` network methods and `assets` feature are retired (local-only `assets.status`
  remains for POV/local validation); Electron passes explicit resolved paths in requests. The engine
  sidecar stays network-free for runtime assets.
- The current implementation extracts FFmpeg Linux `tar.xz` via system/injected `xz` and OBS Linux
  `.deb` via system/injected `zstd`/`dpkg-deb`-style tooling; these are platform-tooling
  requirements of the manager, not network downloads. `scripts/recording-helper.js` resolves the
  upstream parser package and its platform-specific optional dependency from pnpm's virtual store
  (`node_modules/.pnpm`) when pnpm does not hoist the optional package into root `node_modules`.
  The recording helper still stages pinned
  Windows `node.exe` `26.15.1` (from the manifest) because the sidecar invokes `node.path` directly;
  Electron-as-Node remains a future simplification.

## Manifest model (draft)

```jsonc
{
  "schema": 1,
  "release": { "name": "Gegenschlag", "version": "x.y.z" },
  "dependencies": [
    {
      "id": "hlae",
      "kind": "tool",                    // tool | asset | runtime | model | prerequisite
      "delivery": "download",            // bundled | download | external
      "platforms": ["win32-x64"],
      "version": "v2.193.2",
      "source": "https://github.com/advancedfx/advancedfx/releases/tag/v2.193.2",
      "license": "MIT",
      "licenseFiles": ["..."],
      "featureGates": ["recording.hlae"],
      "targets": {
        "win32-x64": {
          "url": "https://github.com/.../hlae_2_193_2.zip",
          "size": 9137061,
          "sha256": "44eec643...",
          "archive": "zip",
          "executable": "HLAE.exe",
          "files": ["HLAE.exe", "x64/AfxHookSource2.dll"]
        }
      }
    }
  ]
}
```

Rules:
- **Manual security vetting is REQUIRED before every dependency/pin bump** (runtime manifest releases,
  npm/Cargo lockfiles, GitHub Action SHAs): review upstream release/source diffs, check for
  unexpected network/telemetry/install behavior, verify checksums/signatures/licenses, update
  manifest URLs/sizes/SHA-256/layout/notices, run security checks/CI, and document the vetting.
  Upstream-watch reports are notification-only — never auto-bump pins from them. See
  [`.pi/skills/security/SKILL.md`](../../.pi/skills/security/SKILL.md) for the full posture and checklist.
- Pin exact version/tag/commit/release asset; never query `latest` at runtime.
- Download only from the pinned official upstream URL/allowlist; verify size + SHA-256 before
  extraction; extract safely; install atomically with staging/rollback; record provenance.
- If installed version/hash/layout already matches the manifest, do nothing (no prompt).
- On app release/update, diff the new manifest against installed state and show one consolidated
  prompt/action list for changed or missing components.
- Users may decline optional components; feature preflight explains what is missing.
- `external` entries (e.g. CS2 install prerequisite) are probed locally, never downloaded.
- `bundled` entries (app sidecars/replay parser addon) are verified from packaged resources.

### Upstream checksum / signature metadata

Downloaded targets may include optional verification metadata in the manifest (validated by
`runtimeDependencyManifest.js` / `runtimeDependencyVerification.js`):

- `checksums: { type: "sha256-list", url, file? }`: before/with downloading, the manager fetches the
  upstream checksum list from the pinned official origin (allowlisted origin prefix, no
  `releases/latest`), parses it fail-closed, and requires the entry for the asset filename to equal
  the manifest-pinned SHA-256. Missing/malformed/conflicting/mismatched entries abort the install.
  Populated for FFmpeg (FFmpeg-Builds `checksums.sha256` per platform) and Node (Node.js
  `SHASUMS256.txt` for the recording-helper `node.exe`, also checked by `scripts/node-vendor.js` on
  build cache misses).
- `signature: { type: "pgp-detached" | "minisign", url, keyFingerprint?, keyUrl? }`: records detached
  signature metadata for inspection. HLAE currently records its `.asc` URL as **metadata-only**;
  the dependency-free downloader does **not** claim cryptographic verification (`verified: false`,
  `status: "metadata-only"` in logs/install records) because no cross-platform OpenPGP/minisign verifier
  or trusted key ring is bundled. The manifest-pinned SHA-256 remains the trust anchor; adding an
  optional external verifier/trusted key is a future hardening step.

## Current component inventory and intended mode

| Component | Intended disposition |
| --- | --- |
| demoparser2 N-API (`win32-x64`, `linux-x64`) | Build-time/package dependency from upstream published package (pinned in pnpm lock); adapter loads one copy. Not a runtime downloader entry by default. |
| `fraglight-engine` recording sidecar | Built from monorepo; bundled in Windows package only; no network/asset update logic. |
| `dust-replay` 3D replay | Built from monorepo; bundled in both Windows and Linux packages. |
| `gegenschlag-engine` economy sidecar | Built from monorepo; bundled in both packages. |
| HLAE | Runtime download of official upstream release pinned per release (Windows only); central manager installs; sidecar receives paths. |
| FFmpeg | Runtime download of pinned FFmpeg-Builds per-platform asset (Windows + Linux); central manager installs; GPLv3 notices retained. |
| awpy-data geometry (`geometry.zip`) | Runtime download (both platforms) pinned tag/size/SHA; optional/consent-driven; central manager installs. |
| OBS Studio | Central manager manages pinned release per platform (Windows + Linux/Ubuntu); OBS invoked as external GPL-2.0 process, never linked/bundled in app internals; see caveat below. |
| OCR small/medium models (Hugging Face) + MNN runtime | Optional feature tooling; when economy engine/OCR runtime is wired, central manager pins Hugging Face model revisions/files and platform MNN artifacts for managed download with size/SHA, license metadata and feature preflight. Keep out of default engine binary. |
| ReShade (if revived) | Optional later: pin upstream release artifact; Windows-only injection; central manager entry if revived. |
| POV patched `AfxHookSource2.dll` (`hud:"game"`) | Experimental artifact only; not in production manifest/path; official HLAE used in production. Revisit later. |
| CS2 installation | External prerequisite probe (Windows/Linux Steam/CS2 discovery); never downloaded. |
| Python OCR validation tooling (`scripts/ocr`, `requirements.lock`, `ocr-probe`) | Validation/maintainer-only; not app runtime; archive or keep under optional tools with explicit external path notes. |

### OBS Linux caveat

OBS 33.0.3's official Linux artifact is an Ubuntu 26.04 `.deb` (no official AppImage/tarball). The
managed dependency extracts its payload under `dependencies/obs/usr/local/...` as regular files, but
the `.deb` is not self-contained. Its package metadata declares Ubuntu system dependencies; normal
`apt install` would resolve them, whereas extraction bypasses that step. On the current Ubuntu 26.04
KDE Wayland host, the main OBS binary was missing `libmbedtls21` and `libmbedx509-7`, and OBS modules
needed `libluajit-5.1-2`, `libsrt1.5-openssl`, and `libqrcodegencpp1` (`obs-websocket` links
`libqrcodegencpp`). Qt6, FFmpeg, VLC, and other libraries from the `.deb` dependency graph are also
required; verify with `dpkg-deb -I`/`ldd` on the target distro. These are one-time distro
prerequisites, not runtime-download-manager components. Until preflight checks shared libraries and
prints the missing-package guidance, install them once with:

```bash
sudo apt install libmbedtls21 libmbedx509-7 libluajit-5.1-2 libsrt1.5-openssl libqrcodegencpp1
```

The engine launch plan must also expose the extracted prefix's `lib/x86_64-linux-gnu` and
`obs-modules` paths in the child environment (`LD_LIBRARY_PATH`, `OBS_PLUGINS_PATH`,
`OBS_PLUGINS_DATA_PATH`, `OBS_DATA_PATH`) rather than relying on a wrapper script. For real Wayland
capture, OBS's `pipewire-screen-capture-source` additionally requires the user to select a monitor
through the desktop portal (and persist OBS's restore token for later sessions); X11 uses
`xshm_input_v2`. See the Linux OBS capture follow-up in `GGSC_TODO.md`.

## Retired runtime logic to remove

From the old repos:
- FragLight sidecar `assets.check`/`assets.update` network paths and asset features; sidecar asset
  bridge/IPC in Electron; old `assets:*`/`hlae:*` legacy IPC if still present.
- Per-component pin files/mirrors and cross-repo checks:
  `vendor/fraglight/PIN.json`, `vendor/gegenschlag/PIN.json`, `vendor/recording-assets/PIN.json`,
  `vendor/recording-helper/PIN.json`, `vendor/node/PIN.json`, `vendor/demoparser2/BASE_COMMIT` +
  `SHA256SUMS`, `vendor/runtime-dependencies/PIN.json` (replace with the new single manifest),
  `scripts/check-cross-repo-contracts.js`, `check-fraglight-contract.js`, `check-release-pins.js`,
  `sync-gegenschlag-protocol.js` mirror checks, `check-upstream-dependencies.js` (replace with a
  maintainer bump script or Renovate/Dependabot if desired).
- Duplicate Node helper staging/`node.exe` once the Electron-as-Node spike succeeds.

Keep protocol/parser contract fixtures and tests (they validate behavior, not cross-repo pins) and
license files/notices.
