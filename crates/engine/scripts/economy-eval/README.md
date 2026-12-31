# Economy evaluation scripts

- `extract_ground_truth_cli.mjs` — cache-aware thin wrapper around
  `extractDemoGroundTruth` exported from
  `scripts/validate-economy-corpus.js`. Writes per-demo ground-truth JSON and a
  deterministic `index.json` to an explicit `--out-dir` (normally gitignored
  under `eval/`). Used by the Rust harness `unified-economy-eval --extract-missing`
  and usable standalone:

  ```sh
  node crates/engine/scripts/economy-eval/extract_ground_truth_cli.mjs \
    --out-dir eval/economy-eval-cache/ground-truth \
    --demo demos/<match>.dem
  ```

See [`crates/engine/docs/unified-economy-eval-harness.md`](../../docs/unified-economy-eval-harness.md)
for the full harness architecture, report schema, metrics, extensibility and
limitations.
