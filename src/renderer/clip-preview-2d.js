/* global api, RadarMaps, radarInfo, radarImage, toPx, RadarDraw, ClipPreviewRender */
'use strict';

// Synchronized 2D radar pane for the Clip Preview modal. Reuses the bundled radar images,
// RadarMaps transforms and (when loaded) the shared RadarDraw primitives from replay-draw.js,
// so its visual language matches the Matches tab 2D replay while staying independent of the
// replay page's global state. Pure model/context helpers are exported for Node tests.
const ClipPreview2D = (() => {
  const DEFAULT_SIZE = 520;
  const TEAM_COLOR = Object.freeze({ CT: '#6ea8ff', T: '#e9b949' });
  const NADE_COLOR = Object.freeze({
    smoke: '#d9dee7',
    flash: '#fff59a',
    he: '#ff6b6b',
    molotov: '#ff9d2e',
    decoy: '#9aa6b5'
  });
  const KILL_LINE_TICKS = 56;
  let mapsPromise = null;
  const imageCache = new Map();

  const clamp = (v, min, max) => Math.min(max, Math.max(min, v));
  const nowSec = options =>
    Number.isFinite(Number(options?.now)) && options?.now !== null
      ? Number(options.now)
      : typeof performance !== 'undefined' && typeof performance.now === 'function'
        ? performance.now() / 1000
        : Date.now() / 1000;

  function rgba(hex, alpha) {
    if (typeof RadarDraw !== 'undefined' && RadarDraw?.rgba) return RadarDraw.rgba(hex, alpha);
    if (typeof globalThis !== 'undefined' && globalThis.RadarDraw?.rgba) return globalThis.RadarDraw.rgba(hex, alpha);
    const m = /^#([0-9a-f]{6})$/i.exec(String(hex || ''));
    if (!m) return `rgba(160,170,184,${clamp(alpha, 0, 1)})`;
    const n = parseInt(m[1], 16);
    return `rgba(${(n >> 16) & 255},${(n >> 8) & 255},${n & 255},${clamp(alpha, 0, 1)})`;
  }

  function sharedDraw() {
    if (typeof RadarDraw !== 'undefined' && RadarDraw) return RadarDraw;
    if (typeof globalThis !== 'undefined' && globalThis.RadarDraw) return globalThis.RadarDraw;
    return null;
  }

  function fillCircle(ctx, x, y, r) {
    const draw = sharedDraw();
    if (draw?.fillCircle) return draw.fillCircle(ctx, x, y, r);
    ctx.beginPath();
    ctx.arc(x, y, Math.max(0, r), 0, Math.PI * 2);
    ctx.fill();
  }

  function fallbackStats(plan) {
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    let minZ = Infinity;
    let count = 0;
    for (const frame of plan?.frames || []) {
      for (const p of frame.players || []) {
        if (![p.x, p.y, p.z].every(Number.isFinite)) continue;
        minX = Math.min(minX, p.x);
        maxX = Math.max(maxX, p.x);
        minY = Math.min(minY, p.y);
        maxY = Math.max(maxY, p.y);
        minZ = Math.min(minZ, p.z);
        count++;
      }
    }
    if (!count) return { x0: -600, x1: 600, y0: -600, y1: 600, floorZ: -4 };
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    const half = clamp(Math.max(maxX - minX, maxY - minY, 700) / 2 + 160, 420, 1600);
    return {
      x0: Math.floor((cx - half) / 64) * 64,
      x1: Math.ceil((cx + half) / 64) * 64,
      y0: Math.floor((cy - half) / 64) * 64,
      y1: Math.ceil((cy + half) / 64) * 64,
      floorZ: Math.round(minZ - 4)
    };
  }

  function statsForPlan(plan, options = {}) {
    if (options.stats) return options.stats;
    try {
      if (typeof ClipPreviewRender !== 'undefined' && ClipPreviewRender?.worldStats) return ClipPreviewRender.worldStats(plan);
      if (typeof globalThis !== 'undefined' && globalThis.ClipPreviewRender?.worldStats) {
        return globalThis.ClipPreviewRender.worldStats(plan);
      }
    } catch {}
    return fallbackStats(plan);
  }

  function loadImage(src, options = {}) {
    if (!src) return Promise.resolve(null);
    if (options.image !== undefined) return Promise.resolve(options.image);
    if (typeof radarImage === 'function') return radarImage(src).catch(() => null);
    if (typeof globalThis !== 'undefined' && typeof globalThis.radarImage === 'function') {
      return globalThis.radarImage(src).catch(() => null);
    }
    if (typeof Image === 'undefined') return Promise.resolve(null);
    if (!imageCache.has(src)) {
      const img = new Image();
      imageCache.set(
        src,
        new Promise(resolve => {
          img.onload = () => resolve(img);
          img.onerror = () => resolve(null);
        })
      );
      img.src = src;
    }
    return imageCache.get(src);
  }

  async function loadMaps(options = {}) {
    if (options.maps) return options.maps;
    if (typeof api !== 'undefined' && typeof api.radarMaps === 'function') {
      if (!mapsPromise) mapsPromise = api.radarMaps().catch(() => null);
      const maps = await mapsPromise;
      if (!maps) mapsPromise = null;
      return maps;
    }
    return null;
  }

  function buildMapContext(plan, info, options = {}) {
    const RadarMapsRef = options.RadarMaps || (typeof RadarMaps !== 'undefined' ? RadarMaps : globalThis?.RadarMaps) || null;
    const mapName = typeof plan?.map === 'string' ? plan.map : '';
    const stats = statsForPlan(plan, options);
    if (!info || !RadarMapsRef) {
      return { info: null, frameInfo: null, image: options.image || null, stats, map: mapName, RadarMaps: RadarMapsRef };
    }
    const key = RadarMapsRef.keyFor(options.maps || null, info, mapName);
    const points = [];
    for (const frame of plan?.frames || []) {
      for (const p of frame.players || []) {
        if ([p.x, p.y, p.z].every(Number.isFinite)) points.push([p.x, p.y, p.z]);
      }
    }
    let room = null;
    if (info.rooms) {
      const best = RadarMapsRef.bestRoom(
        info,
        points.map(p => [p[0], p[1]])
      );
      room = best || null;
    }
    let lower = false;
    if (info.lowerBelow !== undefined && points.length) {
      const avgZ = points.reduce((sum, p) => sum + p[2], 0) / points.length;
      lower = RadarMapsRef.onLower(info, avgZ);
    }
    const frameInfo = RadarMapsRef.frame(info, key, { room, lower });
    return {
      info,
      key,
      frameInfo,
      room,
      roomLabel: room && typeof RadarMapsRef.roomLabel === 'function' ? RadarMapsRef.roomLabel(room) : room || null,
      image: options.image || null,
      stats,
      map: mapName,
      RadarMaps: RadarMapsRef
    };
  }

  // Async context used by the modal: resolves maps.json metadata + the bundled radar image once.
  async function resolveContext(plan, options = {}) {
    let info = options.mapInfo;
    let maps = options.maps || null;
    const RadarMapsRef = options.RadarMaps || (typeof RadarMaps !== 'undefined' ? RadarMaps : globalThis?.RadarMaps) || null;
    if (info === undefined) {
      if (!maps) maps = await loadMaps(options);
      if (maps && RadarMapsRef) info = RadarMapsRef.resolveInfo(maps, plan?.map);
      else if (!maps && typeof radarInfo === 'function') {
        const viaGlobal = radarInfo(plan?.map);
        if (viaGlobal && typeof viaGlobal === 'object') info = viaGlobal;
      }
    }
    const context = buildMapContext(plan, info || null, { ...options, maps });
    if (context.frameInfo?.src && options.image === undefined) {
      context.image = await loadImage(context.frameInfo.src, options);
    }
    return context;
  }

  function buildRadarModel(plan, frame) {
    const players = (frame?.players || [])
      .filter(p => [p.x, p.y].every(Number.isFinite))
      .map(p => ({
        steamid: p.steamid || '',
        name: p.name || '',
        team: p.team || null,
        alive: !!p.alive,
        health: Number.isFinite(Number(p.health)) ? Number(p.health) : 100,
        x: p.x,
        y: p.y,
        z: p.z,
        yaw: Number(p.yaw) || 0,
        isPov: !!p.isPov,
        color: TEAM_COLOR[p.team] || '#b8c0c8'
      }));
    return {
      tick: frame?.tick ?? plan?.clip?.startTick ?? 0,
      timeSec: frame?.timeSec ?? 0,
      map: plan?.map || 'unknown',
      camera: frame?.camera
        ? {
            position: frame.camera.position,
            yaw: Number(frame.camera.yaw) || 0,
            fov: Number(frame.camera.fov) || 90,
            mode: frame.camera.mode || plan?.cameraPlan?.mode || 'pov',
            phase: frame.camera.phase || 'pov',
            phaseIndex: frame.camera.phaseIndex ?? null
          }
        : null,
      players,
      kills: (frame?.markers?.kills || []).map(k => ({
        tick: k.tick,
        attacker: k.attacker || '',
        victim: k.victim || '',
        position: k.position || null,
        attackerPosition: k.attackerPosition || null,
        victimTeam: k.victimTeam || null,
        attackerTeam: k.attackerTeam || null,
        headshot: !!k.headshot
      })),
      tracers: (frame?.markers?.tracers || []).map(t => ({
        origin: t.origin,
        end: t.end,
        steamid: t.steamid || ''
      })),
      nades: (frame?.markers?.grenades || []).map(n => ({ ...n }))
    };
  }

  function makeMapper(context, plan, width, height) {
    const RadarMapsRef = context?.RadarMaps;
    if (context?.frameInfo && RadarMapsRef) {
      const size = Math.min(width, height);
      const ox = (width - size) / 2;
      const oy = (height - size) / 2;
      const radarSize = Number(RadarMapsRef.RADAR_SIZE) || 1024;
      const frameInfo = context.frameInfo;
      return {
        mode: 'radar',
        size,
        ox,
        oy,
        imageRect: [ox, oy, size, size],
        point(x, y) {
          const [rx, ry] = RadarMapsRef.toPixel(frameInfo, x, y);
          return [ox + (rx / radarSize) * size, oy + (ry / radarSize) * size];
        },
        worldRadius(radius, z = 0) {
          const src =
            z && frameInfo.lowerBelow !== undefined && RadarMapsRef.onLower(frameInfo, z) && context.lowerFrameInfo
              ? context.lowerFrameInfo
              : frameInfo;
          const base = src || frameInfo;
          return (radius / Math.max(1e-6, base.scale)) * (size / radarSize);
        }
      };
    }
    const stats = context?.stats || statsForPlan(plan);
    const pad = Math.max(12, Math.min(width, height) * 0.04);
    const spanX = Math.max(1, stats.x1 - stats.x0);
    const spanY = Math.max(1, stats.y1 - stats.y0);
    const scale = Math.min((width - pad * 2) / spanX, (height - pad * 2) / spanY);
    const drawW = spanX * scale;
    const drawH = spanY * scale;
    const ox = (width - drawW) / 2;
    const oy = (height - drawH) / 2;
    return {
      mode: 'schematic',
      size: Math.min(width, height),
      ox,
      oy,
      imageRect: null,
      stats,
      scale,
      point(x, y) {
        return [ox + (x - stats.x0) * scale, oy + (stats.y1 - y) * scale];
      },
      worldRadius(radius) {
        return Math.max(1, radius * scale);
      }
    };
  }

  function findNade(plan, nade, tick) {
    const list = Array.isArray(plan?.events?.nades) ? plan.events.nades : [];
    return (
      list.find(
        n =>
          n &&
          n.type === nade.type &&
          (!nade.thrower || !n.thrower || n.thrower === nade.thrower) &&
          tick >= n.t0 &&
          tick <= n.t1 + (n.effectTicks || 0)
      ) ||
      list.find(n => n && n.type === nade.type && (!nade.thrower || !n.thrower || n.thrower === nade.thrower)) ||
      null
    );
  }

  function drawSchematicBackground(ctx, mapper, width, height) {
    const stats = mapper.stats;
    if (!stats) return;
    ctx.fillStyle = '#0b1624';
    ctx.fillRect(
      mapper.imageRect ? mapper.imageRect[0] : 0,
      mapper.imageRect ? mapper.imageRect[1] : 0,
      mapper.imageRect ? mapper.imageRect[2] : width,
      mapper.imageRect ? mapper.imageRect[3] : height
    );
    ctx.strokeStyle = 'rgba(127,168,216,0.22)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    const step = 256;
    for (let x = stats.x0; x <= stats.x1; x += step) {
      const [x1, y1] = mapper.point(x, stats.y0);
      const [x2, y2] = mapper.point(x, stats.y1);
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
    }
    for (let y = stats.y0; y <= stats.y1; y += step) {
      const [x1, y1] = mapper.point(stats.x0, y);
      const [x2, y2] = mapper.point(stats.x1, y);
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
    }
    ctx.stroke();
    const [bx0, by0] = mapper.point(stats.x0, stats.y1);
    const [bx1, by1] = mapper.point(stats.x1, stats.y0);
    ctx.strokeStyle = 'rgba(141,181,224,0.32)';
    ctx.strokeRect?.(bx0, by0, bx1 - bx0, by1 - by0);
  }

  function drawRadar(ctx, plan, frame, context = {}, options = {}) {
    if (!ctx) return null;
    const width =
      Number(options.width) > 0
        ? Math.round(Number(options.width))
        : Number(ctx.canvas?.width) > 0
          ? Math.round(Number(ctx.canvas.width))
          : DEFAULT_SIZE;
    const height =
      Number(options.height) > 0
        ? Math.round(Number(options.height))
        : Number(ctx.canvas?.height) > 0
          ? Math.round(Number(ctx.canvas.height))
          : DEFAULT_SIZE;
    const mapper = makeMapper(context, plan, width, height);
    const size = mapper.size;
    const m = clamp(size / 420, 0.72, 1.6);
    const now = nowSec(options);
    const draw = sharedDraw();
    const model = buildRadarModel(plan, frame);
    const tick = model.tick;
    const tickrate = Number(plan?.tickrate) || 64;

    ctx.save?.();
    ctx.setTransform?.(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, width, height);
    ctx.fillStyle = '#07101a';
    ctx.fillRect(0, 0, width, height);

    if (mapper.mode === 'radar' && context.image) {
      const [ix, iy, iw, ih] = mapper.imageRect;
      ctx.drawImage?.(context.image, ix, iy, iw, ih);
      if (typeof ctx.createRadialGradient === 'function') {
        const vg = ctx.createRadialGradient(width / 2, height / 2, width * 0.34, width / 2, height / 2, width * 0.75);
        vg.addColorStop(0, 'rgba(6,9,14,0)');
        vg.addColorStop(1, 'rgba(6,9,14,0.52)');
        ctx.fillStyle = vg;
        ctx.fillRect(0, 0, width, height);
      }
    } else if (mapper.mode === 'radar') {
      const [ix, iy, iw, ih] = mapper.imageRect;
      ctx.fillStyle = '#0b1624';
      ctx.fillRect(ix, iy, iw, ih);
      ctx.strokeStyle = 'rgba(127,168,216,0.18)';
      ctx.lineWidth = 1;
      ctx.strokeRect?.(ix + 0.5, iy + 0.5, iw - 1, ih - 1);
    } else {
      drawSchematicBackground(ctx, mapper, width, height);
    }

    // Camera path (sampled) + current frustum cone, mirroring the Matches tab's teal camera read.
    const frames = Array.isArray(plan?.frames) ? plan.frames : [];
    if (frames.length > 1) {
      const stride = Math.max(1, Math.floor(frames.length / 72));
      const path = [];
      for (let i = 0; i < frames.length; i += stride) {
        const pos = frames[i]?.camera?.position;
        if (!Array.isArray(pos)) continue;
        const [x, y] = mapper.point(pos[0], pos[1]);
        if ([x, y].every(Number.isFinite)) path.push([x, y]);
      }
      const lastPos = frames[frames.length - 1]?.camera?.position;
      if (Array.isArray(lastPos)) {
        const [x, y] = mapper.point(lastPos[0], lastPos[1]);
        if ([x, y].every(Number.isFinite)) path.push([x, y]);
      }
      if (path.length > 1) {
        ctx.strokeStyle = '#6ef0d0';
        ctx.globalAlpha = 0.34;
        ctx.lineWidth = 1.2 * m;
        ctx.setLineDash?.([3 * m, 4 * m]);
        ctx.beginPath();
        ctx.moveTo(path[0][0], path[0][1]);
        for (let i = 1; i < path.length; i++) ctx.lineTo(path[i][0], path[i][1]);
        ctx.stroke();
        ctx.setLineDash?.([]);
      }
    }

    // Grenade effects / flights.
    for (const nade of model.nades) {
      const [x, y] = mapper.point(nade.x, nade.y);
      if (![x, y].every(Number.isFinite)) continue;
      const color = NADE_COLOR[nade.type] || '#d0d8e2';
      const effect = nade.phase === 'effect';
      const event = findNade(plan, nade, tick);
      const effectAge = event ? Math.max(0, tick - event.t1) : 0;
      const effectLeft = event ? Math.max(0, event.t1 + (event.effectTicks || 0) - tick) : 0;
      const flightAge = event ? Math.max(0, Math.min(tick, event.t1) - event.t0) : 0;
      const seed = event?.t0 ?? event?.t1 ?? 7;
      if (effect && draw?.drawSmokeCloud && nade.type === 'smoke') {
        draw.drawSmokeCloud(ctx, x, y, mapper.worldRadius(144), effectAge, effectLeft, throttleTeam(plan, nade), seed, now);
      } else if (effect && draw?.drawFire && nade.type === 'molotov') {
        draw.drawFire(ctx, x, y, mapper.worldRadius(120), effectAge, effectLeft, seed, now);
      } else if (nade.type === 'smoke' && effect) {
        ctx.globalAlpha = 0.34;
        ctx.fillStyle = '#c9d1dc';
        fillCircle(ctx, x, y, mapper.worldRadius(144));
        ctx.globalAlpha = 0.8;
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.4 * m;
        ctx.beginPath();
        ctx.arc(x, y, mapper.worldRadius(144), 0, Math.PI * 2);
        ctx.stroke();
      } else if (nade.type === 'molotov' && effect) {
        ctx.globalAlpha = 0.32;
        ctx.fillStyle = '#ff8b3d';
        fillCircle(ctx, x, y, mapper.worldRadius(120));
        ctx.globalAlpha = 0.85;
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.4 * m;
        ctx.beginPath();
        ctx.arc(x, y, mapper.worldRadius(120), 0, Math.PI * 2);
        ctx.stroke();
      } else if (nade.type === 'he' && effect && draw?.drawHePop) {
        draw.drawHePop(ctx, x, y, effectAge, mapper.worldRadius(350), seed);
      } else if (nade.type === 'flash' && effect && draw?.drawFlashPop) {
        if (effectAge <= 32) draw.drawFlashPop(ctx, x, y, effectAge, seed);
      } else {
        const r = (effect ? mapper.worldRadius(nade.type === 'he' ? 160 : 90) : 3.2 * m) * (effect ? 0.7 + 0.3 * (nade.progress || 0) : 1);
        ctx.globalAlpha = effect ? 0.3 : 0.95;
        ctx.fillStyle = color;
        fillCircle(ctx, x, y, r);
        ctx.globalAlpha = 0.85;
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.3 * m;
        ctx.beginPath();
        ctx.arc(x, y, r, 0, Math.PI * 2);
        ctx.stroke();
        if (!effect && flightAge > 0) {
          ctx.globalAlpha = 0.22;
          ctx.strokeStyle = color;
          ctx.beginPath();
          ctx.arc(x, y, r * 1.9, 0, Math.PI * 2);
          ctx.stroke();
        }
      }
      ctx.globalAlpha = 1;
    }

    // Kill lines + death markers, matching the replay's tick-timed drawing.
    for (const kill of plan?.events?.kills || []) {
      const age = tick - Number(kill.tick);
      if (!Number.isFinite(age) || age < 0) continue;
      if (age < KILL_LINE_TICKS && kill.attackerPosition && kill.position && kill.attacker !== kill.victim) {
        const [x0, y0] = mapper.point(kill.attackerPosition[0], kill.attackerPosition[1]);
        const [x1, y1] = mapper.point(kill.position[0], kill.position[1]);
        const kk = age / KILL_LINE_TICKS;
        const c = TEAM_COLOR[kill.attackerTeam] || '#ffffff';
        ctx.globalAlpha = clamp(1 - kk, 0, 1) * 0.85;
        ctx.strokeStyle = kill.headshot ? '#ff5d5d' : c;
        ctx.lineWidth = (3.2 * (1 - kk) + 1) * m;
        ctx.setLineDash?.([8 * m, 5 * m]);
        ctx.lineDashOffset = -age * 1.5;
        ctx.beginPath();
        ctx.moveTo(x0, y0);
        ctx.lineTo(x1, y1);
        ctx.stroke();
        ctx.setLineDash?.([]);
        ctx.lineDashOffset = 0;
        ctx.globalAlpha = 1;
      }
      if (Array.isArray(kill.position) && age < tickrate * 6) {
        const [x, y] = mapper.point(kill.position[0], kill.position[1]);
        if ([x, y].every(Number.isFinite)) {
          if (draw?.drawDeath) {
            ctx.save?.();
            ctx.translate?.(x, y);
            ctx.scale?.(m * 0.72, m * 0.72);
            ctx.translate?.(-x, -y);
            draw.drawDeath(ctx, x, y, age, kill.victimTeam);
            ctx.restore?.();
          } else {
            ctx.globalAlpha = 0.8;
            ctx.strokeStyle = '#ffd7da';
            ctx.lineWidth = 1.8 * m;
            const s = 4 * m;
            ctx.beginPath();
            ctx.moveTo(x - s, y - s);
            ctx.lineTo(x + s, y + s);
            ctx.moveTo(x + s, y - s);
            ctx.lineTo(x - s, y + s);
            ctx.stroke();
            ctx.globalAlpha = 1;
          }
        }
      }
    }

    // Recent kill ring from this frame's markers.
    for (const kill of model.kills) {
      if (!Array.isArray(kill.position)) continue;
      const [x, y] = mapper.point(kill.position[0], kill.position[1]);
      if (![x, y].every(Number.isFinite)) continue;
      ctx.globalAlpha = 0.85;
      ctx.strokeStyle = '#ff6b74';
      ctx.lineWidth = 1.8 * m;
      ctx.beginPath();
      ctx.arc(x, y, 11 * m, 0, Math.PI * 2);
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    // Tracers from this frame.
    for (const tracer of model.tracers) {
      const origin = tracer.origin;
      const end = tracer.end;
      if (!Array.isArray(origin) || !Array.isArray(end)) continue;
      const [x0, y0] = mapper.point(origin[0], origin[1]);
      const [x1, y1] = mapper.point(end[0], end[1]);
      if (![x0, y0, x1, y1].every(Number.isFinite)) continue;
      ctx.globalAlpha = 0.72;
      ctx.strokeStyle = '#ffe6a3';
      ctx.lineWidth = 1.3 * m;
      ctx.beginPath();
      ctx.moveTo(x0, y0);
      ctx.lineTo(x1, y1);
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    // Camera frustum cone + position (current frame).
    const cam = model.camera;
    if (cam && Array.isArray(cam.position)) {
      const [cx, cy] = mapper.point(cam.position[0], cam.position[1]);
      if ([cx, cy].every(Number.isFinite)) {
        const yaw = (-cam.yaw * Math.PI) / 180;
        const fovHalf = (clamp(cam.fov, 20, 160) * Math.PI) / 360;
        const coneR = clamp(size * 0.16, 24, 70);
        ctx.fillStyle = 'rgba(110,240,208,0.16)';
        ctx.strokeStyle = 'rgba(110,240,208,0.55)';
        ctx.lineWidth = 1.1 * m;
        ctx.beginPath();
        ctx.moveTo(cx, cy);
        ctx.lineTo(cx + Math.cos(yaw - fovHalf) * coneR, cy + Math.sin(yaw - fovHalf) * coneR);
        ctx.lineTo(cx + Math.cos(yaw + fovHalf) * coneR, cy + Math.sin(yaw + fovHalf) * coneR);
        ctx.closePath();
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = '#6ef0d0';
        ctx.strokeStyle = '#07101a';
        ctx.lineWidth = 1.3 * m;
        ctx.beginPath();
        ctx.arc(cx, cy, 3.4 * m, 0, Math.PI * 2);
        ctx.fill();
        ctx.stroke();
      }
    }

    // Players: same token language as the Matches tab 2D replay (view cone, shaded disc, notch,
    // health ring, POV halo, stacked labels).
    const labels = [];
    for (const p of model.players) {
      const [x, y] = mapper.point(p.x, p.y);
      if (![x, y].every(Number.isFinite)) continue;
      const margin = 24 * m;
      if (x < -margin || y < -margin || x > width + margin || y > height + margin) continue;
      const color = p.color;
      if (!p.alive) {
        ctx.globalAlpha = 0.45;
        ctx.strokeStyle = color;
        ctx.lineWidth = 1.6 * m;
        const s = 4.2 * m;
        ctx.beginPath();
        ctx.moveTo(x - s, y - s);
        ctx.lineTo(x + s, y + s);
        ctx.moveTo(x + s, y - s);
        ctx.lineTo(x - s, y + s);
        ctx.stroke();
        ctx.globalAlpha = 1;
        continue;
      }
      const a = (-p.yaw * Math.PI) / 180;
      const coneR = 48 * m;
      if (typeof ctx.createRadialGradient === 'function') {
        const cone = ctx.createRadialGradient(x, y, 5 * m, x, y, coneR);
        cone.addColorStop(0, rgba(color, 0.42));
        cone.addColorStop(1, rgba(color, 0));
        ctx.fillStyle = cone;
      } else {
        ctx.fillStyle = rgba(color, 0.18);
      }
      ctx.beginPath();
      ctx.moveTo(x, y);
      ctx.arc(x, y, coneR, a - 0.62, a + 0.62);
      ctx.closePath();
      ctx.fill();

      if (p.isPov) {
        const pk = (now * 1.2) % 1;
        ctx.strokeStyle = `rgba(255,255,255,${0.55 * (1 - pk)})`;
        ctx.lineWidth = 1.6 * m;
        ctx.beginPath();
        ctx.arc(x, y, 12 * m + 9 * m * pk, 0, Math.PI * 2);
        ctx.stroke();
      }

      ctx.shadowColor = '#000a';
      ctx.shadowBlur = 6 * m;
      if (typeof ctx.createRadialGradient === 'function') {
        const body = ctx.createRadialGradient(x - 2 * m, y - 3 * m, 1, x, y, 8 * m);
        body.addColorStop(0, rgba(color, 1));
        body.addColorStop(1, rgba(color, 0.62));
        ctx.fillStyle = body;
      } else {
        ctx.fillStyle = color;
      }
      fillCircle(ctx, x, y, 7.4 * m);
      ctx.shadowBlur = 0;
      ctx.lineWidth = (p.isPov ? 2.1 : 1.4) * m;
      ctx.strokeStyle = p.isPov ? '#ffffff' : '#0a0e16';
      ctx.beginPath();
      ctx.arc(x, y, 7.4 * m, 0, Math.PI * 2);
      ctx.stroke();
      ctx.fillStyle = p.isPov ? '#ffffff' : '#0a0e16';
      ctx.beginPath();
      ctx.moveTo(x + Math.cos(a) * 12 * m, y + Math.sin(a) * 12 * m);
      ctx.lineTo(x + Math.cos(a + 0.55) * 7 * m, y + Math.sin(a + 0.55) * 7 * m);
      ctx.lineTo(x + Math.cos(a - 0.55) * 7 * m, y + Math.sin(a - 0.55) * 7 * m);
      ctx.closePath();
      ctx.fill();

      const hp = clamp(p.health / 100, 0, 1);
      ctx.strokeStyle = 'rgba(10,14,22,0.78)';
      ctx.lineWidth = 2.8 * m;
      ctx.beginPath();
      ctx.arc(x, y, 10.2 * m, 0, Math.PI * 2);
      ctx.stroke();
      ctx.strokeStyle = hp > 0.6 ? '#45d483' : hp > 0.3 ? '#f5c344' : '#ff4d63';
      ctx.lineWidth = 2 * m;
      ctx.beginPath();
      ctx.arc(x, y, 10.2 * m, -Math.PI / 2, -Math.PI / 2 + Math.PI * 2 * hp);
      ctx.stroke();

      const label = (p.name || '').slice(0, p.isPov ? 16 : 12);
      if (label) labels.push({ x, y, label, color: p.isPov ? '#ffffff' : color, pov: p.isPov });
    }

    if (options.showLabels !== false && labels.length) {
      labels.sort((a, b) => Number(b.pov) - Number(a.pov) || b.y - a.y);
      ctx.font = `600 ${9.4 * m}px "Segoe UI", system-ui, sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'alphabetic';
      const placed = [];
      for (const l of labels) {
        const w = (ctx.measureText ? ctx.measureText(l.label).width : l.label.length * 5) + 8 * m;
        const h = 12 * m;
        let top = l.y - 21 * m;
        for (let i = 0; i < 5 && placed.some(r => l.x - w / 2 < r.x + r.w && l.x + w / 2 > r.x && top < r.y + h && top + h > r.y); i++) {
          top -= 12 * m;
        }
        placed.push({ x: l.x - w / 2, y: top, w, h });
        ctx.globalAlpha = 0.82;
        ctx.fillStyle = '#0a0e16';
        if (typeof ctx.roundRect === 'function') {
          ctx.beginPath();
          ctx.roundRect(l.x - w / 2, top, w, h, 3 * m);
          ctx.fill();
        } else {
          ctx.fillRect(l.x - w / 2, top, w, h);
        }
        ctx.globalAlpha = 1;
        ctx.fillStyle = l.color;
        ctx.fillText(l.label, l.x, top + h - 3 * m);
      }
    }

    // Subtle frame border + caption pill so the map reads as a secondary orientation pane.
    ctx.globalAlpha = 1;
    ctx.strokeStyle = 'rgba(127,168,216,0.28)';
    ctx.lineWidth = 1;
    ctx.strokeRect?.(0.5, 0.5, width - 1, height - 1);
    ctx.restore?.();
    return {
      width,
      height,
      mode: mapper.mode,
      map: context.map || plan?.map || 'unknown',
      hasImage: !!(mapper.mode === 'radar' && context.image),
      tick: model.tick,
      players: model.players.length
    };
  }

  function throttleTeam(plan, nade) {
    const thrower = nade.thrower;
    if (!thrower) return 'T';
    const entry = (plan?.players || []).find(p => p.steamid === thrower);
    return entry?.team || 'T';
  }

  return {
    DEFAULT_SIZE,
    TEAM_COLOR,
    NADE_COLOR,
    fallbackStats,
    buildMapContext,
    resolveContext,
    buildRadarModel,
    makeMapper,
    drawRadar
  };
})();
if (typeof module !== 'undefined' && module.exports) module.exports = ClipPreview2D;
