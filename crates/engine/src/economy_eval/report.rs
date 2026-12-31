//! Report schema and explicit JSON/CSV/human-summary writers.
//!
//! Reports contain aggregate metrics/metric ids/map/session/demo labels only;
//! raw player names/IDs are not emitted into reports. No writer is called
//! unless the caller passes an explicit output path/directory.

use super::corpus::DiscoveryStats;
use super::metrics::{ClassSummary, NumericSummary, ScopeMetrics, SliceReport};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::Path;

/// Evaluation report schema version.
pub const REPORT_SCHEMA: &str = "unified-economy-eval-report-v1";

/// Selection and run-mode metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SelectionSummary {
    /// Predictor label (or external predictions file label).
    pub predictor: String,
    /// Input expert id for baseline runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expert: Option<String>,
    /// Selected demo slugs in deterministic order.
    #[serde(default)]
    pub demos: Vec<String>,
    /// Number of selected demos.
    pub demo_count: usize,
    /// Optional `--limit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    /// Substring demo filters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub demo_filters: Vec<String>,
    /// Selected evidence regimes in deterministic order.
    #[serde(default)]
    pub evidence_regimes: Vec<String>,
    /// Leave-one-out dimension if requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave_out: Option<String>,
    /// Explicit predictions file when evaluating external predictions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predictions_input: Option<String>,
    /// Baseline predictions file when comparing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_predictions_input: Option<String>,
    /// Whether no report/cache writes were performed (dry-run/validate/self-test).
    #[serde(default)]
    pub dry_run: bool,
}

/// Model/contract version metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VersionsSummary {
    /// Harness implementation version.
    pub harness_version: String,
    /// Unified contract version.
    pub unified_contract_version: String,
    /// Unified estimator version.
    pub unified_estimator_version: String,
    /// Posture/band policy version.
    pub band_policy_version: String,
    /// Active ruleset version.
    pub ruleset_version: String,
    /// Active price table version.
    pub price_table_version: String,
    /// Ground-truth cache extractor version.
    pub cache_extractor_version: String,
    /// Observable derivation version.
    pub observable_derivation_version: String,
}

/// Input path metadata (local-only report).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InputsSummary {
    /// Ground-truth directory used.
    pub ground_truth_dir: String,
    /// Demos directory used.
    pub demos_dir: String,
    /// Optional legacy observables JSONL detected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_observables: Option<String>,
    /// Explicit ground-truth extraction requested.
    #[serde(default)]
    pub extract_missing: bool,
    /// Cache directory used/planned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
    /// Warnings from discovery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Validation errors.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

/// Comparison against a baseline predictions JSONL evaluated on the same corpus.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ComparisonSummary {
    /// Baseline predictions file label.
    pub baseline_predictions: String,
    /// Baseline record count evaluated.
    pub baseline_records: u64,
    /// Number of prediction record keys present in both streams.
    pub overlapping_record_keys: u64,
    /// Baseline overall slice report.
    pub baseline: SliceReport,
    /// Numeric metric deltas (primary minus baseline; negative MAE is better).
    #[serde(default)]
    pub team_numeric_delta: BTreeMap<String, MetricDelta>,
    /// Player numeric metric deltas.
    #[serde(default)]
    pub player_numeric_delta: BTreeMap<String, MetricDelta>,
    /// Team buy-tag accuracy/Brier delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_buy_tag_delta: Option<MetricDelta>,
    /// Player buy-tag accuracy/Brier delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_buy_tag_delta: Option<MetricDelta>,
    /// Team posture accuracy/ECE delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_posture_delta: Option<MetricDelta>,
    /// Player posture accuracy/ECE delta.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_posture_delta: Option<MetricDelta>,
}

/// Metric delta between primary and baseline.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MetricDelta {
    /// Primary metric value.
    pub primary: Option<f64>,
    /// Baseline metric value.
    pub baseline: Option<f64>,
    /// `primary - baseline`.
    pub delta: Option<f64>,
    /// Primary sample count (point/band/evaluated as applicable).
    pub primary_n: u64,
    /// Baseline sample count.
    pub baseline_n: u64,
}

/// One self-test check.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SelfTestCheck {
    /// Stable check name.
    pub name: String,
    /// Whether the check passed.
    pub passed: bool,
    /// Diagnostic detail.
    pub detail: String,
}

/// Self-test summary.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SelfTestSummary {
    /// True when all checks pass.
    pub passed: bool,
    /// Individual checks.
    pub checks: Vec<SelfTestCheck>,
}

/// Leave-one-out fold summaries keyed by held-out group.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LeaveOutReport {
    /// Dimension (`demo`, `map`, `session`).
    pub by: String,
    /// Fold reports keyed by held-out group; additive metrics are exact,
    /// non-additive medians are omitted/null on folds.
    pub folds: BTreeMap<String, SliceReport>,
    /// Explanatory note.
    pub note: String,
}

/// Top-level unified evaluation report.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvalReport {
    /// Report schema.
    pub schema: String,
    /// Harness version label.
    pub harness_version: String,
    /// Selection metadata.
    pub selection: SelectionSummary,
    /// Version metadata.
    pub versions: VersionsSummary,
    /// Input metadata.
    pub inputs: InputsSummary,
    /// Discovery/cache stats.
    pub cache: DiscoveryStats,
    /// Overall coverage summary.
    pub coverage: super::metrics::CoverageSummary,
    /// Overall team/player metrics.
    pub metrics: MetricsSummary,
    /// Overall coherence summary.
    pub coherence: super::metrics::CoherenceSummary,
    /// Slice reports keyed by dimension then group key.
    #[serde(default)]
    pub slices: BTreeMap<String, BTreeMap<String, SliceReport>>,
    /// Optional leave-one-out folds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leave_out: Option<LeaveOutReport>,
    /// Optional baseline comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<ComparisonSummary>,
    /// Optional self-test summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_test: Option<SelfTestSummary>,
}

/// Overall team/player metrics view.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSummary {
    /// Team scope.
    pub team: ScopeMetrics,
    /// Player scope.
    pub player: ScopeMetrics,
}

/// Write pretty deterministic report JSON to a path.
pub fn write_report_json(path: &Path, report: &EvalReport) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let text =
        serde_json::to_string_pretty(report).map_err(|err| format!("serialize report: {err}"))?;
    fs::write(path, format!("{text}\n")).map_err(|err| format!("write {}: {err}", path.display()))
}

/// Render a short human-readable summary (deterministic; no timestamps).
pub fn render_summary(report: &EvalReport) -> String {
    let mut out = String::new();
    if report.selection.predictor == "self-test" {
        out.push_str("Unified economy eval — synthetic self-test\n");
        if let Some(self_test) = &report.self_test {
            out.push_str(&format!(
                "Self-test: {} ({} checks)\n",
                if self_test.passed { "PASS" } else { "FAIL" },
                self_test.checks.len()
            ));
            for check in &self_test.checks {
                out.push_str(&format!(
                    "  [{}] {} — {}\n",
                    if check.passed { "ok" } else { "FAIL" },
                    check.name,
                    check.detail
                ));
            }
        }
        return out;
    }
    out.push_str(&format!(
        "Unified economy eval — {} ({} demo{}; regimes: {})\n",
        report.selection.predictor,
        report.selection.demo_count,
        if report.selection.demo_count == 1 {
            ""
        } else {
            "s"
        },
        report.selection.evidence_regimes.join(", ")
    ));
    out.push_str(&format!(
        "Records: {} team-side; player truth rows: {} matched {} missing {} (identity match {}); unknown slots: {}\n",
        report.coverage.records,
        report.coverage.player_truth_rows,
        report.coverage.player_matched_rows,
        report.coverage.player_missing_rows,
        report
            .coverage
            .player_identity_match_rate
            .map(|v| format!("{:.1}%", v * 100.0))
            .unwrap_or_else(|| "n/a".into()),
        report.coverage.unknown_slots_total,
    ));
    out.push_str(&format!(
        "Cache: hits {} misses {} extractions {} selected {} skipped {}\n",
        report.cache.cache_hits,
        report.cache.cache_misses,
        report.cache.extractions_invoked,
        report.cache.selected_demos,
        report.cache.skipped_missing_ground_truth,
    ));
    for (label, scope) in [
        ("team", &report.metrics.team),
        ("player", &report.metrics.player),
    ] {
        out.push_str(&format!("{label}:\n"));
        for metric in super::metrics::CORE_METRICS {
            if let Some(summary) = scope.numeric.get(*metric) {
                out.push_str(&format!(
                    "  {metric}: n={} mae={} rmse={} bias={} cov={} width={} pointcov={}\n",
                    summary.n,
                    fmt_opt(summary.mae),
                    fmt_opt(summary.rmse),
                    fmt_opt(summary.bias),
                    fmt_opt(summary.interval_coverage),
                    fmt_opt(summary.mean_interval_width),
                    fmt_opt(Some(summary.point_available_rate)),
                ));
            }
        }
        out.push_str(&format!(
            "  buyTag: acc={} macroF1={} brier={} logloss={} missing={} abstain={}\n",
            fmt_opt(scope.buy_tag.accuracy),
            fmt_opt(scope.buy_tag.macro_f1),
            fmt_opt(scope.buy_tag.brier),
            fmt_opt(scope.buy_tag.log_loss),
            fmt_opt(scope.buy_tag.missing_rate),
            fmt_opt(scope.buy_tag.abstain_rate),
        ));
        out.push_str(&format!(
            "  posture: acc={} macroF1={} brier={} logloss={} ece={} abstain={} selectiveAcc={}\n",
            fmt_opt(scope.posture.accuracy),
            fmt_opt(scope.posture.macro_f1),
            fmt_opt(scope.posture.brier),
            fmt_opt(scope.posture.log_loss),
            fmt_opt(scope.posture.ece),
            fmt_opt(scope.posture.abstain_rate),
            fmt_opt(scope.posture.selective_accuracy),
        ));
    }
    let tp = &report.coherence.team_player;
    out.push_str(&format!(
        "Coherence: violation records {} ({}); team↔player checked {} pointMismatch {} bandDisjoint {} partialImpossible {}; conflicts {} unknowns {}\n",
        report.coherence.records_with_violations,
        fmt_rate(report.coherence.violation_record_rate),
        tp.checked,
        tp.point_mismatch,
        tp.band_disjoint,
        tp.partial_impossible,
        report.coverage.total_conflicts,
        report.coverage.total_unknowns,
    ));
    if let Some(leave) = &report.leave_out {
        out.push_str(&format!(
            "Leave-one-out ({}): {} folds\n",
            leave.by,
            leave.folds.len()
        ));
    }
    if let Some(comparison) = &report.comparison {
        out.push_str(&format!(
            "Comparison vs {}: {} baseline records; {} overlapping keys\n",
            comparison.baseline_predictions,
            comparison.baseline_records,
            comparison.overlapping_record_keys
        ));
    }
    if let Some(self_test) = &report.self_test {
        out.push_str(&format!(
            "Self-test: {} ({} checks)\n",
            if self_test.passed { "PASS" } else { "FAIL" },
            self_test.checks.len()
        ));
        for check in &self_test.checks {
            out.push_str(&format!(
                "  [{}] {} — {}\n",
                if check.passed { "ok" } else { "FAIL" },
                check.name,
                check.detail
            ));
        }
    }
    out
}

fn fmt_opt(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "n/a".into())
}

fn fmt_rate(value: Option<f64>) -> String {
    value
        .map(|value| format!("{:.1}%", value * 100.0))
        .unwrap_or_else(|| "n/a".into())
}

fn csv_escape(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn numeric_row(
    slice_dimension: &str,
    slice_key: &str,
    scope: &str,
    metric: &str,
    summary: &NumericSummary,
) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
        csv_escape(slice_dimension),
        csv_escape(slice_key),
        csv_escape(scope),
        csv_escape(metric),
        summary.n,
        summary.point_count,
        summary.point_missing,
        summary.point_available_rate,
        summary.band_count,
        summary.band_missing,
        summary.band_available_rate,
        fmt_opt(summary.mae),
        fmt_opt(summary.rmse),
        fmt_opt(summary.bias),
        fmt_opt(summary.median_abs_error),
        fmt_opt(summary.interval_coverage),
        fmt_opt(summary.mean_interval_width),
        fmt_opt(summary.band_point_inside_rate),
        fmt_opt(summary.band_midpoint_mae),
        fmt_opt(summary.interval_score_mean),
        fmt_opt(summary.within.get("500").copied()),
    )
}

/// Write flat numeric metrics CSV (overall + slices).
pub fn write_metrics_csv(path: &Path, report: &EvalReport) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let mut file =
        fs::File::create(path).map_err(|err| format!("create {}: {err}", path.display()))?;
    write!(
        file,
        "sliceDimension,sliceKey,scope,metric,n,pointCount,pointMissing,pointAvailableRate,bandCount,bandMissing,bandAvailableRate,mae,rmse,bias,medianAbsError,intervalCoverage,meanIntervalWidth,bandPointInsideRate,bandMidpointMae,intervalScoreMean,within500\n"
    )
    .map_err(|err| format!("write {}: {err}", path.display()))?;
    let write_scope = |file: &mut fs::File,
                       slice_dimension: &str,
                       slice_key: &str,
                       scope: &str,
                       metrics: &ScopeMetrics|
     -> Result<(), String> {
        let mut keys: Vec<&String> = metrics.numeric.keys().collect();
        keys.sort();
        for metric in keys {
            if let Some(summary) = metrics.numeric.get(metric) {
                let row = numeric_row(slice_dimension, slice_key, scope, metric, summary);
                file.write_all(row.as_bytes())
                    .map_err(|err| format!("write {}: {err}", path.display()))?;
            }
        }
        Ok(())
    };
    write_scope(&mut file, "overall", "", "team", &report.metrics.team)?;
    write_scope(&mut file, "overall", "", "player", &report.metrics.player)?;
    for (dimension, groups) in &report.slices {
        for (group, slice) in groups {
            write_scope(&mut file, dimension, group, "team", &slice.team)?;
            write_scope(&mut file, dimension, group, "player", &slice.player)?;
        }
    }
    Ok(())
}

fn class_row(
    slice_dimension: &str,
    slice_key: &str,
    scope: &str,
    kind: &str,
    summary: &ClassSummary,
) -> String {
    format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
        csv_escape(slice_dimension),
        csv_escape(slice_key),
        csv_escape(scope),
        csv_escape(kind),
        summary.n,
        summary.evaluated,
        summary.missing,
        fmt_opt(summary.accuracy),
        fmt_opt(summary.macro_f1),
        fmt_opt(summary.brier),
        fmt_opt(summary.log_loss),
        fmt_opt(summary.abstain_rate),
        fmt_opt(summary.unknown_pred_rate),
        fmt_opt(summary.selective_accuracy),
        fmt_opt(summary.ece),
        summary.dist_scored,
    )
}

/// Write flat classification metrics CSV (overall + slices).
pub fn write_classes_csv(path: &Path, report: &EvalReport) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let mut file =
        fs::File::create(path).map_err(|err| format!("create {}: {err}", path.display()))?;
    write!(
        file,
        "sliceDimension,sliceKey,scope,kind,n,evaluated,missing,accuracy,macroF1,brier,logLoss,abstainRate,unknownPredRate,selectiveAccuracy,ece,distScored\n"
    )
    .map_err(|err| format!("write {}: {err}", path.display()))?;
    let write_scope = |file: &mut fs::File,
                       slice_dimension: &str,
                       slice_key: &str,
                       scope: &str,
                       metrics: &ScopeMetrics|
     -> Result<(), String> {
        for (kind, summary) in [("buyTag", &metrics.buy_tag), ("posture", &metrics.posture)] {
            let row = class_row(slice_dimension, slice_key, scope, kind, summary);
            file.write_all(row.as_bytes())
                .map_err(|err| format!("write {}: {err}", path.display()))?;
        }
        Ok(())
    };
    write_scope(&mut file, "overall", "", "team", &report.metrics.team)?;
    write_scope(&mut file, "overall", "", "player", &report.metrics.player)?;
    for (dimension, groups) in &report.slices {
        for (group, slice) in groups {
            write_scope(&mut file, dimension, group, "team", &slice.team)?;
            write_scope(&mut file, dimension, group, "player", &slice.player)?;
        }
    }
    Ok(())
}

/// Write summary text to a path.
pub fn write_summary(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    fs::write(path, text).map_err(|err| format!("write {}: {err}", path.display()))
}
