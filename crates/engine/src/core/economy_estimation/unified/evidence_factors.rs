//! Deterministic economy-relevant factors derived from compiled kill claims.
//!
//! This is the next bounded slice after the causal claim compiler: it turns
//! `EvidenceView` kill claims into explicit, auditable per-claim and per-round
//! facts that the unified estimator can consume without mutating the
//! deterministic ledger:
//!
//! * victim death → personal-save impossibility only when the victim identity
//!   is resolved; team weapon recovery remains uncertain (a death never proves
//!   the team lost the dropped weapon);
//! * weapon observed at kill → use at that moment only, never proof of
//!   purchase/possession/survival;
//! * kill reward → attributed only to a resolved killer using the versioned
//!   `RuleTable` weapon-class mapping; assists never receive kill reward and
//!   remain separate non-economic metadata;
//! * conflicting claims for a victim are preserved but excluded from known
//!   reward totals until resolved;
//! * timing/phase/round-boundary alternatives and source confidence are kept.
//!
//! Missing kill evidence is never converted into survival/save evidence.

use super::evidence::{
    canonical_claim_weapon_key, ClaimTimeWindow, EvidenceConflict, EvidenceView, KillClaim,
};
use crate::core::rules::{RuleTable, Side};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the derived kill-evidence factor schema.
pub const EVIDENCE_FACTORS_VERSION: &str = "unified-kill-evidence-factors-2025.12.1";

/// Personal-save constraint for a victim of an observed death claim.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PersonalSaveStatus {
    /// Victim identity is resolved: the player died and cannot personally save.
    Impossible,
    /// Victim identity is unresolved/ambiguous or absent: do not attribute a
    /// personal-save constraint to a named player.
    Unknown,
}

/// Kill-reward derivation status for one claim.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum KillRewardStatus {
    /// Resolved killer + versioned weapon class produced a known award.
    Known,
    /// Award cannot be attributed/classified (unresolved killer, unknown
    /// weapon class, etc.).
    Unknown,
    /// No killer award applies (suicide/world/environment death).
    NotApplicable,
    /// Conflicting claims for the same victim/identity; award is withheld
    /// rather than double-counted.
    Conflicted,
}

/// Weapon-use evidence observed at kill time. This proves use at that moment
/// only, never purchase, possession across the round, or survival.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillerWeaponUseFactor {
    /// Resolved killer identity key when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_identity_key: Option<String>,
    /// Observed raw weapon text/icon label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_raw: Option<String>,
    /// Canonical weapon key when recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_canonical: Option<String>,
    /// Weapon icon/template confidence when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_confidence: Option<f32>,
    /// Whether the weapon match was explicitly ambiguous.
    pub weapon_ambiguous: bool,
    /// Whether a usable non-world weapon class was observed.
    pub weapon_known: bool,
}

/// Death constraint derived from one kill claim.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VictimDeathFactor {
    /// Resolved victim identity key when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_identity_key: Option<String>,
    /// Victim match key (resolved key or raw observed text, lowercased).
    pub victim_match_key: String,
    /// Victim side when supplied by context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_side: Option<Side>,
    /// Personal-save implication (see [`PersonalSaveStatus`]).
    pub personal_save_status: PersonalSaveStatus,
    /// Confidence carried from the underlying claim (not a calibrated death
    /// probability).
    pub personal_save_confidence: f32,
    /// A death never determines team weapon loss; dropped-weapon recovery
    /// remains uncertain even when the victim is resolved.
    pub team_recovery_uncertain: bool,
    /// Human-readable reason for the personal-save status.
    pub reason: String,
}

/// Kill-reward factor derived under the versioned rules table.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillRewardFactor {
    /// Reward classification status.
    pub status: KillRewardStatus,
    /// Signed award amount when known (teamkills use the rules penalty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<i32>,
    /// Canonical weapon class used when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon_key: Option<String>,
    /// Whether this claim is a teamkill.
    pub is_teamkill: bool,
    /// Reason for status/amount.
    pub reason: String,
}

/// Per-claim kill evidence factor in deterministic claim order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillClaimFactor {
    /// Underlying claim id.
    pub claim_id: String,
    /// Round from the compiled evidence view.
    pub round: u32,
    /// Phase/moment label.
    pub phase: String,
    /// Boundary round alternatives preserved from the claim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round_alternatives: Vec<u32>,
    /// Observation window from the claim.
    pub observation_window_ms: ClaimTimeWindow,
    /// Optional narrowed event-time window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_window_ms: Option<ClaimTimeWindow>,
    /// Claim confidence (max of correlated sightings).
    pub confidence: f32,
    /// Resolved killer identity key when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_identity_key: Option<String>,
    /// Resolved victim identity key when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_identity_key: Option<String>,
    /// Killer side when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_side: Option<Side>,
    /// Victim side when supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub victim_side: Option<Side>,
    /// Observed teamkill flag (explicit or derived from same known side).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teamkill: Option<bool>,
    /// Suicide/world-death flag (explicit or derived from same identity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suicide: Option<bool>,
    /// Whether any evidence conflict references this claim.
    pub conflicted: bool,
    /// Conflict kinds referencing this claim (sorted/deduplicated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflict_kinds: Vec<String>,
    /// Victim death/save constraint.
    pub victim_death: VictimDeathFactor,
    /// Weapon-use evidence at kill time, when observed (never purchase proof).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub killer_weapon_use: Option<KillerWeaponUseFactor>,
    /// Kill reward factor for the killer (assists excluded).
    pub kill_reward: KillRewardFactor,
    /// Explicit unknowns carried/derived for this factor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<String>,
    /// Assumptions/caveats for this factor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Round-level deterministic kill evidence factors for the unified estimator.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillEvidenceFactors {
    /// Factor schema version.
    pub version: String,
    /// Source evidence contract version.
    pub evidence_contract_version: String,
    /// Source compiler version.
    pub evidence_compiler_version: String,
    /// Round compiled.
    pub round: u32,
    /// Inclusive causal cutoff carried from the view.
    pub as_of_ms: u64,
    /// Versioned ruleset used for reward derivation.
    pub ruleset_version: String,
    /// Per-claim factors in deterministic order.
    #[serde(default)]
    pub claims: Vec<KillClaimFactor>,
    /// Evidence conflicts preserved from the view.
    #[serde(default)]
    pub conflicts: Vec<EvidenceConflict>,
    /// Resolved victim identity key → claim ids (victim cannot personally save).
    #[serde(default)]
    pub resolved_victim_deaths: BTreeMap<String, Vec<String>>,
    /// Claim ids whose victim identity could not be attributed to a named player.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_victim_claim_ids: Vec<String>,
    /// Unique resolved victim deaths per side when side context is known/consistent.
    #[serde(default)]
    pub deaths_by_side: BTreeMap<Side, u32>,
    /// Resolved victims whose side context is missing or conflicting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_side_death_victim_keys: Vec<String>,
    /// Known signed kill reward totals by resolved killer identity.
    #[serde(default)]
    pub kill_reward_by_killer: BTreeMap<String, i32>,
    /// Claims whose kill reward is unknown/conflicted (not included in totals).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_kill_reward_claim_ids: Vec<String>,
    /// Overall assumptions for consuming these factors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Overall explicit unknowns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<String>,
}

/// Derive deterministic economy-relevant factors from a compiled causal view.
///
/// This function is pure and does not mutate ledger/estimator state. It never
/// assigns kill reward to an assister, never converts a death into team weapon
/// loss, and never converts missing evidence into survival/save.
pub fn derive_kill_evidence_factors(view: &EvidenceView, rules: &RuleTable) -> KillEvidenceFactors {
    let conflicts_by_claim = index_conflicts_by_claim(&view.conflicts);
    let mut claim_factors = Vec::with_capacity(view.claims.len());
    for claim in &view.claims {
        let conflict_kinds = conflicts_by_claim
            .get(&claim.claim_id)
            .cloned()
            .unwrap_or_default();
        claim_factors.push(build_claim_factor(claim, conflict_kinds, rules));
    }

    let mut resolved_victim_deaths: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut unresolved_victim_claim_ids = Vec::new();
    let mut death_sides: BTreeMap<String, BTreeSet<Option<Side>>> = BTreeMap::new();
    let mut kill_reward_by_killer: BTreeMap<String, i32> = BTreeMap::new();
    let mut unknown_kill_reward_claim_ids = Vec::new();

    for factor in &claim_factors {
        if factor.victim_death.personal_save_status == PersonalSaveStatus::Impossible {
            if let Some(victim_key) = factor.victim_identity_key.clone() {
                resolved_victim_deaths
                    .entry(victim_key.clone())
                    .or_default()
                    .push(factor.claim_id.clone());
                death_sides
                    .entry(victim_key)
                    .or_default()
                    .insert(factor.victim_side);
            }
        } else {
            unresolved_victim_claim_ids.push(factor.claim_id.clone());
        }
        match factor.kill_reward.status {
            KillRewardStatus::Known => {
                if let (Some(killer_key), Some(amount)) = (
                    factor.killer_identity_key.as_ref(),
                    factor.kill_reward.amount,
                ) {
                    let entry = kill_reward_by_killer.entry(killer_key.clone()).or_insert(0);
                    *entry = entry.saturating_add(amount);
                } else {
                    unknown_kill_reward_claim_ids.push(factor.claim_id.clone());
                }
            }
            KillRewardStatus::Unknown | KillRewardStatus::Conflicted => {
                unknown_kill_reward_claim_ids.push(factor.claim_id.clone());
            }
            KillRewardStatus::NotApplicable => {}
        }
    }

    let mut deaths_by_side: BTreeMap<Side, u32> = BTreeMap::new();
    let mut unknown_side_death_victim_keys = Vec::new();
    for (victim_key, sides) in death_sides {
        let has_missing = sides.contains(&None);
        let concrete_sides: BTreeSet<Side> = sides.into_iter().flatten().collect();
        if !has_missing && concrete_sides.len() == 1 {
            if let Some(side) = concrete_sides.into_iter().next() {
                *deaths_by_side.entry(side).or_insert(0) += 1;
            }
        } else {
            unknown_side_death_victim_keys.push(victim_key);
        }
    }
    resolved_victim_deaths
        .values_mut()
        .for_each(|ids| ids.sort());
    unknown_side_death_victim_keys.sort();
    unknown_kill_reward_claim_ids.sort();
    unresolved_victim_claim_ids.sort();

    let mut unknowns = Vec::new();
    if !unresolved_victim_claim_ids.is_empty() {
        unknowns.push(format!(
            "{} kill claim(s) have unresolved/unknown victim identity; personal-save constraint not attributed to a named player",
            unresolved_victim_claim_ids.len()
        ));
    }
    if !unknown_side_death_victim_keys.is_empty() {
        unknowns.push(format!(
            "{} resolved victim death(s) lack consistent side context; team death counts remain incomplete",
            unknown_side_death_victim_keys.len()
        ));
    }
    if !unknown_kill_reward_claim_ids.is_empty() {
        unknowns.push(format!(
            "{} kill claim(s) have unknown/conflicted kill reward; excluded from known kill reward totals",
            unknown_kill_reward_claim_ids.len()
        ));
    }
    if !view.conflicts.is_empty() {
        unknowns.push(format!(
            "{} kill evidence conflict(s) preserved; conflicting claims are withheld from known reward totals",
            view.conflicts.len()
        ));
    }

    KillEvidenceFactors {
        version: EVIDENCE_FACTORS_VERSION.to_string(),
        evidence_contract_version: view.contract_version.clone(),
        evidence_compiler_version: view.compiler_version.clone(),
        round: view.round,
        as_of_ms: view.as_of_ms,
        ruleset_version: rules.ruleset_version.clone(),
        claims: claim_factors,
        conflicts: view.conflicts.clone(),
        resolved_victim_deaths,
        unresolved_victim_claim_ids,
        deaths_by_side,
        unknown_side_death_victim_keys,
        kill_reward_by_killer,
        unknown_kill_reward_claim_ids,
        assumptions: vec![
            "kill evidence factors are deterministic derived constraints/annotations, not ledger mutations".to_string(),
            "weapon observed at kill proves use at that moment only, never purchase/possession/survival".to_string(),
            "resolved victim death disallows personal save; team recovery of dropped weapons remains uncertain".to_string(),
            "kill reward attaches only to the resolved killer under the versioned rules table; assists never receive kill reward".to_string(),
            "missing kill evidence is not treated as survival or a saved weapon".to_string(),
        ],
        unknowns,
    }
}

fn index_conflicts_by_claim(conflicts: &[EvidenceConflict]) -> BTreeMap<String, Vec<String>> {
    let mut by_claim: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for conflict in conflicts {
        for claim_id in &conflict.claim_ids {
            by_claim
                .entry(claim_id.clone())
                .or_default()
                .insert(conflict.kind.clone());
        }
    }
    by_claim
        .into_iter()
        .map(|(claim_id, kinds)| (claim_id, kinds.into_iter().collect()))
        .collect()
}

fn reward_conflicted(conflict_kinds: &[String]) -> bool {
    conflict_kinds.iter().any(|kind| {
        matches!(
            kind.as_str(),
            "victim_multiple_kill_claims" | "killer_victim_same_identity"
        )
    })
}

fn build_claim_factor(
    claim: &KillClaim,
    conflict_kinds: Vec<String>,
    rules: &RuleTable,
) -> KillClaimFactor {
    let conflicted = !conflict_kinds.is_empty();
    let killer_identity_key = resolved_identity_key(&claim.killer);
    let victim_identity_key = resolved_identity_key(&claim.victim);
    let killer_side = claim.killer.side;
    let victim_side = claim.victim.side;
    let killer_match_key = claim.killer.match_key();
    let victim_match_key = claim.victim.match_key();
    let self_kill = !killer_match_key.is_empty() && killer_match_key == victim_match_key;
    let suicide = claim.suicide == Some(true) || self_kill;

    let weapon_canonical = claim.weapon.as_ref().and_then(|weapon| {
        weapon
            .canonical
            .as_deref()
            .or(weapon.raw.as_deref())
            .map(canonical_claim_weapon_key)
            .filter(|key| !key.is_empty())
    });
    let weapon_raw = claim.weapon.as_ref().and_then(|weapon| weapon.raw.clone());
    let weapon_icon_confidence = claim
        .weapon
        .as_ref()
        .and_then(|weapon| weapon.icon_confidence);
    let weapon_ambiguous = claim
        .weapon
        .as_ref()
        .map(|weapon| weapon.ambiguous)
        .unwrap_or(false);
    let weapon_match_key = claim
        .weapon
        .as_ref()
        .map(|weapon| weapon.match_key())
        .unwrap_or_default();
    let world_weapon = matches!(
        weapon_canonical.as_deref(),
        Some("world") | Some("worldent") | Some("planted_c4") | Some("c4")
    );
    let weapon_recognized = weapon_canonical
        .as_deref()
        .map(|key| {
            rules.kill_award(key, false) != 0 || rules.kill_award_overrides.contains_key(key)
        })
        .unwrap_or(false);
    let weapon_known = claim.weapon.is_some()
        && !weapon_match_key.is_empty()
        && !world_weapon
        && !weapon_ambiguous
        && weapon_recognized;

    let teamkill_status = if let Some(flag) = claim.teamkill {
        Some(flag)
    } else if suicide {
        Some(false)
    } else {
        match (killer_side, victim_side) {
            (Some(killer), Some(victim)) => Some(killer == victim),
            _ => None,
        }
    };
    let killer_weapon_use = if claim.weapon.is_some() && !suicide && !world_weapon {
        Some(KillerWeaponUseFactor {
            killer_identity_key: killer_identity_key.clone(),
            weapon_raw,
            weapon_canonical: weapon_canonical.clone(),
            icon_confidence: weapon_icon_confidence,
            weapon_ambiguous,
            weapon_known,
        })
    } else {
        None
    };

    let victim_resolved = victim_identity_key.is_some() && !claim.victim.ambiguous;
    let (personal_save_status, save_reason) = if victim_resolved {
        (
            PersonalSaveStatus::Impossible,
            "resolved victim death: personal save of carried weapon is impossible this round; team recovery remains uncertain".to_string(),
        )
    } else {
        (
            PersonalSaveStatus::Unknown,
            "victim identity is unresolved/ambiguous; personal-save constraint is not attributed to a named player".to_string(),
        )
    };

    let reward = derive_kill_reward(
        claim,
        &conflict_kinds,
        killer_identity_key.as_deref(),
        weapon_canonical.as_deref(),
        weapon_known,
        suicide,
        world_weapon,
        teamkill_status,
        rules,
    );

    let mut unknowns = claim.unknowns.clone();
    if personal_save_status == PersonalSaveStatus::Unknown {
        push_unique(&mut unknowns, "personal_save_unknown");
    }
    match reward.status {
        KillRewardStatus::Unknown => push_unique(&mut unknowns, "kill_reward_unknown"),
        KillRewardStatus::Conflicted => push_unique(&mut unknowns, "kill_reward_conflicted"),
        KillRewardStatus::Known | KillRewardStatus::NotApplicable => {}
    }

    let mut assumptions = claim.assumptions.clone();
    if killer_weapon_use.is_some() {
        push_unique(
            &mut assumptions,
            "weapon observed at kill time is use-at-moment evidence, not purchase/possession/survival proof",
        );
    }
    if victim_resolved {
        push_unique(
            &mut assumptions,
            "death forbids personal save but does not prove team weapon loss; dropped-weapon recovery remains uncertain",
        );
    }
    if reward.status == KillRewardStatus::Conflicted {
        push_unique(
            &mut assumptions,
            "conflicting claims for this victim withhold the known reward total",
        );
    }

    KillClaimFactor {
        claim_id: claim.claim_id.clone(),
        round: claim.round,
        phase: claim.phase.clone(),
        round_alternatives: claim.round_alternatives.clone(),
        observation_window_ms: claim.observation_window_ms,
        event_window_ms: claim.event_window_ms,
        confidence: claim.confidence,
        killer_identity_key,
        victim_identity_key,
        killer_side,
        victim_side,
        teamkill: teamkill_status,
        suicide: Some(suicide),
        conflicted,
        conflict_kinds,
        victim_death: VictimDeathFactor {
            victim_identity_key: resolved_identity_key(&claim.victim),
            victim_match_key,
            victim_side,
            personal_save_status,
            personal_save_confidence: claim.confidence,
            team_recovery_uncertain: true,
            reason: save_reason,
        },
        killer_weapon_use,
        kill_reward: reward,
        unknowns,
        assumptions,
    }
}

#[allow(clippy::too_many_arguments)]
fn derive_kill_reward(
    claim: &KillClaim,
    conflict_kinds: &[String],
    killer_identity_key: Option<&str>,
    weapon_canonical: Option<&str>,
    weapon_known: bool,
    suicide: bool,
    world_weapon: bool,
    teamkill_status: Option<bool>,
    rules: &RuleTable,
) -> KillRewardFactor {
    let is_teamkill = teamkill_status == Some(true);
    if suicide || world_weapon {
        return KillRewardFactor {
            status: KillRewardStatus::NotApplicable,
            amount: None,
            weapon_key: None,
            is_teamkill: false,
            reason: "suicide/world/environment death carries no killer kill reward".to_string(),
        };
    }
    if reward_conflicted(conflict_kinds) {
        return KillRewardFactor {
            status: KillRewardStatus::Conflicted,
            amount: None,
            weapon_key: None,
            is_teamkill,
            reason: format!(
                "claim participates in {}; reward withheld to avoid double counting",
                conflict_kinds.join(",")
            ),
        };
    }
    let killer_resolved = killer_identity_key.is_some() && !claim.killer.ambiguous;
    if teamkill_status == Some(true) {
        if !killer_resolved {
            return KillRewardFactor {
                status: KillRewardStatus::Unknown,
                amount: None,
                weapon_key: None,
                is_teamkill: true,
                reason:
                    "teamkill penalty cannot be attributed: killer identity unresolved/ambiguous"
                        .to_string(),
            };
        }
        let amount = rules.kill_award(weapon_canonical.unwrap_or(""), true);
        return KillRewardFactor {
            status: KillRewardStatus::Known,
            amount: Some(amount),
            weapon_key: weapon_known.then(|| weapon_canonical.unwrap_or("").to_string()),
            is_teamkill: true,
            reason: "teamkill penalty applied to resolved killer under versioned rules".to_string(),
        };
    }
    if !killer_resolved {
        return KillRewardFactor {
            status: KillRewardStatus::Unknown,
            amount: None,
            weapon_key: None,
            is_teamkill: false,
            reason: "killer identity unresolved/ambiguous; kill reward cannot be attributed"
                .to_string(),
        };
    }
    if !weapon_known {
        return KillRewardFactor {
            status: KillRewardStatus::Unknown,
            amount: None,
            weapon_key: None,
            is_teamkill: false,
            reason: "weapon class unknown/ambiguous; kill reward class uncertain".to_string(),
        };
    }
    if teamkill_status.is_none() {
        return KillRewardFactor {
            status: KillRewardStatus::Unknown,
            amount: None,
            weapon_key: None,
            is_teamkill: false,
            reason: "teamkill/side relation unknown; kill reward cannot be distinguished from teamkill penalty".to_string(),
        };
    }
    let canonical = weapon_canonical.unwrap_or("");
    let amount = rules.kill_award(canonical, false);
    KillRewardFactor {
        status: KillRewardStatus::Known,
        amount: Some(amount),
        weapon_key: Some(canonical.to_string()),
        is_teamkill: false,
        reason: "kill reward attributed to resolved killer only under versioned rules; assists never receive kill reward".to_string(),
    }
}

fn resolved_identity_key(actor: &super::evidence::ClaimActor) -> Option<String> {
    actor
        .identity_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
}

fn push_unique(list: &mut Vec<String>, value: impl Into<String>) {
    let value = value.into();
    if !value.is_empty() && !list.iter().any(|existing| existing == &value) {
        list.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::observations::{
        EconomyObservation, EconomyObservationBatch, KillObservation, MOMENT_LIVE,
    };
    use crate::core::economy_estimation::unified::evidence::EvidenceCompiler;
    use crate::core::provenance::Source;
    use crate::core::rules::RuleTable;

    fn batch_with_kills(
        round: u32,
        observed_at_ms: u64,
        kills: Vec<KillObservation>,
    ) -> EconomyObservationBatch {
        EconomyObservationBatch {
            batch_id: format!("kf-{round}-{observed_at_ms}"),
            round,
            moment: MOMENT_LIVE.to_string(),
            observed_at_ms,
            source: Source::Vision,
            channel: "killfeed".to_string(),
            confidence: 0.9,
            observations: kills.into_iter().map(EconomyObservation::Kill).collect(),
        }
    }

    fn resolved_kill(
        killer_id: &str,
        killer_side: Side,
        victim_id: &str,
        victim_side: Side,
        weapon: &str,
    ) -> KillObservation {
        KillObservation {
            attacker_id: Some(killer_id.to_string()),
            attacker_name: Some(killer_id.to_string()),
            attacker_side: Some(killer_side),
            victim_id: Some(victim_id.to_string()),
            victim_name: Some(victim_id.to_string()),
            victim_side: Some(victim_side),
            weapon: Some(weapon.to_string()),
            observed_at_ms: Some(1000),
            source: Source::Vision,
            confidence: 0.9,
            ..Default::default()
        }
    }

    fn factors_for_round(
        round: u32,
        as_of_ms: u64,
        kills: Vec<KillObservation>,
        alternatives: &[u32],
    ) -> KillEvidenceFactors {
        let batch = batch_with_kills(round, 1000, kills);
        let mut compiler = EvidenceCompiler::new();
        compiler.ingest_economy_batch(&batch, alternatives).unwrap();
        let view = compiler.compile_round(round, as_of_ms);
        derive_kill_evidence_factors(&view, &RuleTable::default())
    }

    #[test]
    fn resolved_kill_derives_death_save_constraint_weapon_use_and_known_reward() {
        let factors = factors_for_round(
            7,
            2000,
            vec![resolved_kill(
                "id-alice",
                Side::CT,
                "id-bob",
                Side::T,
                "weapon_ak47",
            )],
            &[6],
        );
        assert_eq!(factors.round, 7);
        assert_eq!(factors.as_of_ms, 2000);
        assert_eq!(factors.claims.len(), 1);
        let claim = &factors.claims[0];
        assert_eq!(claim.round_alternatives, vec![6]);
        assert_eq!(claim.observation_window_ms.earliest_ms, 1000);
        assert_eq!(claim.killer_identity_key.as_deref(), Some("id-alice"));
        assert_eq!(claim.victim_identity_key.as_deref(), Some("id-bob"));
        assert_eq!(claim.killer_side, Some(Side::CT));
        assert_eq!(claim.victim_side, Some(Side::T));
        assert!(!claim.conflicted);
        assert_eq!(
            claim.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        assert!(claim.victim_death.team_recovery_uncertain);
        assert_eq!(claim.victim_death.victim_side, Some(Side::T));
        let weapon = claim.killer_weapon_use.as_ref().expect("weapon use");
        assert_eq!(weapon.weapon_canonical.as_deref(), Some("ak47"));
        assert!(weapon.weapon_known);
        assert!(!weapon.weapon_ambiguous);
        assert_eq!(weapon.icon_confidence, None);
        assert_eq!(claim.kill_reward.status, KillRewardStatus::Known);
        assert_eq!(claim.kill_reward.amount, Some(300));
        assert_eq!(claim.kill_reward.weapon_key.as_deref(), Some("ak47"));
        assert!(!claim.kill_reward.is_teamkill);
        assert_eq!(
            factors.resolved_victim_deaths.get("id-bob").unwrap().len(),
            1
        );
        assert_eq!(factors.deaths_by_side.get(&Side::T), Some(&1));
        assert_eq!(factors.deaths_by_side.get(&Side::CT), None);
        assert_eq!(factors.kill_reward_by_killer.get("id-alice"), Some(&300));
        assert!(factors.unknown_kill_reward_claim_ids.is_empty());
        assert!(factors.unresolved_victim_claim_ids.is_empty());
        assert!(factors.unknown_side_death_victim_keys.is_empty());
        assert!(claim.unknowns.is_empty());
        assert!(claim
            .assumptions
            .iter()
            .any(|a| a.contains("use-at-moment evidence")));
        assert!(claim
            .assumptions
            .iter()
            .any(|a| a.contains("team weapon loss")));
        assert!(claim
            .kill_reward
            .reason
            .contains("assists never receive kill reward"));
    }

    #[test]
    fn unresolved_killer_victim_and_weapon_stay_unknown_not_attributed() {
        let factors = factors_for_round(
            8,
            2000,
            vec![KillObservation {
                attacker_id: None,
                attacker_name: None,
                attacker_side: None,
                victim_id: None,
                victim_name: Some("ghost".to_string()),
                victim_side: None,
                weapon: None,
                observed_at_ms: Some(1000),
                source: Source::Vision,
                confidence: 0.5,
                ..Default::default()
            }],
            &[],
        );
        let claim = &factors.claims[0];
        assert_eq!(
            claim.victim_death.personal_save_status,
            PersonalSaveStatus::Unknown
        );
        assert!(claim.victim_death.team_recovery_uncertain);
        assert!(claim.killer_weapon_use.is_none());
        assert_eq!(claim.kill_reward.status, KillRewardStatus::Unknown);
        assert_eq!(claim.kill_reward.amount, None);
        assert!(factors.resolved_victim_deaths.is_empty());
        assert_eq!(factors.unresolved_victim_claim_ids.len(), 1);
        assert_eq!(factors.unknown_kill_reward_claim_ids.len(), 1);
        assert!(factors.kill_reward_by_killer.is_empty());
        assert!(factors.deaths_by_side.is_empty());
        assert!(claim.unknowns.iter().any(|u| u == "personal_save_unknown"));
        assert!(claim.unknowns.iter().any(|u| u == "kill_reward_unknown"));
        assert!(claim.unknowns.iter().any(|u| u == "killer_unknown"));
        assert!(!factors.unknowns.is_empty());
    }

    #[test]
    fn teamkill_and_suicide_world_deaths_follow_rules_without_fabricating_rewards() {
        let mut teamkill = resolved_kill("id-k", Side::CT, "id-v", Side::CT, "awp");
        teamkill.observed_at_ms = Some(1500);
        let mut suicide = resolved_kill("id-s", Side::T, "id-s", Side::T, "world");
        suicide.suicide = Some(true);
        let factors = factors_for_round(4, 3000, vec![teamkill, suicide], &[]);
        assert_eq!(factors.claims.len(), 2);
        let teamkill_factor = factors
            .claims
            .iter()
            .find(|claim| claim.killer_identity_key.as_deref() == Some("id-k"))
            .unwrap();
        assert_eq!(teamkill_factor.teamkill, Some(true));
        assert_eq!(teamkill_factor.kill_reward.status, KillRewardStatus::Known);
        assert_eq!(teamkill_factor.kill_reward.amount, Some(-300));
        assert!(teamkill_factor.kill_reward.is_teamkill);
        assert_eq!(
            teamkill_factor.kill_reward.weapon_key.as_deref(),
            Some("awp")
        );
        assert_eq!(factors.kill_reward_by_killer.get("id-k"), Some(&-300));

        let suicide_factor = factors
            .claims
            .iter()
            .find(|claim| claim.killer_identity_key.as_deref() == Some("id-s"))
            .unwrap();
        assert_eq!(suicide_factor.suicide, Some(true));
        assert_eq!(suicide_factor.teamkill, Some(false));
        assert!(suicide_factor.killer_weapon_use.is_none());
        assert_eq!(
            suicide_factor.kill_reward.status,
            KillRewardStatus::NotApplicable
        );
        assert_eq!(suicide_factor.kill_reward.amount, None);
        assert_eq!(factors.kill_reward_by_killer.get("id-s"), None);
        // Victim death still disallows personal save; side counts remain unique per victim.
        assert_eq!(
            suicide_factor.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        assert_eq!(factors.deaths_by_side.get(&Side::CT), Some(&1));
        assert_eq!(factors.deaths_by_side.get(&Side::T), Some(&1));
        // self kill conflict is preserved but not counted as a known reward unknown.
        assert!(suicide_factor.conflicted);
        assert_eq!(factors.unknown_kill_reward_claim_ids, Vec::<String>::new());
        assert!(factors
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "killer_victim_same_identity"));
    }

    #[test]
    fn conflicting_claims_withhold_reward_and_count_victim_death_once() {
        let factors = factors_for_round(
            5,
            3000,
            vec![
                resolved_kill("id-k1", Side::CT, "id-v", Side::T, "ak47"),
                resolved_kill("id-k2", Side::CT, "id-v", Side::T, "ak47"),
            ],
            &[],
        );
        assert_eq!(factors.claims.len(), 2);
        assert!(factors
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "victim_multiple_kill_claims"));
        for claim in &factors.claims {
            assert!(claim.conflicted);
            assert!(claim
                .conflict_kinds
                .contains(&"victim_multiple_kill_claims".to_string()));
            assert_eq!(claim.kill_reward.status, KillRewardStatus::Conflicted);
            assert_eq!(claim.kill_reward.amount, None);
            assert!(claim.unknowns.iter().any(|u| u == "kill_reward_conflicted"));
            // Weapon-use evidence per claim is still retained, not discarded.
            assert!(claim.killer_weapon_use.is_some());
            assert_eq!(
                claim.victim_death.personal_save_status,
                PersonalSaveStatus::Impossible
            );
        }
        assert!(factors.kill_reward_by_killer.is_empty());
        assert_eq!(factors.unknown_kill_reward_claim_ids.len(), 2);
        assert_eq!(factors.resolved_victim_deaths.get("id-v").unwrap().len(), 2);
        assert_eq!(factors.deaths_by_side.get(&Side::T), Some(&1));
    }

    #[test]
    fn missing_side_context_leaves_team_death_count_unknown_and_weapon_unknown_blocks_reward() {
        let mut kill = resolved_kill("id-k", Side::CT, "id-v", Side::T, "ak47");
        kill.attacker_side = None;
        kill.victim_side = None;
        kill.weapon = None;
        let factors = factors_for_round(9, 3000, vec![kill], &[]);
        let claim = &factors.claims[0];
        assert_eq!(
            claim.victim_death.personal_save_status,
            PersonalSaveStatus::Impossible
        );
        assert!(claim.killer_weapon_use.is_none());
        assert_eq!(claim.kill_reward.status, KillRewardStatus::Unknown);
        assert_eq!(
            claim.kill_reward.reason,
            "weapon class unknown/ambiguous; kill reward class uncertain"
        );
        assert_eq!(
            factors.unknown_side_death_victim_keys,
            vec!["id-v".to_string()]
        );
        assert!(factors.deaths_by_side.is_empty());
        assert!(factors.kill_reward_by_killer.is_empty());
        assert_eq!(factors.unknown_kill_reward_claim_ids.len(), 1);
    }

    #[test]
    fn assist_never_receives_reward_even_when_resolved_alongside_killer() {
        let mut kill = resolved_kill("id-k", Side::CT, "id-v", Side::T, "ak47");
        kill.assister_id = Some("id-a".to_string());
        kill.assister_name = Some("assist".to_string());
        let factors = factors_for_round(10, 3000, vec![kill], &[]);
        assert_eq!(factors.claims.len(), 1);
        assert_eq!(factors.kill_reward_by_killer.len(), 1);
        assert_eq!(factors.kill_reward_by_killer.get("id-k"), Some(&300));
        assert_eq!(factors.kill_reward_by_killer.get("id-a"), None);
        assert_eq!(factors.kill_reward_by_killer.get("assist"), None);
        assert!(factors.claims[0]
            .kill_reward
            .reason
            .contains("assists never receive kill reward"));
    }

    #[test]
    fn missing_side_relation_with_known_weapon_withholds_normal_reward() {
        let mut kill = resolved_kill("id-k", Side::CT, "id-v", Side::T, "ak47");
        kill.attacker_side = None;
        kill.victim_side = None;
        kill.teamkill = None;
        let factors = factors_for_round(11, 3000, vec![kill], &[]);
        let claim = &factors.claims[0];
        assert_eq!(claim.teamkill, None);
        assert_eq!(claim.suicide, Some(false));
        let weapon = claim.killer_weapon_use.as_ref().expect("weapon use");
        assert_eq!(weapon.weapon_canonical.as_deref(), Some("ak47"));
        assert!(weapon.weapon_known);
        assert_eq!(claim.kill_reward.status, KillRewardStatus::Unknown);
        assert_eq!(claim.kill_reward.amount, None);
        assert!(claim
            .kill_reward
            .reason
            .contains("teamkill/side relation unknown"));
        assert!(claim.unknowns.iter().any(|u| u == "kill_reward_unknown"));
        assert_eq!(factors.kill_reward_by_killer.len(), 0);
        assert_eq!(factors.unknown_kill_reward_claim_ids.len(), 1);
    }

    #[test]
    fn legacy_parser_weapon_aliases_resolve_to_versioned_rule_classes() {
        let cases = [
            ("weapon_m4a1_s", "m4a1_silencer", 300),
            ("weapon_usp_s", "usp_silencer", 300),
            ("weapon_m4a4", "m4a1", 300),
            ("weapon_galil", "galilar", 300),
            ("weapon_dualberettas", "elite", 300),
            ("weapon_cz75_auto", "cz75a", 300),
            ("weapon_incendiary", "incgrenade", 300),
        ];
        for (round, (raw, expected_key, expected_award)) in cases.into_iter().enumerate() {
            let round = 20 + round as u32;
            let kill = resolved_kill("id-k", Side::CT, "id-v", Side::T, raw);
            let factors = factors_for_round(round, 3000, vec![kill], &[]);
            let claim = &factors.claims[0];
            let weapon = claim.killer_weapon_use.as_ref().expect("weapon use");
            assert_eq!(
                weapon.weapon_canonical.as_deref(),
                Some(expected_key),
                "alias {raw}"
            );
            assert!(weapon.weapon_known, "alias {raw}");
            assert_eq!(claim.kill_reward.status, KillRewardStatus::Known, "{raw}");
            assert_eq!(claim.kill_reward.amount, Some(expected_award), "{raw}");
            assert_eq!(
                claim.kill_reward.weapon_key.as_deref(),
                Some(expected_key),
                "{raw}"
            );
        }
    }

    #[test]
    fn unknown_named_weapon_and_bomb_alias_are_not_forced_to_known_zero_reward() {
        let unknown_weapon =
            resolved_kill("id-k", Side::CT, "id-v", Side::T, "weapon_unknown_future");
        let factors = factors_for_round(30, 3000, vec![unknown_weapon], &[]);
        let claim = &factors.claims[0];
        let weapon = claim.killer_weapon_use.as_ref().expect("weapon use");
        assert_eq!(weapon.weapon_canonical.as_deref(), Some("unknown_future"));
        assert!(!weapon.weapon_known);
        assert_eq!(claim.kill_reward.status, KillRewardStatus::Unknown);
        assert_eq!(claim.kill_reward.amount, None);
        assert_eq!(claim.kill_reward.weapon_key, None);
        assert!(factors.kill_reward_by_killer.is_empty());
        assert_eq!(factors.unknown_kill_reward_claim_ids.len(), 1);

        let bomb = resolved_kill("id-k", Side::CT, "id-v", Side::T, "weapon_c4");
        let factors = factors_for_round(31, 3000, vec![bomb], &[]);
        let claim = &factors.claims[0];
        assert!(claim.killer_weapon_use.is_none());
        assert_eq!(claim.kill_reward.status, KillRewardStatus::NotApplicable);
        assert!(factors.kill_reward_by_killer.is_empty());
        assert!(factors.unknown_kill_reward_claim_ids.is_empty());
    }
}
