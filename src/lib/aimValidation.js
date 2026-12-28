// Pure validation of aim facts/summary for deterministic tests and the opt-in real-demo checker.
// Checks units/ranges/sample-count consistency and reports whether visibility came from map geometry
// or the radar fallback, without reading demos itself.
const { summarizeAim, aimTotals, AIM_VERSION } = require('./aim');

const RANGES = {
  reaction: [0, 1600],
  timeToDamage: [0, 1600],
  crosshair: [0, 180],
  counterStrafe: [0, 1],
  firstBullet: [0, 1],
  spray: [0, 1],
  headHits: [0, 1],
  fastReactions: [0, 1],
  preAim: [0, 180],
  ttdSub100: [0, 1],
  convergenceShare: [0, 1],
  landingInstantShare: [0, 1]
};
const KIN_RANGES = {
  flickDeg: [0, 180],
  pathDeg: [0, 100000],
  peakVelDegS: [0, 100000],
  peakAccelDegS2: [0, 10000000],
  settleTicks: [0, 64],
  settleMs: [0, 1000],
  postShotDriftDeg: [0, 180],
  steadyFraction: [0, 1],
  reversals: [0, 1000],
  mouseDeg: [0, 100000],
  turnToMouseRatio: [0, 100000],
  shotHeadErrDeg: [0, 180],
  aimErrDeltaDeg: [-180, 180],
  reactionMs: [0, 1500],
  snapStepDeg: [0, 180],
  snapBeforeErrDeg: [0, 180],
  snapAfterErrDeg: [0, 180],
  snapFinalErrDeg: [0, 180],
  snapJitterFlips: [0, 1000],
  snapWindowTicks: [0, 64]
};

function finiteOrNull(v) {
  return typeof v === 'number' && Number.isFinite(v);
}

function checkKinematics(facts, issues) {
  for (const [id, f] of Object.entries(facts.players || {})) {
    if (f.pre !== undefined) {
      if (!Array.isArray(f.pre) || f.pre.length !== (f.eng || []).length) {
        issues.push(`${id}: pre must be an array aligned with eng`);
      } else {
        for (let i = 0; i < f.pre.length; i++) {
          const v = f.pre[i];
          if (v == null) continue;
          if (!Number.isFinite(v)) issues.push(`${id}: pre[${i}] is not finite (${v})`);
          else if (v < 0 || v > 180) issues.push(`${id}: pre[${i}] out of range [0, 180]: ${v}`);
        }
      }
    }
    if (f.kin === undefined) continue;
    if (!Array.isArray(f.kin) || f.kin.length !== (f.eng || []).length) {
      issues.push(`${id}: kin must be an array aligned with eng`);
      continue;
    }
    for (let i = 0; i < f.kin.length; i++) {
      const k = f.kin[i];
      if (k === null) continue;
      if (typeof k !== 'object' || Array.isArray(k)) {
        issues.push(`${id}: kin[${i}] is not an object/null`);
        continue;
      }
      if (typeof k.valid !== 'boolean') issues.push(`${id}: kin[${i}].valid is not boolean`);
      if (!Number.isInteger(k.shotTick) || k.shotTick < 0) issues.push(`${id}: kin[${i}].shotTick is invalid`);
      for (const [key, [lo, hi]] of Object.entries(KIN_RANGES)) {
        const v = k[key];
        if (v == null) continue;
        if (!Number.isFinite(v)) issues.push(`${id}: kin[${i}].${key} is not finite (${v})`);
        else if (v < lo || v > hi) issues.push(`${id}: kin[${i}].${key} out of range [${lo}, ${hi}]: ${v}`);
      }
      if (k.reversals != null && !Number.isInteger(k.reversals)) issues.push(`${id}: kin[${i}].reversals is not an integer`);
    }
  }
}

function checkPlayer(player, issues, los) {
  const tag = `${player.name || player.steamid}`;
  for (const [key, [lo, hi]] of Object.entries(RANGES)) {
    const v = player[key];
    if (v == null) continue;
    if (!finiteOrNull(v)) issues.push(`${tag}: ${key} is not finite (${v})`);
    else if (v < lo || v > hi) issues.push(`${tag}: ${key} out of range [${lo}, ${hi}]: ${v}`);
  }
  for (const [key, nKey] of [
    ['reaction', 'reactionN'],
    ['timeToDamage', 'timeToDamageN'],
    ['crosshair', 'crosshairN'],
    ['counterStrafe', 'counterStrafeN'],
    ['firstBullet', 'firstBulletN'],
    ['spray', 'sprayN'],
    ['preAim', 'preAimN'],
    ['ttdSub100', 'timeToDamageN'],
    ['convergenceShare', 'convergenceEligibleN'],
    ['landingInstantShare', 'reactionN']
  ]) {
    if (player[key] != null && !(player[nKey] > 0)) issues.push(`${tag}: ${key} has a value without samples`);
    if (player[nKey] != null && (!Number.isInteger(player[nKey]) || player[nKey] < 0))
      issues.push(`${tag}: ${nKey} is not a non-negative integer: ${player[nKey]}`);
  }
  for (const key of [
    'convergenceN',
    'convergenceEligibleN',
    'convergenceStrongN',
    'convergenceSubtleN',
    'landingInstantN',
    'landingFastN'
  ]) {
    const v = player[key];
    if (v != null && (!Number.isInteger(v) || v < 0)) issues.push(`${tag}: ${key} is not a non-negative integer: ${v}`);
  }
  if (player.convergenceN != null && player.convergenceEligibleN != null && player.convergenceN > player.convergenceEligibleN)
    issues.push(`${tag}: convergenceN (${player.convergenceN}) > convergenceEligibleN (${player.convergenceEligibleN})`);
  if (
    player.convergenceN != null &&
    player.convergenceStrongN != null &&
    player.convergenceSubtleN != null &&
    player.convergenceStrongN + player.convergenceSubtleN !== player.convergenceN
  )
    issues.push(`${tag}: convergenceStrongN + convergenceSubtleN != convergenceN`);
  if (player.landingInstantN != null && player.reactionN != null && player.landingInstantN > player.reactionN)
    issues.push(`${tag}: landingInstantN (${player.landingInstantN}) > reactionN (${player.reactionN})`);
  if (player.landingFastN != null && player.landingInstantN != null && player.landingFastN < player.landingInstantN)
    issues.push(`${tag}: landingFastN (${player.landingFastN}) < landingInstantN (${player.landingInstantN})`);
  if (player.rounds !== undefined) {
    if (!Array.isArray(player.rounds)) issues.push(`${tag}: rounds is not an array`);
    else {
      for (const row of player.rounds) {
        if (!Array.isArray(row) || row.length < 15) {
          issues.push(`${tag}: rounds row must have 15 entries`);
          continue;
        }
        for (const idx of [7, 8, 9, 10, 11, 13, 14]) {
          if (!Array.isArray(row[idx])) issues.push(`${tag}: rounds row[${idx}] is not an array`);
        }
        if (!Number.isInteger(row[12]) || row[12] < 0)
          issues.push(`${tag}: rounds row[12] convergenceEligible is not a non-negative integer`);
      }
    }
  }
  if (player.hits > player.shots) issues.push(`${tag}: hits (${player.hits}) > shots (${player.shots})`);
  if (!los && Object.keys(player.odd || {}).length) issues.push(`${tag}: radar fallback raised anomaly warnings`);
  if (player.shots < 0 || player.hits < 0) issues.push(`${tag}: negative shot/hit counts`);
}

function validateAimFacts({ file = null, core, aim, mySteamId = null } = {}) {
  if (!core || !Array.isArray(core.players) || !core.players.length) throw new Error('core players are required');
  if (!aim || !aim.players) throw new Error('aim facts are required');
  const summary = summarizeAim(aim, core, mySteamId || core.players[0].steamid);
  const los = !!aim.los;
  const issues = [];
  if (aim.version !== AIM_VERSION) issues.push(`aim version ${aim.version} != ${AIM_VERSION}`);
  if (summary.lineOfSight !== los) issues.push('summary lineOfSight does not match facts.los');
  if (summary.visibility !== (los ? 'geometry' : 'radar')) issues.push('unexpected visibility label');
  const players = summary.players.map(p => ({
    steamid: p.steamid,
    name: p.name,
    shots: p.shots,
    hits: p.hits,
    counterStrafe: p.counterStrafe,
    counterStrafeN: p.counterStrafeN,
    firstBullet: p.firstBullet,
    firstBulletN: p.firstBulletN,
    spray: p.spray,
    sprayN: p.sprayN,
    headHits: p.headHits,
    reaction: p.reaction,
    reactionN: p.reactionN,
    fastReactions: p.fastReactions,
    timeToDamage: p.timeToDamage,
    timeToDamageN: p.timeToDamageN,
    crosshair: p.crosshair,
    crosshairN: p.crosshairN,
    preAim: p.preAim,
    preAimN: p.preAimN,
    ttdSub100: p.ttdSub100,
    convergenceN: p.convergenceN,
    convergenceEligibleN: p.convergenceEligibleN,
    convergenceShare: p.convergenceShare,
    convergenceStrongN: p.convergenceStrongN,
    convergenceSubtleN: p.convergenceSubtleN,
    landingInstantN: p.landingInstantN,
    landingFastN: p.landingFastN,
    landingInstantShare: p.landingInstantShare,
    rounds: p.rounds,
    odd: p.odd
  }));
  for (const p of players) checkPlayer(p, issues, los);
  checkKinematics(aim, issues);
  const totals = core.players.map(cp => aimTotals(aim, cp.steamid)).filter(Boolean);
  if (totals.some(t => t.los !== los)) issues.push('aimTotals los flag does not match facts.los');
  for (const t of totals) {
    if (!Array.isArray(t.convergence) || t.convergenceN !== t.convergence.length)
      issues.push('aimTotals convergenceN does not match convergence list');
    if (t.convergenceN > (t.convergenceEligibleN ?? 0)) issues.push('aimTotals convergenceN > convergenceEligibleN');
    for (const c of Array.isArray(t.convergence) ? t.convergence : [])
      if (!c || (c.class !== 'strong' && c.class !== 'subtle')) issues.push(`aimTotals convergence has invalid class: ${c?.class}`);
    if (!Array.isArray(t.landingInstant) || t.landingInstantN !== t.landingInstant.length)
      issues.push('aimTotals landingInstantN does not match landingInstant list');
    if (t.preAim != null && !(t.preAimN > 0)) issues.push('aimTotals preAim has a value without samples');
  }
  const pooled = {
    reaction: totals.flatMap(t => t.reaction).sort((a, b) => a - b),
    ttd: totals.flatMap(t => t.ttd).sort((a, b) => a - b),
    xhair: totals.flatMap(t => t.xhair).sort((a, b) => a - b),
    shots: totals.reduce((n, t) => n + t.shots, 0),
    hits: totals.reduce((n, t) => n + t.hits, 0),
    players: players.length
  };
  const median = arr => (arr.length ? arr[arr.length >> 1] : null);
  const pooledSummary = {
    reaction: {
      n: pooled.reaction.length,
      median: median(pooled.reaction),
      min: pooled.reaction[0] ?? null,
      max: pooled.reaction.at(-1) ?? null
    },
    timeToDamage: { n: pooled.ttd.length, median: median(pooled.ttd), min: pooled.ttd[0] ?? null, max: pooled.ttd.at(-1) ?? null },
    crosshair: { n: pooled.xhair.length, median: median(pooled.xhair), min: pooled.xhair[0] ?? null, max: pooled.xhair.at(-1) ?? null },
    shots: pooled.shots,
    hits: pooled.hits,
    players: pooled.players
  };
  return {
    file,
    map: core.map || null,
    tickrate: summary.tickrate,
    aimVersion: aim.version,
    visibility: summary.visibility,
    lineOfSight: los,
    players,
    pooled: pooledSummary,
    issues,
    ok: issues.length === 0
  };
}

module.exports = { validateAimFacts, RANGES, KIN_RANGES };
