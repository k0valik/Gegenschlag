//! Extensible offline evaluation harness for the unified team+player economy
//! estimator.
//!
//! Layers:
//! - [`corpus`]: local demo/ground-truth discovery, deterministic selection,
//!   fingerprint-based cache index and explicit extraction wrapper invocation.
//! - [`model`]: ground-truth fixture schema, causal observable-frame derivation
//!   and evidence regimes (including explicitly-marked oracle regimes).
//! - [`predictions`]: unified prediction record schema, baseline runner
//!   (existing expert → unified assembler) and truth/prediction event prep.
//! - [`metrics`]: additive metric accumulators (numeric band error/coverage,
//!   buy-tag/posture classification/calibration, coverage, coherence).
//! - [`harness`]: streaming orchestration, slices, leave-one-out hooks,
//!   baseline comparison and report assembly.
//! - [`report`]: deterministic JSON/CSV/human-summary writers (explicit paths
//!   only; no default writes).
//! - [`self_test`]: synthetic/redacted self-tests (`--self-test`) that need no
//!   raw demos or data.
//!
//! The production/live sidecar never calls this module; offline reports and
//! prediction JSONL are only written to explicit paths (normally under the
//! gitignored `eval/` directory). Core evaluation functions are pure/in-memory.

pub mod calibration;
pub mod corpus;
pub mod harness;
pub mod metrics;
pub mod model;
pub mod predictions;
pub mod report;
pub mod review;
pub mod self_test;
pub mod vision_prepass;

pub use calibration::derive_calibration_from_report;
pub use corpus::{
    discover_corpus, load_ground_truth, DemoCandidate, DemoFingerprint, DiscoveryOptions,
    DiscoveryResult, DiscoveryStats, CACHE_EXTRACTOR_VERSION, CACHE_INDEX_SCHEMA,
};
pub use harness::{run_evaluation, EvalOptions, EvalOutput, HARNESS_VERSION};
pub use metrics::{
    ClassEvent, ClassKind, ClassSummary, CoherenceEvent, CoherenceSummary, CoverageEvent,
    CoverageSummary, MetricsAcc, NumericEvent, NumericSummary, RecordEvents, Scope, ScopeMetrics,
    SliceReport, TeamPlayerMetricEvent,
};
pub use model::{
    build_side_frames, parse_regime, GroundTruthDoc, RegimeSpec, RoundFrames,
    OBSERVABLE_DERIVATION_VERSION,
};
pub use predictions::{
    prepare_record_events, strategy_context_for, BaselineRunner, EvalPredictionRecord,
    EvalPredictorKind, BASELINE_PREDICTOR_PREFIX, JOINT_PREDICTOR_LABEL, MIXTURE_PREDICTOR_LABEL,
    PREDICTION_SCHEMA,
};
pub use report::{
    render_summary, write_classes_csv, write_metrics_csv, write_report_json, write_summary,
    EvalReport, SelfTestCheck, SelfTestSummary, REPORT_SCHEMA,
};
pub use review::{
    build_round_review, build_round_review_with_vision_prepass, ReviewWriter, RoundReviewRecord,
    DEFAULT_REVIEW_TOP, REVIEW_MARKDOWN_FILE, REVIEW_ROUNDS_FILE, REVIEW_SCHEMA,
};
pub use self_test::run_self_test;
pub use vision_prepass::{
    combine_prepass, killfeed_prepass, scoreboard_prepass, VisionPrepassSummary,
    VISION_PREPASS_SCHEMA,
};
