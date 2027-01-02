use super::*;
use crate::core::economy_estimation::estimates::{
    CategoricalEstimate, EconomyEstimate, EstimateBasis, ModelVersions, NumericEstimate,
    METRIC_EQUIP_VALUE, METRIC_NEXT_PRE_BUY_MONEY, METRIC_POST_BUY_MONEY, METRIC_PRE_BUY_MONEY,
    METRIC_SPENT,
};
use crate::core::economy_estimation::observations::{
    EconomyObservation, EconomyObservationBatch, KillAssisterObservation, KillObservation,
    PlayerStateObservation, RosterObservation, ScoreboardRowObservation,
};
use crate::core::economy_estimation::subjects::{EconomySubject, ResolvedSubject};
use crate::core::economy_estimation::unified::assembler::assemble_unified_baseline;
use crate::core::economy_estimation::unified::evidence::EvidenceCompiler;
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{PriceTable, RuleTable, Side};
use std::collections::BTreeMap;

fn band(low: f64, high: f64) -> NumericEstimate {
    NumericEstimate::new(
        Some((low + high) / 2.0),
        Some(low),
        Some(high),
        Source::Inferred,
        Confidence::Low,
        EstimateBasis::CalibratedPrior,
    )
}

fn exact(value: f64, source: Source) -> NumericEstimate {
    NumericEstimate::new(
        Some(value),
        Some(value),
        Some(value),
        source,
        if source == Source::Gsi {
            Confidence::High
        } else {
            Confidence::Medium
        },
        if source == Source::Gsi {
            EstimateBasis::DirectObservation
        } else {
            EstimateBasis::DeterministicRules
        },
    )
}

fn metric_map(pre: f64, post: f64, equip: f64) -> BTreeMap<String, NumericEstimate> {
    BTreeMap::from([
        (
            METRIC_PRE_BUY_MONEY.to_string(),
            exact(pre, Source::Inferred),
        ),
        (
            METRIC_POST_BUY_MONEY.to_string(),
            exact(post, Source::Inferred),
        ),
        (
            METRIC_SPENT.to_string(),
            exact(pre - post, Source::Inferred),
        ),
        (
            METRIC_EQUIP_VALUE.to_string(),
            exact(equip, Source::Inferred),
        ),
    ])
}

#[allow(clippy::too_many_arguments)]
fn make_team_estimate(
    round: u32,
    side: Side,
    metrics: BTreeMap<String, NumericEstimate>,
    players: Vec<(
        &str,
        &str,
        u32,
        BTreeMap<String, NumericEstimate>,
        BTreeMap<String, CategoricalEstimate>,
    )>,
) -> EconomyEstimate {
    let player_rows = players
        .into_iter()
        .map(|(id, name, slot, metrics, tags)| PlayerEconomyEstimate {
            player_id: Some(id.to_string()),
            name: Some(name.to_string()),
            side,
            slot: Some(slot),
            identified: true,
            metrics,
            tags,
            source: Source::Inferred,
            confidence: Confidence::Low,
            basis: EstimateBasis::CalibratedPrior,
            assumptions: Vec::new(),
            unknowns: Vec::new(),
        })
        .collect();
    EconomyEstimate {
        subject: EconomySubject::Team { side },
        resolved: ResolvedSubject::Team { side },
        round,
        phase: MOMENT_FREEZE_END.to_string(),
        metrics,
        tags: BTreeMap::new(),
        players: player_rows,
        source: Source::Inferred,
        confidence: Confidence::Low,
        basis: EstimateBasis::CalibratedPrior,
        assumptions: Vec::new(),
        unknowns: Vec::new(),
        evidence: Default::default(),
        versions: ModelVersions {
            strategy_id: "test-expert".to_string(),
            estimator_version: "test-1".to_string(),
            calibration_version: "test-cal".to_string(),
            ruleset_version: "cs2-2025.12".to_string(),
        },
        method: "test_expert".to_string(),
        interval_nominal_coverage: 0.8,
    }
}

fn input<'a>(
    round: u32,
    side: Side,
    team: &'a EconomyEstimate,
    observations: Option<&'a RoundObservationSnapshot>,
    rules: &'a RuleTable,
    prices: &'a PriceTable,
) -> UnifiedAssembleInput<'a> {
    UnifiedAssembleInput {
        round,
        side,
        phase: MOMENT_FREEZE_END,
        team_estimate: Some(team),
        player_estimates: &[],
        observations,
        rules,
        prices,
    }
}

fn fast_config() -> JointPosteriorConfig {
    JointPosteriorConfig {
        sample_count: 128,
        ..Default::default()
    }
}

#[test]
fn full_roster_posterior_is_deterministic_and_team_sum_is_from_same_samples() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(4000.0, 6000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(1000.0, 3000.0)),
        (METRIC_SPENT.to_string(), band(2000.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(2000.0, 5000.0)),
    ]);
    let p1 = metric_map(3000.0, 1000.0, 2000.0);
    let p2 = metric_map(3000.0, 1000.0, 2500.0);
    let team = make_team_estimate(
        5,
        Side::T,
        metrics,
        vec![
            ("p1", "alice", 0, p1, BTreeMap::new()),
            ("p2", "bob", 1, p2, BTreeMap::new()),
        ],
    );
    let snapshot = RoundObservationSnapshot {
        round: 5,
        roster: vec![
            RosterObservation {
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
            RosterObservation {
                player_id: Some("p2".into()),
                name: Some("bob".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let assemble_input = input(5, Side::T, &team, Some(&snapshot), &rules, &prices);
    let config = UnifiedAssemblerConfig {
        roster_size: 2,
        ..Default::default()
    };
    let first = assemble_unified_posterior(&assemble_input, &config, None, &fast_config());
    let second = assemble_unified_posterior(&assemble_input, &config, None, &fast_config());
    assert_eq!(
        first, second,
        "seeded joint posterior must be deterministic"
    );
    assert_eq!(first.method, UNIFIED_JOINT_METHOD);
    assert_eq!(first.versions.estimator_version, UNIFIED_JOINT_VERSION);
    assert_eq!(first.coverage.roster_size, 2);
    assert_eq!(first.unknown_slots, 0);
    assert_eq!(first.players.len(), 2);
    let sum_post: f64 = first
        .players
        .iter()
        .filter_map(|row| row.metrics.get(METRIC_POST_BUY_MONEY)?.point)
        .sum();
    let team_post = first.team.metrics[METRIC_POST_BUY_MONEY]
        .point
        .expect("team post point");
    assert!(
        (sum_post - team_post).abs() < 1e-6,
        "team posterior point must equal sum of same-sample player marginals: {sum_post} vs {team_post}"
    );
    // Same invariant holds for interval bounds because team and players share
    // the exact same sample weights.
    let sum_low: f64 = first
        .players
        .iter()
        .filter_map(|row| row.metrics.get(METRIC_POST_BUY_MONEY)?.low)
        .sum();
    let team_low = first.team.metrics[METRIC_POST_BUY_MONEY]
        .low
        .expect("team low");
    let sum_high: f64 = first
        .players
        .iter()
        .filter_map(|row| row.metrics.get(METRIC_POST_BUY_MONEY)?.high)
        .sum();
    let team_high = first.team.metrics[METRIC_POST_BUY_MONEY]
        .high
        .expect("team high");
    assert!((sum_low - team_low).abs() < 1e-6);
    assert!((sum_high - team_high).abs() < 1e-6);
}

#[test]
fn skewed_wide_prior_bands_stay_centered_on_point_and_respect_caps() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let skewed = |point: f64, low: f64, high: f64| {
        NumericEstimate::new(
            Some(point),
            Some(low),
            Some(high),
            Source::Inferred,
            Confidence::Low,
            EstimateBasis::CalibratedPrior,
        )
    };
    // Asymmetric envelope like a mixture of experts: low point with a wide
    // upper tail. Uniform band sampling used to inflate every player mean far
    // above the point; the joint point should stay near the sum of player
    // points, bands should contain their points, and caps should hold.
    let player_metrics = || {
        BTreeMap::from([
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                skewed(3000.0, 1000.0, 16000.0),
            ),
            (
                METRIC_POST_BUY_MONEY.to_string(),
                skewed(1500.0, 0.0, 15000.0),
            ),
            (METRIC_SPENT.to_string(), skewed(1500.0, 0.0, 15000.0)),
            (
                METRIC_EQUIP_VALUE.to_string(),
                skewed(2200.0, 400.0, 6000.0),
            ),
        ])
    };
    let team_metrics = BTreeMap::from([
        (
            METRIC_PRE_BUY_MONEY.to_string(),
            skewed(15000.0, 9000.0, 60000.0),
        ),
        (
            METRIC_POST_BUY_MONEY.to_string(),
            skewed(7500.0, 500.0, 55000.0),
        ),
        (METRIC_SPENT.to_string(), skewed(7500.0, 500.0, 20000.0)),
        (
            METRIC_EQUIP_VALUE.to_string(),
            skewed(14000.0, 4000.0, 25000.0),
        ),
    ]);
    let team = make_team_estimate(
        9,
        Side::CT,
        team_metrics,
        vec![
            ("p1", "alice", 0, player_metrics(), BTreeMap::new()),
            ("p2", "bob", 1, player_metrics(), BTreeMap::new()),
            ("p3", "cara", 2, player_metrics(), BTreeMap::new()),
            ("p4", "drew", 3, player_metrics(), BTreeMap::new()),
            ("p5", "erin", 4, player_metrics(), BTreeMap::new()),
        ],
    );
    let config = UnifiedAssemblerConfig {
        roster_size: 5,
        ..Default::default()
    };
    let out = assemble_unified_posterior(
        &input(9, Side::CT, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let team_pre = out.team.metrics[METRIC_PRE_BUY_MONEY].point.unwrap();
    let team_post = out.team.metrics[METRIC_POST_BUY_MONEY].point.unwrap();
    assert!(
        team_pre > 9000.0 && team_pre < 26000.0,
        "skewed team pre-buy point should stay near the player prior sum, got {team_pre}"
    );
    assert!(
        team_post > 3000.0 && team_post < 16000.0,
        "skewed team post-buy point should stay near the player prior sum, got {team_post}"
    );
    let cap = f64::from(rules.money_cap);
    for row in &out.players {
        for (metric_key, metric) in &row.metrics {
            let (Some(point), Some(low), Some(high)) = (metric.point, metric.low, metric.high)
            else {
                continue;
            };
            assert!(
                low <= point && point <= high,
                "{metric_key}: {low}..{point}..{high}"
            );
            assert!(low >= 0.0, "{metric_key} negative bound {low}");
            assert!(
                high <= cap + 1.0,
                "{metric_key} cap exceeded: {high} > {cap}"
            );
        }
    }
    for (metric_key, metric) in &out.team.metrics {
        let (Some(point), Some(low), Some(high)) = (metric.point, metric.low, metric.high) else {
            continue;
        };
        assert!(
            low <= point && point <= high,
            "team {metric_key}: {low}..{point}..{high}"
        );
        assert!(
            high <= cap * 5.0 + 1.0,
            "team {metric_key} cap exceeded: {high} > {}",
            cap * 5.0
        );
    }
}

#[test]
fn partial_roster_keeps_unknown_slots_explicit_and_team_point_is_known_plus_latent() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let team_metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(4000.0, 8000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(2000.0, 4000.0)),
        (METRIC_SPENT.to_string(), band(2000.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(2000.0, 5000.0)),
    ]);
    let team = make_team_estimate(
        6,
        Side::CT,
        team_metrics,
        vec![
            (
                "p1",
                "alice",
                0,
                metric_map(3000.0, 1000.0, 2000.0),
                BTreeMap::new(),
            ),
            (
                "p2",
                "bob",
                1,
                metric_map(3000.0, 1000.0, 2000.0),
                BTreeMap::new(),
            ),
        ],
    );
    let snapshot = RoundObservationSnapshot {
        round: 6,
        roster: vec![
            RosterObservation {
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::CT),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
            RosterObservation {
                player_id: Some("p2".into()),
                name: Some("bob".into()),
                side: Some(Side::CT),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let assemble_input = input(6, Side::CT, &team, Some(&snapshot), &rules, &prices);
    let out = assemble_unified_posterior(
        &assemble_input,
        &UnifiedAssemblerConfig::default(),
        None,
        &fast_config(),
    );
    assert_eq!(out.unknown_slots, 3);
    assert_eq!(out.coverage.unknown_slots, 3);
    assert_eq!(out.players.len(), 2);
    assert!(out.players.iter().all(|row| row.player_id.is_some()));
    assert!(out.players.iter().all(|row| row.name.is_some()));
    let unknown_post = out.diagnostics.unknown_slot_metrics[METRIC_POST_BUY_MONEY]
        .point
        .expect("latent unknown slot post band");
    let known_post: f64 = out
        .players
        .iter()
        .map(|row| row.metrics[METRIC_POST_BUY_MONEY].point.unwrap())
        .sum();
    let team_post = out.team.metrics[METRIC_POST_BUY_MONEY].point.unwrap();
    assert!(
        (known_post + unknown_post - team_post).abs() < 1e-6,
        "team point must equal known player marginal sum + latent unknown-slot marginal sum"
    );
    assert!(
        unknown_post > 0.0,
        "unknown slots must not be silently treated as zero"
    );
    let team_pre = out.team.metrics[METRIC_PRE_BUY_MONEY].point.unwrap();
    let team_spent = out.team.metrics[METRIC_SPENT].point.unwrap();
    assert!(
        (team_pre - (team_post + team_spent)).abs() < 1e-6,
        "partial roster team points must preserve pre = post + spent: {team_pre} vs {team_post} + {team_spent}"
    );
    let unknown_pre = out.diagnostics.unknown_slot_metrics[METRIC_PRE_BUY_MONEY]
        .point
        .expect("latent unknown slot pre band");
    let unknown_spent = out.diagnostics.unknown_slot_metrics[METRIC_SPENT]
        .point
        .expect("latent unknown slot spent band");
    assert!(
        (unknown_pre - (unknown_post + unknown_spent)).abs() < 1e-6,
        "latent unknown-slot points must preserve pre = post + spent: {unknown_pre} vs {unknown_post} + {unknown_spent}"
    );
    assert!(out
        .unknowns
        .iter()
        .any(|unknown| unknown.path == "team.unknownSlots"));
}

#[test]
fn observed_team_total_and_player_fact_constrain_the_same_joint_state() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let team_metrics = BTreeMap::from([
        (
            METRIC_PRE_BUY_MONEY.to_string(),
            exact(8000.0, Source::Inferred),
        ),
        (
            METRIC_POST_BUY_MONEY.to_string(),
            exact(8000.0, Source::Inferred),
        ),
        (METRIC_SPENT.to_string(), exact(0.0, Source::Inferred)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
    ]);
    let wide_player = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(0.0, 8000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 8000.0)),
        (METRIC_SPENT.to_string(), band(0.0, 8000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
    ]);
    let team = make_team_estimate(
        7,
        Side::T,
        team_metrics,
        vec![
            ("p1", "alice", 0, wide_player.clone(), BTreeMap::new()),
            ("p2", "bob", 1, wide_player, BTreeMap::new()),
        ],
    );
    let snapshot = RoundObservationSnapshot {
        round: 7,
        roster: vec![
            RosterObservation {
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
            RosterObservation {
                player_id: Some("p2".into()),
                name: Some("bob".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let config = UnifiedAssemblerConfig {
        roster_size: 2,
        ..Default::default()
    };
    let without_player = assemble_unified_posterior(
        &input(7, Side::T, &team, Some(&snapshot), &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let team_point = without_player.team.metrics[METRIC_POST_BUY_MONEY]
        .point
        .unwrap();
    assert!(
        (team_point - 8000.0).abs() < 900.0,
        "observed team total should pull derived team sum toward 8000: {team_point}"
    );
    let p2_width_without = {
        let metric = &without_player.players[1].metrics[METRIC_POST_BUY_MONEY];
        metric.high.unwrap() - metric.low.unwrap()
    };
    let mut with_player_snapshot = snapshot.clone();
    with_player_snapshot.players.push(PlayerStateObservation {
        moment: Some(MOMENT_FREEZE_END.to_string()),
        player_id: Some("p1".into()),
        name: Some("alice".into()),
        side: Some(Side::T),
        money: Some(2000),
        source: Source::Gsi,
        confidence: 1.0,
        ..Default::default()
    });
    let with_player = assemble_unified_posterior(
        &input(
            7,
            Side::T,
            &team,
            Some(&with_player_snapshot),
            &rules,
            &prices,
        ),
        &config,
        None,
        &fast_config(),
    );
    let p1_post = &with_player.players[0].metrics[METRIC_POST_BUY_MONEY];
    assert_eq!(p1_post.point, Some(2000.0));
    assert_eq!(p1_post.low, Some(2000.0));
    assert_eq!(p1_post.high, Some(2000.0));
    let team_post = with_player.team.metrics[METRIC_POST_BUY_MONEY]
        .point
        .unwrap();
    let p2_post = with_player.players[1].metrics[METRIC_POST_BUY_MONEY]
        .point
        .unwrap();
    assert!((team_post - (p1_post.point.unwrap() + p2_post)).abs() < 1e-6);
    let p2_width_with = {
        let metric = &with_player.players[1].metrics[METRIC_POST_BUY_MONEY];
        metric.high.unwrap() - metric.low.unwrap()
    };
    assert!(
        p2_width_with < p2_width_without * 0.75,
        "direct player fact should tighten the correlated teammate/team posterior: {p2_width_with} vs {p2_width_without}"
    );
}

#[test]
fn half_start_pre_buy_is_exact_for_named_and_unknown_slots() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let team_metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 4000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(500.0, 4000.0)),
        (METRIC_SPENT.to_string(), band(0.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
    ]);
    let team = make_team_estimate(
        1,
        Side::T,
        team_metrics,
        vec![
            (
                "p1",
                "alice",
                0,
                metric_map(3000.0, 0.0, 800.0),
                BTreeMap::new(),
            ),
            (
                "p2",
                "bob",
                1,
                metric_map(3000.0, 0.0, 800.0),
                BTreeMap::new(),
            ),
        ],
    );
    let arena = input(1, Side::T, &team, None, &rules, &prices);
    let out = assemble_unified_posterior(
        &arena,
        &UnifiedAssemblerConfig::default(),
        None,
        &fast_config(),
    );
    let start = rules.start_money_for_round(1).unwrap() as f64;
    assert_eq!(out.players.len(), 2);
    for row in &out.players {
        let metric = &row.metrics[METRIC_PRE_BUY_MONEY];
        assert_eq!(metric.low, Some(start));
        assert_eq!(metric.high, Some(start));
    }
    let team_pre = &out.team.metrics[METRIC_PRE_BUY_MONEY];
    assert_eq!(team_pre.low, Some(start * 5.0));
    assert_eq!(team_pre.high, Some(start * 5.0));
    assert!(!out.diagnostics.unknown_slot_metrics.is_empty());
}

fn evidence_view_with_two_kills(round: u32) -> EvidenceView {
    let mut compiler = EvidenceCompiler::new();
    let batch = EconomyObservationBatch {
        batch_id: "joint-kill-tests".into(),
        round,
        moment: "live".into(),
        observed_at_ms: 100,
        source: Source::Gsi,
        channel: "gsi_killfeed".into(),
        confidence: 1.0,
        observations: vec![
            EconomyObservation::Kill(KillObservation {
                attacker_id: Some("k1".into()),
                attacker_name: Some("killer".into()),
                attacker_side: Some(Side::T),
                victim_id: Some("c1".into()),
                victim_name: Some("enemy".into()),
                victim_side: Some(Side::CT),
                assister_id: Some("a1".into()),
                assister_name: Some("assister".into()),
                assists: vec![KillAssisterObservation {
                    player_id: Some("a1".into()),
                    name: Some("assister".into()),
                }],
                weapon: Some("ak47".into()),
                observed_at_ms: Some(100),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            }),
            EconomyObservation::Kill(KillObservation {
                attacker_id: Some("c2".into()),
                attacker_name: Some("enemy_killer".into()),
                attacker_side: Some(Side::CT),
                victim_id: Some("v2".into()),
                victim_name: Some("victim".into()),
                victim_side: Some(Side::T),
                weapon: Some("m4a1".into()),
                observed_at_ms: Some(120),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            }),
        ],
    };
    compiler
        .ingest_economy_batch(&batch, &[])
        .expect("ingest evidence batch");
    compiler.compile_round(round, 200)
}

#[test]
fn kill_evidence_applies_death_weapon_and_kill_reward_once_without_assister_reward_or_team_weapon_loss(
) {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let next_pre = |value: f64| {
        BTreeMap::from([
            (
                METRIC_NEXT_PRE_BUY_MONEY.to_string(),
                exact(value, Source::Inferred),
            ),
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                exact(3000.0, Source::Inferred),
            ),
            (
                METRIC_POST_BUY_MONEY.to_string(),
                exact(1000.0, Source::Inferred),
            ),
            (METRIC_SPENT.to_string(), exact(2000.0, Source::Inferred)),
            (
                METRIC_EQUIP_VALUE.to_string(),
                exact(2000.0, Source::Inferred),
            ),
        ])
    };
    let team = make_team_estimate(
        8,
        Side::T,
        BTreeMap::from([
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                exact(9000.0, Source::Inferred),
            ),
            (
                METRIC_POST_BUY_MONEY.to_string(),
                exact(3000.0, Source::Inferred),
            ),
            (METRIC_SPENT.to_string(), exact(6000.0, Source::Inferred)),
            (
                METRIC_EQUIP_VALUE.to_string(),
                exact(6000.0, Source::Inferred),
            ),
            (
                METRIC_NEXT_PRE_BUY_MONEY.to_string(),
                exact(3000.0, Source::Inferred),
            ),
        ]),
        vec![
            ("k1", "killer", 0, next_pre(1000.0), BTreeMap::new()),
            ("a1", "assister", 1, next_pre(1000.0), BTreeMap::new()),
            ("v2", "victim", 2, next_pre(1000.0), BTreeMap::new()),
        ],
    );
    let config = UnifiedAssemblerConfig {
        roster_size: 3,
        ..Default::default()
    };
    let without = assemble_unified_posterior(
        &input(8, Side::T, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let view = evidence_view_with_two_kills(8);
    let with = assemble_unified_posterior(
        &input(8, Side::T, &team, None, &rules, &prices),
        &config,
        Some(&view),
        &fast_config(),
    );
    let killer = with
        .players
        .iter()
        .find(|row| row.player_id.as_deref() == Some("k1"))
        .unwrap();
    let assister = with
        .players
        .iter()
        .find(|row| row.player_id.as_deref() == Some("a1"))
        .unwrap();
    let victim = with
        .players
        .iter()
        .find(|row| row.player_id.as_deref() == Some("v2"))
        .unwrap();
    assert_eq!(
        killer.metrics[METRIC_NEXT_PRE_BUY_MONEY].point,
        Some(1300.0),
        "resolved killer receives weapon-class kill reward once (ak47 +300)"
    );
    assert_eq!(
        assister.metrics[METRIC_NEXT_PRE_BUY_MONEY].point,
        Some(1000.0),
        "assister must never receive kill reward"
    );
    assert_eq!(
        victim.metrics[METRIC_NEXT_PRE_BUY_MONEY].point,
        Some(1000.0),
        "victim death does not create or remove cash in this interpretation"
    );
    // Death must not zero team/player equipment.
    assert_eq!(
        victim.metrics[METRIC_EQUIP_VALUE].point,
        without
            .players
            .iter()
            .find(|row| row.player_id.as_deref() == Some("v2"))
            .unwrap()
            .metrics[METRIC_EQUIP_VALUE]
            .point
    );
    assert_eq!(
        with.team.metrics[METRIC_EQUIP_VALUE].point,
        without.team.metrics[METRIC_EQUIP_VALUE].point
    );
    let expected_team_next = without.team.metrics[METRIC_NEXT_PRE_BUY_MONEY]
        .point
        .unwrap()
        + 300.0;
    assert!(
        (with.team.metrics[METRIC_NEXT_PRE_BUY_MONEY].point.unwrap() - expected_team_next).abs()
            < 1e-6
    );
    // Weapon observed at kill is use evidence, not purchase.
    assert_eq!(
        killer.metrics[METRIC_POST_BUY_MONEY].point,
        Some(1000.0),
        "weapon at kill must not change post-buy cash/purchase"
    );
    assert_eq!(
        killer.metrics[METRIC_SPENT].point,
        Some(2000.0),
        "weapon at kill must not imply purchase spend"
    );
    assert!(victim
        .assumptions
        .iter()
        .any(|note| note.contains("personal save impossible")));
    assert!(killer
        .assumptions
        .iter()
        .any(|note| note.contains("use evidence only")));
    assert!(killer
        .assumptions
        .iter()
        .any(|note| note.contains("known kill reward 300")));
    assert!(!assister
        .assumptions
        .iter()
        .any(|note| note.contains("kill reward")));
    assert!(with
        .diagnostics
        .notes
        .iter()
        .any(|note| note.contains("joint kill evidence update")));
}

#[test]
fn scoreboard_vision_bracket_tightens_player_and_derived_team_band_without_exact_direct_facts() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let wide_rows = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 7000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 6000.0)),
        (METRIC_SPENT.to_string(), band(0.0, 6000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
    ]);
    let team = make_team_estimate(
        9,
        Side::T,
        BTreeMap::from([
            (METRIC_PRE_BUY_MONEY.to_string(), band(2000.0, 14000.0)),
            (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 12000.0)),
            (METRIC_SPENT.to_string(), band(0.0, 12000.0)),
            (METRIC_EQUIP_VALUE.to_string(), band(0.0, 16000.0)),
        ]),
        vec![
            ("p1", "alice", 0, wide_rows.clone(), BTreeMap::new()),
            ("p2", "bob", 1, wide_rows, BTreeMap::new()),
        ],
    );
    let config = UnifiedAssemblerConfig {
        roster_size: 2,
        ..Default::default()
    };
    let snapshot = RoundObservationSnapshot {
        round: 9,
        roster: vec![
            RosterObservation {
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                source: Source::Vision,
                confidence: 0.95,
                ..Default::default()
            },
            RosterObservation {
                player_id: Some("p2".into()),
                name: Some("bob".into()),
                side: Some(Side::T),
                source: Source::Vision,
                confidence: 0.95,
                ..Default::default()
            },
        ],
        scoreboard: vec![ScoreboardRowObservation {
            moment: Some(MOMENT_FREEZE_END.to_string()),
            player_id: Some("p1".into()),
            name: Some("alice".into()),
            side: Some(Side::T),
            money: Some(3000),
            equipment_value: Some(3200),
            observed_at_ms: Some(100),
            source: Source::Vision,
            confidence: 0.99,
            ..Default::default()
        }],
        ..Default::default()
    };
    let without = assemble_unified_posterior(
        &input(9, Side::T, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let with = assemble_unified_posterior(
        &input(9, Side::T, &team, Some(&snapshot), &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let p1_without = &without.players[0].metrics[METRIC_POST_BUY_MONEY];
    let p1_with = &with.players[0].metrics[METRIC_POST_BUY_MONEY];
    let width_without = p1_without.high.unwrap() - p1_without.low.unwrap();
    let width_with = p1_with.high.unwrap() - p1_with.low.unwrap();
    assert!(
        width_with < width_without * 0.45,
        "vision bracket should materially tighten player band: {width_with} vs {width_without}"
    );
    assert!(
        (p1_with.point.unwrap() - 3000.0).abs() < 900.0,
        "player point should move toward observed bracket value: {:?}",
        p1_with.point
    );
    let team_sum = with.players[0].metrics[METRIC_POST_BUY_MONEY]
        .point
        .unwrap()
        + with.players[1].metrics[METRIC_POST_BUY_MONEY]
            .point
            .unwrap();
    assert!((with.team.metrics[METRIC_POST_BUY_MONEY].point.unwrap() - team_sum).abs() < 1e-6);
    assert!(with
        .evidence
        .sources
        .iter()
        .any(|s| s == "scoreboard_bracket"));
    assert!(with
        .diagnostics
        .constraints_applied
        .iter()
        .any(|c| c.contains("scoreboard monetary bracket")));
}

#[test]
fn correlated_duplicate_brackets_collapse_and_mid_round_money_is_not_buy_fact() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let snapshot = RoundObservationSnapshot {
        round: 10,
        scoreboard: vec![
            ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                money: Some(3000),
                observed_at_ms: Some(100),
                source: Source::Vision,
                confidence: 0.99,
                ..Default::default()
            },
            ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                money: Some(3000),
                observed_at_ms: Some(200),
                source: Source::Vision,
                confidence: 0.99,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let compiled = compile_scoreboard_brackets(&snapshot, Side::T);
    assert_eq!(compiled.brackets.len(), 1);
    assert_eq!(compiled.correlated_duplicates, 1);
    assert!(compiled
        .notes
        .iter()
        .any(|note| note.contains("correlated duplicate")));

    let live_snapshot = RoundObservationSnapshot {
        round: 10,
        scoreboard: vec![ScoreboardRowObservation {
            moment: Some("live".to_string()),
            player_id: Some("p1".into()),
            name: Some("alice".into()),
            side: Some(Side::T),
            money: Some(3000),
            observed_at_ms: Some(300),
            source: Source::Vision,
            confidence: 0.99,
            ..Default::default()
        }],
        ..Default::default()
    };
    let team = make_team_estimate(
        10,
        Side::T,
        BTreeMap::from([
            (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 7000.0)),
            (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 6000.0)),
            (METRIC_SPENT.to_string(), band(0.0, 6000.0)),
            (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
        ]),
        vec![
            (
                "p1",
                "alice",
                0,
                BTreeMap::from([
                    (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 7000.0)),
                    (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 6000.0)),
                    (METRIC_SPENT.to_string(), band(0.0, 6000.0)),
                    (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
                ]),
                BTreeMap::new(),
            ),
            (
                "p2",
                "bob",
                1,
                BTreeMap::from([
                    (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 7000.0)),
                    (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 6000.0)),
                    (METRIC_SPENT.to_string(), band(0.0, 6000.0)),
                    (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
                ]),
                BTreeMap::new(),
            ),
        ],
    );
    let config = UnifiedAssemblerConfig {
        roster_size: 2,
        ..Default::default()
    };
    let baseline = assemble_unified_posterior(
        &input(10, Side::T, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let live = assemble_unified_posterior(
        &input(10, Side::T, &team, Some(&live_snapshot), &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let baseline_metric = &baseline.players[0].metrics[METRIC_POST_BUY_MONEY];
    let live_metric = &live.players[0].metrics[METRIC_POST_BUY_MONEY];
    assert_eq!(baseline_metric.point, live_metric.point);
    assert_eq!(baseline_metric.low, live_metric.low);
    assert_eq!(baseline_metric.high, live_metric.high);
    assert!(live
        .diagnostics
        .notes
        .iter()
        .any(|note| note.contains("mid-round scoreboard money")));
}

#[test]
fn conflicting_bracket_values_record_conflict_and_keep_latest_tempered_value() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let snapshot = RoundObservationSnapshot {
        round: 11,
        scoreboard: vec![
            ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                money: Some(3000),
                observed_at_ms: Some(100),
                source: Source::Vision,
                confidence: 0.99,
                ..Default::default()
            },
            ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                money: Some(5000),
                observed_at_ms: Some(200),
                source: Source::Vision,
                confidence: 0.99,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let wide = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 7000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 6000.0)),
        (METRIC_SPENT.to_string(), band(0.0, 6000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 8000.0)),
    ]);
    let team = make_team_estimate(
        11,
        Side::T,
        BTreeMap::from([
            (METRIC_PRE_BUY_MONEY.to_string(), band(2000.0, 14000.0)),
            (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 12000.0)),
            (METRIC_SPENT.to_string(), band(0.0, 12000.0)),
            (METRIC_EQUIP_VALUE.to_string(), band(0.0, 16000.0)),
        ]),
        vec![
            ("p1", "alice", 0, wide.clone(), BTreeMap::new()),
            ("p2", "bob", 1, wide, BTreeMap::new()),
        ],
    );
    let out = assemble_unified_posterior(
        &input(11, Side::T, &team, Some(&snapshot), &rules, &prices),
        &UnifiedAssemblerConfig {
            roster_size: 2,
            ..Default::default()
        },
        None,
        &fast_config(),
    );
    assert!(out
        .diagnostics
        .conflicts
        .iter()
        .any(|conflict| conflict.kind == "scoreboard_bracket_conflicting_values"));
    let point = out.players[0].metrics[METRIC_POST_BUY_MONEY].point.unwrap();
    assert!(
        (point - 5000.0).abs() < (point - 3000.0).abs(),
        "latest conflicting bracket value should dominate: {point}"
    );
}

#[test]
fn cumulative_kda_brackets_support_death_delta_and_reject_non_monotonic_stale_rows() {
    let compiled_ok = compile_scoreboard_brackets(
        &RoundObservationSnapshot {
            round: 12,
            scoreboard: vec![
                ScoreboardRowObservation {
                    moment: Some("live".to_string()),
                    player_id: Some("p1".into()),
                    name: Some("alice".into()),
                    side: Some(Side::T),
                    deaths: Some(1),
                    observed_at_ms: Some(100),
                    source: Source::Vision,
                    confidence: 0.9,
                    ..Default::default()
                },
                ScoreboardRowObservation {
                    moment: Some("live".to_string()),
                    player_id: Some("p1".into()),
                    name: Some("alice".into()),
                    side: Some(Side::T),
                    deaths: Some(2),
                    observed_at_ms: Some(200),
                    source: Source::Vision,
                    confidence: 0.9,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
        Side::T,
    );
    assert_eq!(compiled_ok.brackets.len(), 2);
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let metrics = metric_map(3000.0, 1000.0, 2000.0);
    let team = make_team_estimate(
        12,
        Side::T,
        BTreeMap::from([
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                exact(3000.0, Source::Inferred),
            ),
            (
                METRIC_POST_BUY_MONEY.to_string(),
                exact(1000.0, Source::Inferred),
            ),
            (METRIC_SPENT.to_string(), exact(2000.0, Source::Inferred)),
            (
                METRIC_EQUIP_VALUE.to_string(),
                exact(2000.0, Source::Inferred),
            ),
        ]),
        vec![("p1", "alice", 0, metrics, BTreeMap::new())],
    );
    let snapshot_ok = RoundObservationSnapshot {
        round: 12,
        scoreboard: vec![
            ScoreboardRowObservation {
                moment: Some("live".to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                deaths: Some(1),
                observed_at_ms: Some(100),
                source: Source::Vision,
                confidence: 0.9,
                ..Default::default()
            },
            ScoreboardRowObservation {
                moment: Some("live".to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                deaths: Some(2),
                observed_at_ms: Some(200),
                source: Source::Vision,
                confidence: 0.9,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let out = assemble_unified_posterior(
        &input(12, Side::T, &team, Some(&snapshot_ok), &rules, &prices),
        &UnifiedAssemblerConfig {
            roster_size: 1,
            ..Default::default()
        },
        None,
        &fast_config(),
    );
    assert!(out.players[0]
        .assumptions
        .iter()
        .any(|note| note.contains("cumulative scoreboard deaths bracket increased")));

    let snapshot_stale = RoundObservationSnapshot {
        round: 12,
        scoreboard: vec![
            ScoreboardRowObservation {
                moment: Some("live".to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                deaths: Some(2),
                observed_at_ms: Some(100),
                source: Source::Vision,
                confidence: 0.9,
                ..Default::default()
            },
            ScoreboardRowObservation {
                moment: Some("live".to_string()),
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                deaths: Some(1),
                observed_at_ms: Some(200),
                source: Source::Vision,
                confidence: 0.9,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let stale = assemble_unified_posterior(
        &input(12, Side::T, &team, Some(&snapshot_stale), &rules, &prices),
        &UnifiedAssemblerConfig {
            roster_size: 1,
            ..Default::default()
        },
        None,
        &fast_config(),
    );
    assert!(stale
        .diagnostics
        .conflicts
        .iter()
        .any(|conflict| conflict.kind == "scoreboard_kda_bracket_non_monotonic"));
}

#[test]
fn direct_facts_stay_exact_and_impossible_metrics_are_clamped_with_conflict() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let team = make_team_estimate(
        15,
        Side::T,
        BTreeMap::from([
            (
                METRIC_PRE_BUY_MONEY.to_string(),
                exact(8000.0, Source::Inferred),
            ),
            (METRIC_POST_BUY_MONEY.to_string(), band(-500.0, 20_000.0)),
            (METRIC_SPENT.to_string(), band(-500.0, 20_000.0)),
            (METRIC_EQUIP_VALUE.to_string(), band(-100.0, 30_000.0)),
        ]),
        vec![(
            "p1",
            "alice",
            0,
            BTreeMap::from([
                (
                    METRIC_PRE_BUY_MONEY.to_string(),
                    exact(8000.0, Source::Inferred),
                ),
                (METRIC_POST_BUY_MONEY.to_string(), band(500.0, 1500.0)),
                (METRIC_SPENT.to_string(), band(6500.0, 7500.0)),
                (METRIC_EQUIP_VALUE.to_string(), band(-100.0, 30_000.0)),
            ]),
            BTreeMap::new(),
        )],
    );
    let snapshot = RoundObservationSnapshot {
        round: 15,
        roster: vec![RosterObservation {
            player_id: Some("p1".into()),
            name: Some("alice".into()),
            side: Some(Side::T),
            source: Source::Gsi,
            confidence: 1.0,
            ..Default::default()
        }],
        players: vec![PlayerStateObservation {
            moment: Some(MOMENT_FREEZE_END.to_string()),
            player_id: Some("p1".into()),
            name: Some("alice".into()),
            side: Some(Side::T),
            money: Some(5000),
            equipment_value: Some(4000),
            source: Source::Gsi,
            confidence: 1.0,
            ..Default::default()
        }],
        ..Default::default()
    };
    let out = assemble_unified_posterior(
        &input(15, Side::T, &team, Some(&snapshot), &rules, &prices),
        &UnifiedAssemblerConfig {
            roster_size: 1,
            ..Default::default()
        },
        None,
        &fast_config(),
    );
    let post = &out.players[0].metrics[METRIC_POST_BUY_MONEY];
    assert_eq!(post.point, Some(5000.0));
    assert_eq!(post.low, Some(5000.0));
    assert_eq!(post.high, Some(5000.0));
    let cap = f64::from(rules.money_cap);
    for row in &out.players {
        for (key, metric) in &row.metrics {
            if let Some(low) = metric.low {
                assert!(low >= 0.0, "{key} negative lower bound");
            }
            if let Some(high) = metric.high {
                assert!(high <= cap, "{key} exceeded cap {high} > {cap}");
            }
        }
    }
    assert!(out
        .diagnostics
        .conflicts
        .iter()
        .any(|conflict| conflict.kind == "direct_observation_outside_prior_band"));
    // Direct fact also produces an exact team sum derived from the same sample.
    assert_eq!(out.team.metrics[METRIC_POST_BUY_MONEY].point, Some(5000.0));
}

#[test]
fn point_centered_power_tails_preserve_mean_and_prior_spread() {
    let metric = NumericEstimate::new(
        Some(2600.0),
        Some(0.0),
        Some(12_000.0),
        Source::Inferred,
        Confidence::Low,
        EstimateBasis::CalibratedPrior,
    );
    let mut rng = Rng::new(0x1234_5678);
    let mut values: Vec<f64> = (0..4096)
        .map(|_| sample_metric_within_band(&metric, 16_000.0, &mut rng).unwrap())
        .collect();
    values.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let p10 = values[values.len() / 10];
    let p90 = values[values.len() * 9 / 10];
    assert!(
        (mean - 2600.0).abs() < 180.0,
        "power-tail proposal should preserve the prior point mean, got {mean}"
    );
    assert!(
        p10 < 1000.0 && p90 > 8000.0,
        "power-tail proposal collapsed the prior envelope: p10={p10}, p90={p90}"
    );

    // A point pinned at the lower bound stays exact instead of being inflated
    // by a one-sided tail.
    let pinned = NumericEstimate::new(
        Some(0.0),
        Some(0.0),
        Some(12_000.0),
        Source::Inferred,
        Confidence::Low,
        EstimateBasis::CalibratedPrior,
    );
    let mut rng = Rng::new(99);
    assert!((0..128)
        .map(|_| sample_metric_within_band(&pinned, 16_000.0, &mut rng).unwrap())
        .all(|value| value == 0.0));
}

#[test]
fn half_start_rule_does_not_report_inferred_prior_band_as_conflict() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(5000.0, 7000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(2000.0, 4000.0)),
        (METRIC_SPENT.to_string(), band(1000.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 3000.0)),
    ]);
    let player_metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(5000.0, 7000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(2000.0, 4000.0)),
        (METRIC_SPENT.to_string(), band(1000.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(0.0, 3000.0)),
    ]);
    let team = make_team_estimate(
        13,
        Side::CT,
        metrics,
        vec![("p1", "alice", 0, player_metrics, BTreeMap::new())],
    );
    let config = UnifiedAssemblerConfig {
        roster_size: 1,
        ..Default::default()
    };
    let inferred = assemble_unified_posterior(
        &input(13, Side::CT, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    assert!(
        !inferred
            .diagnostics
            .conflicts
            .iter()
            .any(|conflict| conflict.kind == "half_start_prebuy_rule_override"),
        "ordinary inferred prior uncertainty must not be recorded as a half-start conflict"
    );
    assert_eq!(
        inferred.players[0].metrics[METRIC_PRE_BUY_MONEY].point,
        Some(800.0)
    );

    let mut direct_metrics = BTreeMap::from([
        (
            METRIC_POST_BUY_MONEY.to_string(),
            exact(500.0, Source::Inferred),
        ),
        (METRIC_SPENT.to_string(), exact(300.0, Source::Inferred)),
        (METRIC_EQUIP_VALUE.to_string(), exact(0.0, Source::Inferred)),
    ]);
    direct_metrics.insert(METRIC_PRE_BUY_MONEY.to_string(), exact(900.0, Source::Gsi));
    let direct_team = make_team_estimate(
        13,
        Side::CT,
        direct_metrics.clone(),
        vec![("p1", "alice", 0, direct_metrics, BTreeMap::new())],
    );
    let direct = assemble_unified_posterior(
        &input(13, Side::CT, &direct_team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    assert!(direct
        .diagnostics
        .conflicts
        .iter()
        .any(|conflict| conflict.kind == "half_start_prebuy_rule_override"));
}

#[test]
fn evidence_round_mismatch_does_not_change_bands_and_records_conflict() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let team = make_team_estimate(
        14,
        Side::T,
        BTreeMap::from([
            (METRIC_PRE_BUY_MONEY.to_string(), band(1000.0, 3000.0)),
            (METRIC_POST_BUY_MONEY.to_string(), band(0.0, 2000.0)),
            (METRIC_SPENT.to_string(), band(0.0, 2000.0)),
            (METRIC_EQUIP_VALUE.to_string(), band(0.0, 3000.0)),
        ]),
        vec![(
            "p1",
            "alice",
            0,
            metric_map(3000.0, 1000.0, 2000.0),
            BTreeMap::new(),
        )],
    );
    let compiler = EvidenceCompiler::new();
    let view = compiler.compile_round(99, 100);
    let config = UnifiedAssemblerConfig {
        roster_size: 1,
        ..Default::default()
    };
    let without = assemble_unified_posterior(
        &input(14, Side::T, &team, None, &rules, &prices),
        &config,
        None,
        &fast_config(),
    );
    let with = assemble_unified_posterior(
        &input(14, Side::T, &team, None, &rules, &prices),
        &config,
        Some(&view),
        &fast_config(),
    );
    assert_eq!(
        without.players[0].metrics, with.players[0].metrics,
        "round-mismatched evidence must not alter posterior bands"
    );
    assert!(with
        .diagnostics
        .conflicts
        .iter()
        .any(|conflict| conflict.kind == "evidence_round_mismatch"));
}

#[test]
fn empty_inputs_fall_back_explicitly_to_deterministic_baseline() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let assemble_input = UnifiedAssembleInput {
        round: 1,
        side: Side::CT,
        phase: MOMENT_FREEZE_END,
        team_estimate: None,
        player_estimates: &[],
        observations: None,
        rules: &rules,
        prices: &prices,
    };
    let config = UnifiedAssemblerConfig::default();
    let baseline = assemble_unified_baseline(&assemble_input, &config);
    let out = assemble_unified_posterior(&assemble_input, &config, None, &fast_config());
    assert_eq!(out.method, baseline.method);
    assert_eq!(
        out.versions.estimator_version,
        baseline.versions.estimator_version
    );
    assert!(out
        .diagnostics
        .notes
        .iter()
        .any(|note| note.contains("joint posterior fallback to deterministic baseline")));
}

#[test]
fn joint_posterior_exposes_weighted_samples_and_builds_forecast_inputs() {
    let rules = RuleTable::default();
    let prices = PriceTable::default();
    let metrics = BTreeMap::from([
        (METRIC_PRE_BUY_MONEY.to_string(), band(4000.0, 6000.0)),
        (METRIC_POST_BUY_MONEY.to_string(), band(1000.0, 3000.0)),
        (METRIC_SPENT.to_string(), band(2000.0, 4000.0)),
        (METRIC_EQUIP_VALUE.to_string(), band(2000.0, 5000.0)),
    ]);
    let p1 = metric_map(3000.0, 1000.0, 2000.0);
    let p2 = metric_map(3000.0, 1000.0, 2500.0);
    let team = make_team_estimate(
        5,
        Side::T,
        metrics,
        vec![
            ("p1", "alice", 0, p1, BTreeMap::new()),
            ("p2", "bob", 1, p2, BTreeMap::new()),
        ],
    );
    let snapshot = RoundObservationSnapshot {
        round: 5,
        roster: vec![
            RosterObservation {
                player_id: Some("p1".into()),
                name: Some("alice".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
            RosterObservation {
                player_id: Some("p2".into()),
                name: Some("bob".into()),
                side: Some(Side::T),
                source: Source::Gsi,
                confidence: 1.0,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let assemble_input = input(5, Side::T, &team, Some(&snapshot), &rules, &prices);
    let config = UnifiedAssemblerConfig {
        roster_size: 3,
        ..Default::default()
    };
    let joint_config = fast_config();
    let (first, first_samples) =
        assemble_unified_posterior_with_samples(&assemble_input, &config, None, &joint_config);
    let (second, second_samples) =
        assemble_unified_posterior_with_samples(&assemble_input, &config, None, &joint_config);
    assert_eq!(first, second);
    assert_eq!(first_samples, second_samples);
    assert_eq!(first_samples.len(), 128);
    assert!(first_samples.iter().all(|sample| sample.slots.len() == 3));
    assert!(first_samples.iter().all(|sample| sample
        .slots
        .iter()
        .filter(|slot| slot.is_unknown_slot)
        .count()
        == 1));
    let weight_sum: f64 = first_samples.iter().map(|sample| sample.weight).sum();
    assert!((weight_sum - 1.0).abs() < 1e-9);
    for key in [
        METRIC_PRE_BUY_MONEY,
        METRIC_POST_BUY_MONEY,
        METRIC_SPENT,
        METRIC_EQUIP_VALUE,
    ] {
        let weighted_team_sum: f64 = first_samples
            .iter()
            .map(|sample| {
                sample
                    .slots
                    .iter()
                    .filter_map(|slot| slot.metrics.get(key))
                    .sum::<f64>()
                    * sample.weight
            })
            .sum();
        let team_point = first.team.metrics.get(key).unwrap().point.unwrap();
        assert!(
            (weighted_team_sum - team_point).abs() < 1e-6,
            "weighted sample team sum must equal posterior team point for {key}"
        );
    }
    let subject = EconomySubject::team(Side::T);
    let resolved = ResolvedSubject::Team { side: Side::T };
    let forecast_samples =
        crate::core::economy_estimation::unified::forecast::build_joint_forecast_samples(
            &subject,
            &resolved,
            &first,
            &first_samples,
            None,
            None,
        );
    assert_eq!(forecast_samples.len(), first_samples.len());
    assert!(forecast_samples
        .iter()
        .all(|sample| sample.estimate.players.len() == 2));
    assert!(forecast_samples.iter().all(|sample| {
        let known_sum: f64 = sample
            .estimate
            .players
            .iter()
            .filter_map(|player| player.metrics.get(METRIC_POST_BUY_MONEY)?.point)
            .sum();
        let team_post = sample
            .estimate
            .metrics
            .get(METRIC_POST_BUY_MONEY)
            .and_then(|metric| metric.point)
            .unwrap();
        team_post + 1e-6 >= known_sum
    }));
}
