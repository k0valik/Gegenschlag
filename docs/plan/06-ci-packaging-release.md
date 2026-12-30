# 06 — CI, packaging and release

## CI workflows

Only root `.github/workflows/` runs in a GitHub repository. Subfolder workflows from the old repos
are retired/archived.

Current root workflows:

- `.github/workflows/ci-js.yml` — `CI (JS)`, path-filtered to JS/app/manifest/helper-script paths,
  runs on `ubuntu-latest` and `windows-latest` with Node `26.15.1` and pnpm caching:
  frozen-lockfile install, `node --check` syntax sweep, oxlint, oxfmt check, full JS test suite, and
  `pnpm audit --audit-level high`.
- `.github/workflows/ci-rust.yml` — `CI (Rust)`, path-filtered to Cargo/crates/replay/tools paths,
  runs on `ubuntu-latest` and `windows-latest` with pinned Rust `1.100.1`, `Swatinem/rust-cache` and
  Linux replay system deps: `cargo fmt --all --check`, workspace clippy with `-D warnings`, workspace
  tests with `--locked`, and `cargo build --workspace --locked --release`.
- **Frequency:** normal CI runs on path-filtered pull requests, `workflow_dispatch`, or when called
  by the release workflow — **not on every push/commit**. Full Windows/Linux builds are avoided on
  routine pushes; weekly scheduled workflows cover CodeQL, OSV-Scanner and upstream runtime watch.
  Actions are pinned by full commit SHA.
- `.github/workflows/release.yml` — tag `v*` or manual `workflow_dispatch`: calls the full JS + Rust
  validation workflows first (Rust release build skipped in validation because the package job
  builds release binaries), checks tag matches `package.json`, builds Windows NSIS + Linux AppImage
  packages, uploads artifacts, and on tag pushes downloads/attests/publishes the GitHub Release.
- Security/supply-chain automation:
  - `renovate.json` (Renovate GitHub App required on the repo): weekly grouped dependency updates
    (npm, cargo, GitHub Actions), 7-day `minimumReleaseAge`, major updates gated via the dependency
    dashboard, lockfile maintenance and digest pinning for actions. Immediate security updates are
    left to GitHub's built-in Dependabot security updates, so Renovate vulnerability alerts are
    disabled to avoid duplicate PRs.
  - Security thresholds: high/critical dependency findings fail (`dependency-review` fails PRs at
    `high`; `pnpm audit --audit-level high` fails high/critical npm findings); lower/medium findings
    are surfaced as warnings/report comments. OSV-Scanner is report-only (`fail-on-vuln: false`,
    SARIF/artifact/summary) because its v1.7.1 reusable action only supports fail-on-any-vuln, not a
    severity threshold; Dependabot security updates remain enabled for vulnerability PRs.
  - `.github/workflows/upstream-watch.yml` + `scripts/check-upstream-dependencies.js`: scheduled
    weekly (and manual) read-only check of pinned external runtime upstreams (HLAE, FFmpeg-Builds,
    awpy-data, OBS, MNN, demoparser npm release, OCR runtime commits, Node LTS). Creates/updates a
    single `upstream-watch` issue when a newer release is available; does not edit pins or download
    binaries automatically because URLs/sizes/SHA-256/layout must be re-vetted together.
  - `.github/workflows/osv-scanner.yml`: OSV-Scanner on PR/merge_group/weekly schedule/manual (not
    every push).
  - `.github/workflows/dependency-review.yml`: fails PRs on high/critical dependency changes;
    medium/lower are reported as warnings.
  - `.github/workflows/codeql.yml`: JavaScript/TypeScript CodeQL analysis on PR/weekly schedule/manual
    (not every push).
  - `ci-js.yml` also runs `pnpm audit --audit-level high`; pnpm 7-day release-age policy and build-script
    allowlist remain in `pnpm-workspace.yaml`.
  - Runtime artifact verification: downloaded targets may include upstream `checksums`
    (`sha256-list`) metadata; FFmpeg and Node checksum lists are fetched from the pinned official
    origin and must match the manifest SHA-256 (fail-closed). HLAE `.asc` detached-signature metadata
    is recorded for inspection but explicitly reported as not cryptographically verified until an
    optional verifier/trusted key path exists. See `04-runtime-dependencies.md`.
  - `crates/engine/scripts/ocr` validation-only Python/Cargo probe pins were bumped/cleaned
    (Pillow 13.0.0; nested `ocr-probe` Cargo.lock is restored with the exact historical pins after
    monorepo path repair); these are maintainer validation tooling, not app runtime deps.
- Note: Renovate cannot atomically refresh the runtime media-manifest URL/hash/layout data for
  arbitrary upstream binary releases; the scheduled upstream watcher handles that notification
  path until/unless a manifest-bump bot is added.
### Proposed jobs (broader release pipeline) 

- **JS / Electron check** (Ubuntu + Windows): `pnpm install --frozen-lockfile`, syntax/lint/format
  (non-blocking if desired), unit/integration tests, parser contract/health tests, `pnpm audit` if
  retained.
- **Rust workspace check** (Ubuntu + Windows): `cargo fmt --check`, `cargo clippy --workspace
  --all-targets -- -D warnings` (scope per platform where recording is Windows-only), `cargo test
  --workspace --locked`. Linux installs replay system dependencies (ALSA/X11/Wayland dev packages).
  Recording crate Windows-only tests/build; pure sidecar lib modules can be tested cross-platform.
- **Packaging/build jobs**:
  - Windows: build `recording` sidecar, `engine`, `replay`, app; stage local binaries + resources;
    build NSIS installer; smoke-test sidecar `hello`/protocol and staged helper/parser.
  - Linux: build `engine`, `replay`, app; stage Linux binaries; build AppImage (or chosen Linux
    package); smoke-test app/replay binary/engine protocol. No recording sidecar/helper in Linux package.
- **Release validation**: validate included external runtime manifest (schema, hashes, platform keys),
  license notices, staged binary manifests; optional artifact attestations/SHA256SUMS if desired.
- **Optional**: CodeQL/dependency-review; Dependabot/Renovate for lockfile/upstream bumps. Do not
  recreate cross-repo pin-check jobs.

### Old workflows to remove/replace

- `demo_lab`: `ci.yml` (rework into root CI), `codeql.yml`, `dependency-review.yml`, `parser.yml`
  (replace with upstream package usage; keep only if a local patch build is needed), `recording-engine.yml`
  (rework into Windows package build), `release.yml` (rework for both platforms), `replay.yml`
  (fold into workspace Rust CI), `upstream-watch.yml` (optional maintainer report only).
- `FragLight`: all three workflows (UI/site/contracts checks obsolete after trimming; sidecar tests
  fold into root CI/Windows build).
- `Gegenschlag`: CI/release workflows folded into root Rust CI and packaging; contract snapshot checks
  replaced by normal unit/integration tests and protocol fixtures.

## Release and version pinning flow

1. Maintainer updates workspace lockfiles (`cargo update`/workspace version changes, `pnpm update`)
   on a branch, updates the runtime dependency manifest with vetted upstream versions/URLs/hashes,
   and runs the full matrix.
2. A tag/release build produces per-OS package (Windows installer, Linux package) with embedded
   runtime manifest and license/attribution files.
3. On app start/update, Electron main compares installed runtime components to the manifest; if
   anything changed/missing, shows the consolidated prompt and installs pinned versions from upstream
   URLs into the centralized app-data dependency folder. Same versions = no-op.
4. No runtime `latest` resolution, no sidecar-owned downloads, no cross-repo commit pins/release-asset
   consumption between First-party components (they are all built together).

## Packaging details

- `electron-builder` configuration moves to new product identity (`Gegenschlag`, new appId,
  productName, artifact names, clean userData path).
- Windows: NSIS installer; bundle app + recording sidecar (Windows) + engine + replay + parser addon
  for win32. HLAE/FFmpeg/geometry/OBS/OCR remain runtime downloads with pinned manifest.
- Linux: AppImage or chosen package; bundle app + engine + replay + parser addon; no Windows
  recording assets. Runtime manager handles Linux FFmpeg/geometry/OBS/OCR.
- Recording helper: remove standalone Node exe/duplicate parser if Electron-as-Node spike passes;
  otherwise stage minimal helper in Windows resources only.
- Keep `asar: false` behavior until validated; ensure resources/staged binaries load in packaged app.
- Retain third-party notices in the app/installer (`THIRD-PARTY-NOTICES.md`, LICENSE files, OBS/FFmpeg/
  HLAE/Node/demoparser/FragLight/old Gegenschlag/GSI provenance).

## Version identity

- New app/package versioning starts fresh; no compatibility with old `cs2-demolab` versions/releases.
- Old GitHub repos remain untouched as archive; new releases publish only to `k0valik/Gegenschlag`.
- App self-update: prefer disabled/removed for now on both platforms; revisit if friends need
  automatic app updates (separate from the runtime dependency manifest workflow).
