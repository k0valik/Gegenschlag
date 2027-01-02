//! Ground-truth fixture model and causal observation-frame derivation.
//!
//! The harness evaluates the unified team+player estimator against the
//! demo-derived ground-truth cache produced by `scripts/validate-economy-corpus.js`
//! (or the legacy enemy-economy ground-truth cache). Ground truth is only used
//! offline for scoring and for constructing explicitly-labelled evaluation
//! regimes; it never enters the causal estimator features unless a regime is
//! named `*_oracle` and clearly marked evaluation-only.
//!
//! All observation-frame construction here is causal: a freeze-end prediction
//! for round `r` only sees public state, roster/KDA snapshots and optional
//! oracle/direct observations available at round `r`'s freeze time, plus
//! completed previous rounds in history. Current-round kills/outcomes are only
//! attached to the completed frame used for *next* round state commits.

use crate::core::economy_estimation::observations::{
    BombObservation, KillObservation, PlayerStateObservation, PublicContextObservation,
    RosterObservation, RoundObservationSnapshot, RoundOutcomeObservation, ScoreboardRowObservation,
    MOMENT_FREEZE_END,
};
use crate::core::provenance::Source;
use crate::core::rules::Side;
use crate::core::vision::BombEventKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Version of causal observable-frame derivation from ground truth.
pub const OBSERVABLE_DERIVATION_VERSION: &str = "economy-eval-causal-observables-2025.12.1";

// ---------------------------------------------------------------------------
// Ground-truth schema (per-demo cache file written by validate-economy-corpus.js)
// ---------------------------------------------------------------------------

/// Side-indexed pair as serialized by the JS ground-truth extractor.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct SidePair<T> {
    /// Counter-Terrorist value.
    #[serde(rename = "CT", default)]
    pub ct: T,
    /// Terrorist value.
    #[serde(rename = "T", default)]
    pub t: T,
}

impl<T> SidePair<T> {
    /// Borrow the value for a side.
    pub fn get(&self, side: Side) -> &T {
        match side {
            Side::CT => &self.ct,
            Side::T => &self.t,
        }
    }

    /// Mutably borrow the value for a side.
    pub fn get_mut(&mut self, side: Side) -> &mut T {
        match side {
            Side::CT => &mut self.ct,
            Side::T => &mut self.t,
        }
    }
}

/// One player entry in the ground-truth demo metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthPlayerInfo {
    /// Stable identity key (SteamID in local caches; redacted in synthetic fixtures).
    #[serde(default)]
    pub steamid: String,
    /// Display name when present.
    #[serde(default)]
    pub name: Option<String>,
    /// Team number when present.
    #[serde(default)]
    pub team_number: Option<i32>,
}

/// Demo-level metadata inside a ground-truth fixture.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthDemo {
    /// Demo file basename.
    #[serde(default)]
    pub file: Option<String>,
    /// Map name.
    #[serde(default)]
    pub map: Option<String>,
    /// Server string when present.
    #[serde(default)]
    pub server: Option<String>,
    /// Patch version when present.
    #[serde(default)]
    pub patch_version: Option<String>,
    /// Round count when present.
    #[serde(default)]
    pub rounds: Option<u32>,
    /// Demo player list.
    #[serde(default)]
    pub players: Vec<GroundTruthPlayerInfo>,
}

/// Snapshot of scoreboard-like cumulative stats before/after a round.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthMatchStats {
    /// Kills.
    #[serde(default)]
    pub kills: i32,
    /// Assists.
    #[serde(default)]
    pub assists: i32,
    /// Deaths.
    #[serde(default)]
    pub deaths: i32,
    /// Headshot kills.
    #[serde(default)]
    pub headshots: i32,
    /// Damage when present.
    #[serde(default)]
    pub damage: Option<i32>,
}

/// One kill row in ground truth.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthKill {
    /// Demo tick.
    #[serde(default)]
    pub tick: Option<i64>,
    /// Round number when present.
    #[serde(default)]
    pub round: Option<u32>,
    /// Attacker identity key.
    #[serde(default)]
    pub attacker: Option<String>,
    /// Attacker display name.
    #[serde(default)]
    pub attacker_name: Option<String>,
    /// Attacker side.
    #[serde(default)]
    pub attacker_team: Option<Side>,
    /// Victim identity key.
    #[serde(default)]
    pub victim: Option<String>,
    /// Victim display name.
    #[serde(default)]
    pub victim_name: Option<String>,
    /// Victim side.
    #[serde(default)]
    pub victim_team: Option<Side>,
    /// Assister identity key.
    #[serde(default)]
    pub assister: Option<String>,
    /// Assister display name.
    #[serde(default)]
    pub assister_name: Option<String>,
    /// Assister side.
    #[serde(default)]
    pub assister_team: Option<Side>,
    /// Weapon key.
    #[serde(default)]
    pub weapon: Option<String>,
    /// Headshot flag.
    #[serde(default)]
    pub headshot: bool,
    /// Teamkill flag.
    #[serde(default)]
    pub teamkill: bool,
    /// Suicide/world flag.
    #[serde(default)]
    pub suicide: bool,
}

/// One bomb event row in ground truth.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthBombEvent {
    /// Demo tick.
    #[serde(default)]
    pub tick: Option<i64>,
    /// Round number when present.
    #[serde(default)]
    pub round: Option<u32>,
    /// Event kind (`planted`/`defused`/`exploded`).
    #[serde(rename = "type", default)]
    pub kind: String,
    /// Player identity key when known.
    #[serde(default)]
    pub player: Option<String>,
    /// Player side when known.
    #[serde(default)]
    pub team: Option<Side>,
    /// Bomb site when known (string or numeric site id in local caches).
    #[serde(default)]
    pub site: Option<serde_json::Value>,
}

/// One player's offline ground truth for a round.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthPlayer {
    /// Identity key.
    #[serde(default)]
    pub steamid: Option<String>,
    /// Display name.
    #[serde(default)]
    pub name: Option<String>,
    /// Side.
    #[serde(default)]
    pub side: Option<Side>,
    /// Freeze-end pre-buy cash truth.
    #[serde(default)]
    pub pre_buy_money: Option<f64>,
    /// Freeze-end post-buy cash truth.
    #[serde(default)]
    pub post_buy_money: Option<f64>,
    /// Freeze-time spend truth.
    #[serde(default)]
    pub spent: Option<f64>,
    /// Freeze-end equipment value truth.
    #[serde(default)]
    pub equip_value: Option<f64>,
    /// Inventory list when present.
    #[serde(default)]
    pub inventory: Vec<String>,
    /// Armor value.
    #[serde(default)]
    pub armor_value: Option<f64>,
    /// Helmet flag.
    #[serde(default)]
    pub has_helmet: Option<bool>,
    /// Defuse kit flag.
    #[serde(default)]
    pub has_defuser: Option<bool>,
    /// Observed structural player buy tag (`full`/`half`/`force`/`eco`).
    #[serde(default)]
    pub actual_tag: Option<String>,
    /// Observed/alive state at end.
    #[serde(default)]
    pub alive_at_end: Option<bool>,
    /// Match stats before the round (causal scoreboard KDA snapshot).
    #[serde(default)]
    pub match_stats_before: Option<GroundTruthMatchStats>,
    /// Match stats after the round.
    #[serde(default)]
    pub match_stats_after: Option<GroundTruthMatchStats>,
    /// Observed next-round pre-buy cash when available.
    #[serde(default)]
    pub next_pre_buy: Option<f64>,
    /// Round-end cash truth.
    #[serde(default)]
    pub end_cash: Option<f64>,
    /// Observed end-cash when available.
    #[serde(default)]
    pub end_cash_observed: Option<f64>,
    /// Predicted next money using rules.
    #[serde(default)]
    pub predicted_next_money: Option<f64>,
}

/// Team totals for one round.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthTeamTotals {
    /// Team pre-buy cash.
    #[serde(default)]
    pub pre_buy_money: Option<f64>,
    /// Team post-buy cash.
    #[serde(default)]
    pub post_buy_money: Option<f64>,
    /// Team freeze-time spend.
    #[serde(default)]
    pub spent: Option<f64>,
    /// Team equipment value.
    #[serde(default)]
    pub equip_value: Option<f64>,
    /// Team end cash.
    #[serde(default)]
    pub end_cash: Option<f64>,
    /// Team income.
    #[serde(default)]
    pub team_income: Option<f64>,
    /// Known player count.
    #[serde(default)]
    pub players_known: Option<u32>,
}

/// Team round ground truth.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthTeam {
    /// Side.
    #[serde(default)]
    pub side: Option<Side>,
    /// Players keyed by identity key.
    #[serde(default)]
    pub players: BTreeMap<String, GroundTruthPlayer>,
    /// Team totals.
    #[serde(default)]
    pub totals: GroundTruthTeamTotals,
    /// Observed structural team buy tag.
    #[serde(default)]
    pub structure_tag: Option<String>,
    /// Player tag votes when present.
    #[serde(default)]
    pub player_tag_votes: BTreeMap<String, i32>,
}

/// Both teams keyed by side literal (`CT`/`T`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct GroundTruthTeams {
    /// Counter-Terrorist team truth.
    #[serde(rename = "CT", default)]
    pub ct: GroundTruthTeam,
    /// Terrorist team truth.
    #[serde(rename = "T", default)]
    pub t: GroundTruthTeam,
}

impl GroundTruthTeams {
    /// Borrow a side's team truth.
    pub fn get(&self, side: Side) -> &GroundTruthTeam {
        match side {
            Side::CT => &self.ct,
            Side::T => &self.t,
        }
    }
}

/// One round's ground truth.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthRound {
    /// Round number (1-based).
    #[serde(default)]
    pub round: u32,
    /// Half start flag.
    #[serde(default)]
    pub half_start: bool,
    /// Overtime flag.
    #[serde(default)]
    pub overtime: bool,
    /// Start tick.
    #[serde(default)]
    pub start_tick: Option<i64>,
    /// Freeze-end tick.
    #[serde(default)]
    pub freeze_end_tick: Option<i64>,
    /// End tick.
    #[serde(default)]
    pub end_tick: Option<i64>,
    /// Next start tick.
    #[serde(default)]
    pub next_start_tick: Option<i64>,
    /// Winner side.
    #[serde(default)]
    pub winner: Option<Side>,
    /// End reason label.
    #[serde(default)]
    pub reason: Option<String>,
    /// Round-win label when present.
    #[serde(default)]
    pub round_win: Option<String>,
    /// Bomb planted flag.
    #[serde(default)]
    pub planted: bool,
    /// Plant tick.
    #[serde(default)]
    pub planted_tick: Option<i64>,
    /// Planter identity key.
    #[serde(default)]
    pub planter: Option<String>,
    /// Bomb defused flag.
    #[serde(default)]
    pub defused: bool,
    /// Defuse tick.
    #[serde(default)]
    pub defused_tick: Option<i64>,
    /// Defuser identity key.
    #[serde(default)]
    pub defuser: Option<String>,
    /// Bomb exploded flag.
    #[serde(default)]
    pub exploded: bool,
    /// Explosion tick.
    #[serde(default)]
    pub exploded_tick: Option<i64>,
    /// T-side deaths.
    #[serde(default)]
    pub t_deaths: Vec<String>,
    /// T-side death count.
    #[serde(default)]
    pub t_deaths_count: i32,
    /// Loss bonus paid.
    #[serde(default)]
    pub loss_bonus_paid: Option<SidePair<Option<i32>>>,
    /// Score before the round.
    #[serde(default)]
    pub score_before: SidePair<i32>,
    /// Score after the round.
    #[serde(default)]
    pub score_after: SidePair<i32>,
    /// Rules start money when this is a half start.
    #[serde(default)]
    pub expected_start_money: Option<i32>,
    /// Kill rows.
    #[serde(default)]
    pub kills: Vec<GroundTruthKill>,
    /// Bomb event rows.
    #[serde(default)]
    pub bomb_events: Vec<GroundTruthBombEvent>,
    /// Team truth.
    #[serde(default)]
    pub teams: GroundTruthTeams,
}

/// Per-demo ground-truth document.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GroundTruthDoc {
    /// Format version.
    #[serde(default)]
    pub format: Option<i32>,
    /// Generator label.
    #[serde(default)]
    pub generated_by: Option<String>,
    /// Demo metadata.
    #[serde(default)]
    pub demo: GroundTruthDemo,
    /// Extraction warnings.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Rounds in ascending order.
    #[serde(default)]
    pub rounds: Vec<GroundTruthRound>,
}

impl GroundTruthDoc {
    /// Look up a round by number.
    pub fn round(&self, round: u32) -> Option<&GroundTruthRound> {
        self.rounds.iter().find(|entry| entry.round == round)
    }

    /// Sorted round numbers.
    pub fn round_numbers(&self) -> Vec<u32> {
        let mut numbers: Vec<u32> = self.rounds.iter().map(|entry| entry.round).collect();
        numbers.sort_unstable();
        numbers
    }

    /// Resolve a deterministic POV player identity for this demo.
    ///
    /// Uses an explicit preferred identity (e.g. synthetic corpus localSteamId)
    /// when present in the round rosters, otherwise the lexicographically
    /// smallest observed identity key.
    pub fn resolve_pov(&self, preferred: Option<&str>) -> Option<PovInfo> {
        let mut ids: Vec<(String, Option<String>)> = Vec::new();
        for round in &self.rounds {
            for side in [Side::CT, Side::T] {
                for (id, player) in &round.teams.get(side).players {
                    let key = player
                        .steamid
                        .clone()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or_else(|| id.clone());
                    if key.trim().is_empty() {
                        continue;
                    }
                    if !ids.iter().any(|(existing, _)| existing == &key) {
                        ids.push((key, player.name.clone()));
                    }
                }
            }
        }
        if ids.is_empty() {
            for player in &self.demo.players {
                if !player.steamid.trim().is_empty() {
                    ids.push((player.steamid.clone(), player.name.clone()));
                }
            }
        }
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some(preferred) = preferred.filter(|value| !value.trim().is_empty()) {
            if let Some(found) = ids.iter().find(|(id, _)| id == preferred) {
                return Some(PovInfo {
                    id: found.0.clone(),
                    name: found.1.clone(),
                });
            }
        }
        ids.into_iter()
            .next()
            .map(|(id, name)| PovInfo { id, name })
    }

    /// Side of the POV player in a round, if present.
    pub fn pov_side(&self, round: &GroundTruthRound, pov: &PovInfo) -> Option<Side> {
        for side in [Side::CT, Side::T] {
            let players = &round.teams.get(side).players;
            if players.contains_key(&pov.id)
                || players.values().any(|player| {
                    player
                        .steamid
                        .as_deref()
                        .map(|id| id == pov.id)
                        .unwrap_or(false)
                })
            {
                return Some(side);
            }
        }
        None
    }

    /// Compute loss streaks before each round deterministically from outcomes.
    pub fn loss_streaks_before(&self) -> BTreeMap<u32, SidePair<i32>> {
        let mut streaks: SidePair<i32> = SidePair::default();
        let mut out = BTreeMap::new();
        let mut rounds = self.rounds.clone();
        rounds.sort_by_key(|entry| entry.round);
        for round in rounds {
            if round.half_start && round.round > 1 {
                streaks = SidePair::default();
            }
            out.insert(round.round, streaks.clone());
            match round.winner {
                Some(Side::CT) => {
                    streaks.ct = 0;
                    streaks.t = streaks.t.saturating_add(1);
                }
                Some(Side::T) => {
                    streaks.t = 0;
                    streaks.ct = streaks.ct.saturating_add(1);
                }
                None => {}
            }
        }
        out
    }
}

/// Resolved POV player identity for a demo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PovInfo {
    /// Identity key.
    pub id: String,
    /// Display name when known.
    pub name: Option<String>,
}

// ---------------------------------------------------------------------------
// Evidence regimes (presets over causal observable sources)
// ---------------------------------------------------------------------------

/// Observable-source regime description. New regimes can be added by extending
/// [`parse_regime`] and the frame builder without changing the metric core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegimeSpec {
    /// Stable regime label written into reports/predictions.
    pub name: String,
    /// Include roster identity entries.
    pub include_roster: bool,
    /// Include cumulative scoreboard KDA snapshot before the round.
    pub include_kda: bool,
    /// Include completed-round killfeed observations in history.
    pub include_killfeed_history: bool,
    /// Include freeze-end money/equipment scoreboard rows (oracle-like).
    pub include_money_oracle: bool,
    /// Include the POV player's freeze-end money/equipment as direct GSI (oracle-like).
    pub include_local_gsi_oracle: bool,
}

impl RegimeSpec {
    /// Whether the regime uses evaluation-only oracle-like freeze-end observations.
    pub fn is_oracle(&self) -> bool {
        self.include_money_oracle || self.include_local_gsi_oracle
    }
}

/// Built-in regime names in deterministic default order.
pub const BUILTIN_REGIMES: &[&str] = &[
    "public",
    "roster",
    "roster_kda",
    "killfeed",
    "killfeed_kda",
    "scoreboard_money_oracle",
    "local_gsi_oracle",
    "killfeed_scoreboard_money_oracle",
];

/// Parse a named evidence regime preset.
pub fn parse_regime(name: &str) -> Result<RegimeSpec, String> {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    let spec = match lower.as_str() {
        "public" => RegimeSpec {
            name: "public".into(),
            include_roster: false,
            include_kda: false,
            include_killfeed_history: false,
            include_money_oracle: false,
            include_local_gsi_oracle: false,
        },
        "roster" => RegimeSpec {
            name: "roster".into(),
            include_roster: true,
            include_kda: false,
            include_killfeed_history: false,
            include_money_oracle: false,
            include_local_gsi_oracle: false,
        },
        "roster_kda" => RegimeSpec {
            name: "roster_kda".into(),
            include_roster: true,
            include_kda: true,
            include_killfeed_history: false,
            include_money_oracle: false,
            include_local_gsi_oracle: false,
        },
        "killfeed" => RegimeSpec {
            name: "killfeed".into(),
            include_roster: true,
            include_kda: false,
            include_killfeed_history: true,
            include_money_oracle: false,
            include_local_gsi_oracle: false,
        },
        "killfeed_kda" => RegimeSpec {
            name: "killfeed_kda".into(),
            include_roster: true,
            include_kda: true,
            include_killfeed_history: true,
            include_money_oracle: false,
            include_local_gsi_oracle: false,
        },
        "scoreboard_money_oracle" => RegimeSpec {
            name: "scoreboard_money_oracle".into(),
            include_roster: true,
            include_kda: true,
            include_killfeed_history: false,
            include_money_oracle: true,
            include_local_gsi_oracle: false,
        },
        "local_gsi_oracle" => RegimeSpec {
            name: "local_gsi_oracle".into(),
            include_roster: true,
            include_kda: true,
            include_killfeed_history: false,
            include_money_oracle: false,
            include_local_gsi_oracle: true,
        },
        "killfeed_scoreboard_money_oracle" => RegimeSpec {
            name: "killfeed_scoreboard_money_oracle".into(),
            include_roster: true,
            include_kda: true,
            include_killfeed_history: true,
            include_money_oracle: true,
            include_local_gsi_oracle: false,
        },
        _ => {
            return Err(format!(
                "unknown evidence regime '{trimmed}' (built-ins: {})",
                BUILTIN_REGIMES.join(", ")
            ))
        }
    };
    Ok(spec)
}

/// Default evidence regimes used when CLI passes none.
pub fn default_regimes() -> Result<Vec<RegimeSpec>, String> {
    Ok(vec![parse_regime("roster_kda")?])
}

// ---------------------------------------------------------------------------
// Causal observation frames
// ---------------------------------------------------------------------------

/// Freeze-time and completed-round observation frames for one round.
#[derive(Clone, Debug)]
pub struct RoundFrames {
    /// Strictly causal freeze-end frame for predicting this round.
    pub freeze: RoundObservationSnapshot,
    /// Completed-round frame (freeze frame + kills/outcome) used in history
    /// for next-round commits.
    pub completed: RoundObservationSnapshot,
}

fn public_context(
    doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    streaks: &SidePair<i32>,
    pov: Option<&PovInfo>,
    pov_side: Option<Side>,
) -> PublicContextObservation {
    let local_player = match (pov, pov_side) {
        (Some(pov), Some(_)) => Some(pov.clone()),
        _ => None,
    };
    PublicContextObservation {
        map_name: doc.demo.map.clone(),
        mode: Some("competitive".to_string()),
        phase: Some("freezetime".to_string()),
        local_side: pov_side,
        enemy_side: pov_side.map(Side::opposite),
        score_ct: Some(round.score_before.ct.max(0) as u32),
        score_t: Some(round.score_before.t.max(0) as u32),
        loss_streak_ct: Some(streaks.ct.max(0) as u32),
        loss_streak_t: Some(streaks.t.max(0) as u32),
        half_start: Some(round.half_start),
        overtime: Some(round.overtime),
        start_money: round.expected_start_money.or_else(|| {
            if round.round == 1 || round.round == 13 {
                Some(800)
            } else if round.overtime && round.half_start {
                Some(12_500)
            } else {
                None
            }
        }),
        bomb_state: None,
        round_winner: None,
        local_player_id: local_player.as_ref().map(|p| p.id.clone()),
        local_player_name: local_player.as_ref().and_then(|p| p.name.clone()),
        source: Source::Gsi,
        confidence: 1.0,
    }
}

fn round_outcome(round: &GroundTruthRound) -> RoundOutcomeObservation {
    RoundOutcomeObservation {
        winner: round.winner,
        reason: round.reason.clone(),
        planted: Some(round.planted),
        defused: Some(round.defused),
        exploded: Some(round.exploded),
        planter_id: round.planter.clone(),
        planter_name: None,
        defuser_id: round.defuser.clone(),
        defuser_name: None,
        source: Source::Gsi,
        confidence: 1.0,
    }
}

fn bomb_observations(round: &GroundTruthRound) -> Vec<BombObservation> {
    let mut events: Vec<BombObservation> = Vec::new();
    for event in &round.bomb_events {
        let kind = match event.kind.to_ascii_lowercase().as_str() {
            "planted" => Some(BombEventKind::Planted),
            "defused" => Some(BombEventKind::Defused),
            "exploded" => Some(BombEventKind::Exploded),
            _ => None,
        };
        if let Some(kind) = kind {
            events.push(BombObservation {
                kind,
                player_id: event.player.clone(),
                player_name: None,
                side: event.team,
                site: event.site.as_ref().map(|value| match value {
                    serde_json::Value::String(text) => text.clone(),
                    other => other.to_string(),
                }),
                source: Source::Vision,
                confidence: 1.0,
            });
        }
    }
    if events.is_empty() {
        if round.planted {
            events.push(BombObservation {
                kind: BombEventKind::Planted,
                player_id: round.planter.clone(),
                player_name: None,
                side: round.planter.as_ref().and_then(|id| {
                    if round.teams.get(Side::T).players.contains_key(id) {
                        Some(Side::T)
                    } else {
                        None
                    }
                }),
                site: None,
                source: Source::Gsi,
                confidence: 1.0,
            });
        }
        if round.defused {
            events.push(BombObservation {
                kind: BombEventKind::Defused,
                player_id: round.defuser.clone(),
                player_name: None,
                side: Some(Side::CT),
                site: None,
                source: Source::Gsi,
                confidence: 1.0,
            });
        }
        if round.exploded {
            events.push(BombObservation {
                kind: BombEventKind::Exploded,
                player_id: None,
                player_name: None,
                side: Some(Side::T),
                site: None,
                source: Source::Gsi,
                confidence: 1.0,
            });
        }
    }
    events
}

fn kill_observations(round: &GroundTruthRound) -> Vec<KillObservation> {
    round
        .kills
        .iter()
        .map(|kill| KillObservation {
            attacker_id: kill.attacker.clone(),
            attacker_name: kill.attacker_name.clone(),
            attacker_side: kill.attacker_team,
            victim_id: kill.victim.clone(),
            victim_name: kill.victim_name.clone(),
            victim_side: kill.victim_team,
            assister_id: kill.assister.clone(),
            assister_name: kill.assister_name.clone(),
            weapon: kill.weapon.clone(),
            headshot: Some(kill.headshot),
            teamkill: Some(kill.teamkill),
            suicide: Some(kill.suicide),
            moment: Some("live".to_string()),
            source: Source::Vision,
            confidence: 1.0,
            ..Default::default()
        })
        .collect()
}

fn player_id_and_name(key: &str, player: &GroundTruthPlayer) -> (String, Option<String>) {
    let id = player
        .steamid
        .clone()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| key.to_string());
    (id, player.name.clone())
}

fn build_round_frames(
    doc: &GroundTruthDoc,
    round: &GroundTruthRound,
    side: Side,
    streaks: &SidePair<i32>,
    regime: &RegimeSpec,
    pov: Option<&PovInfo>,
    pov_side: Option<Side>,
) -> RoundFrames {
    let mut freeze = RoundObservationSnapshot {
        round: round.round,
        public: Some(public_context(doc, round, streaks, pov, pov_side)),
        ..Default::default()
    };
    let team = round.teams.get(side);
    let mut roster_keys: Vec<&String> = team.players.keys().collect();
    roster_keys.sort();
    if regime.include_roster && !roster_keys.is_empty() {
        freeze.roster_complete = Some(true);
    }
    if regime.include_roster {
        for key in &roster_keys {
            let player = &team.players[*key];
            let (player_id, name) = player_id_and_name(key, player);
            freeze.roster.push(RosterObservation {
                player_id: Some(player_id),
                name,
                side: Some(side),
                observer_slot: None,
                source: Source::Vision,
                confidence: 0.95,
            });
        }
    }
    if regime.include_kda {
        for key in &roster_keys {
            let player = &team.players[*key];
            let Some(stats) = player.match_stats_before.as_ref() else {
                continue;
            };
            let (player_id, name) = player_id_and_name(key, player);
            freeze.scoreboard.push(ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some(player_id),
                name,
                side: Some(side),
                kills: Some(stats.kills),
                deaths: Some(stats.deaths),
                assists: Some(stats.assists),
                headshots: Some(stats.headshots),
                damage: stats.damage,
                money: None,
                equipment_value: None,
                alive: None,
                weapons: Vec::new(),
                pre_buy_money: None,
                spent: None,
                observed_at_ms: None,
                source: Source::Vision,
                confidence: 0.95,
            });
        }
    }
    if regime.include_money_oracle {
        for key in &roster_keys {
            let player = &team.players[*key];
            let money = player.post_buy_money.map(|value| value.round() as i32);
            let equip = player.equip_value.map(|value| value.round() as i32);
            if money.is_none() && equip.is_none() {
                continue;
            }
            let (player_id, name) = player_id_and_name(key, player);
            freeze.scoreboard.push(ScoreboardRowObservation {
                moment: Some(MOMENT_FREEZE_END.to_string()),
                player_id: Some(player_id),
                name,
                side: Some(side),
                kills: None,
                deaths: None,
                assists: None,
                headshots: None,
                damage: None,
                money,
                equipment_value: equip,
                alive: None,
                weapons: Vec::new(),
                pre_buy_money: None,
                spent: None,
                observed_at_ms: None,
                source: Source::Vision,
                confidence: 0.99,
            });
        }
    }
    if regime.include_local_gsi_oracle {
        if let (Some(pov), Some(local_side)) = (pov, pov_side) {
            if local_side == side {
                let found = team.players.iter().find(|(key, player)| {
                    player
                        .steamid
                        .as_deref()
                        .map(|id| id == pov.id)
                        .unwrap_or(false)
                        || key.as_str() == pov.id
                });
                if let Some((_key, player)) = found {
                    freeze.players.push(PlayerStateObservation {
                        moment: Some(MOMENT_FREEZE_END.to_string()),
                        player_id: Some(pov.id.clone()),
                        name: player.name.clone().or_else(|| pov.name.clone()),
                        side: Some(local_side),
                        observer_slot: None,
                        alive: Some(true),
                        health: None,
                        armor: player.armor_value.map(|value| value.round() as i32),
                        helmet: player.has_helmet,
                        defuse_kit: player.has_defuser,
                        money: player.post_buy_money.map(|value| value.round() as i32),
                        equipment_value: player.equip_value.map(|value| value.round() as i32),
                        round_kills: None,
                        round_headshot_kills: None,
                        weapons: player.inventory.clone(),
                        match_stats: None,
                        pre_buy_money: None,
                        spent: None,
                        source: Source::Gsi,
                        confidence: 1.0,
                    });
                }
            }
        }
    }
    let mut completed = freeze.clone();
    completed.outcome = Some(round_outcome(round));
    completed.bomb_events = bomb_observations(round);
    if regime.include_killfeed_history {
        completed.kills = kill_observations(round);
    }
    RoundFrames { freeze, completed }
}

/// Build causal observation frames for every round in a ground-truth document,
/// for one side and one regime. `completed` frames contain the round outcome
/// (and killfeed when the regime enables it) for history replay; `freeze`
/// frames are strictly causal for same-round freeze-end estimation.
pub fn build_side_frames(
    doc: &GroundTruthDoc,
    side: Side,
    regime: &RegimeSpec,
    pov: Option<&PovInfo>,
) -> BTreeMap<u32, RoundFrames> {
    let streaks = doc.loss_streaks_before();
    let mut frames = BTreeMap::new();
    for round in &doc.rounds {
        let pov_side = pov.and_then(|pov| doc.pov_side(round, pov));
        let round_streaks = streaks.get(&round.round).cloned().unwrap_or_default();
        frames.insert(
            round.round,
            build_round_frames(doc, round, side, &round_streaks, regime, pov, pov_side),
        );
    }
    frames
}

/// Round phase/bucket label matching the estimator's round_bucket conventions.
pub fn round_bucket_label(round: &GroundTruthRound) -> &'static str {
    crate::core::enemy_economy::behavior::round_bucket(round.round, round.expected_start_money)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_doc() -> GroundTruthDoc {
        let mut ct = GroundTruthTeam::default();
        let mut p = GroundTruthPlayer::default();
        p.steamid = Some("p_ct_1".into());
        p.name = Some("ct_one".into());
        p.side = Some(Side::CT);
        p.pre_buy_money = Some(800.0);
        p.post_buy_money = Some(0.0);
        p.spent = Some(800.0);
        p.equip_value = Some(800.0);
        p.match_stats_before = Some(GroundTruthMatchStats {
            kills: 1,
            deaths: 0,
            ..Default::default()
        });
        ct.players.insert("p_ct_1".into(), p);
        let mut t = GroundTruthTeam::default();
        let mut q = GroundTruthPlayer::default();
        q.steamid = Some("p_t_1".into());
        q.name = Some("t_one".into());
        q.side = Some(Side::T);
        q.pre_buy_money = Some(800.0);
        q.post_buy_money = Some(0.0);
        q.spent = Some(800.0);
        q.equip_value = Some(800.0);
        t.players.insert("p_t_1".into(), q);
        let round = GroundTruthRound {
            round: 1,
            half_start: true,
            winner: Some(Side::T),
            planted: true,
            planter: Some("p_t_1".into()),
            expected_start_money: Some(800),
            teams: GroundTruthTeams { ct, t },
            ..Default::default()
        };
        GroundTruthDoc {
            demo: GroundTruthDemo {
                file: Some("synthetic.dem".into()),
                map: Some("de_test".into()),
                ..Default::default()
            },
            rounds: vec![round],
            ..Default::default()
        }
    }

    #[test]
    fn frame_building_is_causal_and_preserves_regime_gating() {
        let doc = sample_doc();
        let pov = doc.resolve_pov(None).unwrap();
        let regime = parse_regime("roster_kda").unwrap();
        let frames = build_side_frames(&doc, Side::CT, &regime, Some(&pov));
        let rt = &frames[&1];
        assert!(rt.freeze.outcome.is_none());
        assert!(rt.freeze.kills.is_empty());
        assert_eq!(rt.freeze.roster.len(), 1);
        assert_eq!(rt.freeze.scoreboard.len(), 1);
        assert!(rt.completed.outcome.is_some());
        // Killfeed is off in this regime.
        assert!(rt.completed.kills.is_empty());
        // Public regime does not fabricate roster rows.
        let public = parse_regime("public").unwrap();
        let frames_public = build_side_frames(&doc, Side::CT, &public, Some(&pov));
        assert!(frames_public[&1].freeze.roster.is_empty());
        assert!(frames_public[&1].freeze.scoreboard.is_empty());
    }

    #[test]
    fn oracle_regimes_are_explicit_and_roster_gated() {
        let doc = sample_doc();
        let pov = doc.resolve_pov(None).unwrap();
        let money = parse_regime("scoreboard_money_oracle").unwrap();
        assert!(money.is_oracle());
        let frames = build_side_frames(&doc, Side::CT, &money, Some(&pov));
        assert_eq!(frames[&1].freeze.scoreboard.len(), 2);
        let local = parse_regime("local_gsi_oracle").unwrap();
        let local_frames_ct = build_side_frames(&doc, Side::CT, &local, Some(&pov));
        assert_eq!(local_frames_ct[&1].freeze.players.len(), 1);
        // POV is p_ct_1 (lexicographically smallest), so T side has no direct row.
        let local_frames_t = build_side_frames(&doc, Side::T, &local, Some(&pov));
        assert!(local_frames_t[&1].freeze.players.is_empty());
    }

    #[test]
    fn unknown_regime_is_rejected() {
        assert!(parse_regime("nope").is_err());
    }
}
