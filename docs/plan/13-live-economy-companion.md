# 13 — Live economy companion (ADR set, planned)

Status: **PROPOSED / product direction locked** (recorded 2026-12-29). The current Economy page and
popout are effectively developer tooling: raw protocol-shaped values, switches and session/debug
dumps. The product direction below defines what the live economy feature should become for the
friend group. Implementation is incremental and follows the existing engine protocol.

## Context

The Economy sidecar/live engine is currently a collection of exposed knobs and developer-oriented
sections. It is useful for engine work and calibration, but it is not a usable in-match companion
for friends who are not confident about CS2 economy decisions. The engine will also keep growing
(live buy/force suggestions, who should drop a weapon to whom, future projections/scenarios, etc.),
so the UI needs a product-facing information hierarchy rather than accumulating more debug panels.

## ADR-E01 — Primary live-economy surface is a noob-friendly companion

**Status:** LOCKED direction.

The most prominent live-economy experience (both the main Economy page and the compact popout) is
a **plain-language in-match companion for friends**: it explains what is happening economically and
what to consider doing next, for people who do not know the finer points of CS2 economy. It is not
primarily a developer dashboard.

The companion is advisory and contextual, not an authoritative command. It must show concise
source/confidence/unknown context (where relevant) and keep explicit manual overrides and
limitations visible without burying the user in disclaimers.

## ADR-E02 — Product hierarchy; developer tooling collapsed at the bottom

**Status:** LOCKED direction.

Default view hierarchy:

1. **Immediate, human-readable state and guidance** — round/money situation, team/opponent economy
   for the current round, recommended buy/force/save posture, actionable prompts (e.g. drop
   suggestions later), each short and understandable.
2. **Supporting explanation** — projections, ledger, confidence/context, what changed, optional
   manual correction.
3. **Developer/diagnostic tooling** — raw engine protocol/snapshot JSON, session/replay/smoothing
   tooling, GSI/OBS/config controls, manual override knobs, capture/OCR settings.

Developer/diagnostic sections are **not removed**: push them to the bottom of the page and/or collapse
them behind explicit **Config / Developer** panels that are closed by default. Debug capability stays
available to maintainers, but it no longer defines the first impression or primary layout.

## ADR-E03 — Roadmap: suggestions, automation and projections

**Status:** PLANNED / incremental.

The engine should grow from passive state display toward partially automated guidance:

- live buy / force / save suggestions with simple reasons and confidence/context;
- who should drop a weapon to whom (team economy + weapon ownership aware);
- future projections/scenario previews and round-outcome/economic outlooks;
- calibration from recorded raw GSI sessions (debug capture stays opt-in, bounded on friends'
  installs where required).

Automation should be incremental and explainable; the companion should always preserve access to
the underlying facts and manual correction for cases the engine cannot infer from GSI.

## ADR-E04 — Implementation constraints

**Status:** LOCKED direction.

- Build product-facing view models/shaping on top of the existing engine protocol; do not rip out
  debug commands or raw diagnostics.
- Keep the live engine and Electron app local-only: no hidden network calls, uploads or external
  services; no new unbounded persistence on friends' installs.
- Keep labels concise and bilingual (EN/HU, Hunglish accepted); avoid repetitive disclaimer or
  annotation spam. Annotations are not mandatory on every metric.
- Treat the current companion layout/content as scaffolding; the product-facing redesign is a
  dedicated follow-up after the live-engine data/protocol stabilizes. The compact popout and main
  page should share the same product concepts and hierarchy.
- Update this ADR/`GGSC_TODO.md` as new live suggestion features are designed; keep the developer
  panels discoverable for calibration/debugging.
