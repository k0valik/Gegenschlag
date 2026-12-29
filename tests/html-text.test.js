const test = require('node:test');
const assert = require('node:assert/strict');
const { htmlToText, htmlToLines } = require('../src/lib/htmlText');
const { buildItems } = require('../src/lib/inventory');

test('htmlToText handles nested, uppercase, malformed markup, comments, attributes and entities once', () => {
  assert.equal(htmlToText('<B>Bold</B> and <I>italic</I>'), 'Bold and italic');
  assert.equal(htmlToText('<DIV>one</DIV><DIV>two</DIV>'), 'one two');
  assert.equal(htmlToText('<div><span>nested</span><br>line</div>'), 'nested line');
  assert.equal(htmlToText('<!-- <b>hidden</b> -->visible <!-- x --> text'), 'visible text');
  assert.equal(htmlToText('<div data-note="a > b > c" title="x > y">text</div>'), 'text');
  assert.equal(htmlToText('a < b and c > d'), 'a < b and c > d');
  assert.equal(htmlToText('<div>broken <b>bold <i>italic</div> tail'), 'broken bold italic tail');
  assert.equal(htmlToText('&lt;script&gt;not a tag&lt;/script&gt;'), '<script>not a tag</script>');
  assert.equal(htmlToText('&amp;lt;double&amp;gt;'), '&lt;double&gt;');
  assert.equal(htmlToText('A&nbsp;&amp;&nbsp;B &quot;quoted&quot; &#x26; &#39;single&#39; &mdash; end'), `A & B "quoted" & 'single' — end`);
  assert.equal(htmlToText('<script>evil()</script><style>.x{}</style>Visible'), 'Visible');
  assert.equal(htmlToText('  lots \n\t of   whitespace  '), 'lots of whitespace');
  assert.equal(htmlToText(null), '');
  assert.equal(htmlToText(undefined), '');
});

test('htmlToLines breaks at br/block boundaries and decodes entities once', () => {
  assert.deepEqual(htmlToLines('<div>one</div><div>two</div>'), ['one', 'two']);
  assert.deepEqual(htmlToLines('one<br>two<br/>three'), ['one', 'two', 'three']);
  assert.deepEqual(htmlToLines('<p>a</p><!-- c --><UL><LI>b</LI></UL>'), ['a', 'b']);
  assert.deepEqual(htmlToLines('<DIV>A &amp; B</DIV><DIV>C &lt;D&gt;</DIV>'), ['A & B', 'C <D>']);
  assert.deepEqual(htmlToLines('<div>broken <b>bold</div>tail'), ['broken bold', 'tail']);
  assert.deepEqual(htmlToLines('   '), []);
});

test('inventory sticker captions and name tags use parser-backed text with single entity decoding', () => {
  const inventory = {
    assets: [{ assetid: '1', classid: '1', instanceid: '1', amount: 1 }],
    props: [],
    descriptions: [
      {
        classid: '1',
        instanceid: '1',
        name: 'AK-47 | Parser Test',
        market_hash_name: 'AK-47 | Parser Test',
        descriptions: [
          {
            name: 'sticker_info',
            value: '<div><b>Sticker:</b> A &amp; B, C &lt;tag&gt; &#39;Q&#39;, D &amp;lt;script&amp;gt;</div>'
          }
        ],
        fraudwarnings: ["<!-- note --><b>Name Tag:</b> ''Hello &amp; &lt;World&gt;''", '<i>Not a name tag</i>']
      }
    ]
  };
  const [row] = buildItems(inventory);
  assert.deepEqual(row.stickers, ['Sticker | A & B', "Sticker | C <tag> 'Q'", 'Sticker | D &lt;script&gt;']);
  assert.equal(row.nameTag, 'Hello & <World>');
});

test('inventory sticker picture titles decode entities and malformed captions fall back cleanly', () => {
  const inventory = {
    assets: [{ assetid: '2', classid: '2', instanceid: '2', amount: 1 }],
    props: [],
    descriptions: [
      {
        classid: '2',
        instanceid: '2',
        name: 'M4A4 | Picture Test',
        market_hash_name: 'M4A4 | Picture Test',
        descriptions: [
          {
            name: 'keychain_info',
            value: '<img src="https://example.invalid/x.png" title="Charm: A &amp; B &lt;D&gt;"><div>Text fallback</div>'
          }
        ],
        fraudwarnings: ['<div>Name Tag: <span>multi</span> <br> line</div>']
      }
    ]
  };
  const [row] = buildItems(inventory);
  assert.deepEqual(row.stickers, ['Charm | A & B <D>']);
  assert.equal(row.applied[0].img, 'https://example.invalid/x.png');
  assert.equal(row.nameTag, 'multi line');
});
