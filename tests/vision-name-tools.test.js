const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const read = rel => fs.readFileSync(path.join(root, rel), 'utf8');
const exists = rel => fs.existsSync(path.join(root, rel));

const scripts = ['crates/engine/scripts/vision/name_dataset.py', 'crates/engine/scripts/vision/name_cluster.py'];

test('vision name prep tools exist and stay offline/no-OCR', () => {
  for (const rel of scripts) {
    assert.equal(exists(rel), true, `missing expected script: ${rel}`);
    const source = read(rel);
    assert.match(source, /--self-test/, `${rel} must expose deterministic --self-test`);
    assert.match(source, /def run_self_test/, `${rel} must define run_self_test`);
    assert.doesNotMatch(
      source,
      /^\s*(?:import|from)\s+(?:requests|urllib|http|socket|subprocess|numpy|cv2|pytesseract)\b/m,
      `${rel} must not import network/OCR/extra packages`
    );
    assert.doesNotMatch(source, /ocr-probe|validate-ocr\.sh|fetch-hf-models/, `${rel} must not invoke OCR tooling`);
  }
});

test('vision name prep tools keep raw names local and document output paths', () => {
  const dataset = read('crates/engine/scripts/vision/name_dataset.py');
  assert.match(dataset, /eval["']?\s*\/\s*["']vision["']?\s*\/\s*["']names/);
  assert.match(dataset, /rawNamesIncluded["']?\s*:\s*False/);
  assert.match(dataset, /names\.jsonl/);
  const cluster = read('crates/engine/scripts/vision/name_cluster.py');
  assert.match(cluster, /eval\/vision\/names/);
  assert.match(cluster, /ambiguityMargin/);
});
