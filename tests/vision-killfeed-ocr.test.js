const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..');
const rel = 'crates/engine/scripts/vision/killfeed_ocr_eval.py';
const adapterRel = 'crates/engine/scripts/vision/killfeed_ocr_adapter.py';
const read = p => fs.readFileSync(path.join(root, p), 'utf8');

test('killfeed OCR eval harness exists, is offline/mockable, and documents its local outputs', () => {
  assert.equal(fs.existsSync(path.join(root, rel)), true, `missing expected script: ${rel}`);
  const source = read(rel);
  assert.match(source, /def run_self_test/);
  assert.match(source, /--self-test/);
  assert.match(source, /--reuse-ocr/);
  assert.match(source, /--mock-ocr/);
  assert.match(source, /--segmentation/);
  assert.match(source, /--tier/);
  assert.match(source, /--probe/);
  assert.match(source, /--models-dir/);
  assert.match(source, /eval\/vision\/killfeed-ocr/);
  assert.match(source, /killfeed-segmentation-v1/);
  assert.match(source, /killfeed-ocr-raw-v1/);
  assert.match(source, /killfeed-ocr-resolved-v1/);
  assert.match(source, /name_cluster/);
  assert.match(source, /assisterIsNotKiller/);
  assert.match(source, /economyInferred/);
  assert.match(source, /assistsPayKillReward/);
  assert.match(source, /candidatePolicy/);
  assert.match(source, /ocr-rs-unvetted/);
  assert.doesNotMatch(
    source,
    /^\s*(?:import|from)\s+(?:requests|urllib|http|socket|numpy|cv2|pytesseract)\b/m,
    'must not import network/extra packages'
  );
  assert.doesNotMatch(source, /from PIL import .*ImageDraw.*\n.*import requests/s);
});

test('killfeed OCR Stage 2 adapter maps roles/assisters/unknowns and passes synthetic self-test', t => {
  assert.equal(fs.existsSync(path.join(root, adapterRel)), true, `missing adapter: ${adapterRel}`);
  const source = read(adapterRel);
  assert.match(source, /killfeed-segmentation-v1/);
  assert.match(source, /assister2/);
  assert.match(source, /nameStripFile/);
  assert.match(source, /unknownFlags/);
  assert.match(source, /--self-test/);
  assert.match(read(rel), /killfeed_ocr_adapter/);
  assert.match(read(rel), /ordered_role_keys/);
  assert.doesNotMatch(
    source,
    /^\s*(?:import|from)\s+(?:requests|urllib|http|socket|numpy|cv2|pytesseract)\b/m,
    'adapter must not import network/extra packages'
  );
  const python = process.env.PYTHON || 'python3';
  const result = spawnSync(python, [adapterRel, '--self-test'], {
    cwd: root,
    encoding: 'utf8',
    timeout: 60000,
    env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' }
  });
  assert.equal(result.status, 0, (result.stdout || '') + (result.stderr || ''));
  assert.match(result.stdout, /killfeed_ocr_adapter self-test: \d+\/\d+ passed/);
  assert.doesNotMatch(result.stdout, /FAIL:/);
});

test('killfeed OCR eval self-test passes when python3 + Pillow are available', t => {
  const python = process.env.PYTHON || 'python3';
  const probe = spawnSync(python, ['-c', 'import PIL'], { encoding: 'utf8' });
  if (probe.error || probe.status !== 0) {
    t.skip('python3 + Pillow not available');
    return;
  }
  const result = spawnSync(python, [rel, '--self-test'], {
    cwd: root,
    encoding: 'utf8',
    timeout: 120000,
    env: { ...process.env, PYTHONDONTWRITEBYTECODE: '1' }
  });
  assert.equal(result.status, 0, (result.stdout || '') + (result.stderr || ''));
  assert.match(result.stdout, /killfeed_ocr_eval self-test: \d+\/\d+ passed/);
  assert.doesNotMatch(result.stdout, /FAIL:/);
});
