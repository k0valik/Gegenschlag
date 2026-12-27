# Gegenschlag

Personal/friend-group Counter-Strike 2 desktop application: demo analysis, highlight discovery,
preview/replay, optional live economy/GSI/OBS support, and Windows-only HLAE highlight recording.

This repository is being consolidated from three old repositories into one monorepo. The current
tree is in bootstrap/reorganization phase; see [`docs/plan/README.md`](docs/plan/README.md) for the
architecture, decisions, migration phases, and open questions.

- App: Electron UI from the old `demo_lab` codebase (rebranding to Gegenschlag in progress).
- Rust workspace: `crates/engine`, `crates/recording` (Windows recording), `replay/` (3D viewer),
  `tools/map-export`.
- Old checkouts (`FragLight`, `demo_lab`, old `Gegenschlag`) are kept locally under ignored
  `legacy/` as reference material only.
