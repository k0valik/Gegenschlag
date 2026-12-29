const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { quoteFfmpegFilterPath } = require('../src/lib/share');

test('FFmpeg filtergraph path quoting covers POSIX, Windows, separators, spaces, quotes, colons and Unicode', () => {
  assert.equal(quoteFfmpegFilterPath('/tmp/My Clips/a.mp4'), String.raw`'/tmp/My Clips/a.mp4'`);
  assert.equal(quoteFfmpegFilterPath("C:\\Users\\Árvíz\\My Fonts\\it's.ttf"), String.raw`'C\:/Users/Árvíz/My Fonts/it\'\''s.ttf'`);
  assert.equal(quoteFfmpegFilterPath('\\\\server\\share\\a:b.ttf'), String.raw`'//server/share/a\:b.ttf'`);
  assert.equal(quoteFfmpegFilterPath("/tmp/a\\b/it's.txt"), String.raw`'/tmp/a\\b/it\'\''s.txt'`);
  assert.equal(quoteFfmpegFilterPath('/tmp/a:b/file'), String.raw`'/tmp/a\:b/file'`);
  assert.equal(quoteFfmpegFilterPath('/tmp/a\nb'), `'/tmp/a\nb'`);
  assert.equal(quoteFfmpegFilterPath('C:\\Users/Name/Fonts\\a.ttf'), String.raw`'C\:/Users/Name/Fonts/a.ttf'`);
  assert.equal(quoteFfmpegFilterPath("a'b'c"), String.raw`'a\'\''b\'\''c'`);
  assert.equal(quoteFfmpegFilterPath('/tmp/Árvíztűrő♿.ttf'), `'/tmp/Árvíztűrő♿.ttf'`);
});

function systemFfmpeg() {
  const version = spawnSync('ffmpeg', ['-version'], { encoding: 'utf8', windowsHide: true });
  if (version.error || version.status !== 0) return null;
  return 'ffmpeg';
}

function systemFont() {
  const candidates =
    process.platform === 'win32'
      ? ['segoeuib.ttf', 'arialbd.ttf'].map(name => path.join(process.env.WINDIR || 'C:\\Windows', 'Fonts', name))
      : [
          '/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf',
          '/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf',
          '/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf',
          '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf'
        ];
  return candidates.find(file => fs.existsSync(file)) || null;
}

test('FFmpeg drawtext accepts the quoted hostile textfile path in practice', t => {
  const bin = systemFfmpeg();
  const font = systemFont();
  if (!bin) {
    t.skip('no system ffmpeg');
    return;
  }
  if (!font) {
    t.skip('no test font found for drawtext');
    return;
  }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'gegenschlag-share-quote-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const name = process.platform === 'win32' ? "it's Árvíz + space.txt" : "it's : \\ ,;[brackets]\nÁrvíztűrő♿.txt";
  const textfile = path.join(dir, name);
  fs.writeFileSync(textfile, 'HELLO');
  const script = path.join(dir, 'graph.txt');
  fs.writeFileSync(
    script,
    `[0:v]drawtext=fontfile=${quoteFfmpegFilterPath(font)}:textfile=${quoteFfmpegFilterPath(textfile)}:fontsize=20:fontcolor=white[out]`
  );
  const output = path.join(dir, 'out.png');
  const result = spawnSync(
    bin,
    [
      '-y',
      '-hide_banner',
      '-loglevel',
      'error',
      '-f',
      'lavfi',
      '-i',
      'color=c=black:s=128x64:d=0.1',
      '-filter_complex_script',
      script,
      '-map',
      '[out]',
      '-frames:v',
      '1',
      output
    ],
    { encoding: 'utf8', windowsHide: true }
  );
  assert.equal(result.status, 0, result.stderr || 'ffmpeg failed');
  assert.ok(fs.existsSync(output) && fs.statSync(output).size > 100, 'drawtext rendered an output image');
});
