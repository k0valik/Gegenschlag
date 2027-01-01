//! Scoreboard bracket compilation and deterministic hard/soft constraint
//! helpers for the joint posterior.
//!
//! Scoreboard observations are opportunistic snapshots: cumulative KDA may be
//! stale/lagged and money/equipment columns change meaning with phase. This
//! module compiles normalized scoreboard rows into explicit bracket snapshots
//! (correlated duplicate frames collapse instead of multiplying likelihoods),
//! preserves timing/phase/confidence and records conflicts rather than
//! silently treating every row as an exact fact.

use crate::core::economy_estimation::observations::{
    source_priority, RoundObservationSnapshot, ScoreboardRowObservation,
};
use crate::core::economy_estimation::unified::contract::UnifiedConflict;
use crate::core::provenance::Source;
use crate::core::rules::Side;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Version of the derived scoreboard bracket representation.
pub const SCOREBOARD_BRACKET_VERSION: &str = "unified-scoreboard-bracket-2026.01.1";

/// One player row inside a scoreboard bracket snapshot.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardBracketRow {
    /// Stable identity key when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name when observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Observed side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Cumulative kills column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kills: Option<i32>,
    /// Cumulative deaths column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deaths: Option<i32>,
    /// Cumulative assists column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assists: Option<i32>,
    /// Money column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub money: Option<i32>,
    /// Equipment-value column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equipment_value: Option<i32>,
    /// Optional pre-buy column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_buy_money: Option<i32>,
    /// Optional spend column when visible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spent: Option<i32>,
    /// Per-row provenance source.
    pub source: Source,
    /// Per-row raw/curve confidence `0..=1` (not calibrated probability).
    pub confidence: f32,
}

impl ScoreboardBracketRow {
    /// Matching key used by the joint posterior roster alignment.
    pub fn match_keys(&self) -> Vec<String> {
        let mut keys = Vec::new();
        if let Some(id) = self.player_id.as_deref() {
            let key = id.trim().to_ascii_lowercase();
            if !key.is_empty() {
                keys.push(key);
            }
        }
        if let Some(name) = self.name.as_deref() {
            let key = name.trim().to_ascii_lowercase();
            if !key.is_empty() && !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    fn from_observation(row: &ScoreboardRowObservation) -> Self {
        Self {
            player_id: row.player_id.clone(),
            name: row.name.clone(),
            side: row.side,
            kills: row.kills,
            deaths: row.deaths,
            assists: row.assists,
            money: row.money,
            equipment_value: row.equipment_value,
            pre_buy_money: row.pre_buy_money,
            spent: row.spent,
            source: row.source,
            confidence: row.confidence,
        }
    }

    fn identity_key(&self) -> String {
        self.match_keys()
            .into_iter()
            .next()
            .unwrap_or_else(|| "__unknown__".to_string())
    }

    fn has_any_stat(&self) -> bool {
        self.kills.is_some()
            || self.deaths.is_some()
            || self.assists.is_some()
            || self.money.is_some()
            || self.equipment_value.is_some()
            || self.pre_buy_money.is_some()
            || self.spent.is_some()
    }

    fn fills_missing_from(&mut self, other: &ScoreboardBracketRow) {
        if self.player_id.is_none() {
            self.player_id = other.player_id.clone();
        }
        if self.name.is_none() {
            self.name = other.name.clone();
        }
        if self.side.is_none() {
            self.side = other.side;
        }
        self.kills = self.kills.or(other.kills);
        self.deaths = self.deaths.or(other.deaths);
        self.assists = self.assists.or(other.assists);
        self.money = self.money.or(other.money);
        self.equipment_value = self.equipment_value.or(other.equipment_value);
        self.pre_buy_money = self.pre_buy_money.or(other.pre_buy_money);
        self.spent = self.spent.or(other.spent);
        if source_priority(other.source) > source_priority(self.source) {
            self.source = other.source;
        }
        if other.confidence.is_finite() {
            self.confidence = self.confidence.max(other.confidence);
        }
    }

    fn conflicts_with(&self, other: &ScoreboardBracketRow) -> bool {
        fn differs(a: Option<i32>, b: Option<i32>) -> bool {
            match (a, b) {
                (Some(x), Some(y)) => x != y,
                _ => false,
            }
        }
        differs(self.kills, other.kills)
            || differs(self.deaths, other.deaths)
            || differs(self.assists, other.assists)
            || differs(self.money, other.money)
            || differs(self.equipment_value, other.equipment_value)
            || differs(self.pre_buy_money, other.pre_buy_money)
            || differs(self.spent, other.spent)
    }

    fn semantic_signature(&self) -> String {
        // Confidence/source are deliberately excluded so repeated frames of
        // the same scoreboard state collapse as correlated reads instead of
        // receiving extra weight when OCR confidence fluctuates slightly.
        format!(
            "{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
            self.player_id.as_deref().unwrap_or(""),
            self.name.as_deref().unwrap_or(""),
            self.side.map(Side::as_str).unwrap_or(""),
            self.kills,
            self.deaths,
            self.assists,
            self.money,
            self.equipment_value,
            self.pre_buy_money,
            self.spent,
        )
    }
}

/// One correlated scoreboard snapshot/bracket. Repeated identical frames are
/// collapsed during compilation and never treated as independent evidence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardBracket {
    /// Round associated with the snapshot.
    pub round: u32,
    /// Phase/moment label (e.g. `freeze_end`, `live`, `round_end`).
    pub moment: String,
    /// Optional capture/observation timestamp (epoch ms).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    /// Snapshot side when known (rows without side inherit target-side context
    /// only as an explicit assumption).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Rows in deterministic identity order.
    #[serde(default)]
    pub rows: Vec<ScoreboardBracketRow>,
    /// Dominant provenance source of the snapshot.
    pub source: Source,
    /// Dominant confidence of the snapshot.
    pub confidence: f32,
}

/// Result of compiling scoreboard rows into brackets.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScoreboardCompilation {
    /// Compiler version.
    pub version: String,
    /// Correlated/distinct bracket snapshots in deterministic order.
    #[serde(default)]
    pub brackets: Vec<ScoreboardBracket>,
    /// Recorded conflicts (duplicate conflicting rows, stale/out-of-order data).
    #[serde(default)]
    pub conflicts: Vec<UnifiedConflict>,
    /// Diagnostics notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Number of exact/near-exact duplicate snapshots collapsed.
    pub correlated_duplicates: u32,
}

fn confidence_rank(confidence: f32) -> u8 {
    if !confidence.is_finite() {
        return 0;
    }
    (confidence.clamp(0.0, 1.0) * 1000.0).round() as u8
}

/// Compile a round observation snapshot's scoreboard rows for `target_side`.
///
/// Rows are grouped by `(moment, observed_at_ms)` into snapshot brackets.
/// Rows with missing side are included for the target side with an explicit
/// note; rows for the other side are excluded. Identical snapshot signatures
/// are collapsed. Conflicting duplicate rows within a bracket keep the
/// stronger source/confidence and record a conflict.
pub fn compile_scoreboard_brackets(
    snapshot: &RoundObservationSnapshot,
    target_side: Side,
) -> ScoreboardCompilation {
    let mut compilation = ScoreboardCompilation {
        version: SCOREBOARD_BRACKET_VERSION.to_string(),
        ..Default::default()
    };
    let mut grouped: BTreeMap<(String, u64), Vec<&ScoreboardRowObservation>> = BTreeMap::new();
    for row in &snapshot.scoreboard {
        if !row.side.map(|side| side == target_side).unwrap_or(true) {
            continue;
        }
        if row.side.is_none() {
            compilation.notes.push(
                "scoreboard row without side assigned to target side for bracket visibility"
                    .to_string(),
            );
        }
        let moment = row
            .moment
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("unknown")
            .to_ascii_lowercase();
        let timestamp = row.observed_at_ms.unwrap_or(0);
        grouped.entry((moment, timestamp)).or_default().push(row);
    }

    let mut seen_signatures: BTreeSet<String> = BTreeSet::new();
    for ((moment, timestamp), rows) in grouped {
        let mut merged: BTreeMap<String, ScoreboardBracketRow> = BTreeMap::new();
        let mut sorted_rows = rows;
        sorted_rows.sort_by(|a, b| {
            let a_conf = if a.confidence.is_finite() {
                a.confidence
            } else {
                0.0
            };
            let b_conf = if b.confidence.is_finite() {
                b.confidence
            } else {
                0.0
            };
            source_priority(b.source)
                .cmp(&source_priority(a.source))
                .then_with(|| confidence_rank(b_conf).cmp(&confidence_rank(a_conf)))
                .then_with(|| a.player_id.as_deref().cmp(&b.player_id.as_deref()))
                .then_with(|| a.name.as_deref().cmp(&b.name.as_deref()))
        });
        for raw in sorted_rows {
            let candidate = ScoreboardBracketRow::from_observation(raw);
            if !candidate.has_any_stat() {
                continue;
            }
            let key = candidate.identity_key();
            if let Some(existing) = merged.get_mut(&key) {
                if existing.conflicts_with(&candidate) {
                    compilation.conflicts.push(UnifiedConflict {
                        path: format!("scoreboard.bracket.{moment}.{key}"),
                        metric: None,
                        kind: "scoreboard_bracket_conflicting_duplicate_row".to_string(),
                        message: format!(
                            "two rows for '{key}' in the same scoreboard bracket disagree; kept stronger source/confidence '{:?}' value and preserved prior fields",
                            existing.source
                        ),
                    });
                    if source_priority(candidate.source) > source_priority(existing.source)
                        || (source_priority(candidate.source) == source_priority(existing.source)
                            && confidence_rank(candidate.confidence)
                                > confidence_rank(existing.confidence))
                    {
                        let mut replacement = candidate;
                        replacement.fills_missing_from(existing);
                        *existing = replacement;
                    } else {
                        existing.fills_missing_from(&candidate);
                    }
                } else {
                    existing.fills_missing_from(&candidate);
                }
            } else {
                merged.insert(key, candidate);
            }
        }
        if merged.is_empty() {
            continue;
        }
        let rows: Vec<ScoreboardBracketRow> = merged.into_values().collect();
        // Semantic signature excludes timestamp/order so repeated frames of
        // the same scoreboard state collapse as correlated reads.
        let signature = format!(
            "{moment}|{}",
            rows.iter()
                .map(ScoreboardBracketRow::semantic_signature)
                .collect::<Vec<_>>()
                .join(";")
        );
        if !seen_signatures.insert(signature) {
            compilation.correlated_duplicates += 1;
            continue;
        }
        let source = rows
            .iter()
            .map(|row| row.source)
            .max_by_key(|source| source_priority(*source))
            .unwrap_or(Source::Unknown);
        let confidence = rows
            .iter()
            .map(|row| {
                if row.confidence.is_finite() {
                    row.confidence
                } else {
                    0.0
                }
            })
            .fold(0.0_f32, f32::max)
            .clamp(0.0, 1.0);
        compilation.brackets.push(ScoreboardBracket {
            round: snapshot.round,
            moment,
            observed_at_ms: (timestamp > 0).then_some(timestamp),
            side: Some(target_side),
            rows,
            source,
            confidence,
        });
    }
    if compilation.correlated_duplicates > 0 {
        compilation.notes.push(format!(
            "{} correlated duplicate scoreboard bracket snapshot(s) collapsed (no repeated likelihood multiplication)",
            compilation.correlated_duplicates
        ));
    }
    if !compilation.conflicts.is_empty() {
        compilation.notes.push(format!(
            "{} scoreboard bracket conflict(s) recorded",
            compilation.conflicts.len()
        ));
    }
    compilation
}

/// Hard projection of per-player joint-state metrics (rules/caps and
/// `pre = post + spent` coherence). Returns true when a rule-impossible value
/// had to be adjusted; callers record the conflict/diagnostic.
pub fn project_player_metrics(metrics: &mut BTreeMap<String, f64>, money_cap: f64) -> bool {
    use crate::core::economy_estimation::estimates::{
        METRIC_EQUIP_VALUE, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY, METRIC_SPENT,
    };
    let cap = money_cap.max(0.0);
    let mut adjusted = false;
    for (key, value) in metrics.iter_mut() {
        if !value.is_finite() {
            *value = 0.0;
            adjusted = true;
            continue;
        }
        let max = if matches!(
            key.as_str(),
            METRIC_PRE_BUY_MONEY | METRIC_POST_BUY_MONEY | METRIC_SPENT | METRIC_EQUIP_VALUE
        ) {
            cap
        } else {
            cap
        };
        if *value < 0.0 {
            *value = 0.0;
            adjusted = true;
        }
        if *value > max {
            *value = max;
            adjusted = true;
        }
    }
    let has_pre = metrics.contains_key(METRIC_PRE_BUY_MONEY);
    let has_post = metrics.contains_key(METRIC_POST_BUY_MONEY);
    let has_spent = metrics.contains_key(METRIC_SPENT);
    if has_pre && has_post {
        let mut pre = metrics[METRIC_PRE_BUY_MONEY];
        let post = metrics[METRIC_POST_BUY_MONEY];
        if post > pre {
            // Keep the observed/prior post-buy value and make pre-buy cash
            // consistent with freezetime spending (pre >= post) instead of
            // silently shrinking a direct post-buy fact.
            pre = post.min(cap);
        }
        let spent = (pre - post).clamp(0.0, cap);
        if (metrics[METRIC_PRE_BUY_MONEY] - pre).abs() > f64::EPSILON
            || metrics
                .get(METRIC_SPENT)
                .copied()
                .map_or(true, |v| (v - spent).abs() > 1.0e-6)
        {
            adjusted = true;
        }
        metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), pre);
        metrics.insert(METRIC_POST_BUY_MONEY.to_string(), post);
        metrics.insert(METRIC_SPENT.to_string(), spent);
    } else if has_pre && has_spent {
        let pre = metrics[METRIC_PRE_BUY_MONEY];
        let spent = metrics[METRIC_SPENT].min(pre);
        metrics.insert(METRIC_POST_BUY_MONEY.to_string(), (pre - spent).max(0.0));
        metrics.insert(METRIC_SPENT.to_string(), spent);
        adjusted = true;
    } else if has_post && has_spent && !has_pre {
        let post = metrics[METRIC_POST_BUY_MONEY];
        let spent = metrics[METRIC_SPENT];
        let pre = (post + spent).min(cap);
        let spent = (pre - post).max(0.0);
        metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), pre);
        metrics.insert(METRIC_SPENT.to_string(), spent);
        adjusted = true;
    }
    adjusted
}

/// Deterministic split of a sampled aggregate total across `slots` with a
/// per-slot cap. Used only for latent unknown roster slots (never attributed
/// to a named player); avoids naive point subtraction from the team total.
pub fn split_unknown_total(total: f64, slots: usize, cap: f64, weights: &[f64]) -> Vec<f64> {
    if slots == 0 {
        return Vec::new();
    }
    let cap = cap.max(0.0);
    let total = total.max(0.0).min(cap * slots as f64);
    let mut normalized: Vec<f64> = weights
        .iter()
        .take(slots)
        .map(|weight| {
            if weight.is_finite() && *weight > 0.0 {
                *weight
            } else {
                0.0
            }
        })
        .collect();
    while normalized.len() < slots {
        normalized.push(0.0);
    }
    let sum: f64 = normalized.iter().sum();
    if sum <= 0.0 {
        normalized = vec![1.0; slots];
    }
    let sum: f64 = normalized.iter().sum();
    let mut out: Vec<f64> = normalized
        .into_iter()
        .map(|weight| (total * weight / sum).min(cap))
        .collect();
    // Redistribute any capped residual deterministically to slots with room.
    for _ in 0..slots * 4 {
        let used: f64 = out.iter().sum();
        let mut residual = total - used;
        if residual.abs() <= 1.0e-6 {
            break;
        }
        let mut moved = false;
        for value in &mut out {
            if residual <= 1.0e-6 {
                break;
            }
            let room = (cap - *value).max(0.0);
            if room > 1.0e-9 {
                let add = room.min(residual);
                *value += add;
                residual -= add;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    out
}
