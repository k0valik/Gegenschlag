//! Causal kill-evidence claim compiler scaffold for the unified estimator.
//!
//! This module implements the bounded Agent-A slice from
//! `docs/plan/15-economy-estimator-unification.md`: it sits between raw
//! normalized/vision observation batches and the future unified evidence
//! compiler. It preserves per-claim timing, phase, assists, modifier flags,
//! weapon/icon confidence, raw text, per-field confidence, unresolved
//! identity/unknown state and round-boundary alternatives; it deduplicates
//! repeated correlated sightings into one claim with bounded confidence
//! aggregation; it records conflicts instead of silently overwriting; and it
//! enforces a causal observation-time cutoff.
//!
//! It deliberately does not mutate the observation ledger, estimator outputs,
//! protocol, UI or vision producers. Existing legacy normalized observation
//! fields remain unchanged; the richer fields added to `KillObservation` are
//! optional and serde-defaulted for compatibility.

use crate::core::economy_estimation::observations::{
    EconomyObservation, EconomyObservationBatch, KillAssisterObservation, KillObservation,
};
use crate::core::provenance::Source;
use crate::core::rules::{canonical_weapon_key, Side};
use crate::core::vision::{
    ObservationBatch as VisionObservationBatch, VisionObservation, VisionValidationLimits,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the compiled evidence view/claim schema.
pub const EVIDENCE_CONTRACT_VERSION: &str = "unified-evidence-view-v1";

/// Version of this deterministic compiler implementation.
pub const EVIDENCE_COMPILER_VERSION: &str = "unified-evidence-compiler-2025.12.1";

/// Compilation/ingest errors for the causal evidence compiler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvidenceCompileError {
    /// Malformed or invalid input batch/context.
    InvalidInput(String),
}

impl std::fmt::Display for EvidenceCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput(message) => write!(f, "invalid evidence input: {message}"),
        }
    }
}

impl std::error::Error for EvidenceCompileError {}

/// Round/phase context supplied by the caller for one observation batch.
///
/// `round_alternatives` preserves boundary candidates (e.g. a lingering row
/// captured during freezetime may alternatively belong to the previous round)
/// without the compiler silently reassigning it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRoundContext {
    /// Primary round association.
    pub round: u32,
    /// Phase/moment label (`freeze_end`, `live`, `over`, ...).
    pub phase: String,
    /// Alternative round candidates at a boundary, kept explicit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round_alternatives: Vec<u32>,
}

impl EvidenceRoundContext {
    /// Construct a context for a round/phase with no alternatives.
    pub fn new(round: u32, phase: impl Into<String>) -> Self {
        Self {
            round,
            phase: phase.into(),
            round_alternatives: Vec::new(),
        }
    }

    /// Attach explicit round-boundary alternatives.
    pub fn with_alternatives(mut self, alternatives: impl IntoIterator<Item = u32>) -> Self {
        self.round_alternatives = alternatives.into_iter().collect();
        self.round_alternatives.sort_unstable();
        self.round_alternatives.dedup();
        self
    }
}

/// Source/model provenance attached to a compiled claim.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceSourceInfo {
    /// Coarse source precedence category (`gsi`/`manual`/`vision`/...).
    pub source: Source,
    /// Producer/channel label (e.g. `local-ocr`, `vision_ocr`, `killfeed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer: Option<String>,
    /// Producer/model version when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_version: Option<String>,
}

/// Inclusive time window in epoch milliseconds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimTimeWindow {
    /// Earliest observation/event time in the window.
    pub earliest_ms: u64,
    /// Latest observation/event time in the window.
    pub latest_ms: u64,
}

impl ClaimTimeWindow {
    /// Single-point window.
    pub fn at(ms: u64) -> Self {
        Self {
            earliest_ms: ms,
            latest_ms: ms,
        }
    }

    /// Widen this window to include `ms`.
    pub fn include(&mut self, ms: u64) {
        self.earliest_ms = self.earliest_ms.min(ms);
        self.latest_ms = self.latest_ms.max(ms);
    }

    /// Merge another window into this one.
    pub fn merge(&mut self, other: ClaimTimeWindow) {
        self.include(other.earliest_ms);
        self.include(other.latest_ms);
    }
}

/// One candidate identity for an unresolved/ambiguous actor.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimIdentityCandidate {
    /// Candidate stable identity key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// Candidate display text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Candidate confidence when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

/// Actor (killer/victim/assister) reference on a claim.
///
/// Resolved identity keys and raw observed text are kept separately so
/// unresolved/ambiguous actors never collapse into a fabricated identity.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ClaimActor {
    /// Resolved identity key when unambiguous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    /// Observed display text when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_text: Option<String>,
    /// Observed/known side when supplied by GSI/manual/scoreboard context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Whether the actor resolved to a stable identity key.
    pub resolved: bool,
    /// Whether the actor is explicitly ambiguous.
    pub ambiguous: bool,
    /// Confidence in this actor resolution/observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    /// Preserved candidate identities (empty when none supplied).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<ClaimIdentityCandidate>,
}

impl ClaimActor {
    /// Build an actor from an optional identity key and raw text.
    pub fn from_observation(
        identity_key: Option<String>,
        display_text: Option<String>,
        confidence: Option<f32>,
    ) -> Self {
        let identity_key = identity_key
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let display_text = display_text
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        Self {
            resolved: identity_key.is_some(),
            identity_key,
            display_text,
            side: None,
            ambiguous: false,
            confidence,
            candidates: Vec::new(),
        }
    }

    /// Attach a known side context to this actor.
    pub fn with_side(mut self, side: Option<Side>) -> Self {
        self.side = side;
        self
    }

    /// Matching key used for dedup/conflict checks (resolved key or raw text).
    pub fn match_key(&self) -> String {
        self.identity_key
            .as_deref()
            .or(self.display_text.as_deref())
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// Whether neither identity nor text was observed.
    pub fn is_unknown(&self) -> bool {
        self.identity_key.is_none() && self.display_text.is_none() && self.candidates.is_empty()
    }

    fn fill_missing_from(&mut self, other: &ClaimActor) {
        if self.identity_key.is_none() && other.identity_key.is_some() {
            self.identity_key = other.identity_key.clone();
            self.resolved = other.resolved;
        }
        if self.display_text.is_none() && other.display_text.is_some() {
            self.display_text = other.display_text.clone();
        }
        if self.side.is_none() && other.side.is_some() {
            self.side = other.side;
        }
        self.ambiguous |= other.ambiguous;
        match (self.confidence, other.confidence) {
            (Some(existing), Some(incoming)) => {
                self.confidence = Some(existing.max(incoming));
            }
            (None, Some(incoming)) => self.confidence = Some(incoming),
            _ => {}
        }
        for candidate in &other.candidates {
            if !self.candidates.iter().any(|existing| {
                existing.identity_key == candidate.identity_key
                    && existing.display_text == candidate.display_text
            }) {
                self.candidates.push(candidate.clone());
            }
        }
    }
}

/// Weapon observation at kill time (use evidence, not purchase proof).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct WeaponClaim {
    /// Raw weapon text/icon/class label as observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
    /// Canonical weapon key when normalized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<String>,
    /// Weapon icon/template match confidence when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_confidence: Option<f32>,
    /// Whether the weapon match is ambiguous/unknown.
    pub ambiguous: bool,
}

impl WeaponClaim {
    /// Matching key for dedup/conflict checks.
    pub fn match_key(&self) -> String {
        self.canonical
            .as_deref()
            .or(self.raw.as_deref())
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_default()
    }
}

/// Compiled kill claim with causal timing, phase, assist separation and
/// explicit unknowns/conflicts.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KillClaim {
    /// Stable deterministic claim id within the compiled view.
    pub claim_id: String,
    /// Primary round association.
    pub round: u32,
    /// Explicit alternative round candidates at boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub round_alternatives: Vec<u32>,
    /// Observation phase/moment.
    pub phase: String,
    /// Source/producer provenance.
    pub source: EvidenceSourceInfo,
    /// Window over observations that support this claim.
    pub observation_window_ms: ClaimTimeWindow,
    /// Optional narrowed event-time window (filled when supplied/derived later).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_window_ms: Option<ClaimTimeWindow>,
    /// Killer actor (absent/unknown preserved, never invented).
    pub killer: ClaimActor,
    /// Victim actor.
    pub victim: ClaimActor,
    /// Assisters preserved separately from the killer; never folded into killer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assisters: Vec<ClaimActor>,
    /// Weapon-use observation at kill time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weapon: Option<WeaponClaim>,
    /// Observed modifier flags; absent key means unknown/not observed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub modifier_flags: BTreeMap<String, bool>,
    /// Per-field confidence overrides (e.g. `weapon`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub field_confidence: BTreeMap<String, f32>,
    /// Raw OCR/text provenance when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    /// Source evidence record ids that contributed to this claim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_evidence_ids: Vec<String>,
    /// Number of correlated sightings collapsed into this claim.
    pub sightings: u32,
    /// Aggregated claim confidence (max of correlated sightings, never a product).
    pub confidence: f32,
    /// Teamkill flag when observed/derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub teamkill: Option<bool>,
    /// Suicide/world-death flag when observed/derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suicide: Option<bool>,
    /// Explicit unknowns preserved for downstream consumers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknowns: Vec<String>,
    /// Assumptions/caveats attached to this claim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// One recorded evidence conflict/discrepancy.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceConflict {
    /// Stable conflict kind (e.g. `victim_multiple_kill_claims`).
    pub kind: String,
    /// Claim ids participating in the conflict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claim_ids: Vec<String>,
    /// Optional victim/actor match key involved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject_key: Option<String>,
    /// Human-readable explanation.
    pub message: String,
}

/// Coverage counters for a compiled evidence view.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceCoverage {
    /// Number of compiled claims.
    pub claims: u32,
    /// Total raw sightings collapsed into claims.
    pub sightings: u32,
    /// Correlated duplicate sightings collapsed into existing claims.
    pub duplicate_sightings_collapsed: u32,
    /// Conflicts/discrepancies recorded.
    pub conflicts: u32,
    /// Claims with at least one actor lacking both identity and text.
    pub claims_with_unknown_actor: u32,
    /// Claims with at least one actor whose identity key is unresolved.
    pub claims_with_unresolved_identity: u32,
    /// Claims with no observed weapon.
    pub claims_with_unknown_weapon: u32,
    /// Raw observations excluded by the causal observation-time cutoff.
    pub excluded_future_claims: u32,
    /// Source labels represented in the view (sorted).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}

/// Causal, per-round compiled view consumed by later unified evidence updates.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    /// Contract version.
    pub contract_version: String,
    /// Compiler version.
    pub compiler_version: String,
    /// Round compiled.
    pub round: u32,
    /// Inclusive causal observation-time cutoff used for this view.
    pub as_of_ms: u64,
    /// Always true: only observations at/before `as_of_ms` were included.
    pub causal: bool,
    /// Compiled kill claims in deterministic order.
    #[serde(default)]
    pub claims: Vec<KillClaim>,
    /// Conflicts/discrepancies preserved instead of silently overwriting.
    #[serde(default)]
    pub conflicts: Vec<EvidenceConflict>,
    /// Coverage counters.
    pub coverage: EvidenceCoverage,
    /// Overall assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// In-memory evidence-compiler accumulator (pure, deterministic).
#[derive(Clone, Debug, Default)]
pub struct EvidenceCompiler {
    pending: Vec<PendingKillClaim>,
    next_seq: u64,
}

#[derive(Clone, Debug)]
struct PendingKillClaim {
    seq: u64,
    claim: KillClaim,
}

impl EvidenceCompiler {
    /// Create an empty compiler.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of raw pending kill observations ingested so far.
    pub fn pending_kill_count(&self) -> usize {
        self.pending.len()
    }

    /// Ingest passive vision/OCR observations, preserving all available kill
    /// fields (assists, modifier flags, weapon icon confidence, raw text,
    /// frame/capture timing and phase context).
    pub fn ingest_vision_batch(
        &mut self,
        batch: &VisionObservationBatch,
        context: &EvidenceRoundContext,
    ) -> Result<usize, EvidenceCompileError> {
        batch
            .validate(&VisionValidationLimits::default())
            .map_err(|err| EvidenceCompileError::InvalidInput(err.to_string()))?;
        validate_context(context)?;
        let observed_at_ms = batch
            .frame
            .as_ref()
            .map(|frame| frame.captured_at_ms)
            .unwrap_or(batch.observed_at_ms);
        let observed_frame_id = batch.frame.as_ref().map(|frame| frame.id);
        let mut ingested = 0usize;
        for (index, observation) in batch.observations.iter().enumerate() {
            let VisionObservation::KillfeedKill {
                killer,
                victim,
                weapon,
                headshot,
                confidence,
                assists,
                killer_identity_key,
                victim_identity_key,
                assist_identity_keys,
                penetration,
                blinded,
                weapon_icon_confidence,
                raw_text,
            } = observation
            else {
                continue;
            };
            let confidence = safe_confidence(*confidence);
            let mut modifier_flags = BTreeMap::new();
            if let Some(value) = headshot {
                modifier_flags.insert("headshot".to_string(), *value);
            }
            if let Some(value) = penetration {
                modifier_flags.insert("penetration".to_string(), *value);
            }
            if let Some(value) = blinded {
                modifier_flags.insert("blinded".to_string(), *value);
            }
            let mut field_confidence = BTreeMap::new();
            if let Some(value) = weapon_icon_confidence {
                field_confidence.insert("weapon".to_string(), safe_confidence(*value));
            }
            let assist_count = assists.len().max(assist_identity_keys.len());
            let assisters: Vec<ClaimActor> = (0..assist_count)
                .map(|idx| {
                    ClaimActor::from_observation(
                        assist_identity_keys.get(idx).cloned(),
                        assists.get(idx).cloned(),
                        Some(confidence),
                    )
                })
                .collect();
            let claim = KillClaim {
                claim_id: String::new(),
                round: context.round,
                round_alternatives: normalize_alternatives(
                    &context.round_alternatives,
                    context.round,
                ),
                phase: context.phase.trim().to_string(),
                source: EvidenceSourceInfo {
                    source: Source::Vision,
                    producer: Some(batch.source.clone()),
                    model_version: None,
                },
                observation_window_ms: ClaimTimeWindow::at(observed_at_ms),
                event_window_ms: None,
                killer: ClaimActor::from_observation(
                    killer_identity_key.clone(),
                    killer.clone(),
                    Some(confidence),
                ),
                victim: ClaimActor::from_observation(
                    victim_identity_key.clone(),
                    victim.clone(),
                    Some(confidence),
                ),
                assisters,
                weapon: build_weapon_claim(weapon.clone(), *weapon_icon_confidence),
                modifier_flags,
                field_confidence,
                raw_text: raw_text.clone(),
                raw_evidence_ids: vec![format!("vision:{}:{}:{index}", batch.source, batch.seq)],
                sightings: 1,
                confidence,
                teamkill: None,
                suicide: None,
                unknowns: Vec::new(),
                assumptions: Vec::new(),
            };
            self.push_pending(claim, observed_at_ms, observed_frame_id);
            ingested += 1;
        }
        Ok(ingested)
    }

    /// Ingest normalized economy observations, preserving extended kill fields
    /// and batch timing/phase context. `round_alternatives` is applied to all
    /// kill claims in the batch.
    pub fn ingest_economy_batch(
        &mut self,
        batch: &EconomyObservationBatch,
        round_alternatives: &[u32],
    ) -> Result<usize, EvidenceCompileError> {
        batch
            .validate()
            .map_err(|err| EvidenceCompileError::InvalidInput(err.to_string()))?;
        let context = EvidenceRoundContext {
            round: batch.round,
            phase: batch.moment.clone(),
            round_alternatives: normalize_alternatives(round_alternatives, batch.round),
        };
        let mut ingested = 0usize;
        for (index, observation) in batch.observations.iter().enumerate() {
            let EconomyObservation::Kill(kill) = observation else {
                continue;
            };
            let observed_at_ms = kill.observed_at_ms.unwrap_or(batch.observed_at_ms);
            let claim = self.claim_from_normalized_kill(
                kill,
                batch,
                &context,
                observed_at_ms,
                format!("{}#kill{index}", batch.batch_id),
            );
            self.push_pending(claim, observed_at_ms, kill.observed_frame_id);
            ingested += 1;
        }
        Ok(ingested)
    }

    fn claim_from_normalized_kill(
        &self,
        kill: &KillObservation,
        batch: &EconomyObservationBatch,
        context: &EvidenceRoundContext,
        _observed_at_ms: u64,
        raw_id: String,
    ) -> KillClaim {
        let confidence = safe_confidence(kill.confidence);
        let phase = kill
            .moment
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(context.phase.trim())
            .to_string();
        let source = if kill.source == Source::Unknown {
            batch.source
        } else {
            kill.source
        };
        let producer = if batch.channel.trim().is_empty() {
            None
        } else {
            Some(batch.channel.clone())
        };
        let mut assisters = Vec::new();
        if kill.assister_id.is_some() || kill.assister_name.is_some() {
            assisters.push(ClaimActor::from_observation(
                kill.assister_id.clone(),
                kill.assister_name.clone(),
                Some(confidence),
            ));
        }
        for assist in &kill.assists {
            push_unique_assister(&mut assisters, assist, confidence);
        }
        let mut modifier_flags = kill.modifier_flags.clone();
        if let Some(headshot) = kill.headshot {
            modifier_flags
                .entry("headshot".to_string())
                .or_insert(headshot);
        }
        let mut field_confidence: BTreeMap<String, f32> = kill
            .field_confidence
            .iter()
            .map(|(key, value)| (key.clone(), safe_confidence(*value)))
            .collect();
        if let Some(value) = kill.weapon_icon_confidence {
            let sanitized = safe_confidence(value);
            field_confidence
                .entry("weapon".to_string())
                .and_modify(|existing| *existing = existing.max(sanitized))
                .or_insert(sanitized);
        }
        KillClaim {
            claim_id: String::new(),
            round: context.round,
            round_alternatives: context.round_alternatives.clone(),
            phase,
            source: EvidenceSourceInfo {
                source,
                producer,
                model_version: None,
            },
            observation_window_ms: ClaimTimeWindow::at(0),
            event_window_ms: None,
            killer: ClaimActor::from_observation(
                kill.attacker_id.clone(),
                kill.attacker_name.clone(),
                Some(confidence),
            )
            .with_side(kill.attacker_side),
            victim: ClaimActor::from_observation(
                kill.victim_id.clone(),
                kill.victim_name.clone(),
                Some(confidence),
            )
            .with_side(kill.victim_side),
            assisters,
            weapon: build_weapon_claim(kill.weapon.clone(), kill.weapon_icon_confidence),
            modifier_flags,
            field_confidence,
            raw_text: kill.raw_text.clone(),
            raw_evidence_ids: vec![raw_id],
            sightings: 1,
            confidence,
            teamkill: kill.teamkill,
            suicide: kill.suicide,
            unknowns: Vec::new(),
            assumptions: Vec::new(),
        }
    }

    fn push_pending(
        &mut self,
        mut claim: KillClaim,
        observed_at_ms: u64,
        _observed_frame_id: Option<u64>,
    ) {
        self.next_seq += 1;
        claim.observation_window_ms = ClaimTimeWindow::at(observed_at_ms);
        self.pending.push(PendingKillClaim {
            seq: self.next_seq,
            claim,
        });
    }

    /// Compile a causal view for `round` using only observations with
    /// `observed_at_ms <= as_of_ms`. Correlated duplicate sightings collapse
    /// into one claim with a union time window and max confidence (never
    /// multiplied); conflicts are preserved and reported.
    pub fn compile_round(&self, round: u32, as_of_ms: u64) -> EvidenceView {
        let mut eligible: Vec<&PendingKillClaim> = self
            .pending
            .iter()
            .filter(|pending| pending.claim.round == round)
            .collect();
        let excluded_future = eligible
            .iter()
            .filter(|pending| pending.claim.observation_window_ms.latest_ms > as_of_ms)
            .count() as u32;
        eligible.retain(|pending| pending.claim.observation_window_ms.latest_ms <= as_of_ms);
        eligible.sort_by(|left, right| {
            pending_sort_key(&left.claim, left.seq).cmp(&pending_sort_key(&right.claim, right.seq))
        });

        let mut claims: Vec<KillClaim> = Vec::new();
        for pending in eligible {
            let candidate = &pending.claim;
            let pair_key = (candidate.killer.match_key(), candidate.victim.match_key());
            let existing_idx = claims.iter().position(|existing| {
                let existing_pair = (existing.killer.match_key(), existing.victim.match_key());
                existing_pair == pair_key
                    && !pair_key.1.is_empty()
                    && weapons_compatible(existing.weapon.as_ref(), candidate.weapon.as_ref())
            });
            if let Some(index) = existing_idx {
                merge_duplicate_claim(&mut claims[index], candidate);
            } else {
                claims.push(candidate.clone());
            }
        }

        claims.sort_by(|left, right| claim_sort_key(left).cmp(&claim_sort_key(right)));
        for (index, claim) in claims.iter_mut().enumerate() {
            claim.claim_id = format!("r{round}:k{:03}", index + 1);
            recompute_unknowns(claim);
        }

        let mut conflicts = Vec::new();
        for claim in &claims {
            let killer_key = claim.killer.match_key();
            let victim_key = claim.victim.match_key();
            if !killer_key.is_empty() && killer_key == victim_key {
                conflicts.push(EvidenceConflict {
                    kind: "killer_victim_same_identity".to_string(),
                    claim_ids: vec![claim.claim_id.clone()],
                    subject_key: Some(victim_key.clone()),
                    message: "killer and victim resolve to the same identity; preserve as teamkill/suicide/OCR conflict".to_string(),
                });
            }
            for (assist_index, assister) in claim.assisters.iter().enumerate() {
                let assist_key = assister.match_key();
                if !assist_key.is_empty() && assist_key == killer_key {
                    conflicts.push(EvidenceConflict {
                        kind: "assist_matches_killer".to_string(),
                        claim_ids: vec![claim.claim_id.clone()],
                        subject_key: Some(assist_key.clone()),
                        message: format!(
                            "assister[{assist_index}] matches killer identity/text; assister is preserved separately and never collapsed into killer"
                        ),
                    });
                }
            }
        }
        let mut by_victim: BTreeMap<String, Vec<&KillClaim>> = BTreeMap::new();
        for claim in &claims {
            let victim_key = claim.victim.match_key();
            if !victim_key.is_empty() {
                by_victim.entry(victim_key).or_default().push(claim);
            }
        }
        for (victim_key, group) in &by_victim {
            if group.len() > 1 {
                let mut ids: Vec<String> =
                    group.iter().map(|claim| claim.claim_id.clone()).collect();
                ids.sort();
                conflicts.push(EvidenceConflict {
                    kind: "victim_multiple_kill_claims".to_string(),
                    claim_ids: ids,
                    subject_key: Some(victim_key.clone()),
                    message: format!(
                        "victim '{victim_key}' has {} distinct kill claims in round {round}; they are preserved as conflicting alternatives (possible different killer/weapon or missed death-delta)",
                        group.len()
                    ),
                });
            }
        }
        conflicts.sort_by(|left, right| {
            (
                left.kind.clone(),
                left.subject_key.clone(),
                left.claim_ids.clone(),
            )
                .cmp(&(
                    right.kind.clone(),
                    right.subject_key.clone(),
                    right.claim_ids.clone(),
                ))
        });

        let mut sources = BTreeSet::new();
        let mut sightings = 0u32;
        let mut claims_with_unknown_actor = 0u32;
        let mut claims_with_unresolved_identity = 0u32;
        let mut claims_with_unknown_weapon = 0u32;
        for claim in &claims {
            sources.insert(source_label(claim.source.source).to_string());
            sightings += claim.sightings;
            if claim.killer.is_unknown()
                || claim.victim.is_unknown()
                || claim.assisters.iter().any(ClaimActor::is_unknown)
            {
                claims_with_unknown_actor += 1;
            }
            let mut all_actors = std::iter::once(&claim.killer)
                .chain(std::iter::once(&claim.victim))
                .chain(claim.assisters.iter());
            if all_actors.any(|actor| actor.identity_key.is_none()) {
                claims_with_unresolved_identity += 1;
            }
            if claim
                .weapon
                .as_ref()
                .map(|weapon| weapon.match_key().is_empty())
                .unwrap_or(true)
            {
                claims_with_unknown_weapon += 1;
            }
        }
        let coverage = EvidenceCoverage {
            claims: claims.len() as u32,
            sightings,
            duplicate_sightings_collapsed: sightings.saturating_sub(claims.len() as u32),
            conflicts: conflicts.len() as u32,
            claims_with_unknown_actor,
            claims_with_unresolved_identity,
            claims_with_unknown_weapon,
            excluded_future_claims: excluded_future,
            sources: sources.into_iter().collect(),
        };
        EvidenceView {
            contract_version: EVIDENCE_CONTRACT_VERSION.to_string(),
            compiler_version: EVIDENCE_COMPILER_VERSION.to_string(),
            round,
            as_of_ms,
            causal: true,
            claims,
            conflicts,
            coverage,
            assumptions: vec![
                "causal view includes only observations with observed_at_ms <= as_of_ms".to_string(),
                "repeated correlated sightings collapse into one claim using max confidence (never multiplied)".to_string(),
                "assisters are preserved separately from the killer and never receive killer credit".to_string(),
                "missing identity/weapon remains explicitly unknown; no actor is invented".to_string(),
            ],
        }
    }
}

fn validate_context(context: &EvidenceRoundContext) -> Result<(), EvidenceCompileError> {
    if context.round == 0 {
        return Err(EvidenceCompileError::InvalidInput(
            "round must be >= 1".to_string(),
        ));
    }
    if context.phase.trim().is_empty() {
        return Err(EvidenceCompileError::InvalidInput(
            "phase must not be empty".to_string(),
        ));
    }
    if context.phase.chars().count() > 64 {
        return Err(EvidenceCompileError::InvalidInput(
            "phase must be <= 64 characters".to_string(),
        ));
    }
    Ok(())
}

fn normalize_alternatives(alternatives: &[u32], primary_round: u32) -> Vec<u32> {
    let mut values: Vec<u32> = alternatives
        .iter()
        .copied()
        .filter(|candidate| *candidate != primary_round)
        .collect();
    values.sort_unstable();
    values.dedup();
    values
}

fn safe_confidence(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Normalize a raw weapon/icon/demo/OCR label to the versioned rules key used
/// by `RuleTable::kill_award`, bridging legacy parser aliases (`m4a1_s`,
/// `usp_s`, `galil`, `dualberettas`, `c4`, ...) without touching vision code.
pub(crate) fn canonical_claim_weapon_key(raw: &str) -> String {
    let key = canonical_weapon_key(raw);
    match key.as_str() {
        "m4a1_s" => "m4a1_silencer".to_string(),
        "usp_s" => "usp_silencer".to_string(),
        "m4a4" => "m4a1".to_string(),
        "dualberettas" | "dual_berettas" => "elite".to_string(),
        "galil" | "galil_ar" => "galilar".to_string(),
        "cz75_auto" => "cz75a".to_string(),
        "c4" => "planted_c4".to_string(),
        "incendiary" => "incgrenade".to_string(),
        "desert_eagle" => "deagle".to_string(),
        "glock18" => "glock".to_string(),
        "mp5" => "mp5sd".to_string(),
        "sg553" => "sg556".to_string(),
        "high_explosive_grenade" => "hegrenade".to_string(),
        "smoke_grenade" => "smokegrenade".to_string(),
        _ => key,
    }
}

fn build_weapon_claim(raw: Option<String>, icon_confidence: Option<f32>) -> Option<WeaponClaim> {
    let raw = raw
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let canonical = raw.as_deref().and_then(|value| {
        let key = canonical_claim_weapon_key(value);
        if key.is_empty() {
            None
        } else {
            Some(key)
        }
    });
    if raw.is_none() && canonical.is_none() && icon_confidence.is_none() {
        return None;
    }
    Some(WeaponClaim {
        raw,
        canonical,
        icon_confidence: icon_confidence.map(safe_confidence),
        ambiguous: false,
    })
}

fn push_unique_assister(
    assisters: &mut Vec<ClaimActor>,
    assist: &KillAssisterObservation,
    confidence: f32,
) {
    let candidate = ClaimActor::from_observation(
        assist.player_id.clone(),
        assist.name.clone(),
        Some(confidence),
    );
    if candidate.is_unknown() {
        return;
    }
    let key = candidate.match_key();
    if !assisters
        .iter()
        .any(|existing| existing.match_key() == key && !key.is_empty())
    {
        assisters.push(candidate);
    }
}

fn weapons_compatible(left: Option<&WeaponClaim>, right: Option<&WeaponClaim>) -> bool {
    match (
        left.map(WeaponClaim::match_key).unwrap_or_default(),
        right.map(WeaponClaim::match_key).unwrap_or_default(),
    ) {
        (left_key, right_key) if left_key.is_empty() || right_key.is_empty() => true,
        (left_key, right_key) => left_key == right_key,
    }
}

fn pending_sort_key(claim: &KillClaim, seq: u64) -> (String, String, String, u64, String, u64) {
    (
        claim.victim.match_key(),
        claim.killer.match_key(),
        claim
            .weapon
            .as_ref()
            .map(WeaponClaim::match_key)
            .unwrap_or_default(),
        claim.observation_window_ms.earliest_ms,
        claim.phase.clone(),
        seq,
    )
}

fn claim_sort_key(claim: &KillClaim) -> (String, String, String, u64, String, String) {
    (
        claim.victim.match_key(),
        claim.killer.match_key(),
        claim
            .weapon
            .as_ref()
            .map(WeaponClaim::match_key)
            .unwrap_or_default(),
        claim.observation_window_ms.earliest_ms,
        claim.phase.clone(),
        claim.observation_window_ms.latest_ms.to_string(),
    )
}

fn merge_duplicate_claim(existing: &mut KillClaim, incoming: &KillClaim) {
    existing.sightings = existing.sightings.saturating_add(incoming.sightings);
    existing
        .observation_window_ms
        .merge(incoming.observation_window_ms);
    existing.confidence = existing.confidence.max(incoming.confidence);
    existing.killer.fill_missing_from(&incoming.killer);
    existing.victim.fill_missing_from(&incoming.victim);
    for assist in &incoming.assisters {
        let key = assist.match_key();
        if !existing
            .assisters
            .iter()
            .any(|candidate| candidate.match_key() == key && !key.is_empty())
        {
            existing.assisters.push(assist.clone());
        }
    }
    if existing.weapon.is_none() {
        existing.weapon = incoming.weapon.clone();
    } else if let (Some(existing_weapon), Some(incoming_weapon)) =
        (existing.weapon.as_mut(), incoming.weapon.as_ref())
    {
        if existing_weapon.match_key().is_empty() && !incoming_weapon.match_key().is_empty() {
            *existing_weapon = incoming_weapon.clone();
        } else {
            match (
                existing_weapon.icon_confidence,
                incoming_weapon.icon_confidence,
            ) {
                (Some(a), Some(b)) => existing_weapon.icon_confidence = Some(a.max(b)),
                (None, Some(b)) => existing_weapon.icon_confidence = Some(b),
                _ => {}
            }
            existing_weapon.ambiguous |= incoming_weapon.ambiguous;
        }
    }
    for (key, value) in &incoming.modifier_flags {
        existing
            .modifier_flags
            .entry(key.clone())
            .and_modify(|existing_value| *existing_value |= *value)
            .or_insert(*value);
    }
    for (key, value) in &incoming.field_confidence {
        existing
            .field_confidence
            .entry(key.clone())
            .and_modify(|existing_value| *existing_value = existing_value.max(*value))
            .or_insert(*value);
    }
    if existing.raw_text.is_none() && incoming.raw_text.is_some() {
        existing.raw_text = incoming.raw_text.clone();
    }
    for raw_id in &incoming.raw_evidence_ids {
        if !existing.raw_evidence_ids.contains(raw_id) {
            existing.raw_evidence_ids.push(raw_id.clone());
        }
    }
    existing.raw_evidence_ids.sort();
    for alternative in &incoming.round_alternatives {
        if !existing.round_alternatives.contains(alternative) {
            existing.round_alternatives.push(*alternative);
        }
    }
    existing.round_alternatives.sort_unstable();
    existing.teamkill = existing.teamkill.or(incoming.teamkill);
    existing.suicide = existing.suicide.or(incoming.suicide);
    if existing.source.source == Source::Unknown && incoming.source.source != Source::Unknown {
        existing.source = incoming.source.clone();
    }
}

fn recompute_unknowns(claim: &mut KillClaim) {
    let mut unknowns = Vec::new();
    let mut push = |value: &str| {
        if !unknowns.iter().any(|existing| existing == value) {
            unknowns.push(value.to_string());
        }
    };
    let suicide = claim.suicide == Some(true);
    for (label, actor) in [("killer", &claim.killer), ("victim", &claim.victim)] {
        if actor.is_unknown() {
            if label != "killer" || !suicide {
                push(&format!("{label}_unknown"));
            }
        } else if actor.identity_key.is_none() {
            push(&format!("{label}_identity_unresolved"));
        }
        if actor.ambiguous {
            push(&format!("{label}_ambiguous"));
        }
    }
    for (index, assist) in claim.assisters.iter().enumerate() {
        if assist.is_unknown() {
            push(&format!("assister{index}_unknown"));
        } else if assist.identity_key.is_none() {
            push(&format!("assister{index}_identity_unresolved"));
        }
        if assist.ambiguous {
            push(&format!("assister{index}_ambiguous"));
        }
    }
    if claim
        .weapon
        .as_ref()
        .map(|weapon| weapon.match_key().is_empty())
        .unwrap_or(true)
    {
        push("weapon_unknown");
    }
    if let Some(weapon) = claim.weapon.as_ref() {
        if weapon.ambiguous {
            push("weapon_ambiguous");
        }
    }
    if claim.killer.identity_key.is_some()
        && claim.killer.match_key() == claim.victim.match_key()
        && !claim.killer.match_key().is_empty()
    {
        push("killer_victim_same_identity");
    }
    claim.unknowns = unknowns;
}

fn source_label(source: Source) -> &'static str {
    match source {
        Source::Gsi => "gsi",
        Source::Manual => "manual",
        Source::Vision => "vision",
        Source::Inferred => "inferred",
        Source::Rules => "rules",
        Source::Unknown => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::economy_estimation::observations::{
        EconomyObservationBatch, KillAssisterObservation, KillObservation, MOMENT_LIVE,
    };
    use crate::core::vision::Frame;

    fn vision_batch(seq: u64, observed_at_ms: u64, frame: Option<Frame>) -> VisionObservationBatch {
        VisionObservationBatch {
            seq,
            observed_at_ms,
            source: "local-ocr".to_string(),
            confidence: 0.9,
            frame,
            observations: Vec::new(),
        }
    }

    fn kill_observation(
        killer: Option<&str>,
        victim: Option<&str>,
        weapon: Option<&str>,
    ) -> VisionObservation {
        VisionObservation::KillfeedKill {
            killer: killer.map(str::to_string),
            victim: victim.map(str::to_string),
            weapon: weapon.map(str::to_string),
            headshot: Some(true),
            confidence: 0.8,
            assists: vec!["carol".to_string()],
            killer_identity_key: killer.map(|name| format!("id-{name}")),
            victim_identity_key: victim.map(|name| format!("id-{name}")),
            assist_identity_keys: vec!["id-carol".to_string()],
            penetration: Some(true),
            blinded: None,
            weapon_icon_confidence: Some(0.77),
            raw_text: Some("alice + carol ak47 bob".to_string()),
        }
    }

    #[test]
    fn vision_batch_preserves_timing_assists_modifiers_and_confidence() {
        let mut compiler = EvidenceCompiler::new();
        let mut batch = vision_batch(
            1,
            10_500,
            Some(Frame {
                id: 42,
                captured_at_ms: 10_000,
                width: 1920,
                height: 1080,
            }),
        );
        batch.observations.push(kill_observation(
            Some("alice"),
            Some("bob"),
            Some("weapon_ak47"),
        ));
        let context = EvidenceRoundContext::new(7, MOMENT_LIVE).with_alternatives([6, 8, 7]);
        let ingested = compiler.ingest_vision_batch(&batch, &context).unwrap();
        assert_eq!(ingested, 1);
        let view = compiler.compile_round(7, 10_000);
        assert_eq!(view.claims.len(), 1);
        let claim = &view.claims[0];
        assert_eq!(claim.round, 7);
        assert_eq!(claim.phase, MOMENT_LIVE);
        assert_eq!(claim.round_alternatives, vec![6, 8]);
        // Frame capture time is preferred over later recognition/poll time.
        assert_eq!(claim.observation_window_ms.earliest_ms, 10_000);
        assert_eq!(claim.observation_window_ms.latest_ms, 10_000);
        assert_eq!(claim.source.producer.as_deref(), Some("local-ocr"));
        assert_eq!(claim.killer.identity_key.as_deref(), Some("id-alice"));
        assert_eq!(claim.victim.identity_key.as_deref(), Some("id-bob"));
        assert_eq!(claim.assisters.len(), 1);
        assert_eq!(claim.assisters[0].identity_key.as_deref(), Some("id-carol"));
        assert_eq!(claim.assisters[0].display_text.as_deref(), Some("carol"));
        let weapon = claim.weapon.as_ref().unwrap();
        assert_eq!(weapon.raw.as_deref(), Some("weapon_ak47"));
        assert_eq!(weapon.canonical.as_deref(), Some("ak47"));
        assert_eq!(weapon.icon_confidence, Some(0.77));
        assert_eq!(claim.modifier_flags.get("headshot"), Some(&true));
        assert_eq!(claim.modifier_flags.get("penetration"), Some(&true));
        assert!(!claim.modifier_flags.contains_key("blinded"));
        assert_eq!(claim.field_confidence.get("weapon"), Some(&0.77));
        assert_eq!(claim.raw_text.as_deref(), Some("alice + carol ak47 bob"));
        assert_eq!(claim.raw_evidence_ids.len(), 1);
        assert!(claim.unknowns.is_empty());
        assert_eq!(view.coverage.claims, 1);
        assert_eq!(view.coverage.sightings, 1);
        assert_eq!(view.coverage.sources, vec!["vision".to_string()]);
    }

    #[test]
    fn repeated_correlated_sightings_collapse_without_confidence_multiplication() {
        let mut compiler = EvidenceCompiler::new();
        for (seq, captured_at_ms, confidence) in [(1u64, 1000u64, 0.8f32), (2, 1500, 0.6)] {
            let mut batch = vision_batch(seq, captured_at_ms + 50, None);
            let mut kill = kill_observation(Some("alice"), Some("bob"), Some("ak47"));
            if let VisionObservation::KillfeedKill { confidence: c, .. } = &mut kill {
                *c = confidence;
            }
            batch.observations.push(kill);
            compiler
                .ingest_vision_batch(&batch, &EvidenceRoundContext::new(3, MOMENT_LIVE))
                .unwrap();
        }
        let view = compiler.compile_round(3, 2000);
        assert_eq!(view.claims.len(), 1);
        let claim = &view.claims[0];
        assert_eq!(claim.sightings, 2);
        assert_eq!(claim.observation_window_ms.earliest_ms, 1050);
        assert_eq!(claim.observation_window_ms.latest_ms, 1550);
        // Max confidence, never a product (0.48).
        assert!((claim.confidence - 0.8).abs() < 1e-6);
        assert_eq!(claim.raw_evidence_ids.len(), 2);
        assert_eq!(view.coverage.duplicate_sightings_collapsed, 1);
        assert!(view.conflicts.is_empty());
    }

    #[test]
    fn conflicting_kills_for_same_victim_are_preserved_and_flagged() {
        let mut compiler = EvidenceCompiler::new();
        let mut batch = vision_batch(1, 2000, None);
        batch
            .observations
            .push(kill_observation(Some("alice"), Some("bob"), Some("ak47")));
        batch
            .observations
            .push(kill_observation(Some("dave"), Some("bob"), Some("m4a1")));
        compiler
            .ingest_vision_batch(&batch, &EvidenceRoundContext::new(4, MOMENT_LIVE))
            .unwrap();
        let view = compiler.compile_round(4, 3000);
        assert_eq!(view.claims.len(), 2);
        assert_eq!(view.coverage.duplicate_sightings_collapsed, 0);
        let conflict = view
            .conflicts
            .iter()
            .find(|conflict| conflict.kind == "victim_multiple_kill_claims")
            .expect("victim conflict");
        assert_eq!(conflict.claim_ids.len(), 2);
        assert_eq!(conflict.subject_key.as_deref(), Some("id-bob"));
        assert_eq!(view.coverage.conflicts as usize, view.conflicts.len());
    }

    #[test]
    fn unknown_identity_and_assist_matching_killer_are_explicit() {
        let mut compiler = EvidenceCompiler::new();
        let mut batch = vision_batch(1, 1000, None);
        batch.observations.push(VisionObservation::KillfeedKill {
            killer: None,
            victim: Some("bob".to_string()),
            weapon: None,
            headshot: None,
            confidence: 0.4,
            assists: Vec::new(),
            killer_identity_key: None,
            victim_identity_key: None,
            assist_identity_keys: Vec::new(),
            penetration: None,
            blinded: None,
            weapon_icon_confidence: None,
            raw_text: None,
        });
        batch
            .observations
            .push(kill_observation(Some("alice"), Some("eve"), Some("ak47")));
        // Turn the second claim's assister into the same identity as the killer.
        if let VisionObservation::KillfeedKill {
            assist_identity_keys,
            assists,
            ..
        } = &mut batch.observations[1]
        {
            assist_identity_keys[0] = "id-alice".to_string();
            assists[0] = "alice".to_string();
        }
        compiler
            .ingest_vision_batch(&batch, &EvidenceRoundContext::new(5, MOMENT_LIVE))
            .unwrap();
        let view = compiler.compile_round(5, 2000);
        assert_eq!(view.claims.len(), 2);
        let unknown_victim_claim = view
            .claims
            .iter()
            .find(|claim| claim.victim.display_text.as_deref() == Some("bob"))
            .unwrap();
        assert!(unknown_victim_claim.killer.is_unknown());
        assert!(unknown_victim_claim
            .unknowns
            .iter()
            .any(|u| u == "killer_unknown"));
        assert!(unknown_victim_claim
            .unknowns
            .iter()
            .any(|u| u == "victim_identity_unresolved"));
        assert!(unknown_victim_claim
            .unknowns
            .iter()
            .any(|u| u == "weapon_unknown"));
        assert!(!unknown_victim_claim.killer.resolved);
        let assisted = view
            .claims
            .iter()
            .find(|claim| claim.victim.display_text.as_deref() == Some("eve"))
            .unwrap();
        // Assister remains a separate actor, never merged into the killer.
        assert_eq!(assisted.killer.match_key(), "id-alice");
        assert_eq!(assisted.assisters.len(), 1);
        assert_eq!(assisted.assisters[0].match_key(), "id-alice");
        assert!(view
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "assist_matches_killer"));
        assert_eq!(view.coverage.claims_with_unknown_actor, 1);
        assert_eq!(view.coverage.claims_with_unresolved_identity, 1);
        assert_eq!(view.coverage.claims_with_unknown_weapon, 1);
    }

    #[test]
    fn causal_cutoff_excludes_future_observations_deterministically() {
        let mut compiler = EvidenceCompiler::new();
        let mut early = vision_batch(1, 1000, None);
        early
            .observations
            .push(kill_observation(Some("alice"), Some("bob"), Some("ak47")));
        let mut late = vision_batch(2, 9000, None);
        late.observations
            .push(kill_observation(Some("alice"), Some("dave"), Some("ak47")));
        compiler
            .ingest_vision_batch(&early, &EvidenceRoundContext::new(2, MOMENT_LIVE))
            .unwrap();
        compiler
            .ingest_vision_batch(&late, &EvidenceRoundContext::new(2, MOMENT_LIVE))
            .unwrap();

        let view_at_1000 = compiler.compile_round(2, 1000);
        assert!(view_at_1000.causal);
        assert_eq!(view_at_1000.claims.len(), 1);
        assert_eq!(view_at_1000.coverage.excluded_future_claims, 1);
        assert_eq!(
            view_at_1000.claims[0].victim.display_text.as_deref(),
            Some("bob")
        );
        // Repeat compile is deterministic and future evidence never leaks in.
        assert_eq!(view_at_1000, compiler.compile_round(2, 1000));

        let view_at_9000 = compiler.compile_round(2, 9000);
        assert_eq!(view_at_9000.claims.len(), 2);
        assert_eq!(view_at_9000.coverage.excluded_future_claims, 0);
        let json = serde_json::to_value(&view_at_9000).unwrap();
        assert_eq!(json["contractVersion"], EVIDENCE_CONTRACT_VERSION);
        assert_eq!(json["claims"][0]["observationWindowMs"]["earliestMs"], 1000);
        let roundtrip: EvidenceView = serde_json::from_value(json).unwrap();
        assert_eq!(roundtrip, view_at_9000);
    }

    #[test]
    fn normalized_batch_preserves_extended_fields_and_multi_assists() {
        let batch = EconomyObservationBatch {
            batch_id: "kf-batch-1".to_string(),
            round: 8,
            moment: MOMENT_LIVE.to_string(),
            observed_at_ms: 5000,
            source: Source::Vision,
            channel: "killfeed".to_string(),
            confidence: 0.9,
            observations: vec![EconomyObservation::Kill(KillObservation {
                attacker_id: Some("id-alice".to_string()),
                victim_id: Some("id-bob".to_string()),
                victim_name: Some("bob".to_string()),
                assister_id: Some("id-carol".to_string()),
                assister_name: Some("carol".to_string()),
                assists: vec![
                    KillAssisterObservation {
                        player_id: Some("id-carol".to_string()),
                        name: Some("carol".to_string()),
                    },
                    KillAssisterObservation {
                        player_id: Some("id-erin".to_string()),
                        name: Some("erin".to_string()),
                    },
                ],
                weapon: Some("weapon_awp".to_string()),
                headshot: Some(true),
                modifier_flags: BTreeMap::from([
                    ("headshot".to_string(), true),
                    ("through_smoke".to_string(), true),
                ]),
                weapon_icon_confidence: Some(0.66),
                raw_text: Some("alice + carol + erin awp bob".to_string()),
                field_confidence: BTreeMap::from([("weapon".to_string(), 0.7)]),
                observed_at_ms: Some(4500),
                moment: Some("live".to_string()),
                source: Source::Vision,
                confidence: 0.83,
                ..Default::default()
            })],
        };
        let mut compiler = EvidenceCompiler::new();
        let ingested = compiler.ingest_economy_batch(&batch, &[7]).unwrap();
        assert_eq!(ingested, 1);
        let view = compiler.compile_round(8, 4500);
        assert_eq!(view.claims.len(), 1);
        let claim = &view.claims[0];
        assert_eq!(claim.round_alternatives, vec![7]);
        assert_eq!(claim.observation_window_ms.earliest_ms, 4500);
        assert_eq!(claim.assisters.len(), 2);
        assert_eq!(claim.assisters[0].identity_key.as_deref(), Some("id-carol"));
        assert_eq!(claim.assisters[1].display_text.as_deref(), Some("erin"));
        assert_eq!(claim.killer.match_key(), "id-alice");
        // Assisters are never merged into the killer.
        assert!(!claim
            .assisters
            .iter()
            .any(|assist| assist.match_key() == claim.killer.match_key()));
        assert_eq!(claim.modifier_flags.get("through_smoke"), Some(&true));
        assert_eq!(
            claim.weapon.as_ref().unwrap().canonical.as_deref(),
            Some("awp")
        );
        assert_eq!(claim.weapon.as_ref().unwrap().icon_confidence, Some(0.66));
        assert_eq!(claim.field_confidence.get("weapon"), Some(&0.7));
        assert!((claim.confidence - 0.83).abs() < 1e-6);
        assert_eq!(
            claim.raw_text.as_deref(),
            Some("alice + carol + erin awp bob")
        );
        // Future cutoff excludes it.
        let earlier = compiler.compile_round(8, 4499);
        assert!(earlier.claims.is_empty());
        assert_eq!(earlier.coverage.excluded_future_claims, 1);
    }

    #[test]
    fn invalid_context_and_batch_are_rejected() {
        let compiler_batch = vision_batch(1, 1000, None);
        let mut compiler = EvidenceCompiler::new();
        let err = compiler
            .ingest_vision_batch(&compiler_batch, &EvidenceRoundContext::new(0, "live"))
            .unwrap_err();
        assert!(matches!(err, EvidenceCompileError::InvalidInput(_)));
        let err = compiler
            .ingest_vision_batch(&compiler_batch, &EvidenceRoundContext::new(1, "  "))
            .unwrap_err();
        assert!(matches!(err, EvidenceCompileError::InvalidInput(_)));
        let bad_batch = vision_batch(2, 1000, None);
        let mut bad_batch = bad_batch;
        bad_batch.source = String::new();
        let err = compiler
            .ingest_vision_batch(&bad_batch, &EvidenceRoundContext::new(1, "live"))
            .unwrap_err();
        assert!(matches!(err, EvidenceCompileError::InvalidInput(_)));
    }
}
