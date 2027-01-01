//! Streaming evaluation harness orchestration: discovery → causal observations
//! / external predictions → metric events → overall/slice/leave-out reports.
//!
//! Memory is bounded per demo (one ground-truth doc and its frames at a time);
//! ground truth is streamed from the local cache and predictions can be
//! streamed out to an explicit JSONL path.

use super::corpus::{
    discover_corpus, load_ground_truth, sanitize_slug, DemoCandidate, DiscoveryOptions,
};
use super::metrics::{ClassSummary, MetricsAcc, NumericSummary, RecordEvents, SliceReport};
use super::model::{
    build_side_frames, parse_regime, GroundTruthDoc, GroundTruthRound, PovInfo, RegimeSpec,
};
use super::predictions::{
    prepare_record_events, strategy_context_for, BaselineRunner, EvalPredictionRecord,
    EvalPredictorKind, BASELINE_PREDICTOR_PREFIX, JOINT_PREDICTOR_LABEL, MIXTURE_PREDICTOR_LABEL,
    PREDICTION_SCHEMA,
};
use super::report::{
    ComparisonSummary, EvalReport, InputsSummary, LeaveOutReport, MetricDelta, MetricsSummary,
    SelectionSummary, VersionsSummary, REPORT_SCHEMA,
};
use super::review::{build_round_review, ReviewWriter};
use crate::core::calibration::EconomyModel;
use crate::core::economy_estimation::strategies::StrategyRegistry;
use crate::core::economy_estimation::unified::{
    UnifiedAssemblerConfig, UNIFIED_BAND_POLICY_VERSION, UNIFIED_CONTRACT_VERSION,
    UNIFIED_ESTIMATOR_VERSION, UNIFIED_JOINT_VERSION,
};
use crate::core::rules::Side;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

/// Version label for this evaluation harness implementation.
pub const HARNESS_VERSION: &str = "unified-economy-eval-harness-2025.12.1";

/// Canonical prediction record key.
pub type PredictionKey = (String, u32, Side, String, String);

/// Harness run options (constructed by the thin CLI).
#[derive(Clone, Debug)]
pub struct EvalOptions {
    /// Repository root for defaults/scripts.
    pub repo_root: PathBuf,
    /// Discovery/cache options.
    pub discovery: DiscoveryOptions,
    /// Evidence regimes in deterministic order (baseline mode).
    pub regimes: Vec<RegimeSpec>,
    /// Existing registered expert strategy id (baseline mode).
    pub expert: String,
    /// Predictor pipeline (`baseline`/`unified-mixture`/`unified-joint`).
    pub predictor_kind: EvalPredictorKind,
    /// Particle count passed to particle experts.
    pub particles: usize,
    /// Optional explicit predictions JSONL input (evaluated instead of baseline).
    pub predictions_input: Option<PathBuf>,
    /// Optional explicit predictions JSONL output while running baseline.
    pub predictions_out: Option<PathBuf>,
    /// Optional baseline predictions JSONL for comparison metrics.
    pub baseline_predictions: Option<PathBuf>,
    /// Optional leave-one-out dimension (`demo`/`map`/`session`).
    pub leave_out: Option<String>,
    /// Default roster size for truth posture reference and coverage.
    pub default_roster_size: u32,
    /// Optional explicit semantic-review output directory (`rounds.jsonl` + `review.md`).
    pub review_out: Option<PathBuf>,
    /// Maximum detailed discrepancy records rendered in `review.md` (`0` = all).
    pub review_top: usize,
}

/// Harness result bundle.
#[derive(Clone, Debug)]
pub struct EvalOutput {
    /// Machine-readable report.
    pub report: EvalReport,
    /// Deterministic human-readable summary.
    pub summary: String,
    /// Non-fatal warnings.
    pub warnings: Vec<String>,
    /// Validation/input errors (non-empty => nonzero exit in CLI).
    pub errors: Vec<String>,
    /// Number of prediction records evaluated.
    pub records_evaluated: u64,
    /// Whether predictions JSONL was written.
    pub predictions_written: bool,
    /// Whether semantic review output (`rounds.jsonl` + `review.md`) was written.
    pub review_written: bool,
}

fn slice_dimensions() -> &'static [&'static str] {
    &[
        "side",
        "evidenceRegime",
        "map",
        "session",
        "roundBucket",
        "rosterCompleteness",
        "povRelation",
        "demo",
    ]
}

fn slice_keys(
    record: &EvalPredictionRecord,
    doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    default_roster_size: u32,
) -> Vec<(&'static str, String)> {
    let unified = &record.unified;
    let roster_size = if unified.coverage.roster_size > 0 {
        unified.coverage.roster_size
    } else {
        default_roster_size.max(1)
    };
    let complete = unified.unknown_slots == 0 && unified.players.len() as u32 == roster_size.max(1);
    let demo_key = if record.demo_slug.trim().is_empty() {
        sanitize_slug(&record.demo)
    } else {
        record.demo_slug.clone()
    };
    let map = record
        .map
        .clone()
        .or_else(|| doc.demo.map.clone())
        .unwrap_or_else(|| "unknown".to_string());
    let session = record
        .session
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| demo_key.clone());
    let regime = if record.evidence_regime.trim().is_empty() {
        "unknown".to_string()
    } else {
        record.evidence_regime.clone()
    };
    let bucket = crate::core::enemy_economy::behavior::round_bucket(
        record.round,
        round.expected_start_money,
    )
    .to_string();
    let pov_relation = record
        .pov_relation
        .clone()
        .unwrap_or_else(|| "neutral".to_string());
    vec![
        ("side", record.side.as_str().to_string()),
        ("evidenceRegime", regime),
        ("map", map),
        ("session", session),
        ("roundBucket", bucket),
        (
            "rosterCompleteness",
            if complete { "complete" } else { "partial" }.to_string(),
        ),
        ("povRelation", pov_relation),
        ("demo", demo_key),
    ]
}

fn apply_record_to_state(
    overall: &mut MetricsAcc,
    slices: &mut BTreeMap<String, BTreeMap<String, MetricsAcc>>,
    keys: &[(&'static str, String)],
    events: &RecordEvents,
) {
    overall.apply_record(events);
    for (dimension, key) in keys {
        slices
            .entry((*dimension).to_string())
            .or_default()
            .entry(key.clone())
            .or_insert_with(|| MetricsAcc::new(false))
            .apply_record(events);
    }
}

fn load_candidate_doc(candidate: &DemoCandidate) -> Result<GroundTruthDoc, String> {
    load_ground_truth(&candidate.ground_truth_path)
}

struct CandidateLookup {
    by_slug: BTreeMap<String, DemoCandidate>,
    by_demo: BTreeMap<String, String>,
    ground_truth_dir: PathBuf,
}

impl CandidateLookup {
    fn new(candidates: &[DemoCandidate], ground_truth_dir: &Path) -> Self {
        let mut by_slug = BTreeMap::new();
        let mut by_demo = BTreeMap::new();
        for candidate in candidates {
            by_demo.insert(candidate.demo.clone(), candidate.slug.clone());
            by_slug.insert(candidate.slug.clone(), candidate.clone());
        }
        Self {
            by_slug,
            by_demo,
            ground_truth_dir: ground_truth_dir.to_path_buf(),
        }
    }

    fn resolve(
        &self,
        record: &EvalPredictionRecord,
    ) -> Result<(String, Option<DemoCandidate>, PathBuf), String> {
        let slug = if !record.demo_slug.trim().is_empty() {
            record.demo_slug.clone()
        } else if let Some(found) = self.by_demo.get(&record.demo) {
            found.clone()
        } else {
            sanitize_slug(&record.demo)
        };
        if let Some(candidate) = self.by_slug.get(&slug) {
            return Ok((
                slug,
                Some(candidate.clone()),
                candidate.ground_truth_path.clone(),
            ));
        }
        let path = self.ground_truth_dir.join(format!("{slug}.json"));
        if path.is_file() {
            Ok((slug, None, path))
        } else {
            Err(format!(
                "prediction references demo '{}' / slug '{}' but no ground truth was found",
                record.demo, slug
            ))
        }
    }
}

fn fill_record_metadata(
    record: &mut EvalPredictionRecord,
    slug: &str,
    candidate: Option<&DemoCandidate>,
    doc: &GroundTruthDoc,
) {
    if record.demo_slug.trim().is_empty() {
        record.demo_slug = slug.to_string();
    }
    if record.demo.trim().is_empty() {
        record.demo = candidate
            .map(|candidate| candidate.demo.clone())
            .or_else(|| doc.demo.file.clone())
            .unwrap_or_else(|| format!("{slug}.dem"));
    }
    if record.map.is_none() {
        record.map = candidate
            .and_then(|candidate| candidate.map.clone())
            .or_else(|| doc.demo.map.clone());
    }
    if record.session.is_none() {
        record.session = candidate.map(|candidate| candidate.session.clone());
    }
    if record.predictor.trim().is_empty() {
        record.predictor = "external".to_string();
    }
    if record.phase.trim().is_empty() {
        record.phase = "freeze_end".to_string();
    }
}

fn evaluate_prediction_jsonl(
    path: &Path,
    lookup: &CandidateLookup,
    model: &EconomyModel,
    default_roster_size: u32,
    mut slices: Option<&mut BTreeMap<String, BTreeMap<String, MetricsAcc>>>,
) -> Result<(MetricsAcc, u64, BTreeSet<PredictionKey>, u64), String> {
    let file = File::open(path).map_err(|err| format!("open {}: {err}", path.display()))?;
    let reader = BufReader::new(file);
    let mut overall = MetricsAcc::new(true);
    let mut keys = BTreeSet::new();
    let mut duplicate_keys = 0u64;
    let mut records = 0u64;
    let mut last_slug: Option<String> = None;
    let mut last_doc: Option<GroundTruthDoc> = None;
    let mut last_candidate: Option<DemoCandidate> = None;
    for (line_index, line) in reader.lines().enumerate() {
        let line =
            line.map_err(|err| format!("read {} line {}: {err}", path.display(), line_index + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let mut record: EvalPredictionRecord = serde_json::from_str(&line)
            .map_err(|err| format!("parse {} line {}: {err}", path.display(), line_index + 1))?;
        let (slug, candidate, gt_path) = lookup.resolve(&record)?;
        if last_slug.as_deref() != Some(slug.as_str()) {
            let doc = load_ground_truth(&gt_path)?;
            last_slug = Some(slug.clone());
            last_doc = Some(doc);
            last_candidate = candidate;
        }
        let doc = last_doc.as_ref().expect("doc loaded");
        fill_record_metadata(&mut record, &slug, last_candidate.as_ref(), doc);
        let Some(round) = doc.round(record.round) else {
            return Err(format!(
                "prediction {} line {} references round {} not present in ground truth",
                path.display(),
                line_index + 1,
                record.round
            ));
        };
        let events = prepare_record_events(&record, doc, round, model, default_roster_size)?;
        let key = record.key();
        if !keys.insert(key) {
            duplicate_keys += 1;
        }
        let keys_for_record = slice_keys(&record, doc, round, default_roster_size);
        if let Some(slices) = slices.as_deref_mut() {
            apply_record_to_state(&mut overall, slices, &keys_for_record, &events);
        } else {
            overall.apply_record(&events);
        }
        records += 1;
    }
    Ok((overall, records, keys, duplicate_keys))
}

fn metric_delta(primary: Option<f64>, baseline: Option<f64>, pn: u64, bn: u64) -> MetricDelta {
    MetricDelta {
        primary,
        baseline,
        delta: match (primary, baseline) {
            (Some(a), Some(b)) => Some(super::metrics::round4(a - b)),
            _ => None,
        },
        primary_n: pn,
        baseline_n: bn,
    }
}

fn compare_numeric(
    primary: &BTreeMap<String, NumericSummary>,
    baseline: &BTreeMap<String, NumericSummary>,
) -> BTreeMap<String, MetricDelta> {
    let mut keys: BTreeSet<String> = primary.keys().cloned().collect();
    keys.extend(baseline.keys().cloned());
    let mut out = BTreeMap::new();
    for metric in keys {
        let p = primary.get(&metric);
        let b = baseline.get(&metric);
        let pn = p.map(|s| s.n).unwrap_or(0);
        let bn = b.map(|s| s.n).unwrap_or(0);
        out.insert(
            format!("{metric}.mae"),
            metric_delta(
                p.and_then(|s| s.mae),
                b.and_then(|s| s.mae),
                p.map(|s| s.point_count).unwrap_or(0),
                b.map(|s| s.point_count).unwrap_or(0),
            ),
        );
        out.insert(
            format!("{metric}.bias"),
            metric_delta(
                p.and_then(|s| s.bias),
                b.and_then(|s| s.bias),
                p.map(|s| s.point_count).unwrap_or(0),
                b.map(|s| s.point_count).unwrap_or(0),
            ),
        );
        out.insert(
            format!("{metric}.intervalCoverage"),
            metric_delta(
                p.and_then(|s| s.interval_coverage),
                b.and_then(|s| s.interval_coverage),
                p.map(|s| s.band_count).unwrap_or(0),
                b.map(|s| s.band_count).unwrap_or(0),
            ),
        );
        let _ = (pn, bn);
    }
    out
}

fn compare_class_delta(
    primary: &ClassSummary,
    baseline: &ClassSummary,
    key_prefix: &str,
) -> BTreeMap<String, MetricDelta> {
    let mut out = BTreeMap::new();
    out.insert(
        format!("{key_prefix}.accuracy"),
        metric_delta(
            primary.accuracy,
            baseline.accuracy,
            primary.evaluated,
            baseline.evaluated,
        ),
    );
    out.insert(
        format!("{key_prefix}.brier"),
        metric_delta(
            primary.brier,
            baseline.brier,
            primary.dist_scored,
            baseline.dist_scored,
        ),
    );
    out.insert(
        format!("{key_prefix}.ece"),
        metric_delta(
            primary.ece,
            baseline.ece,
            primary.dist_scored,
            baseline.dist_scored,
        ),
    );
    out
}

fn build_comparison(
    baseline_path: &Path,
    lookup: &CandidateLookup,
    model: &EconomyModel,
    default_roster_size: u32,
    primary: &SliceReport,
    primary_keys: &BTreeSet<PredictionKey>,
) -> Result<ComparisonSummary, String> {
    let (baseline_acc, baseline_records, baseline_keys, baseline_duplicates) =
        evaluate_prediction_jsonl(baseline_path, lookup, model, default_roster_size, None)?;
    let baseline_report = baseline_acc.summarize(baseline_duplicates);
    let overlapping = primary_keys.intersection(&baseline_keys).count() as u64;
    let mut team_delta = compare_numeric(&primary.team.numeric, &baseline_report.team.numeric);
    team_delta.extend(compare_class_delta(
        &primary.team.buy_tag,
        &baseline_report.team.buy_tag,
        "teamBuyTag",
    ));
    team_delta.extend(compare_class_delta(
        &primary.team.posture,
        &baseline_report.team.posture,
        "teamPosture",
    ));
    let mut player_delta =
        compare_numeric(&primary.player.numeric, &baseline_report.player.numeric);
    player_delta.extend(compare_class_delta(
        &primary.player.buy_tag,
        &baseline_report.player.buy_tag,
        "playerBuyTag",
    ));
    player_delta.extend(compare_class_delta(
        &primary.player.posture,
        &baseline_report.player.posture,
        "playerPosture",
    ));
    let team_buy = metric_delta(
        primary.team.buy_tag.accuracy,
        baseline_report.team.buy_tag.accuracy,
        primary.team.buy_tag.evaluated,
        baseline_report.team.buy_tag.evaluated,
    );
    let player_buy = metric_delta(
        primary.player.buy_tag.accuracy,
        baseline_report.player.buy_tag.accuracy,
        primary.player.buy_tag.evaluated,
        baseline_report.player.buy_tag.evaluated,
    );
    let team_posture = metric_delta(
        primary.team.posture.accuracy,
        baseline_report.team.posture.accuracy,
        primary.team.posture.evaluated,
        baseline_report.team.posture.evaluated,
    );
    let player_posture = metric_delta(
        primary.player.posture.accuracy,
        baseline_report.player.posture.accuracy,
        primary.player.posture.evaluated,
        baseline_report.player.posture.evaluated,
    );
    Ok(ComparisonSummary {
        baseline_predictions: baseline_path.display().to_string(),
        baseline_records,
        overlapping_record_keys: overlapping,
        baseline: baseline_report,
        team_numeric_delta: team_delta,
        player_numeric_delta: player_delta,
        team_buy_tag_delta: Some(team_buy),
        player_buy_tag_delta: Some(player_buy),
        team_posture_delta: Some(team_posture),
        player_posture_delta: Some(player_posture),
    })
}

fn build_leave_out(
    by: &str,
    overall: &MetricsAcc,
    slices_acc: &BTreeMap<String, BTreeMap<String, MetricsAcc>>,
) -> LeaveOutReport {
    let mut folds = BTreeMap::new();
    if let Some(groups) = slices_acc.get(by) {
        for (group, acc) in groups {
            folds.insert(group.clone(), overall.subtract(acc).summarize(0));
        }
    }
    LeaveOutReport {
        by: by.to_string(),
        folds,
        note: "Exact additive subtraction folds; non-additive medianAbsError is omitted/null on folds; duplicate record keys are global-only.".to_string(),
    }
}

/// Run the evaluation harness. Read-only/self-test modes are controlled by the
/// caller via `discovery.read_only`; report/cache writes happen only for
/// explicit paths.
pub fn run_evaluation(options: &EvalOptions) -> Result<EvalOutput, String> {
    if let Some(dim) = options.leave_out.as_deref() {
        if !matches!(dim, "demo" | "map" | "session") {
            return Err(format!(
                "invalid --leave-out '{dim}' (expected demo, map, session or none)"
            ));
        }
    }
    for regime in &options.regimes {
        if parse_regime(&regime.name).is_err() {
            return Err(format!("invalid evidence regime '{}'", regime.name));
        }
    }
    let model = EconomyModel::builtin();
    let registry = StrategyRegistry::builtin();
    let context = strategy_context_for(&model);
    let discovery = discover_corpus(&options.discovery)?;
    let mut warnings = discovery.warnings.clone();
    let mut errors = discovery.errors.clone();
    if let Some(dim) = options.leave_out.as_deref() {
        let expected = match dim {
            "demo" => "demo",
            "map" => "map",
            "session" => "session",
            _ => "",
        };
        if !slice_dimensions().contains(&expected) {
            errors.push(format!("internal: leave-out dimension {dim} not available"));
        }
    }
    let lookup = CandidateLookup::new(&discovery.candidates, &discovery.ground_truth_dir);
    let mut overall = MetricsAcc::new(true);
    let mut slices_acc: BTreeMap<String, BTreeMap<String, MetricsAcc>> = BTreeMap::new();
    let mut seen_keys: BTreeSet<PredictionKey> = BTreeSet::new();
    let mut duplicate_keys = 0u64;
    let mut records_evaluated = 0u64;
    let mut predictions_written = false;
    let default_roster_size = options.default_roster_size.max(1);
    let mut review_writer: Option<ReviewWriter> = None;
    if let Some(review_dir) = options.review_out.as_deref() {
        if options.discovery.read_only {
            warnings.push(format!(
                "review-out {} not written in read-only/dry-run/validate mode",
                review_dir.display()
            ));
        } else {
            review_writer = Some(ReviewWriter::create(review_dir, options.review_top)?);
        }
    }
    let mut review_written = false;

    if let Some(input_path) = options.predictions_input.as_deref() {
        let file = File::open(input_path)
            .map_err(|err| format!("open predictions {}: {err}", input_path.display()))?;
        let reader = BufReader::new(file);
        let mut last_slug: Option<String> = None;
        let mut last_doc: Option<GroundTruthDoc> = None;
        let mut last_candidate: Option<DemoCandidate> = None;
        for (line_index, line) in reader.lines().enumerate() {
            let line = line.map_err(|err| {
                format!(
                    "read predictions {} line {}: {err}",
                    input_path.display(),
                    line_index + 1
                )
            })?;
            if line.trim().is_empty() {
                continue;
            }
            let mut record: EvalPredictionRecord = serde_json::from_str(&line).map_err(|err| {
                format!(
                    "parse predictions {} line {}: {err}",
                    input_path.display(),
                    line_index + 1
                )
            })?;
            if record.schema.trim().is_empty() {
                record.schema = PREDICTION_SCHEMA.to_string();
            }
            let (slug, candidate, gt_path) = lookup.resolve(&record)?;
            if last_slug.as_deref() != Some(slug.as_str()) {
                let doc = load_ground_truth(&gt_path)?;
                last_slug = Some(slug.clone());
                last_doc = Some(doc);
                last_candidate = candidate;
            }
            let doc = last_doc.as_ref().expect("doc loaded");
            fill_record_metadata(&mut record, &slug, last_candidate.as_ref(), doc);
            let Some(round) = doc.round(record.round) else {
                return Err(format!(
                    "predictions {} line {} references round {} missing from ground truth",
                    input_path.display(),
                    line_index + 1,
                    record.round
                ));
            };
            let events = prepare_record_events(&record, doc, round, &model, default_roster_size)?;
            if let Some(writer) = review_writer.as_mut() {
                let review = build_round_review(&record, doc, round, &model, default_roster_size)?;
                writer.write_record(&review)?;
            }
            let key = record.key();
            if !seen_keys.insert(key) {
                duplicate_keys += 1;
            }
            let keys = slice_keys(&record, doc, round, default_roster_size);
            apply_record_to_state(&mut overall, &mut slices_acc, &keys, &events);
            records_evaluated += 1;
        }
    } else {
        let mut runner = BaselineRunner::new(
            &model,
            &registry,
            &context,
            options.expert.clone(),
            options.particles,
        )
        .with_predictor_kind(options.predictor_kind);
        runner.assembler_config = UnifiedAssemblerConfig {
            roster_size: default_roster_size,
            ..Default::default()
        };
        let mut writer: Option<BufWriter<File>> = None;
        if let Some(path) = options.predictions_out.as_deref() {
            if !options.discovery.read_only {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| format!("create {}: {err}", parent.display()))?;
                }
                let file = File::create(path)
                    .map_err(|err| format!("create {}: {err}", path.display()))?;
                writer = Some(BufWriter::new(file));
                predictions_written = true;
            } else {
                warnings.push(format!(
                    "predictions-out {} not written in read-only/dry-run/validate mode",
                    path.display()
                ));
            }
        }
        for candidate in &discovery.candidates {
            let doc = load_candidate_doc(candidate)?;
            let pov: Option<PovInfo> = doc.resolve_pov(candidate.local_steam_id.as_deref());
            let rounds = doc.round_numbers();
            for regime in &options.regimes {
                for side in [Side::CT, Side::T] {
                    let frames = build_side_frames(&doc, side, regime, pov.as_ref());
                    for number in &rounds {
                        let Some(round) = doc.round(*number) else {
                            continue;
                        };
                        let record = runner.predict_round(
                            &candidate.slug,
                            &candidate.demo,
                            candidate.map.as_deref(),
                            Some(candidate.session.as_str()),
                            &doc,
                            round,
                            side,
                            regime,
                            &frames,
                            pov.as_ref(),
                        )?;
                        let events = prepare_record_events(
                            &record,
                            &doc,
                            round,
                            &model,
                            default_roster_size,
                        )?;
                        if let Some(writer) = review_writer.as_mut() {
                            let review = build_round_review(
                                &record,
                                &doc,
                                round,
                                &model,
                                default_roster_size,
                            )?;
                            writer.write_record(&review)?;
                        }
                        let key = record.key();
                        if !seen_keys.insert(key) {
                            duplicate_keys += 1;
                        }
                        let keys = slice_keys(&record, &doc, round, default_roster_size);
                        apply_record_to_state(&mut overall, &mut slices_acc, &keys, &events);
                        if let Some(writer) = writer.as_mut() {
                            let line = serde_json::to_string(&record)
                                .map_err(|err| format!("serialize prediction: {err}"))?;
                            writeln!(writer, "{line}")
                                .map_err(|err| format!("write predictions: {err}"))?;
                        }
                        records_evaluated += 1;
                    }
                }
            }
        }
        if let Some(mut writer) = writer {
            writer
                .flush()
                .map_err(|err| format!("flush predictions: {err}"))?;
        }
    }
    if let Some(writer) = review_writer {
        writer.finish()?;
        review_written = true;
    }

    let overall_report = overall.summarize(duplicate_keys);
    let mut slices: BTreeMap<String, BTreeMap<String, SliceReport>> = BTreeMap::new();
    for dimension in slice_dimensions() {
        if let Some(groups) = slices_acc.get(*dimension) {
            let mut summarized = BTreeMap::new();
            for (group, acc) in groups {
                summarized.insert(group.clone(), acc.summarize(0));
            }
            slices.insert((*dimension).to_string(), summarized);
        }
    }
    let leave_out = options
        .leave_out
        .as_deref()
        .map(|dim| build_leave_out(dim, &overall, &slices_acc));
    let comparison = if let Some(baseline_path) = options.baseline_predictions.as_deref() {
        Some(build_comparison(
            baseline_path,
            &lookup,
            &model,
            default_roster_size,
            &overall_report,
            &seen_keys,
        )?)
    } else {
        None
    };
    let predictor_label = if options.predictions_input.is_some() {
        "external-predictions".to_string()
    } else {
        match options.predictor_kind {
            EvalPredictorKind::ExpertBaseline => {
                format!("{BASELINE_PREDICTOR_PREFIX}:{}", options.expert)
            }
            EvalPredictorKind::UnifiedMixture => MIXTURE_PREDICTOR_LABEL.to_string(),
            EvalPredictorKind::UnifiedJoint => JOINT_PREDICTOR_LABEL.to_string(),
        }
    };
    let selected_demos: Vec<String> = discovery
        .candidates
        .iter()
        .map(|candidate| candidate.slug.clone())
        .collect();
    let report = EvalReport {
        schema: REPORT_SCHEMA.to_string(),
        harness_version: HARNESS_VERSION.to_string(),
        selection: SelectionSummary {
            predictor: predictor_label,
            expert: if options.predictions_input.is_none()
                || options.predictor_kind == EvalPredictorKind::ExpertBaseline
            {
                Some(options.expert.clone())
            } else {
                None
            },
            demos: selected_demos,
            demo_count: discovery.candidates.len(),
            limit: options.discovery.limit,
            demo_filters: options.discovery.demo_filters.clone(),
            evidence_regimes: options
                .regimes
                .iter()
                .map(|regime| regime.name.clone())
                .collect(),
            leave_out: options.leave_out.clone(),
            predictions_input: options
                .predictions_input
                .as_ref()
                .map(|path| path.display().to_string()),
            baseline_predictions_input: options
                .baseline_predictions
                .as_ref()
                .map(|path| path.display().to_string()),
            dry_run: options.discovery.read_only,
        },
        versions: VersionsSummary {
            harness_version: HARNESS_VERSION.to_string(),
            unified_contract_version: UNIFIED_CONTRACT_VERSION.to_string(),
            unified_estimator_version: if options.predictor_kind == EvalPredictorKind::UnifiedJoint
            {
                UNIFIED_JOINT_VERSION.to_string()
            } else {
                UNIFIED_ESTIMATOR_VERSION.to_string()
            },
            band_policy_version: UNIFIED_BAND_POLICY_VERSION.to_string(),
            ruleset_version: model.rules.ruleset_version.clone(),
            price_table_version: model.prices.version.clone(),
            cache_extractor_version: super::corpus::CACHE_EXTRACTOR_VERSION.to_string(),
            observable_derivation_version: super::model::OBSERVABLE_DERIVATION_VERSION.to_string(),
        },
        inputs: InputsSummary {
            ground_truth_dir: discovery.ground_truth_dir.display().to_string(),
            demos_dir: discovery.demos_dir.display().to_string(),
            legacy_observables: discovery
                .legacy_observables_path
                .as_ref()
                .map(|path| path.display().to_string()),
            extract_missing: options.discovery.extract_missing,
            cache_dir: options
                .discovery
                .cache_dir
                .as_ref()
                .map(|path| path.display().to_string()),
            warnings: warnings.clone(),
            errors: errors.clone(),
        },
        cache: discovery.stats.clone(),
        coverage: overall_report.coverage.clone(),
        metrics: MetricsSummary {
            team: overall_report.team.clone(),
            player: overall_report.player.clone(),
        },
        coherence: overall_report.coherence.clone(),
        slices,
        leave_out,
        comparison,
        self_test: None,
    };
    let summary = super::report::render_summary(&report);
    Ok(EvalOutput {
        report,
        summary,
        warnings,
        errors,
        records_evaluated,
        predictions_written,
        review_written,
    })
}
