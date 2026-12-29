//! Deterministic team buy/drop planner (Stage 2 baseline).
//!
//! Enumerates coherent team buying plans (full buy, half buy, force buy, eco,
//! hero rifle, one-drop, two-drop) from a reconstructed
//! [`crate::core::team_economy::TeamEconomyState`], models personal purchases
//! and weapon donations, and projects current-round strength plus next-round
//! cash/readiness under conservative-loss / expected-loss / win scenarios.
//!
//! Scoring is deliberately a transparent, uncalibrated deterministic baseline
//! (no hidden player-performance/ML weights). Player-aware recipient/donor
//! scoring is isolated behind [`PlayerPriorityModel`] for Stage 3, and the
//! scenario assumptions/weights are explicit configuration for Stage 4
//! empirical calibration.

use crate::core::economy::PlayerIncomeLine;
use crate::core::loadout::{weapon_class, WeaponClass};
use crate::core::provenance::{Confidence, Source, Tracked};
use crate::core::rules::{
    canonical_item_name, kill_award_for_item, PriceTable, RoundEndReason, RoundIncomeInput,
    RuleTable, Side,
};
use crate::core::team_economy::{
    economy_rule_notes, existing_equipment_cost, InfoConfidence, InventoryItem, PlayerEconomy,
    TeamEconomyState, WeaponOrigin,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Version of the deterministic team buy planner baseline.
pub const BUY_PLANNER_VERSION: &str = "team-buy-planner-2025.12.1";

/// Candidate team buy configuration kind.
#[derive(
    Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
pub enum BuyPlanKind {
    /// Every modeled player buys the full-buy template.
    FullBuy,
    /// Every modeled player buys the gun/half-buy template.
    HalfBuy,
    /// Every modeled player buys the force-buy template.
    ForceBuy,
    /// Everyone saves (keeps existing inventory, buys nothing).
    #[default]
    Eco,
    /// One player gets a premium rifle + armor/helmet while others save.
    HeroRifle,
    /// One purchased weapon donation to a needy recipient.
    OneDrop,
    /// Two purchased weapon donations to two recipients.
    TwoDrop,
}

impl BuyPlanKind {
    /// Stable lowercase identifier.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FullBuy => "full_buy",
            Self::HalfBuy => "half_buy",
            Self::ForceBuy => "force_buy",
            Self::Eco => "eco",
            Self::HeroRifle => "hero_rifle",
            Self::OneDrop => "one_drop",
            Self::TwoDrop => "two_drop",
        }
    }

    /// Human-readable title.
    pub fn title(self) -> &'static str {
        match self {
            Self::FullBuy => "Full buy",
            Self::HalfBuy => "Half buy",
            Self::ForceBuy => "Force buy",
            Self::Eco => "Eco / save",
            Self::HeroRifle => "Hero rifle",
            Self::OneDrop => "One-drop force",
            Self::TwoDrop => "Two-drop force",
        }
    }
}

/// Per-side loadout template item lists. Items are canonical price-table names
/// (e.g. `AK-47`, `Kevlar`, `Flashbang`); duplicate entries express quantity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlannerLoadoutTemplates {
    /// T-side full-buy template.
    pub t_full: Vec<String>,
    /// CT-side full-buy template.
    pub ct_full: Vec<String>,
    /// T-side half/gun template.
    pub t_half: Vec<String>,
    /// CT-side half/gun template.
    pub ct_half: Vec<String>,
    /// T-side force-buy template.
    pub t_force: Vec<String>,
    /// CT-side force-buy template.
    pub ct_force: Vec<String>,
    /// T-side hero-rifle template (premium rifle + armor/helmet).
    pub t_hero: Vec<String>,
    /// CT-side hero-rifle template.
    pub ct_hero: Vec<String>,
    /// Weapon T donors purchase when donating.
    pub t_donation_weapon: String,
    /// Weapon CT donors purchase when donating.
    pub ct_donation_weapon: String,
}

impl Default for PlannerLoadoutTemplates {
    fn default() -> Self {
        Self {
            t_full: vec![
                "AK-47",
                "Kevlar",
                "Helmet",
                "Smoke Grenade",
                "Flashbang",
                "Flashbang",
                "Molotov",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            ct_full: vec![
                "M4A1-S",
                "Kevlar",
                "Helmet",
                "Smoke Grenade",
                "Flashbang",
                "Flashbang",
                "Incendiary Grenade",
                "Defuse Kit",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            t_half: vec!["Galil AR", "Kevlar", "Smoke Grenade", "Flashbang"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ct_half: vec!["FAMAS", "Kevlar", "Smoke Grenade", "Flashbang"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            t_force: vec!["MAC-10", "Kevlar", "Flashbang"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ct_force: vec!["MP9", "Kevlar", "Flashbang"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            t_hero: vec!["AK-47", "Kevlar", "Helmet"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            ct_hero: vec!["M4A1-S", "Kevlar", "Helmet"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            t_donation_weapon: "AK-47".to_string(),
            ct_donation_weapon: "M4A1-S".to_string(),
        }
    }
}

impl PlannerLoadoutTemplates {
    /// Template items for a plan kind and side. `None` for plans without a
    /// fixed template (eco/drop plans).
    pub fn items_for(&self, kind: BuyPlanKind, side: Side) -> Option<&[String]> {
        match (kind, side) {
            (BuyPlanKind::FullBuy, Side::T) => Some(&self.t_full),
            (BuyPlanKind::FullBuy, Side::CT) => Some(&self.ct_full),
            (BuyPlanKind::HalfBuy, Side::T) => Some(&self.t_half),
            (BuyPlanKind::HalfBuy, Side::CT) => Some(&self.ct_half),
            (BuyPlanKind::ForceBuy, Side::T) => Some(&self.t_force),
            (BuyPlanKind::ForceBuy, Side::CT) => Some(&self.ct_force),
            (BuyPlanKind::HeroRifle, Side::T) => Some(&self.t_hero),
            (BuyPlanKind::HeroRifle, Side::CT) => Some(&self.ct_hero),
            _ => None,
        }
    }

    /// Weapon purchased for donation on `side`.
    pub fn donation_weapon(&self, side: Side) -> &str {
        match side {
            Side::T => &self.t_donation_weapon,
            Side::CT => &self.ct_donation_weapon,
        }
    }
}

/// Role-neutral loadout strength weights (transparent heuristic points).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StrengthWeights {
    /// Premium rifle/sniper primary (AK/M4/AUG/SG/AWP/etc.).
    pub premium_primary: f64,
    /// Other primary (SMG/shotgun/LMG, Galil/FAMAS/SSG).
    pub other_primary: f64,
    /// Non-default pistol.
    pub secondary: f64,
    /// Armor present.
    pub armor: f64,
    /// Helmet present.
    pub helmet: f64,
    /// Defuse kit (CT).
    pub defuse_kit: f64,
    /// Each grenade credit.
    pub grenade_each: f64,
    /// Maximum number of credited grenades per player.
    pub max_grenade_credit: u32,
    /// Maximum strength per player.
    pub max_player_strength: f64,
}

impl Default for StrengthWeights {
    fn default() -> Self {
        Self {
            premium_primary: 0.45,
            other_primary: 0.30,
            secondary: 0.10,
            armor: 0.15,
            helmet: 0.05,
            defuse_kit: 0.05,
            grenade_each: 0.05,
            max_grenade_credit: 5,
            max_player_strength: 1.0,
        }
    }
}

/// Plan scoring trade-off weights (uncalibrated transparent baseline).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlannerScoringWeights {
    /// Weight on normalized current-round strength.
    pub current_round_strength: f64,
    /// Weight on conservative-loss next-round buy readiness.
    pub future_readiness: f64,
}

impl Default for PlannerScoringWeights {
    fn default() -> Self {
        Self {
            current_round_strength: 1.5,
            future_readiness: 1.0,
        }
    }
}

/// Deterministic scenario assumptions (explicit, replaceable by Stage 4).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlannerScenarioAssumptions {
    /// Expected kills per player in the expected-loss scenario.
    pub expected_loss_kills_per_player: u32,
    /// Expected kills per player in the win scenario.
    pub expected_win_kills_per_player: u32,
    /// Expected T deaths counted for CT shared bonus in an expected loss.
    pub expected_t_deaths_on_loss_ct: u32,
    /// Expected T deaths counted for CT shared bonus in a win.
    pub expected_t_deaths_on_win_ct: u32,
    /// Whether expected T loss assumes the bomb was planted (T defused bonus).
    pub expected_loss_t_planted: bool,
    /// Whether expected/win scenario assumes an objective win ($3,500).
    pub expected_win_objective: bool,
    /// Whether conservative T loss assumes alive T timeout with no plant ($0).
    pub conservative_loss_t_timeout_no_plant: bool,
    /// Expected loss retention fraction of planned equipment value (0..=1).
    pub expected_loss_retention_rate: f64,
    /// Win retention fraction of planned equipment value (0..=1).
    pub win_retention_rate: f64,
    /// Optional modeled planter index (bonus assigned only when set).
    pub planter_player_index: Option<usize>,
    /// Optional modeled defuser index (bonus assigned only when set).
    pub defuser_player_index: Option<usize>,
}

impl Default for PlannerScenarioAssumptions {
    fn default() -> Self {
        Self {
            expected_loss_kills_per_player: 1,
            expected_win_kills_per_player: 1,
            expected_t_deaths_on_loss_ct: 3,
            expected_t_deaths_on_win_ct: 4,
            expected_loss_t_planted: true,
            expected_win_objective: false,
            conservative_loss_t_timeout_no_plant: false,
            expected_loss_retention_rate: 0.25,
            win_retention_rate: 0.55,
            planter_player_index: None,
            defuser_player_index: None,
        }
    }
}

/// Complete planner configuration (rules/prices/loadouts/scoring/scenarios).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlannerConfig {
    /// Versioned rules table.
    pub rules: RuleTable,
    /// Versioned item price table.
    pub prices: PriceTable,
    /// Loadout templates and donation weapon choices.
    pub loadouts: PlannerLoadoutTemplates,
    /// Role-neutral loadout strength weights.
    pub strength: StrengthWeights,
    /// Current-vs-future scoring weights.
    pub scoring: PlannerScoringWeights,
    /// Deterministic scenario event/retention assumptions.
    pub scenarios: PlannerScenarioAssumptions,
}

impl PlannerConfig {
    /// Validate configuration values and template items/prices.
    pub fn validate(&self) -> Result<(), String> {
        self.rules.validate()?;
        self.prices.validate()?;
        for (name, template) in [
            ("tFull", &self.loadouts.t_full),
            ("ctFull", &self.loadouts.ct_full),
            ("tHalf", &self.loadouts.t_half),
            ("ctHalf", &self.loadouts.ct_half),
            ("tForce", &self.loadouts.t_force),
            ("ctForce", &self.loadouts.ct_force),
            ("tHero", &self.loadouts.t_hero),
            ("ctHero", &self.loadouts.ct_hero),
        ] {
            if template.is_empty() {
                return Err(format!("loadout template {name} must not be empty"));
            }
            for item in template {
                if self.prices.price(item).is_none() {
                    return Err(format!(
                        "loadout template {name} contains unknown unpriced item '{item}'"
                    ));
                }
            }
        }
        for (name, item) in [
            ("tDonationWeapon", &self.loadouts.t_donation_weapon),
            ("ctDonationWeapon", &self.loadouts.ct_donation_weapon),
        ] {
            if self.prices.price(item).is_none() {
                return Err(format!("{name} contains unknown unpriced item '{item}'"));
            }
            if !primary_rank(item).is_some_and(|rank| rank >= 3) {
                return Err(format!("{name} must be a premium primary weapon"));
            }
        }
        for (name, value) in [
            (
                "expectedLossRetentionRate",
                self.scenarios.expected_loss_retention_rate,
            ),
            ("winRetentionRate", self.scenarios.win_retention_rate),
        ] {
            if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                return Err(format!("{name} must be between 0 and 1"));
            }
        }
        for (name, value) in [
            ("currentRoundStrength", self.scoring.current_round_strength),
            ("futureReadiness", self.scoring.future_readiness),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!("scoring weight {name} must be finite and >= 0"));
            }
        }
        for (name, value) in [
            ("premiumPrimary", self.strength.premium_primary),
            ("otherPrimary", self.strength.other_primary),
            ("secondary", self.strength.secondary),
            ("armor", self.strength.armor),
            ("helmet", self.strength.helmet),
            ("defuseKit", self.strength.defuse_kit),
            ("grenadeEach", self.strength.grenade_each),
            ("maxPlayerStrength", self.strength.max_player_strength),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!("strength weight {name} must be finite and >= 0"));
            }
        }
        Ok(())
    }

    fn template_cost(&self, template: &[String]) -> Result<i32, String> {
        let mut total = 0;
        for item in template {
            total += self
                .prices
                .price(item)
                .ok_or_else(|| format!("unpriced template item '{item}'"))?;
        }
        Ok(total)
    }
}

/// Extension seam for later player-aware recipient/donor scoring.
///
/// The default [`RoleNeutralPriorityModel`] uses only inventory/cash/needs and
/// contains no player-performance, role or ML weights.
pub trait PlayerPriorityModel {
    /// Score a candidate recipient of a donated/premium weapon (higher is
    /// better).
    fn recipient_score(&self, player: &PlayerEconomy, side: Side, config: &PlannerConfig) -> f64;

    /// Score a candidate donor (higher is better). `surplus` is the planner's
    /// estimated cash surplus after the modeled donation and own-loadout cost.
    fn donor_score(
        &self,
        player: &PlayerEconomy,
        side: Side,
        surplus: Option<i32>,
        config: &PlannerConfig,
    ) -> f64;
}

/// Baseline role-neutral recipient/donor heuristic.
#[derive(Clone, Copy, Debug, Default)]
pub struct RoleNeutralPriorityModel;

impl PlayerPriorityModel for RoleNeutralPriorityModel {
    fn recipient_score(&self, player: &PlayerEconomy, side: Side, config: &PlannerConfig) -> f64 {
        let (existing, _) = effective_existing(player, side);
        let rank = existing
            .primary
            .as_ref()
            .and_then(|p| primary_rank(&p.item))
            .unwrap_or(0);
        let mut score = match rank {
            0 => 1000.0,
            1..=2 => 500.0,
            _ => 0.0,
        };
        if let Some(cash) = player.known_cash() {
            let armor_cost = config.prices.price("Kevlar").unwrap_or(650)
                + config.prices.price("Helmet").unwrap_or(350);
            if cash >= armor_cost {
                score += 300.0;
            } else {
                score += (cash.max(0) as f64) / 4.0;
            }
            let full_cost = config
                .template_cost(
                    config
                        .loadouts
                        .items_for(BuyPlanKind::FullBuy, side)
                        .unwrap_or(&[]),
                )
                .unwrap_or(4800);
            if cash >= full_cost {
                score -= 300.0;
            }
        }
        score
    }

    fn donor_score(
        &self,
        _player: &PlayerEconomy,
        _side: Side,
        surplus: Option<i32>,
        _config: &PlannerConfig,
    ) -> f64 {
        surplus.map(|value| value as f64).unwrap_or(-10_000.0)
    }
}

/// Planned purchase purpose.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PurchasePurpose {
    /// Item bought for the player themselves.
    Personal,
    /// Item bought as a donation for another player.
    Donation {
        /// Recipient display label/key.
        recipient: String,
    },
}

/// One item purchase in a player plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlannedPurchase {
    /// Canonical item name.
    pub item: String,
    /// Price charged to the buyer.
    pub price: i32,
    /// Whether personal or donation purchase.
    pub purpose: PurchasePurpose,
}

/// Modeled final loadout (existing effective gear + planned purchases/donations).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlannedFinalLoadout {
    /// Final primary weapon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<InventoryItem>,
    /// Final secondary pistol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<InventoryItem>,
    /// Armor durability 0..=100 (0 when absent).
    pub armor: i32,
    /// Helmet present.
    pub helmet: bool,
    /// Defuse kit present.
    pub defuse_kit: bool,
    /// Final grenades.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grenades: Vec<InventoryItem>,
    /// Purchase-cost value of effective final items (default pistols excluded).
    pub equipment_cost: i32,
}

/// Planned weapon donation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WeaponDonation {
    /// Donor label/key.
    pub from: String,
    /// Recipient label/key.
    pub to: String,
    /// Donated item (canonical name).
    pub item: String,
    /// Cost paid by donor (full weapon price).
    pub cost: i32,
    /// Origin recorded for recipient (`donated`).
    pub origin: WeaponOrigin,
}

/// One player's modeled buy plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerBuyPlan {
    /// Stable player key (id/name/slot).
    pub player_key: String,
    /// SteamID if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Slot if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Known cash before buy/side effects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_before: Option<i32>,
    /// Confidence in cash.
    pub cash_confidence: InfoConfidence,
    /// Planned personal and donation purchases charged to this player.
    pub purchases: Vec<PlannedPurchase>,
    /// Personal purchase spend.
    pub personal_spend: i32,
    /// Donation purchase spend.
    pub donation_spend: i32,
    /// Total spend charged to this player.
    pub total_spend: i32,
    /// Cash after purchases if known and affordable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_after: Option<i32>,
    /// Cash shortfall for this player's intended spend (0 when affordable or unknown).
    pub shortfall: i32,
    /// Starting known effective equipment purchase value.
    pub starting_equipment_value: i32,
    /// Resulting planned loadout.
    pub final_loadout: PlannedFinalLoadout,
    /// Role-neutral normalized current strength score.
    pub current_strength: f64,
    /// Confidence in resulting loadout reconstruction.
    pub loadout_confidence: InfoConfidence,
    /// Transparent assumptions/caveats for this player.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Plan feasibility status.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlanFeasibilityStatus {
    /// Feasible for all modeled known-cash players.
    Feasible,
    /// Infeasible under modeled cash/recipient/donor constraints.
    Infeasible,
}

/// Plan feasibility details.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlanFeasibility {
    /// Feasibility status.
    pub status: PlanFeasibilityStatus,
    /// Total modeled cash shortfall.
    pub shortfall: i32,
    /// Reasons when infeasible/partial.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

/// Round-outcome scenario used by planner projections.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum PlanScenario {
    /// Loss with no kills, no plant and no extra income.
    ConservativeLoss,
    /// Loss with transparent expected kill/plant/CT-bonus assumptions.
    ExpectedLoss,
    /// Win with transparent expected reward/kill assumptions.
    Win,
}

impl PlanScenario {
    /// Stable lowercase identifier.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConservativeLoss => "conservative_loss",
            Self::ExpectedLoss => "expected_loss",
            Self::Win => "win",
        }
    }
}

/// Per-player next-round projection under one scenario.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerScenarioProjection {
    /// Stable player key.
    pub player_key: String,
    /// SteamID if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Name if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Round-end income lines (including explicit unknown lines).
    pub income_lines: Vec<PlayerIncomeLine>,
    /// Sum of known income lines (`None` when an income line is unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub income_total: Option<i32>,
    /// Cash after purchases before round-end income.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash_after: Option<i32>,
    /// Projected next-round cash (or half-start reset money).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round_cash: Option<i32>,
    /// Whether the money cap clipped the projected cash.
    pub money_cap_applied: bool,
    /// Expected retained equipment purchase value into next round.
    pub retained_equipment_value: i32,
    /// Expected next-round buy readiness (`next_round_cash + retained value`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round_readiness: Option<i32>,
    /// Full-buy target cost per player from empty inventory.
    pub full_buy_target_cost: i32,
    /// Shortfall to full-buy target (`None` when readiness unknown).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_buy_shortfall: Option<i32>,
    /// Whether next-round cash+retained value covers a full buy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_buy_ready: Option<bool>,
    /// Whether next-round cash+retained value covers a half buy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub half_buy_ready: Option<bool>,
    /// Player assumptions for this scenario projection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Team next-round projection under one scenario.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioProjection {
    /// Scenario identifier.
    pub scenario: PlanScenario,
    /// `loss` or `win`.
    pub outcome: String,
    /// Next round number if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round: Option<u32>,
    /// Whether next round is a half/OT start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round_is_half_start: Option<bool>,
    /// Half-start money if next round resets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round_start_money: Option<i32>,
    /// Per-player projections.
    pub players: Vec<PlayerScenarioProjection>,
    /// Sum of known next-round cash across players.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_next_cash: Option<i32>,
    /// Sum of expected retained equipment values.
    pub total_retained_equipment_value: i32,
    /// Sum of known next-round readiness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_readiness: Option<i32>,
    /// Number of players expected able to full-buy next round.
    pub full_buy_ready_players: u32,
    /// Scenario-level assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Transparent score components for a plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanScore {
    /// Sum of player normalized current strength scores.
    pub current_strength_total: f64,
    /// Sum of normalized conservative-loss next-round readiness.
    pub future_readiness_total: f64,
    /// Current strength weighted component.
    pub current_component: f64,
    /// Future readiness weighted component.
    pub future_component: f64,
    /// Total deterministic score.
    pub total: f64,
    /// Applied current-round weight.
    pub current_weight: f64,
    /// Applied future-readiness weight (0 when next round resets).
    pub future_weight: f64,
    /// Whether future weight was suppressed by a half/OT reset.
    pub future_suppressed_by_reset: bool,
    /// Scoring notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Comparison of a non-selected plan against the selected plan.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlanComparison {
    /// Selected plan id.
    pub selected_plan_id: String,
    /// `this plan score - selected plan score`.
    pub score_delta: f64,
    /// Current strength delta vs selected.
    pub current_strength_delta: f64,
    /// Future readiness delta vs selected.
    pub future_readiness_delta: f64,
    /// Conservative-loss total readiness delta vs selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conservative_loss_readiness_delta: Option<i32>,
    /// Expected-loss total readiness delta vs selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_loss_readiness_delta: Option<i32>,
    /// Plain-language explanation.
    pub explanation: String,
}

/// One evaluated candidate buy plan with structured explanations.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BuyPlanEvaluation {
    /// Stable plan id (`full_buy`, `eco`, ...).
    pub plan_id: String,
    /// Plan kind.
    pub kind: BuyPlanKind,
    /// Human-readable title.
    pub title: String,
    /// Whether this plan is the selected recommendation.
    pub selected: bool,
    /// Feasibility status/details.
    pub feasibility: PlanFeasibility,
    /// Per-player modeled plans.
    pub players: Vec<PlayerBuyPlan>,
    /// Planned donations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub donations: Vec<WeaponDonation>,
    /// Total team spend (personal + donations).
    pub total_spend: i32,
    /// Total starting effective equipment value.
    pub starting_equipment_value: i32,
    /// Total final effective equipment value (purchase-cost basis).
    pub final_equipment_value: i32,
    /// Sum of normalized current strength scores.
    pub current_strength: f64,
    /// Projections for conservative loss, expected loss and win.
    pub projections: Vec<ScenarioProjection>,
    /// Deterministic score components.
    pub score: PlanScore,
    /// Structured reasons/explanations for this plan.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explanations: Vec<String>,
    /// Explicit caveats for this plan.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Comparison against the selected plan when not selected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comparison: Option<PlanComparison>,
}

/// Marginal value of adding a second donation (two-drop vs one-drop).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SecondDropMarginalValue {
    /// One-drop plan id if evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_drop_plan_id: Option<String>,
    /// Two-drop plan id if evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub two_drop_plan_id: Option<String>,
    /// Whether the second donation itself was feasible.
    pub second_drop_feasible: bool,
    /// Second donated weapon if modeled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_donation: Option<WeaponDonation>,
    /// Score delta (`two_drop - one_drop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_delta: Option<f64>,
    /// Current-strength delta (`two_drop - one_drop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_strength_delta: Option<f64>,
    /// Conservative-loss total readiness delta (`two_drop - one_drop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conservative_loss_readiness_delta: Option<i32>,
    /// Expected-loss total readiness delta (`two_drop - one_drop`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_loss_readiness_delta: Option<i32>,
    /// Conservative next-round cash delta for the second donor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub donor_next_cash_delta: Option<i32>,
    /// Current strength gain for the second recipient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient_strength_delta: Option<f64>,
    /// Structured explanation of the second-drop marginal value.
    pub explanation: String,
}

/// Coverage/incompleteness summary for planner input.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PlanCoverage {
    /// Standard team size modeled.
    pub team_size: u32,
    /// Known player entries.
    pub known_players: u32,
    /// Players with known cash used for purchase/donation budgets.
    pub known_cash_players: u32,
    /// Unknown roster slots.
    pub unknown_slots: u32,
    /// Whether coverage is partial (missing slots/cash/inventory).
    pub partial: bool,
    /// Whether the team side was known.
    pub side_known: bool,
}

/// Complete deterministic team buy planner result.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamBuyPlanResult {
    /// Planner version.
    pub version: String,
    /// Active ruleset version.
    pub ruleset_version: String,
    /// Active price table version.
    pub price_table_version: String,
    /// Team side if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Current round if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Next round if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round: Option<u32>,
    /// Whether next round is a half/OT reset if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_round_is_half_start: Option<bool>,
    /// Recommended plan id, if a feasible candidate exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_plan_id: Option<String>,
    /// Recommended plan kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_plan_kind: Option<BuyPlanKind>,
    /// Confidence in input data coverage for the recommendation.
    pub recommendation_confidence: InfoConfidence,
    /// All evaluated candidate plans (selected flag marks recommendation).
    pub plans: Vec<BuyPlanEvaluation>,
    /// Second-drop marginal value comparison when drop plans were evaluated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_drop_marginal: Option<SecondDropMarginalValue>,
    /// Overall structured explanations (selected/rejected/second-drop).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub explanations: Vec<String>,
    /// Input/planner caveats (incomplete information first-class).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Planner assumptions (heuristic baseline, scenario assumptions, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Versioned rules notes, including flagged version-dependent rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_notes: Vec<String>,
    /// Input coverage summary.
    pub coverage: PlanCoverage,
}

#[derive(Clone, Debug, Default)]
struct EffectiveExisting {
    primary: Option<InventoryItem>,
    secondary: Option<InventoryItem>,
    armor: i32,
    helmet: bool,
    defuse_kit: bool,
    grenades: Vec<InventoryItem>,
}

fn effective_existing(player: &PlayerEconomy, side: Side) -> (EffectiveExisting, Vec<String>) {
    let mut assumptions = Vec::new();
    if player.inventory_confidence == InfoConfidence::Unknown {
        assumptions.push(
            "inventory confidence unknown; only observed/known fields are modeled".to_string(),
        );
    }
    if player.primary.is_some() && !player.has_known_primary() {
        assumptions
            .push("primary weapon has unknown confidence and is not assumed owned".to_string());
    }
    if player.weapons_confidence == InfoConfidence::Unknown && player.primary.is_none() {
        assumptions.push("weapon inventory unknown; treated as no known primary".to_string());
    }
    if player.armor.confidence == InfoConfidence::Unknown && !player.effective_helmet() {
        assumptions.push("armor state unknown; treated as no armor".to_string());
    }
    if player.helmet.confidence == InfoConfidence::Unknown {
        assumptions.push("helmet state unknown; treated as no helmet".to_string());
    }
    if player.defuse_kit.confidence == InfoConfidence::Unknown && side == Side::CT {
        assumptions.push("defuse kit state unknown; treated as none".to_string());
    }
    let primary = player.known_primary().cloned();
    let secondary = player
        .secondary
        .as_ref()
        .filter(|item| item.is_known())
        .cloned();
    let grenades = player
        .known_grenades()
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
    let armor = if player.effective_armor() > 0 {
        player.effective_armor()
    } else if player.effective_helmet() {
        100
    } else {
        0
    };
    (
        EffectiveExisting {
            primary,
            secondary,
            armor,
            helmet: player.effective_helmet(),
            defuse_kit: player.effective_defuse_kit(),
            grenades,
        },
        assumptions,
    )
}

fn canonical_item(raw: &str) -> String {
    canonical_item_name(raw)
        .map(str::to_string)
        .unwrap_or_else(|| raw.trim().to_string())
}

fn is_primary_class(class: WeaponClass) -> bool {
    matches!(
        class,
        WeaponClass::Rifle
            | WeaponClass::Sniper
            | WeaponClass::Smg
            | WeaponClass::Shotgun
            | WeaponClass::Lmg
    )
}

fn primary_rank(item: &str) -> Option<u8> {
    let canonical = canonical_item(item);
    match weapon_class(&canonical) {
        WeaponClass::Rifle => match canonical.as_str() {
            "AK-47" | "M4A1-S" | "M4A4" | "AUG" | "SG 553" => Some(3),
            "Galil AR" | "FAMAS" => Some(2),
            _ => Some(2),
        },
        WeaponClass::Sniper => match canonical.as_str() {
            "SSG 08" => Some(2),
            _ => Some(3),
        },
        WeaponClass::Smg | WeaponClass::Shotgun | WeaponClass::Lmg => Some(1),
        _ => None,
    }
}

fn is_premium_primary(item: &str) -> bool {
    primary_rank(item).is_some_and(|rank| rank >= 3)
}

fn is_default_pistol(item: &str, side: Side) -> bool {
    matches!(
        (side, canonical_item(item).as_str()),
        (Side::T, "Glock-18") | (Side::CT, "USP-S")
    )
}

fn template_primary(template: &[String]) -> Option<String> {
    template
        .iter()
        .map(|item| canonical_item(item))
        .find(|item| is_primary_class(weapon_class(item)))
}

fn template_has(template: &[String], target: &str) -> bool {
    template.iter().any(|item| canonical_item(item) == target)
}

/// Compute missing items (in purchase priority order) and their total cost.
fn missing_for_template(
    existing: &EffectiveExisting,
    template: &[String],
    prices: &PriceTable,
) -> Result<(Vec<String>, i32), String> {
    let mut missing: Vec<String> = Vec::new();
    let existing_primary_rank = existing
        .primary
        .as_ref()
        .and_then(|item| primary_rank(&item.item))
        .unwrap_or(0);
    let required_primary = template_primary(template);
    let required_primary_rank = required_primary
        .as_ref()
        .and_then(|item| primary_rank(item))
        .unwrap_or(0);
    if let Some(primary) = &required_primary {
        if existing_primary_rank < required_primary_rank {
            missing.push(primary.clone());
        }
    }

    let wants_kevlar = template_has(template, "Kevlar");
    let wants_helmet = template_has(template, "Helmet");
    if wants_kevlar && wants_helmet {
        if !existing.helmet {
            if existing.armor > 0 {
                missing.push("Helmet".to_string());
            } else {
                missing.push("Kevlar".to_string());
                missing.push("Helmet".to_string());
            }
        }
    } else if wants_kevlar && existing.armor <= 0 && !existing.helmet {
        missing.push("Kevlar".to_string());
    } else if wants_helmet && !existing.helmet {
        missing.push("Helmet".to_string());
    }
    if template_has(template, "Defuse Kit") && !existing.defuse_kit {
        missing.push("Defuse Kit".to_string());
    }

    // Count existing non-special items (grenades etc.) and buy missing copies.
    let mut existing_counts: BTreeMap<String, u32> = BTreeMap::new();
    for grenade in &existing.grenades {
        *existing_counts.entry(grenade.item.clone()).or_insert(0) += 1;
    }
    if let Some(secondary) = &existing.secondary {
        *existing_counts.entry(secondary.item.clone()).or_insert(0) += 1;
    }
    let mut required_counts: BTreeMap<String, u32> = BTreeMap::new();
    for item in template {
        let canonical = canonical_item(item);
        if Some(&canonical) == required_primary.as_ref()
            || canonical == "Kevlar"
            || canonical == "Helmet"
            || canonical == "Defuse Kit"
        {
            continue;
        }
        *required_counts.entry(canonical).or_insert(0) += 1;
    }
    for (item, required) in required_counts {
        let owned = existing_counts.get(&item).copied().unwrap_or(0);
        for _ in owned..required {
            missing.push(item.clone());
        }
    }
    let mut total = 0;
    for item in &missing {
        let price = prices
            .price(item)
            .ok_or_else(|| format!("unpriced item '{item}' in template"))?;
        total += price;
    }
    Ok((missing, total))
}

fn build_final_loadout(
    player: &PlayerEconomy,
    side: Side,
    personal_items: &[String],
    donated_primary: Option<&str>,
    prices: &PriceTable,
) -> (PlannedFinalLoadout, Vec<String>, InfoConfidence) {
    let (existing, mut assumptions) = effective_existing(player, side);
    let mut final_primary = existing.primary.clone();
    if let Some(donated) = donated_primary {
        final_primary = Some(InventoryItem {
            item: canonical_item(donated),
            raw_name: None,
            origin: WeaponOrigin::Donated,
            confidence: InfoConfidence::Inferred,
            assumptions: vec!["modeled donation from teammate".to_string()],
        });
    }
    let mut armor = existing.armor;
    let mut helmet = existing.helmet;
    let mut defuse_kit = existing.defuse_kit;
    let mut grenades = existing.grenades.clone();
    let mut had_purchase = false;
    for raw in personal_items {
        let item = canonical_item(raw);
        had_purchase = true;
        if is_primary_class(weapon_class(&item)) {
            let rank = primary_rank(&item).unwrap_or(0);
            let current_rank = final_primary
                .as_ref()
                .and_then(|p| primary_rank(&p.item))
                .unwrap_or(0);
            if rank > current_rank {
                final_primary = Some(InventoryItem {
                    item,
                    raw_name: None,
                    origin: WeaponOrigin::Bought,
                    confidence: InfoConfidence::Inferred,
                    assumptions: vec!["modeled purchase for current round".to_string()],
                });
            }
        } else if item == "Kevlar" {
            armor = 100;
        } else if item == "Helmet" {
            helmet = true;
        } else if item == "Defuse Kit" {
            defuse_kit = true;
        } else if weapon_class(&item) == WeaponClass::Grenade {
            grenades.push(InventoryItem {
                item,
                raw_name: None,
                origin: WeaponOrigin::Bought,
                confidence: InfoConfidence::Inferred,
                assumptions: vec!["modeled purchase for current round".to_string()],
            });
        } else if weapon_class(&item) == WeaponClass::Pistol {
            // Only replace default/unknown secondary if the item is a real pistol.
        } else {
            assumptions.push(format!(
                "modeled purchase of non-loadout item '{item}' ignored for final loadout"
            ));
        }
    }
    let secondary = existing.secondary.clone();
    let mut equipment_cost = 0;
    if let Some(primary) = &final_primary {
        equipment_cost += prices.price(&primary.item).unwrap_or(0);
    }
    if let Some(secondary) = &secondary {
        if !is_default_pistol(&secondary.item, side) {
            equipment_cost += prices.price(&secondary.item).unwrap_or(0);
        }
    }
    if armor > 0 {
        equipment_cost += prices.price("Kevlar").unwrap_or(0);
    }
    if helmet {
        equipment_cost += prices.price("Helmet").unwrap_or(0);
    }
    if defuse_kit {
        equipment_cost += prices.price("Defuse Kit").unwrap_or(0);
    }
    for grenade in &grenades {
        equipment_cost += prices.price(&grenade.item).unwrap_or(0);
    }
    let has_effective_items =
        final_primary.is_some() || armor > 0 || helmet || defuse_kit || !grenades.is_empty();
    let loadout_confidence = if had_purchase || donated_primary.is_some() || has_effective_items {
        InfoConfidence::Inferred.min(player.inventory_confidence)
    } else {
        player.inventory_confidence
    };
    (
        PlannedFinalLoadout {
            primary: final_primary,
            secondary,
            armor,
            helmet,
            defuse_kit,
            grenades,
            equipment_cost,
        },
        assumptions,
        loadout_confidence,
    )
}

fn loadout_strength(loadout: &PlannedFinalLoadout, side: Side, weights: &StrengthWeights) -> f64 {
    let mut score = 0.0;
    if let Some(primary) = &loadout.primary {
        if is_premium_primary(&primary.item) {
            score += weights.premium_primary;
        } else {
            score += weights.other_primary;
        }
    }
    if let Some(secondary) = &loadout.secondary {
        if !is_default_pistol(&secondary.item, side) {
            score += weights.secondary;
        }
    }
    if loadout.armor > 0 {
        score += weights.armor;
    }
    if loadout.helmet {
        score += weights.helmet;
    }
    if loadout.defuse_kit && side == Side::CT {
        score += weights.defuse_kit;
    }
    let credited_grenades = loadout
        .grenades
        .len()
        .min(weights.max_grenade_credit as usize);
    score += weights.grenade_each * credited_grenades as f64;
    score.min(weights.max_player_strength)
}

fn player_key(player: &PlayerEconomy, index: usize) -> String {
    player
        .player_id
        .clone()
        .or_else(|| player.name.clone())
        .or_else(|| player.slot.map(|slot| format!("slot-{slot}")))
        .unwrap_or_else(|| format!("player-{}", index + 1))
}

fn player_label(player: &PlayerEconomy, index: usize) -> String {
    player
        .name
        .clone()
        .or_else(|| player.player_id.clone())
        .unwrap_or_else(|| player_key(player, index))
}

#[derive(Clone, Debug, Default)]
struct PlayerPlanDraft {
    personal_items: Vec<String>,
    donation_items: Vec<(String, String)>,
    donated_primary: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct PlanDraft {
    kind: BuyPlanKind,
    players: Vec<PlayerPlanDraft>,
    donations: Vec<WeaponDonation>,
    reasons: Vec<String>,
    caveats: Vec<String>,
}

fn normalize_draft_players(count: usize, kind: BuyPlanKind) -> PlanDraft {
    PlanDraft {
        kind,
        players: vec![PlayerPlanDraft::default(); count],
        donations: Vec::new(),
        reasons: Vec::new(),
        caveats: Vec::new(),
    }
}

fn blank_existing() -> EffectiveExisting {
    EffectiveExisting::default()
}

fn add_template_purchases_unconditional(
    player: &PlayerEconomy,
    side: Side,
    template: &[String],
    config: &PlannerConfig,
    draft: &mut PlayerPlanDraft,
) -> Result<i32, String> {
    let (existing, _) = effective_existing(player, side);
    let (missing, cost) = missing_for_template(&existing, template, &config.prices)?;
    draft.personal_items.extend(missing);
    Ok(cost)
}

fn affordable_prefix(
    existing: &EffectiveExisting,
    template: &[String],
    budget: i32,
    config: &PlannerConfig,
) -> Result<(Vec<String>, i32), String> {
    let (missing, _) = missing_for_template(existing, template, &config.prices)?;
    let mut remaining = budget.max(0);
    let mut bought = Vec::new();
    let mut spent = 0;
    let mut have_armor = existing.armor > 0 || existing.helmet;
    let mut bought_kevlar = false;
    for item in missing {
        if item == "Helmet" && !(have_armor || bought_kevlar) {
            continue;
        }
        let price = config
            .prices
            .price(&item)
            .ok_or_else(|| format!("unpriced item '{item}' in template"))?;
        if price <= remaining {
            remaining -= price;
            spent += price;
            if item == "Kevlar" {
                have_armor = true;
                bought_kevlar = true;
            }
            if item == "Helmet" {
                have_armor = true;
            }
            bought.push(item);
        }
    }
    Ok((bought, spent))
}

fn best_self_affordable(
    player: &PlayerEconomy,
    side: Side,
    budget: i32,
    config: &PlannerConfig,
) -> Result<Option<Vec<String>>, String> {
    let (existing, _) = effective_existing(player, side);
    for kind in [
        BuyPlanKind::FullBuy,
        BuyPlanKind::HalfBuy,
        BuyPlanKind::ForceBuy,
    ] {
        let Some(template) = config.loadouts.items_for(kind, side) else {
            continue;
        };
        let (missing, cost) = missing_for_template(&existing, template, &config.prices)?;
        if cost <= budget.max(0) {
            return Ok(Some(missing));
        }
    }
    Ok(None)
}

fn finalize_player_plan(
    index: usize,
    player: &PlayerEconomy,
    side: Side,
    config: &PlannerConfig,
    draft: &PlayerPlanDraft,
) -> PlayerBuyPlan {
    let key = player_key(player, index);
    let label = player_label(player, index);
    let cash_before = player.known_cash();
    let (_, mut assumptions) = effective_existing(player, side);
    let starting_equipment_value = existing_equipment_cost(player, side, &config.prices);
    let mut purchases: Vec<PlannedPurchase> = Vec::new();
    let mut personal_spend = 0;
    let mut donation_spend = 0;
    for item in &draft.personal_items {
        let price = config.prices.price(item).unwrap_or(0);
        personal_spend += price;
        purchases.push(PlannedPurchase {
            item: canonical_item(item),
            price,
            purpose: PurchasePurpose::Personal,
        });
    }
    for (item, recipient) in &draft.donation_items {
        let price = config.prices.price(item).unwrap_or(0);
        donation_spend += price;
        purchases.push(PlannedPurchase {
            item: canonical_item(item),
            price,
            purpose: PurchasePurpose::Donation {
                recipient: recipient.clone(),
            },
        });
    }
    let total_spend = personal_spend + donation_spend;
    let shortfall = match cash_before {
        Some(cash) => (total_spend - cash).max(0),
        None => 0,
    };
    let cash_after = match cash_before {
        Some(cash) if shortfall == 0 => Some(cash - total_spend),
        _ => None,
    };
    let (final_loadout, mut loadout_notes, loadout_confidence) = build_final_loadout(
        player,
        side,
        &draft.personal_items,
        draft.donated_primary.as_deref(),
        &config.prices,
    );
    assumptions.append(&mut loadout_notes);
    if cash_before.is_none() {
        assumptions.push(format!(
            "{label} cash unknown; no purchases or donations assigned"
        ));
    }
    if draft.donated_primary.is_none() && shortfall > 0 {
        assumptions.push(format!(
            "{label} needs ${} more to complete modeled purchases",
            shortfall
        ));
    }
    if !draft.donation_items.is_empty() {
        assumptions.push(format!(
            "{label} buys donation(s): {}",
            draft
                .donation_items
                .iter()
                .map(|(item, recipient)| format!("{item} -> {recipient}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let current_strength = loadout_strength(&final_loadout, side, &config.strength);
    PlayerBuyPlan {
        player_key: key,
        player_id: player.player_id.clone(),
        name: player.name.clone(),
        slot: player.slot,
        cash_before,
        cash_confidence: player.cash.confidence,
        purchases,
        personal_spend,
        donation_spend,
        total_spend,
        cash_after,
        shortfall,
        starting_equipment_value,
        final_loadout,
        current_strength,
        loadout_confidence,
        assumptions,
    }
}

fn income_lines_for_scenario(
    scenario: PlanScenario,
    side: Side,
    state: &TeamEconomyState,
    config: &PlannerConfig,
    player_index: usize,
    loadout: &PlannedFinalLoadout,
) -> (Vec<PlayerIncomeLine>, Option<i32>, Vec<String>) {
    let defaults = &config.scenarios;
    let weapon = loadout
        .primary
        .as_ref()
        .map(|item| item.item.as_str())
        .or_else(|| loadout.secondary.as_ref().map(|item| item.item.as_str()))
        .unwrap_or(match side {
            Side::T => "Glock-18",
            Side::CT => "USP-S",
        });
    let weapon_award = kill_award_for_item(weapon, false);
    let default_weapon = match side {
        Side::T => "Glock-18",
        Side::CT => "USP-S",
    };
    let kill_award =
        if weapon_award == 0 && canonical_item(weapon) != canonical_item(default_weapon) {
            kill_award_for_item(default_weapon, false)
        } else {
            weapon_award
        };
    let mut assumptions = Vec::new();
    let (won, reason, planted, defused, t_deaths, kills_per_player, is_planter, is_defuser) =
        match scenario {
            PlanScenario::ConservativeLoss => (
                false,
                if side == Side::T && defaults.conservative_loss_t_timeout_no_plant {
                    RoundEndReason::TimeRanOut
                } else {
                    RoundEndReason::Unknown
                },
                false,
                false,
                0,
                0,
                false,
                false,
            ),
            PlanScenario::ExpectedLoss => {
                let planted = side == Side::T && defaults.expected_loss_t_planted;
                (
                    false,
                    RoundEndReason::Unknown,
                    planted,
                    planted,
                    if side == Side::CT {
                        defaults.expected_t_deaths_on_loss_ct
                    } else {
                        0
                    },
                    defaults.expected_loss_kills_per_player,
                    side == Side::T
                        && planted
                        && defaults.planter_player_index == Some(player_index),
                    false,
                )
            }
            PlanScenario::Win => {
                let objective = defaults.expected_win_objective;
                let reason = if objective {
                    match side {
                        Side::T => RoundEndReason::BombExploded,
                        Side::CT => RoundEndReason::BombDefused,
                    }
                } else {
                    RoundEndReason::Unknown
                };
                let planted = objective;
                let defused = objective && side == Side::CT;
                (
                    true,
                    reason,
                    planted,
                    defused,
                    if side == Side::CT {
                        defaults.expected_t_deaths_on_win_ct
                    } else {
                        0
                    },
                    defaults.expected_win_kills_per_player,
                    side == Side::T
                        && planted
                        && defaults.planter_player_index == Some(player_index),
                    side == Side::CT
                        && defused
                        && defaults.defuser_player_index == Some(player_index),
                )
            }
        };
    let loss_bonus_known = state.loss_bonus_if_loss.is_known();
    let loss_bonus = if won {
        0
    } else {
        state.loss_bonus_if_loss.value.unwrap_or(0)
    };
    if !won && !loss_bonus_known {
        assumptions.push(
            "loss bonus unknown for current round; loss income line remains unknown".to_string(),
        );
    }
    let kill_awards = kills_per_player as i32 * kill_award;
    if kills_per_player > 0 {
        assumptions.push(format!(
            "expected scenario assumes {kills_per_player} kill(s) per player at ${kill_award} award using planned primary '{weapon}'"
        ));
    }
    let input = RoundIncomeInput {
        side,
        alive: true,
        won,
        reason,
        planted,
        defused,
        is_defuser,
        is_planter,
        t_deaths,
        loss_bonus,
        kill_awards,
    };
    let computed = crate::core::rules::compute_round_income_with(&input, &config.rules);
    let mut lines: Vec<PlayerIncomeLine> = Vec::with_capacity(computed.lines.len());
    let mut loss_bonus_line_unknown = false;
    for line in computed.lines {
        let (amount, assumptions_for_line) = match line.code.as_str() {
            "loss.bonus" => {
                if loss_bonus_known {
                    let confidence = match state.loss_bonus_if_loss.confidence {
                        InfoConfidence::Confirmed => Confidence::High,
                        InfoConfidence::Inferred => Confidence::Medium,
                        InfoConfidence::Unknown => Confidence::Unknown,
                    };
                    (
                        Tracked {
                            value: Some(line.amount),
                            source: state.loss_bonus_if_loss.source,
                            confidence,
                            assumptions: state.loss_bonus_if_loss.assumptions.clone(),
                        },
                        Vec::new(),
                    )
                } else {
                    loss_bonus_line_unknown = true;
                    (
                        Tracked {
                            value: None,
                            source: Source::Unknown,
                            confidence: Confidence::Unknown,
                            assumptions: vec!["loss bonus unknown".to_string()],
                        },
                        Vec::new(),
                    )
                }
            }
            "kill.awards" => (
                Tracked::inferred(line.amount, Confidence::Low),
                vec![
                    "deterministic expected kills x planned weapon award; not an observed fact"
                        .to_string(),
                ],
            ),
            "plant.bonus" | "win.defuser" => (
                Tracked::inferred(line.amount, Confidence::Low),
                vec!["assumes configured player identity for plant/defuse bonus".to_string()],
            ),
            _ => (Tracked::rules(line.amount), Vec::new()),
        };
        lines.push(PlayerIncomeLine {
            code: line.code,
            label: line.label,
            amount,
            assumptions: assumptions_for_line,
        });
    }
    let total = if loss_bonus_line_unknown {
        None
    } else {
        Some(
            lines
                .iter()
                .filter_map(|line| line.amount.value)
                .sum::<i32>(),
        )
    };
    (lines, total, assumptions)
}

fn scenario_retention_rate(scenario: PlanScenario, config: &PlannerConfig) -> f64 {
    match scenario {
        PlanScenario::ConservativeLoss => 0.0,
        PlanScenario::ExpectedLoss => config.scenarios.expected_loss_retention_rate,
        PlanScenario::Win => config.scenarios.win_retention_rate,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_scenario_projection(
    scenario: PlanScenario,
    side: Side,
    state: &TeamEconomyState,
    config: &PlannerConfig,
    player_plans: &[PlayerBuyPlan],
    next_round: Option<u32>,
    next_round_is_half_start: Option<bool>,
    full_target: i32,
    half_target: i32,
) -> ScenarioProjection {
    let start_money = next_round.and_then(|round| config.rules.start_money_for_round(round));
    let retention_rate = scenario_retention_rate(scenario, config);
    let mut players = Vec::with_capacity(player_plans.len());
    let mut scenario_assumptions = Vec::new();
    match scenario {
        PlanScenario::ConservativeLoss => scenario_assumptions.push(
            "conservative loss: no kills, no plant, no extra income; retention 0%".to_string(),
        ),
        PlanScenario::ExpectedLoss => scenario_assumptions.push(format!(
            "expected loss: {} kill(s)/player, expected T deaths={} (CT bonus), T planted={}, retention {:.0}%",
            config.scenarios.expected_loss_kills_per_player,
            config.scenarios.expected_t_deaths_on_loss_ct,
            config.scenarios.expected_loss_t_planted,
            config.scenarios.expected_loss_retention_rate * 100.0
        )),
        PlanScenario::Win => scenario_assumptions.push(format!(
            "win: objective={}, {} kill(s)/player, expected T deaths={} (CT bonus), retention {:.0}%",
            config.scenarios.expected_win_objective,
            config.scenarios.expected_win_kills_per_player,
            config.scenarios.expected_t_deaths_on_win_ct,
            config.scenarios.win_retention_rate * 100.0
        )),
    }
    if next_round_is_half_start == Some(true) {
        scenario_assumptions.push(
            "next round is a half/OT start: money and loadout reset; carried income/equipment does not apply"
                .to_string(),
        );
    }
    if scenario != PlanScenario::Win && !state.loss_bonus_if_loss.is_known() {
        scenario_assumptions.push(
            "loss bonus unknown for current round; loss next-round cash cannot be projected"
                .to_string(),
        );
    }
    for (index, plan) in player_plans.iter().enumerate() {
        let (income_lines, income_total, mut assumptions) =
            income_lines_for_scenario(scenario, side, state, config, index, &plan.final_loadout);
        let retained_equipment_value = if next_round_is_half_start == Some(true) {
            0
        } else {
            (plan.final_loadout.equipment_cost as f64 * retention_rate).round() as i32
        };
        let (next_round_cash, money_cap_applied) = if next_round_is_half_start == Some(true) {
            (start_money, false)
        } else {
            match (plan.cash_after, income_total) {
                (Some(cash), Some(income)) => {
                    let (capped, was_capped) = config.rules.apply_money_cap(cash, income);
                    (Some(capped), was_capped)
                }
                _ => (None, false),
            }
        };
        if money_cap_applied {
            assumptions.push(format!("money cap ${} applied", config.rules.money_cap));
        }
        let readiness = next_round_cash.map(|cash| cash.saturating_add(retained_equipment_value));
        let full_shortfall = readiness.map(|value| (full_target - value).max(0));
        let full_ready = readiness.map(|value| value >= full_target);
        let half_ready = readiness.map(|value| value >= half_target);
        players.push(PlayerScenarioProjection {
            player_key: plan.player_key.clone(),
            player_id: plan.player_id.clone(),
            name: plan.name.clone(),
            income_lines,
            income_total,
            cash_after: plan.cash_after,
            next_round_cash,
            money_cap_applied,
            retained_equipment_value,
            next_round_readiness: readiness,
            full_buy_target_cost: full_target,
            full_buy_shortfall: full_shortfall,
            full_buy_ready: full_ready,
            half_buy_ready: half_ready,
            assumptions,
        });
    }
    let total_next_cash = if players.iter().all(|p| p.next_round_cash.is_some()) {
        Some(players.iter().filter_map(|p| p.next_round_cash).sum())
    } else {
        None
    };
    let total_readiness = if players.iter().all(|p| p.next_round_readiness.is_some()) {
        Some(players.iter().filter_map(|p| p.next_round_readiness).sum())
    } else {
        None
    };
    let total_retained_equipment_value = players.iter().map(|p| p.retained_equipment_value).sum();
    let full_buy_ready_players = players
        .iter()
        .filter(|p| p.full_buy_ready == Some(true))
        .count() as u32;
    ScenarioProjection {
        scenario,
        outcome: match scenario {
            PlanScenario::Win => "win",
            PlanScenario::ConservativeLoss | PlanScenario::ExpectedLoss => "loss",
        }
        .to_string(),
        next_round,
        next_round_is_half_start,
        next_round_start_money: if next_round_is_half_start == Some(true) {
            start_money
        } else {
            None
        },
        players,
        total_next_cash,
        total_retained_equipment_value,
        total_readiness,
        full_buy_ready_players,
        assumptions: scenario_assumptions,
    }
}

fn scenario(evaluation: &BuyPlanEvaluation, scenario: PlanScenario) -> Option<&ScenarioProjection> {
    evaluation
        .projections
        .iter()
        .find(|projection| projection.scenario == scenario)
}

fn evaluate_draft(
    state: &TeamEconomyState,
    side: Side,
    config: &PlannerConfig,
    draft: &PlanDraft,
) -> Result<BuyPlanEvaluation, String> {
    let mut player_plans = Vec::with_capacity(state.players.len());
    let mut feasibility_reasons = draft.reasons.clone();
    let mut total_shortfall = 0;
    for (index, player) in state.players.iter().enumerate() {
        let player_draft = draft.players.get(index).cloned().unwrap_or_default();
        let plan = finalize_player_plan(index, player, side, config, &player_draft);
        if plan.shortfall > 0 {
            total_shortfall += plan.shortfall;
            feasibility_reasons.push(format!(
                "{} short ${} for modeled purchases",
                plan.name
                    .clone()
                    .or_else(|| Some(plan.player_key.clone()))
                    .unwrap_or_else(|| "player".to_string()),
                plan.shortfall
            ));
        }
        player_plans.push(plan);
    }
    let feasible = feasibility_reasons.is_empty() && total_shortfall == 0;
    let next_round = state.round.map(|round| round.saturating_add(1));
    let next_round_is_half_start = next_round.map(|round| config.rules.is_half_start(round));
    let full_template = config
        .loadouts
        .items_for(BuyPlanKind::FullBuy, side)
        .ok_or_else(|| "missing full-buy template".to_string())?;
    let half_template = config
        .loadouts
        .items_for(BuyPlanKind::HalfBuy, side)
        .ok_or_else(|| "missing half-buy template".to_string())?;
    let full_target = config.template_cost(full_template)?;
    let half_target = config.template_cost(half_template)?;
    let projections = [
        PlanScenario::ConservativeLoss,
        PlanScenario::ExpectedLoss,
        PlanScenario::Win,
    ]
    .into_iter()
    .map(|scenario| {
        build_scenario_projection(
            scenario,
            side,
            state,
            config,
            &player_plans,
            next_round,
            next_round_is_half_start,
            full_target,
            half_target,
        )
    })
    .collect::<Vec<_>>();
    let conservative = projections
        .iter()
        .find(|projection| projection.scenario == PlanScenario::ConservativeLoss);
    let future_readiness_total: f64 = conservative
        .map(|projection| {
            projection
                .players
                .iter()
                .filter_map(|player| {
                    player.next_round_readiness.map(|readiness| {
                        if full_target <= 0 {
                            0.0
                        } else {
                            (readiness as f64 / full_target as f64).clamp(0.0, 1.0)
                        }
                    })
                })
                .sum()
        })
        .unwrap_or(0.0);
    let current_strength_total: f64 = player_plans.iter().map(|p| p.current_strength).sum();
    let future_suppressed = next_round_is_half_start == Some(true);
    let future_weight = if future_suppressed {
        0.0
    } else {
        config.scoring.future_readiness
    };
    let current_weight = config.scoring.current_round_strength;
    let current_component = current_strength_total * current_weight;
    let future_component = future_readiness_total * future_weight;
    let mut scoring_notes = vec![
        "transparent deterministic baseline; weights are uncalibrated heuristic values, not win probabilities".to_string(),
    ];
    if future_suppressed {
        scoring_notes.push(
            "future-readiness weight suppressed to 0 because next round is a half/OT reset"
                .to_string(),
        );
    }
    let score = PlanScore {
        current_strength_total,
        future_readiness_total,
        current_component,
        future_component,
        total: current_component + future_component,
        current_weight,
        future_weight,
        future_suppressed_by_reset: future_suppressed,
        notes: scoring_notes,
    };
    let total_spend = player_plans.iter().map(|p| p.total_spend).sum();
    let starting_equipment_value = player_plans
        .iter()
        .map(|p| p.starting_equipment_value)
        .sum();
    let final_equipment_value = player_plans
        .iter()
        .map(|p| p.final_loadout.equipment_cost)
        .sum();
    let mut explanations = Vec::new();
    explanations.push(format!(
        "{}: team spend ${}, final equipment value ${}, current strength {:.2}, conservative-loss next-round readiness {:.2}, score {:.2}",
        draft.kind.title(),
        total_spend,
        final_equipment_value,
        current_strength_total,
        future_readiness_total,
        score.total
    ));
    for donation in &draft.donations {
        explanations.push(format!(
            "{} buys {} for {} (${}); donor pays full price and recipient retains their own cash",
            donation.from, donation.item, donation.to, donation.cost
        ));
    }
    if !feasible {
        explanations.push(format!(
            "Infeasible/incomplete: {}",
            feasibility_reasons.join("; ")
        ));
    }
    if let Some(conservative) = conservative {
        explanations.push(format!(
            "conservative loss: next cash {:?}, total readiness {:?}, full-buy-ready players {}",
            conservative.total_next_cash,
            conservative.total_readiness,
            conservative.full_buy_ready_players
        ));
    }
    let mut caveats = draft.caveats.clone();
    for plan in &player_plans {
        for assumption in &plan.assumptions {
            if assumption.contains("unknown")
                || assumption.contains("not assumed")
                || assumption.contains("ignored")
            {
                caveats.push(format!("{}: {}", plan.player_key, assumption));
            }
        }
    }
    caveats.sort();
    caveats.dedup();
    Ok(BuyPlanEvaluation {
        plan_id: draft.kind.as_str().to_string(),
        kind: draft.kind,
        title: draft.kind.title().to_string(),
        selected: false,
        feasibility: PlanFeasibility {
            status: if feasible {
                PlanFeasibilityStatus::Feasible
            } else {
                PlanFeasibilityStatus::Infeasible
            },
            shortfall: total_shortfall,
            reasons: feasibility_reasons,
        },
        players: player_plans,
        donations: draft.donations.clone(),
        total_spend,
        starting_equipment_value,
        final_equipment_value,
        current_strength: current_strength_total,
        projections,
        score,
        explanations,
        caveats,
        comparison: None,
    })
}

fn build_fixed_template_draft(
    state: &TeamEconomyState,
    side: Side,
    kind: BuyPlanKind,
    config: &PlannerConfig,
) -> Result<PlanDraft, String> {
    let mut draft = normalize_draft_players(state.players.len(), kind);
    let template = config
        .loadouts
        .items_for(kind, side)
        .ok_or_else(|| format!("missing template for {}", kind.as_str()))?;
    for (index, player) in state.players.iter().enumerate() {
        if player.known_cash().is_none() {
            draft.caveats.push(format!(
                "{} cash unknown; excluded from modeled purchases",
                player_label(player, index)
            ));
            continue;
        }
        add_template_purchases_unconditional(
            player,
            side,
            template,
            config,
            &mut draft.players[index],
        )?;
    }
    Ok(draft)
}

fn build_eco_draft(state: &TeamEconomyState) -> PlanDraft {
    normalize_draft_players(state.players.len(), BuyPlanKind::Eco)
}

fn build_hero_draft(
    state: &TeamEconomyState,
    side: Side,
    config: &PlannerConfig,
    model: &dyn PlayerPriorityModel,
) -> Result<PlanDraft, String> {
    let mut draft = normalize_draft_players(state.players.len(), BuyPlanKind::HeroRifle);
    let template = config
        .loadouts
        .items_for(BuyPlanKind::HeroRifle, side)
        .ok_or_else(|| "missing hero template".to_string())?;
    let mut candidates: Vec<(f64, usize)> = state
        .players
        .iter()
        .enumerate()
        .filter(|(_, player)| player.known_cash().is_some())
        .map(|(index, player)| (model.recipient_score(player, side, config), index))
        .collect();
    candidates.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    let Some((_, hero_index)) = candidates.first().copied() else {
        draft
            .reasons
            .push("hero rifle infeasible: no player with known cash".to_string());
        return Ok(draft);
    };
    add_template_purchases_unconditional(
        &state.players[hero_index],
        side,
        template,
        config,
        &mut draft.players[hero_index],
    )?;
    for (index, player) in state.players.iter().enumerate() {
        if index != hero_index && player.known_cash().is_none() {
            draft.caveats.push(format!(
                "{} cash unknown; hero plan leaves them on existing inventory",
                player_label(player, index)
            ));
        }
    }
    Ok(draft)
}

fn build_drop_draft(
    state: &TeamEconomyState,
    side: Side,
    config: &PlannerConfig,
    model: &dyn PlayerPriorityModel,
    kind: BuyPlanKind,
    desired_donations: usize,
) -> Result<PlanDraft, String> {
    let mut draft = normalize_draft_players(state.players.len(), kind);
    let donation_weapon = canonical_item(config.loadouts.donation_weapon(side));
    let donation_cost = config
        .prices
        .price(&donation_weapon)
        .ok_or_else(|| format!("unpriced donation weapon '{donation_weapon}'"))?;

    let mut recipient_candidates: Vec<(f64, usize)> = state
        .players
        .iter()
        .enumerate()
        .filter(|(_, player)| {
            if player.known_cash().is_none() {
                return false;
            }
            let (existing, _) = effective_existing(player, side);
            let rank = existing
                .primary
                .as_ref()
                .and_then(|item| primary_rank(&item.item))
                .unwrap_or(0);
            rank < 3
        })
        .map(|(index, player)| (model.recipient_score(player, side, config), index))
        .collect();
    recipient_candidates.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });
    let selected_recipients: Vec<usize> = recipient_candidates
        .iter()
        .take(desired_donations)
        .map(|(_, index)| *index)
        .collect();
    if selected_recipients.is_empty() {
        draft.reasons.push(format!(
            "{} infeasible: no known-cash player lacks a premium primary",
            kind.as_str()
        ));
        return Ok(draft);
    }

    let mut donation_spend = vec![0i32; state.players.len()];
    let mut assigned_recipients: Vec<usize> = Vec::new();
    for recipient_index in selected_recipients.iter().copied() {
        let recipient_label = player_label(&state.players[recipient_index], recipient_index);
        let mut best_donor: Option<(f64, usize)> = None;
        for (candidate_index, candidate) in state.players.iter().enumerate() {
            if selected_recipients.contains(&candidate_index) {
                continue;
            }
            let Some(cash) = candidate.known_cash() else {
                continue;
            };
            let remaining = cash - donation_spend[candidate_index] - donation_cost;
            if remaining < 0 {
                continue;
            }
            let (existing, _) = effective_existing(candidate, side);
            let force_template = config
                .loadouts
                .items_for(BuyPlanKind::ForceBuy, side)
                .ok_or_else(|| "missing force template".to_string())?;
            let (_, force_cost) = missing_for_template(&existing, force_template, &config.prices)?;
            let has_primary = existing.primary.is_some();
            if !has_primary && remaining < force_cost {
                continue;
            }
            let useful_cost = if has_primary { 0 } else { force_cost };
            let surplus = remaining - useful_cost;
            let score = model.donor_score(candidate, side, Some(surplus), config);
            let replace = match best_donor {
                None => true,
                Some((current, _)) => {
                    score > current || (score == current && candidate_index < best_donor.unwrap().1)
                }
            };
            if replace {
                best_donor = Some((score, candidate_index));
            }
        }
        let Some((_, donor_index)) = best_donor else {
            draft.reasons.push(format!(
                "{} donation to {recipient_label} infeasible: no donor can fund ${donation_cost} while retaining a usable loadout",
                kind.as_str()
            ));
            continue;
        };
        let donor_label = player_label(&state.players[donor_index], donor_index);
        donation_spend[donor_index] += donation_cost;
        draft.donations.push(WeaponDonation {
            from: donor_label.clone(),
            to: recipient_label.clone(),
            item: donation_weapon.clone(),
            cost: donation_cost,
            origin: WeaponOrigin::Donated,
        });
        draft.players[donor_index]
            .donation_items
            .push((donation_weapon.clone(), recipient_label.clone()));
        draft.players[recipient_index].donated_primary = Some(donation_weapon.clone());
        assigned_recipients.push(recipient_index);
    }

    let full_template = config
        .loadouts
        .items_for(BuyPlanKind::FullBuy, side)
        .ok_or_else(|| "missing full template".to_string())?;
    for (index, player) in state.players.iter().enumerate() {
        let Some(cash) = player.known_cash() else {
            draft.caveats.push(format!(
                "{} cash unknown; excluded from modeled drop/self-buy allocations",
                player_label(player, index)
            ));
            continue;
        };
        if assigned_recipients.contains(&index) {
            // Recipient receives donated primary and spends own cash greedily on
            // remaining full-loadout support pieces (armor/utility first).
            let (existing, _) = effective_existing(player, side);
            let mut recipient_existing = existing;
            recipient_existing.primary = Some(InventoryItem {
                item: donation_weapon.clone(),
                raw_name: None,
                origin: WeaponOrigin::Donated,
                confidence: InfoConfidence::Inferred,
                assumptions: vec!["modeled donation".to_string()],
            });
            let (support_items, _) =
                affordable_prefix(&recipient_existing, full_template, cash, config)?;
            draft.players[index].personal_items.extend(support_items);
        } else {
            let budget = cash - donation_spend[index];
            if let Some(items) = best_self_affordable(player, side, budget, config)? {
                draft.players[index].personal_items.extend(items);
            }
        }
    }
    Ok(draft)
}

fn plan_total_readiness(evaluation: &BuyPlanEvaluation, target: PlanScenario) -> Option<i32> {
    scenario(evaluation, target).and_then(|projection| projection.total_readiness)
}

fn find_player_plan<'a>(
    evaluation: &'a BuyPlanEvaluation,
    key_or_label: &str,
) -> Option<&'a PlayerBuyPlan> {
    evaluation.players.iter().find(|player| {
        player.player_key == key_or_label
            || player.player_id.as_deref() == Some(key_or_label)
            || player.name.as_deref() == Some(key_or_label)
    })
}

/// Run the deterministic team buy planner using the default role-neutral
/// priority model.
pub fn plan_team_buy(
    state: &TeamEconomyState,
    config: &PlannerConfig,
) -> Result<TeamBuyPlanResult, String> {
    plan_team_buy_with_model(state, config, &RoleNeutralPriorityModel)
}

/// Run the deterministic team buy planner with an explicit player priority
/// model (Stage 3 extension seam).
pub fn plan_team_buy_with_model(
    state: &TeamEconomyState,
    config: &PlannerConfig,
    model: &dyn PlayerPriorityModel,
) -> Result<TeamBuyPlanResult, String> {
    config.validate()?;
    let known_cash_players = state
        .players
        .iter()
        .filter(|player| player.known_cash().is_some())
        .count() as u32;
    let side = state.side;
    let ruleset_version = config.rules.ruleset_version.clone();
    let price_table_version = config.prices.version.clone();
    let next_round = state.round.map(|round| round.saturating_add(1));
    let next_round_is_half_start = next_round.map(|round| config.rules.is_half_start(round));
    let partial = state.unknown_slots > 0
        || known_cash_players < 5
        || state
            .players
            .iter()
            .any(|player| player.inventory_confidence != InfoConfidence::Confirmed);
    let coverage = PlanCoverage {
        team_size: 5,
        known_players: state.known_players,
        known_cash_players,
        unknown_slots: state.unknown_slots,
        partial,
        side_known: side.is_some(),
    };
    let mut caveats = state.caveats.clone();
    let mut assumptions = state.assumptions.clone();
    assumptions.push(format!("planner {}", BUY_PLANNER_VERSION));
    assumptions.push(format!("ruleset {}", ruleset_version));
    assumptions.push(format!(
        "scoring weights: current_strength={}, future_readiness={} (uncalibrated deterministic baseline)",
        config.scoring.current_round_strength, config.scoring.future_readiness
    ));
    assumptions.push(
        "role-neutral recipient/donor heuristic only; no player performance/role/ML weights (Stage 3 extension point PlayerPriorityModel)"
            .to_string(),
    );
    assumptions.push(format!(
        "scenario assumptions: expected_loss_kills_per_player={}, expected_win_kills_per_player={}, expected_t_deaths_on_loss_ct={}, expected_t_deaths_on_win_ct={}, expected_loss_t_planted={}, expected_win_objective={}, retention_loss={:.2}, retention_win={:.2}",
        config.scenarios.expected_loss_kills_per_player,
        config.scenarios.expected_win_kills_per_player,
        config.scenarios.expected_t_deaths_on_loss_ct,
        config.scenarios.expected_t_deaths_on_win_ct,
        config.scenarios.expected_loss_t_planted,
        config.scenarios.expected_win_objective,
        config.scenarios.expected_loss_retention_rate,
        config.scenarios.win_retention_rate
    ));
    if partial {
        caveats.push(format!(
            "partial team coverage: {} known player(s), {known_cash_players} with known cash, {} unknown roster slot(s); unknown players are not modeled as buyers/donors/recipients",
            state.known_players, state.unknown_slots
        ));
    }
    if state
        .players
        .iter()
        .any(|player| player.inventory_confidence == InfoConfidence::Unknown)
    {
        caveats.push(
            "some player inventory is unknown; unknown items are not assumed owned and may trigger extra modeled purchases"
                .to_string(),
        );
    }
    if next_round.is_none() {
        caveats.push(
            "current round unknown; next-round reset/readiness timing is incomplete".to_string(),
        );
    }
    if next_round_is_half_start == Some(true) {
        caveats.push(
            "next round is a half/OT start: retained equipment and cash do not carry; scoring uses current-round strength"
                .to_string(),
        );
    }
    let rule_notes = economy_rule_notes(&config.rules);

    let mut result = TeamBuyPlanResult {
        version: BUY_PLANNER_VERSION.to_string(),
        ruleset_version,
        price_table_version,
        side,
        round: state.round,
        next_round,
        next_round_is_half_start,
        recommended_plan_id: None,
        recommended_plan_kind: None,
        recommendation_confidence: InfoConfidence::Unknown,
        plans: Vec::new(),
        second_drop_marginal: None,
        explanations: Vec::new(),
        caveats,
        assumptions,
        rule_notes,
        coverage,
    };

    let Some(side) = side else {
        result.explanations.push(
            "No recommendation: team side is unknown; loadout templates are side-specific."
                .to_string(),
        );
        return Ok(result);
    };
    if state.players.is_empty() {
        result
            .explanations
            .push("No recommendation: no player economy observations are available.".to_string());
        return Ok(result);
    }
    if known_cash_players == 0 {
        result.explanations.push(
            "No recommendation: no player has known cash; buy plans cannot be budgeted."
                .to_string(),
        );
        return Ok(result);
    }

    let mut drafts = vec![
        build_eco_draft(state),
        build_fixed_template_draft(state, side, BuyPlanKind::FullBuy, config)?,
        build_fixed_template_draft(state, side, BuyPlanKind::HalfBuy, config)?,
        build_fixed_template_draft(state, side, BuyPlanKind::ForceBuy, config)?,
        build_hero_draft(state, side, config, model)?,
        build_drop_draft(state, side, config, model, BuyPlanKind::OneDrop, 1)?,
        build_drop_draft(state, side, config, model, BuyPlanKind::TwoDrop, 2)?,
    ];
    for draft in &mut drafts {
        if !state
            .players
            .iter()
            .any(|player| player.inventory_confidence == InfoConfidence::Confirmed)
        {
            draft.caveats.push(
                "no player has fully confirmed inventory; modeled loadouts are inferred"
                    .to_string(),
            );
        }
    }
    let mut evaluations = drafts
        .iter()
        .map(|draft| evaluate_draft(state, side, config, draft))
        .collect::<Result<Vec<_>, String>>()?;

    if let Some(best_index) = evaluations
        .iter()
        .enumerate()
        .filter(|(_, eval)| eval.feasibility.status == PlanFeasibilityStatus::Feasible)
        .max_by(|(_, a), (_, b)| {
            a.score
                .total
                .partial_cmp(&b.score.total)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.total_spend.cmp(&a.total_spend))
                .then_with(|| b.kind.cmp(&a.kind))
        })
        .map(|(index, _)| index)
    {
        evaluations[best_index].selected = true;
        let selected = evaluations[best_index].clone();
        result.recommended_plan_id = Some(selected.plan_id.clone());
        result.recommended_plan_kind = Some(selected.kind);
        result.recommendation_confidence = if known_cash_players == 5
            && state.unknown_slots == 0
            && state
                .players
                .iter()
                .all(|player| player.inventory_confidence == InfoConfidence::Confirmed)
        {
            InfoConfidence::Confirmed
        } else {
            InfoConfidence::Inferred
        };
        let selected_conservative = plan_total_readiness(&selected, PlanScenario::ConservativeLoss);
        let selected_expected = plan_total_readiness(&selected, PlanScenario::ExpectedLoss);
        result.explanations.push(format!(
            "Recommended {} (score {:.2}, spend ${}): highest feasible deterministic score among {} candidate plans.",
            selected.title, selected.score.total, selected.total_spend, evaluations.len()
        ));
        for evaluation in &mut evaluations {
            if evaluation.selected {
                result.explanations.extend(evaluation.explanations.clone());
                continue;
            }
            let score_delta = evaluation.score.total - selected.score.total;
            let current_delta = evaluation.current_strength - selected.current_strength;
            let future_delta =
                evaluation.score.future_readiness_total - selected.score.future_readiness_total;
            let conservative_delta = match (
                plan_total_readiness(evaluation, PlanScenario::ConservativeLoss),
                selected_conservative,
            ) {
                (Some(this), Some(selected_value)) => Some(this - selected_value),
                _ => None,
            };
            let expected_delta = match (
                plan_total_readiness(evaluation, PlanScenario::ExpectedLoss),
                selected_expected,
            ) {
                (Some(this), Some(selected_value)) => Some(this - selected_value),
                _ => None,
            };
            let explanation = if evaluation.feasibility.status == PlanFeasibilityStatus::Infeasible
            {
                format!(
                    "Rejected {}: infeasible/incomplete ({}); modeled score delta {:+.2} vs selected.",
                    evaluation.title,
                    evaluation.feasibility.reasons.join("; "),
                    score_delta
                )
            } else {
                format!(
                    "Rejected {}: score {:+.2} vs selected (current strength {:+.2}, future readiness {:+.2}, conservative-loss readiness delta {:?}).",
                    evaluation.title, score_delta, current_delta, future_delta, conservative_delta
                )
            };
            evaluation.comparison = Some(PlanComparison {
                selected_plan_id: selected.plan_id.clone(),
                score_delta,
                current_strength_delta: current_delta,
                future_readiness_delta: future_delta,
                conservative_loss_readiness_delta: conservative_delta,
                expected_loss_readiness_delta: expected_delta,
                explanation: explanation.clone(),
            });
            evaluation.explanations.push(explanation.clone());
            result.explanations.push(explanation);
        }
    } else {
        result.explanations.push(
            "No feasible candidate plan under current known cash/inventory; see per-plan reasons."
                .to_string(),
        );
    }

    // Second-drop marginal value (two-drop minus one-drop), including donor
    // next-round impact and recipient strength gain.
    let one_drop = evaluations
        .iter()
        .find(|e| e.kind == BuyPlanKind::OneDrop)
        .cloned();
    let two_drop = evaluations
        .iter()
        .find(|e| e.kind == BuyPlanKind::TwoDrop)
        .cloned();
    if let (Some(one), Some(two)) = (one_drop.as_ref(), two_drop.as_ref()) {
        let second_donation = two
            .donations
            .iter()
            .find(|donation| {
                !one.donations.iter().any(|existing| {
                    existing.from == donation.from
                        && existing.to == donation.to
                        && existing.item == donation.item
                })
            })
            .cloned()
            .or_else(|| two.donations.last().cloned());
        let second_drop_feasible = two.feasibility.status == PlanFeasibilityStatus::Feasible
            && second_donation.is_some()
            && two.donations.len() > one.donations.len();
        let one_conservative = plan_total_readiness(one, PlanScenario::ConservativeLoss);
        let two_conservative = plan_total_readiness(two, PlanScenario::ConservativeLoss);
        let one_expected = plan_total_readiness(one, PlanScenario::ExpectedLoss);
        let two_expected = plan_total_readiness(two, PlanScenario::ExpectedLoss);
        let donor_next_cash_delta = second_donation.as_ref().and_then(|donation| {
            let one_player = find_player_plan(one, &donation.from)?;
            let two_player = find_player_plan(two, &donation.from)?;
            let one_projection = scenario(one, PlanScenario::ConservativeLoss)?
                .players
                .iter()
                .find(|p| p.player_key == one_player.player_key)?;
            let two_projection = scenario(two, PlanScenario::ConservativeLoss)?
                .players
                .iter()
                .find(|p| p.player_key == two_player.player_key)?;
            match (
                one_projection.next_round_cash,
                two_projection.next_round_cash,
            ) {
                (Some(a), Some(b)) => Some(b - a),
                _ => None,
            }
        });
        let recipient_strength_delta = second_donation.as_ref().and_then(|donation| {
            let two_player = find_player_plan(two, &donation.to)?;
            let one_strength = one
                .players
                .iter()
                .find(|p| p.player_key == two_player.player_key)
                .map(|p| p.current_strength)
                .unwrap_or(0.0);
            Some(two_player.current_strength - one_strength)
        });
        let explanation = if second_drop_feasible {
            format!(
                "Second drop {} -> {} (${}): score delta {:+.2}, current strength delta {:+.2}, conservative-loss readiness delta {:?}, expected-loss readiness delta {:?}, donor next-round cash delta {:?}, recipient strength delta {:+.2}.",
                second_donation.as_ref().map(|d| d.from.as_str()).unwrap_or("?"),
                second_donation.as_ref().map(|d| d.to.as_str()).unwrap_or("?"),
                second_donation.as_ref().map(|d| d.cost).unwrap_or(0),
                two.score.total - one.score.total,
                two.current_strength - one.current_strength,
                two_conservative.zip(one_conservative).map(|(a, b)| a - b),
                two_expected.zip(one_expected).map(|(a, b)| a - b),
                donor_next_cash_delta,
                recipient_strength_delta.unwrap_or(0.0)
            )
        } else {
            format!(
                "Second drop not feasible: {}",
                two.feasibility.reasons.join("; ")
            )
        };
        result.explanations.push(explanation.clone());
        result.second_drop_marginal = Some(SecondDropMarginalValue {
            one_drop_plan_id: Some(one.plan_id.clone()),
            two_drop_plan_id: Some(two.plan_id.clone()),
            second_drop_feasible,
            second_donation,
            score_delta: Some(two.score.total - one.score.total),
            current_strength_delta: Some(two.current_strength - one.current_strength),
            conservative_loss_readiness_delta: two_conservative
                .zip(one_conservative)
                .map(|(a, b)| a - b),
            expected_loss_readiness_delta: two_expected.zip(one_expected).map(|(a, b)| a - b),
            donor_next_cash_delta,
            recipient_strength_delta,
            explanation,
        });
    }

    result.plans = evaluations;
    Ok(result)
}

/// Convenience helper used by engine adapters/tests to build an empty
/// effective inventory for a template cost check.
pub fn empty_template_cost(
    config: &PlannerConfig,
    side: Side,
    kind: BuyPlanKind,
) -> Result<i32, String> {
    let template = config
        .loadouts
        .items_for(kind, side)
        .ok_or_else(|| format!("missing template for {}", kind.as_str()))?;
    let (_, cost) = missing_for_template(&blank_existing(), template, &config.prices)?;
    Ok(cost)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::provenance::Source;
    use crate::core::rules::LossBonusTracker;
    use crate::core::team_economy::{
        ConfidentValue, PlayerEconomy, PlayerEconomyObservation, TeamEconomyObservation,
    };

    fn obs(
        id: &str,
        cash: Option<i32>,
        weapons: Option<Vec<&str>>,
        side: Side,
    ) -> PlayerEconomyObservation {
        PlayerEconomyObservation {
            player_id: Some(id.to_string()),
            name: Some(id.to_string()),
            side: Some(side),
            slot: None,
            source: Source::Gsi,
            confidence: None,
            cash,
            weapons: weapons.map(|list| list.into_iter().map(str::to_string).collect()),
            primary_origin: None,
            armor: Some(0),
            helmet: Some(false),
            defuse_kit: Some(false),
            equipment_value: None,
            alive: Some(true),
            assumptions: Vec::new(),
        }
    }

    fn state_with(players: Vec<PlayerEconomy>, side: Side, round: u32) -> TeamEconomyState {
        let rules = RuleTable::default();
        let mut tracker = LossBonusTracker::new();
        for r in 1..round {
            tracker.record_round(r, if r % 2 == 0 { side } else { side.opposite() });
        }
        let loss_bonus = tracker.preview_loss_paid_with(&rules, side, round);
        TeamEconomyState {
            model_version: crate::core::team_economy::TEAM_ECONOMY_MODEL_VERSION.to_string(),
            ruleset_version: rules.ruleset_version.clone(),
            round: Some(round),
            side: Some(side),
            is_half_start: rules.is_half_start(round),
            is_overtime: round >= 25,
            known_players: players.len() as u32,
            unknown_slots: 5u32.saturating_sub(players.len() as u32),
            players,
            loss_bonus_if_loss: ConfidentValue::inferred(loss_bonus, InfoConfidence::Inferred),
            team_loss_streak: None,
            loss_tracker: Some(tracker),
            assumptions: Vec::new(),
            caveats: Vec::new(),
        }
    }

    #[test]
    fn full_buy_selected_for_affordable_team_and_projects_scenarios() {
        let obs_team = TeamEconomyObservation {
            round: Some(4),
            side: Some(Side::T),
            players: (1..=5)
                .map(|i| {
                    obs(
                        &format!("p{i}"),
                        Some(5000),
                        Some(vec!["weapon_glock"]),
                        Side::T,
                    )
                })
                .collect(),
            loss_bonus_if_loss: Some(2400),
            loss_bonus_source: Some(Source::Gsi),
            team_loss_streak: None,
            assumptions: Vec::new(),
        };
        let state = TeamEconomyState::from_observations(
            &obs_team,
            &RuleTable::default(),
            &PriceTable::default(),
            None,
        );
        let config = PlannerConfig::default();
        let result = plan_team_buy(&state, &config).unwrap();
        assert_eq!(result.recommended_plan_kind, Some(BuyPlanKind::FullBuy));
        let full = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::FullBuy)
            .unwrap();
        assert_eq!(full.feasibility.status, PlanFeasibilityStatus::Feasible);
        assert_eq!(full.total_spend, 5 * 4800);
        assert_eq!(full.projections.len(), 3);
        let conservative = scenario(full, PlanScenario::ConservativeLoss).unwrap();
        // Cash after = 5000-4800=200, T loss 2400 => 2600 each; no retention.
        assert_eq!(conservative.players[0].next_round_cash, Some(2600));
        assert_eq!(conservative.total_retained_equipment_value, 0);
        let expected = scenario(full, PlanScenario::ExpectedLoss).unwrap();
        // Expected T loss: loss bonus 2400 + planted defused 600 + kill 300 = 3300;
        // cash 200+3300=3500; retained = round(4800*0.25)=1200.
        assert_eq!(expected.players[0].income_total, Some(3300));
        assert_eq!(expected.players[0].next_round_cash, Some(3500));
        assert_eq!(expected.players[0].retained_equipment_value, 1200);
        let win = scenario(full, PlanScenario::Win).unwrap();
        // Win elimination 3250 + kill 300 = 3550 -> 3750; retained 2640.
        assert_eq!(win.players[0].income_total, Some(3550));
        assert_eq!(win.players[0].next_round_cash, Some(3750));
        assert_eq!(win.players[0].retained_equipment_value, 2640);
    }

    #[test]
    fn eco_selected_when_force_unaffordable_and_infeasible_plans_explained() {
        let state = state_with(
            (1..=5)
                .map(|i| PlayerEconomy {
                    player_id: Some(format!("p{i}")),
                    name: Some(format!("p{i}")),
                    side: Some(Side::T),
                    slot: Some(i as u32),
                    cash: ConfidentValue::confirmed(300, Source::Gsi),
                    primary: None,
                    secondary: None,
                    armor: ConfidentValue::confirmed(0, Source::Gsi),
                    helmet: ConfidentValue::confirmed(false, Source::Gsi),
                    defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                    grenades: Vec::new(),
                    weapons_confidence: InfoConfidence::Confirmed,
                    grenades_confidence: InfoConfidence::Confirmed,
                    equipment_value: ConfidentValue::unknown(),
                    alive: ConfidentValue::confirmed(true, Source::Gsi),
                    inventory_confidence: InfoConfidence::Confirmed,
                    assumptions: Vec::new(),
                })
                .collect(),
            Side::T,
            3,
        );
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        assert_eq!(result.recommended_plan_kind, Some(BuyPlanKind::Eco));
        let force = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::ForceBuy)
            .unwrap();
        assert_eq!(force.feasibility.status, PlanFeasibilityStatus::Infeasible);
        assert!(force.feasibility.shortfall > 0);
        assert!(force.comparison.is_some());
    }

    #[test]
    fn hero_rifle_selected_when_one_player_can_afford_and_others_cannot_force() {
        let mut players: Vec<PlayerEconomy> = Vec::new();
        for i in 1..=5 {
            let cash = if i == 1 { 3700 } else { 0 };
            players.push(PlayerEconomy {
                player_id: Some(format!("p{i}")),
                name: Some(format!("p{i}")),
                side: Some(Side::T),
                slot: Some(i as u32),
                cash: ConfidentValue::confirmed(cash, Source::Gsi),
                primary: None,
                secondary: None,
                armor: ConfidentValue::confirmed(0, Source::Gsi),
                helmet: ConfidentValue::confirmed(false, Source::Gsi),
                defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                grenades: Vec::new(),
                weapons_confidence: InfoConfidence::Confirmed,
                grenades_confidence: InfoConfidence::Confirmed,
                equipment_value: ConfidentValue::unknown(),
                alive: ConfidentValue::confirmed(true, Source::Gsi),
                inventory_confidence: InfoConfidence::Confirmed,
                assumptions: Vec::new(),
            });
        }
        let state = state_with(players, Side::T, 4);
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        assert_eq!(result.recommended_plan_kind, Some(BuyPlanKind::HeroRifle));
        let hero = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::HeroRifle)
            .unwrap();
        assert_eq!(hero.feasibility.status, PlanFeasibilityStatus::Feasible);
        assert_eq!(hero.total_spend, 3700);
        assert_eq!(
            hero.players[0]
                .final_loadout
                .primary
                .as_ref()
                .map(|p| p.item.as_str()),
            Some("AK-47")
        );
        assert_eq!(
            hero.players[0]
                .final_loadout
                .primary
                .as_ref()
                .map(|p| p.origin),
            Some(WeaponOrigin::Bought)
        );
    }

    #[test]
    fn one_and_two_drop_plans_model_donations_and_marginal_value() {
        // T team: p1 rich no gear; p2/p3 poor no primary; p4/p5 have saved AK.
        let obs_team = TeamEconomyObservation {
            round: Some(5),
            side: Some(Side::T),
            players: vec![
                obs("p1", Some(9000), Some(vec!["weapon_glock"]), Side::T),
                obs("p2", Some(1400), Some(vec!["weapon_glock"]), Side::T),
                obs("p3", Some(1600), Some(vec!["weapon_glock"]), Side::T),
                obs("p4", Some(3000), Some(vec!["weapon_ak47"]), Side::T),
                obs("p5", Some(3000), Some(vec!["weapon_ak47"]), Side::T),
            ],
            loss_bonus_if_loss: Some(1900),
            loss_bonus_source: Some(Source::Gsi),
            team_loss_streak: None,
            assumptions: Vec::new(),
        };
        let state = TeamEconomyState::from_observations(
            &obs_team,
            &RuleTable::default(),
            &PriceTable::default(),
            None,
        );
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        let one = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::OneDrop)
            .unwrap();
        assert_eq!(one.feasibility.status, PlanFeasibilityStatus::Feasible);
        assert_eq!(one.donations.len(), 1);
        assert_eq!(one.donations[0].item, "AK-47");
        assert_eq!(one.donations[0].to, "p2");
        let recipient_plan = one.players.iter().find(|p| p.player_key == "p2").unwrap();
        assert_eq!(
            recipient_plan
                .final_loadout
                .primary
                .as_ref()
                .map(|p| p.origin),
            Some(WeaponOrigin::Donated)
        );
        assert!(recipient_plan.total_spend <= 1400);
        assert!(recipient_plan.total_spend > 0);
        let two = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::TwoDrop)
            .unwrap();
        assert_eq!(two.feasibility.status, PlanFeasibilityStatus::Feasible);
        assert_eq!(two.donations.len(), 2);
        let marginal = result.second_drop_marginal.as_ref().unwrap();
        assert!(marginal.second_drop_feasible);
        assert_eq!(
            marginal.second_donation.as_ref().map(|d| d.to.as_str()),
            Some("p3")
        );
        assert!(marginal.score_delta.is_some());
        assert!(marginal.conservative_loss_readiness_delta.is_some());
        assert!(marginal.explanation.contains("Second drop"));
    }

    #[test]
    fn incomplete_info_is_partial_and_caveated() {
        let obs_team = TeamEconomyObservation {
            round: Some(6),
            side: Some(Side::CT),
            players: vec![obs(
                "local",
                Some(4000),
                Some(vec!["weapon_m4a1_silencer", "weapon_smokegrenade"]),
                Side::CT,
            )],
            loss_bonus_if_loss: None,
            loss_bonus_source: None,
            team_loss_streak: None,
            assumptions: Vec::new(),
        };
        let state = TeamEconomyState::from_observations(
            &obs_team,
            &RuleTable::default(),
            &PriceTable::default(),
            None,
        );
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        assert!(result.coverage.partial);
        assert_eq!(result.coverage.known_cash_players, 1);
        assert_ne!(result.recommendation_confidence, InfoConfidence::Confirmed);
        assert!(result
            .caveats
            .iter()
            .any(|c| c.contains("partial team coverage")));
        // Missing loss bonus remains unknown in loss projections rather than fabricated.
        let full = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::FullBuy)
            .unwrap();
        let conservative = scenario(full, PlanScenario::ConservativeLoss).unwrap();
        assert!(conservative
            .players
            .iter()
            .all(|p| p.next_round_cash.is_none()));
        assert!(conservative
            .assumptions
            .iter()
            .any(|a| a.contains("loss bonus unknown")));
    }

    #[test]
    fn missing_side_returns_no_recommendation() {
        let mut state = state_with(
            vec![PlayerEconomy {
                player_id: Some("p1".to_string()),
                name: Some("p1".to_string()),
                side: None,
                slot: Some(0),
                cash: ConfidentValue::confirmed(4000, Source::Gsi),
                primary: None,
                secondary: None,
                armor: ConfidentValue::confirmed(0, Source::Gsi),
                helmet: ConfidentValue::confirmed(false, Source::Gsi),
                defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                grenades: Vec::new(),
                weapons_confidence: InfoConfidence::Confirmed,
                grenades_confidence: InfoConfidence::Confirmed,
                equipment_value: ConfidentValue::unknown(),
                alive: ConfidentValue::confirmed(true, Source::Gsi),
                inventory_confidence: InfoConfidence::Confirmed,
                assumptions: Vec::new(),
            }],
            Side::T,
            3,
        );
        state.side = None;
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        assert!(result.recommended_plan_id.is_none());
        assert_eq!(result.recommendation_confidence, InfoConfidence::Unknown);
        assert!(result.plans.is_empty());
    }

    #[test]
    fn half_start_next_round_suppresses_future_score_and_resets_projection() {
        let state = state_with(
            (1..=5)
                .map(|i| PlayerEconomy {
                    player_id: Some(format!("p{i}")),
                    name: Some(format!("p{i}")),
                    side: Some(Side::T),
                    slot: Some(i as u32),
                    cash: ConfidentValue::confirmed(5000, Source::Gsi),
                    primary: None,
                    secondary: None,
                    armor: ConfidentValue::confirmed(0, Source::Gsi),
                    helmet: ConfidentValue::confirmed(false, Source::Gsi),
                    defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                    grenades: Vec::new(),
                    weapons_confidence: InfoConfidence::Confirmed,
                    grenades_confidence: InfoConfidence::Confirmed,
                    equipment_value: ConfidentValue::unknown(),
                    alive: ConfidentValue::confirmed(true, Source::Gsi),
                    inventory_confidence: InfoConfidence::Confirmed,
                    assumptions: Vec::new(),
                })
                .collect(),
            Side::T,
            12,
        );
        let result = plan_team_buy(&state, &PlannerConfig::default()).unwrap();
        assert_eq!(result.next_round_is_half_start, Some(true));
        let eco = result
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::Eco)
            .unwrap();
        assert!(eco.score.future_suppressed_by_reset);
        assert_eq!(eco.score.future_weight, 0.0);
        let conservative = scenario(eco, PlanScenario::ConservativeLoss).unwrap();
        assert_eq!(conservative.players[0].next_round_cash, Some(800));
        assert_eq!(conservative.players[0].retained_equipment_value, 0);
    }

    #[test]
    fn planner_is_deterministic_and_unknown_inventory_not_assumed() {
        let obs_team = TeamEconomyObservation {
            round: Some(5),
            side: Some(Side::CT),
            players: vec![
                obs("p1", Some(6000), None, Side::CT),
                obs(
                    "p2",
                    Some(6000),
                    Some(vec!["weapon_m4a1_silencer", "weapon_kevlar"]),
                    Side::CT,
                ),
            ],
            loss_bonus_if_loss: Some(1900),
            loss_bonus_source: Some(Source::Gsi),
            team_loss_streak: None,
            assumptions: Vec::new(),
        };
        let state = TeamEconomyState::from_observations(
            &obs_team,
            &RuleTable::default(),
            &PriceTable::default(),
            None,
        );
        let config = PlannerConfig::default();
        let first = plan_team_buy(&state, &config).unwrap();
        let second = plan_team_buy(&state, &config).unwrap();
        assert_eq!(first, second);
        // p1 weapons unknown => full-buy plan attempts to buy a primary.
        let full = first
            .plans
            .iter()
            .find(|p| p.kind == BuyPlanKind::FullBuy)
            .unwrap();
        let p1 = full.players.iter().find(|p| p.player_key == "p1").unwrap();
        assert!(p1
            .purchases
            .iter()
            .any(|p| p.item == "M4A1-S" && matches!(p.purpose, PurchasePurpose::Personal)));
        assert!(p1.assumptions.iter().any(|a| a.contains("unknown")));
    }

    #[test]
    fn expected_loss_rules_include_t_defused_ct_bonus_and_timeout_exception() {
        let state = state_with(
            (1..=5)
                .map(|i| PlayerEconomy {
                    player_id: Some(format!("p{i}")),
                    name: Some(format!("p{i}")),
                    side: Some(Side::T),
                    slot: Some(i as u32),
                    cash: ConfidentValue::confirmed(3000, Source::Gsi),
                    primary: None,
                    secondary: None,
                    armor: ConfidentValue::confirmed(0, Source::Gsi),
                    helmet: ConfidentValue::confirmed(false, Source::Gsi),
                    defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                    grenades: Vec::new(),
                    weapons_confidence: InfoConfidence::Confirmed,
                    grenades_confidence: InfoConfidence::Confirmed,
                    equipment_value: ConfidentValue::unknown(),
                    alive: ConfidentValue::confirmed(true, Source::Gsi),
                    inventory_confidence: InfoConfidence::Confirmed,
                    assumptions: Vec::new(),
                })
                .collect(),
            Side::T,
            5,
        );
        let eco = build_eco_draft(&state);
        let eval = evaluate_draft(&state, Side::T, &PlannerConfig::default(), &eco).unwrap();
        let expected = scenario(&eval, PlanScenario::ExpectedLoss).unwrap();
        let one = &expected.players[0];
        // loss bonus 1400 (tracker state after alternating wins/losses) + T planted defused 600 + one kill $300 = 2300.
        let codes: Vec<&str> = one.income_lines.iter().map(|l| l.code.as_str()).collect();
        assert!(codes.contains(&"loss.t_defused"));
        assert!(codes.contains(&"kill.awards"));
        assert_eq!(one.income_total, Some(2300));

        let mut timeout_config = PlannerConfig::default();
        timeout_config
            .scenarios
            .conservative_loss_t_timeout_no_plant = true;
        let timeout_eval = evaluate_draft(&state, Side::T, &timeout_config, &eco).unwrap();
        let conservative = scenario(&timeout_eval, PlanScenario::ConservativeLoss).unwrap();
        assert_eq!(conservative.players[0].income_total, Some(0));
        assert!(conservative.players[0]
            .income_lines
            .iter()
            .any(|l| l.code == "loss.timeout_zero"));
    }

    #[test]
    fn ct_expected_loss_and_win_include_shared_t_death_bonus() {
        let state = state_with(
            (1..=5)
                .map(|i| PlayerEconomy {
                    player_id: Some(format!("p{i}")),
                    name: Some(format!("p{i}")),
                    side: Some(Side::CT),
                    slot: Some(i as u32),
                    cash: ConfidentValue::confirmed(3000, Source::Gsi),
                    primary: None,
                    secondary: None,
                    armor: ConfidentValue::confirmed(0, Source::Gsi),
                    helmet: ConfidentValue::confirmed(false, Source::Gsi),
                    defuse_kit: ConfidentValue::confirmed(false, Source::Gsi),
                    grenades: Vec::new(),
                    weapons_confidence: InfoConfidence::Confirmed,
                    grenades_confidence: InfoConfidence::Confirmed,
                    equipment_value: ConfidentValue::unknown(),
                    alive: ConfidentValue::confirmed(true, Source::Gsi),
                    inventory_confidence: InfoConfidence::Confirmed,
                    assumptions: Vec::new(),
                })
                .collect(),
            Side::CT,
            5,
        );
        let eco = build_eco_draft(&state);
        let eval = evaluate_draft(&state, Side::CT, &PlannerConfig::default(), &eco).unwrap();
        let expected = scenario(&eval, PlanScenario::ExpectedLoss).unwrap();
        // loss bonus 1400 (tracker state) + 3 T deaths * 50 = 150 + kill 300 = 1850.
        assert_eq!(expected.players[0].income_total, Some(1850));
        let win = scenario(&eval, PlanScenario::Win).unwrap();
        // elimination 3250 + 4 * 50 = 200 + kill 300 = 3750.
        assert_eq!(win.players[0].income_total, Some(3750));
    }

    #[test]
    fn config_validation_rejects_bad_templates_and_rates() {
        let mut config = PlannerConfig::default();
        config.scenarios.win_retention_rate = 1.5;
        assert!(config.validate().is_err());
        let mut config = PlannerConfig::default();
        config.loadouts.t_full.push("Not A Real Item".to_string());
        assert!(config.validate().is_err());
        assert!(
            empty_template_cost(&PlannerConfig::default(), Side::T, BuyPlanKind::FullBuy).unwrap()
                > 0
        );
    }
}
