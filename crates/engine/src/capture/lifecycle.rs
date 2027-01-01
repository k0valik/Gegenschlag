//! Pure GSI-driven OBS capture lifecycle state machine.
//!
//! GSI ingestion/session persistence is completely independent from this
//! module and always continues running. When the explicit opt-in toggle is
//! enabled, this state machine decides when the capture worker should start or
//! stop OBS/frame capture based on supported map warmup/live/gameover signals.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Safety timeout for missing/frozen GSI during an active auto-capture match.
///
/// CS2 GSI can be sparse around gameover/heartbeat states, so this is kept
/// comfortably above the observed payload cadence.
pub const AUTO_STALE_TIMEOUT_MS: u64 = 30_000;
/// Safety maximum automatic capture duration for one match.
pub const AUTO_MAX_MATCH_DURATION_MS: u64 = 4 * 60 * 60 * 1_000;
/// Short settle grace when the map disappears/returns to menu without a clean gameover.
pub const AUTO_MAP_REMOVED_GRACE_MS: u64 = 1_000;
/// Base retry delay after an automatic start failure.
pub const AUTO_RETRY_BASE_MS: u64 = 5_000;
/// Maximum retry delay after repeated automatic start failures.
pub const AUTO_RETRY_MAX_MS: u64 = 60_000;

/// Default grace period used when the persisted config does not override it.
pub use super::config::DEFAULT_AUTO_STOP_GRACE_MS;

/// Compact GSI match lifecycle signal derived from the engine tracker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureMatchSignal {
    /// Active engine GSI session id.
    pub session_id: Option<String>,
    /// Map name, if the map block is present.
    pub map: Option<String>,
    /// Raw map mode string (e.g. `competitive`, `premier`, `casual`).
    pub mode: Option<String>,
    /// Normalized map phase (`warmup`/`live`/`intermission`/`gameover`/`unknown`).
    pub map_phase: Option<String>,
    /// Current round number, if present.
    pub round: Option<u32>,
    /// True when the raw payload removed a previously observed map block.
    pub map_removed: bool,
    /// Listener receipt timestamp (epoch ms).
    pub received_at_ms: u64,
}

/// Who started the currently running capture.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureOrigin {
    /// Explicit user `capture.start`.
    Manual,
    /// Automatic GSI lifecycle trigger.
    Auto,
}

impl CaptureOrigin {
    /// Stable string label.
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureOrigin::Manual => "manual",
            CaptureOrigin::Auto => "auto",
        }
    }
}

/// Serialized auto-lifecycle phase.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AutoCapturePhase {
    /// Toggle off.
    #[default]
    Off,
    /// Toggle on, idle and waiting for a supported match.
    Armed,
    /// Automatic start in progress.
    Starting,
    /// Automatic capture active for a supported match.
    Capturing,
    /// Automatic capture in the post-gameover/end grace period.
    Grace,
    /// Automatic stop in progress.
    Stopping,
    /// Manual capture is running (auto does not own/stop it).
    ManualCapturing,
    /// User manually stopped during a match; wait for the next match boundary.
    Suppressed,
    /// Automatic start/stop failed; bounded retry metadata is exposed.
    Error,
}

/// Match metadata captured at automatic start.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AutoCaptureMatch {
    /// GSI session id at trigger time.
    pub session_id: String,
    /// Mapping session/map identity key.
    #[serde(skip)]
    pub match_key: String,
    /// Map name.
    pub map: String,
    /// Raw mode string.
    pub mode: String,
    /// Map phase when capture started (`warmup`/`live`).
    pub start_phase: String,
    /// Round number when capture started.
    pub start_round: Option<u32>,
    /// Trigger epoch ms.
    pub started_at_ms: u64,
    /// True when started after warmup (mid-match join/reconnect).
    pub partial_start: bool,
}

/// Compact lifecycle status exposed inside `CaptureStatus.auto` and status events.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureAutoStatus {
    /// Explicit opt-in toggle.
    pub enabled: bool,
    /// Current lifecycle phase.
    pub state: AutoCapturePhase,
    /// Configured post-gameover grace period.
    pub grace_ms: u64,
    /// Origin of the currently running capture, if any.
    pub origin: Option<CaptureOrigin>,
    /// Active/just-ended automatic match metadata.
    pub match_info: Option<AutoCaptureMatch>,
    /// Grace deadline epoch ms while in `grace`.
    pub grace_deadline_ms: Option<u64>,
    /// Last automatic start reason.
    pub start_reason: Option<String>,
    /// Last automatic stop reason.
    pub stop_reason: Option<String>,
    /// Last automatic start/stop error.
    pub last_error: Option<String>,
    /// Next retry time after a retryable automatic start failure.
    pub retry_at_ms: Option<u64>,
}

/// Observation passed into [`CaptureAutoLifecycle::step`].
#[derive(Clone, Copy, Debug)]
pub struct LifecycleObservation<'a> {
    /// Current epoch ms.
    pub now_ms: u64,
    /// Latest GSI match signal, if any.
    pub signal: Option<&'a CaptureMatchSignal>,
    /// Whether the capture worker is currently running.
    pub running: bool,
    /// Whether the capture worker is connected to OBS.
    pub connected: bool,
}

/// Side effect requested by the lifecycle state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoAction {
    /// Nothing to do.
    None,
    /// Start capture for the given match.
    Start {
        /// Match metadata.
        match_info: AutoCaptureMatch,
        /// Stable reason label.
        reason: String,
    },
    /// Stop the active automatic capture.
    Stop {
        /// Stable reason label.
        reason: String,
    },
}

/// Compact per-session lifecycle metadata written to `capture/lifecycle.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureLifecycleMetadata {
    /// Metadata format tag.
    pub format: u32,
    /// Session id.
    pub session_id: String,
    /// Whether capture was started automatically.
    pub auto_started: bool,
    /// Capture origin.
    pub origin: CaptureOrigin,
    /// Start reason.
    pub start_reason: Option<String>,
    /// Stop reason.
    pub stop_reason: Option<String>,
    /// Map phase at start.
    pub start_phase: Option<String>,
    /// Round at start.
    pub start_round: Option<u32>,
    /// Map name.
    pub map: Option<String>,
    /// Game mode.
    pub mode: Option<String>,
    /// Grace duration used by this lifecycle.
    pub grace_ms: u64,
    /// Whether the capture started mid-match.
    pub partial_start: bool,
    /// Capture start epoch ms.
    pub started_at_ms: u64,
    /// Capture stop epoch ms.
    pub stopped_at_ms: Option<u64>,
    /// Whether the stop was explicitly requested by the user.
    pub stop_was_manual: bool,
    /// First captured frame timestamp, if any.
    pub first_frame_at_ms: Option<u64>,
    /// First captured frame map phase, if any.
    pub first_frame_map_phase: Option<String>,
}

impl CaptureLifecycleMetadata {
    /// Create metadata for a fresh capture start.
    pub fn new(
        session_id: String,
        origin: CaptureOrigin,
        match_info: Option<&AutoCaptureMatch>,
        grace_ms: u64,
        started_at_ms: u64,
        start_reason: Option<String>,
    ) -> Self {
        Self {
            format: 0,
            session_id,
            auto_started: origin == CaptureOrigin::Auto,
            origin,
            start_reason,
            stop_reason: None,
            start_phase: match_info.map(|m| m.start_phase.clone()),
            start_round: match_info.and_then(|m| m.start_round),
            map: match_info.map(|m| m.map.clone()),
            mode: match_info.map(|m| m.mode.clone()),
            grace_ms,
            partial_start: match_info.map(|m| m.partial_start).unwrap_or(false),
            started_at_ms,
            stopped_at_ms: None,
            stop_was_manual: false,
            first_frame_at_ms: None,
            first_frame_map_phase: None,
        }
    }

    /// Record the first captured frame phase/timestamp if not already present.
    pub fn observe_first_frame(&mut self, captured_at_ms: u64, map_phase: Option<&str>) {
        if self.first_frame_at_ms.is_none() {
            self.first_frame_at_ms = Some(captured_at_ms);
            self.first_frame_map_phase = map_phase.map(ToOwned::to_owned);
            if map_phase == Some("live") && self.start_phase.as_deref() == Some("warmup") {
                // OBS cold-start delay consumed the warmup lead-in.
                self.partial_start = true;
            }
        }
    }
}

/// Check whether a raw GSI map mode is eligible for automatic capture.
pub fn is_supported_auto_mode(mode: Option<&str>) -> bool {
    matches!(
        mode.map(|m| m.trim().to_ascii_lowercase()).as_deref(),
        Some("competitive" | "premier")
    )
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn supported_match_key(signal: &CaptureMatchSignal) -> Option<String> {
    if signal.map_removed {
        return None;
    }
    let session_id = non_empty(signal.session_id.as_deref())?;
    let map = non_empty(signal.map.as_deref())?;
    let mode = non_empty(signal.mode.as_deref())?;
    if !is_supported_auto_mode(Some(mode)) {
        return None;
    }
    Some(format!("{session_id}|{map}"))
}

fn match_info_from_signal(signal: &CaptureMatchSignal, now_ms: u64) -> Option<AutoCaptureMatch> {
    if signal.map_removed || signal.received_at_ms == 0 {
        return None;
    }
    let session_id = non_empty(signal.session_id.as_deref())?.to_string();
    let map = non_empty(signal.map.as_deref())?.to_string();
    let mode = non_empty(signal.mode.as_deref())?.to_string();
    if !is_supported_auto_mode(Some(mode.as_str())) {
        return None;
    }
    let start_phase = non_empty(signal.map_phase.as_deref())?.to_ascii_lowercase();
    if start_phase != "warmup" && start_phase != "live" {
        return None;
    }
    let match_key = format!("{session_id}|{map}");
    Some(AutoCaptureMatch {
        session_id,
        match_key,
        map,
        mode,
        partial_start: start_phase != "warmup",
        start_phase,
        start_round: signal.round,
        started_at_ms: now_ms,
    })
}

/// Pure automatic capture lifecycle driver.
#[derive(Clone, Debug)]
pub struct CaptureAutoLifecycle {
    enabled: bool,
    grace_ms: u64,
    phase: AutoCapturePhase,
    origin: Option<CaptureOrigin>,
    active_match: Option<AutoCaptureMatch>,
    grace_stop_reason: Option<String>,
    grace_deadline_ms: Option<u64>,
    start_reason: Option<String>,
    stop_reason: Option<String>,
    last_error: Option<String>,
    retry_at_ms: Option<u64>,
    retry_match_key: Option<String>,
    permanently_blocked_match_key: Option<String>,
    failure_count: u32,
    suppressed_match_key: Option<String>,
    stopped_match_key: Option<String>,
}

impl Default for CaptureAutoLifecycle {
    fn default() -> Self {
        Self::new(false, DEFAULT_AUTO_STOP_GRACE_MS)
    }
}

impl CaptureAutoLifecycle {
    /// Create a lifecycle machine with persisted config.
    pub fn new(enabled: bool, grace_ms: u64) -> Self {
        Self {
            enabled,
            grace_ms,
            phase: if enabled {
                AutoCapturePhase::Armed
            } else {
                AutoCapturePhase::Off
            },
            origin: None,
            active_match: None,
            grace_stop_reason: None,
            grace_deadline_ms: None,
            start_reason: None,
            stop_reason: None,
            last_error: None,
            retry_at_ms: None,
            retry_match_key: None,
            permanently_blocked_match_key: None,
            failure_count: 0,
            suppressed_match_key: None,
            stopped_match_key: None,
        }
    }

    /// Whether the opt-in toggle is enabled.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Configured grace duration.
    pub fn grace_ms(&self) -> u64 {
        self.grace_ms
    }

    /// Current capture origin, if running.
    pub fn origin(&self) -> Option<CaptureOrigin> {
        self.origin
    }

    /// Current phase.
    pub fn phase(&self) -> AutoCapturePhase {
        self.phase
    }

    /// Update persisted config. Caller handles any running auto-capture stop.
    pub fn configure(&mut self, enabled: bool, grace_ms: u64, running: bool) {
        let changed = self.enabled != enabled || self.grace_ms != grace_ms;
        self.enabled = enabled;
        self.grace_ms = grace_ms;
        if !changed {
            return;
        }
        if !enabled {
            self.clear_active();
            self.suppressed_match_key = None;
            self.last_error = None;
            self.retry_at_ms = None;
            self.retry_match_key = None;
            self.permanently_blocked_match_key = None;
            self.failure_count = 0;
            self.phase = if running && self.origin == Some(CaptureOrigin::Manual) {
                AutoCapturePhase::ManualCapturing
            } else if running && self.origin == Some(CaptureOrigin::Auto) {
                self.stop_reason = Some("auto_disabled".to_string());
                AutoCapturePhase::Stopping
            } else {
                AutoCapturePhase::Off
            };
            return;
        }
        self.suppressed_match_key = None;
        self.last_error = None;
        self.retry_at_ms = None;
        self.retry_match_key = None;
        self.permanently_blocked_match_key = None;
        self.failure_count = 0;
        self.phase = if running && self.origin == Some(CaptureOrigin::Manual) {
            AutoCapturePhase::ManualCapturing
        } else if running && self.origin == Some(CaptureOrigin::Auto) {
            self.phase
        } else {
            AutoCapturePhase::Armed
        };
    }

    fn clear_active(&mut self) {
        self.active_match = None;
        self.grace_deadline_ms = None;
        self.grace_stop_reason = None;
    }

    /// Status snapshot for protocol/status events.
    pub fn status(&self) -> CaptureAutoStatus {
        CaptureAutoStatus {
            enabled: self.enabled,
            state: self.phase,
            grace_ms: self.grace_ms,
            origin: self.origin,
            match_info: self.active_match.clone(),
            grace_deadline_ms: self.grace_deadline_ms,
            start_reason: self.start_reason.clone(),
            stop_reason: self.stop_reason.clone(),
            last_error: self.last_error.clone(),
            retry_at_ms: self.retry_at_ms,
        }
    }

    /// Current lifecycle metadata builder, if a capture is active or just stopped.
    pub fn metadata_snapshot(
        &self,
        session_id: &str,
        origin: CaptureOrigin,
        started_at_ms: u64,
    ) -> CaptureLifecycleMetadata {
        CaptureLifecycleMetadata::new(
            session_id.to_string(),
            origin,
            self.active_match.as_ref(),
            self.grace_ms,
            started_at_ms,
            self.start_reason.clone(),
        )
    }

    /// Called before a manual `capture.start` is executed.
    pub fn on_manual_start_attempt(&mut self) {
        self.clear_active();
        self.grace_deadline_ms = None;
        self.start_reason = Some("manual_start".to_string());
        self.stop_reason = None;
        self.last_error = None;
    }

    /// Called after capture started successfully.
    pub fn on_started(&mut self, origin: CaptureOrigin, now_ms: u64) {
        self.origin = Some(origin);
        self.last_error = None;
        self.retry_at_ms = None;
        self.retry_match_key = None;
        self.permanently_blocked_match_key = None;
        self.failure_count = 0;
        self.stop_reason = None;
        match origin {
            CaptureOrigin::Manual => {
                self.phase = AutoCapturePhase::ManualCapturing;
                self.clear_active();
            }
            CaptureOrigin::Auto => {
                self.phase = AutoCapturePhase::Capturing;
                if let Some(active) = self.active_match.as_mut() {
                    active.started_at_ms = now_ms;
                }
            }
        }
    }

    /// Called after an automatic start failed. Returns nothing; next tick uses
    /// the retry metadata to avoid tight retry loops.
    pub fn on_auto_start_failed(&mut self, code: &str, message: &str, now_ms: u64) {
        self.failure_count = self.failure_count.saturating_add(1);
        self.last_error = Some(message.to_string());
        self.retry_match_key = self.active_match.as_ref().map(|m| m.match_key.clone());
        let retryable = !matches!(
            code,
            "CAPTURE_DEBUG_MODE_REQUIRED" | "CAPTURE_HLAE_DETECTED" | "CAPTURE_UNSAFE_SOURCE"
        );
        if retryable {
            let exponent = self.failure_count.saturating_sub(1).min(6);
            let delay = AUTO_RETRY_BASE_MS
                .saturating_mul(1u64 << exponent)
                .min(AUTO_RETRY_MAX_MS);
            self.retry_at_ms = Some(now_ms.saturating_add(delay));
            self.permanently_blocked_match_key = None;
        } else {
            self.retry_at_ms = None;
            self.permanently_blocked_match_key =
                self.active_match.as_ref().map(|m| m.match_key.clone());
        }
        self.phase = AutoCapturePhase::Error;
    }

    /// Called after an automatic stop completed (successfully or not).
    pub fn on_auto_stopped(&mut self, now_ms: u64) {
        if let Some(active) = self.active_match.as_ref() {
            self.stopped_match_key = Some(active.match_key.clone());
        }
        self.clear_active();
        self.origin = None;
        self.phase = if self.enabled {
            if self.last_error.is_some() && self.permanently_blocked_match_key.is_some() {
                AutoCapturePhase::Error
            } else {
                AutoCapturePhase::Armed
            }
        } else {
            AutoCapturePhase::Off
        };
        if self.stop_reason.is_none() {
            self.stop_reason = Some("auto_stopped".to_string());
        }
        let _ = now_ms;
    }

    /// Called after a manual stop. If auto is enabled and we were in a match,
    /// suppress auto-start until the next match boundary.
    pub fn on_manual_stopped(&mut self, signal: Option<&CaptureMatchSignal>, _now_ms: u64) {
        let suppressed_key = signal.and_then(supported_match_key);
        self.clear_active();
        self.origin = None;
        self.grace_deadline_ms = None;
        self.stop_reason = Some("manual_stop".to_string());
        if self.enabled {
            if let Some(key) = suppressed_key {
                self.suppressed_match_key = Some(key);
                self.phase = AutoCapturePhase::Suppressed;
            } else {
                self.phase = AutoCapturePhase::Armed;
            }
        } else {
            self.phase = AutoCapturePhase::Off;
        }
    }

    /// Called after a manual start failed; manual failures don't alter auto state.
    pub fn on_manual_start_failed(&mut self, running: bool) {
        self.origin = None;
        if self.enabled {
            self.phase = if running {
                AutoCapturePhase::ManualCapturing
            } else {
                AutoCapturePhase::Armed
            };
        } else {
            self.phase = AutoCapturePhase::Off;
        }
    }

    /// Called when the capture worker shuts down.
    pub fn on_shutdown(&mut self) {
        self.clear_active();
        self.origin = None;
        self.phase = if self.enabled {
            AutoCapturePhase::Armed
        } else {
            AutoCapturePhase::Off
        };
    }

    /// Evaluate current GSI signal and capture state, returning a side effect.
    pub fn step(&mut self, observation: LifecycleObservation<'_>) -> AutoAction {
        let now = observation.now_ms;
        let signal = observation.signal;
        let supported = signal.and_then(|s| match_info_from_signal(s, now));
        if !self.enabled {
            self.clear_active();
            self.suppressed_match_key = None;
            self.stopped_match_key = None;
            self.retry_at_ms = None;
            self.retry_match_key = None;
            self.permanently_blocked_match_key = None;
            self.failure_count = 0;
            self.last_error = None;
            if observation.running {
                match self.origin {
                    Some(CaptureOrigin::Auto) => {
                        self.phase = AutoCapturePhase::Stopping;
                        let reason = "auto_disabled".to_string();
                        self.stop_reason = Some(reason.clone());
                        return AutoAction::Stop { reason };
                    }
                    Some(CaptureOrigin::Manual) => {
                        self.phase = AutoCapturePhase::ManualCapturing;
                    }
                    None => {
                        self.phase = AutoCapturePhase::Off;
                    }
                }
            } else {
                self.phase = AutoCapturePhase::Off;
            }
            return AutoAction::None;
        }

        if observation.running {
            match self.origin {
                Some(CaptureOrigin::Manual) => {
                    self.clear_active();
                    self.phase = AutoCapturePhase::ManualCapturing;
                    return AutoAction::None;
                }
                Some(CaptureOrigin::Auto) | None => {
                    if self.phase == AutoCapturePhase::Starting {
                        self.phase = AutoCapturePhase::Capturing;
                    }
                    let Some(active) = self.active_match.clone() else {
                        self.phase = AutoCapturePhase::Stopping;
                        let reason = "no_match_context".to_string();
                        self.stop_reason = Some(reason.clone());
                        return AutoAction::Stop { reason };
                    };
                    let active_key = active.match_key.clone();

                    // Supported new match (or same match still active).
                    if let Some(info) = supported.as_ref() {
                        if info.match_key != active_key {
                            let was_grace = self.phase == AutoCapturePhase::Grace;
                            self.active_match = Some(info.clone());
                            self.grace_deadline_ms = None;
                            self.grace_stop_reason = None;
                            self.phase = AutoCapturePhase::Capturing;
                            self.start_reason = Some(if was_grace {
                                "rematch_warmup".to_string()
                            } else {
                                "match_transition".to_string()
                            });
                            self.stop_reason = None;
                            return AutoAction::None;
                        }
                        if self.phase == AutoCapturePhase::Grace {
                            // Signal recovered to supported active play before deadline.
                            self.phase = AutoCapturePhase::Capturing;
                            self.grace_deadline_ms = None;
                            self.grace_stop_reason = None;
                        }
                    }

                    if let Some(sig) = signal {
                        let map_gone = sig.map_removed || non_empty(sig.map.as_deref()).is_none();
                        let mode_supported = is_supported_auto_mode(sig.mode.as_deref());
                        let gameover = non_empty(sig.map_phase.as_deref())
                            .map(|phase| phase.eq_ignore_ascii_case("gameover"))
                            .unwrap_or(false);
                        if map_gone {
                            self.begin_or_shorten_grace(
                                now,
                                AUTO_MAP_REMOVED_GRACE_MS.min(self.grace_ms),
                                "map_removed_grace",
                            );
                        } else if !mode_supported && sig.map.is_some() {
                            self.begin_or_shorten_grace(
                                now,
                                AUTO_MAP_REMOVED_GRACE_MS.min(self.grace_ms),
                                "unsupported_mode",
                            );
                        } else if gameover {
                            self.begin_or_shorten_grace(now, self.grace_ms, "gameover_grace");
                        }
                        if self.phase != AutoCapturePhase::Grace {
                            let age = now.saturating_sub(sig.received_at_ms);
                            if age >= AUTO_STALE_TIMEOUT_MS {
                                self.stop_reason = Some("gsi_stale".to_string());
                                self.stopped_match_key = Some(active_key);
                                self.phase = AutoCapturePhase::Stopping;
                                return AutoAction::Stop {
                                    reason: "gsi_stale".to_string(),
                                };
                            }
                        }
                    } else {
                        let started = active.started_at_ms;
                        if now.saturating_sub(started) >= AUTO_STALE_TIMEOUT_MS {
                            self.stop_reason = Some("gsi_stale".to_string());
                            self.stopped_match_key = Some(active_key);
                            self.phase = AutoCapturePhase::Stopping;
                            return AutoAction::Stop {
                                reason: "gsi_stale".to_string(),
                            };
                        }
                    }

                    if now.saturating_sub(active.started_at_ms) >= AUTO_MAX_MATCH_DURATION_MS {
                        self.stop_reason = Some("max_duration".to_string());
                        self.stopped_match_key = Some(active_key);
                        self.phase = AutoCapturePhase::Stopping;
                        return AutoAction::Stop {
                            reason: "max_duration".to_string(),
                        };
                    }

                    if self.phase == AutoCapturePhase::Grace {
                        let deadline = self.grace_deadline_ms.unwrap_or(now);
                        if now >= deadline {
                            let reason = self
                                .grace_stop_reason
                                .clone()
                                .unwrap_or_else(|| "gameover_grace".to_string());
                            self.stop_reason = Some(reason.clone());
                            self.stopped_match_key = Some(active_key);
                            self.phase = AutoCapturePhase::Stopping;
                            self.grace_deadline_ms = None;
                            return AutoAction::Stop { reason };
                        }
                    }
                    return AutoAction::None;
                }
            }
        }

        // Not running.
        if self.phase == AutoCapturePhase::Stopping {
            self.clear_active();
            self.origin = None;
            self.phase =
                if self.last_error.is_some() && self.permanently_blocked_match_key.is_some() {
                    AutoCapturePhase::Error
                } else {
                    AutoCapturePhase::Armed
                };
            return AutoAction::None;
        }
        if self.phase == AutoCapturePhase::Starting {
            // Start command is in flight; the worker reports success/failure.
            return AutoAction::None;
        }
        self.origin = None;

        let Some(info) = supported else {
            if let Some(sig) = signal {
                let inactive = sig.map_removed
                    || non_empty(sig.map.as_deref()).is_none()
                    || non_empty(sig.map_phase.as_deref())
                        .map(|phase| {
                            phase.eq_ignore_ascii_case("gameover")
                                || (!matches!(
                                    phase.to_ascii_lowercase().as_str(),
                                    "warmup" | "live"
                                ) && phase.eq_ignore_ascii_case("unknown"))
                        })
                        .unwrap_or(false)
                    || !is_supported_auto_mode(sig.mode.as_deref());
                if inactive {
                    self.suppressed_match_key = None;
                    self.stopped_match_key = None;
                }
                if sig.map_removed || non_empty(sig.map.as_deref()).is_none() {
                    self.clear_active();
                }
            }
            if self.phase == AutoCapturePhase::Error {
                let retry_ready = self.retry_at_ms.map(|t| now >= t).unwrap_or(true);
                if retry_ready && self.permanently_blocked_match_key.is_none() {
                    self.phase = AutoCapturePhase::Armed;
                    self.last_error = None;
                    self.retry_at_ms = None;
                }
            } else if self.phase != AutoCapturePhase::Error {
                self.phase = AutoCapturePhase::Armed;
            }
            return AutoAction::None;
        };

        let key = info.match_key.clone();
        if self.suppressed_match_key.as_deref() == Some(key.as_str()) {
            self.phase = AutoCapturePhase::Suppressed;
            return AutoAction::None;
        }
        if self.suppressed_match_key.is_some() {
            self.suppressed_match_key = None;
        }
        if self.stopped_match_key.as_deref() == Some(key.as_str()) {
            self.phase = AutoCapturePhase::Armed;
            return AutoAction::None;
        }
        if self.permanently_blocked_match_key.as_deref() == Some(key.as_str()) {
            self.phase = AutoCapturePhase::Error;
            return AutoAction::None;
        }
        if self.retry_match_key.as_deref() == Some(key.as_str()) {
            if let Some(retry_at) = self.retry_at_ms {
                if now < retry_at {
                    self.phase = AutoCapturePhase::Error;
                    return AutoAction::None;
                }
            }
            self.retry_at_ms = None;
        } else if self.retry_match_key.is_some() {
            self.retry_match_key = None;
            self.retry_at_ms = None;
            self.failure_count = 0;
        }
        let reason = if info.partial_start {
            "live_partial_start".to_string()
        } else {
            "warmup_start".to_string()
        };
        self.active_match = Some(info.clone());
        self.start_reason = Some(reason.clone());
        self.stop_reason = None;
        self.last_error = None;
        self.grace_deadline_ms = None;
        self.grace_stop_reason = None;
        self.phase = AutoCapturePhase::Starting;
        AutoAction::Start {
            match_info: info,
            reason,
        }
    }

    fn begin_or_shorten_grace(&mut self, now_ms: u64, duration_ms: u64, reason: &str) {
        let deadline = now_ms.saturating_add(duration_ms);
        self.phase = AutoCapturePhase::Grace;
        self.grace_deadline_ms = Some(match self.grace_deadline_ms {
            Some(existing) => existing.min(deadline),
            None => deadline,
        });
        if self.grace_stop_reason.is_none() {
            self.grace_stop_reason = Some(reason.to_string());
        } else if reason != "gameover_grace" {
            self.grace_stop_reason = Some(reason.to_string());
        }
    }
}

impl fmt::Display for AutoCapturePhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            AutoCapturePhase::Off => "off",
            AutoCapturePhase::Armed => "armed",
            AutoCapturePhase::Starting => "starting",
            AutoCapturePhase::Capturing => "capturing",
            AutoCapturePhase::Grace => "grace",
            AutoCapturePhase::Stopping => "stopping",
            AutoCapturePhase::ManualCapturing => "manual_capturing",
            AutoCapturePhase::Suppressed => "suppressed",
            AutoCapturePhase::Error => "error",
        };
        f.write_str(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(session: &str, map: &str, phase: &str, at: u64) -> CaptureMatchSignal {
        CaptureMatchSignal {
            session_id: Some(session.to_string()),
            map: Some(map.to_string()),
            mode: Some("competitive".to_string()),
            map_phase: Some(phase.to_string()),
            round: Some(1),
            map_removed: false,
            received_at_ms: at,
        }
    }

    fn obs(
        running: bool,
        signal: Option<&CaptureMatchSignal>,
        now: u64,
    ) -> LifecycleObservation<'_> {
        LifecycleObservation {
            now_ms: now,
            signal,
            running,
            connected: running,
        }
    }

    #[test]
    fn default_off_never_starts_even_on_warmup() {
        let mut lc = CaptureAutoLifecycle::default();
        let sig = signal("s1", "de_inferno", "warmup", 1000);
        assert_eq!(lc.step(obs(false, Some(&sig), 1000)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Off);
        assert!(lc.status().match_info.is_none());
    }

    #[test]
    fn warmup_starts_and_marks_not_partial() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let sig = signal("s1", "de_inferno", "warmup", 1000);
        let action = lc.step(obs(false, Some(&sig), 1000));
        match action {
            AutoAction::Start { match_info, reason } => {
                assert_eq!(reason, "warmup_start");
                assert!(!match_info.partial_start);
                assert_eq!(match_info.map, "de_inferno");
                assert_eq!(match_info.mode, "competitive");
                assert_eq!(match_info.start_phase, "warmup");
            }
            other => panic!("expected start, got {other:?}"),
        }
        // Repeated payloads while starting/after start do not restart.
        let action = lc.step(obs(false, Some(&sig), 1100));
        assert_eq!(action, AutoAction::None);
        lc.on_started(CaptureOrigin::Auto, 1500);
        assert_eq!(lc.phase(), AutoCapturePhase::Capturing);
        let action = lc.step(obs(true, Some(&sig), 1600));
        assert_eq!(action, AutoAction::None);
    }

    #[test]
    fn live_join_is_marked_partial_start() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let sig = signal("s1", "de_nuke", "live", 1000);
        match lc.step(obs(false, Some(&sig), 1000)) {
            AutoAction::Start { match_info, reason } => {
                assert_eq!(reason, "live_partial_start");
                assert!(match_info.partial_start);
            }
            other => panic!("expected start, got {other:?}"),
        }
    }

    #[test]
    fn menu_and_loading_payloads_never_start() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        for (i, sig) in [
            CaptureMatchSignal {
                session_id: None,
                map: None,
                mode: None,
                map_phase: None,
                round: None,
                map_removed: false,
                received_at_ms: 1000,
            },
            CaptureMatchSignal {
                session_id: Some("s1".into()),
                map: Some("de_nuke".into()),
                mode: Some("competitive".into()),
                map_phase: Some("gameover".into()),
                round: Some(22),
                map_removed: false,
                received_at_ms: 1100,
            },
            CaptureMatchSignal {
                session_id: Some("s1".into()),
                map: Some("de_nuke".into()),
                mode: Some("casual".into()),
                map_phase: Some("live".into()),
                round: Some(1),
                map_removed: false,
                received_at_ms: 1200,
            },
            CaptureMatchSignal {
                session_id: Some("s1".into()),
                map: None,
                mode: Some("competitive".into()),
                map_phase: Some("live".into()),
                round: Some(2),
                map_removed: true,
                received_at_ms: 1300,
            },
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                lc.step(obs(false, Some(sig), 1000 + i as u64 * 100)),
                AutoAction::None
            );
            assert_eq!(lc.phase(), AutoCapturePhase::Armed);
        }
    }

    #[test]
    fn gameover_enters_grace_and_stops_after_deadline() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_dust2", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        let live = signal("s1", "de_dust2", "live", 2000);
        assert_eq!(lc.step(obs(true, Some(&live), 2000)), AutoAction::None);
        let gameover = signal("s1", "de_dust2", "gameover", 10_000);
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 10_000)),
            AutoAction::None
        );
        assert_eq!(lc.phase(), AutoCapturePhase::Grace);
        assert_eq!(lc.status().grace_deadline_ms, Some(18_000));
        // Still in grace before deadline.
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 17_999)),
            AutoAction::None
        );
        assert_eq!(lc.phase(), AutoCapturePhase::Grace);
        match lc.step(obs(true, Some(&gameover), 18_000)) {
            AutoAction::Stop { reason } => assert_eq!(reason, "gameover_grace"),
            other => panic!("expected stop, got {other:?}"),
        }
        lc.on_auto_stopped(18_000);
        assert_eq!(lc.phase(), AutoCapturePhase::Armed);
        assert_eq!(lc.status().stop_reason.as_deref(), Some("gameover_grace"));
        // Same lingering gameover payload session must not restart.
        assert_eq!(
            lc.step(obs(false, Some(&gameover), 20_000)),
            AutoAction::None
        );
        // A new match/session warms up -> starts again.
        let rematch = signal("s2", "de_mirage", "warmup", 30_000);
        assert!(matches!(
            lc.step(obs(false, Some(&rematch), 30_000)),
            AutoAction::Start { .. }
        ));
    }

    #[test]
    fn map_removed_shortens_grace_and_never_records_main_menu() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_nuke", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        let gameover = signal("s1", "de_nuke", "gameover", 10_000);
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 10_000)),
            AutoAction::None
        );
        let menu = CaptureMatchSignal {
            session_id: Some("s1".into()),
            map: None,
            mode: Some("competitive".into()),
            map_phase: Some("gameover".into()),
            round: Some(22),
            map_removed: true,
            received_at_ms: 10_500,
        };
        assert_eq!(lc.step(obs(true, Some(&menu), 10_500)), AutoAction::None);
        assert_eq!(lc.status().grace_deadline_ms, Some(11_500));
        match lc.step(obs(true, Some(&menu), 11_500)) {
            AutoAction::Stop { reason } => assert_eq!(reason, "map_removed_grace"),
            other => panic!("expected stop, got {other:?}"),
        }
    }

    #[test]
    fn new_match_inside_grace_resets_to_new_match_on_same_capture() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_inferno", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        let gameover = signal("s1", "de_inferno", "gameover", 10_000);
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 10_000)),
            AutoAction::None
        );
        let next = signal("s2", "de_ancient", "warmup", 12_000);
        assert_eq!(lc.step(obs(true, Some(&next), 12_000)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Capturing);
        let status = lc.status();
        assert_eq!(status.match_info.unwrap().map, "de_ancient");
        assert_eq!(status.start_reason.as_deref(), Some("rematch_warmup"));
        assert!(status.grace_deadline_ms.is_none());
    }

    #[test]
    fn stale_gsi_stops_capture_but_sparse_live_under_timeout_continues() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_dust2", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        let live = signal("s1", "de_dust2", "live", 2000);
        assert_eq!(lc.step(obs(true, Some(&live), 12_000)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Capturing);
        match lc.step(obs(true, Some(&live), 32_000)) {
            AutoAction::Stop { reason } => assert_eq!(reason, "gsi_stale"),
            other => panic!("expected stale stop, got {other:?}"),
        }
    }

    #[test]
    fn manual_stop_suppresses_until_next_match_boundary() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let live = signal("s1", "de_mirage", "live", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&live), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        lc.on_manual_stopped(Some(&live), 2000);
        assert_eq!(lc.phase(), AutoCapturePhase::Suppressed);
        // Repeated live payloads don't restart.
        assert_eq!(lc.step(obs(false, Some(&live), 3000)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Suppressed);
        // Gameover/menu clears suppression and arms.
        let gameover = signal("s1", "de_mirage", "gameover", 4000);
        assert_eq!(lc.step(obs(false, Some(&gameover), 4000)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Armed);
        // Next match starts automatically.
        let next = signal("s2", "de_dust2", "warmup", 5000);
        assert!(matches!(
            lc.step(obs(false, Some(&next), 5000)),
            AutoAction::Start { .. }
        ));
    }

    #[test]
    fn manual_stop_during_intermission_still_suppresses_that_match() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_nuke", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        let intermission = signal("s1", "de_nuke", "intermission", 2000);
        lc.on_manual_stopped(Some(&intermission), 2000);
        assert_eq!(lc.phase(), AutoCapturePhase::Suppressed);
        let live_again = signal("s1", "de_nuke", "live", 3000);
        assert_eq!(
            lc.step(obs(false, Some(&live_again), 3000)),
            AutoAction::None
        );
        assert_eq!(lc.phase(), AutoCapturePhase::Suppressed);
    }

    #[test]
    fn manual_capture_is_not_owned_or_stopped_by_auto() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        lc.on_manual_start_attempt();
        lc.on_started(CaptureOrigin::Manual, 1000);
        assert_eq!(lc.phase(), AutoCapturePhase::ManualCapturing);
        let live = signal("s1", "de_nuke", "live", 1000);
        assert_eq!(lc.step(obs(true, Some(&live), 2000)), AutoAction::None);
        let gameover = signal("s1", "de_nuke", "gameover", 3000);
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 30_000)),
            AutoAction::None
        );
        assert_eq!(lc.phase(), AutoCapturePhase::ManualCapturing);
        lc.configure(false, 8_000, true);
        assert_eq!(
            lc.phase(),
            AutoCapturePhase::ManualCapturing,
            "toggle off keeps manual capture"
        );
        assert_eq!(
            lc.step(obs(true, Some(&gameover), 30_100)),
            AutoAction::None
        );
    }

    #[test]
    fn disabling_auto_stops_auto_owned_capture() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_inferno", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_started(CaptureOrigin::Auto, 1000);
        lc.configure(false, 8_000, true);
        match lc.step(obs(true, Some(&warmup), 2000)) {
            AutoAction::Stop { reason } => assert_eq!(reason, "auto_disabled"),
            other => panic!("expected auto_disabled stop, got {other:?}"),
        }
    }

    #[test]
    fn start_failures_back_off_and_debug_gate_does_not_retry_loop() {
        let mut lc = CaptureAutoLifecycle::new(true, 8_000);
        let warmup = signal("s1", "de_inferno", "warmup", 1000);
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        lc.on_auto_start_failed("CAPTURE_OBS_CONNECT_FAILED", "connect failed", 1000);
        assert_eq!(lc.step(obs(false, Some(&warmup), 1_100)), AutoAction::None);
        assert_eq!(lc.phase(), AutoCapturePhase::Error);
        assert!(lc.status().retry_at_ms.is_some());
        // After backoff retries same match.
        let retry_at = lc.status().retry_at_ms.unwrap();
        assert!(matches!(
            lc.step(obs(false, Some(&warmup), retry_at)),
            AutoAction::Start { .. }
        ));
        lc.on_auto_start_failed(
            "CAPTURE_OBS_CONNECT_FAILED",
            "connect failed again",
            retry_at,
        );
        let retry_at2 = lc.status().retry_at_ms.unwrap();
        assert!(retry_at2 > retry_at);

        // Debug-gate failure is permanent for the match, no retry loop.
        let mut debug_lc = CaptureAutoLifecycle::new(true, 8_000);
        assert!(matches!(
            debug_lc.step(obs(false, Some(&warmup), 1000)),
            AutoAction::Start { .. }
        ));
        debug_lc.on_auto_start_failed(
            "CAPTURE_DEBUG_MODE_REQUIRED",
            "debug capture required",
            1000,
        );
        for t in [1_500, 10_000, 60_000] {
            assert_eq!(
                debug_lc.step(obs(false, Some(&warmup), t)),
                AutoAction::None
            );
        }
        assert_eq!(debug_lc.phase(), AutoCapturePhase::Error);
        assert!(debug_lc.status().retry_at_ms.is_none());
    }

    #[test]
    fn metadata_records_partial_start_and_first_frame_phase() {
        let mut meta = CaptureLifecycleMetadata::new(
            "s1".to_string(),
            CaptureOrigin::Auto,
            Some(&AutoCaptureMatch {
                session_id: "s1".into(),
                match_key: "s1|de_nuke".into(),
                map: "de_nuke".into(),
                mode: "competitive".into(),
                start_phase: "warmup".into(),
                start_round: Some(0),
                started_at_ms: 1000,
                partial_start: false,
            }),
            8_000,
            1000,
            Some("warmup_start".into()),
        );
        assert!(meta.auto_started);
        assert!(!meta.partial_start);
        meta.observe_first_frame(2500, Some("live"));
        assert_eq!(meta.first_frame_at_ms, Some(2500));
        assert_eq!(meta.first_frame_map_phase.as_deref(), Some("live"));
        assert!(meta.partial_start);
    }
}
