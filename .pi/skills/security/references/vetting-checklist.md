# Dependency / pin bump vetting checklist (required)

Applies to: `resources/runtime-dependencies/manifest.json` releases/assets (HLAE, OBS, FFmpeg,
geometry/awpy-data, Node, demoparser, OCR/MNN), npm packages/lockfile, Cargo crates/lockfile, GitHub
Action SHA pins. `upstream-watch.yml` only notifies; never auto-bump from its issue/report.

## 1. Provenance and diff

- Confirm upstream repo/project/maintainer is the expected trusted source; check ownership,
  maintainers, release channel, recent compromise/abandonment signals.
- Review release notes, changelog and relevant source diff since currently pinned version. For
  GitHub Actions, verify the full commit SHA belongs to the expected action repo/tag.

**Done:** written summary of source/provenance + changelog/diff reviewed.

## 2. Content review (security)

- Look for unexpected network egress, telemetry, auto-updaters, install/postinstall hooks, obfuscated
  payloads, credential access, widened filesystem behavior, new binaries/assets/layouts.
- Check license/notices and third-party attribution requirements.
- For runtime tools (HLAE/OBS/FFmpeg/etc.) confirm official release artifact and pinned download
  origin; note signature/checksum metadata availability (PGP metadata is inspection-only unless a
  verifier is added).

**Done:** no unreviewed behavior change; risks/notes captured.

## 3. Pin update

- Update exact version/tag/URL/size/SHA-256/layout/executable/files in manifest (and
  `package.json`/lockfiles or `Cargo.toml`/lockfile as appropriate).
- No floating `latest`, raw branch tarballs, broad redirects or wildcard hosts.
- Update checksum/signature metadata where upstream provides it. Pinned SHA-256 remains the anchor.
- Update docs (`docs/plan/04-runtime-dependencies.md`), notices/licenses, and any release/audit note.

**Done:** exact pins verified against downloaded artifact (size + SHA-256 recomputed locally).

## 4. Verification and security checks

- Add/update focused tests: manifest schema/hashes/sizes/layout, allowlist/URL policy, default
  egress/update settings, parser/feature behavior as relevant.
- Run `pnpm run check` (plus `CARGO_TARGET_DIR=... cargo test --locked` for Rust changes).
- Run available security checks: `pnpm audit --audit-level high`, OSV/Trivy/guarddog/cargo audit where
  installed; inspect new/resolved Dependabot alerts. Any non-runtime accepted alert must be documented.
- Do not weaken `tests/egress-policy.test.js` allowlist/default assertions to make a bump pass.

**Done:** all checks green or explicit documented accepted risk; manual vetting recorded in
PR/commit/issue before release.

## 5. Release/artifact check (when pin affects packaged/runtime content)

- Build via tag-triggered release workflow; verify artifact names/checksums and Windows bundle
  contents against `docs/plan/06-ci-packaging-release.md`; runtime-download items stay out of
  installer. Linux basic compile/package sanity is sufficient.
- Never publish from a local build; never hand-edit release assets without provenance.
