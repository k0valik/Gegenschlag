/* global module, globalThis, EconomyShapeCore */
'use strict';
// Shared product-facing Economy companion view model used by both the main Economy page and the
// compact always-on-top pop-out. Converts the existing shaped snapshot + optional `economy.plan`
// result + foundation estimates/forecasts into plain-language decisions, projections, confidence
// context and status pills. Also hosts the shared debounced/deduped auto-refresh scheduler.
const EconomyShapeCompanion = (() => {
  const Core =
    typeof EconomyShapeCore !== 'undefined' ? EconomyShapeCore : typeof require === 'function' ? require('./economy-shape-core') : {};
  const {
    cleanString,
    pickNumber,
    normalizeAssumptions,
    normalizeConfidence,
    normalizeSide,
    normalizeBuyTag,
    normalizeWeaponList,
    normalizeUnknowns,
    normalizeWarningList,
    buildInfo,
    firstKnownInfo,
    formatMoney,
    formatAge,
    sourceLabel,
    confidenceLabel
  } = Core;

  const PLAN_KINDS = {
    full_buy: {
      label: 'Full buy',
      advice: 'Buy full rifles, armor and utility — go for the round.',
      reason: 'Team can afford a full buy.',
      tone: 'good'
    },
    half_buy: {
      label: 'Half buy',
      advice: 'Buy a partial loadout and keep some money for next round.',
      reason: 'A partial buy keeps cash for the next round.',
      tone: 'calm'
    },
    force_buy: {
      label: 'Force buy',
      advice: 'Spend now to stay in the round; next round will be tight.',
      reason: 'Spending now improves this round but weakens next round.',
      tone: 'warn'
    },
    eco: {
      label: 'Eco / save',
      advice: 'Save this round and build money for the next buy.',
      reason: 'Saving keeps next-round buying power strong.',
      tone: 'calm'
    },
    hero_rifle: {
      label: 'Hero rifle',
      advice: 'One player buys a rifle; the rest save.',
      reason: 'Concentrates the buy on one rifle carrier.',
      tone: 'warn'
    },
    one_drop: {
      label: 'One-drop force',
      advice: 'One player buys a rifle for a teammate who needs it.',
      reason: 'A weapon drop helps a teammate fight without spending.',
      tone: 'warn'
    },
    two_drop: {
      label: 'Two-drop force',
      advice: 'Two rifles are bought for teammates who need them.',
      reason: 'Two weapon drops help the team without draining every wallet.',
      tone: 'warn'
    }
  };

  const ENEMY_CATEGORIES = {
    full_buy: {
      label: 'Full-buy threat',
      detail: 'They can afford rifles, armor and utility — expect a full buy.',
      tone: 'bad'
    },
    half_buy: {
      label: 'Half-buy / force threat',
      detail: 'They can afford a partial or force buy — expect rifles with limited utility.',
      tone: 'warn'
    },
    force_buy: {
      label: 'Force-buy threat',
      detail: 'They may force-buy now and be tight next round.',
      tone: 'warn'
    },
    eco: {
      label: 'Anti-eco chance',
      detail: 'They are likely saving — watch for cheap weapons and pistols.',
      tone: 'good'
    },
    pistol: {
      label: 'Pistol round',
      detail: 'Pistol-round economy — armor and utility decide it.',
      tone: 'calm'
    },
    unknown: {
      label: 'Enemy buy unknown',
      detail: 'Live GSI only sees your own player. Add an enemy estimate in Config, or enable OCR/observer data.',
      tone: 'muted'
    }
  };

  function moneyText(value) {
    const n = pickNumber(value);
    return n === null ? 'Unknown' : formatMoney(n);
  }

  function mapLabel(value) {
    return String(value || 'Unknown')
      .replace(/^(de|cs|ar)_/, '')
      .replace(/^\w/, c => c.toUpperCase());
  }

  function normalizePlanKind(value) {
    const raw = cleanString(value, 40).toLowerCase();
    if (!raw) return '';
    if (raw === 'full' || raw === 'fullbuy') return 'full_buy';
    if (raw === 'half' || raw === 'halfbuy') return 'half_buy';
    if (raw === 'force' || raw === 'forcebuy') return 'force_buy';
    if (raw === 'eco' || raw === 'save' || raw === 'ecobuy') return 'eco';
    if (raw === 'hero' || raw === 'herorifle') return 'hero_rifle';
    if (raw === 'onedrop' || raw === 'one_drop_force' || raw === 'drop') return 'one_drop';
    if (raw === 'twodrop' || raw === 'two_drop_force') return 'two_drop';
    return PLAN_KINDS[raw] ? raw : '';
  }

  function planKindMeta(kind) {
    const key = normalizePlanKind(kind);
    if (key && PLAN_KINDS[key]) return { key, ...PLAN_KINDS[key] };
    return { key: '', label: 'No plan yet', advice: '', reason: '', tone: 'muted' };
  }

  function normalizePlanConfidence(value) {
    const raw = cleanString(value, 24).toLowerCase();
    if (raw === 'confirmed' || raw === 'high') return 'confirmed';
    if (raw === 'inferred' || raw === 'medium' || raw === 'low') return 'inferred';
    return 'unknown';
  }

  function planConfidenceLabel(conf) {
    return conf === 'confirmed' ? 'Confirmed inputs' : conf === 'inferred' ? 'Inferred inputs' : 'Unknown inputs';
  }

  function shapePlanDonation(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const from = cleanString(raw.from ?? raw.donor, 80);
    const to = cleanString(raw.to ?? raw.recipient, 80);
    if (!from && !to) return null;
    const cost = pickNumber(raw.cost);
    return {
      from: from || 'Unknown donor',
      to: to || 'Unknown recipient',
      item: cleanString(raw.item, 60) || 'Weapon',
      cost,
      costText: moneyText(cost),
      origin: cleanString(raw.origin, 24) || 'donated'
    };
  }

  function shapePlanPurchase(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const purposeRaw = raw.purpose && typeof raw.purpose === 'object' ? raw.purpose : {};
    return {
      item: cleanString(raw.item, 60) || 'Item',
      price: pickNumber(raw.price),
      priceText: moneyText(raw.price),
      purpose: cleanString(purposeRaw.kind, 24) || 'personal',
      recipient: cleanString(purposeRaw.recipient, 80)
    };
  }

  function shapePlanLoadoutItem(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      item: cleanString(raw.item, 60) || 'Item',
      rawName: cleanString(raw.rawName, 80),
      origin: cleanString(raw.origin, 24) || 'unknown',
      confidence: normalizePlanConfidence(raw.confidence),
      assumptions: normalizeAssumptions(raw.assumptions, 6)
    };
  }

  function shapePlanPlayer(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const loadoutRaw = raw.finalLoadout && typeof raw.finalLoadout === 'object' ? raw.finalLoadout : {};
    const purchases = Array.isArray(raw.purchases) ? raw.purchases.map(shapePlanPurchase).filter(Boolean) : [];
    return {
      playerKey: cleanString(raw.playerKey ?? raw.playerId ?? raw.name, 80),
      playerId: cleanString(raw.playerId, 80),
      name: cleanString(raw.name, 80) || cleanString(raw.playerId, 80) || 'Player',
      slot: pickNumber(raw.slot),
      cashBefore: pickNumber(raw.cashBefore),
      cashBeforeText: moneyText(raw.cashBefore),
      cashConfidence: normalizePlanConfidence(raw.cashConfidence),
      purchases,
      personalSpend: pickNumber(raw.personalSpend) ?? 0,
      donationSpend: pickNumber(raw.donationSpend) ?? 0,
      totalSpend: pickNumber(raw.totalSpend) ?? 0,
      cashAfter: pickNumber(raw.cashAfter),
      cashAfterText: moneyText(raw.cashAfter),
      shortfall: pickNumber(raw.shortfall) ?? 0,
      startingEquipmentValue: pickNumber(raw.startingEquipmentValue) ?? 0,
      finalLoadout: {
        primary: shapePlanLoadoutItem(loadoutRaw.primary),
        secondary: shapePlanLoadoutItem(loadoutRaw.secondary),
        grenades: Array.isArray(loadoutRaw.grenades) ? loadoutRaw.grenades.map(shapePlanLoadoutItem).filter(Boolean) : [],
        armor: pickNumber(loadoutRaw.armor) ?? 0,
        helmet: loadoutRaw.helmet === true,
        defuseKit: loadoutRaw.defuseKit === true,
        equipmentCost: pickNumber(loadoutRaw.equipmentCost) ?? 0
      },
      currentStrength: pickNumber(raw.currentStrength) ?? 0,
      loadoutConfidence: normalizePlanConfidence(raw.loadoutConfidence),
      assumptions: normalizeAssumptions(raw.assumptions, 10)
    };
  }

  function shapePlanProjectionPlayer(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const incomeLines = Array.isArray(raw.incomeLines)
      ? raw.incomeLines.slice(0, 12).map(line => ({
          code: cleanString(line?.code, 60),
          label: cleanString(line?.label, 80),
          amount: line?.amount && typeof line.amount === 'object' ? pickNumber(line.amount.value) : pickNumber(line?.amount),
          assumptions: normalizeAssumptions(line?.assumptions, 4)
        }))
      : [];
    return {
      playerKey: cleanString(raw.playerKey ?? raw.playerId ?? raw.name, 80),
      playerId: cleanString(raw.playerId, 80),
      name: cleanString(raw.name, 80) || cleanString(raw.playerId, 80) || 'Player',
      incomeLines,
      incomeTotal: pickNumber(raw.incomeTotal),
      cashAfter: pickNumber(raw.cashAfter),
      nextRoundCash: pickNumber(raw.nextRoundCash),
      nextRoundCashText: moneyText(raw.nextRoundCash),
      moneyCapApplied: raw.moneyCapApplied === true,
      retainedEquipmentValue: pickNumber(raw.retainedEquipmentValue) ?? 0,
      nextRoundReadiness: pickNumber(raw.nextRoundReadiness),
      nextRoundReadinessText: moneyText(raw.nextRoundReadiness),
      fullBuyTargetCost: pickNumber(raw.fullBuyTargetCost),
      fullBuyShortfall: pickNumber(raw.fullBuyShortfall),
      fullBuyReady: typeof raw.fullBuyReady === 'boolean' ? raw.fullBuyReady : null,
      halfBuyReady: typeof raw.halfBuyReady === 'boolean' ? raw.halfBuyReady : null,
      assumptions: normalizeAssumptions(raw.assumptions, 10)
    };
  }

  function shapePlanProjection(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      scenario: cleanString(raw.scenario, 32) || 'unknown',
      outcome: cleanString(raw.outcome, 8),
      nextRound: pickNumber(raw.nextRound),
      nextRoundIsHalfStart: typeof raw.nextRoundIsHalfStart === 'boolean' ? raw.nextRoundIsHalfStart : null,
      nextRoundStartMoney: pickNumber(raw.nextRoundStartMoney),
      players: Array.isArray(raw.players) ? raw.players.map(shapePlanProjectionPlayer).filter(Boolean) : [],
      totalNextCash: pickNumber(raw.totalNextCash),
      totalRetainedEquipmentValue: pickNumber(raw.totalRetainedEquipmentValue) ?? 0,
      totalReadiness: pickNumber(raw.totalReadiness),
      fullBuyReadyPlayers: pickNumber(raw.fullBuyReadyPlayers) ?? 0,
      assumptions: normalizeAssumptions(raw.assumptions, 10)
    };
  }

  function shapePlanScore(raw) {
    const src = raw && typeof raw === 'object' ? raw : {};
    return {
      currentStrengthTotal: pickNumber(src.currentStrengthTotal) ?? 0,
      futureReadinessTotal: pickNumber(src.futureReadinessTotal) ?? 0,
      currentComponent: pickNumber(src.currentComponent) ?? 0,
      futureComponent: pickNumber(src.futureComponent) ?? 0,
      total: pickNumber(src.total) ?? 0,
      currentWeight: pickNumber(src.currentWeight),
      futureWeight: pickNumber(src.futureWeight),
      futureSuppressedByReset: src.futureSuppressedByReset === true,
      notes: normalizeAssumptions(src.notes, 8)
    };
  }

  function shapePlanComparison(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      selectedPlanId: cleanString(raw.selectedPlanId, 60),
      scoreDelta: pickNumber(raw.scoreDelta),
      currentStrengthDelta: pickNumber(raw.currentStrengthDelta),
      futureReadinessDelta: pickNumber(raw.futureReadinessDelta),
      conservativeLossReadinessDelta: pickNumber(raw.conservativeLossReadinessDelta),
      expectedLossReadinessDelta: pickNumber(raw.expectedLossReadinessDelta),
      explanation: cleanString(raw.explanation, 500)
    };
  }

  function shapePlanFeasibility(raw) {
    const src = raw && typeof raw === 'object' ? raw : {};
    const status = cleanString(src.status, 24).toLowerCase() === 'infeasible' ? 'infeasible' : 'feasible';
    return {
      status,
      feasible: status === 'feasible',
      shortfall: pickNumber(src.shortfall) ?? 0,
      reasons: normalizeAssumptions(src.reasons, 8)
    };
  }

  function shapePlanEvaluation(raw, { detailed = false } = {}) {
    if (!raw || typeof raw !== 'object') return null;
    const planId = cleanString(raw.planId ?? raw.kind, 60);
    const kind = normalizePlanKind(raw.kind ?? raw.planId) || planId;
    const out = {
      planId,
      kind,
      kindLabel: planKindMeta(kind).label || cleanString(raw.title, 80) || planId,
      title: cleanString(raw.title, 80) || planKindMeta(kind).label || planId,
      selected: raw.selected === true,
      feasibility: shapePlanFeasibility(raw.feasibility),
      totalSpend: pickNumber(raw.totalSpend) ?? 0,
      totalSpendText: moneyText(pickNumber(raw.totalSpend) ?? 0),
      currentStrength: pickNumber(raw.currentStrength) ?? 0,
      finalEquipmentValue: pickNumber(raw.finalEquipmentValue),
      startingEquipmentValue: pickNumber(raw.startingEquipmentValue),
      score: shapePlanScore(raw.score),
      donations: Array.isArray(raw.donations) ? raw.donations.map(shapePlanDonation).filter(Boolean) : [],
      explanations: normalizeAssumptions(raw.explanations, 16),
      caveats: normalizeAssumptions(raw.caveats, 12),
      comparison: shapePlanComparison(raw.comparison),
      players: [],
      projections: []
    };
    if (detailed) {
      out.players = Array.isArray(raw.players) ? raw.players.map(shapePlanPlayer).filter(Boolean) : [];
      out.projections = Array.isArray(raw.projections) ? raw.projections.map(shapePlanProjection).filter(Boolean) : [];
    }
    return out;
  }

  function shapeCoverage(raw) {
    const src = raw && typeof raw === 'object' ? raw : {};
    const teamSize = pickNumber(src.teamSize) ?? 5;
    const knownPlayers = pickNumber(src.knownPlayers) ?? 0;
    const knownCashPlayers = pickNumber(src.knownCashPlayers) ?? 0;
    const unknownSlots = pickNumber(src.unknownSlots) ?? Math.max(0, teamSize - knownPlayers);
    return {
      teamSize,
      knownPlayers,
      knownCashPlayers,
      unknownSlots,
      partial: src.partial === true || unknownSlots > 0 || knownPlayers < teamSize,
      sideKnown: src.sideKnown !== false
    };
  }

  function shapeSecondDrop(raw) {
    if (!raw || typeof raw !== 'object') return null;
    return {
      oneDropPlanId: cleanString(raw.oneDropPlanId, 60),
      twoDropPlanId: cleanString(raw.twoDropPlanId, 60),
      secondDropFeasible: raw.secondDropFeasible === true,
      secondDonation: shapePlanDonation(raw.secondDonation),
      scoreDelta: pickNumber(raw.scoreDelta),
      currentStrengthDelta: pickNumber(raw.currentStrengthDelta),
      conservativeLossReadinessDelta: pickNumber(raw.conservativeLossReadinessDelta),
      expectedLossReadinessDelta: pickNumber(raw.expectedLossReadinessDelta),
      donorNextCashDelta: pickNumber(raw.donorNextCashDelta),
      recipientStrengthDelta: pickNumber(raw.recipientStrengthDelta),
      explanation: cleanString(raw.explanation, 600)
    };
  }

  function shapePlan(raw) {
    if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null;
    if (raw.__shapedPlan === true) return raw;
    const coverage = shapeCoverage(raw.coverage);
    const rawPlans = Array.isArray(raw.plans) ? raw.plans.filter(plan => plan && typeof plan === 'object') : [];
    const recommendedId = cleanString(raw.recommendedPlanId, 60);
    const selectedIndex = Math.max(
      0,
      rawPlans.findIndex(plan => plan.selected === true) >= 0
        ? rawPlans.findIndex(plan => plan.selected === true)
        : rawPlans.findIndex(plan => cleanString(plan.planId, 60) === recommendedId)
    );
    const plans = rawPlans.map((plan, index) => shapePlanEvaluation(plan, { detailed: index === selectedIndex })).filter(Boolean);
    const selectedPlan = plans[selectedIndex] || null;
    if (selectedPlan) {
      selectedPlan.selected = true;
      for (let i = 0; i < plans.length; i++) if (i !== selectedIndex) plans[i].selected = false;
    }
    return {
      __shapedPlan: true,
      version: cleanString(raw.version, 80),
      rulesetVersion: cleanString(raw.rulesetVersion, 60),
      priceTableVersion: cleanString(raw.priceTableVersion, 60),
      side: normalizeSide(raw.side),
      round: pickNumber(raw.round),
      nextRound: pickNumber(raw.nextRound),
      nextRoundIsHalfStart: typeof raw.nextRoundIsHalfStart === 'boolean' ? raw.nextRoundIsHalfStart : null,
      recommendedPlanId: recommendedId,
      recommendedPlanKind: normalizePlanKind(raw.recommendedPlanKind ?? selectedPlan?.kind),
      recommendationConfidence: normalizePlanConfidence(raw.recommendationConfidence),
      coverage,
      selectedPlan,
      plans,
      secondDropMarginal: shapeSecondDrop(raw.secondDropMarginal),
      explanations: normalizeAssumptions(raw.explanations, 24),
      caveats: normalizeAssumptions(raw.caveats, 12),
      assumptions: normalizeAssumptions(raw.assumptions, 12),
      ruleNotes: normalizeAssumptions(raw.ruleNotes, 16)
    };
  }

  function metricHasValue(metric) {
    return metric && pickNumber(metric.point) !== null;
  }

  function firstMetric(estimate, preferredKeys = []) {
    const metrics = Array.isArray(estimate?.metrics) ? estimate.metrics : [];
    for (const key of preferredKeys) {
      const found = metrics.find(metric => metric.key === key && metricHasValue(metric));
      if (found) return found;
    }
    return metrics.find(metricHasValue) || null;
  }

  function subjectText(subjectKind, side = '', label = '', name = '', playerId = '') {
    if (subjectKind === 'ownTeam') return 'Own team';
    if (subjectKind === 'enemyTeam') return 'Enemy team';
    if (subjectKind === 'localPlayer') return 'Local player';
    if (subjectKind === 'team') return side ? `Team ${side}` : 'Team';
    if (subjectKind === 'player') return name || label || playerId || 'Player';
    return 'Unknown';
  }

  function shapeEstimateSummary(estimate) {
    if (!estimate || typeof estimate !== 'object') return null;
    const subjectKind = cleanString(estimate.subjectKind ?? estimate.subject?.kind, 32);
    const side = normalizeSide(estimate.side ?? estimate.resolved?.side);
    const label = subjectText(
      subjectKind,
      side,
      cleanString(estimate.subjectLabel, 60),
      cleanString(estimate.name, 60),
      cleanString(estimate.playerId, 60)
    );
    const metric = firstMetric(estimate, ['preBuyMoney', 'postBuyMoney', 'nextRoundPreBuyMoney', 'nextPreBuyMoney', 'equipValue']);
    const tag = (estimate.tags || []).find(item => item.key === 'teamBuyTag' || item.key === 'playerBuyTag');
    const topTag = tag?.distribution?.[0] || null;
    return {
      subjectKind,
      side,
      label,
      metricLabel: metric?.label || '',
      valueText: metric ? moneyText(metric.point) : '',
      rangeText: metric?.hasInterval ? `${moneyText(metric.low)} – ${moneyText(metric.high)}` : '',
      buyTag: topTag?.tag ? normalizePlanKind(topTag.tag) || topTag.tag : normalizePlanKind(tag?.point) || tag?.point || '',
      buyTagPercent: topTag && pickNumber(topTag.percent) !== null ? Math.round(topTag.percent) : null,
      basisLabel: cleanString(estimate.basisLabel ?? estimate.info?.basisLabel, 40) || 'Estimate',
      confidenceLabel: cleanString(estimate.info?.confidenceLabel, 24) || confidenceLabel(estimate.confidence),
      sourceLabel: cleanString(estimate.info?.sourceLabel, 24) || sourceLabel(estimate.source),
      isSpeculative: estimate.isSpeculative === true,
      round: pickNumber(estimate.round),
      info: estimate.info || buildInfo(estimate.source || 'inferred', estimate.confidence || 'low', estimate.assumptions)
    };
  }

  function shapeForecastSummary(forecast) {
    if (!forecast || typeof forecast !== 'object') return null;
    const subjectKind = cleanString(forecast.subjectKind ?? forecast.subject?.kind, 32);
    const side = normalizeSide(forecast.side ?? forecast.resolved?.side);
    const label = subjectText(
      subjectKind,
      side,
      cleanString(forecast.subjectLabel, 60),
      cleanString(forecast.name, 60),
      cleanString(forecast.playerId, 60)
    );
    const expectedMetric =
      firstMetric(forecast.expected, ['nextRoundPreBuyMoney', 'nextPreBuyMoney', 'teamNextPreBuyMoney', 'postBuyMoney']) ||
      firstMetric(forecast.expected, []);
    const outcome = forecast.sixClassOutcome || {};
    const classList = Array.isArray(outcome.classes) ? outcome.classes : [];
    let winProb = pickNumber(outcome.targetWinProbability);
    if (winProb === null && classList.length) {
      winProb = classList.reduce(
        (sum, item) => sum + (String(item.key || '').startsWith('win_') ? pickNumber(item.probability) || 0 : 0),
        0
      );
    }
    const probability = winProb !== null && winProb >= 0 && winProb <= 1 ? winProb : null;
    return {
      subjectKind,
      side,
      label,
      fromRound: pickNumber(forecast.fromRound),
      targetRound: pickNumber(forecast.targetRound),
      horizon: pickNumber(forecast.horizon) ?? 1,
      metricLabel: expectedMetric?.label || 'Next-round cash',
      valueText: expectedMetric ? moneyText(expectedMetric.point) : '',
      rangeText: expectedMetric?.hasInterval ? `${moneyText(expectedMetric.low)} – ${moneyText(expectedMetric.high)}` : '',
      winProbability: probability,
      winProbabilityText: probability === null ? '' : `${Math.round(probability * 100)}% win`,
      basisLabel: cleanString(forecast.basisLabel ?? forecast.info?.basisLabel, 40) || 'Forecast',
      confidenceLabel: cleanString(forecast.info?.confidenceLabel, 24) || confidenceLabel(forecast.confidence),
      sourceLabel: cleanString(forecast.info?.sourceLabel, 24) || sourceLabel(forecast.source),
      isSpeculative: forecast.isSpeculative === true,
      outcomeModelVersion: cleanString(forecast.outcomeModelVersion, 80),
      info: forecast.info || buildInfo(forecast.source || 'inferred', forecast.confidence || 'low', forecast.assumptions)
    };
  }

  function shapeEstimatesCollection(shaped, foundation) {
    const live = foundation?.estimateResult?.estimates;
    const snapshot = shaped?.economyEstimates;
    const source = Array.isArray(live) && live.length ? 'live' : Array.isArray(snapshot) && snapshot.length ? 'snapshot' : 'none';
    const list = source === 'live' ? live : source === 'snapshot' ? snapshot : [];
    const ordered = [...list].sort((a, b) => {
      const rank = estimate => {
        const kind = estimate?.subjectKind || '';
        if (kind === 'ownTeam' || kind === 'localPlayer') return 0;
        if (kind === 'enemyTeam') return 1;
        return 2;
      };
      return rank(a) - rank(b);
    });
    return {
      source,
      items: ordered.map(shapeEstimateSummary).filter(Boolean).slice(0, 2)
    };
  }

  function shapeForecastCollection(shaped, foundation) {
    const live = foundation?.forecastResult?.forecasts;
    const snapshot = shaped?.economyForecasts;
    const source = Array.isArray(live) && live.length ? 'live' : Array.isArray(snapshot) && snapshot.length ? 'snapshot' : 'none';
    const list = source === 'live' ? live : source === 'snapshot' ? snapshot : [];
    const ordered = [...list].sort((a, b) => {
      const rank = forecast => {
        const kind = forecast?.subjectKind || '';
        if (kind === 'ownTeam' || kind === 'localPlayer') return 0;
        if (kind === 'enemyTeam') return 1;
        return 2;
      };
      return rank(a) - rank(b);
    });
    return {
      source,
      item: ordered.length ? shapeForecastSummary(ordered[0]) : null
    };
  }

  function metricDisplay(metrics, preferredKeys = []) {
    const list = Array.isArray(metrics) ? metrics : [];
    for (const key of preferredKeys) {
      const metric = list.find(item => item.key === key);
      if (!metric) continue;
      const point = pickNumber(metric.point);
      const low = pickNumber(metric.low);
      const high = pickNumber(metric.high);
      if (point === null && low === null && high === null) continue;
      const rangeText = low !== null && high !== null && (low !== high || point === null) ? `${moneyText(low)} – ${moneyText(high)}` : '';
      return {
        metric,
        point,
        low,
        high,
        valueText: point !== null ? moneyText(point) : rangeText || 'Unknown',
        rangeText,
        hasRange: !!rangeText
      };
    }
    return { metric: null, point: null, low: null, high: null, valueText: 'Unknown', rangeText: '', hasRange: false };
  }

  function shapeUnifiedPlayerRow(row) {
    if (!row || typeof row !== 'object') return null;
    const side = normalizeSide(row.side);
    const label = cleanString(row.label, 80) || cleanString(row.name, 80) || cleanString(row.playerId, 80) || 'Player';
    const posture = row.posture || { dominant: 'unknown', label: 'Unknown', tone: 'muted', confidence: null, abstained: true };
    const metrics = Array.isArray(row.metrics) ? row.metrics : [];
    return {
      key: cleanString(row.playerId, 80) || cleanString(row.name, 80) || `${side || 'player'}:${row.slot ?? label}`,
      slot: pickNumber(row.slot),
      playerId: cleanString(row.playerId, 80),
      name: cleanString(row.name, 80),
      label,
      side,
      identified: row.identified === true,
      identityConfidence: normalizeConfidence(row.identityConfidence || 'unknown'),
      identityLabel: row.identified === true ? 'Identified' : 'Provisional identity',
      sourceLabel: cleanString(row.info?.sourceLabel, 24) || sourceLabel(row.source),
      confidenceLabel: cleanString(row.info?.confidenceLabel, 24) || confidenceLabel(row.confidence),
      money: metricDisplay(metrics, ['postBuyMoney', 'preBuyMoney', 'nextRoundPreBuyMoney', 'nextPreBuyMoney']),
      equip: metricDisplay(metrics, ['equipValue', 'nextRoundEquipValue']),
      spend: metricDisplay(metrics, ['spent', 'nextRoundSpent']),
      posture,
      readiness: posture.label || 'Unknown',
      tone: posture.tone || 'muted',
      unknowns: Array.isArray(row.unknowns) ? row.unknowns : [],
      assumptions: normalizeAssumptions(row.assumptions, 8),
      metrics
    };
  }

  function shapeUnifiedTeam(raw, matchSide) {
    if (!raw || typeof raw !== 'object') return null;
    const side = normalizeSide(raw.side) || normalizeSide(raw.team?.side);
    const relation = matchSide && side ? (side === matchSide ? 'Own team' : 'Enemy team') : side ? `Team ${side}` : 'Team';
    const team = raw.team && typeof raw.team === 'object' ? raw.team : {};
    const teamMetrics = Array.isArray(team.metrics) ? team.metrics : [];
    const posture = team.posture || { dominant: 'unknown', label: 'Unknown', tone: 'muted', confidence: null, abstained: true };
    const players = (Array.isArray(raw.players) ? raw.players : []).map(shapeUnifiedPlayerRow).filter(Boolean);
    const coverage = raw.coverage || {};
    const unknownSlots = pickNumber(raw.unknownSlots) ?? pickNumber(coverage.unknownSlots) ?? 0;
    const diagnostics = raw.diagnostics || {};
    return {
      side,
      relation,
      sideLabel: side ? `Team ${side}` : 'Team',
      round: pickNumber(raw.round),
      phase: cleanString(raw.phase, 40),
      posture,
      readiness: posture.label || 'Unknown',
      tone: posture.tone || 'muted',
      confidenceLabel: cleanString(team.info?.confidenceLabel, 24) || confidenceLabel(team.confidence),
      sourceLabel: cleanString(team.info?.sourceLabel, 24) || sourceLabel(team.source),
      basisLabel: cleanString(team.basisLabel ?? team.info?.basisLabel, 40) || 'Estimate',
      money: metricDisplay(teamMetrics, ['postBuyMoney', 'preBuyMoney']),
      preBuy: metricDisplay(teamMetrics, ['preBuyMoney']),
      equip: metricDisplay(teamMetrics, ['equipValue']),
      spend: metricDisplay(teamMetrics, ['spent']),
      players,
      unknownSlots,
      knownPlayers: pickNumber(coverage.knownPlayers) ?? players.length,
      rosterSize: pickNumber(coverage.rosterSize) ?? 0,
      hasUnknownSlots: unknownSlots > 0,
      notes: normalizeAssumptions(diagnostics.notes, 4),
      conflicts: Array.isArray(diagnostics.conflicts) ? diagnostics.conflicts.slice(0, 4) : [],
      assumptions: normalizeAssumptions(raw.assumptions, 8),
      unknowns: Array.isArray(raw.unknowns) ? raw.unknowns : [],
      versions: raw.versions || {}
    };
  }

  function shapeUnifiedScoreboard(shaped) {
    const list = Array.isArray(shaped?.economyUnified) ? shaped.economyUnified : [];
    if (!list.length) return { available: false, teams: [], round: null };
    const matchSide = normalizeSide(shaped?.match?.side);
    const teams = list
      .map(item => shapeUnifiedTeam(item, matchSide))
      .filter(Boolean)
      .sort((a, b) => {
        const rank = team => (matchSide && team.side === matchSide ? 0 : 1);
        return rank(a) - rank(b) || String(a.side).localeCompare(String(b.side));
      });
    return {
      available: teams.length > 0,
      teams,
      round: pickNumber(teams[0]?.round)
    };
  }

  function topForecastBuyTag(tags, preferredKey = '') {
    const list = Array.isArray(tags) ? tags : [];
    const entry =
      (preferredKey && list.find(item => item && item.key === preferredKey)) ||
      list.find(item => item && (item.key === 'teamBuyTag' || item.key === 'playerBuyTag')) ||
      null;
    const top = entry?.distribution?.[0] || null;
    const raw = cleanString(top?.tag ?? top?.key ?? entry?.point, 32);
    const percent = pickNumber(top?.percent);
    if (!raw) {
      return { raw: '', kind: '', label: 'Unknown', tone: 'muted', percent: null };
    }
    const kind = normalizePlanKind(raw);
    if (!kind) {
      return {
        raw,
        kind: '',
        label: raw.replace(/_/g, ' '),
        tone: 'muted',
        percent
      };
    }
    const meta = planKindMeta(kind);
    return { raw, kind, label: meta.label, tone: meta.tone, percent };
  }

  function shapeForecastPlayerRow(raw) {
    if (!raw || typeof raw !== 'object') return null;
    const side = normalizeSide(raw.side);
    const metrics = Array.isArray(raw.metrics) ? raw.metrics : [];
    const label = cleanString(raw.label, 80) || cleanString(raw.name, 80) || cleanString(raw.playerId, 80) || 'Player';
    const tag = topForecastBuyTag(raw.tags, 'playerBuyTag');
    return {
      key: cleanString(raw.playerId, 80) || cleanString(raw.name, 80) || `${side || 'player'}:${raw.slot ?? label}`,
      slot: pickNumber(raw.slot),
      playerId: cleanString(raw.playerId, 80),
      name: cleanString(raw.name, 80),
      label,
      side,
      identified: raw.identified === true,
      identityLabel: raw.identified === true ? 'Identified' : 'Provisional identity',
      money: metricDisplay(metrics, ['nextRoundPostBuyMoney', 'nextRoundPreBuyMoney', 'nextPreBuyMoney', 'postBuyMoney', 'preBuyMoney']),
      preBuy: metricDisplay(metrics, ['nextRoundPreBuyMoney', 'nextPreBuyMoney', 'preBuyMoney']),
      equip: metricDisplay(metrics, ['nextRoundEquipValue', 'equipValue']),
      spend: metricDisplay(metrics, ['nextRoundSpent', 'spent']),
      tag,
      readiness: tag.label,
      tone: tag.tone,
      sourceLabel: cleanString(raw.info?.sourceLabel, 24) || sourceLabel(raw.source),
      confidenceLabel: cleanString(raw.info?.confidenceLabel, 24) || confidenceLabel(raw.confidence),
      unknowns: Array.isArray(raw.unknowns) ? raw.unknowns : [],
      assumptions: normalizeAssumptions(raw.assumptions, 6),
      metrics
    };
  }

  function shapeForecastTeam(forecast, matchSide, currentTeam = null) {
    if (!forecast || typeof forecast !== 'object') return null;
    const side = normalizeSide(forecast.side ?? forecast.resolved?.side);
    const relation = matchSide && side ? (side === matchSide ? 'Own team' : 'Enemy team') : side ? `Team ${side}` : 'Team';
    const branch =
      forecast.expected ||
      (Array.isArray(forecast.branches)
        ? forecast.branches.find(item => item && Array.isArray(item.metrics) && item.metrics.length) || forecast.branches[0]
        : null);
    if (!branch) return null;
    const metrics = Array.isArray(branch.metrics) ? branch.metrics : [];
    const tag = topForecastBuyTag(branch.tags, 'teamBuyTag');
    const players = (Array.isArray(branch.players) ? branch.players : []).map(shapeForecastPlayerRow).filter(Boolean);
    const summary = shapeForecastSummary(forecast) || {};
    const unknownSlots = pickNumber(currentTeam?.unknownSlots) ?? 0;
    const knownPlayers = pickNumber(currentTeam?.knownPlayers) ?? players.length;
    const rosterSize = pickNumber(currentTeam?.rosterSize) ?? Math.max(knownPlayers, players.length + unknownSlots);
    return {
      side,
      relation,
      sideLabel: side ? `Team ${side}` : 'Team',
      fromRound: pickNumber(forecast.fromRound),
      targetRound: pickNumber(forecast.targetRound) ?? pickNumber(branch.targetRound),
      horizon: pickNumber(forecast.horizon) ?? 1,
      readiness: tag.label,
      tone: tag.tone,
      tag,
      money: metricDisplay(metrics, ['nextRoundPostBuyMoney', 'nextRoundPreBuyMoney']),
      preBuy: metricDisplay(metrics, ['nextRoundPreBuyMoney', 'nextPreBuyMoney']),
      equip: metricDisplay(metrics, ['nextRoundEquipValue']),
      spend: metricDisplay(metrics, ['nextRoundSpent']),
      winProbabilityText: summary.winProbabilityText || '',
      basisLabel: summary.basisLabel || cleanString(forecast.basisLabel, 40) || 'Forecast',
      confidenceLabel: summary.confidenceLabel || confidenceLabel(forecast.confidence),
      outcomeModelVersion: summary.outcomeModelVersion || cleanString(forecast.outcomeModelVersion, 80),
      isSpeculative: summary.isSpeculative === true || forecast.isSpeculative === true,
      players,
      unknownSlots,
      knownPlayers,
      rosterSize,
      hasUnknownSlots: unknownSlots > 0,
      notes: normalizeAssumptions(forecast.assumptions, 3),
      assumptions: normalizeAssumptions(forecast.assumptions, 8)
    };
  }

  function shapeForecastScoreboard(shaped, foundation, matchSide, unified = null) {
    const live = foundation?.forecastResult?.forecasts;
    const snapshot = shaped?.economyForecasts;
    const source = Array.isArray(live) && live.length ? 'live' : Array.isArray(snapshot) && snapshot.length ? 'snapshot' : 'none';
    const list = source === 'live' ? live : source === 'snapshot' ? snapshot : [];
    const teamForecasts = list.filter(forecast => {
      const kind = forecast?.subjectKind ?? forecast?.subject?.kind;
      const resolvedKind = forecast?.resolved?.kind;
      return kind === 'team' || kind === 'ownTeam' || kind === 'enemyTeam' || resolvedKind === 'team';
    });
    const bySide = new Map();
    for (const forecast of teamForecasts) {
      const side = normalizeSide(forecast.side ?? forecast.resolved?.side);
      if (!side || bySide.has(side)) continue;
      bySide.set(side, forecast);
    }
    const currentTeams = Array.isArray(unified?.teams) ? unified.teams : [];
    const teams = [];
    for (const [side, forecast] of bySide.entries()) {
      const currentTeam = currentTeams.find(team => team.side === side) || null;
      const team = shapeForecastTeam(forecast, matchSide, currentTeam);
      if (team) teams.push(team);
    }
    teams.sort((a, b) => {
      const rank = team => (matchSide && team.side === matchSide ? 0 : 1);
      return rank(a) - rank(b) || String(a.side).localeCompare(String(b.side));
    });
    return {
      available: teams.length > 0,
      source,
      teams,
      round: pickNumber(teams[0]?.targetRound),
      horizon: pickNumber(teams[0]?.horizon) ?? 1
    };
  }

  function enemyCategoryFromTag(value) {
    const raw = cleanString(value, 32).toLowerCase();
    if (!raw || raw === 'unknown') return '';
    if (raw === 'full' || raw === 'full_buy' || raw === 'fullbuy') return 'full_buy';
    if (raw === 'half' || raw === 'half_buy' || raw === 'halfbuy') return 'half_buy';
    if (raw === 'force' || raw === 'force_buy' || raw === 'forcebuy') return 'force_buy';
    if (raw === 'eco' || raw === 'save') return 'eco';
    if (raw === 'pistol') return 'pistol';
    return '';
  }

  function pickEnemyInfo(...infos) {
    return firstKnownInfo(infos.filter(Boolean), buildInfo('', '', [], ''));
  }

  function deriveEnemyPotentialBuy(shaped) {
    const enemy = shaped?.enemy || null;
    const estimates = Array.isArray(shaped?.enemyEstimates) ? shaped.enemyEstimates : [];
    const estimate = estimates[0] || null;
    const ecoEstimate = (shaped?.economyEstimates || []).find(item => item.subjectKind === 'enemyTeam') || null;
    const legacy = shaped?.enemyEconomy || null;
    const priors = enemy?.priors || estimate?.priors || null;

    let moneyField = null;
    let equipField = null;
    let buyField = null;
    if (enemy && enemy.knownEconomy) {
      if (enemy.money !== null) moneyField = enemy.fields?.money || enemy.info;
      if (enemy.equipmentValue !== null) equipField = enemy.fields?.equipmentValue || enemy.info;
      if (enemy.buyTag) buyField = enemy.fields?.buyTag || enemy.info;
    }
    if (!moneyField && estimate && estimate.money !== null) moneyField = estimate.fields?.money || estimate.info;
    if (!equipField && estimate && estimate.equipmentValue !== null) equipField = estimate.fields?.equipmentValue || estimate.info;
    if (!buyField && estimate && estimate.buyTag) buyField = estimate.fields?.buyTag || estimate.info;

    let money = pickNumber(enemy?.money, estimate?.money);
    let equipment = pickNumber(enemy?.equipmentValue, estimate?.equipmentValue);
    let buyTag = normalizeBuyTag(enemy?.buyTag || estimate?.buyTag || '');
    let priorBuy = normalizeBuyTag(priors?.buyTag || '');
    let priorProb = null;
    let priorProbTag = '';

    if (money === null && priors?.averageMoney !== null && priors?.averageMoney !== undefined) {
      money = pickNumber(priors.averageMoney);
      if (money !== null) moneyField = priors.moneyInfo || priors.info;
    }
    if (equipment === null && priors?.equipmentValue !== null && priors?.equipmentValue !== undefined) {
      equipment = pickNumber(priors.equipmentValue);
      if (equipment !== null) equipField = priors.equipmentInfo || priors.info;
    }
    if (!buyTag && priorBuy) buyField = priors.buyTagInfo || priors.info;
    const probs = Array.isArray(priors?.buyProbabilities) ? priors.buyProbabilities : [];
    const topProb = [...probs]
      .filter(item => pickNumber(item.value) !== null)
      .sort((a, b) => (pickNumber(b.value) || 0) - (pickNumber(a.value) || 0))[0];
    if (topProb) {
      priorProb = pickNumber(topProb.value);
      priorProbTag = normalizeBuyTag(topProb.key);
    }
    if (!buyTag && !priorBuy && priorProbTag && priorProb !== null && priorProb >= 0.35) priorBuy = priorProbTag;

    // Fall back to generic enemy-team estimate metrics/tags when the legacy enemy priors are absent.
    if (ecoEstimate) {
      if (money === null) {
        const metric = firstMetric(ecoEstimate, ['preBuyMoney', 'postBuyMoney', 'equipValue']);
        if (metric) {
          money = pickNumber(metric.point);
          moneyField = metric.info || ecoEstimate.info;
        }
      }
      const buyTagEntry = (ecoEstimate.tags || []).find(item => item.key === 'teamBuyTag');
      if (!buyTag && !priorBuy && buyTagEntry) {
        const top = buyTagEntry.distribution?.[0];
        if (top) {
          priorBuy = normalizeBuyTag(top.tag);
          priorProb = pickNumber(top.value ?? top.percent / 100);
          buyField = buyTagEntry.info || ecoEstimate.info;
        }
      }
    }
    if (legacy) {
      if (money === null) {
        const metric = (legacy.metrics || []).find(item => item.key === 'teamPreBuyMoney' || item.key === 'teamPostBuyMoney');
        if (metric) {
          money = pickNumber(metric.point);
          moneyField = metric.info || legacy.info;
        }
      }
      if (!buyTag && !priorBuy && legacy.buyTag?.point) priorBuy = normalizeBuyTag(legacy.buyTag.point);
    }

    let category = enemyCategoryFromTag(buyTag) || enemyCategoryFromTag(priorBuy);
    let derivedFrom = buyTag ? 'direct' : priorBuy ? 'prior' : '';
    if (!category) {
      if (money !== null) {
        if (money >= 4000) category = 'full_buy';
        else if (money >= 2500) category = 'half_buy';
        else category = 'eco';
        derivedFrom = 'money';
      } else if (equipment !== null && equipment >= 5000) {
        category = 'half_buy';
        derivedFrom = 'equipment';
      } else {
        category = 'unknown';
      }
    }
    if (category === 'eco' && buyTag === 'eco') derivedFrom = 'direct';

    const meta = ENEMY_CATEGORIES[category] || ENEMY_CATEGORIES.unknown;
    const info =
      category === 'unknown'
        ? buildInfo('', '', [], '')
        : pickEnemyInfo(buyField, moneyField, equipField, priors?.info, estimate?.info, enemy?.info);
    const basisLabel =
      info.source === 'manual'
        ? 'Manual estimate'
        : info.source === 'gsi'
          ? 'GSI observed'
          : info.source === 'vision'
            ? 'OCR / vision'
            : info.source === 'rules'
              ? 'Rules'
              : info.source === 'inferred'
                ? priors
                  ? 'Prior estimate'
                  : 'Estimated'
                : 'Unknown';
    const confidence = confidenceLabel(info.confidence);
    const caveatList = [];
    if (category === 'unknown') {
      caveatList.push('Live GSI only sees your own player — add an enemy estimate in Config or enable OCR/observer data.');
    } else if (derivedFrom === 'prior') {
      caveatList.push(
        `Based on a prior${priorProb !== null ? ` (${Math.round(priorProb * 100)}% ${priorProbTag.replace(/_/g, ' ')})` : ''}, not observed enemy cash.`
      );
    } else if (derivedFrom === 'money') {
      caveatList.push('Estimated from enemy cash; weapons/utility may differ.');
    } else if (derivedFrom === 'equipment') {
      caveatList.push('Estimated from enemy equipment value; cash is unknown.');
    }
    if (info.source === 'manual') caveatList.push('Manual estimate — editable in Config.');
    return {
      category,
      label: meta.label,
      detail: meta.detail,
      tone: meta.tone,
      known: category !== 'unknown',
      money,
      moneyText: money === null ? '' : moneyText(money),
      equipment,
      equipmentText: equipment === null ? '' : moneyText(equipment),
      buyTag: buyTag || priorBuy,
      basisLabel,
      confidenceLabel: confidence,
      sourceLabel: sourceLabel(info.source),
      info,
      caveats: caveatList,
      derivedFrom,
      priors
    };
  }

  function coverageNoteFromPlan(plan) {
    const cov = plan?.coverage;
    if (!cov || !cov.partial) return '';
    const slots = cov.unknownSlots === 1 ? 'slot' : 'slots';
    return `${cov.knownPlayers}/${cov.teamSize} players known (${cov.unknownSlots} unknown ${slots}) — unknown teammates are not modeled.`;
  }

  function coverageNoteFromSnapshot(shaped) {
    if (!shaped) return '';
    const friendly = shaped.friendly || null;
    const local = shaped.local || null;
    const teammates = Array.isArray(shaped.players?.teammates) ? shaped.players.teammates : [];
    const members = Array.isArray(friendly?.members) ? friendly.members : [];
    const knownIds = new Set();
    if (local?.steamid) knownIds.add(local.steamid);
    for (const item of [...teammates, ...members]) {
      if (item?.steamid) knownIds.add(item.steamid);
      else if (item?.label || item?.name) knownIds.add(item.steamid || item.label || item.name);
    }
    const knownPlayers = Math.min(5, Math.max(1, knownIds.size || (local ? 1 : 0)));
    if (knownPlayers >= 5) return '';
    const unknown = 5 - knownPlayers;
    return `Only ${knownPlayers}/5 teammates known from live GSI (${unknown} unknown ${unknown === 1 ? 'slot' : 'slots'}) — add manual estimates in Config for a full team plan.`;
  }

  function deriveOwnDecision(shaped, plan, planState) {
    const selected = plan?.selectedPlan || null;
    if (selected) {
      const meta = planKindMeta(selected.kind);
      const reasons = [];
      if (meta.reason) reasons.push(meta.reason);
      const fullAlt = (plan.plans || []).find(item => item.kind === 'full_buy' && item.planId !== selected.planId);
      if (selected.kind !== 'full_buy' && fullAlt) {
        if (!fullAlt.feasibility.feasible) reasons.push('Full buy is not affordable for the whole team.');
        else if (selected.kind === 'eco' || selected.kind === 'half_buy')
          reasons.push('Full buy is affordable but leaves less next-round flexibility.');
      }
      const cashAfterKnown = selected.players.map(player => player.cashAfter);
      const allCashKnown = cashAfterKnown.length > 0 && cashAfterKnown.every(value => value !== null && value !== undefined);
      const cashLeft = allCashKnown ? cashAfterKnown.reduce((sum, value) => sum + value, 0) : null;
      const caveats = [];
      const coverageNote = coverageNoteFromPlan(plan);
      if (coverageNote) caveats.push(coverageNote);
      if ((plan.caveats || []).some(text => /loss bonus.*unknown/i.test(text))) {
        caveats.push('Loss bonus if we lose is unknown — losing projections may be incomplete.');
      }
      const otherCaveats = (plan.caveats || []).filter(
        text =>
          !/loss bonus.*unknown/i.test(text) &&
          !/partial team coverage/i.test(text) &&
          !/roster slots have no player observation/i.test(text)
      );
      if (otherCaveats.length) caveats.push(otherCaveats[0]);
      const donations = selected.donations || [];
      const secondDrop = plan.secondDropMarginal;
      const secondDonation =
        secondDrop?.secondDropFeasible &&
        secondDrop.secondDonation &&
        !(selected.kind === 'two_drop' && donations.some(d => d.to === secondDrop.secondDonation.to))
          ? secondDrop.secondDonation
          : null;
      return {
        source: 'planner',
        sourceLabel: 'Buy planner',
        available: true,
        loading: planState.loading === true,
        featureMissing: planState.featureMissing === true,
        error: planState.error || '',
        updatedAt: planState.updatedAt || null,
        kind: meta.key,
        label: meta.label,
        advice: meta.advice,
        tone: meta.tone,
        spend: selected.totalSpend,
        spendText: moneyText(selected.totalSpend),
        cashLeft,
        cashLeftText: cashLeft === null ? '' : moneyText(cashLeft),
        feasibility: selected.feasibility,
        confidence: plan.recommendationConfidence,
        confidenceLabel: planConfidenceLabel(plan.recommendationConfidence),
        confidenceTone:
          plan.recommendationConfidence === 'confirmed' ? 'high' : plan.recommendationConfidence === 'inferred' ? 'medium' : 'unknown',
        coverage: plan.coverage,
        coverageNote,
        reasons,
        caveats,
        donations,
        secondDonation,
        secondDropNote: secondDonation
          ? `Optional second drop: ${secondDonation.from} → ${secondDonation.to} (${secondDonation.item}, ${secondDonation.costText})`
          : '',
        alternatives: plan.plans,
        planVersion: plan.version,
        rulesetVersion: plan.rulesetVersion,
        selectedPlan: selected,
        plan
      };
    }

    // Fallback: sidecar suggestion / local buy tag / snapshot projection.
    const suggestions = Array.isArray(shaped?.suggestions) ? shaped.suggestions : [];
    const buySuggestion =
      suggestions.find(item => item && normalizePlanKind(item.recommendation)) ||
      suggestions.find(item => item && item.id === 'team-buy') ||
      null;
    const fallbackReason = planState.featureMissing
      ? 'Buy planner is unavailable in this sidecar build — showing the basic live suggestion.'
      : planState.error
        ? `Buy planner unavailable (${planState.error}) — showing the basic live suggestion.`
        : '';
    if (buySuggestion) {
      const rawKind = normalizePlanKind(buySuggestion.recommendation);
      const meta = planKindMeta(rawKind);
      const info = buySuggestion.recommendationInfo || buySuggestion.info || buildInfo('inferred', 'low', buySuggestion.assumptions);
      const coverageNote = coverageNoteFromSnapshot(shaped);
      return {
        source: 'suggestion',
        sourceLabel: 'Live suggestion',
        available: true,
        loading: false,
        featureMissing: planState.featureMissing === true,
        error: planState.error || '',
        updatedAt: null,
        kind: meta.key,
        label: meta.label || cleanString(buySuggestion.recommendation, 40) || 'Suggestion',
        advice: meta.advice || cleanString(buySuggestion.text, 240),
        tone: meta.tone,
        spend: null,
        spendText: '',
        cashLeft: null,
        cashLeftText: '',
        feasibility: { status: 'feasible', feasible: true, shortfall: 0, reasons: [] },
        confidence:
          info.confidence === 'high' ? 'confirmed' : info.confidence === 'medium' || info.confidence === 'low' ? 'inferred' : 'unknown',
        confidenceLabel: info.confidenceLabel || confidenceLabel(info.confidence),
        confidenceTone: info.confidence === 'high' ? 'high' : info.confidence === 'unknown' ? 'unknown' : 'medium',
        coverage: null,
        coverageNote,
        reasons: buySuggestion.text ? [buySuggestion.text] : meta.reason ? [meta.reason] : [],
        caveats: [fallbackReason, ...(buySuggestion.assumptions || []).slice(0, 1), ...(coverageNote ? [coverageNote] : [])].filter(
          Boolean
        ),
        donations: [],
        secondDonation: null,
        secondDropNote: '',
        alternatives: [],
        planVersion: '',
        rulesetVersion: shaped?.rulesetVersion || '',
        selectedPlan: null,
        plan: null
      };
    }

    const localTag = normalizePlanKind(shaped?.local?.buyTag || shaped?.local?.loadout?.affordability?.tag || '');
    if (shaped && localTag) {
      const meta = planKindMeta(localTag);
      const coverageNote = coverageNoteFromSnapshot(shaped);
      const info = shaped.local?.fields?.buyTag || shaped.local?.info || buildInfo('inferred', 'low', []);
      return {
        source: 'local',
        sourceLabel: 'Local state',
        available: true,
        loading: false,
        featureMissing: planState.featureMissing === true,
        error: planState.error || '',
        updatedAt: null,
        kind: meta.key,
        label: meta.label,
        advice: meta.advice,
        tone: meta.tone,
        spend: null,
        spendText: '',
        cashLeft: null,
        cashLeftText: '',
        feasibility: { status: 'feasible', feasible: true, shortfall: 0, reasons: [] },
        confidence: 'inferred',
        confidenceLabel: info.confidenceLabel || confidenceLabel(info.confidence),
        confidenceTone: 'medium',
        coverage: null,
        coverageNote,
        reasons: [meta.reason],
        caveats: [fallbackReason, coverageNote].filter(Boolean),
        donations: [],
        secondDonation: null,
        secondDropNote: '',
        alternatives: [],
        planVersion: '',
        rulesetVersion: shaped?.rulesetVersion || '',
        selectedPlan: null,
        plan: null
      };
    }

    return {
      source: 'none',
      sourceLabel: '',
      available: false,
      loading: planState.loading === true,
      featureMissing: planState.featureMissing === true,
      error: planState.error || '',
      updatedAt: null,
      kind: '',
      label: shaped ? 'No recommendation yet' : 'Waiting for live state',
      advice: shaped
        ? 'Waiting for a team/local purchase suggestion from the sidecar.'
        : 'Start CS2 with GSI installed and join a match to get live buy advice.',
      tone: 'muted',
      spend: null,
      spendText: '',
      cashLeft: null,
      cashLeftText: '',
      feasibility: { status: 'infeasible', feasible: false, shortfall: 0, reasons: [] },
      confidence: 'unknown',
      confidenceLabel: 'Unknown inputs',
      confidenceTone: 'unknown',
      coverage: null,
      coverageNote: '',
      reasons: [],
      caveats: [fallbackReason].filter(Boolean),
      donations: [],
      secondDonation: null,
      secondDropNote: '',
      alternatives: [],
      planVersion: '',
      rulesetVersion: shaped?.rulesetVersion || '',
      selectedPlan: null,
      plan: null
    };
  }

  function scenarioCard({ key, label, tone, projection, coverage }) {
    const teamSize = coverage?.teamSize ?? 5;
    const ready = projection ? projection.fullBuyReadyPlayers : null;
    const cash = projection ? projection.totalNextCash : null;
    const readiness = projection ? projection.totalReadiness : null;
    const retained = projection ? projection.totalRetainedEquipmentValue : null;
    const parts = [];
    if (cash !== null) parts.push(`cash ${moneyText(cash)}`);
    else if (projection) parts.push('cash unknown');
    if (readiness !== null) parts.push(`readiness ${moneyText(readiness)}`);
    else if (projection) parts.push('readiness unknown');
    if (ready !== null && projection) parts.push(`${ready}/${teamSize} full-buy ready`);
    if (retained !== null && retained > 0) parts.push(`kept gear ${moneyText(retained)}`);
    return {
      key,
      label,
      tone,
      available: !!projection,
      cash,
      cashText: cash === null ? 'Unknown' : moneyText(cash),
      readiness,
      readinessText: readiness === null ? 'Unknown' : moneyText(readiness),
      fullBuyReadyPlayers: ready,
      fullBuyReadyText: ready === null ? '' : `${ready}/${teamSize} full-buy ready`,
      retainedValue: retained,
      retainedText: retained === null ? '' : moneyText(retained),
      detail: parts.join(' · '),
      assumptions: projection?.assumptions || []
    };
  }

  function deriveProjections(shaped, plan) {
    const selected = plan?.selectedPlan || null;
    if (selected) {
      const byScenario = Object.fromEntries((selected.projections || []).map(item => [item.scenario, item]));
      const win = byScenario.win || null;
      const expected = byScenario.expected_loss || null;
      const conservative = byScenario.conservative_loss || null;
      const halfReset =
        plan.nextRoundIsHalfStart === true ||
        win?.nextRoundIsHalfStart === true ||
        expected?.nextRoundIsHalfStart === true ||
        conservative?.nextRoundIsHalfStart === true;
      return {
        source: 'planner',
        nextRound: plan.nextRound ?? win?.nextRound ?? null,
        nextRoundIsHalfStart: halfReset,
        halfResetNote: halfReset ? 'Next round resets (half / overtime start) — saving now has no carry-over value.' : '',
        scenarioCards: [
          scenarioCard({ key: 'win', label: 'If we win', tone: 'good', projection: win, coverage: plan.coverage }),
          scenarioCard({ key: 'expected_loss', label: 'If we lose', tone: 'warn', projection: expected, coverage: plan.coverage }),
          scenarioCard({
            key: 'conservative_loss',
            label: 'If we lose (no kills)',
            tone: 'muted',
            projection: conservative,
            coverage: plan.coverage
          })
        ],
        fallbackNote: '',
        selectedPlan: selected
      };
    }
    const next = shaped?.projection?.nextRound || null;
    const localProj = shaped?.projection?.local || null;
    const coverage = { teamSize: 5, knownPlayers: 1, partial: true };
    const cards = [];
    if (next?.ifWin) {
      const winProjection = {
        totalNextCash: pickNumber(next.ifWin.totalMoney),
        totalReadiness: null,
        fullBuyReadyPlayers: null,
        totalRetainedEquipmentValue: null,
        assumptions: next.ifWin.assumptions || []
      };
      cards.push(scenarioCard({ key: 'win', label: 'If we win', tone: 'good', projection: winProjection, coverage }));
    }
    if (next?.ifLoss) {
      const lossProjection = {
        totalNextCash: pickNumber(next.ifLoss.totalMoney),
        totalReadiness: null,
        fullBuyReadyPlayers: null,
        totalRetainedEquipmentValue: null,
        assumptions: next.ifLoss.assumptions || []
      };
      cards.push(scenarioCard({ key: 'expected_loss', label: 'If we lose', tone: 'warn', projection: lossProjection, coverage }));
    }
    if (localProj && cards.length === 0) {
      const localMoney = pickNumber(localProj.purchasingPower);
      if (localMoney !== null) {
        cards.push({
          key: 'local',
          label: 'Local buying power',
          tone: 'calm',
          available: true,
          cash: localMoney,
          cashText: moneyText(localMoney),
          readiness: localMoney,
          readinessText: moneyText(localMoney),
          fullBuyReadyPlayers: null,
          fullBuyReadyText: '',
          retainedValue: pickNumber(localProj.savedEquipmentValue),
          retainedText: localProj.savedEquipmentValue !== null ? moneyText(localProj.savedEquipmentValue) : '',
          detail: `cash + saved gear · ${localProj.buyGuidance || 'rules-based estimate'}`,
          assumptions: localProj.assumptions || []
        });
      }
    }
    const halfReset = next?.isHalfStart === true;
    return {
      source: cards.length ? 'snapshot' : 'none',
      nextRound: pickNumber(next?.roundNumber ?? next?.round),
      nextRoundIsHalfStart: halfReset,
      halfResetNote: halfReset ? 'Next round resets (half / overtime start) — saving now has no carry-over value.' : '',
      scenarioCards: cards,
      fallbackNote: plan?.selectedPlan
        ? ''
        : 'Basic rules-based projection from the current snapshot; full team projections need the buy planner.',
      selectedPlan: null
    };
  }

  function statusPill(key, tone, label, detail) {
    return { key, tone, label, detail };
  }

  function buildStatusPills({ status, captureStatus, shaped, now = Date.now() }) {
    const pills = [];
    const phase = status?.phase || '';
    if (!status) {
      pills.push(statusPill('engine', 'off', 'Sidecar', 'Connecting to the economy sidecar'));
    } else if (status.engineMissing) {
      pills.push(statusPill('engine', 'bad', 'Engine missing', status.error || 'Gegenschlag engine binary not found'));
    } else if (phase === 'error') {
      pills.push(statusPill('engine', 'bad', 'Sidecar error', status.error || 'The sidecar failed to start'));
    } else if (phase === 'starting' || phase === 'restarting') {
      pills.push(statusPill('engine', 'warn', 'Sidecar starting', phase === 'restarting' ? 'Sidecar restarting' : 'Starting the sidecar'));
    } else if (phase === 'running' || status.running === true) {
      pills.push(statusPill('engine', 'ok', 'Sidecar live', 'Economy sidecar is running'));
    } else {
      pills.push(statusPill('engine', 'off', 'Sidecar offline', 'Economy sidecar is stopped'));
    }

    const gsi = status?.gsi || {};
    if (gsi.connected === true) {
      pills.push(statusPill('gsi', 'ok', 'GSI live', `GSI listener on port ${gsi.port ?? '—'}`));
    } else if (phase && phase !== 'running') {
      pills.push(statusPill('gsi', 'off', 'GSI off', 'GSI listener is offline'));
    } else if (gsi.running === false) {
      pills.push(statusPill('gsi', 'bad', 'GSI off', 'GSI listener is not running'));
    } else if (gsi.cfgInstalled === false) {
      pills.push(statusPill('gsi', 'warn', 'GSI config', 'Install the GSI config from Config, then restart CS2'));
    } else {
      pills.push(statusPill('gsi', 'warn', 'GSI waiting', 'Waiting for CS2 GSI payloads'));
    }

    const capRaw = captureStatus || status?.capture || null;
    const autoRaw = capRaw && typeof capRaw.auto === 'object' && capRaw.auto ? capRaw.auto : null;
    const autoEnabled = autoRaw?.enabled === true || capRaw?.autoStart === true;
    const autoState = cleanString(autoRaw?.state || 'off', 32).toLowerCase();
    if (status && status.captureSupported === false) {
      pills.push(statusPill('obs', 'off', 'OBS n/a', 'OBS capture is not supported by this sidecar build'));
    } else if (!capRaw) {
      pills.push(statusPill('obs', 'off', 'OBS off', 'OBS display capture is not running'));
    } else {
      const stateName = cleanString(capRaw.state, 32).toLowerCase();
      const running = capRaw.running === true || capRaw.connected === true || stateName === 'running' || stateName === 'capturing';
      if (running)
        pills.push(
          statusPill('obs', 'ok', 'OBS live', `Capturing display frames${capRaw.framesCaptured ? ` (${capRaw.framesCaptured})` : ''}`)
        );
      else if (stateName === 'error' || stateName === 'blocked' || (autoEnabled && autoState === 'error'))
        pills.push(statusPill('obs', 'bad', 'OBS error', capRaw.lastError || autoRaw?.lastError || 'OBS capture needs attention'));
      else if (autoEnabled && ['starting'].includes(autoState))
        pills.push(statusPill('obs', 'warn', 'OBS starting', 'Automatic capture is starting OBS'));
      else if (autoEnabled && ['grace', 'stopping'].includes(autoState))
        pills.push(statusPill('obs', 'warn', 'OBS stopping', 'Automatic capture is stopping after match end'));
      else if (stateName === 'starting' || stateName === 'stopping')
        pills.push(statusPill('obs', 'warn', stateName === 'starting' ? 'OBS starting' : 'OBS stopping', 'OBS capture is changing state'));
      else if (autoEnabled && autoState === 'armed')
        pills.push(statusPill('obs', 'ok', 'OBS armed', 'Auto capture is armed; starts on supported match warmup/live'));
      else if (autoEnabled && autoState === 'suppressed')
        pills.push(statusPill('obs', 'warn', 'OBS paused', 'Auto capture is paused until the next supported match'));
      else if (autoEnabled && autoState === 'capturing') pills.push(statusPill('obs', 'ok', 'OBS live', 'Automatic capture is active'));
      else if (stateName === 'needs_screen_selection' || stateName === 'waiting_for_source')
        pills.push(statusPill('obs', 'warn', 'OBS check', 'Select the capture screen in OBS'));
      else pills.push(statusPill('obs', 'off', 'OBS off', 'OBS display capture is off'));
    }
    if (status && status.captureSupported !== false && capRaw) {
      if (!autoEnabled) {
        pills.push(statusPill('obsAuto', 'off', 'Auto OBS off', 'Automatic OBS capture is disabled'));
      } else if (autoState === 'armed') {
        pills.push(statusPill('obsAuto', 'ok', 'Auto OBS armed', 'Waiting for a supported GSI match warmup/live'));
      } else if (autoState === 'starting') {
        pills.push(statusPill('obsAuto', 'warn', 'Auto OBS starting', 'Starting OBS for a supported match'));
      } else if (autoState === 'capturing') {
        const map = autoRaw?.matchInfo?.map || '';
        pills.push(statusPill('obsAuto', 'ok', 'Auto OBS live', `Auto capture active${map ? ` on ${map}` : ''}`));
      } else if (autoState === 'grace') {
        pills.push(statusPill('obsAuto', 'warn', 'Auto OBS grace', 'Post-gameover grace before stopping'));
      } else if (autoState === 'stopping') {
        pills.push(statusPill('obsAuto', 'warn', 'Auto OBS stopping', 'Stopping automatic capture'));
      } else if (autoState === 'manual_capturing') {
        pills.push(statusPill('obsAuto', 'ok', 'Auto OBS manual', 'Manual capture is running; auto will not stop it'));
      } else if (autoState === 'suppressed') {
        pills.push(statusPill('obsAuto', 'warn', 'Auto OBS paused', 'Manual stop suppressed auto-start until the next match'));
      } else if (autoState === 'error') {
        pills.push(statusPill('obsAuto', 'bad', 'Auto OBS error', autoRaw?.lastError || 'Automatic OBS capture failed'));
      } else {
        pills.push(statusPill('obsAuto', 'off', 'Auto OBS', 'Automatic OBS capture status unknown'));
      }
    }

    const lastPayloadAtMs = shaped?.gsi?.lastPayloadAtMs ?? status?.gsi?.lastPayloadAtMs ?? null;
    const ageMs = lastPayloadAtMs !== null && lastPayloadAtMs !== undefined ? Math.max(0, now - lastPayloadAtMs) : null;
    if (phase && phase !== 'running' && status?.running !== true) {
      pills.push(statusPill('tracking', 'off', 'Tracking paused', 'Live tracking is paused while the sidecar is offline'));
    } else if (!shaped) {
      pills.push(
        statusPill(
          'tracking',
          'warn',
          'No session yet',
          gsi.cfgInstalled === false ? 'GSI config is not installed yet' : 'Waiting for the first GSI payload'
        )
      );
    } else if (ageMs !== null && ageMs > 30000) {
      pills.push(statusPill('tracking', 'warn', 'Tracking stale', `Last payload ${formatAge(lastPayloadAtMs, now)}`));
    } else {
      pills.push(statusPill('tracking', 'ok', 'Tracking live', 'Live snapshot tracking is active'));
    }
    return pills;
  }

  function buildMatchSummary(shaped) {
    if (!shaped) return null;
    const match = shaped.match || {};
    const score = match.score || {};
    const lastPayloadAtMs = shaped.gsi?.lastPayloadAtMs ?? null;
    return {
      map: match.map || '',
      mapLabel: match.map ? mapLabel(match.map) : '',
      mode: match.mode || '',
      phase: match.phase || '',
      round: pickNumber(match.round),
      side: match.side || '',
      score: { t: pickNumber(score.t), ct: pickNumber(score.ct) },
      scoreText: `${score.t ?? '?'} : ${score.ct ?? '?'}`,
      lossStreak: match.sideLossStreak ?? match.lossStreak?.sideValue ?? null,
      sessionId: shaped.sessionId || '',
      live: shaped.gsi?.connected === true || shaped.gsi?.connected === undefined ? !!shaped : false,
      lastPayloadAtMs,
      ageText: lastPayloadAtMs !== null ? formatAge(lastPayloadAtMs) : ''
    };
  }

  function deriveViewState({ status, shaped, planState }) {
    if (!status) {
      return {
        state: 'loading',
        title: 'Connecting to the Economy sidecar…',
        detail: 'The companion will populate automatically once the local sidecar responds.'
      };
    }
    if (status.engineMissing) {
      return {
        state: 'error',
        title: 'Gegenschlag engine binary not found',
        detail: status.error || 'Build/stage gegenschlag-engine or set the engine path in Settings.'
      };
    }
    if (status.phase === 'error') {
      return {
        state: 'error',
        title: 'Economy sidecar error',
        detail: status.error || 'The sidecar failed to start.'
      };
    }
    if (status.phase === 'starting' || status.phase === 'restarting') {
      return {
        state: 'loading',
        title: status.phase === 'restarting' ? 'Sidecar restarting…' : 'Starting the Economy sidecar…',
        detail: 'Live decisions appear automatically when the sidecar is ready.'
      };
    }
    if (status.phase !== 'running' && status.running !== true) {
      return {
        state: 'offline',
        title: 'Economy sidecar is offline',
        detail: 'Start the live economy sidecar to see buy advice and projections.'
      };
    }
    if (!shaped) {
      const gsi = status.gsi || {};
      if (gsi.cfgInstalled === false) {
        return {
          state: 'waiting',
          title: 'GSI config is not installed yet',
          detail: 'Open Config below, install the GSI config, then restart CS2 to receive live state.'
        };
      }
      return {
        state: 'waiting',
        title: 'Waiting for CS2 live state',
        detail: 'Join a match with CS2 GSI enabled — decisions and projections will update automatically.'
      };
    }
    if (planState.featureMissing) {
      return {
        state: 'ready',
        title: '',
        detail: 'Buy planner feature is not available in this sidecar build; showing basic live suggestions.'
      };
    }
    if (planState.error) {
      return {
        state: 'ready',
        title: '',
        detail: planState.error
      };
    }
    return { state: 'ready', title: '', detail: '' };
  }

  function deriveContext(shaped, plan, own, enemy, planState) {
    const overrides = shaped?.overrides || {};
    const manualActive = Array.isArray(overrides.active) && overrides.active.length > 0;
    const conflicts = Array.isArray(shaped?.conflicts) ? shaped.conflicts : [];
    const warnings = normalizeWarningList(shaped?.warnings);
    const unknowns = normalizeUnknowns(shaped?.unknowns);
    const notes = [];
    // Decision cards already show their own caveats/coverage notes; keep this strip for extra context
    // that is not visible elsewhere, avoiding repetitive disclaimer spam.
    if (manualActive) notes.push(`Manual override active: ${overrides.active.join(', ')}.`);
    if (conflicts.length) notes.push(`${conflicts.length} manual/GSI conflict${conflicts.length === 1 ? '' : 's'} surfaced.`);
    if (planState.loading && !plan) notes.push('Updating plan from live state…');
    if (own.featureMissing && own.source !== 'planner') {
      const existing = own.caveats.some(text => /Buy planner is unavailable/.test(text));
      if (!existing) notes.push('Buy planner is unavailable in this sidecar build — showing the basic live suggestion.');
    }
    const deduped = [];
    for (const text of notes.filter(Boolean)) {
      const clean = cleanString(text, 300);
      if (clean && !deduped.includes(clean)) deduped.push(clean);
    }
    return {
      notes: deduped.slice(0, 4),
      autoUpdatedAt: planState.updatedAt || null,
      manualActive,
      overrideTargets: Array.isArray(overrides.active) ? overrides.active.slice(0, 6) : [],
      conflicts,
      warnings,
      unknowns,
      plannerBasisNote: plan && plan.selectedPlan ? 'Deterministic baseline (not win odds) — Stage 3/4 calibration pending.' : ''
    };
  }

  function buildCompanionView(input = {}) {
    const shaped = input.shaped || null;
    const plan = input.plan ? shapePlan(input.plan) : null;
    const planState = {
      loading: input.planState?.loading === true,
      error: cleanString(input.planState?.error, 300),
      featureMissing: input.planState?.featureMissing === true,
      updatedAt: pickNumber(input.planState?.updatedAt)
    };
    const status = input.status || null;
    const now = pickNumber(input.now) ?? Date.now();
    const captureStatus = input.captureStatus || status?.capture || null;
    const enemy = deriveEnemyPotentialBuy(shaped);
    const own = deriveOwnDecision(shaped, plan, planState);
    const projections = deriveProjections(shaped, plan);
    const estimates = shapeEstimatesCollection(shaped, input.foundation);
    const forecast = shapeForecastCollection(shaped, input.foundation);
    const unified = shapeUnifiedScoreboard(shaped);
    const forecastScoreboard = shapeForecastScoreboard(shaped, input.foundation, normalizeSide(shaped?.match?.side), unified);
    const context = deriveContext(shaped, plan, own, enemy, planState);
    const state = deriveViewState({ status, shaped, planState });
    return {
      shaped,
      plan,
      planState,
      status,
      match: buildMatchSummary(shaped),
      statusPills: buildStatusPills({ status, captureStatus, shaped, now }),
      enemy,
      own,
      projections,
      estimates,
      forecast,
      unified,
      forecastScoreboard,
      context,
      state,
      updatedAt: now
    };
  }

  function liveSignature(shaped, extras = null) {
    if (!shaped) return `no-snapshot|${extras ? JSON.stringify(extras) : ''}`;
    const local = shaped.local || {};
    const match = shaped.match || {};
    const friendly = shaped.friendly || {};
    const enemy = shaped.enemy || {};
    const memberKey = member =>
      [
        cleanString(member?.steamid || member?.label || member?.name, 64),
        pickNumber(member?.money),
        pickNumber(member?.equipmentValue),
        cleanString(member?.buyTag, 24),
        cleanString(member?.alive, 8),
        normalizeWeaponList(member?.weapons).join(',')
      ].join(':');
    const payload = {
      sessionId: shaped.sessionId || '',
      round: pickNumber(match.round),
      side: match.side || '',
      phase: match.phase || '',
      scoreT: pickNumber(match.score?.t),
      scoreCt: pickNumber(match.score?.ct),
      local: [
        pickNumber(local.money),
        pickNumber(local.equipmentValue),
        cleanString(local.buyTag, 24),
        local.alive === true ? 1 : local.alive === false ? 0 : '',
        normalizeWeaponList(local.weapons).join(',')
      ].join(':'),
      friendly: (friendly.members || []).map(memberKey).join('|'),
      enemyKnown: enemy.knownEconomy === true ? 1 : 0,
      enemyMoney: pickNumber(enemy.money),
      enemyEquip: pickNumber(enemy.equipmentValue),
      enemyBuyTag: cleanString(enemy.buyTag, 24),
      enemyMembers: (enemy.members || []).map(memberKey).join('|'),
      overrides: Array.isArray(shaped.overrides?.active) ? shaped.overrides.active.join(',') : '',
      overridesCount: pickNumber(shaped.overrides?.count) ?? 0,
      unified: (Array.isArray(shaped.economyUnified) ? shaped.economyUnified : [])
        .map(team => {
          const moneyMetric = firstMetric(team.team || {}, ['postBuyMoney', 'preBuyMoney']);
          return [
            team.side || '',
            team.team?.posture?.dominant || '',
            pickNumber(moneyMetric?.point),
            pickNumber(moneyMetric?.low),
            pickNumber(moneyMetric?.high),
            team.players?.length || 0,
            team.unknownSlots ?? 0
          ].join(':');
        })
        .join('|'),
      extras: extras || null
    };
    return JSON.stringify(payload);
  }

  function createRefreshScheduler({
    delayMs = 300,
    minIntervalMs = 600,
    now = () => Date.now(),
    setTimer = setTimeout,
    clearTimer = clearTimeout
  } = {}) {
    let timer = null;
    let pendingKey = '';
    let pendingRun = null;
    let lastKey = '';
    let lastRunAt = 0;
    let running = false;

    function clearTimerHandle() {
      if (timer !== null) {
        clearTimer(timer);
        timer = null;
      }
    }

    function arm(wait) {
      clearTimerHandle();
      timer = setTimer(
        () => {
          timer = null;
          fire();
        },
        Math.max(0, wait)
      );
    }

    function fire() {
      if (running) return;
      const runKey = pendingKey;
      const run = pendingRun;
      if (!runKey || typeof run !== 'function') return;
      pendingKey = '';
      pendingRun = null;
      running = true;
      let result;
      try {
        result = run(runKey);
      } catch (error) {
        result = Promise.reject(error);
      }
      Promise.resolve(result)
        .catch(() => {})
        .finally(() => {
          running = false;
          lastKey = runKey;
          lastRunAt = now();
          if (pendingKey && pendingRun) {
            if (pendingKey === lastKey) {
              pendingKey = '';
              pendingRun = null;
            } else {
              const elapsed = now() - lastRunAt;
              const wait = Math.max(delayMs, minIntervalMs > 0 ? minIntervalMs - elapsed : 0, 0);
              arm(wait);
            }
          }
        });
    }

    function schedule(key, run) {
      if (!key || typeof run !== 'function') return false;
      if (!running && !pendingKey && key === lastKey) return false;
      if (running && pendingKey === key) return false;
      pendingKey = key;
      pendingRun = run;
      if (running) return true;
      const elapsed = now() - lastRunAt;
      const wait = Math.max(delayMs, minIntervalMs > 0 ? minIntervalMs - elapsed : 0, 0);
      arm(wait);
      return true;
    }

    function cancel() {
      clearTimerHandle();
      pendingKey = '';
      pendingRun = null;
    }

    function reset() {
      cancel();
      lastKey = '';
      lastRunAt = 0;
    }

    function state() {
      return {
        pending: timer !== null,
        pendingKey,
        lastKey,
        lastRunAt,
        running
      };
    }

    return { schedule, cancel, reset, state };
  }

  return {
    PLAN_KINDS,
    ENEMY_CATEGORIES,
    shapePlan,
    buildCompanionView,
    shapeUnifiedScoreboard,
    shapeUnifiedTeam,
    shapeUnifiedPlayerRow,
    shapeForecastScoreboard,
    shapeForecastTeam,
    shapeForecastPlayerRow,
    topForecastBuyTag,
    deriveEnemyPotentialBuy,
    liveSignature,
    createRefreshScheduler,
    normalizePlanKind,
    planKindMeta,
    moneyText
  };
})();

if (typeof globalThis !== 'undefined') globalThis.EconomyShapeCompanion = EconomyShapeCompanion;
if (typeof module !== 'undefined' && module.exports) module.exports = EconomyShapeCompanion;
