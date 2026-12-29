const test = require('node:test');
const assert = require('node:assert/strict');
const { UiScale } = require('../src/renderer/ui-scale.js');
const { TableUI } = require('../src/renderer/table-ui.js');

function wrap({ scrollWidth, clientWidth, scrollLeft }) {
  return { scrollWidth, clientWidth, scrollLeft };
}
function wheel(overrides = {}) {
  const calls = { prevented: 0 };
  return {
    deltaX: 0,
    deltaY: 0,
    deltaMode: 0,
    shiftKey: false,
    defaultPrevented: false,
    preventDefault() {
      calls.prevented++;
      this.defaultPrevented = true;
    },
    calls,
    ...overrides
  };
}

test('auto-scale lands near 115% at 1440p and 140% at 4K while keeping 1080p at 100%', () => {
  const at = (w, h, z = 1) => UiScale.round(UiScale.fit(w, h, z));
  assert.equal(at(1920, 1080), 1);
  assert.equal(at(1280, 720), 1);
  assert.equal(at(2560, 1440), 1.15);
  assert.ok(at(2560, 1440) >= 1.1 && at(2560, 1440) <= 1.15);
  assert.equal(at(3840, 2160), 1.4);
  assert.ok(at(3840, 2160) >= 1.4 && at(3840, 2160) <= 1.45);
  // The zoom factor multiplies inner CSS size back to screen space, so re-evaluating after a zoom
  // change yields the same target (hysteresis stability).
  const target = UiScale.fit(2560, 1440, 1);
  const afterZoom = UiScale.fit(2560 / target, 1440 / target, target);
  assert.ok(Math.abs(afterZoom - target) < 0.001);
});

test('horizontal wheel scrolls overflowing table wrappers and yields at edges', () => {
  const el = wrap({ scrollWidth: 1400, clientWidth: 1000, scrollLeft: 200 });
  const vertical = wheel({ deltaY: 120 });
  assert.equal(TableUI.handleWheel(el, vertical), true);
  assert.equal(el.scrollLeft, 320);
  assert.equal(vertical.calls.prevented, 1);

  // Trackpad horizontal deltaX works without shift.
  const trackpad = wheel({ deltaX: -50, deltaY: 8 });
  assert.equal(TableUI.handleWheel(el, trackpad), true);
  assert.equal(el.scrollLeft, 270);

  // Shift + vertical wheel scrolls sideways.
  const shift = wheel({ deltaY: 70, shiftKey: true });
  assert.equal(TableUI.handleWheel(el, shift), true);
  assert.equal(el.scrollLeft, 340);

  // At the left/right edge the event is left alone so vertical page scrolling is not trapped.
  el.scrollLeft = 0;
  const leftEdge = wheel({ deltaY: -80 });
  assert.equal(TableUI.handleWheel(el, leftEdge), false);
  assert.equal(leftEdge.calls.prevented, 0);
  el.scrollLeft = 400;
  const rightEdge = wheel({ deltaY: 80 });
  assert.equal(TableUI.handleWheel(el, rightEdge), false);
  assert.equal(rightEdge.calls.prevented, 0);

  // A table without horizontal overflow never consumes the wheel.
  const fits = wrap({ scrollWidth: 800, clientWidth: 1000, scrollLeft: 0 });
  const noOverflow = wheel({ deltaY: 90 });
  assert.equal(TableUI.handleWheel(fits, noOverflow), false);
  assert.equal(noOverflow.calls.prevented, 0);
});

test('delegated wheel listener ignores canvases and already-handled events', () => {
  const listeners = [];
  const root = {
    addEventListener(type, fn, opts) {
      listeners.push([type, fn, opts]);
    },
    removeEventListener() {}
  };
  const off = TableUI.install(root);
  assert.equal(listeners.length, 1);
  assert.equal(listeners[0][0], 'wheel');
  assert.equal(listeners[0][2].passive, false);
  const handler = listeners[0][1];

  const sb = wrap({ scrollWidth: 1500, clientWidth: 900, scrollLeft: 100 });
  const canvas = { closest: sel => (sel.includes('canvas') ? canvas : null) };
  const canvasEvent = wheel({
    deltaY: 100,
    target: { closest: sel => (sel.includes('canvas') ? canvas : sel === '.sb-wrap' ? sb : null) }
  });
  handler(canvasEvent);
  assert.equal(sb.scrollLeft, 100, 'canvas zoom events are left alone');
  assert.equal(canvasEvent.calls.prevented, 0);

  const prevented = wheel({
    deltaY: 100,
    defaultPrevented: true,
    target: { closest: sel => (sel === '.sb-wrap' ? sb : null) }
  });
  handler(prevented);
  assert.equal(sb.scrollLeft, 100, 'defaultPrevented events are ignored');

  const tableEvent = wheel({ deltaY: 100, target: { closest: sel => (sel === '.sb-wrap' ? sb : null) } });
  handler(tableEvent);
  assert.equal(sb.scrollLeft, 200);
  assert.equal(tableEvent.calls.prevented, 1);
  off();
});

test('sorting helpers sort numbers, parse signal displays and keep missing values last', () => {
  assert.equal(TableUI.parseNumber('0.4× normal'), 0.4);
  assert.equal(TableUI.parseNumber('12.5% · 2.0×'), 12.5);
  assert.equal(TableUI.parseNumber('—'), null);
  const rows = [
    { name: 'Alpha', value: 2 },
    { name: 'Bravo', value: null },
    { name: 'Charlie', value: 5 },
    { name: 'Delta', value: 1 }
  ];
  const desc = TableUI.sortRows(rows, { type: 'number', value: r => r.value, dir: -1 });
  assert.deepEqual(
    desc.map(r => r.name),
    ['Charlie', 'Alpha', 'Delta', 'Bravo']
  );
  const asc = TableUI.sortRows(rows, { type: 'number', value: r => r.value, dir: 1 });
  assert.deepEqual(
    asc.map(r => r.name),
    ['Delta', 'Alpha', 'Charlie', 'Bravo']
  );
  const text = TableUI.sortRows(rows, { type: 'text', value: r => r.name, dir: 1 });
  assert.deepEqual(
    text.map(r => r.name),
    ['Alpha', 'Bravo', 'Charlie', 'Delta']
  );
  assert.deepEqual(TableUI.nextSort(null, 'player', 1), { col: 'player', dir: 1 });
  assert.deepEqual(TableUI.nextSort({ col: 'player', dir: 1 }, 'player', 1), { col: 'player', dir: -1 });
  assert.equal(TableUI.ariaSort({ col: 'overall', dir: -1 }, 'overall'), 'descending');
  assert.equal(TableUI.ariaSort({ col: 'overall', dir: 1 }, 'overall'), 'ascending');
  assert.equal(TableUI.ariaSort({ col: 'overall', dir: -1 }, 'player'), 'none');
  assert.equal(TableUI.sortIndicator({ col: 'overall', dir: -1 }, 'overall'), ' ▾');
  assert.equal(TableUI.sortIndicator({ col: 'overall', dir: 1 }, 'overall'), ' ▴');
});
