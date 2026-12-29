// Deterministic software 3D blockout renderer for ClipPreview plans. Emits standalone SVG frames
// (no DOM/Canvas/WebGL/GPU dependency) that work in Node tests and as a fallback, plus a fast
// Canvas 2D live viewport path that shares the same scene/projection/occlusion math. Covers the
// full clip window with a perspective camera view, depth-aware player silhouettes, wall occlusion
// dimming and event markers.
const ClipPreviewRender = (() => {
  const DEFAULT_WIDTH = 720;
  const DEFAULT_HEIGHT = 405;
  const TEAM_COLORS = Object.freeze({ T: '#e6a23c', CT: '#4f9de8', unknown: '#a0aab8' });
  const NADE_COLORS = Object.freeze({
    smoke: '#b8c0c8',
    flash: '#ffe066',
    he: '#ff6b4a',
    molotov: '#ff8b3d',
    decoy: '#7aa7ff'
  });
  const MIN_NEAR = 4;
  const MAX_MESH_TRIANGLES = 1200;
  const MESH_LIGHT = (() => {
    const v = [0.35, -0.45, 0.82];
    const len = Math.hypot(v[0], v[1], v[2]) || 1;
    return [v[0] / len, v[1] / len, v[2] / len];
  })();
  const DEFAULT_TRIANGLE_RGB = [69, 97, 127];
  const SYNTHETIC_WALL_HEIGHT = 260;
  const SYNTHETIC_BOX_RGB = [57, 81, 108];
  const PLAYER_HEIGHT = 72;
  const PLAYER_SHOULDER_Z = 55;
  const PLAYER_HEAD_Z = 65;
  const PLAYER_WIDTH = 18;
  const PLAYER_HEAD_RADIUS = 6.5;
  const GRID_STEP = 128;
  const triangleCache = new WeakMap();

  const clamp = (v, min, max) => Math.min(max, Math.max(min, v));
  const round = (v, digits = 1) => {
    const f = 10 ** digits;
    return Math.round(v * f) / f;
  };
  const esc = value =>
    String(value ?? '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  const rad = deg => (deg * Math.PI) / 180;

  function sub(a, b) {
    return [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
  }
  function dot(a, b) {
    return a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
  }
  function cross(a, b) {
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
  }
  function normalize(v) {
    const len = Math.hypot(v[0], v[1], v[2]) || 1;
    return [v[0] / len, v[1] / len, v[2] / len];
  }

  function colorToRgb(color) {
    if (Array.isArray(color) && color.length >= 3) {
      const rgb = color.slice(0, 3).map(Number);
      if (rgb.every(Number.isFinite)) return rgb.map(v => clamp(v, 0, 255));
      return null;
    }
    if (typeof color !== 'string') return null;
    const match = /^#([0-9a-f]{6})$/i.exec(color.trim());
    if (!match) return null;
    const n = parseInt(match[1], 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  }

  function rgbToHex(rgb) {
    const byte = value =>
      clamp(Math.round(Number(value) || 0), 0, 255)
        .toString(16)
        .padStart(2, '0');
    return `#${byte(rgb[0])}${byte(rgb[1])}${byte(rgb[2])}`;
  }

  function validPoint(point) {
    return (
      Array.isArray(point) &&
      point.length >= 3 &&
      Number.isFinite(Number(point[0])) &&
      Number.isFinite(Number(point[1])) &&
      Number.isFinite(Number(point[2]))
    );
  }

  function normalizeTriangle(tri) {
    let rawPoints = null;
    let rawColor = null;
    let rawNormal = null;
    if (Array.isArray(tri)) {
      rawPoints = tri;
    } else if (tri && typeof tri === 'object') {
      rawPoints = tri.points || tri.vertices || tri.v || null;
      rawColor = tri.color ?? null;
      rawNormal = tri.normal ?? null;
    }
    if (!Array.isArray(rawPoints) || rawPoints.length !== 3 || !rawPoints.every(validPoint)) return null;
    const points = rawPoints.map(p => [Number(p[0]), Number(p[1]), Number(p[2])]);
    let normal = null;
    if (Array.isArray(rawNormal) && rawNormal.length >= 3) {
      const n = rawNormal.slice(0, 3).map(Number);
      if (n.every(Number.isFinite)) normal = normalize(n);
    }
    return { points, color: colorToRgb(rawColor), normal };
  }

  // Accepts plain `[[x,y,z],...]` triangles (older/custom providers) and richer
  // `{ points, color, normal }` entries from the local map.bin provider. The renderer caps the
  // triangle list deterministically so a huge mesh can never blow up frame generation.
  function triangleList(blockout) {
    const raw = Array.isArray(blockout?.triangles) ? blockout.triangles : null;
    if (!raw || !raw.length) return [];
    const cached = triangleCache.get(raw);
    if (cached) return cached;
    const count = Math.min(raw.length, MAX_MESH_TRIANGLES);
    const out = [];
    for (let i = 0; i < count; i++) {
      const index = count === raw.length ? i : Math.floor((i * raw.length) / count);
      const tri = normalizeTriangle(raw[index]);
      if (tri) out.push(tri);
    }
    triangleCache.set(raw, out);
    return out;
  }

  function shadeTriangle(tri) {
    const rgb = tri.color || DEFAULT_TRIANGLE_RGB;
    let intensity = 0.78;
    if (tri.normal) {
      const ndl = Math.abs(dot(tri.normal, MESH_LIGHT));
      intensity = 0.55 + 0.45 * clamp(ndl, 0, 1);
    }
    return rgbToHex([rgb[0] * intensity, rgb[1] * intensity, rgb[2] * intensity]);
  }

  function makeProjector(camera, width, height) {
    const pos = Array.isArray(camera?.position) ? camera.position : [0, 0, 64];
    const yaw = rad(Number(camera?.yaw) || 0);
    const pitch = rad(Number(camera?.pitch) || 0);
    const fov = clamp(Number(camera?.fov) || 90, 20, 160);
    const forward = [Math.cos(pitch) * Math.cos(yaw), Math.cos(pitch) * Math.sin(yaw), -Math.sin(pitch)];
    let right = cross(forward, [0, 0, 1]);
    if (Math.hypot(right[0], right[1], right[2]) < 1e-6) right = [1, 0, 0];
    else right = normalize(right);
    const up = normalize(cross(right, forward));
    const focal = width / 2 / Math.tan(rad(fov) / 2);
    const cx = width / 2;
    const cy = height / 2;
    const toCam = p => {
      const rel = sub(p, pos);
      return { x: dot(rel, right), y: dot(rel, up), z: dot(rel, forward) };
    };
    const projectCam = c => {
      if (c.z < MIN_NEAR) return null;
      return { x: cx + (c.x / c.z) * focal, y: cy - (c.y / c.z) * focal, z: c.z };
    };
    const project = p => projectCam(toCam(p));
    const projectSegment = (a, b) => {
      let ca = toCam(a);
      let cb = toCam(b);
      if (ca.z < MIN_NEAR && cb.z < MIN_NEAR) return null;
      if (ca.z < MIN_NEAR) {
        const t = (MIN_NEAR - ca.z) / (cb.z - ca.z);
        ca = { x: ca.x + (cb.x - ca.x) * t, y: ca.y + (cb.y - ca.y) * t, z: MIN_NEAR };
      } else if (cb.z < MIN_NEAR) {
        const t = (MIN_NEAR - cb.z) / (ca.z - cb.z);
        cb = { x: cb.x + (ca.x - cb.x) * t, y: cb.y + (ca.y - cb.y) * t, z: MIN_NEAR };
      }
      const pa = projectCam(ca);
      const pb = projectCam(cb);
      if (!pa || !pb) return null;
      return [pa, pb];
    };
    const projectPolygon = points => {
      const camPoints = points.map(toCam);
      const clipped = [];
      for (let i = 0; i < camPoints.length; i++) {
        const cur = camPoints[i];
        const next = camPoints[(i + 1) % camPoints.length];
        const curIn = cur.z >= MIN_NEAR;
        const nextIn = next.z >= MIN_NEAR;
        if (curIn) clipped.push(cur);
        if (curIn !== nextIn) {
          const t = (MIN_NEAR - cur.z) / (next.z - cur.z);
          clipped.push({
            x: cur.x + (next.x - cur.x) * t,
            y: cur.y + (next.y - cur.y) * t,
            z: MIN_NEAR
          });
        }
      }
      if (clipped.length < 3) return null;
      const projected = clipped.map(projectCam).filter(Boolean);
      return projected.length >= 3 ? projected : null;
    };
    return { pos, forward, right, up, focal, cx, cy, project, projectSegment, projectPolygon, toCam };
  }

  function worldStats(plan) {
    let minX = Infinity;
    let minY = Infinity;
    let minZ = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    let maxZ = -Infinity;
    let count = 0;
    const add = (x, y, z) => {
      if (![x, y, z].every(Number.isFinite)) return;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (z < minZ) minZ = z;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
      if (z > maxZ) maxZ = z;
      count++;
    };
    for (const frame of plan.frames || []) {
      for (const p of frame.players || []) add(p.x, p.y, p.z);
      if (frame.camera?.position) add(frame.camera.position[0], frame.camera.position[1], frame.camera.position[2]);
      for (const marker of frame.markers?.kills || []) {
        if (marker.position) add(marker.position[0], marker.position[1], marker.position[2]);
      }
    }
    if (!count) {
      minX = -400;
      maxX = 400;
      minY = -400;
      maxY = 400;
      minZ = 0;
      maxZ = 128;
    }
    const floorZ = round(minZ - 4, 0);
    const spanX = maxX - minX;
    const spanY = maxY - minY;
    const cx = (minX + maxX) / 2;
    const cy = (minY + maxY) / 2;
    const half = clamp(Math.max(spanX, spanY, 700) / 2 + 260, 500, 1600);
    const snap = 64;
    return {
      minX,
      maxX,
      minY,
      maxY,
      minZ,
      maxZ,
      floorZ,
      x0: Math.floor((cx - half) / snap) * snap,
      x1: Math.ceil((cx + half) / snap) * snap,
      y0: Math.floor((cy - half) / snap) * snap,
      y1: Math.ceil((cy + half) / snap) * snap
    };
  }

  // Distinct floor heights in the synthetic blockout so multi-level maps (Nuke, Vertigo) do not
  // draw every player floating above one global plane. Real meshes use their own floor geometry.
  function syntheticFloorLevels(plan, stats) {
    const levels = [];
    for (const frame of plan?.frames || []) {
      for (const p of frame?.players || []) {
        const z = Number(p?.z);
        if (!Number.isFinite(z)) continue;
        let cluster = levels.find(level => Math.abs(level.min - z) <= 96);
        if (!cluster) {
          cluster = { min: z, max: z };
          levels.push(cluster);
        } else {
          cluster.min = Math.min(cluster.min, z);
          cluster.max = Math.max(cluster.max, z);
        }
      }
    }
    if (!levels.length) return [stats.floorZ];
    const out = [...new Set(levels.map(level => Math.round(level.min - 4)))].sort((a, b) => a - b);
    return out.length ? out.slice(0, 3) : [stats.floorZ];
  }

  // Map/mesh provider seam: the local MVP starts from the deterministic synthetic blockout.
  // A future local CS2 map provider can be passed as options.mapProvider/{resolve} without
  // touching the frame/camera/renderer code. No game assets are bundled or downloaded here.
  function syntheticMapProvider(_plan, { stats } = {}) {
    return {
      kind: 'synthetic',
      label: 'Synthetic blockout',
      stats,
      walls: null
    };
  }

  function resolveMapBlockout(plan, { stats = null, width = DEFAULT_WIDTH, height = DEFAULT_HEIGHT, mapProvider = null } = {}) {
    const baseStats = stats || worldStats(plan);
    let provided = null;
    try {
      if (typeof mapProvider === 'function') provided = mapProvider(plan, { stats: baseStats, width, height });
      else if (mapProvider && typeof mapProvider.resolve === 'function') {
        provided = mapProvider.resolve(plan, { stats: baseStats, width, height });
      }
    } catch {
      provided = null;
    }
    const fallback = syntheticMapProvider(plan, { stats: baseStats, width, height });
    if (!provided || typeof provided !== 'object' || Array.isArray(provided)) return fallback;
    return {
      ...fallback,
      ...provided,
      kind: typeof provided.kind === 'string' ? provided.kind : fallback.kind,
      label: typeof provided.label === 'string' ? provided.label : fallback.label,
      stats: provided.stats && typeof provided.stats === 'object' ? { ...baseStats, ...provided.stats } : baseStats,
      walls: Array.isArray(provided.walls) ? provided.walls : fallback.walls
    };
  }

  function hashString(value) {
    let hash = 2166136261;
    const str = String(value ?? '');
    for (let i = 0; i < str.length; i++) {
      hash ^= str.charCodeAt(i);
      hash = Math.imul(hash, 16777619);
    }
    return hash >>> 0;
  }

  // Deterministic cover blocks for the synthetic blockout: enough vertical geometry to read depth
  // and occlusion before a local map.bin mesh is available. Clearly approximate, never persisted.
  function syntheticCoverBoxes(plan, stats) {
    const width = Math.max(1, stats.x1 - stats.x0);
    const height = Math.max(1, stats.y1 - stats.y0);
    let seed = hashString(`${plan?.map || 'unknown'}|${stats.x0}|${stats.y0}`);
    const rand = () => {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      return seed / 4294967296;
    };
    const templates = [
      [0.16, 0.62, 0.12, 0.09, 150],
      [0.68, 0.24, 0.13, 0.1, 180],
      [0.43, 0.79, 0.1, 0.08, 130],
      [0.84, 0.66, 0.08, 0.11, 160],
      [0.27, 0.2, 0.08, 0.09, 120]
    ];
    const z0 = stats.floorZ;
    const boxes = [];
    for (const [fx, fy, fw, fd, bh] of templates) {
      const jx = (rand() - 0.5) * 0.035;
      const jy = (rand() - 0.5) * 0.035;
      const bw = Math.max(48, width * fw * (0.9 + rand() * 0.2));
      const bd = Math.max(48, height * fd * (0.9 + rand() * 0.2));
      const cx = stats.x0 + (fx + jx) * width;
      const cy = stats.y0 + (fy + jy) * height;
      boxes.push({
        x0: cx - bw / 2,
        x1: cx + bw / 2,
        y0: cy - bd / 2,
        y1: cy + bd / 2,
        z0,
        z1: z0 + bh
      });
    }
    return boxes;
  }

  function boxFaces(box) {
    const { x0, x1, y0, y1, z0, z1 } = box;
    return [
      {
        normal: [0, -1, 0],
        points: [
          [x0, y0, z0],
          [x1, y0, z0],
          [x1, y0, z1],
          [x0, y0, z1]
        ]
      },
      {
        normal: [0, 1, 0],
        points: [
          [x1, y1, z0],
          [x0, y1, z0],
          [x0, y1, z1],
          [x1, y1, z1]
        ]
      },
      {
        normal: [-1, 0, 0],
        points: [
          [x0, y1, z0],
          [x0, y0, z0],
          [x0, y0, z1],
          [x0, y1, z1]
        ]
      },
      {
        normal: [1, 0, 0],
        points: [
          [x1, y0, z0],
          [x1, y1, z0],
          [x1, y1, z1],
          [x1, y0, z1]
        ]
      },
      {
        normal: [0, 0, 1],
        points: [
          [x0, y0, z1],
          [x1, y0, z1],
          [x1, y1, z1],
          [x0, y1, z1]
        ]
      }
    ];
  }

  function prepareScene(plan, options = {}) {
    const stats = options.stats || worldStats(plan);
    const blockout = options.blockout || resolveMapBlockout(plan, { ...options, stats });
    const normalizedTriangles = triangleList(blockout);
    const hasMesh = normalizedTriangles.length > 0;
    const meshTriangles = normalizedTriangles.map(tri => {
      let minX = Infinity;
      let minY = Infinity;
      let minZ = Infinity;
      let maxX = -Infinity;
      let maxY = -Infinity;
      let maxZ = -Infinity;
      for (const p of tri.points) {
        if (p[0] < minX) minX = p[0];
        if (p[1] < minY) minY = p[1];
        if (p[2] < minZ) minZ = p[2];
        if (p[0] > maxX) maxX = p[0];
        if (p[1] > maxY) maxY = p[1];
        if (p[2] > maxZ) maxZ = p[2];
      }
      return {
        points: tri.points,
        fill: shadeTriangle(tri),
        minX,
        maxX,
        minY,
        maxY,
        minZ,
        maxZ
      };
    });
    const wallHeight = Number.isFinite(Number(blockout.wallHeight)) ? Number(blockout.wallHeight) : SYNTHETIC_WALL_HEIGHT;
    let walls;
    if (Array.isArray(blockout.walls)) walls = blockout.walls;
    else if (hasMesh) walls = [];
    else
      walls = [
        [
          [stats.x0, stats.y0],
          [stats.x1, stats.y0]
        ],
        [
          [stats.x1, stats.y0],
          [stats.x1, stats.y1]
        ],
        [
          [stats.x1, stats.y1],
          [stats.x0, stats.y1]
        ],
        [
          [stats.x0, stats.y1],
          [stats.x0, stats.y0]
        ]
      ];
    const customWalls = Array.isArray(blockout.walls) && blockout.walls.length > 0;
    const syntheticBoxes = !hasMesh && !customWalls ? syntheticCoverBoxes(plan, stats) : [];
    const floorLevels = hasMesh ? [] : syntheticFloorLevels(plan, stats);
    const occluderBoxes = syntheticBoxes.map(box => ({ ...box }));
    for (const wall of customWalls ? walls : []) {
      if (!Array.isArray(wall) || wall.length < 2) continue;
      const a = wall[0];
      const b = wall[1];
      if (!Array.isArray(a) || !Array.isArray(b)) continue;
      occluderBoxes.push({
        x0: Math.min(a[0], b[0]),
        x1: Math.max(a[0], b[0]),
        y0: Math.min(a[1], b[1]),
        y1: Math.max(a[1], b[1]),
        z0: stats.floorZ,
        z1: stats.floorZ + wallHeight,
        thin: true
      });
    }
    return {
      stats,
      blockout,
      hasMesh,
      meshTriangles,
      wallHeight,
      walls,
      syntheticBoxes,
      occluderBoxes,
      floorLevels,
      floorZ: stats.floorZ
    };
  }

  function segmentIntersectsAabb(p0, p1, minX, maxX, minY, maxY, minZ, maxZ) {
    let tmin = 0.0005;
    let tmax = 0.9995;
    const axes = [
      [p0[0], p1[0] - p0[0], minX, maxX],
      [p0[1], p1[1] - p0[1], minY, maxY],
      [p0[2], p1[2] - p0[2], minZ, maxZ]
    ];
    for (const [origin, delta, min, max] of axes) {
      if (Math.abs(delta) < 1e-9) {
        if (origin < min || origin > max) return false;
        continue;
      }
      let t1 = (min - origin) / delta;
      let t2 = (max - origin) / delta;
      if (t1 > t2) [t1, t2] = [t2, t1];
      if (t1 > tmin) tmin = t1;
      if (t2 < tmax) tmax = t2;
      if (tmin > tmax) return false;
    }
    return true;
  }

  function segmentIntersectsTriangle(p0, p1, tri) {
    if (!segmentIntersectsAabb(p0, p1, tri.minX, tri.maxX, tri.minY, tri.maxY, tri.minZ, tri.maxZ)) return false;
    const dir = sub(p1, p0);
    const a = tri.points[0];
    const b = tri.points[1];
    const c = tri.points[2];
    const edge1 = sub(b, a);
    const edge2 = sub(c, a);
    const h = cross(dir, edge2);
    const det = dot(edge1, h);
    if (Math.abs(det) < 1e-8) return false;
    const inv = 1 / det;
    const s = sub(p0, a);
    const u = inv * dot(s, h);
    if (u < 0 || u > 1) return false;
    const q = cross(s, edge1);
    const v = inv * dot(dir, q);
    if (v < 0 || u + v > 1) return false;
    const t = inv * dot(edge2, q);
    return t > 0.001 && t < 0.999;
  }

  function segmentIntersectsBox(p0, p1, box) {
    return segmentIntersectsAabb(p0, p1, box.x0, box.x1, box.y0, box.y1, box.z0, box.z1);
  }

  function isOccluded(scene, origin, target) {
    for (const tri of scene.meshTriangles) {
      if (segmentIntersectsTriangle(origin, target, tri)) return true;
    }
    for (const box of scene.occluderBoxes) {
      if (segmentIntersectsBox(origin, target, box)) return true;
    }
    return false;
  }

  function gridSegments(proj, stats, floorZ = stats.floorZ) {
    const segments = [];
    const z = floorZ;
    for (let x = stats.x0; x <= stats.x1; x += GRID_STEP) {
      const seg = proj.projectSegment([x, stats.y0, z], [x, stats.y1, z]);
      if (seg) segments.push(seg);
    }
    for (let y = stats.y0; y <= stats.y1; y += GRID_STEP) {
      const seg = proj.projectSegment([stats.x0, y, z], [stats.x1, y, z]);
      if (seg) segments.push(seg);
    }
    return segments;
  }

  function bboxOf(points) {
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const p of points) {
      if (p.x < minX) minX = p.x;
      if (p.y < minY) minY = p.y;
      if (p.x > maxX) maxX = p.x;
      if (p.y > maxY) maxY = p.y;
    }
    return { minX, minY, maxX, maxY };
  }

  function screenOffscreen(bbox, width, height, margin = 0) {
    return bbox.maxX < -margin || bbox.minX > width + margin || bbox.maxY < -margin || bbox.minY > height + margin;
  }

  function playerProjection(plan, frame, player, proj, scene, width, height, scale) {
    const x = Number(player.x);
    const y = Number(player.y);
    const z = Number(player.z);
    if (![x, y, z].every(Number.isFinite)) return null;
    const base = [x, y, z];
    const baseCam = proj.toCam(base);
    if (baseCam.z < MIN_NEAR) return null;
    const feet = proj.project(base);
    const torsoTop = proj.project([x, y, z + PLAYER_SHOULDER_Z]);
    const headCenter = proj.project([x, y, z + PLAYER_HEAD_Z]);
    const headTop = proj.project([x, y, z + PLAYER_HEIGHT]);
    if (!feet || !headTop || !headCenter) return null;
    const worldToPx = proj.focal / Math.max(MIN_NEAR, baseCam.z);
    const bodyHeight = Math.abs(feet.y - headTop.y);
    const bodyWidth = clamp(PLAYER_WIDTH * worldToPx, 2, 96);
    const headRadius = clamp(PLAYER_HEAD_RADIUS * worldToPx, 1.5, 26);
    const occluded = !player.isPov
      ? (() => {
          const chest = [x, y, z + 38];
          const head = [x, y, z + PLAYER_HEAD_Z];
          return isOccluded(scene, proj.pos, chest) && isOccluded(scene, proj.pos, head);
        })()
      : false;
    const far = baseCam.z > 1700 || bodyHeight < 22;
    const alpha = !player.alive ? 0.28 : occluded ? 0.26 : far ? 0.58 : 1;
    const color = TEAM_COLORS[player.team] || TEAM_COLORS.unknown;
    const torso = torsoTop || {
      x: feet.x + (headCenter.x - feet.x) * 0.65,
      y: feet.y + (headCenter.y - feet.y) * 0.65
    };
    const dx = torso.x - feet.x;
    const dy = torso.y - feet.y;
    const len = Math.hypot(dx, dy) || 1;
    const perpX = -dy / len;
    const perpY = dx / len;
    const shoulderHalf = bodyWidth * 0.5;
    const hipHalf = bodyWidth * 0.34;
    const body = [
      { x: feet.x - perpX * hipHalf, y: feet.y - perpY * hipHalf },
      { x: feet.x + perpX * hipHalf, y: feet.y + perpY * hipHalf },
      { x: torso.x + perpX * shoulderHalf, y: torso.y + perpY * shoulderHalf },
      { x: torso.x - perpX * shoulderHalf, y: torso.y - perpY * shoulderHalf }
    ];
    const yaw = rad(Number(player.yaw) || 0);
    const arrowEnd = [x + Math.cos(yaw) * 52, y + Math.sin(yaw) * 52, z + 4];
    const arrowStart = [x, y, z + 4];
    const arrowSeg = proj.projectSegment(arrowStart, arrowEnd);
    let arrow = null;
    if (arrowSeg) {
      const [a, b] = arrowSeg;
      const adx = b.x - a.x;
      const ady = b.y - a.y;
      const alen = Math.hypot(adx, ady);
      if (alen >= 3) {
        const ux = adx / alen;
        const uy = ady / alen;
        const headLen = clamp(alen * 0.32, 3.5, 12 * scale);
        const headW = clamp(alen * 0.18, 2.2, 6 * scale);
        arrow = {
          line: [a, b],
          head: [
            { x: b.x, y: b.y },
            { x: b.x - ux * headLen - uy * headW, y: b.y - uy * headLen + ux * headW },
            { x: b.x - ux * headLen + uy * headW, y: b.y - uy * headLen - ux * headW }
          ]
        };
      }
    }
    const shadowPoints = [];
    let shadowOk = true;
    for (let i = 0; i < 12; i++) {
      const angle = (Math.PI * 2 * i) / 12;
      const sp = proj.project([x + Math.cos(angle) * 24, y + Math.sin(angle) * 24, z + 0.8]);
      if (!sp) {
        shadowOk = false;
        break;
      }
      shadowPoints.push(sp);
    }
    const shadow = shadowOk && shadowPoints.length >= 3 ? shadowPoints : null;
    const labelFont = clamp(bodyHeight * 0.18, 8.5, 12.5) * clamp(scale, 0.85, 1.5);
    const barW = clamp(bodyHeight * 0.55, 14, 42) * scale;
    const barH = clamp(3.2 * scale, 2, 4.5);
    const barY = headTop.y - Math.max(headRadius, 2) - 5 * scale;
    const labelY = barY - 4 * scale;
    const hp = clamp(Number(player.health) || 0, 0, 100) / 100;
    const bbox = bboxOf([...body, { x: headCenter.x, y: headCenter.y }, ...(arrow ? arrow.head : []), ...(shadow || [])]);
    if (screenOffscreen(bbox, width, height, 60 * scale)) return null;
    return {
      kind: 'player',
      depth: baseCam.z,
      occluded,
      far,
      alpha,
      color,
      alive: !!player.alive,
      isPov: !!player.isPov,
      steamid: player.steamid || '',
      name: String(player.name || '').slice(0, 16),
      body,
      head: { x: headCenter.x, y: headCenter.y, r: headRadius },
      headTop,
      feet,
      arrow,
      shadow,
      bodyHeight,
      bodyWidth,
      health: {
        show: !!player.alive && !occluded && bodyHeight > 8,
        frac: hp,
        x: headTop.x - barW / 2,
        y: barY,
        w: barW,
        h: barH
      },
      label: {
        x: headTop.x,
        y: labelY,
        text: String(player.name || '').slice(0, 16),
        fontSize: labelFont,
        fill: !player.alive ? '#91a2b5' : occluded ? '#7c8ea2' : far ? '#b8c7d9' : '#eaf2fb',
        opacity: occluded ? 0.55 : far ? 0.78 : 1
      },
      healthValue: Number(player.health) || 0,
      markerRadius: clamp(8 * scale * worldToPx, 2, 16)
    };
  }

  function computeFrameScene(plan, frame, options = {}) {
    const width = Number(options.width) > 0 ? Math.round(Number(options.width)) : DEFAULT_WIDTH;
    const height = Number(options.height) > 0 ? Math.round(Number(options.height)) : DEFAULT_HEIGHT;
    const scene = options.scene || prepareScene(plan, { ...options, width, height });
    const stats = scene.stats;
    const camera = frame?.camera || { position: [0, 0, 64], yaw: 0, pitch: 0, fov: 90 };
    const proj = makeProjector(camera, width, height);
    const scale = width / DEFAULT_WIDTH;
    const geometryPolys = [];

    for (const tri of scene.meshTriangles) {
      const pp = proj.projectPolygon(tri.points);
      if (!pp) continue;
      const bbox = bboxOf(pp);
      if (screenOffscreen(bbox, width, height)) continue;
      const depth = pp.reduce((sum, p) => sum + p.z, 0) / pp.length;
      geometryPolys.push({
        kind: 'mesh',
        depth,
        points: pp,
        fill: tri.fill,
        fillOpacity: 0.9,
        stroke: tri.fill,
        strokeOpacity: 0.45,
        strokeWidth: round(Math.max(0.5, 0.7 * scale), 2)
      });
    }

    const gridZ = stats.floorZ;
    for (const [a, b] of scene.walls) {
      if (!Array.isArray(a) || !Array.isArray(b)) continue;
      const p1 = [a[0], a[1], gridZ];
      const p2 = [b[0], b[1], gridZ];
      const p3 = [b[0], b[1], gridZ + scene.wallHeight];
      const p4 = [a[0], a[1], gridZ + scene.wallHeight];
      const pp = proj.projectPolygon([p1, p2, p3, p4]);
      if (!pp) continue;
      const bbox = bboxOf(pp);
      if (screenOffscreen(bbox, width, height)) continue;
      const depth = [p1, p2, p3, p4].reduce((sum, p) => sum + proj.toCam(p).z, 0) / 4;
      geometryPolys.push({
        kind: 'wall',
        depth,
        points: pp,
        fill: '#37506d',
        fillOpacity: 0.28,
        stroke: '#8db5e0',
        strokeOpacity: 0.35,
        strokeWidth: Math.max(1, round(scale))
      });
    }

    for (const box of scene.syntheticBoxes) {
      for (const face of boxFaces(box)) {
        const center = face.points.reduce((acc, p) => [acc[0] + p[0] / 4, acc[1] + p[1] / 4, acc[2] + p[2] / 4], [0, 0, 0]);
        const toCam = sub(proj.pos, center);
        if (dot(face.normal, toCam) <= 0) continue;
        const pp = proj.projectPolygon(face.points);
        if (!pp) continue;
        const bbox = bboxOf(pp);
        if (screenOffscreen(bbox, width, height)) continue;
        const depth = pp.reduce((sum, p) => sum + p.z, 0) / pp.length;
        const ndl = clamp(dot(face.normal, MESH_LIGHT) * 0.5 + 0.5, 0, 1);
        const intensity = 0.5 + 0.55 * ndl;
        const fill = rgbToHex(SYNTHETIC_BOX_RGB.map(v => v * intensity));
        geometryPolys.push({
          kind: 'box',
          depth,
          points: pp,
          fill,
          fillOpacity: 0.78,
          stroke: '#9ec4ea',
          strokeOpacity: 0.28,
          strokeWidth: round(Math.max(0.5, 0.8 * scale), 2)
        });
      }
    }

    geometryPolys.sort((a, b) => b.depth - a.depth);

    const players = [];
    for (const p of frame?.players || []) {
      const item = playerProjection(plan, frame, p, proj, scene, width, height, scale);
      if (item) players.push(item);
    }

    const markers = { tracers: [], grenades: [], kills: [] };
    for (const tracer of frame?.markers?.tracers || []) {
      const origin = tracer.origin;
      const end = tracer.end;
      if (!validPoint(origin) || !validPoint(end)) continue;
      const seg = proj.projectSegment(origin, end);
      if (!seg) continue;
      markers.tracers.push({ seg, widthScale: scale });
    }
    for (const nade of frame?.markers?.grenades || []) {
      if (![nade.x, nade.y, nade.z].every(Number.isFinite)) continue;
      const p = proj.project([nade.x, nade.y, Math.max(nade.z, stats.floorZ + 4)]);
      if (!p) continue;
      const effect = nade.phase === 'effect';
      const baseR = clamp((effect ? 24 : 8) * scale * clamp(500 / Math.max(50, p.z), 0.5, 2.2), 4, 70);
      markers.grenades.push({
        x: p.x,
        y: p.y,
        r: baseR * (effect ? 0.7 + 0.3 * (nade.progress || 0) : 1),
        effect,
        type: nade.type || 'nade'
      });
    }
    for (const kill of frame?.markers?.kills || []) {
      if (!Array.isArray(kill.position)) continue;
      const pos = kill.position;
      if (![pos[0], pos[1], pos[2]].every(Number.isFinite)) continue;
      const p = proj.project([pos[0], pos[1], pos[2] + 52]);
      if (!p) continue;
      const r = clamp(9 * scale * clamp(500 / Math.max(50, p.z), 0.6, 2), 5, 22);
      markers.kills.push({ x: p.x, y: p.y, r });
    }

    return {
      width,
      height,
      scale,
      scene,
      stats,
      proj,
      camera,
      gridSegments: scene.hasMesh
        ? []
        : (Array.isArray(scene.floorLevels) && scene.floorLevels.length ? scene.floorLevels : [stats.floorZ]).flatMap(level =>
            gridSegments(proj, stats, level)
          ),
      geometryPolys,
      players,
      markers,
      floorZ: gridZ
    };
  }

  function svgPlayer(item) {
    const parts = [];
    const alpha = item.alpha;
    const color = item.color;
    if (item.shadow && item.shadow.length >= 3) {
      const d = item.shadow.map((p, i) => `${i ? 'L' : 'M'}${round(p.x)} ${round(p.y)}`).join('') + 'Z';
      parts.push(`<path class="player-shadow" d="${d}" fill="#02060b" fill-opacity="${round(clamp(0.46 * alpha, 0.08, 0.5), 2)}"/>`);
    }
    if (item.arrow) {
      const [a, b] = item.arrow.line;
      const [h0, h1, h2] = item.arrow.head;
      const arrowColor = item.occluded ? '#788a9f' : '#eef5ff';
      parts.push(
        `<line x1="${round(a.x)}" y1="${round(a.y)}" x2="${round(b.x)}" y2="${round(b.y)}" stroke="${arrowColor}" stroke-width="${round(clamp(item.bodyWidth * 0.09, 1.2, 3))}" stroke-linecap="round" opacity="${round(alpha * 0.85, 2)}"/>` +
          `<path d="M${round(h0.x)} ${round(h0.y)}L${round(h1.x)} ${round(h1.y)}L${round(h2.x)} ${round(h2.y)}Z" fill="${arrowColor}" fill-opacity="${round(alpha * 0.92, 2)}"/>`
      );
    }
    if (item.isPov) {
      const ringR = clamp(item.bodyWidth * 1.15, 7, 34);
      parts.push(
        `<circle cx="${round(item.feet.x)}" cy="${round(item.feet.y)}" r="${round(ringR)}" fill="none" stroke="#6ef0d0" stroke-width="${round(clamp(item.bodyWidth * 0.08, 1.2, 2.4))}" stroke-opacity="0.78"/>`
      );
    }
    if (item.alive) {
      const d = item.body.map((p, i) => `${i ? 'L' : 'M'}${round(p.x)} ${round(p.y)}`).join('');
      parts.push(
        `<path d="${d}Z" fill="${color}" fill-opacity="${round(alpha, 2)}" stroke="#081018" stroke-width="${round(clamp(item.bodyWidth * 0.07, 0.8, 2.2))}" stroke-opacity="${round(alpha * 0.8, 2)}"/>`
      );
      parts.push(
        `<circle cx="${round(item.head.x)}" cy="${round(item.head.y)}" r="${round(item.head.r)}" fill="${color}" stroke="#081018" stroke-width="${round(clamp(item.head.r * 0.18, 0.8, 2))}" opacity="${round(alpha, 2)}"/>`
      );
      if (item.health.show) {
        const hp = item.health.frac;
        const barColor = hp > 0.5 ? '#5bd68a' : hp > 0.25 ? '#e6b84a' : '#e85d5d';
        parts.push(
          `<rect x="${round(item.health.x)}" y="${round(item.health.y)}" width="${round(item.health.w)}" height="${round(item.health.h)}" rx="${round(1.5)}" fill="#09111b" opacity="0.72"/>` +
            `<rect x="${round(item.health.x)}" y="${round(item.health.y)}" width="${round(item.health.w * hp)}" height="${round(item.health.h)}" rx="${round(1.5)}" fill="${barColor}"/>`
        );
      }
      parts.push(
        `<text x="${round(item.label.x)}" y="${round(item.label.y)}" text-anchor="middle" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(item.label.fontSize)}" font-weight="600" fill="${item.label.fill}" opacity="${round(item.label.opacity, 2)}" paint-order="stroke" stroke="#081018" stroke-width="${round(Math.max(2, item.label.fontSize * 0.28))}" stroke-opacity="0.75">${esc(item.label.text)}</text>`
      );
    } else {
      const cx = item.feet.x;
      const cy = item.feet.y;
      const r = clamp(item.bodyWidth * 0.55, 4, 12);
      parts.push(
        `<line x1="${round(cx - r)}" y1="${round(cy - r)}" x2="${round(cx + r)}" y2="${round(cy + r)}" stroke="${color}" stroke-width="${round(clamp(item.bodyWidth * 0.14, 1.5, 3.2))}" opacity="0.55"/>` +
          `<line x1="${round(cx + r)}" y1="${round(cy - r)}" x2="${round(cx - r)}" y2="${round(cy + r)}" stroke="${color}" stroke-width="${round(clamp(item.bodyWidth * 0.14, 1.5, 3.2))}" opacity="0.55"/>`
      );
      parts.push(
        `<text x="${round(item.label.x)}" y="${round(item.label.y)}" text-anchor="middle" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(item.label.fontSize)}" font-weight="600" fill="#91a2b5" opacity="0.65" paint-order="stroke" stroke="#081018" stroke-width="${round(Math.max(2, item.label.fontSize * 0.28))}" stroke-opacity="0.65">${esc(item.label.text)}</text>`
      );
    }
    return parts.join('');
  }

  function svgGeometryPoly(poly) {
    const points = poly.points.map(p => `${round(p.x)},${round(p.y)}`).join(' ');
    return `<polygon points="${points}" fill="${poly.fill}" fill-opacity="${round(poly.fillOpacity, 2)}" stroke="${poly.stroke}" stroke-opacity="${round(poly.strokeOpacity, 2)}" stroke-width="${poly.strokeWidth}"/>`;
  }

  function renderFrameSvg(plan, frame, options = {}) {
    const width = Number(options.width) > 0 ? Math.round(Number(options.width)) : DEFAULT_WIDTH;
    const height = Number(options.height) > 0 ? Math.round(Number(options.height)) : DEFAULT_HEIGHT;
    const scene = options.scene || prepareScene(plan, { ...options, width, height });
    const computed = computeFrameScene(plan, frame, { ...options, width, height, scene });
    const scale = computed.scale;
    const stats = scene.stats;
    const hasMesh = scene.hasMesh;
    const parts = [];

    parts.push(
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" role="img" aria-label="Clip preview blockout">`
    );
    parts.push(
      `<defs><linearGradient id="sky" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#0b1320"/><stop offset="0.58" stop-color="#142235"/><stop offset="1" stop-color="#1a2b3c"/></linearGradient>` +
        `<linearGradient id="floor" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1b2a3a" stop-opacity="0.9"/><stop offset="1" stop-color="#0c141f" stop-opacity="0.95"/></linearGradient></defs>`
    );
    parts.push(`<rect width="${width}" height="${height}" fill="url(#sky)"/>`);

    if (!hasMesh) {
      parts.push(`<rect width="${width}" height="${height}" fill="url(#floor)" opacity="0.18"/>`);
      if (computed.gridSegments.length) {
        const gridPath = computed.gridSegments.map(seg => `M${round(seg[0].x)} ${round(seg[0].y)}L${round(seg[1].x)} ${round(seg[1].y)}`);
        parts.push(
          `<path d="${gridPath.join('')}" fill="none" stroke="#7fa8d8" stroke-opacity="0.22" stroke-width="${Math.max(1, round(scale))}"/>`
        );
      }
    }

    const visiblePlayers = computed.players.filter(p => !p.occluded);
    const occludedPlayers = computed.players.filter(p => p.occluded);
    const sceneObjects = [
      ...computed.geometryPolys.map(poly => ({ depth: poly.depth, geometry: poly })),
      ...visiblePlayers.map(player => ({ depth: player.depth, player }))
    ].sort((a, b) => b.depth - a.depth);
    for (const item of sceneObjects) {
      if (item.geometry) parts.push(svgGeometryPoly(item.geometry));
      else parts.push(svgPlayer(item.player));
    }
    for (const player of occludedPlayers) parts.push(svgPlayer(player));

    const markers = computed.markers;
    for (const tracer of markers.tracers || []) {
      const [a, b] = tracer.seg;
      parts.push(
        `<line x1="${round(a.x)}" y1="${round(a.y)}" x2="${round(b.x)}" y2="${round(b.y)}" stroke="#ffd166" stroke-opacity="0.25" stroke-width="${round(5 * scale)}" stroke-linecap="round"/>` +
          `<line x1="${round(a.x)}" y1="${round(a.y)}" x2="${round(b.x)}" y2="${round(b.y)}" stroke="#ffe6a3" stroke-width="${round(1.7 * scale)}" stroke-linecap="round"/>`
      );
    }
    for (const nade of markers.grenades || []) {
      const color = NADE_COLORS[nade.type] || '#d0d8e2';
      parts.push(
        `<circle cx="${round(nade.x)}" cy="${round(nade.y)}" r="${round(nade.r)}" fill="${color}" fill-opacity="${nade.effect ? 0.28 : 0.75}" stroke="${color}" stroke-opacity="0.85" stroke-width="${round(1.5 * scale)}"/>`
      );
      if (nade.effect) {
        parts.push(
          `<text x="${round(nade.x)}" y="${round(nade.y + 4)}" text-anchor="middle" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(10 * scale)}" font-weight="700" fill="#f4f8ff" paint-order="stroke" stroke="#081018" stroke-width="${round(3 * scale)}">${esc(String(nade.type).toUpperCase())}</text>`
        );
      }
    }
    for (const kill of markers.kills || []) {
      const r = kill.r;
      parts.push(
        `<circle cx="${round(kill.x)}" cy="${round(kill.y)}" r="${round(r)}" fill="#ff4d5a" fill-opacity="0.22" stroke="#ff6b74" stroke-width="${round(2 * scale)}"/>` +
          `<line x1="${round(kill.x - r * 0.55)}" y1="${round(kill.y - r * 0.55)}" x2="${round(kill.x + r * 0.55)}" y2="${round(kill.y + r * 0.55)}" stroke="#ffd7da" stroke-width="${round(2.4 * scale)}" stroke-linecap="round"/>` +
          `<line x1="${round(kill.x + r * 0.55)}" y1="${round(kill.y - r * 0.55)}" x2="${round(kill.x - r * 0.55)}" y2="${round(kill.y + r * 0.55)}" stroke="#ffd7da" stroke-width="${round(2.4 * scale)}" stroke-linecap="round"/>` +
          `<text x="${round(kill.x)}" y="${round(kill.y - r - 5 * scale)}" text-anchor="middle" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(10 * scale)}" font-weight="700" fill="#ffd7da" paint-order="stroke" stroke="#081018" stroke-width="${round(3 * scale)}">KILL</text>`
      );
    }

    if (options.showMinimap !== false) {
      const boxW = 150 * scale;
      const boxH = 150 * scale;
      const bx = width - boxW - 12 * scale;
      const by = height - boxH - 12 * scale;
      const worldW = Math.max(1, stats.x1 - stats.x0);
      const worldH = Math.max(1, stats.y1 - stats.y0);
      const mapX = x => bx + ((x - stats.x0) / worldW) * boxW;
      const mapY = y => by + boxH - ((y - stats.y0) / worldH) * boxH;
      parts.push(
        `<g class="minimap"><rect x="${round(bx)}" y="${round(by)}" width="${round(boxW)}" height="${round(boxH)}" rx="${round(8 * scale)}" fill="#07101a" fill-opacity="0.78" stroke="#7fa8d8" stroke-opacity="0.35" stroke-width="${round(1.2 * scale)}"/>` +
          `<text x="${round(bx + 8 * scale)}" y="${round(by + 15 * scale)}" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(9.5 * scale)}" font-weight="700" fill="#9db8d6">2D radar</text>`
      );
      const camPath = (plan.frames || [])
        .map(f => (f.camera?.position ? [mapX(f.camera.position[0]), mapY(f.camera.position[1])] : null))
        .filter(Boolean);
      if (camPath.length > 1) {
        parts.push(
          `<polyline points="${camPath.map(p => `${round(p[0])},${round(p[1])}`).join(' ')}" fill="none" stroke="#6ef0d0" stroke-opacity="0.35" stroke-width="${round(1.2 * scale)}" stroke-dasharray="${round(3 * scale)} ${round(3 * scale)}"/>`
        );
      }
      for (const p of frame?.players || []) {
        if (![p.x, p.y].every(Number.isFinite)) continue;
        const color = TEAM_COLORS[p.team] || TEAM_COLORS.unknown;
        parts.push(
          `<circle cx="${round(mapX(p.x))}" cy="${round(mapY(p.y))}" r="${round((p.isPov ? 3.4 : 2.5) * scale)}" fill="${color}" fill-opacity="${p.alive ? 0.95 : 0.35}" stroke="${p.isPov ? '#6ef0d0' : '#07101a'}" stroke-width="${round(1 * scale)}"/>`
        );
      }
      if (computed.camera.position) {
        const cx = mapX(computed.camera.position[0]);
        const cy = mapY(computed.camera.position[1]);
        const yaw = rad(Number(computed.camera.yaw) || 0);
        const fovHalf = rad(clamp(Number(computed.camera.fov) || 90, 20, 160) / 2);
        const coneR = 38 * scale;
        const dirAngle = -yaw;
        const c1 = [Math.cos(dirAngle - fovHalf), Math.sin(dirAngle - fovHalf)];
        const c2 = [Math.cos(dirAngle + fovHalf), Math.sin(dirAngle + fovHalf)];
        parts.push(
          `<polygon points="${round(cx)},${round(cy)} ${round(cx + c1[0] * coneR)},${round(cy + c1[1] * coneR)} ${round(cx + c2[0] * coneR)},${round(cy + c2[1] * coneR)}" fill="#6ef0d0" fill-opacity="0.16" stroke="#6ef0d0" stroke-opacity="0.5" stroke-width="${round(1 * scale)}"/>` +
            `<circle cx="${round(cx)}" cy="${round(cy)}" r="${round(3.6 * scale)}" fill="#6ef0d0" stroke="#07101a" stroke-width="${round(1.2 * scale)}"/>`
        );
      }
      parts.push('</g>');
    }

    const camMode = String(frame?.camera?.mode || plan.cameraPlan?.mode || 'pov').toUpperCase();
    const requested = frame?.camera?.requestedMode ? ` (${String(frame.camera.requestedMode)})` : '';
    const phase = frame?.camera?.phase || 'pov';
    const presetName = plan.preset?.name || plan.preset?.id || 'preset';
    const timeSec = Number(frame?.timeSec) || 0;
    const durationSec = Number(plan.clip?.durationSec) || 0;
    const warnCount = Array.isArray(plan.warnings) ? plan.warnings.length : 0;
    const barH = 34 * scale;
    const hudBadge = `${hasMesh ? 'LOCAL MESH · ' : ''}APPROX BLOCKOUT${warnCount ? ` · ${warnCount}⚠` : ''}`;
    const badgeBoxW = Math.max(132, Math.ceil(hudBadge.length * 5.6 + 20)) * scale;
    const badgeW = (badgeBoxW / scale - 10) * scale;
    const badgeX = width - badgeBoxW;
    const badgeTextX = badgeX + badgeW / 2;
    parts.push(
      `<g class="hud"><rect x="0" y="0" width="${width}" height="${round(barH)}" fill="#050b12" fill-opacity="0.68"/>` +
        `<text x="${round(12 * scale)}" y="${round(15 * scale)}" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(11 * scale)}" font-weight="700" fill="#e6eef8">${esc(plan.map || 'unknown')}${Number.isFinite(Number(plan.round)) ? ` · R${esc(plan.round)}` : ''} · ${esc(camMode)}${esc(requested)} · ${esc(phase)}</text>` +
        `<text x="${round(12 * scale)}" y="${round(28 * scale)}" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(9.5 * scale)}" fill="#9db4cd">${esc(presetName)} · ${timeSec.toFixed(2)}s / ${durationSec.toFixed(2)}s · frame ${(frame?.index ?? 0) + 1}/${frame?.frameCount ?? plan.frameCount ?? 0}</text>` +
        `<rect x="${round(badgeX)}" y="${round(7 * scale)}" width="${round(badgeW)}" height="${round(19 * scale)}" rx="${round(5 * scale)}" fill="${warnCount ? '#7a3a1c' : '#1a3248'}" fill-opacity="0.9"/>` +
        `<text x="${round(badgeTextX)}" y="${round(20 * scale)}" text-anchor="middle" font-family="system-ui,Segoe UI,sans-serif" font-size="${round(9 * scale)}" font-weight="700" fill="${warnCount ? '#ffd3a8' : '#b9d7f2'}">${esc(hudBadge)}</text></g>`
    );
    parts.push('</svg>');
    return parts.join('');
  }

  function paintPolygon(ctx, points, fill, fillAlpha, stroke, strokeAlpha, strokeWidth) {
    if (!points.length) return;
    ctx.beginPath();
    ctx.moveTo(points[0].x, points[0].y);
    for (let i = 1; i < points.length; i++) ctx.lineTo(points[i].x, points[i].y);
    ctx.closePath();
    if (fill) {
      ctx.globalAlpha = fillAlpha;
      ctx.fillStyle = fill;
      ctx.fill();
    }
    if (stroke) {
      ctx.globalAlpha = strokeAlpha;
      ctx.strokeStyle = stroke;
      ctx.lineWidth = strokeWidth;
      ctx.stroke();
    }
    ctx.globalAlpha = 1;
  }

  function paintPlayer(ctx, item) {
    const alpha = item.alpha;
    const color = item.color;
    if (item.shadow && item.shadow.length >= 3) {
      ctx.globalAlpha = clamp(0.46 * alpha, 0.08, 0.5);
      ctx.fillStyle = '#02060b';
      ctx.beginPath();
      ctx.moveTo(item.shadow[0].x, item.shadow[0].y);
      for (let i = 1; i < item.shadow.length; i++) ctx.lineTo(item.shadow[i].x, item.shadow[i].y);
      ctx.closePath();
      ctx.fill();
      ctx.globalAlpha = 1;
    }
    if (item.arrow) {
      const [a, b] = item.arrow.line;
      const [h0, h1, h2] = item.arrow.head;
      const arrowColor = item.occluded ? '#788a9f' : '#eef5ff';
      ctx.globalAlpha = alpha * 0.85;
      ctx.strokeStyle = arrowColor;
      ctx.lineWidth = clamp(item.bodyWidth * 0.09, 1.2, 3);
      ctx.lineCap = 'round';
      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.stroke();
      ctx.globalAlpha = alpha * 0.92;
      ctx.fillStyle = arrowColor;
      ctx.beginPath();
      ctx.moveTo(h0.x, h0.y);
      ctx.lineTo(h1.x, h1.y);
      ctx.lineTo(h2.x, h2.y);
      ctx.closePath();
      ctx.fill();
    }
    if (item.isPov) {
      const ringR = clamp(item.bodyWidth * 1.15, 7, 34);
      ctx.globalAlpha = 0.78;
      ctx.strokeStyle = '#6ef0d0';
      ctx.lineWidth = clamp(item.bodyWidth * 0.08, 1.2, 2.4);
      ctx.beginPath();
      ctx.arc(item.feet.x, item.feet.y, ringR, 0, Math.PI * 2);
      ctx.stroke();
    }
    if (item.alive) {
      ctx.globalAlpha = alpha;
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.moveTo(item.body[0].x, item.body[0].y);
      for (let i = 1; i < item.body.length; i++) ctx.lineTo(item.body[i].x, item.body[i].y);
      ctx.closePath();
      ctx.fill();
      ctx.globalAlpha = alpha * 0.8;
      ctx.strokeStyle = '#081018';
      ctx.lineWidth = clamp(item.bodyWidth * 0.07, 0.8, 2.2);
      ctx.stroke();
      ctx.globalAlpha = alpha;
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.arc(item.head.x, item.head.y, item.head.r, 0, Math.PI * 2);
      ctx.fill();
      ctx.globalAlpha = alpha * 0.8;
      ctx.strokeStyle = '#081018';
      ctx.lineWidth = clamp(item.head.r * 0.18, 0.8, 2);
      ctx.stroke();
      if (item.health.show) {
        const hp = item.health.frac;
        const barColor = hp > 0.5 ? '#5bd68a' : hp > 0.25 ? '#e6b84a' : '#e85d5d';
        ctx.globalAlpha = 0.72;
        ctx.fillStyle = '#09111b';
        ctx.fillRect(item.health.x, item.health.y, item.health.w, item.health.h);
        ctx.globalAlpha = 1;
        ctx.fillStyle = barColor;
        ctx.fillRect(item.health.x, item.health.y, item.health.w * hp, item.health.h);
      }
      ctx.globalAlpha = item.label.opacity;
      ctx.font = `600 ${item.label.fontSize}px system-ui, "Segoe UI", sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'alphabetic';
      ctx.lineWidth = Math.max(2, item.label.fontSize * 0.28);
      ctx.strokeStyle = 'rgba(8,16,24,0.75)';
      ctx.strokeText(item.label.text, item.label.x, item.label.y);
      ctx.fillStyle = item.label.fill;
      ctx.fillText(item.label.text, item.label.x, item.label.y);
    } else {
      const cx = item.feet.x;
      const cy = item.feet.y;
      const r = clamp(item.bodyWidth * 0.55, 4, 12);
      ctx.globalAlpha = 0.55;
      ctx.strokeStyle = color;
      ctx.lineWidth = clamp(item.bodyWidth * 0.14, 1.5, 3.2);
      ctx.lineCap = 'round';
      ctx.beginPath();
      ctx.moveTo(cx - r, cy - r);
      ctx.lineTo(cx + r, cy + r);
      ctx.moveTo(cx + r, cy - r);
      ctx.lineTo(cx - r, cy + r);
      ctx.stroke();
      ctx.globalAlpha = 0.65;
      ctx.fillStyle = '#91a2b5';
      ctx.font = `600 ${item.label.fontSize}px system-ui, "Segoe UI", sans-serif`;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'alphabetic';
      ctx.fillText(item.label.text, item.label.x, item.label.y);
    }
    ctx.globalAlpha = 1;
  }

  function drawFrameCanvas(ctx, plan, frame, options = {}) {
    if (!ctx) return null;
    const width =
      Number(options.width) > 0
        ? Math.round(Number(options.width))
        : Number(ctx.canvas?.width) > 0
          ? Math.round(Number(ctx.canvas.width))
          : DEFAULT_WIDTH;
    const height =
      Number(options.height) > 0
        ? Math.round(Number(options.height))
        : Number(ctx.canvas?.height) > 0
          ? Math.round(Number(ctx.canvas.height))
          : DEFAULT_HEIGHT;
    const scene = options.scene || prepareScene(plan, { ...options, width, height });
    const computed = computeFrameScene(plan, frame, { ...options, width, height, scene });
    const scale = computed.scale;
    ctx.save();
    ctx.setTransform?.(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, width, height);
    if (typeof ctx.createLinearGradient === 'function') {
      const sky = ctx.createLinearGradient(0, 0, 0, height);
      sky.addColorStop(0, '#0b1320');
      sky.addColorStop(0.58, '#142235');
      sky.addColorStop(1, '#1a2b3c');
      ctx.fillStyle = sky;
    } else {
      ctx.fillStyle = '#0e1a2a';
    }
    ctx.fillRect(0, 0, width, height);
    if (!scene.hasMesh) {
      ctx.fillStyle = 'rgba(27,42,58,0.18)';
      ctx.fillRect(0, 0, width, height);
      ctx.strokeStyle = 'rgba(127,168,216,0.22)';
      ctx.lineWidth = Math.max(1, scale);
      ctx.beginPath();
      for (const seg of computed.gridSegments) {
        ctx.moveTo(seg[0].x, seg[0].y);
        ctx.lineTo(seg[1].x, seg[1].y);
      }
      ctx.stroke();
    }

    const visiblePlayers = computed.players.filter(p => !p.occluded);
    const occludedPlayers = computed.players.filter(p => p.occluded);
    const sceneObjects = [
      ...computed.geometryPolys.map(poly => ({ depth: poly.depth, geometry: poly })),
      ...visiblePlayers.map(player => ({ depth: player.depth, player }))
    ].sort((a, b) => b.depth - a.depth);
    ctx.lineJoin = 'round';
    ctx.lineCap = 'round';
    for (const item of sceneObjects) {
      if (item.geometry) {
        const poly = item.geometry;
        paintPolygon(ctx, poly.points, poly.fill, poly.fillOpacity, poly.stroke, poly.strokeOpacity, poly.strokeWidth);
      } else {
        paintPlayer(ctx, item.player);
      }
    }
    for (const player of occludedPlayers) paintPlayer(ctx, player);

    for (const tracer of computed.markers.tracers || []) {
      const [a, b] = tracer.seg;
      ctx.globalAlpha = 0.25;
      ctx.strokeStyle = '#ffd166';
      ctx.lineWidth = 5 * scale;
      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.stroke();
      ctx.globalAlpha = 1;
      ctx.strokeStyle = '#ffe6a3';
      ctx.lineWidth = 1.7 * scale;
      ctx.stroke();
    }
    for (const nade of computed.markers.grenades || []) {
      const color = NADE_COLORS[nade.type] || '#d0d8e2';
      ctx.globalAlpha = nade.effect ? 0.28 : 0.75;
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.arc(nade.x, nade.y, nade.r, 0, Math.PI * 2);
      ctx.fill();
      ctx.globalAlpha = 0.85;
      ctx.strokeStyle = color;
      ctx.lineWidth = 1.5 * scale;
      ctx.stroke();
      if (nade.effect) {
        ctx.globalAlpha = 1;
        ctx.fillStyle = '#f4f8ff';
        ctx.font = `700 ${10 * scale}px system-ui, "Segoe UI", sans-serif`;
        ctx.textAlign = 'center';
        ctx.fillText(String(nade.type).toUpperCase(), nade.x, nade.y + 4);
      }
    }
    for (const kill of computed.markers.kills || []) {
      const r = kill.r;
      ctx.globalAlpha = 0.22;
      ctx.fillStyle = '#ff4d5a';
      ctx.beginPath();
      ctx.arc(kill.x, kill.y, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.globalAlpha = 1;
      ctx.strokeStyle = '#ff6b74';
      ctx.lineWidth = 2 * scale;
      ctx.stroke();
      ctx.strokeStyle = '#ffd7da';
      ctx.lineWidth = 2.4 * scale;
      ctx.beginPath();
      ctx.moveTo(kill.x - r * 0.55, kill.y - r * 0.55);
      ctx.lineTo(kill.x + r * 0.55, kill.y + r * 0.55);
      ctx.moveTo(kill.x + r * 0.55, kill.y - r * 0.55);
      ctx.lineTo(kill.x - r * 0.55, kill.y + r * 0.55);
      ctx.stroke();
      ctx.fillStyle = '#ffd7da';
      ctx.font = `700 ${10 * scale}px system-ui, "Segoe UI", sans-serif`;
      ctx.textAlign = 'center';
      ctx.fillText('KILL', kill.x, kill.y - r - 5 * scale);
    }
    ctx.restore();
    return computed;
  }

  function renderFrames(plan, options = {}) {
    if (!plan || !Array.isArray(plan.frames)) return [];
    const stats = worldStats(plan);
    const blockout = options.blockout || resolveMapBlockout(plan, { ...options, stats });
    const scene = prepareScene(plan, { ...options, stats, blockout });
    return plan.frames.map(frame => ({
      index: frame.index,
      tick: frame.tick,
      timeSec: frame.timeSec,
      progress: frame.progress,
      svg: renderFrameSvg(plan, frame, { ...options, stats, blockout, scene })
    }));
  }

  return {
    DEFAULT_WIDTH,
    DEFAULT_HEIGHT,
    MAX_MESH_TRIANGLES,
    TEAM_COLORS,
    NADE_COLORS,
    worldStats,
    syntheticMapProvider,
    resolveMapBlockout,
    prepareScene,
    computeFrameScene,
    renderFrameSvg,
    renderFrames,
    drawFrameCanvas
  };
})();
if (typeof module !== 'undefined' && module.exports) module.exports = ClipPreviewRender;
