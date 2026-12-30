const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const engineRoot = path.join(root, 'crates', 'engine');
const ocrDir = path.join(engineRoot, 'scripts', 'ocr');
const read = rel => fs.readFileSync(path.join(root, rel), 'utf8');
const exists = rel => fs.existsSync(path.join(root, rel));

test('OCR validation scripts, pins and fixtures exist at their monorepo paths', () => {
  for (const rel of [
    'crates/engine/scripts/ocr/validate-ocr.sh',
    'crates/engine/scripts/ocr/fetch-hf-models.sh',
    'crates/engine/scripts/ocr/vision-validation.py',
    'crates/engine/scripts/ocr/compare-ocr-tiers.py',
    'crates/engine/scripts/ocr/make_fixtures.py',
    'crates/engine/scripts/ocr/MODEL_PINS.json',
    'crates/engine/scripts/ocr/requirements.txt',
    'crates/engine/scripts/ocr/requirements.lock',
    'crates/engine/fixtures/vision/validation/roster.json',
    'crates/engine/fixtures/vision/validation/expected_killfeed.json',
    'crates/engine/fixtures/vision/validation/expected_scoreboard.json'
  ]) {
    assert.equal(exists(rel), true, `missing expected OCR path: ${rel}`);
  }
  // Old pre-monorepo locations must stay absent.
  assert.equal(exists('scripts/ocr'), false);
  assert.equal(exists('fixtures/vision'), false);
});

test('MODEL_PINS.json artifact paths resolve relative to crates/engine', () => {
  const pins = JSON.parse(fs.readFileSync(path.join(ocrDir, 'MODEL_PINS.json'), 'utf8'));
  for (const name of Object.keys(pins.baselines.fixtures || {})) {
    const pinPath = `${pins.baselines.fixtures_dir}/${name}`;
    assert.equal(fs.existsSync(path.join(engineRoot, pinPath)), true, `missing fixture pin path: ${pinPath}`);
  }
  for (const meta of Object.values(pins.reference_screenshots?.files || {})) {
    assert.equal(fs.existsSync(path.join(engineRoot, meta.path)), true, `missing screenshot pin path: ${meta.path}`);
  }
  for (const key of ['captured_killfeed_fixtures', 'captured_scoreboard_fixtures']) {
    const captured = pins[key];
    assert.equal(fs.existsSync(path.join(engineRoot, captured.manifest)), true, `missing ${key} manifest`);
    assert.equal(fs.existsSync(path.join(engineRoot, captured.dir)), true, `missing ${key} dir`);
  }
});

test('OCR scripts resolve engine files and repo-root artifacts without relying on cwd', () => {
  const validate = read('crates/engine/scripts/ocr/validate-ocr.sh');
  assert.match(validate, /ENGINE_ROOT="\$ROOT\/crates\/engine"/);
  assert.match(validate, /OCR_DIR="\$ENGINE_ROOT\/scripts\/ocr"/);
  assert.doesNotMatch(validate, /\$ROOT\/scripts\/ocr/);
  assert.doesNotMatch(validate, /\$ROOT\/fixtures\/vision/);
  assert.match(validate, /OCR_RS="\$\{OCR_RS:-\$ROOT\/prior-art\/ocr-rs\}"/);
  assert.doesNotMatch(validate, /OCR_RS="\$\{OCR_RS:-[^"}]*ocr-rs-unvetted/);

  const fetch = read('crates/engine/scripts/ocr/fetch-hf-models.sh');
  assert.match(fetch, /OCR_DIR="\$ROOT\/crates\/engine\/scripts\/ocr"/);
  assert.match(fetch, /OUT_DIR="\$\{HF_MODELS_DIR:-\$ROOT\/prior-art\/hf-models\}"/);
  assert.doesNotMatch(fetch, /\$ROOT\/scripts\/ocr/);

  for (const rel of ['crates/engine/scripts/ocr/vision-validation.py', 'crates/engine/scripts/ocr/compare-ocr-tiers.py']) {
    const source = read(rel);
    assert.match(source, /ENGINE_ROOT = pathlib\.Path\(__file__\)\.resolve\(\)\.parents\[2\]/);
    assert.match(source, /REPO_ROOT = ENGINE_ROOT\.parents\[1\]/);
    assert.doesNotMatch(source, /\bROOT \/ "(?:scripts\/ocr|fixtures\/vision|eval|target|prior-art)/);
    assert.match(source, /REPO_ROOT \/ "eval\//);
    assert.match(source, /REPO_ROOT \/ "prior-art\/ocr-rs\/models"/);
  }
});

test('OCR docs use monorepo paths and state the security vetting gate', () => {
  for (const rel of [
    'crates/engine/docs/ocr-inference-validation.md',
    'crates/engine/docs/vision-extraction-validation.md',
    'crates/engine/docs/vision-runtime-integration.md'
  ]) {
    const doc = read(rel);
    assert.match(doc, /security vetting/i, `${rel} must document the OCR security gate`);
    assert.doesNotMatch(doc, /(?<!crates\/engine\/)scripts\/ocr/, `${rel} has stale scripts/ocr path`);
    assert.doesNotMatch(doc, /(?<!crates\/engine\/)fixtures\/vision/, `${rel} has stale fixtures/vision path`);
    assert.doesNotMatch(doc, /crates\/gegenschlag-(?:core|vision)/, `${rel} has stale crate path`);
  }
});
