'use strict';

// Interface scaling math shared by app.js (applyScale) and themes.js (current scale label).
// The layout is designed for 1920 × 1000 (1080p maximized). Bigger windows get a moderate zoom so
// text and charts stay readable without wasting space: the square root of the proportional fit
// keeps 1080p at 100%, 2560 × 1440 near 115% and 3840 × 2160 near 140%.
const UiScale = (() => {
  const BASE_W = 1920;
  const BASE_H = 1000;
  const MIN = 1;
  const MAX = 2;
  const STEP = 0.05;

  // `zoom` is the current Electron zoom factor: innerWidth/innerHeight are CSS pixels at that zoom,
  // so multiplying by it recovers the screen-space size used to pick the next scale.
  function fit(width, height, zoom = 1) {
    const z = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
    const w = Math.max(0, Number(width) || 0);
    const h = Math.max(0, Number(height) || 0);
    if (!w || !h) return MIN;
    const proportional = Math.min((w * z) / BASE_W, (h * z) / BASE_H);
    const raw = Math.sqrt(Math.max(0, proportional));
    return Math.max(MIN, Math.min(MAX, raw));
  }

  function round(fitValue) {
    return Number((Math.round(fitValue / STEP) * STEP).toFixed(2));
  }

  function percent(zoom) {
    const z = Number.isFinite(zoom) && zoom > 0 ? zoom : 1;
    return Math.round(z * 100);
  }

  return { BASE_W, BASE_H, MIN, MAX, STEP, fit, round, percent };
})();

if (typeof module !== 'undefined' && module.exports) module.exports = { UiScale };
