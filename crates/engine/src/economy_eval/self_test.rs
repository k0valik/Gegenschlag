//! Synthetic/redacted self-test fixtures and invariants.
//!
//! `--self-test` exercises the metric core, coherence/impossibility checks,
//! baseline pipeline, causal-leakage canary and deterministic repeat without
//! reading any raw demos, ground truth, player names or IDs.

use super::metrics::MetricsAcc;
use super::model::{
    build_side_frames, parse_regime, GroundTruthDemo, GroundTruthDoc, GroundTruthMatchStats,
    GroundTruthPlayer, GroundTruthPlayerInfo, GroundTruthRound, GroundTruthTeam, GroundTruthTeams,
    SidePair,
};
use super::predictions::{
    prepare_record_events, strategy_context_for, BaselineRunner, EvalPredictionRecord,
    EvalPredictorKind, PREDICTION_SCHEMA,
};
use super::report::{SelfTestCheck, SelfTestSummary};
use super::review::{build_round_review, ReviewPlayerStatus};
use super::vision_prepass::{combine_prepass, killfeed_prepass, scoreboard_prepass};
use crate::core::calibration::EconomyModel;
use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EstimateBasis, NumericEstimate, TAG_PLAYER_BUY, TAG_TEAM_BUY,
};
use crate::core::economy_estimation::strategies::StrategyRegistry;
use crate::core::economy_estimation::unified::{
    JointPosteriorConfig, PostureBand, PostureLabel, UnifiedAssemblerConfig, UnifiedCoverage,
    UnifiedDiagnostics, UnifiedEconomyEstimate, UnifiedPlayerRow, UnifiedTeamSummary,
    UnifiedVersions, UNIFIED_CONTRACT_VERSION, UNIFIED_JOINT_VERSION,
};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{PriceTable, Side};
use std::collections::BTreeMap;

/// Run all synthetic self-test checks and return a summary.
pub fn run_self_test() -> SelfTestSummary {
    let mut checks = Vec::new();
    let definitions: Vec<(&str, fn() -> Result<String, String>)> = vec![
        ("metric_numeric_band_and_classification", check_metric_core),
        (
            "coherence_impossibility_and_partial_roster",
            check_coherence,
        ),
        ("baseline_pipeline_determinism", check_baseline_pipeline),
        (
            "joint_predictor_pipeline_determinism",
            check_joint_predictor_pipeline,
        ),
        ("causal_future_leakage_canary", check_causal_canary),
        (
            "leave_out_additive_subtraction",
            check_leave_out_subtraction,
        ),
        ("contract_record_roundtrip", check_record_roundtrip),
        ("semantic_review_records", check_semantic_review),
        (
            "vision_prepass_ocr_free_helpers",
            check_vision_prepass_helpers,
        ),
    ];
    for (name, function) in definitions {
        match function() {
            Ok(detail) => checks.push(SelfTestCheck {
                name: name.to_string(),
                passed: true,
                detail,
            }),
            Err(detail) => checks.push(SelfTestCheck {
                name: name.to_string(),
                passed: false,
                detail,
            }),
        }
    }
    let passed = checks.iter().all(|check| check.passed);
    SelfTestSummary { passed, checks }
}

fn make_player(
    id: &str,
    name: &str,
    side: Side,
    pre: f64,
    post: f64,
    equip: f64,
    tag: &str,
) -> GroundTruthPlayer {
    GroundTruthPlayer {
        steamid: Some(id.to_string()),
        name: Some(name.to_string()),
        side: Some(side),
        pre_buy_money: Some(pre),
        post_buy_money: Some(post),
        spent: Some(pre - post),
        equip_value: Some(equip),
        actual_tag: Some(tag.to_string()),
        match_stats_before: Some(GroundTruthMatchStats::default()),
        next_pre_buy: Some(post + 1000.0),
        end_cash: Some(post + 1000.0),
        ..Default::default()
    }
}

fn make_team(side: Side, pre: f64, post: f64, equip: f64, tag: &str) -> GroundTruthTeam {
    let mut team = GroundTruthTeam {
        side: Some(side),
        structure_tag: Some(tag.to_string()),
        ..Default::default()
    };
    for index in 1..=5 {
        let id = format!("syn_{}_p{index}", side.as_str().to_ascii_lowercase());
        let player = make_player(
            &id,
            &format!("redacted_{}_{index}", side.as_str()),
            side,
            pre,
            post,
            equip,
            tag,
        );
        team.players.insert(id, player);
    }
    team.totals.pre_buy_money = Some(pre * 5.0);
    team.totals.post_buy_money = Some(post * 5.0);
    team.totals.spent = Some((pre - post) * 5.0);
    team.totals.equip_value = Some(equip * 5.0);
    team.totals.end_cash = Some((post + 1000.0) * 5.0);
    team
}

fn synthetic_doc(future_mutated: bool) -> GroundTruthDoc {
    let mut round1 = GroundTruthRound {
        round: 1,
        half_start: true,
        overtime: false,
        winner: Some(Side::T),
        reason: Some("t_killed".into()),
        expected_start_money: Some(800),
        score_after: SidePair { ct: 0, t: 1 },
        ..Default::default()
    };
    round1.teams = GroundTruthTeams {
        ct: make_team(Side::CT, 800.0, 0.0, 800.0, "eco"),
        t: make_team(Side::T, 800.0, 0.0, 800.0, "eco"),
    };
    round1.kills.push(super::model::GroundTruthKill {
        tick: Some(100),
        round: Some(1),
        attacker: Some("syn_t_p1".into()),
        attacker_name: Some("redacted_T_1".into()),
        attacker_team: Some(Side::T),
        victim: Some("syn_ct_p1".into()),
        victim_name: Some("redacted_CT_1".into()),
        victim_team: Some(Side::CT),
        weapon: Some("ak47".into()),
        headshot: false,
        ..Default::default()
    });

    let mut round2 = GroundTruthRound {
        round: 2,
        half_start: false,
        overtime: false,
        winner: Some(Side::CT),
        reason: Some("ct_killed".into()),
        score_before: SidePair { ct: 0, t: 1 },
        score_after: SidePair { ct: 1, t: 1 },
        ..Default::default()
    };
    round2.teams = GroundTruthTeams {
        ct: make_team(Side::CT, 3500.0, 700.0, 2800.0, "half"),
        t: make_team(Side::T, 3900.0, 900.0, 3000.0, "half"),
    };
    let mut kill2 = super::model::GroundTruthKill {
        tick: Some(250),
        round: Some(2),
        attacker: Some("syn_ct_p2".into()),
        attacker_name: Some("redacted_CT_2".into()),
        attacker_team: Some(Side::CT),
        victim: Some("syn_t_p2".into()),
        victim_name: Some("redacted_T_2".into()),
        victim_team: Some(Side::T),
        weapon: Some("m4a1".into()),
        ..Default::default()
    };
    if future_mutated {
        kill2.weapon = Some("awp".into());
        kill2.attacker = Some("syn_ct_p3".into());
        round2.kills.push(kill2.clone());
        round2.kills.push(super::model::GroundTruthKill {
            round: Some(2),
            victim: Some("syn_t_p3".into()),
            victim_team: Some(Side::T),
            ..Default::default()
        });
        round2.teams.ct.totals.pre_buy_money = Some(999_999.0);
    } else {
        round2.kills.push(kill2);
    }

    let mut players = Vec::new();
    for side in [Side::CT, Side::T] {
        for index in 1..=5 {
            let id = format!("syn_{}_p{index}", side.as_str().to_ascii_lowercase());
            players.push(GroundTruthPlayerInfo {
                steamid: id,
                name: Some(format!("redacted_{}_{index}", side.as_str())),
                team_number: None,
            });
        }
    }
    GroundTruthDoc {
        format: Some(0),
        generated_by: Some("synthetic-self-test".into()),
        demo: GroundTruthDemo {
            file: Some("synthetic_eval.dem".into()),
            map: Some("de_synthetic".into()),
            rounds: Some(2),
            players,
            ..Default::default()
        },
        warnings: Vec::new(),
        rounds: vec![round1, round2],
    }
}

fn mini_doc() -> GroundTruthDoc {
    let mut ct_player = make_player("p1", "redacted", Side::CT, 2000.0, 500.0, 1500.0, "half");
    ct_player.match_stats_before = None;
    let mut ct = GroundTruthTeam {
        side: Some(Side::CT),
        structure_tag: Some("half".into()),
        ..Default::default()
    };
    ct.totals.pre_buy_money = Some(2000.0);
    ct.totals.post_buy_money = Some(500.0);
    ct.totals.spent = Some(1500.0);
    ct.totals.equip_value = Some(1500.0);
    ct.totals.end_cash = Some(1500.0);
    ct.players.insert("p1".to_string(), ct_player);
    let round = GroundTruthRound {
        round: 1,
        half_start: false,
        winner: Some(Side::CT),
        teams: GroundTruthTeams {
            ct,
            t: GroundTruthTeam::default(),
        },
        ..Default::default()
    };
    GroundTruthDoc {
        demo: GroundTruthDemo {
            file: Some("mini.dem".into()),
            map: Some("de_test".into()),
            ..Default::default()
        },
        rounds: vec![round],
        ..Default::default()
    }
}

fn metric(point: f64, low: f64, high: f64) -> NumericEstimate {
    NumericEstimate::new(
        Some(point),
        Some(low),
        Some(high),
        Source::Inferred,
        Confidence::Low,
        EstimateBasis::CalibratedPrior,
    )
}

fn posture(label: &str, distribution: &[(&str, f64)], abstained: bool) -> PostureBand {
    let dominant = match label {
        "could_buy" => PostureLabel::CouldBuy,
        "has_to_force" => PostureLabel::HasToForce,
        "cannot_buy" => PostureLabel::CannotBuy,
        _ => PostureLabel::Unknown,
    };
    PostureBand {
        distribution: distribution
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect(),
        capability_distribution: BTreeMap::new(),
        dominant,
        confidence: 0.8,
        abstained,
        policy_version: "test".into(),
        basis_metric: None,
        assumptions: Vec::new(),
    }
}

fn tag_estimate(point: &str, distribution: &[(&str, f64)]) -> CategoricalEstimate {
    CategoricalEstimate {
        point: Some(point.to_string()),
        distribution: distribution
            .iter()
            .map(|(key, value)| ((*key).to_string(), *value))
            .collect(),
        source: Source::Inferred,
        confidence: Confidence::Low,
        basis: EstimateBasis::CalibratedPrior,
        assumptions: Vec::new(),
    }
}

fn unified_estimate(
    side: Side,
    roster_size: u32,
    unknown_slots: u32,
    team_metrics: BTreeMap<String, NumericEstimate>,
    team_tag: CategoricalEstimate,
    team_posture: PostureBand,
    players: Vec<UnifiedPlayerRow>,
) -> UnifiedEconomyEstimate {
    UnifiedEconomyEstimate {
        round: 1,
        side,
        phase: "freeze_end".into(),
        team: UnifiedTeamSummary {
            side,
            metrics: team_metrics,
            tags: BTreeMap::from([(TAG_TEAM_BUY.to_string(), team_tag)]),
            posture: team_posture,
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
        },
        players,
        unknown_slots,
        evidence: Default::default(),
        assumptions: Vec::new(),
        unknowns: Vec::new(),
        confidence: Confidence::Low,
        coverage: UnifiedCoverage {
            roster_size,
            known_players: roster_size.saturating_sub(unknown_slots),
            unknown_slots,
            ..Default::default()
        },
        versions: UnifiedVersions {
            contract_version: UNIFIED_CONTRACT_VERSION.to_string(),
            estimator_version: "self-test".into(),
            band_policy_version: "self-test".into(),
            ruleset_version: "cs2-2025.12".into(),
            price_table_version: "self-test".into(),
            input_strategy_ids: vec!["generic-rules".into()],
        },
        method: "self-test".into(),
        diagnostics: UnifiedDiagnostics::default(),
    }
}

fn player_row(
    id: &str,
    side: Side,
    metrics: BTreeMap<String, NumericEstimate>,
    tag: CategoricalEstimate,
    posture: PostureBand,
) -> UnifiedPlayerRow {
    UnifiedPlayerRow {
        slot: None,
        player_id: Some(id.to_string()),
        name: Some("redacted".into()),
        side,
        identified: true,
        identity_confidence: Confidence::High,
        metrics,
        tags: BTreeMap::from([(TAG_PLAYER_BUY.to_string(), tag)]),
        posture,
        source: Source::Inferred,
        confidence: Confidence::Low,
        basis: EstimateBasis::CalibratedPrior,
        assumptions: Vec::new(),
        unknowns: Vec::new(),
    }
}

fn record_for(unified: UnifiedEconomyEstimate) -> EvalPredictionRecord {
    EvalPredictionRecord {
        schema: PREDICTION_SCHEMA.to_string(),
        demo: "mini.dem".into(),
        demo_slug: "mini".into(),
        map: Some("de_test".into()),
        session: Some("synthetic-mini".into()),
        round: 1,
        side: unified.side,
        phase: "freeze_end".into(),
        evidence_regime: "roster_kda".into(),
        predictor: "self-test".into(),
        expert: None,
        oracle_regime: false,
        pov_relation: Some("own".into()),
        unified,
    }
}

fn check_metric_core() -> Result<String, String> {
    let doc = mini_doc();
    let round = &doc.rounds[0];
    let model = EconomyModel::builtin();
    let prices = PriceTable::default();
    let team_metrics = BTreeMap::from([
        ("preBuyMoney".to_string(), metric(2200.0, 1900.0, 2300.0)),
        ("postBuyMoney".to_string(), metric(400.0, 300.0, 600.0)),
        ("spent".to_string(), metric(1800.0, 1600.0, 2000.0)),
        ("equipValue".to_string(), metric(1400.0, 1300.0, 1600.0)),
    ]);
    let player_metrics = team_metrics.clone();
    let truth_posture = super::predictions::reference_posture_label(2000.0, Side::CT, 1, &prices);
    let team_posture_band = posture(
        truth_posture,
        &[("could_buy", 0.7), ("has_to_force", 0.3)],
        false,
    );
    let player_posture_band = posture(
        truth_posture,
        &[("could_buy", 0.7), ("has_to_force", 0.3)],
        false,
    );
    let unified = unified_estimate(
        Side::CT,
        1,
        0,
        team_metrics,
        tag_estimate("half", &[("half", 0.8), ("full", 0.2)]),
        team_posture_band,
        vec![player_row(
            "p1",
            Side::CT,
            player_metrics,
            tag_estimate("half", &[("half", 0.8), ("full", 0.2)]),
            player_posture_band,
        )],
    );
    let record = record_for(unified);
    let events = prepare_record_events(&record, &doc, round, &model, 5)?;
    let mut acc = MetricsAcc::new(true);
    acc.apply_record(&events);
    let report = acc.summarize(0);
    let team_pre = &report.team.numeric["preBuyMoney"];
    let team_spent = &report.team.numeric["spent"];
    if team_pre.mae != Some(200.0) || team_spent.mae != Some(300.0) {
        return Err(format!("unexpected MAE: {team_pre:?} {team_spent:?}"));
    }
    if report.team.numeric["spent"].interval_coverage != Some(0.0) {
        return Err("expected uncovered spent band in synthetic fixture".into());
    }
    if report.team.numeric["preBuyMoney"].interval_coverage != Some(1.0) {
        return Err("expected covered preBuyMoney band".into());
    }
    if report.team.buy_tag.accuracy != Some(1.0) || report.player.buy_tag.accuracy != Some(1.0) {
        return Err(format!(
            "unexpected tag accuracies: {:?} {:?}",
            report.team.buy_tag.accuracy, report.player.buy_tag.accuracy
        ));
    }
    if report.team.posture.accuracy != Some(1.0) {
        return Err(format!(
            "unexpected posture accuracy: {:?}",
            report.team.posture.accuracy
        ));
    }
    if report.teams_brier_invalid() {
        return Err("expected finite Brier score".into());
    }
    if report.coverage.player_matched_rows != 1 || report.coverage.player_missing_rows != 0 {
        return Err(format!(
            "unexpected player coverage: matched {} missing {}",
            report.coverage.player_matched_rows, report.coverage.player_missing_rows
        ));
    }
    Ok(format!(
        "team MAE pre={:?}, coverage={:?}, tag acc={:?}, posture acc={:?}",
        team_pre.mae,
        report.team.numeric["preBuyMoney"].interval_coverage,
        report.team.buy_tag.accuracy,
        report.team.posture.accuracy
    ))
}

trait ReportExt {
    fn teams_brier_invalid(&self) -> bool;
}

impl ReportExt for super::metrics::SliceReport {
    fn teams_brier_invalid(&self) -> bool {
        self.team
            .buy_tag
            .brier
            .map(|value| !value.is_finite())
            .unwrap_or(true)
    }
}

fn check_coherence() -> Result<String, String> {
    let doc = mini_doc();
    let round = &doc.rounds[0];
    let model = EconomyModel::builtin();
    let mut player_metrics = BTreeMap::new();
    player_metrics.insert("postBuyMoney".to_string(), metric(100.0, 50.0, 150.0));
    // Duplicate player row + contradictory team band + negative/inverted/cap values.
    let row = player_row(
        "p1",
        Side::CT,
        player_metrics.clone(),
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
    );
    let mut team_metrics = BTreeMap::new();
    team_metrics.insert("postBuyMoney".to_string(), metric(500.0, 400.0, 600.0));
    team_metrics.insert(
        "preBuyMoney".to_string(),
        metric(100_000.0, 100_000.0, 100_000.0),
    );
    let mut inverted = metric(-10.0, 0.0, 20.0);
    inverted.low = Some(10.0);
    inverted.high = Some(5.0);
    team_metrics.insert("spent".to_string(), inverted);
    let mut negative = metric(0.0, -5.0, 10.0);
    negative.low = Some(-5.0);
    negative.high = Some(10.0);
    team_metrics.insert("equipValue".to_string(), negative);
    let unified = unified_estimate(
        Side::CT,
        2,
        0,
        team_metrics,
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
        vec![row.clone(), row],
    );
    let record = record_for(unified);
    let events = prepare_record_events(&record, &doc, round, &model, 5)?;
    let coherence = &events.coherence;
    if coherence.team_player_band_disjoint == 0 {
        return Err("expected team/player band disjointness violation".into());
    }
    if coherence.negative_bounds == 0 || coherence.inverted_bands == 0 {
        return Err("expected negative/inverted band violations".into());
    }
    if coherence.cap_exceeded == 0 {
        return Err("expected cap violation".into());
    }
    if coherence.duplicate_player_rows == 0 || events.coverage.player_duplicate_rows == 0 {
        return Err("expected duplicate player row detection".into());
    }
    if coherence.point_outside_band == 0 {
        return Err("expected point-outside-band violation".into());
    }

    // Partial roster: known player lower bound exceeds team upper bound.
    let mut partial_player_metrics = BTreeMap::new();
    partial_player_metrics.insert("postBuyMoney".to_string(), metric(400.0, 400.0, 400.0));
    let partial_row = player_row(
        "p1",
        Side::CT,
        partial_player_metrics,
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
    );
    let mut partial_team_metrics = BTreeMap::new();
    partial_team_metrics.insert("postBuyMoney".to_string(), metric(300.0, 200.0, 350.0));
    let unified_partial = unified_estimate(
        Side::CT,
        3,
        2,
        partial_team_metrics,
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
        vec![partial_row],
    );
    let partial_record = record_for(unified_partial);
    let partial_events = prepare_record_events(&partial_record, &doc, round, &model, 5)?;
    if partial_events.coherence.team_player_partial_impossible == 0 {
        return Err("expected partial roster impossible lower bound violation".into());
    }
    if partial_events.coverage.unknown_slots != 2 || partial_events.coverage.roster_complete {
        return Err("expected explicit unknown slots / partial roster accounting".into());
    }
    Ok(format!(
        "disjoint={} negative={} inverted={} cap={} duplicate={} partialImpossible={}",
        coherence.team_player_band_disjoint,
        coherence.negative_bounds,
        coherence.inverted_bands,
        coherence.cap_exceeded,
        coherence.duplicate_player_rows,
        partial_events.coherence.team_player_partial_impossible
    ))
}

fn run_baseline_round1() -> Result<(EvalPredictionRecord, EvalPredictionRecord), String> {
    let doc = synthetic_doc(false);
    let model = EconomyModel::builtin();
    let registry = StrategyRegistry::builtin();
    let context = strategy_context_for(&model);
    let regime = parse_regime("roster_kda")?;
    let pov = doc.resolve_pov(None);
    let frames = build_side_frames(&doc, Side::CT, &regime, pov.as_ref());
    let mut config = UnifiedAssemblerConfig::default();
    config.roster_size = 5;
    let mut runner = BaselineRunner::new(&model, &registry, &context, "generic-rules", 16);
    runner.assembler_config = config;
    let mut records = Vec::new();
    for round_number in [1u32, 2] {
        let round = doc.round(round_number).ok_or("missing round")?;
        records.push(runner.predict_round(
            "synthetic-eval",
            "synthetic_eval.dem",
            Some("de_synthetic"),
            Some("synthetic-synthetic-eval"),
            &doc,
            round,
            Side::CT,
            &regime,
            &frames,
            pov.as_ref(),
        )?);
    }
    Ok((records[0].clone(), records[1].clone()))
}

fn check_baseline_pipeline() -> Result<String, String> {
    let (first_a, second_a) = run_baseline_round1()?;
    let (first_b, second_b) = run_baseline_round1()?;
    let json_a = serde_json::to_string(&first_a).map_err(|err| err.to_string())?;
    let json_b = serde_json::to_string(&first_b).map_err(|err| err.to_string())?;
    if json_a != json_b {
        return Err("baseline pipeline output is not deterministic across repeated runs".into());
    }
    if serde_json::to_string(&second_a).map_err(|err| err.to_string())?
        != serde_json::to_string(&second_b).map_err(|err| err.to_string())?
    {
        return Err("baseline pipeline round 2 output is not deterministic".into());
    }
    if first_a.unified.team.metrics.is_empty() {
        return Err("baseline unified output has no team metrics".into());
    }
    if first_a.unified.players.is_empty() {
        return Err("baseline unified output has no player rows for resolved roster".into());
    }
    Ok(format!(
        "expected deterministic records; team rows={} players={}",
        first_a.unified.team.metrics.len(),
        first_a.unified.players.len()
    ))
}

fn check_causal_canary() -> Result<String, String> {
    let doc_a = synthetic_doc(false);
    let doc_b = synthetic_doc(true);
    let model = EconomyModel::builtin();
    let registry = StrategyRegistry::builtin();
    let context = strategy_context_for(&model);
    let regime = parse_regime("killfeed_kda")?;
    let pov_a = doc_a.resolve_pov(None);
    let pov_b = doc_b.resolve_pov(None);
    let frames_a = build_side_frames(&doc_a, Side::CT, &regime, pov_a.as_ref());
    let frames_b = build_side_frames(&doc_b, Side::CT, &regime, pov_b.as_ref());
    // Freeze frames must never contain current-round kills/outcome.
    if frames_a[&1].freeze.outcome.is_some() || !frames_a[&1].freeze.kills.is_empty() {
        return Err("freeze frame contains current-round outcome/kills".into());
    }
    if frames_b[&2].completed.kills == frames_a[&2].completed.kills {
        return Err("canary mutation did not change future completed frame".into());
    }
    let mut runner = BaselineRunner::new(&model, &registry, &context, "generic-rules", 16);
    runner.assembler_config = UnifiedAssemblerConfig {
        roster_size: 5,
        ..Default::default()
    };
    let round_a = doc_a.round(1).ok_or("missing round")?;
    let round_b = doc_b.round(1).ok_or("missing round")?;
    let pred_a = runner.predict_round(
        "synthetic-eval",
        "synthetic_eval.dem",
        Some("de_synthetic"),
        Some("synthetic-synthetic-eval"),
        &doc_a,
        round_a,
        Side::CT,
        &regime,
        &frames_a,
        pov_a.as_ref(),
    )?;
    let pred_b = runner.predict_round(
        "synthetic-eval",
        "synthetic_eval.dem",
        Some("de_synthetic"),
        Some("synthetic-synthetic-eval"),
        &doc_b,
        round_b,
        Side::CT,
        &regime,
        &frames_b,
        pov_b.as_ref(),
    )?;
    if pred_a.unified != pred_b.unified {
        return Err("future-round mutation leaked into round-1 prediction".into());
    }
    // The completed frame for the future round differs, but round-1 prediction is
    // unchanged; also verify future kills are absent from round-1 history.
    if frames_a[&1].completed.kills.len() != 1 {
        return Err("expected one round-1 kill in completed frame".into());
    }
    Ok("future-round mutation left round-1 prediction unchanged".into())
}

fn check_leave_out_subtraction() -> Result<String, String> {
    let doc = mini_doc();
    let round = &doc.rounds[0];
    let model = EconomyModel::builtin();
    let team_metrics = BTreeMap::from([
        ("preBuyMoney".to_string(), metric(2000.0, 1900.0, 2100.0)),
        ("postBuyMoney".to_string(), metric(500.0, 400.0, 600.0)),
        ("spent".to_string(), metric(1500.0, 1400.0, 1600.0)),
        ("equipValue".to_string(), metric(1500.0, 1400.0, 1600.0)),
    ]);
    let unified = unified_estimate(
        Side::CT,
        1,
        0,
        team_metrics.clone(),
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
        vec![player_row(
            "p1",
            Side::CT,
            team_metrics,
            tag_estimate("half", &[("half", 0.8)]),
            posture("could_buy", &[("could_buy", 0.8)], false),
        )],
    );
    let mut record_a = record_for(unified.clone());
    record_a.demo_slug = "demo_a".into();
    let mut record_b = record_for(unified);
    record_b.demo_slug = "demo_b".into();
    let events_a = prepare_record_events(&record_a, &doc, round, &model, 5)?;
    let events_b = prepare_record_events(&record_b, &doc, round, &model, 5)?;
    let mut overall = MetricsAcc::new(true);
    let mut slice_a = MetricsAcc::new(false);
    let mut slice_b = MetricsAcc::new(false);
    overall.apply_record(&events_a);
    overall.apply_record(&events_b);
    slice_a.apply_record(&events_a);
    slice_b.apply_record(&events_b);
    let fold_without_a = overall.subtract(&slice_a).summarize(0);
    let direct_b = slice_b.summarize(0);
    if fold_without_a.team.numeric["preBuyMoney"].mae != direct_b.team.numeric["preBuyMoney"].mae
        || fold_without_a.coverage.records != direct_b.coverage.records
    {
        return Err("leave-out additive subtraction differs from direct slice".into());
    }
    Ok("additive leave-out fold matches direct held-in slice".into())
}

fn check_record_roundtrip() -> Result<String, String> {
    let doc = mini_doc();
    let round = &doc.rounds[0];
    let model = EconomyModel::builtin();
    let team_metrics = BTreeMap::from([("postBuyMoney".to_string(), metric(500.0, 400.0, 600.0))]);
    let unified = unified_estimate(
        Side::CT,
        1,
        0,
        team_metrics,
        tag_estimate("half", &[("half", 0.8)]),
        posture("could_buy", &[("could_buy", 0.8)], false),
        vec![player_row(
            "p1",
            Side::CT,
            BTreeMap::new(),
            tag_estimate("half", &[("half", 0.8)]),
            posture("could_buy", &[("could_buy", 0.8)], false),
        )],
    );
    let record = record_for(unified);
    let _ = prepare_record_events(&record, &doc, round, &model, 5)?;
    let json = serde_json::to_string(&record).map_err(|err| err.to_string())?;
    let parsed: EvalPredictionRecord =
        serde_json::from_str(&json).map_err(|err| err.to_string())?;
    if parsed != record {
        return Err("prediction record JSON round-trip mismatch".into());
    }
    Ok("prediction record serializes/deserializes deterministically".into())
}

fn check_semantic_review() -> Result<String, String> {
    let doc = mini_doc();
    let round = &doc.rounds[0];
    let model = EconomyModel::builtin();
    let team_metrics = BTreeMap::from([
        ("preBuyMoney".to_string(), metric(2000.0, 1800.0, 2200.0)),
        ("postBuyMoney".to_string(), metric(400.0, 300.0, 600.0)),
        ("spent".to_string(), metric(1600.0, 1500.0, 1700.0)),
        ("equipValue".to_string(), metric(1500.0, 1400.0, 1600.0)),
    ]);
    let unified = unified_estimate(
        Side::CT,
        1,
        0,
        team_metrics.clone(),
        tag_estimate("half", &[("half", 0.8), ("full", 0.2)]),
        posture("could_buy", &[("could_buy", 0.8), ("unknown", 0.2)], false),
        vec![player_row(
            "p1",
            Side::CT,
            team_metrics,
            tag_estimate("half", &[("half", 0.8), ("full", 0.2)]),
            posture("could_buy", &[("could_buy", 0.8), ("unknown", 0.2)], false),
        )],
    );
    let record = record_for(unified);
    let review = build_round_review(&record, &doc, round, &model, 5)?;
    if review.schema != super::review::REVIEW_SCHEMA {
        return Err("review record schema mismatch".into());
    }
    let post = review
        .team
        .metric_deltas
        .get("postBuyMoney")
        .ok_or("review omitted team postBuyMoney comparison")?;
    if post.delta != Some(-100.0) || post.band_covered != Some(true) {
        return Err(format!("unexpected team postBuy comparison: {post:?}"));
    }
    if review.players.len() != 1 || review.players[0].status != ReviewPlayerStatus::Matched {
        return Err(format!(
            "unexpected player review rows: {:?}",
            review.players
        ));
    }
    let end_cash = review.players[0]
        .truth
        .as_ref()
        .and_then(|truth| truth.metrics.get("roundEndCash"))
        .ok_or("review omitted player roundEndCash truth")?;
    if end_cash.basis.as_deref() != Some("rule_derived") {
        return Err(format!(
            "unexpected end-cash truth basis: {:?}",
            end_cash.basis
        ));
    }
    if !review.severity_score.is_finite() || review.severity_score <= 0.0 {
        return Err(format!(
            "invalid review severity score: {}",
            review.severity_score
        ));
    }
    let json = serde_json::to_string(&review).map_err(|err| err.to_string())?;
    let parsed: super::review::RoundReviewRecord =
        serde_json::from_str(&json).map_err(|err| err.to_string())?;
    if parsed != review {
        return Err("review record JSON round-trip mismatch".into());
    }
    Ok(format!(
        "review record deterministic; {} player row(s), severity={:.1}",
        review.players.len(),
        review.severity_score
    ))
}

fn check_vision_prepass_helpers() -> Result<String, String> {
    use crate::core::vision::killfeed_detector::DetectorImage;
    use crate::core::vision::killfeed_pipeline::PipelineConfig;
    use crate::core::vision::scoreboard_detector::{
        ScoreboardDetectorConfig, ScoreboardImage, ScoreboardInputKind,
    };

    let killfeed_image =
        DetectorImage::rgb(409, 184, vec![100; 409 * 184 * 3]).map_err(|err| err.to_string())?;
    let killfeed = killfeed_prepass(&killfeed_image, &[], (0, 0), &PipelineConfig::default())?;
    if killfeed.row_count != killfeed.rows.len()
        || !killfeed.semantics.assister_is_not_killer
        || killfeed.semantics.economy_inferred
        || killfeed.semantics.assists_pay_kill_reward
    {
        return Err("unexpected killfeed prepass summary semantics".into());
    }
    let scoreboard_image = ScoreboardImage::rgb_from_fn(640, 360, |_, _| (18, 18, 20))
        .map_err(|err| err.to_string())?;
    let scoreboard = scoreboard_prepass(
        &scoreboard_image,
        ScoreboardInputKind::FullFrame,
        (0, 0),
        &ScoreboardDetectorConfig::default(),
    )?;
    if !scoreboard.presence_score.is_finite() {
        return Err("scoreboard prepass returned non-finite score".into());
    }
    let combined = combine_prepass(Some(killfeed), Some(scoreboard), Vec::new());
    if !combined.note.contains("no OCR") {
        return Err("vision prepass summary missing explicit no-OCR note".into());
    }
    Ok(format!(
        "deterministic vision prepass helpers ran without OCR: killfeed rows={}, scoreboard score={:.3}",
        combined
            .killfeed
            .as_ref()
            .map(|k| k.row_count)
            .unwrap_or(0),
        combined
            .scoreboard
            .as_ref()
            .map(|s| s.presence_score)
            .unwrap_or(0.0)
    ))
}

fn check_joint_predictor_pipeline() -> Result<String, String> {
    use super::model::build_side_frames;
    let doc = synthetic_doc(false);
    let model = EconomyModel::builtin();
    let registry = StrategyRegistry::builtin();
    let context = strategy_context_for(&model);
    let regime = parse_regime("scoreboard_money_oracle")?;
    let pov = doc.resolve_pov(None);
    let frames = build_side_frames(&doc, Side::CT, &regime, pov.as_ref());
    let round = &doc.rounds[0];
    let runner = BaselineRunner::new(&model, &registry, &context, "generic-rules", 16)
        .with_predictor_kind(EvalPredictorKind::UnifiedJoint)
        .with_joint_config(JointPosteriorConfig {
            sample_count: 64,
            ..Default::default()
        });
    let first = runner.predict_round(
        "synthetic-mini",
        "synthetic_eval.dem",
        Some("de_synthetic"),
        Some("synthetic-mini"),
        &doc,
        round,
        Side::CT,
        &regime,
        &frames,
        pov.as_ref(),
    )?;
    let second = runner.predict_round(
        "synthetic-mini",
        "synthetic_eval.dem",
        Some("de_synthetic"),
        Some("synthetic-mini"),
        &doc,
        round,
        Side::CT,
        &regime,
        &frames,
        pov.as_ref(),
    )?;
    if first != second {
        return Err("joint predictor output is not deterministic".into());
    }
    if first.predictor != super::predictions::JOINT_PREDICTOR_LABEL {
        return Err(format!("unexpected predictor label {}", first.predictor));
    }
    if first.unified.versions.estimator_version != UNIFIED_JOINT_VERSION {
        return Err("joint predictor did not emit joint estimator version".into());
    }
    if first
        .unified
        .team
        .metrics
        .get("postBuyMoney")
        .and_then(|metric| metric.point)
        .is_none()
    {
        return Err("joint predictor omitted team postBuyMoney".into());
    }
    if first.unified.players.is_empty() {
        return Err("scoreboard_money_oracle joint prediction should contain player rows".into());
    }
    let cap = f64::from(model.rules.money_cap);
    for row in &first.unified.players {
        for metric in row.metrics.values() {
            if let (Some(low), Some(high)) = (metric.low, metric.high) {
                if low < 0.0 || high > cap || low > high {
                    return Err(format!("invalid joint player band [{low}, {high}]"));
                }
            }
        }
    }
    Ok(format!(
        "joint predictor deterministic; {} player row(s), estimator_version={}",
        first.unified.players.len(),
        first.unified.versions.estimator_version
    ))
}
