# Extensible ADRs — scoreboard / killfeed capture

Status: **Extensible** (working design notes, not locked ground truth).

These ADRs record the current thinking for the upcoming OCR/vision capture pipeline: killfeed
capture, scoreboard capture, match evidence, player identity, and how noisy visual evidence should
reach the economy engine without corrupting the deterministic economy ledger.

“Extensible” is deliberate:

- These documents are **long on purpose**: they preserve considerations, edge cases, rejected
  directions, and open questions so we do not abstract away details while the pipeline is still
  taking shape.
- They are **not implementation schemas**. Field names, storage tables, wire messages, and exact
  thresholds are intentionally left to implementation/design follow-ups.
- Decisions below are provisional design commitments that can be revised as we measure OCR
  behaviour, timings, and real match data.
- A document can later graduate to an Accepted/Locked ADR, but only by an explicit decision; its
  current status should be updated in that change.

## Index

| ADR | Purpose |
| --- | --- |
| [EXTENSIBLE-001](EXTENSIBLE-001-evidence-store-and-projection-boundary.md) | Match Evidence Store vs. existing economy ledger; observation and projection boundaries |
| [EXTENSIBLE-002](EXTENSIBLE-002-killfeed-capture-pipeline-and-cadence.md) | Killfeed ROI cropping, cheap detector vs. OCR recognizer, capture cadence, retention and async work |
| [EXTENSIBLE-003](EXTENSIBLE-003-killfeed-normalization-dedup-round-association.md) | Killfeed row parsing, stacked/lingering rows, deduplication, conflicts and round association |
| [EXTENSIBLE-004](EXTENSIBLE-004-match-player-identity-and-aliases.md) | Match-scoped player map, name colors and sides, OCR aliases, half swap and fuzzy matching |
| [EXTENSIBLE-005](EXTENSIBLE-005-kill-evidence-to-round-facts-and-economy.md) | What kill evidence proves about weapons, deaths, saves and carry-over for economy projections |
| [EXTENSIBLE-006](EXTENSIBLE-006-scoreboard-capture-and-shared-intake.md) | Opportunistic scoreboard capture, column/tab/sort-aware parsing, cumulative-stat reinforcement, dimmed-row caveats, and shared intake |
| [EXTENSIBLE-007](EXTENSIBLE-007-unknowns-cross-checks-and-demo-calibration.md) | Unknown vs survived states, independent counter cross-checks, confidence calibration, and demo ground-truth validation |
| [EXTENSIBLE-008](EXTENSIBLE-008-ocr-runtime-preprocessing-and-icon-templates.md) | MNN/PP-OCRv6 runtime/model tiers and GPU vs CPU, fixed-layout recognition-only pipeline, viewport/ROI calibration, VPK icon templates, colour/side inference and benchmark plan |

## Related notes

- Deterministic frame→GSI timing alignment study and prototype live under the gitignored
  `eval/gsi-analysis/nuke-20261230/` analysis directory.
- Existing deterministic economy accounting lives in `crates/engine/src/core/ledger.rs`; that is
  the “ledger” these ADRs deliberately avoid reusing as the name for noisy visual evidence.
