//! Team economy reconstruction model.
//!
//! This module reconstructs per-player cash, inventory, weapon origin and
//! confidence from partial live observations (local GSI, observer
//! `allplayers`, manual overrides, and future scoreboard OCR rows). It keeps
//! missing/uncertain facts explicit with [`InfoConfidence`] states
//! (`confirmed` / `inferred` / `unknown`) instead of promoting guesses to
//! confirmed state, and applies explicit round-end / half / overtime / loss
//! bonus transitions using the versioned [`RuleTable`].
//!
//! Pure core: no IO, network, capture or model access.

use crate::core::loadout::{weapon_class, WeaponClass};
use crate::core::provenance::{Confidence, Source};
use crate::core::rules::{
    canonical_item_name, compute_round_income_with, LossBonusTracker, PriceTable, RoundEndReason,
    RoundIncomeInput, RuleTable, Side,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Version identifier of the team-economy reconstruction model.
pub const TEAM_ECONOMY_MODEL_VERSION: &str = "team-economy-reconstruction-2025.12.1";

/// Three-state confidence for reconstructed economy facts.
///
/// - `Confirmed`: directly observed (GSI/manual/high-confidence OCR) or an
///   authoritative rule value such as a half-start reset.
/// - `Inferred`: derived from previous state plus known events (for example a
///   surviving player's carried weapon).
/// - `Unknown`: insufficient evidence; callers must not treat the value as
///   present.
#[derive(
    Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "lowercase")]
pub enum InfoConfidence {
    /// Directly observed or authoritative.
    Confirmed,
    /// Derived from prior state and known events.
    Inferred,
    /// Insufficient evidence.
    #[default]
    Unknown,
}

impl InfoConfidence {
    /// Lowercase stable string used in explanations/protocol.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }

    /// Whether the value may be used for decisions.
    pub fn is_known(self) -> bool {
        self != Self::Unknown
    }

    /// Derive a reconstruction confidence from provenance and legacy
    /// [`Confidence`]. Direct GSI/manual/high-confidence vision is confirmed;
    /// rules/inferred or low-confidence observations are inferred; unknown
    /// source/confidence stays unknown.
    pub fn from_source(source: Source, confidence: Confidence) -> Self {
        match (source, confidence) {
            (Source::Unknown, _) | (_, Confidence::Unknown) => Self::Unknown,
            (
                Source::Gsi | Source::Manual | Source::Vision,
                Confidence::High | Confidence::Medium,
            ) => Self::Confirmed,
            (Source::Gsi | Source::Manual | Source::Vision, Confidence::Low) => Self::Inferred,
            (Source::Rules | Source::Inferred, _) => Self::Inferred,
        }
    }

    /// Combine two confidences conservatively (the lower state wins).
    pub fn min(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Inferred, _) | (_, Self::Inferred) => Self::Inferred,
            _ => Self::Confirmed,
        }
    }
}

/// A reconstructed economy value with explicit confidence/provenance.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConfidentValue<T> {
    /// Effective value, `None` when unknown or absent-by-unknown.
    pub value: Option<T>,
    /// Explicit three-state confidence.
    pub confidence: InfoConfidence,
    /// Provenance source.
    pub source: Source,
    /// Transparent assumptions/caveats (omitted when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

impl<T> Default for ConfidentValue<T> {
    fn default() -> Self {
        Self::unknown()
    }
}

impl<T> ConfidentValue<T> {
    /// Directly observed/confirmed value.
    pub fn confirmed(value: T, source: Source) -> Self {
        Self {
            value: Some(value),
            confidence: InfoConfidence::Confirmed,
            source,
            assumptions: Vec::new(),
        }
    }

    /// Derived/inferred value.
    pub fn inferred(value: T, confidence: InfoConfidence) -> Self {
        let confidence = if confidence == InfoConfidence::Unknown {
            InfoConfidence::Inferred
        } else {
            confidence
        };
        Self {
            value: Some(value),
            confidence,
            source: Source::Inferred,
            assumptions: Vec::new(),
        }
    }

    /// Explicitly unknown value.
    pub fn unknown() -> Self {
        Self {
            value: None,
            confidence: InfoConfidence::Unknown,
            source: Source::Unknown,
            assumptions: Vec::new(),
        }
    }

    /// Construct from an optional value and explicit source/confidence.
    pub fn from_option(value: Option<T>, source: Source, confidence: InfoConfidence) -> Self {
        Self {
            value,
            confidence,
            source,
            assumptions: Vec::new(),
        }
    }

    /// Add an assumption/caveat note.
    pub fn with_assumption(mut self, assumption: impl Into<String>) -> Self {
        self.assumptions.push(assumption.into());
        self
    }

    /// Whether a usable concrete value is present with known confidence.
    pub fn is_known(&self) -> bool {
        self.value.is_some() && self.confidence.is_known()
    }
}

impl<T: Clone> ConfidentValue<T> {
    /// Keep the value but mark it inferred with an assumption.
    pub fn as_inferred(&self, assumption: impl Into<String>) -> Self {
        Self {
            value: self.value.clone(),
            confidence: if self.confidence == InfoConfidence::Unknown {
                InfoConfidence::Unknown
            } else {
                InfoConfidence::Inferred
            },
            source: Source::Inferred,
            assumptions: vec![assumption.into()],
        }
    }
}

/// How a weapon entered a player's inventory.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WeaponOrigin {
    /// Bought during the current buy phase.
    Bought,
    /// Carried over by surviving the previous round (or initially owned).
    Saved,
    /// Received via a teammate donation.
    Donated,
    /// Picked up from the ground / a dropped weapon.
    PickedUp,
    /// Origin not observed or inferred.
    #[default]
    Unknown,
}

impl WeaponOrigin {
    /// Lowercase stable string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bought => "bought",
            Self::Saved => "saved",
            Self::Donated => "donated",
            Self::PickedUp => "picked_up",
            Self::Unknown => "unknown",
        }
    }
}

/// One inventory item (weapon or grenade) with origin/confidence.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InventoryItem {
    /// Canonical display item name (e.g. `AK-47`, `Flashbang`).
    pub item: String,
    /// Raw observed/demo weapon name if different.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_name: Option<String>,
    /// How the item entered the current inventory.
    pub origin: WeaponOrigin,
    /// Confidence in ownership.
    pub confidence: InfoConfidence,
    /// Optional notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

impl InventoryItem {
    /// Whether the item is an effective owned item for planning.
    pub fn is_known(&self) -> bool {
        self.confidence.is_known()
    }
}

/// Reconstructed economy for one player.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PlayerEconomy {
    /// Stable player key (SteamID when known).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_id: Option<String>,
    /// Display name if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Player side if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Observer/slot index if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<u32>,
    /// Cash balance with confidence.
    pub cash: ConfidentValue<i32>,
    /// Primary weapon, if owned (absence is interpreted via
    /// `weapons_confidence`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primary: Option<InventoryItem>,
    /// Secondary pistol, if observed/owned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary: Option<InventoryItem>,
    /// Armor durability (0..=100).
    pub armor: ConfidentValue<i32>,
    /// Helmet ownership.
    pub helmet: ConfidentValue<bool>,
    /// Defuse kit ownership (CT utility).
    pub defuse_kit: ConfidentValue<bool>,
    /// Observed/reconstructed grenades (duplicates allowed, e.g. two flashes).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grenades: Vec<InventoryItem>,
    /// Confidence that the weapon list (including absence of a primary) is
    /// known.
    pub weapons_confidence: InfoConfidence,
    /// Confidence that the grenade list (including absence) is known.
    pub grenades_confidence: InfoConfidence,
    /// Equipment value if observed/reconstructed.
    pub equipment_value: ConfidentValue<i32>,
    /// Alive state at the observed moment / previous round end.
    pub alive: ConfidentValue<bool>,
    /// Overall inventory reconstruction confidence.
    pub inventory_confidence: InfoConfidence,
    /// Player-level assumptions/caveats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

impl PlayerEconomy {
    /// Known cash usable for planning (`None` when unknown/unconfirmed source).
    pub fn known_cash(&self) -> Option<i32> {
        if self.cash.confidence.is_known() {
            self.cash.value
        } else {
            None
        }
    }

    /// Effective primary weapon name if ownership is known (not Unknown
    /// confidence).
    pub fn known_primary(&self) -> Option<&InventoryItem> {
        self.primary.as_ref().filter(|item| item.is_known())
    }

    /// Whether a player is considered to have a usable primary weapon for
    /// planning. Unknown-confidence weapons are not assumed present.
    pub fn has_known_primary(&self) -> bool {
        self.known_primary().is_some()
    }

    /// Effective armor durability (0 when unknown/absent).
    pub fn effective_armor(&self) -> i32 {
        if self.armor.confidence.is_known() {
            self.armor.value.unwrap_or(0).max(0)
        } else {
            0
        }
    }

    /// Effective helmet flag (false when unknown/absent).
    pub fn effective_helmet(&self) -> bool {
        self.helmet.confidence.is_known() && self.helmet.value.unwrap_or(false)
    }

    /// Effective defuse kit flag (false when unknown/absent).
    pub fn effective_defuse_kit(&self) -> bool {
        self.defuse_kit.confidence.is_known() && self.defuse_kit.value.unwrap_or(false)
    }

    /// Effective known grenades.
    pub fn known_grenades(&self) -> Vec<&InventoryItem> {
        self.grenades
            .iter()
            .filter(|item| item.is_known())
            .collect()
    }

    /// Display label (name, else player id, else slot/fallback).
    pub fn label(&self, fallback: &str) -> String {
        self.name
            .clone()
            .or_else(|| self.player_id.clone())
            .or_else(|| self.slot.map(|slot| format!("slot-{slot}")))
            .unwrap_or_else(|| fallback.to_string())
    }
}

/// One player observation from GSI/OCR/manual sources.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct PlayerEconomyObservation {
    /// Stable player key/SteamID if known.
    pub player_id: Option<String>,
    /// Display name.
    pub name: Option<String>,
    /// Player side.
    pub side: Option<Side>,
    /// Observer/slot index.
    pub slot: Option<u32>,
    /// Provenance source (`gsi`, `vision` for OCR scoreboard, `manual`, ...).
    pub source: Source,
    /// Optional explicit confidence override; otherwise derived from `source`.
    pub confidence: Option<InfoConfidence>,
    /// Current cash.
    pub cash: Option<i32>,
    /// Observed weapon names (`Some(vec![])` means confirmed no weapons;
    /// `None` means not observed).
    pub weapons: Option<Vec<String>>,
    /// Optional origin for the observed primary weapon (defaults to unknown).
    pub primary_origin: Option<WeaponOrigin>,
    /// Armor durability 0..=100.
    pub armor: Option<i32>,
    /// Helmet flag.
    pub helmet: Option<bool>,
    /// Defuse kit flag.
    pub defuse_kit: Option<bool>,
    /// Equipment value if observed.
    pub equipment_value: Option<i32>,
    /// Alive flag.
    pub alive: Option<bool>,
    /// Free-form assumptions for this observation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

impl PlayerEconomyObservation {
    /// Effective observation confidence derived from explicit override/source.
    pub fn effective_confidence(&self) -> InfoConfidence {
        if let Some(confidence) = self.confidence {
            return confidence;
        }
        match self.source {
            Source::Gsi | Source::Manual | Source::Vision => InfoConfidence::Confirmed,
            Source::Rules | Source::Inferred => InfoConfidence::Inferred,
            Source::Unknown => InfoConfidence::Unknown,
        }
    }

    /// Whether any player field besides identity was supplied.
    pub fn has_state_fields(&self) -> bool {
        self.cash.is_some()
            || self.weapons.is_some()
            || self.armor.is_some()
            || self.helmet.is_some()
            || self.defuse_kit.is_some()
            || self.equipment_value.is_some()
            || self.alive.is_some()
    }
}

/// Team-level observation input for reconstruction.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TeamEconomyObservation {
    /// Current round number (1-based) if known.
    pub round: Option<u32>,
    /// Local/team side if known.
    pub side: Option<Side>,
    /// Player observations (local first, then teammates/OCR rows).
    pub players: Vec<PlayerEconomyObservation>,
    /// Explicit loss bonus paid if this side loses the current round
    /// (authoritative scoreboard value when available).
    pub loss_bonus_if_loss: Option<i32>,
    /// Provenance source for the explicit loss bonus (e.g. `vision` for an OCR
    /// scoreboard row, `gsi`, `manual`); defaults to `inferred` when omitted.
    pub loss_bonus_source: Option<Source>,
    /// Consecutive round losses if observed.
    pub team_loss_streak: Option<u32>,
    /// Extra assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
}

/// Reconstructed team economy state at a round/buy-phase snapshot.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TeamEconomyState {
    /// Reconstruction model version.
    pub model_version: String,
    /// Active ruleset version.
    pub ruleset_version: String,
    /// Current round number if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Team side if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<Side>,
    /// Whether the current round starts a half/OT half.
    pub is_half_start: bool,
    /// Whether the current round is in overtime.
    pub is_overtime: bool,
    /// Reconstructed players.
    pub players: Vec<PlayerEconomy>,
    /// Loss bonus paid if the team loses the current round.
    pub loss_bonus_if_loss: ConfidentValue<i32>,
    /// Observed consecutive round losses if available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_loss_streak: Option<u32>,
    /// Versioned loss-bonus tracker state when available (for exact
    /// round-to-round transition/projection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss_tracker: Option<LossBonusTracker>,
    /// Number of players known (entries in `players`).
    pub known_players: u32,
    /// Unknown 5-player roster slots.
    pub unknown_slots: u32,
    /// Overall assumptions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumptions: Vec<String>,
    /// Explicit incomplete-information caveats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
}

fn canonical_or_trim(raw: &str) -> (String, Option<String>) {
    let canonical = canonical_item_name(raw)
        .map(str::to_string)
        .unwrap_or_else(|| raw.trim().to_string());
    let raw_name = if canonical.eq_ignore_ascii_case(raw.trim()) {
        None
    } else {
        Some(raw.trim().to_string())
    };
    (canonical, raw_name)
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

fn weapon_price_key(item: &str, prices: &PriceTable) -> i32 {
    prices.price(item).unwrap_or(0)
}

fn parse_weapons(
    raw_weapons: &[String],
    origin: WeaponOrigin,
    confidence: InfoConfidence,
    prices: &PriceTable,
    assumptions: &mut Vec<String>,
) -> (
    Option<InventoryItem>,
    Option<InventoryItem>,
    Vec<InventoryItem>,
    InfoConfidence,
) {
    let mut primary: Option<InventoryItem> = None;
    let mut secondary: Option<InventoryItem> = None;
    let mut grenades: Vec<InventoryItem> = Vec::new();
    for raw in raw_weapons {
        let class = weapon_class(raw);
        let (canonical, raw_name) = canonical_or_trim(raw);
        if class == WeaponClass::Unknown && canonical_item_name(raw).is_none() {
            assumptions.push(format!("unrecognized weapon item '{raw}' kept raw"));
        }
        match class {
            WeaponClass::Knife | WeaponClass::C4 => {}
            WeaponClass::Grenade => grenades.push(InventoryItem {
                item: canonical,
                raw_name,
                origin,
                confidence,
                assumptions: Vec::new(),
            }),
            _ if is_primary_class(class) => {
                let candidate = InventoryItem {
                    item: canonical.clone(),
                    raw_name,
                    origin,
                    confidence,
                    assumptions: Vec::new(),
                };
                let replace = match &primary {
                    None => true,
                    Some(existing) => {
                        weapon_price_key(&canonical, prices)
                            > weapon_price_key(&existing.item, prices)
                    }
                };
                if replace {
                    if primary.is_some() {
                        assumptions.push(format!(
                            "multiple primary weapons observed; kept '{canonical}'"
                        ));
                    }
                    primary = Some(candidate);
                }
            }
            WeaponClass::Pistol => {
                if secondary.is_none() {
                    secondary = Some(InventoryItem {
                        item: canonical,
                        raw_name,
                        origin,
                        confidence,
                        assumptions: Vec::new(),
                    });
                }
            }
            _ => {
                // Gear/unknown item: keep only as an assumption note; armor,
                // helmet and defuse kit are carried in dedicated fields.
                if class == WeaponClass::Unknown {
                    assumptions.push(format!("unknown weapon class for '{raw}'"));
                }
            }
        }
    }
    let weapons_confidence = if raw_weapons.is_empty() && confidence == InfoConfidence::Unknown {
        InfoConfidence::Unknown
    } else {
        confidence
    };
    (primary, secondary, grenades, weapons_confidence)
}

fn reconstruct_player(
    obs: &PlayerEconomyObservation,
    team_side: Option<Side>,
    prices: &PriceTable,
    caveats: &mut Vec<String>,
) -> PlayerEconomy {
    let confidence = obs.effective_confidence();
    let label = obs
        .name
        .clone()
        .or_else(|| obs.player_id.clone())
        .or_else(|| obs.slot.map(|slot| format!("slot-{slot}")))
        .unwrap_or_else(|| "unknown-player".to_string());
    let mut assumptions = obs.assumptions.clone();
    if obs.source == Source::Unknown && obs.has_state_fields() {
        caveats.push(format!(
            "player {label} observations have unknown provenance; fields are not treated as confirmed"
        ));
    }
    let source = obs.source;
    let mut cash = match obs.cash {
        Some(value) => ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown().with_assumption("cash not observed"),
    };
    if !cash.is_known() {
        caveats.push(format!("cash unknown for {label}"));
    }
    if cash.is_known() {
        cash.source = source;
    }

    let (primary, secondary, grenades, weapons_confidence, grenades_confidence) = match &obs.weapons
    {
        Some(raw) => {
            let (primary, secondary, grenades, weapons_confidence) = parse_weapons(
                raw,
                obs.primary_origin.unwrap_or_default(),
                confidence,
                prices,
                &mut assumptions,
            );
            (primary, secondary, grenades, weapons_confidence, confidence)
        }
        None => {
            caveats.push(format!("weapon inventory unknown for {label}"));
            (
                None,
                None,
                Vec::new(),
                InfoConfidence::Unknown,
                InfoConfidence::Unknown,
            )
        }
    };
    let armor = match obs.armor {
        Some(value) => ConfidentValue {
            value: Some(value.max(0)),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown(),
    };
    let helmet = match obs.helmet {
        Some(value) => ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown(),
    };
    let defuse_kit = match obs.defuse_kit {
        Some(value) => ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown(),
    };
    let equipment_value = match obs.equipment_value {
        Some(value) => ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown(),
    };
    let alive = match obs.alive {
        Some(value) => ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: Vec::new(),
        },
        None => ConfidentValue::unknown(),
    };

    let any_inventory = obs.weapons.is_some()
        || obs.armor.is_some()
        || obs.helmet.is_some()
        || obs.defuse_kit.is_some()
        || obs.equipment_value.is_some();
    let complete_inventory = obs.weapons.is_some()
        && obs.armor.is_some()
        && obs.helmet.is_some()
        && obs.defuse_kit.is_some();
    let inventory_confidence = if complete_inventory {
        confidence
    } else if any_inventory {
        InfoConfidence::Inferred
    } else {
        InfoConfidence::Unknown
    };
    if any_inventory && !complete_inventory {
        let mut missing = Vec::new();
        if obs.weapons.is_none() {
            missing.push("weapons");
        }
        if obs.armor.is_none() {
            missing.push("armor");
        }
        if obs.helmet.is_none() {
            missing.push("helmet");
        }
        if obs.defuse_kit.is_none() {
            missing.push("defuseKit");
        }
        caveats.push(format!(
            "partial inventory for {label}: missing {}",
            missing.join(", ")
        ));
    }
    if obs.source == Source::Unknown && obs.has_state_fields() {
        // Keep values but confidence is unknown; callers/planner ignore them.
        assumptions.push("unknown provenance; value retained with unknown confidence".to_string());
    }
    PlayerEconomy {
        player_id: obs.player_id.clone(),
        name: obs.name.clone(),
        side: obs.side.or(team_side),
        slot: obs.slot,
        cash,
        primary,
        secondary,
        armor,
        helmet,
        defuse_kit,
        grenades,
        weapons_confidence,
        grenades_confidence,
        equipment_value,
        alive,
        inventory_confidence,
        assumptions,
    }
}

fn build_loss_bonus(
    observation: &TeamEconomyObservation,
    side: Option<Side>,
    round: Option<u32>,
    rules: &RuleTable,
    tracker: Option<&LossBonusTracker>,
    caveats: &mut Vec<String>,
) -> ConfidentValue<i32> {
    if let Some(value) = observation.loss_bonus_if_loss {
        let source = observation.loss_bonus_source.unwrap_or(Source::Inferred);
        let confidence = InfoConfidence::from_source(source, Confidence::High);
        return ConfidentValue {
            value: Some(value),
            confidence,
            source,
            assumptions: vec![
                "explicit loss bonus supplied (scoreboard/observer/manual)".to_string()
            ],
        };
    }
    if let (Some(side), Some(round)) = (side, round) {
        if let Some(tracker) = tracker {
            let paid = tracker.preview_loss_paid_with(rules, side, round);
            return ConfidentValue {
                value: Some(paid),
                confidence: InfoConfidence::Inferred,
                source: Source::Rules,
                assumptions: vec![
                    "loss bonus derived from versioned LossBonusTracker and round/half reset"
                        .to_string(),
                ],
            };
        }
        if rules.is_half_start(round) {
            return ConfidentValue {
                value: Some(rules.pistol_loss_override),
                confidence: InfoConfidence::Inferred,
                source: Source::Rules,
                assumptions: vec!["first loss of half uses pistol-loss override".to_string()],
            };
        }
    }
    caveats.push("loss bonus if losing current round is unknown".to_string());
    ConfidentValue::unknown()
}

impl TeamEconomyState {
    /// Reconstruct team economy from partial observations using the versioned
    /// rules and an optional loss-bonus tracker.
    pub fn from_observations(
        observation: &TeamEconomyObservation,
        rules: &RuleTable,
        prices: &PriceTable,
        tracker: Option<&LossBonusTracker>,
    ) -> Self {
        let side = observation
            .side
            .or_else(|| observation.players.iter().find_map(|player| player.side));
        let round = observation.round;
        let mut assumptions = observation.assumptions.clone();
        if observation.side.is_none() && side.is_some() {
            assumptions.push("team side inferred from player observations".to_string());
        }
        let mut caveats = Vec::new();
        let mut players: Vec<PlayerEconomy> = observation
            .players
            .iter()
            .map(|obs| reconstruct_player(obs, side, prices, &mut caveats))
            .collect();
        if players.len() > 5 {
            caveats.push(format!(
                "{} player entries exceed standard 5-player team; all entries kept",
                players.len()
            ));
        }
        let known_players = players.len() as u32;
        let unknown_slots = 5u32.saturating_sub(known_players);
        if unknown_slots > 0 {
            caveats.push(format!(
                "{unknown_slots} of 5 roster slots have no player observation"
            ));
        }
        let loss_bonus_if_loss =
            build_loss_bonus(observation, side, round, rules, tracker, &mut caveats);
        // Keep the roster deterministic and planners independent from input order
        // except where the caller encoded local-first priority.
        for (index, player) in players.iter_mut().enumerate() {
            if player.slot.is_none() {
                player.slot = Some(index as u32);
            }
        }
        let is_half_start = round.map(|r| rules.is_half_start(r)).unwrap_or(false);
        let is_overtime = round.map(|r| r >= 25).unwrap_or(false);
        Self {
            model_version: TEAM_ECONOMY_MODEL_VERSION.to_string(),
            ruleset_version: rules.ruleset_version.clone(),
            round,
            side,
            is_half_start,
            is_overtime,
            players,
            loss_bonus_if_loss,
            team_loss_streak: observation.team_loss_streak,
            loss_tracker: tracker.cloned(),
            known_players,
            unknown_slots,
            assumptions,
            caveats,
        }
    }

    /// Find a player index by id/name (exact, case-insensitive fallback).
    fn find_player_index(&self, player_id: Option<&str>, name: Option<&str>) -> Option<usize> {
        if let Some(player_id) = player_id {
            if let Some(index) = self
                .players
                .iter()
                .position(|player| player.player_id.as_deref() == Some(player_id))
            {
                return Some(index);
            }
        }
        if let Some(name) = name {
            let lower = name.trim().to_ascii_lowercase();
            if let Some(index) = self.players.iter().position(|player| {
                player
                    .name
                    .as_deref()
                    .map(|value| value.trim().to_ascii_lowercase() == lower)
                    .unwrap_or(false)
            }) {
                return Some(index);
            }
        }
        None
    }

    /// Apply an explicit round-end transition to produce the next round's
    /// reconstructed state.
    ///
    /// - Half/OT starts reset cash to the versioned start money and clear
    ///   inventory.
    /// - Survivors carry known items forward as `inferred` `Saved` items;
    ///   explicit pickups/donations become `PickedUp`/`Donated`.
    /// - Deaths clear carried items; unknown survival clears carried items to
    ///   unknown confidence (dropped equipment is never assumed retained).
    /// - Cash is only inferred when end-of-round cash plus a known outcome are
    ///   supplied; direct next-round observations then override inferred
    ///   fields.
    pub fn apply_round_transition(
        &self,
        transition: &TeamRoundTransition,
        rules: &RuleTable,
        prices: &PriceTable,
    ) -> Self {
        let next_round = transition.next_round;
        let half_start = rules.is_half_start(next_round);
        let start_money = rules.start_money_for_round(next_round);
        let mut assumptions = self.assumptions.clone();
        let mut caveats = self.caveats.clone();
        assumptions.push(format!(
            "transition from round {} to {} using ruleset {}",
            self.round
                .map(|r| r.to_string())
                .unwrap_or_else(|| "unknown".to_string()),
            next_round,
            rules.ruleset_version
        ));
        let mut tracker = self.loss_tracker.clone();
        if let Some(active_tracker) = tracker.as_mut() {
            if let (Some(current_round), Some(winner)) = (self.round, transition.winner) {
                active_tracker.record_round_with(rules, current_round, winner);
            } else {
                caveats.push(
                    "round winner or current round unknown; loss-bonus tracker not advanced"
                        .to_string(),
                );
            }
        }

        let mut players: Vec<PlayerEconomy> = Vec::with_capacity(self.players.len());
        for (index, player) in self.players.iter().enumerate() {
            let label = player.label(&format!("player-{}", index + 1));
            let matching = transition.players.iter().find(|p| {
                (p.player_id.is_some() && p.player_id == player.player_id)
                    || (p.name.is_some()
                        && p.name
                            .as_deref()
                            .zip(player.name.as_deref())
                            .map(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()))
                            .unwrap_or(false))
            });
            let before = player.clone();

            if half_start {
                let money = start_money.unwrap_or(0);
                let mut reset = before.clone();
                reset.cash = ConfidentValue {
                    value: Some(money),
                    confidence: InfoConfidence::Confirmed,
                    source: Source::Rules,
                    assumptions: vec![
                        "half/OT start resets money to versioned start money".to_string()
                    ],
                };
                reset.primary = None;
                reset.secondary = None;
                reset.grenades.clear();
                reset.armor = ConfidentValue {
                    value: Some(0),
                    confidence: InfoConfidence::Confirmed,
                    source: Source::Rules,
                    assumptions: vec!["half/OT start clears armor".to_string()],
                };
                reset.helmet = ConfidentValue {
                    value: Some(false),
                    confidence: InfoConfidence::Confirmed,
                    source: Source::Rules,
                    assumptions: vec!["half/OT start clears helmet".to_string()],
                };
                reset.defuse_kit = ConfidentValue {
                    value: Some(false),
                    confidence: InfoConfidence::Confirmed,
                    source: Source::Rules,
                    assumptions: vec!["half/OT start clears defuse kit".to_string()],
                };
                reset.weapons_confidence = InfoConfidence::Confirmed;
                reset.grenades_confidence = InfoConfidence::Confirmed;
                reset.equipment_value = ConfidentValue {
                    value: Some(0),
                    confidence: InfoConfidence::Confirmed,
                    source: Source::Rules,
                    assumptions: vec!["half/OT start clears equipment".to_string()],
                };
                reset.inventory_confidence = InfoConfidence::Confirmed;
                reset
                    .assumptions
                    .push("half/OT reset clears carried loadout".to_string());
                players.push(reset);
                continue;
            }

            let alive = matching.and_then(|m| m.alive);
            let picked_up = matching.map(|m| m.picked_up.as_slice()).unwrap_or(&[]);
            let donated_to = matching
                .map(|m| m.donated_to_player.as_slice())
                .unwrap_or(&[]);
            let donated_away = matching.map(|m| m.donated_away.as_slice()).unwrap_or(&[]);
            let mut next = before.clone();
            next.assumptions = before.assumptions.clone();

            match alive {
                Some(true) => {
                    let mark_carried = |item: &mut InventoryItem, label: &str| {
                        if picked_up.iter().any(|raw| {
                            canonical_item_name(raw)
                                .map(|c| c == item.item)
                                .unwrap_or_else(|| raw == &item.item)
                        }) {
                            item.origin = WeaponOrigin::PickedUp;
                            item.confidence = InfoConfidence::Inferred;
                            item.assumptions
                                .push(format!("picked up between rounds by {label}"));
                        } else if donated_to.iter().any(|raw| {
                            canonical_item_name(raw)
                                .map(|c| c == item.item)
                                .unwrap_or_else(|| raw == &item.item)
                        }) {
                            item.origin = WeaponOrigin::Donated;
                            item.confidence = InfoConfidence::Inferred;
                            item.assumptions
                                .push(format!("received by donation by {label}"));
                        } else if item.confidence.is_known() {
                            item.origin = WeaponOrigin::Saved;
                            item.confidence = InfoConfidence::Inferred;
                            item.assumptions.push(format!(
                                "{label} survived the previous round; item carried forward"
                            ));
                        }
                    };
                    if let Some(primary) = next.primary.as_mut() {
                        mark_carried(primary, &label);
                    }
                    if let Some(secondary) = next.secondary.as_mut() {
                        mark_carried(secondary, &label);
                    }
                    for grenade in next.grenades.iter_mut() {
                        mark_carried(grenade, &label);
                    }
                    // Remove explicitly donated-away items.
                    if !donated_away.is_empty() {
                        let matches_donated = |item: &str, raw: &str| {
                            canonical_item_name(raw)
                                .map(|canonical| canonical == item)
                                .unwrap_or_else(|| raw == item)
                        };
                        if next
                            .primary
                            .as_ref()
                            .map(|item| {
                                donated_away
                                    .iter()
                                    .any(|raw| matches_donated(&item.item, raw))
                            })
                            .unwrap_or(false)
                        {
                            next.primary = None;
                        }
                        if next
                            .secondary
                            .as_ref()
                            .map(|item| {
                                donated_away
                                    .iter()
                                    .any(|raw| matches_donated(&item.item, raw))
                            })
                            .unwrap_or(false)
                        {
                            next.secondary = None;
                        }
                        next.grenades.retain(|item| {
                            !donated_away
                                .iter()
                                .any(|raw| matches_donated(&item.item, raw))
                        });
                    }
                    next.armor = next.armor.as_inferred("armor carried after survival");
                    next.helmet = next.helmet.as_inferred("helmet carried after survival");
                    next.defuse_kit = next
                        .defuse_kit
                        .as_inferred("defuse kit carried after survival");
                    next.inventory_confidence =
                        next.inventory_confidence.min(InfoConfidence::Inferred);
                }
                Some(false) => {
                    next.primary = None;
                    next.secondary = None;
                    next.grenades.clear();
                    next.weapons_confidence = InfoConfidence::Inferred;
                    next.grenades_confidence = InfoConfidence::Inferred;
                    next.armor = ConfidentValue {
                        value: Some(0),
                        confidence: InfoConfidence::Inferred,
                        source: Source::Inferred,
                        assumptions: vec![format!("{label} died; armor lost")],
                    };
                    next.helmet = ConfidentValue {
                        value: Some(false),
                        confidence: InfoConfidence::Inferred,
                        source: Source::Inferred,
                        assumptions: vec![format!("{label} died; helmet lost")],
                    };
                    next.defuse_kit = ConfidentValue {
                        value: Some(false),
                        confidence: InfoConfidence::Inferred,
                        source: Source::Inferred,
                        assumptions: vec![format!("{label} died; defuse kit lost")],
                    };
                    next.equipment_value = ConfidentValue::unknown()
                        .with_assumption(format!("{label} died; carried loadout lost/dropped"));
                    next.inventory_confidence = InfoConfidence::Inferred;
                    next.assumptions
                        .push(format!("{label} died; equipment dropped or lost"));
                }
                None => {
                    next.primary = None;
                    next.secondary = None;
                    next.grenades.clear();
                    next.weapons_confidence = InfoConfidence::Unknown;
                    next.grenades_confidence = InfoConfidence::Unknown;
                    next.armor = ConfidentValue::unknown().with_assumption(format!(
                        "{label} survival unknown; inventory not assumed"
                    ));
                    next.helmet = ConfidentValue::unknown().with_assumption(format!(
                        "{label} survival unknown; inventory not assumed"
                    ));
                    next.defuse_kit = ConfidentValue::unknown().with_assumption(format!(
                        "{label} survival unknown; inventory not assumed"
                    ));
                    next.equipment_value = ConfidentValue::unknown();
                    next.inventory_confidence = InfoConfidence::Unknown;
                    caveats.push(format!(
                        "{label} survival between rounds unknown; prior inventory not carried as confirmed"
                    ));
                }
            }

            // Apply explicit picked-up/donated-to items onto the surviving/unknown
            // inventory with inferred confidence.
            for (raw, origin) in picked_up
                .iter()
                .map(|raw| (raw, WeaponOrigin::PickedUp))
                .chain(donated_to.iter().map(|raw| (raw, WeaponOrigin::Donated)))
            {
                let (canonical, raw_name) = canonical_or_trim(raw);
                let class = weapon_class(&canonical);
                let item = InventoryItem {
                    item: canonical,
                    raw_name,
                    origin,
                    confidence: InfoConfidence::Inferred,
                    assumptions: vec![format!("explicit {} transfer for {label}", origin.as_str())],
                };
                if is_primary_class(class) {
                    next.primary = Some(item);
                    next.weapons_confidence = InfoConfidence::Inferred;
                    next.inventory_confidence =
                        next.inventory_confidence.min(InfoConfidence::Inferred);
                } else if class == WeaponClass::Grenade {
                    next.grenades.push(item);
                    next.grenades_confidence = InfoConfidence::Inferred;
                    next.inventory_confidence =
                        next.inventory_confidence.min(InfoConfidence::Inferred);
                } else if class == WeaponClass::Pistol {
                    next.secondary = Some(item);
                    next.weapons_confidence = InfoConfidence::Inferred;
                    next.inventory_confidence =
                        next.inventory_confidence.min(InfoConfidence::Inferred);
                }
            }

            // Cash update for the next round.
            if let Some(explicit) = matching.and_then(|m| m.explicit_next_cash) {
                next.cash = ConfidentValue::confirmed(explicit, Source::Manual)
                    .with_assumption("explicit next-round cash supplied");
            } else if let (Some(base), Some(winner), Some(side)) = (
                matching.and_then(|m| m.cash_at_round_end),
                transition.winner,
                self.side,
            ) {
                let won = winner == side;
                let planted = transition.planted.unwrap_or(false);
                let defused = transition.defused.unwrap_or(false);
                let reason = transition.reason.unwrap_or(RoundEndReason::Unknown);
                let loss_bonus = if won {
                    0
                } else {
                    self.loss_bonus_if_loss.value.unwrap_or(0)
                };
                if !won && self.loss_bonus_if_loss.value.is_none() {
                    caveats.push(format!(
                        "loss bonus unknown for {label}; cash transition may be incomplete"
                    ));
                }
                let kill_awards = if let Some(awards) = matching.and_then(|m| m.kill_awards) {
                    awards
                } else if let Some(kills) = matching.and_then(|m| m.round_kills) {
                    next.assumptions.push(format!(
                        "{kills} round kill(s) observed; kill award estimated at $300 average"
                    ));
                    300 * kills as i32
                } else {
                    0
                };
                let alive_flag = matching.and_then(|m| m.alive).unwrap_or(false);
                let input = RoundIncomeInput {
                    side,
                    alive: alive_flag,
                    won,
                    reason,
                    planted,
                    defused,
                    is_defuser: matching.and_then(|m| m.is_defuser).unwrap_or(false),
                    is_planter: matching.and_then(|m| m.is_planter).unwrap_or(false),
                    t_deaths: transition.t_deaths.unwrap_or(0),
                    loss_bonus,
                    kill_awards,
                };
                let income = compute_round_income_with(&input, rules);
                let (next_cash, capped) = rules.apply_money_cap(base, income.total);
                let mut tracked = ConfidentValue {
                    value: Some(next_cash),
                    confidence: InfoConfidence::Inferred,
                    source: Source::Rules,
                    assumptions: vec!["end-of-round cash plus versioned income rules".to_string()],
                };
                if capped {
                    tracked
                        .assumptions
                        .push(format!("money cap ${} applied", rules.money_cap));
                }
                next.cash = tracked;
            } else {
                next.cash = ConfidentValue::unknown().with_assumption(
                    "next-round cash not inferred without end-of-round cash/outcome",
                );
                caveats.push(format!(
                    "next-round cash unknown for {label}; end-of-round cash or next observation missing"
                ));
            }

            // Update equipment value when observed/inferred? Keep previous if not explicitly
            // observed; next observations overlay below.
            players.push(next);
        }

        // Overlay direct next-round observations (OCR/GSI) as confirmed values.
        for obs in &transition.next_observations {
            let existing = self.find_player_index(obs.player_id.as_deref(), obs.name.as_deref());
            let obs_confidence = obs.effective_confidence();
            if let Some(index) = existing {
                let player = &mut players[index];
                let label = player.label(&format!("player-{}", index + 1));
                if obs.source == Source::Unknown && obs.has_state_fields() {
                    caveats.push(format!(
                        "next-round observation for {label} has unknown provenance; not merged as confirmed"
                    ));
                    continue;
                }
                if let Some(cash) = obs.cash {
                    player.cash = ConfidentValue {
                        value: Some(cash),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if let Some(raw) = &obs.weapons {
                    let mut obs_assumptions = Vec::new();
                    let (primary, secondary, grenades, weapons_confidence) = parse_weapons(
                        raw,
                        obs.primary_origin.unwrap_or_default(),
                        obs_confidence,
                        prices,
                        &mut obs_assumptions,
                    );
                    player.primary = primary;
                    player.secondary = secondary;
                    player.grenades = grenades;
                    player.weapons_confidence = weapons_confidence;
                    player.grenades_confidence = obs_confidence;
                    if !obs_assumptions.is_empty() {
                        player.assumptions.extend(obs_assumptions);
                    }
                }
                if let Some(armor) = obs.armor {
                    player.armor = ConfidentValue {
                        value: Some(armor.max(0)),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if let Some(helmet) = obs.helmet {
                    player.helmet = ConfidentValue {
                        value: Some(helmet),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if let Some(kit) = obs.defuse_kit {
                    player.defuse_kit = ConfidentValue {
                        value: Some(kit),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if let Some(value) = obs.equipment_value {
                    player.equipment_value = ConfidentValue {
                        value: Some(value),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if let Some(alive) = obs.alive {
                    player.alive = ConfidentValue {
                        value: Some(alive),
                        confidence: obs_confidence,
                        source: obs.source,
                        assumptions: vec!["next-round direct observation".to_string()],
                    };
                }
                if player.side.is_none() {
                    player.side = obs.side.or(self.side);
                }
                if player.slot.is_none() {
                    player.slot = obs.slot;
                }
                player.inventory_confidence = obs_confidence;
            } else if obs.source != Source::Unknown || !obs.has_state_fields() {
                let mut extra_caveats = Vec::new();
                let player = reconstruct_player(obs, self.side, prices, &mut extra_caveats);
                caveats.extend(extra_caveats);
                players.push(player);
            }
        }
        if players.len() > 5 {
            caveats.push(format!(
                "{} player entries exceed standard 5-player team; all entries kept",
                players.len()
            ));
        }
        let known_players = players.len() as u32;
        let unknown_slots = 5u32.saturating_sub(known_players);
        if unknown_slots > 0 {
            caveats.push(format!(
                "{unknown_slots} of 5 roster slots have no player observation after transition"
            ));
        }

        // Next-round loss bonus.
        let side = self
            .side
            .or_else(|| transition.next_observations.iter().find_map(|obs| obs.side));
        let loss_bonus_if_loss = if let Some(explicit) = transition.explicit_loss_bonus_next {
            let source = transition
                .explicit_loss_bonus_source
                .unwrap_or(Source::Inferred);
            let confidence = InfoConfidence::from_source(source, Confidence::High);
            ConfidentValue {
                value: Some(explicit),
                confidence,
                source,
                assumptions: vec!["explicit next-round loss bonus supplied".to_string()],
            }
        } else if let (Some(side), Some(tracker)) = (side, tracker.as_ref()) {
            let paid = tracker.preview_loss_paid_with(rules, side, next_round);
            ConfidentValue {
                value: Some(paid),
                confidence: InfoConfidence::Inferred,
                source: Source::Rules,
                assumptions: vec![
                    "next-round loss bonus derived from versioned tracker after transition"
                        .to_string(),
                ],
            }
        } else if half_start {
            ConfidentValue {
                value: Some(rules.pistol_loss_override),
                confidence: InfoConfidence::Confirmed,
                source: Source::Rules,
                assumptions: vec!["half/OT start loss override".to_string()],
            }
        } else if let (Some(side), Some(winner), Some(current_paid)) =
            (side, transition.winner, self.loss_bonus_if_loss.value)
        {
            if winner != side {
                // Team lost the completed round: the next loss after a loss is
                // the next ladder step capped at the maximum.
                let next_paid = (current_paid + 500).min(rules.loss_ladder_cap());
                ConfidentValue {
                    value: Some(next_paid),
                    confidence: InfoConfidence::Inferred,
                    source: Source::Rules,
                    assumptions: vec![
                        "next loss-bonus payment derived from observed loss and prior preview (tracker unavailable)"
                            .to_string(),
                    ],
                }
            } else {
                caveats.push(
                    "next-round loss bonus after a win is unknown without loss-bonus tracker history"
                        .to_string(),
                );
                ConfidentValue::unknown()
            }
        } else {
            caveats.push("next-round loss bonus unknown after transition".to_string());
            ConfidentValue::unknown()
        };
        if side.is_none() {
            caveats.push("team side unknown after transition".to_string());
        }

        Self {
            model_version: TEAM_ECONOMY_MODEL_VERSION.to_string(),
            ruleset_version: rules.ruleset_version.clone(),
            round: Some(next_round),
            side,
            is_half_start: half_start,
            is_overtime: next_round >= 25,
            players,
            loss_bonus_if_loss,
            team_loss_streak: transition.team_loss_streak,
            loss_tracker: tracker,
            known_players,
            unknown_slots,
            assumptions,
            caveats,
        }
    }
}

/// Per-player round transition facts for [`TeamEconomyState::apply_round_transition`].
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct RoundPlayerTransition {
    /// Player key/SteamID.
    pub player_id: Option<String>,
    /// Display name.
    pub name: Option<String>,
    /// Whether the player survived to round end.
    pub alive: Option<bool>,
    /// Observed cash at round end before round-end income was applied.
    pub cash_at_round_end: Option<i32>,
    /// Observed round kills (used for low-confidence $300/kill estimate if
    /// `kill_awards` is absent).
    pub round_kills: Option<u32>,
    /// Explicit sum of kill awards if known.
    pub kill_awards: Option<i32>,
    /// Whether this player planted the bomb.
    pub is_planter: Option<bool>,
    /// Whether this player defused the bomb.
    pub is_defuser: Option<bool>,
    /// Weapons picked up during the round (canonical/raw names).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked_up: Vec<String>,
    /// Weapons received via donation during the round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub donated_to_player: Vec<String>,
    /// Weapons donated away by this player.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub donated_away: Vec<String>,
    /// Explicit next-round cash if observed directly.
    pub explicit_next_cash: Option<i32>,
}

/// Round transition input (round-end outcome + player survival/transfers).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TeamRoundTransition {
    /// Next round number (1-based).
    pub next_round: u32,
    /// Round winner if observed.
    pub winner: Option<Side>,
    /// Round end reason if observed/inferred.
    pub reason: Option<RoundEndReason>,
    /// Whether the bomb was planted.
    pub planted: Option<bool>,
    /// Whether the bomb was defused.
    pub defused: Option<bool>,
    /// Unique T deaths if observed.
    pub t_deaths: Option<u32>,
    /// Per-player round transition facts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub players: Vec<RoundPlayerTransition>,
    /// Explicit loss bonus if losing the next round (scoreboard value).
    pub explicit_loss_bonus_next: Option<i32>,
    /// Provenance source for `explicit_loss_bonus_next`.
    pub explicit_loss_bonus_source: Option<Source>,
    /// Observed consecutive losses for the next round.
    pub team_loss_streak: Option<u32>,
    /// Direct next-round observations (OCR/GSI) merged after inference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_observations: Vec<PlayerEconomyObservation>,
}

/// Human-readable, explicit rule/version notes useful for protocol/UI
/// explanations. Includes known version-dependent/uncertain items.
pub fn economy_rule_notes(rules: &RuleTable) -> Vec<String> {
    vec![
        format!(
            "ruleset {}: regulation halves start at $800; overtime halves start at ${} (configurable in RuleTable because platform/tournament overtime starting money varies, e.g. FACEIT vs BLAST).",
            rules.ruleset_version, rules.start_money_overtime
        ),
        format!(
            "win rewards: elimination/time ${}; objective (detonate/defuse) ${}; planter/defuser +${}/+${}.",
            rules.win_reward_elimination,
            rules.win_reward_objective,
            rules.planter_bonus,
            rules.defuser_bonus
        ),
        format!(
            "loss ladder {:?}; first loss of a half pays ${}; a win reduces the subsequent loss payment by $500 per consecutive win (validated against local demos in ruleset).",
            rules.loss_ladder, rules.pistol_loss_override
        ),
        format!(
            "CT shared elimination bonus +${} per T death applies on win or loss; T planted+defused loss adds +${}/player; alive T timeout with no plant gets $0 round-end income.",
            rules.ct_team_kill_bonus_per_death, rules.t_defused_bonus
        ),
        format!(
            "money cap ${}; losses beyond it are clipped.",
            rules.money_cap
        ),
        "flagged/version-dependent: kill award for XM1014 is $300 in validated ruleset cs2-2025.12, while some public 2026 economy guides list $600; keep versioned rules until revalidated against current game builds/demos.".to_string(),
        "not modeled here: match-end early victory (13 rounds) scoreline importance, opponent buy context and player-specific/calibrated scoring (Stage 3/4 follow-ups).".to_string(),
    ]
}

/// Convenience helper: cost of an existing player's known effective loadout
/// using an explicit price table. Default pistols are excluded.
pub fn existing_equipment_cost(player: &PlayerEconomy, side: Side, prices: &PriceTable) -> i32 {
    let mut total = 0;
    if let Some(primary) = player.known_primary() {
        total += prices.price(&primary.item).unwrap_or(0);
    }
    if let Some(secondary) = player.secondary.as_ref().filter(|item| item.is_known()) {
        let is_default = matches!(
            (side, secondary.item.as_str()),
            (Side::T, "Glock-18") | (Side::CT, "USP-S")
        );
        if !is_default {
            total += prices.price(&secondary.item).unwrap_or(0);
        }
    }
    if player.effective_armor() > 0 || player.effective_helmet() {
        total += prices.price("Kevlar").unwrap_or(0);
    }
    if player.effective_helmet() {
        total += prices.price("Helmet").unwrap_or(0);
    }
    if player.effective_defuse_kit() {
        total += prices.price("Defuse Kit").unwrap_or(0);
    }
    for grenade in player.known_grenades() {
        total += prices.price(&grenade.item).unwrap_or(0);
    }
    total
}

/// Convenience helper: known effective owned items map for diagnostics.
pub fn known_inventory_counts(player: &PlayerEconomy) -> BTreeMap<String, u32> {
    let mut counts = BTreeMap::new();
    if let Some(primary) = player.known_primary() {
        *counts.entry(primary.item.clone()).or_insert(0) += 1;
    }
    if let Some(secondary) = player.secondary.as_ref().filter(|item| item.is_known()) {
        *counts.entry(secondary.item.clone()).or_insert(0) += 1;
    }
    if player.effective_helmet() {
        *counts.entry("Kevlar".to_string()).or_insert(0) += 1;
        *counts.entry("Helmet".to_string()).or_insert(0) += 1;
    } else if player.effective_armor() > 0 {
        *counts.entry("Kevlar".to_string()).or_insert(0) += 1;
    }
    if player.effective_defuse_kit() {
        *counts.entry("Defuse Kit".to_string()).or_insert(0) += 1;
    }
    for grenade in player.known_grenades() {
        *counts.entry(grenade.item.clone()).or_insert(0) += 1;
    }
    counts
}
