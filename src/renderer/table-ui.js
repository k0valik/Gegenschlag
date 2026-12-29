'use strict';

// Shared table helpers: horizontal mouse-wheel/trackpad scrolling for `.sb-wrap` tables and the small
// sorting/value helpers used by sortable headers (Integrity table and the Review page roster).
const TableUI = (() => {
  const SCROLL_EDGE = 0.5;

  function wheelDelta(wrap, e) {
    const scale = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? wrap.clientWidth || 600 : 1;
    const dx = (Number(e.deltaX) || 0) * scale;
    const dy = (Number(e.deltaY) || 0) * scale;
    if (Math.abs(dx) > Math.abs(dy)) return dx;
    if (e.shiftKey) return dy || dx;
    return dy;
  }

  // Returns true when the event was consumed for horizontal scrolling. Vertical wheel over an
  // overflowing table scrolls it sideways, but at either edge we leave the event alone so the page
  // (or another scroll container) can still scroll normally.
  function handleWheel(wrap, e) {
    if (!wrap) return false;
    const max = (Number(wrap.scrollWidth) || 0) - (Number(wrap.clientWidth) || 0);
    if (max <= 1) return false;
    const delta = wheelDelta(wrap, e);
    if (!delta) return false;
    const left = Number(wrap.scrollLeft) || 0;
    if (delta < 0 && left <= SCROLL_EDGE) return false;
    if (delta > 0 && left >= max - SCROLL_EDGE) return false;
    if (typeof e.preventDefault === 'function') e.preventDefault();
    wrap.scrollLeft = Math.max(0, Math.min(max, left + delta));
    return true;
  }

  // Delegated listener: skips zoomable canvases (their wheel handlers own the event) and tables that
  // do not overflow. `root` is usually document; returned function removes the listener.
  function install(root) {
    if (!root || typeof root.addEventListener !== 'function') return () => {};
    const onWheel = e => {
      if (e.defaultPrevented) return;
      const target = e.target;
      if (!target || typeof target.closest !== 'function') return;
      if (target.closest('canvas, .zoom-wrap, .radar-layout')) return;
      const wrap = target.closest('.sb-wrap');
      if (!wrap) return;
      handleWheel(wrap, e);
    };
    root.addEventListener('wheel', onWheel, { passive: false });
    return () => root.removeEventListener?.('wheel', onWheel);
  }

  function parseNumber(value) {
    if (typeof value === 'number') return Number.isFinite(value) ? value : null;
    if (value == null) return null;
    const match = String(value)
      .replace(/,/g, '')
      .match(/-?\d+(?:\.\d+)?/);
    if (!match) return null;
    const n = Number(match[0]);
    return Number.isFinite(n) ? n : null;
  }

  function compareValues(a, b, type = 'number', dir = -1) {
    const empty = v => (type === 'number' ? typeof v !== 'number' || !Number.isFinite(v) : v == null || v === '');
    const ea = empty(a),
      eb = empty(b);
    if (ea || eb) return ea && eb ? 0 : ea ? 1 : -1; // missing values always at the bottom
    const c =
      type === 'number' ? Number(a) - Number(b) : String(a).localeCompare(String(b), undefined, { numeric: true, sensitivity: 'base' });
    return dir < 0 ? -c : c;
  }

  function sortRows(rows, { value, dir = -1, type = 'number', tie } = {}) {
    const fallback = typeof tie === 'function' ? tie : () => 0;
    return [...rows].sort((a, b) => compareValues(value(a), value(b), type, dir) || fallback(a, b));
  }

  function nextSort(current, col, defaultDir = -1) {
    if (current?.col === col) return { col, dir: current.dir === -1 ? 1 : -1 };
    return { col, dir: defaultDir };
  }

  function ariaSort(sort, col) {
    if (sort?.col !== col) return 'none';
    return sort.dir < 0 ? 'descending' : 'ascending';
  }

  function sortIndicator(sort, col) {
    if (sort?.col !== col) return '';
    return sort.dir < 0 ? ' ▾' : ' ▴';
  }

  return {
    wheelDelta,
    handleWheel,
    install,
    parseNumber,
    compareValues,
    sortRows,
    nextSort,
    ariaSort,
    sortIndicator
  };
})();

if (typeof document !== 'undefined') TableUI.install(document);
if (typeof module !== 'undefined' && module.exports) module.exports = { TableUI };
