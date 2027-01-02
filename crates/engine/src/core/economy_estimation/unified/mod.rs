//! Unified team + player economy estimate contract and deterministic baseline.
//!
//! This module is the narrow first stage toward the unified estimator in
//! `docs/plan/15-economy-estimator-unification.md` and EXTENSIBLE-010. It
//! defines a versioned scoreboard-like output contract (one row per player
//! plus a coherent team summary) and a deterministic baseline assembler over
//! existing expert outputs, rules and normalized observations. Existing
//! estimators are left intact and remain provisional experts; no runtime,
//! protocol, UI or vision code is changed by this module.

pub mod assembler;
pub mod band;
pub mod calibration;
pub mod coherence;
pub mod contract;
pub mod ensemble;
pub mod evidence;
pub mod evidence_factors;
pub mod forecast;
pub mod joint;
pub mod segmentation_adapter;
pub use assembler::{
    assemble_unified_baseline, assemble_unified_baseline_with_evidence, unknown_posture_for,
    UnifiedAssembleInput,
};
pub use band::{
    derive_posture_from_metric, derive_posture_from_samples, derive_subject_posture,
    CapabilityThresholds, PosturePolicy,
};
pub use calibration::{
    CalibrationSampleCounts, UnifiedBandCalibration, UNIFIED_BAND_CALIBRATION_SCHEMA,
    UNIFIED_BAND_CALIBRATION_VERSION,
};
pub use contract::{
    PostureBand, PostureLabel, UnifiedAssemblerConfig, UnifiedConflict, UnifiedCoverage,
    UnifiedDiagnostics, UnifiedEconomyEstimate, UnifiedPlayerRow, UnifiedTeamSummary,
    UnifiedVersions, POSTURE_CANNOT_BUY, POSTURE_COULD_BUY, POSTURE_HAS_TO_FORCE, POSTURE_UNKNOWN,
    UNIFIED_BAND_POLICY_VERSION, UNIFIED_BASELINE_METHOD, UNIFIED_CONTRACT_VERSION,
    UNIFIED_ESTIMATOR_VERSION,
};
pub use ensemble::{
    base_expert_weights, blend_expert_estimates, context_expert_weights, expert_contributions,
    ExpertContribution, MixtureContext, UNIFIED_MIXTURE_METHOD, UNIFIED_MIXTURE_STRATEGY_ID,
    UNIFIED_MIXTURE_VERSION,
};
pub use evidence::{
    ClaimActor, ClaimIdentityCandidate, ClaimTimeWindow, EvidenceCompileError, EvidenceCompiler,
    EvidenceConflict, EvidenceCoverage, EvidenceRoundContext, EvidenceSourceInfo, EvidenceView,
    KillClaim, WeaponClaim, EVIDENCE_COMPILER_VERSION, EVIDENCE_CONTRACT_VERSION,
};
pub use evidence_factors::{
    derive_kill_evidence_factors, KillClaimFactor, KillEvidenceFactors, KillRewardFactor,
    KillRewardStatus, KillerWeaponUseFactor, PersonalSaveStatus, VictimDeathFactor,
    EVIDENCE_FACTORS_VERSION,
};
pub use forecast::build_joint_forecast_samples;
pub use joint::{
    assemble_unified_posterior, assemble_unified_posterior_with_evidence,
    assemble_unified_posterior_with_samples, compile_scoreboard_brackets,
    economy_estimate_from_unified, project_player_metrics, split_unknown_total,
    JointPosteriorConfig, JointPosteriorSample, JointPosteriorSlotSample, ScoreboardBracket,
    ScoreboardBracketRow, ScoreboardCompilation, SCOREBOARD_BRACKET_VERSION, UNIFIED_JOINT_METHOD,
    UNIFIED_JOINT_SEED, UNIFIED_JOINT_VERSION,
};
