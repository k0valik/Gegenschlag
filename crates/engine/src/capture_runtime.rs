//! Engine-side capture worker, GSI timeline context, status and events.
//!
//! The worker owns the `CaptureProvider` seam (OBS display capture baseline),
//! timed/transition/on-demand capture, frame storage/correlation and status
//! updates. It never injects into the game or uses HLAE.

use gegenschlag_engine::capture::config::{
    debug_capture_persistence_enabled, is_display_capture_kind, CaptureConfig, LaunchMode,
    ObsTarget, EXPECTED_OBS_VERSION, EXPECTED_OBS_WEBSOCKET_VERSION,
};
use gegenschlag_engine::capture::error::{CaptureError, CaptureResult};
use gegenschlag_engine::capture::guard::{run_guard, GuardReport};
use gegenschlag_engine::capture::lifecycle::{
    AutoAction, CaptureAutoLifecycle, CaptureAutoStatus, CaptureLifecycleMetadata,
    CaptureMatchSignal, CaptureOrigin, LifecycleObservation,
};
use gegenschlag_engine::capture::obs::{
    CaptureProvider, ObsCaptureProvider, ProvisionRequest, ScreenshotRequest,
};
use gegenschlag_engine::capture::store::{image_dimensions, CaptureStore, PendingFrame};
use gegenschlag_engine::core::capture::{
    correlate_frame, CaptureTrigger, FrameRecord, GsiFrameSample,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

/// Maximum GSI timestamp samples retained in memory for live correlation.
pub const MAX_GSI_SAMPLES: usize = 600;
/// Minimum spacing between transition-triggered captures.
const MIN_TRANSITION_SPACING_MS: u64 = 250;
/// Warning throttle window per code.
const WARNING_THROTTLE_MS: u64 = 5_000;
/// Poll interval for automatic GSI capture lifecycle evaluation.
const AUTO_LIFECYCLE_TICK_MS: u64 = 250;

fn lock_mutex<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Capture worker state label.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaptureState {
    /// Configured but not started.
    Idle,
    /// Launching/connecting/provisioning.
    Starting,
    /// Running and connected to OBS.
    Running,
    /// Stopping.
    Stopping,
    /// Stopped cleanly.
    Stopped,
    /// Error state (last error recorded).
    Error,
    /// Refused by clean-game/safety preflight.
    Blocked,
}

/// Nonfatal capture status warning.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatusWarning {
    /// Stable warning code.
    pub code: String,
    /// Human-readable message.
    pub message: String,
}

/// Explicit safety metadata for the capture path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSafetyStatus {
    /// Only display-capture OBS source kinds are allowed.
    pub display_capture_only: bool,
    /// No game process injection/hooking/memory access is used.
    pub game_injection: bool,
    /// No HLAE integration/launch flags are used.
    pub hlae_integration: bool,
    /// Best-effort HLAE process/module preflight (not an anti-cheat guarantee).
    pub hlae_guard_best_effort: bool,
}

/// Capture status object exposed via `capture.status`, `capture.status` events
/// and `engine.status.capture` (never contains the WebSocket password).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatus {
    /// Provider identifier (`obs-websocket-v5`).
    pub provider: String,
    /// Current state.
    pub state: CaptureState,
    /// Timed capture loop running.
    pub running: bool,
    /// OBS WebSocket connected/provisioned.
    pub connected: bool,
    /// Launch mode.
    pub launch_mode: LaunchMode,
    /// Capture method label.
    pub capture_method: String,
    /// Safety metadata.
    pub safety: CaptureSafetyStatus,
    /// Resolved or configured OBS executable (managed mode).
    pub obs_executable: Option<String>,
    /// Whether OBS is observed running/managed.
    pub obs_running: bool,
    /// OBS Studio version reported by `GetVersion`.
    pub obs_version: Option<String>,
    /// obs-websocket version reported by `GetVersion`.
    pub obs_web_socket_version: Option<String>,
    /// Loopback WebSocket endpoint.
    pub obs_web_socket_endpoint: String,
    /// Private OBS profile name.
    pub profile_name: String,
    /// Private OBS scene collection name.
    pub collection_name: String,
    /// OBS scene name.
    pub scene_name: String,
    /// OBS capture source name.
    pub source_name: String,
    /// Effective/observed display-capture source kind.
    pub source_kind: String,
    /// Display/monitor index targeted.
    pub display_index: u32,
    /// Selected display label if available.
    pub display_selected: Option<String>,
    /// Timed capture interval.
    pub interval_ms: u64,
    /// Image format.
    pub image_format: String,
    /// Optional scaled image width.
    pub image_width: Option<u32>,
    /// Optional compression quality.
    pub image_compression_quality: Option<i32>,
    /// Per-session frame retention cap.
    pub max_frames: usize,
    /// Explicit skew tolerance.
    pub skew_tolerance_ms: u64,
    /// Capture on GSI transitions.
    pub capture_on_transitions: bool,
    /// Require clean-game preflight.
    pub require_clean_game: bool,
    /// Latest guard report.
    pub guard: GuardReport,
    /// Current/active GSI session id at last capture/update.
    pub session_id: Option<String>,
    /// Frames captured since worker start.
    pub frames_captured: u64,
    /// Frames evicted by retention.
    pub frames_evicted: u64,
    /// Timed/transition captures skipped (e.g. no session/spacing).
    pub frames_skipped: u64,
    /// Most recent captured frame record.
    pub last_frame: Option<FrameRecord>,
    /// Most recent error message.
    pub last_error: Option<String>,
    /// GSI-driven automatic capture lifecycle state/status.
    pub auto: CaptureAutoStatus,
    /// Nonfatal warnings.
    pub warnings: Vec<CaptureStatusWarning>,
}

fn set_warning(warnings: &mut Vec<CaptureStatusWarning>, code: &str, message: &str) {
    if let Some(existing) = warnings.iter_mut().find(|w| w.code == code) {
        existing.message = message.to_string();
    } else {
        warnings.push(CaptureStatusWarning {
            code: code.to_string(),
            message: message.to_string(),
        });
    }
}

fn remove_warning(warnings: &mut Vec<CaptureStatusWarning>, code: &str) {
    warnings.retain(|w| w.code != code);
}

fn base_status(
    config: &CaptureConfig,
    data_dir: &std::path::Path,
    guard: GuardReport,
) -> CaptureStatus {
    let target = ObsTarget::host();
    let resolved_executable =
        gegenschlag_engine::capture::config::resolve_obs_executable(config, data_dir, target);
    let auto = CaptureAutoLifecycle::new(config.auto_start, config.auto_stop_grace_ms).status();
    CaptureStatus {
        provider: "obs-websocket-v5".to_string(),
        state: CaptureState::Idle,
        running: false,
        connected: false,
        launch_mode: config.launch_mode,
        capture_method: "obs-display-capture".to_string(),
        safety: CaptureSafetyStatus {
            display_capture_only: true,
            game_injection: false,
            hlae_integration: false,
            hlae_guard_best_effort: true,
        },
        obs_executable: config
            .obs_executable
            .as_ref()
            .map(|p| p.to_string_lossy().to_string())
            .or_else(|| resolved_executable.map(|p| p.to_string_lossy().to_string())),
        obs_running: false,
        obs_version: None,
        obs_web_socket_version: None,
        obs_web_socket_endpoint: format!("ws://127.0.0.1:{}", config.obs_web_socket_port),
        profile_name: config.profile_name.clone(),
        collection_name: config.collection_name.clone(),
        scene_name: config.scene_name.clone(),
        source_name: config.source_name.clone(),
        source_kind: config.effective_source_kind(target),
        display_index: config.display_index,
        display_selected: None,
        interval_ms: config.interval_ms,
        image_format: config.image_format.to_ascii_lowercase(),
        image_width: config.image_width,
        image_compression_quality: config.image_compression_quality,
        max_frames: config.max_frames,
        skew_tolerance_ms: config.skew_tolerance_ms,
        capture_on_transitions: config.capture_on_transitions,
        require_clean_game: config.require_clean_game,
        guard,
        session_id: None,
        frames_captured: 0,
        frames_evicted: 0,
        frames_skipped: 0,
        last_frame: None,
        last_error: None,
        auto,
        warnings: Vec::new(),
    }
}

fn apply_config_to_status(
    status: &mut CaptureStatus,
    config: &CaptureConfig,
    data_dir: &std::path::Path,
    guard: GuardReport,
) {
    let target = ObsTarget::host();
    status.launch_mode = config.launch_mode;
    status.obs_executable = config
        .obs_executable
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .or_else(|| {
            gegenschlag_engine::capture::config::resolve_obs_executable(config, data_dir, target)
                .map(|p| p.to_string_lossy().to_string())
        });
    status.obs_web_socket_endpoint = format!("ws://127.0.0.1:{}", config.obs_web_socket_port);
    status.profile_name = config.profile_name.clone();
    status.collection_name = config.collection_name.clone();
    status.scene_name = config.scene_name.clone();
    status.source_name = config.source_name.clone();
    status.source_kind = config.effective_source_kind(target);
    status.display_index = config.display_index;
    status.interval_ms = config.interval_ms;
    status.image_format = config.image_format.to_ascii_lowercase();
    status.image_width = config.image_width;
    status.image_compression_quality = config.image_compression_quality;
    status.max_frames = config.max_frames;
    status.skew_tolerance_ms = config.skew_tolerance_ms;
    status.capture_on_transitions = config.capture_on_transitions;
    status.require_clean_game = config.require_clean_game;
    status.guard = guard;
}

/// In-memory GSI payload timestamp context shared with the capture worker.
#[derive(Clone, Debug, Default)]
pub struct CaptureGsiContext {
    /// Active session id.
    pub session_id: Option<String>,
    /// Recent accepted payload samples (oldest first, bounded).
    pub samples: VecDeque<GsiFrameSample>,
    /// Latest GSI match lifecycle signal.
    pub match_signal: Option<CaptureMatchSignal>,
}

impl CaptureGsiContext {
    /// Switch active session (clears samples on change).
    pub fn set_session(&mut self, session_id: Option<String>) {
        if self.session_id != session_id {
            self.session_id = session_id;
            self.samples.clear();
            self.match_signal = None;
        }
    }

    /// Set the latest GSI match lifecycle signal.
    pub fn set_match_signal(&mut self, signal: CaptureMatchSignal) {
        self.match_signal = Some(signal);
    }

    /// Snapshot latest match signal.
    pub fn match_signal_snapshot(&self) -> Option<CaptureMatchSignal> {
        self.match_signal.clone()
    }

    /// Append a payload sample, keeping the ring bounded.
    pub fn push_sample(&mut self, sample: GsiFrameSample) {
        self.samples.push_back(sample);
        while self.samples.len() > MAX_GSI_SAMPLES {
            self.samples.pop_front();
        }
    }

    /// Snapshot current session id and samples.
    pub fn snapshot(&self) -> (Option<String>, Vec<GsiFrameSample>) {
        (
            self.session_id.clone(),
            self.samples.iter().cloned().collect(),
        )
    }
}

/// Async event sent from the capture worker to the engine loop.
#[derive(Clone, Debug)]
pub enum CaptureEvent {
    /// Status changed (start/stop/configure/error).
    Status(Box<CaptureStatus>),
    /// One frame was captured and persisted.
    Frame(Box<FrameRecord>),
    /// Nonfatal capture warning.
    Warning {
        /// Stable warning code.
        code: String,
        /// Message.
        message: String,
    },
}

enum CaptureCommand {
    Configure {
        config: CaptureConfig,
        respond: oneshot::Sender<CaptureResult<CaptureStatus>>,
    },
    Start {
        request: ProvisionRequest,
        respond: oneshot::Sender<CaptureResult<CaptureStatus>>,
    },
    Stop {
        respond: oneshot::Sender<CaptureResult<CaptureStatus>>,
    },
    Screenshot {
        respond: oneshot::Sender<CaptureResult<FrameRecord>>,
    },
    Shutdown {
        respond: oneshot::Sender<()>,
    },
}

/// Handle owned by the engine to control/query the capture worker.
pub struct CaptureHandle {
    command_tx: mpsc::Sender<CaptureCommand>,
    event_rx: Option<mpsc::Receiver<CaptureEvent>>,
    status: Arc<Mutex<CaptureStatus>>,
    context: Arc<Mutex<CaptureGsiContext>>,
    transition_tx: mpsc::Sender<()>,
    join: Option<tokio::task::JoinHandle<()>>,
}

impl CaptureHandle {
    /// Spawn the capture worker (idle until started/configured).
    pub fn spawn(data_dir: PathBuf, config: CaptureConfig) -> Self {
        let guard = run_guard(config.require_clean_game);
        let status = Arc::new(Mutex::new(base_status(&config, &data_dir, guard)));
        let context = Arc::new(Mutex::new(CaptureGsiContext::default()));
        let (command_tx, command_rx) = mpsc::channel(32);
        let (event_tx, event_rx) = mpsc::channel(128);
        let (transition_tx, transition_rx) = mpsc::channel(16);
        let lifecycle = CaptureAutoLifecycle::new(config.auto_start, config.auto_stop_grace_ms);
        let worker = CaptureWorker {
            data_dir: data_dir.clone(),
            config: config.clone(),
            provider: Box::new(ObsCaptureProvider::new(data_dir.clone())),
            store: CaptureStore::new(data_dir),
            status: status.clone(),
            context: context.clone(),
            events: event_tx,
            running: false,
            connected: false,
            provisioned: None,
            next_tick: None,
            last_capture_at_ms: None,
            warn_last_ms: HashMap::new(),
            lifecycle,
            lifecycle_metadata: None,
        };
        let join = tokio::spawn(async move {
            worker.run(command_rx, transition_rx).await;
        });
        Self {
            command_tx,
            event_rx: Some(event_rx),
            status,
            context,
            transition_tx,
            join: Some(join),
        }
    }

    /// Take the event receiver (once) for forwarding into the protocol loop.
    pub fn take_event_rx(&mut self) -> Option<mpsc::Receiver<CaptureEvent>> {
        self.event_rx.take()
    }

    /// Current status snapshot.
    pub fn status(&self) -> CaptureStatus {
        lock_mutex(&self.status).clone()
    }

    /// Publish a newly accepted GSI payload sample for live correlation and
    /// match lifecycle evaluation.
    pub fn update_gsi_sample(
        &self,
        session_id: &str,
        sample: GsiFrameSample,
        signal: CaptureMatchSignal,
    ) {
        let mut context = lock_mutex(&self.context);
        context.set_session(Some(session_id.to_string()));
        context.push_sample(sample);
        context.set_match_signal(signal);
    }

    /// Notify the worker of a GSI round/phase/bomb transition (best effort).
    pub fn notify_transition(&self) {
        let _ = self.transition_tx.try_send(());
    }

    async fn send_command_timeout(
        &self,
        build: impl FnOnce(oneshot::Sender<CaptureResult<CaptureStatus>>) -> CaptureCommand,
        timeout: Duration,
    ) -> CaptureResult<CaptureStatus> {
        let (tx, rx) = oneshot::channel();
        let cmd = build(tx);
        self.command_tx
            .send(cmd)
            .await
            .map_err(|_| CaptureError::ObsProtocol("capture worker unavailable".to_string()))?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CaptureError::ObsProtocol(
                "capture worker dropped response".to_string(),
            )),
            Err(_) => Err(CaptureError::ObsProtocol(
                "capture worker command timed out".to_string(),
            )),
        }
    }

    /// Configure (requires stopped capture).
    pub async fn configure(&self, config: CaptureConfig) -> CaptureResult<CaptureStatus> {
        self.send_command_timeout(
            move |respond| CaptureCommand::Configure { config, respond },
            Duration::from_secs(10),
        )
        .await
    }

    /// Start capture (launches/connects OBS; runs clean-game guard).
    pub async fn start(&self, request: ProvisionRequest) -> CaptureResult<CaptureStatus> {
        let timeout = Duration::from_millis(request.config.start_timeout_ms.max(5_000) + 5_000);
        self.send_command_timeout(
            move |respond| CaptureCommand::Start { request, respond },
            timeout,
        )
        .await
    }

    /// Stop capture and terminate a managed OBS process.
    pub async fn stop(&self) -> CaptureResult<CaptureStatus> {
        self.send_command_timeout(
            |respond| CaptureCommand::Stop { respond },
            Duration::from_secs(10),
        )
        .await
    }

    /// Capture one on-demand screenshot.
    pub async fn screenshot(&self) -> CaptureResult<FrameRecord> {
        let (tx, rx) = oneshot::channel();
        self.command_tx
            .send(CaptureCommand::Screenshot { respond: tx })
            .await
            .map_err(|_| CaptureError::ObsProtocol("capture worker unavailable".to_string()))?;
        match tokio::time::timeout(Duration::from_secs(20), rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(CaptureError::ObsProtocol(
                "capture worker dropped response".to_string(),
            )),
            Err(_) => Err(CaptureError::ScreenshotFailed(
                "on-demand screenshot timed out".to_string(),
            )),
        }
    }

    /// Stop worker task cleanly (best effort with timeout).
    pub async fn shutdown(&mut self) {
        let (tx, rx) = oneshot::channel();
        if self
            .command_tx
            .send(CaptureCommand::Shutdown { respond: tx })
            .await
            .is_ok()
        {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
        }
        if let Some(join) = self.join.take() {
            if !join.is_finished() {
                join.abort();
            }
        }
    }
}

struct CaptureWorker {
    data_dir: PathBuf,
    config: CaptureConfig,
    provider: Box<dyn CaptureProvider>,
    store: CaptureStore,
    status: Arc<Mutex<CaptureStatus>>,
    context: Arc<Mutex<CaptureGsiContext>>,
    events: mpsc::Sender<CaptureEvent>,
    running: bool,
    connected: bool,
    provisioned: Option<gegenschlag_engine::capture::obs::ProvisionedObs>,
    next_tick: Option<tokio::time::Instant>,
    last_capture_at_ms: Option<u64>,
    warn_last_ms: HashMap<String, u64>,
    lifecycle: CaptureAutoLifecycle,
    lifecycle_metadata: Option<(String, CaptureLifecycleMetadata)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopKind {
    Manual,
    Auto,
}

impl CaptureWorker {
    async fn emit_status(&self) {
        self.sync_auto_status();
        let status = self.status();
        let _ = self
            .events
            .send(CaptureEvent::Status(Box::new(status)))
            .await;
    }

    fn status(&self) -> CaptureStatus {
        lock_mutex(&self.status).clone()
    }

    fn update_status(&self, update: impl FnOnce(&mut CaptureStatus)) {
        let mut status = lock_mutex(&self.status);
        update(&mut status);
    }

    fn sync_auto_status(&self) {
        let auto = self.lifecycle.status();
        self.update_status(|status| status.auto = auto);
    }

    fn persist_lifecycle_metadata(&mut self) {
        let Some((session_id, metadata)) = self.lifecycle_metadata.as_ref() else {
            return;
        };
        if let Err(err) = self.store.write_lifecycle(session_id, metadata) {
            let message = format!("failed to persist capture lifecycle metadata: {err}");
            self.update_status(|status| {
                set_warning(
                    &mut status.warnings,
                    "CAPTURE_LIFECYCLE_METADATA_FAILED",
                    &message,
                );
            });
        }
    }

    fn begin_lifecycle_metadata(&mut self, origin: CaptureOrigin, now_ms: u64) {
        let (session_id, signal) = {
            let context = lock_mutex(&self.context);
            (context.session_id.clone(), context.match_signal.clone())
        };
        let Some(session_id) = session_id else {
            self.lifecycle_metadata = None;
            return;
        };
        let mut metadata = self
            .lifecycle
            .metadata_snapshot(&session_id, origin, now_ms);
        if metadata.map.is_none() {
            if let Some(signal) = signal.as_ref() {
                metadata.map = signal.map.clone();
                metadata.mode = signal.mode.clone();
                metadata.start_phase = signal.map_phase.clone();
                metadata.start_round = signal.round;
            }
        }
        self.lifecycle_metadata = Some((session_id, metadata));
        self.persist_lifecycle_metadata();
    }

    fn observe_first_frame_metadata(&mut self, record: &FrameRecord) {
        let Some((session_id, metadata)) = self.lifecycle_metadata.as_mut() else {
            return;
        };
        if *session_id != record.session_id {
            return;
        }
        if metadata.first_frame_at_ms.is_none() {
            metadata.observe_first_frame(
                record.captured_at_ms,
                record.correlation.map_phase.as_deref(),
            );
            self.persist_lifecycle_metadata();
        }
    }

    fn finish_lifecycle_metadata(
        &mut self,
        manual: bool,
        stop_reason: Option<String>,
        stopped_at_ms: u64,
    ) {
        let Some((session_id, mut metadata)) = self.lifecycle_metadata.take() else {
            return;
        };
        metadata.stopped_at_ms = Some(stopped_at_ms);
        metadata.stop_was_manual = manual;
        if stop_reason.is_some() {
            metadata.stop_reason = stop_reason;
        }
        if let Err(err) = self.store.write_lifecycle(&session_id, &metadata) {
            let message = format!("failed to persist capture lifecycle metadata: {err}");
            self.update_status(|status| {
                set_warning(
                    &mut status.warnings,
                    "CAPTURE_LIFECYCLE_METADATA_FAILED",
                    &message,
                );
            });
        }
    }

    async fn emit_warning(&self, code: &str, message: &str) {
        let _ = self
            .events
            .send(CaptureEvent::Warning {
                code: code.to_string(),
                message: message.to_string(),
            })
            .await;
    }

    async fn run(
        mut self,
        mut command_rx: mpsc::Receiver<CaptureCommand>,
        mut transition_rx: mpsc::Receiver<()>,
    ) {
        let mut auto_tick = tokio::time::interval(Duration::from_millis(AUTO_LIFECYCLE_TICK_MS));
        auto_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let next_tick = self.next_tick;
            let sleep = async move {
                match next_tick {
                    Some(instant) => tokio::time::sleep_until(instant).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                command = command_rx.recv() => {
                    match command {
                        Some(CaptureCommand::Configure { config, respond }) => {
                            let result = self.handle_configure(config).await;
                            let _ = respond.send(result);
                        }
                        Some(CaptureCommand::Start { request, respond }) => {
                            let result = self.handle_start(request, CaptureOrigin::Manual).await;
                            let _ = respond.send(result);
                        }
                        Some(CaptureCommand::Stop { respond }) => {
                            let result = self.handle_stop(StopKind::Manual).await;
                            let _ = respond.send(result);
                        }
                        Some(CaptureCommand::Screenshot { respond }) => {
                            let result = self.handle_manual_screenshot().await;
                            let _ = respond.send(result);
                        }
                        Some(CaptureCommand::Shutdown { respond }) => {
                            let now = gegenschlag_engine::capture::guard::now_ms();
                            self.next_tick = None;
                            let was_active = self.running || self.connected;
                            self.running = false;
                            self.connected = false;
                            let _ = self.provider.stop().await;
                            self.provisioned = None;
                            self.lifecycle.on_shutdown();
                            if was_active {
                                self.finish_lifecycle_metadata(
                                    false,
                                    Some("shutdown".to_string()),
                                    now,
                                );
                            }
                            self.sync_auto_status();
                            self.update_status(|status| {
                                status.state = CaptureState::Stopped;
                                status.running = false;
                                status.connected = false;
                                status.obs_running = false;
                            });
                            let _ = respond.send(());
                            break;
                        }
                        None => break,
                    }
                }
                _ = sleep => {
                    if let Some(instant) = next_tick {
                        let interval = Duration::from_millis(self.config.interval_ms);
                        self.next_tick = Some(instant + interval);
                    }
                    self.handle_timed_capture().await;
                }
                Some(()) = transition_rx.recv() => {
                    self.handle_transition_capture().await;
                }
                _ = auto_tick.tick() => {
                    self.handle_auto_tick().await;
                }
            }
        }
        let _ = self.provider.stop().await;
    }

    async fn handle_auto_tick(&mut self) {
        let now = gegenschlag_engine::capture::guard::now_ms();
        let signal = {
            let context = lock_mutex(&self.context);
            context.match_signal_snapshot()
        };
        let before = self.lifecycle.status();
        let action = self.lifecycle.step(LifecycleObservation {
            now_ms: now,
            signal: signal.as_ref(),
            running: self.running,
            connected: self.connected,
        });
        match action {
            AutoAction::None => {}
            AutoAction::Start { .. } => {
                self.sync_auto_status();
                let request = ProvisionRequest {
                    config: self.config.clone(),
                    data_dir: self.data_dir.clone(),
                };
                let _ = self.handle_start(request, CaptureOrigin::Auto).await;
                return;
            }
            AutoAction::Stop { .. } => {
                self.sync_auto_status();
                let _ = self.handle_stop(StopKind::Auto).await;
                return;
            }
        }
        let after = self.lifecycle.status();
        if before != after {
            self.sync_auto_status();
            self.emit_status().await;
        }
    }

    async fn handle_configure(&mut self, config: CaptureConfig) -> CaptureResult<CaptureStatus> {
        config.validate()?;
        if self.running || self.connected {
            let mut old = self.config.clone();
            old.auto_start = config.auto_start;
            old.auto_stop_grace_ms = config.auto_stop_grace_ms;
            if old != config {
                return Err(CaptureError::InvalidConfig(
                    "stop capture before changing configuration".to_string(),
                ));
            }
            let was_auto = self.lifecycle.origin() == Some(CaptureOrigin::Auto);
            let disabling_auto = self.config.auto_start && !config.auto_start;
            self.config = config;
            self.lifecycle
                .configure(self.config.auto_start, self.config.auto_stop_grace_ms, true);
            self.sync_auto_status();
            if disabling_auto && was_auto {
                return self.handle_stop(StopKind::Auto).await;
            }
            self.emit_status().await;
            return Ok(self.status());
        }
        let guard = run_guard(config.require_clean_game);
        self.config = config;
        self.lifecycle.configure(
            self.config.auto_start,
            self.config.auto_stop_grace_ms,
            false,
        );
        self.sync_auto_status();
        self.update_status(|status| {
            apply_config_to_status(status, &self.config, &self.data_dir, guard);
            status.state = CaptureState::Idle;
            status.last_error = None;
            status.warnings.clear();
        });
        self.emit_status().await;
        Ok(self.status())
    }

    async fn handle_start(
        &mut self,
        request: ProvisionRequest,
        origin: CaptureOrigin,
    ) -> CaptureResult<CaptureStatus> {
        let config = request.config.clone();
        if origin == CaptureOrigin::Manual {
            self.lifecycle.on_manual_start_attempt();
        }
        if let Err(err) = config.validate() {
            self.record_start_failure(&err, origin).await;
            return Err(err);
        }
        if !debug_capture_persistence_enabled() {
            self.config = config;
            let err = CaptureError::DebugModeRequired;
            self.record_start_failure(&err, origin).await;
            return Err(err);
        }
        let guard = run_guard(config.require_clean_game);
        self.config = config.clone();
        self.data_dir = request.data_dir.clone();
        self.sync_auto_status();
        self.update_status(|status| {
            apply_config_to_status(status, &config, &self.data_dir, guard.clone());
            status.state = CaptureState::Starting;
            status.running = false;
            status.connected = false;
            status.last_error = None;
            remove_warning(&mut status.warnings, "CAPTURE_HLAE_DETECTED");
        });
        if guard.hlae_detected && config.require_clean_game {
            let message = format!(
                "HLAE appears to be running/injecting ({} marker(s)); close HLAE/clean game and retry",
                guard.detected.len()
            );
            let err = CaptureError::HlaeDetected(Box::new(guard.clone()));
            let now = gegenschlag_engine::capture::guard::now_ms();
            if origin == CaptureOrigin::Auto {
                self.lifecycle
                    .on_auto_start_failed(err.code(), &message, now);
            } else {
                self.lifecycle.on_manual_start_failed(false);
            }
            self.sync_auto_status();
            self.update_status(|status| {
                status.state = CaptureState::Blocked;
                status.running = false;
                status.connected = false;
                status.obs_running = false;
                status.last_error = Some(message.clone());
                set_warning(&mut status.warnings, "CAPTURE_HLAE_DETECTED", &message);
            });
            self.emit_status().await;
            let _ = self.emit_warning("CAPTURE_HLAE_DETECTED", &message).await;
            return Err(err);
        }
        match self.provider.start(&request).await {
            Ok(provisioned) => {
                if !is_display_capture_kind(&provisioned.source_kind) {
                    let _ = self.provider.stop().await;
                    let err = CaptureError::UnsafeSource {
                        name: provisioned.source_name.clone(),
                        kind: provisioned.source_kind.clone(),
                    };
                    self.record_start_failure(&err, origin).await;
                    return Err(err);
                }
                self.provisioned = Some(provisioned.clone());
                self.running = true;
                self.connected = true;
                let delay = if origin == CaptureOrigin::Auto {
                    Duration::ZERO
                } else {
                    Duration::from_millis(config.interval_ms)
                };
                self.next_tick = Some(tokio::time::Instant::now() + delay);
                self.last_capture_at_ms = None;
                self.warn_last_ms.clear();
                let mut version_warnings = Vec::new();
                if provisioned.obs_version != EXPECTED_OBS_VERSION {
                    version_warnings.push((
                        "OBS_VERSION_UNEXPECTED".to_string(),
                        format!(
                            "OBS Studio version {} observed; tested/pinned target is {} (obs-websocket {})",
                            provisioned.obs_version, EXPECTED_OBS_VERSION, EXPECTED_OBS_WEBSOCKET_VERSION
                        ),
                    ));
                } else if provisioned.obs_web_socket_version != EXPECTED_OBS_WEBSOCKET_VERSION {
                    version_warnings.push((
                        "OBS_WEBSOCKET_VERSION_UNEXPECTED".to_string(),
                        format!(
                            "obs-websocket version {} observed; OBS {} bundles {}",
                            provisioned.obs_web_socket_version,
                            EXPECTED_OBS_VERSION,
                            EXPECTED_OBS_WEBSOCKET_VERSION
                        ),
                    ));
                }
                let source_kind = provisioned.source_kind.clone();
                let obs_version = provisioned.obs_version.clone();
                let ws_version = provisioned.obs_web_socket_version.clone();
                let display_selected = provisioned.display_selected.clone();
                let now = gegenschlag_engine::capture::guard::now_ms();
                self.lifecycle.on_started(origin, now);
                self.begin_lifecycle_metadata(origin, now);
                self.sync_auto_status();
                self.update_status(|status| {
                    status.state = CaptureState::Running;
                    status.running = true;
                    status.connected = true;
                    status.obs_running = true;
                    status.obs_version = Some(obs_version);
                    status.obs_web_socket_version = Some(ws_version);
                    status.source_kind = source_kind;
                    status.display_selected = display_selected;
                    status.last_error = None;
                    status.guard = guard;
                    status.warnings.clear();
                    for (code, message) in &version_warnings {
                        set_warning(&mut status.warnings, code, message);
                    }
                });
                self.emit_status().await;
                for (code, message) in version_warnings {
                    self.emit_warning(&code, &message).await;
                }
                Ok(self.status())
            }
            Err(err) => {
                self.record_start_failure(&err, origin).await;
                Err(err)
            }
        }
    }

    async fn record_start_failure(&mut self, err: &CaptureError, origin: CaptureOrigin) {
        self.running = false;
        self.connected = false;
        self.next_tick = None;
        self.provisioned = None;
        self.lifecycle_metadata = None;
        let now = gegenschlag_engine::capture::guard::now_ms();
        if origin == CaptureOrigin::Auto {
            self.lifecycle
                .on_auto_start_failed(err.code(), &err.to_string(), now);
        } else {
            self.lifecycle.on_manual_start_failed(false);
        }
        self.sync_auto_status();
        self.update_status(|status| {
            status.state = if err.code() == "CAPTURE_HLAE_DETECTED" {
                CaptureState::Blocked
            } else {
                CaptureState::Error
            };
            status.running = false;
            status.connected = false;
            status.obs_running = false;
            status.last_error = Some(err.to_string());
            set_warning(&mut status.warnings, err.code(), &err.to_string());
        });
        self.emit_status().await;
        self.emit_warning(err.code(), &err.to_string()).await;
    }

    async fn handle_stop(&mut self, kind: StopKind) -> CaptureResult<CaptureStatus> {
        let manual = kind == StopKind::Manual;
        let was_active = self.running || self.connected;
        let now = gegenschlag_engine::capture::guard::now_ms();
        self.update_status(|status| {
            status.state = CaptureState::Stopping;
            status.running = false;
        });
        self.next_tick = None;
        self.running = false;
        self.connected = false;
        self.provisioned = None;
        let stop_result = self.provider.stop().await;
        let signal = if manual && was_active {
            let context = lock_mutex(&self.context);
            context.match_signal_snapshot()
        } else {
            None
        };
        match kind {
            StopKind::Manual if was_active => {
                self.lifecycle.on_manual_stopped(signal.as_ref(), now);
            }
            StopKind::Auto => {
                self.lifecycle.on_auto_stopped(now);
            }
            _ => {}
        }
        self.sync_auto_status();
        if was_active {
            let stop_reason = self
                .lifecycle
                .status()
                .stop_reason
                .clone()
                .or_else(|| manual.then(|| "manual_stop".to_string()));
            self.finish_lifecycle_metadata(manual, stop_reason, now);
        }
        self.update_status(|status| {
            status.state = CaptureState::Stopped;
            status.running = false;
            status.connected = false;
            status.obs_running = false;
            if let Err(err) = &stop_result {
                status.last_error = Some(err.to_string());
                set_warning(&mut status.warnings, err.code(), &err.to_string());
            }
        });
        if let Err(err) = &stop_result {
            self.emit_warning(err.code(), &err.to_string()).await;
        }
        self.emit_status().await;
        Ok(self.status())
    }

    async fn handle_manual_screenshot(&mut self) -> CaptureResult<FrameRecord> {
        if !self.running || !self.connected {
            return Err(CaptureError::NotRunning);
        }
        match self.capture_once(CaptureTrigger::Manual).await {
            Ok(record) => Ok(record),
            Err(err) => {
                self.record_capture_error(&err).await;
                Err(err)
            }
        }
    }

    async fn handle_timed_capture(&mut self) {
        if !self.running || !self.connected {
            return;
        }
        let session_id = {
            let context = lock_mutex(&self.context);
            context.session_id.clone()
        };
        if session_id.is_none() {
            self.update_status(|status| {
                status.frames_skipped = status.frames_skipped.saturating_add(1);
            });
            return;
        }
        if let Err(err) = self.capture_once(CaptureTrigger::Timed).await {
            self.record_capture_error(&err).await;
        }
    }

    async fn handle_transition_capture(&mut self) {
        if !self.running || !self.connected || !self.config.capture_on_transitions {
            return;
        }
        let now = gegenschlag_engine::capture::guard::now_ms();
        if let Some(last) = self.last_capture_at_ms {
            if now.saturating_sub(last) < MIN_TRANSITION_SPACING_MS {
                return;
            }
        }
        let has_session = {
            let context = lock_mutex(&self.context);
            context.session_id.is_some()
        };
        if !has_session {
            return;
        }
        if let Err(err) = self.capture_once(CaptureTrigger::Transition).await {
            self.record_capture_error(&err).await;
        }
    }

    async fn record_capture_error(&mut self, err: &CaptureError) {
        let code = err.code().to_string();
        let message = err.to_string();
        let now = gegenschlag_engine::capture::guard::now_ms();
        self.update_status(|status| {
            status.last_error = Some(message.clone());
        });
        let should_warn = self
            .warn_last_ms
            .get(&code)
            .map(|last| now.saturating_sub(*last) >= WARNING_THROTTLE_MS)
            .unwrap_or(true);
        if should_warn {
            self.warn_last_ms.insert(code.clone(), now);
            self.update_status(|status| {
                set_warning(&mut status.warnings, &code, &message);
            });
            self.emit_warning(&code, &message).await;
            self.emit_status().await;
        }
    }

    async fn capture_once(&mut self, trigger: CaptureTrigger) -> CaptureResult<FrameRecord> {
        if !debug_capture_persistence_enabled() {
            return Err(CaptureError::DebugModeRequired);
        }
        let provisioned = self.provisioned.clone().ok_or(CaptureError::NotRunning)?;
        let before = {
            let context = lock_mutex(&self.context);
            context.snapshot()
        };
        let session_before = before.0.clone().ok_or(CaptureError::NoActiveSession)?;
        let request = ScreenshotRequest {
            format: self.config.image_format.to_ascii_lowercase(),
            width: self.config.image_width,
            quality: self.config.image_compression_quality,
        };
        let image = self.provider.screenshot(&request).await?;
        let (width, height) = image_dimensions(&request.format, &image.bytes).ok_or_else(|| {
            CaptureError::ImageInvalid(format!(
                "could not read dimensions from {} screenshot bytes",
                request.format
            ))
        })?;
        let request_latency_ms = image.response_at_ms.saturating_sub(image.requested_at_ms);
        let captured_at_ms = image.requested_at_ms + request_latency_ms / 2;
        let after = {
            let context = lock_mutex(&self.context);
            context.snapshot()
        };
        let (session_id, samples) = if after.0.as_deref() == Some(session_before.as_str()) {
            (session_before, after.1)
        } else {
            // Session changed during the screenshot; attribute the frame to the
            // session active when the capture started and use its sample window.
            (session_before, before.1)
        };
        let correlation = correlate_frame(
            &session_id,
            captured_at_ms,
            &samples,
            self.config.skew_tolerance_ms,
        );
        let pending = PendingFrame {
            captured_at_ms,
            requested_at_ms: image.requested_at_ms,
            response_at_ms: image.response_at_ms,
            request_latency_ms,
            trigger,
            source_name: provisioned.source_name.clone(),
            source_kind: provisioned.source_kind.clone(),
            display_index: self.config.display_index,
            width,
            height,
            format: request.format.clone(),
            quality: self.config.image_compression_quality,
            bytes: image.bytes,
            correlation,
        };
        let stored = self
            .store
            .store_frame(&session_id, self.config.max_frames, pending)?;
        let now = gegenschlag_engine::capture::guard::now_ms();
        self.last_capture_at_ms = Some(now);
        let record = stored.record.clone();
        let evicted = stored.evicted_frame_ids.len() as u64;
        let recovered = stored.manifest_recovered;
        self.observe_first_frame_metadata(&record);
        self.update_status(|status| {
            status.session_id = Some(session_id.clone());
            status.frames_captured = status.frames_captured.saturating_add(1);
            status.frames_evicted = status.frames_evicted.saturating_add(evicted);
            status.last_frame = Some(record.clone());
            status.last_error = None;
        });
        let _ = self
            .events
            .send(CaptureEvent::Frame(Box::new(record.clone())))
            .await;
        if recovered {
            let message = "corrupt capture manifest was quarantined and reset";
            self.update_status(|status| {
                set_warning(&mut status.warnings, "CAPTURE_MANIFEST_RECOVERED", message);
            });
            let _ = self
                .emit_warning("CAPTURE_MANIFEST_RECOVERED", message)
                .await;
        }
        Ok(record)
    }
}

/// Parameters for `capture.configure` (all optional; password is write-only).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureConfigureParams {
    /// Managed vs existing OBS.
    #[serde(default)]
    pub launch_mode: Option<LaunchMode>,
    /// OBS executable path (empty string clears to auto-discovery).
    #[serde(default)]
    pub obs_executable: Option<PathBuf>,
    /// Local OBS WebSocket port.
    #[serde(default)]
    pub obs_web_socket_port: Option<u16>,
    /// OBS WebSocket password (write-only; never echoed/logged).
    #[serde(default)]
    pub web_socket_password: Option<String>,
    /// Private OBS profile name.
    #[serde(default)]
    pub profile_name: Option<String>,
    /// Private OBS scene collection name.
    #[serde(default)]
    pub collection_name: Option<String>,
    /// OBS scene name.
    #[serde(default)]
    pub scene_name: Option<String>,
    /// OBS display-capture source name.
    #[serde(default)]
    pub source_name: Option<String>,
    /// Display-capture source kind (empty string clears to platform default).
    #[serde(default)]
    pub source_kind: Option<String>,
    /// Display/monitor index.
    #[serde(default)]
    pub display_index: Option<u32>,
    /// Timed interval ms.
    #[serde(default)]
    pub interval_ms: Option<u64>,
    /// Capture on GSI transitions.
    #[serde(default)]
    pub capture_on_transitions: Option<bool>,
    /// Image format.
    #[serde(default)]
    pub image_format: Option<String>,
    /// Image width (`0` clears to full source resolution).
    #[serde(default)]
    pub image_width: Option<u32>,
    /// Compression quality.
    #[serde(default)]
    pub image_compression_quality: Option<i32>,
    /// Per-session max frames.
    #[serde(default)]
    pub max_frames: Option<usize>,
    /// Skew tolerance ms.
    #[serde(default)]
    pub skew_tolerance_ms: Option<u64>,
    /// Require clean-game preflight.
    #[serde(default)]
    pub require_clean_game: Option<bool>,
    /// OBS WebSocket request timeout ms.
    #[serde(default)]
    pub request_timeout_ms: Option<u64>,
    /// OBS start timeout ms.
    #[serde(default)]
    pub start_timeout_ms: Option<u64>,
    /// Explicit opt-in GSI-driven automatic capture lifecycle.
    #[serde(default)]
    pub auto_start: Option<bool>,
    /// Post-gameover grace duration for automatic stop.
    #[serde(default)]
    pub auto_stop_grace_ms: Option<u64>,
}

impl CaptureConfigureParams {
    /// Apply this parameter patch onto a copy of the existing config.
    pub fn apply(self, mut config: CaptureConfig) -> CaptureResult<CaptureConfig> {
        if let Some(value) = self.launch_mode {
            config.launch_mode = value;
        }
        if let Some(path) = self.obs_executable {
            config.obs_executable = if path.as_os_str().is_empty() {
                None
            } else {
                Some(path)
            };
        }
        if let Some(value) = self.obs_web_socket_port {
            config.obs_web_socket_port = value;
        }
        if let Some(password) = self.web_socket_password {
            if password.is_empty() {
                return Err(CaptureError::InvalidConfig(
                    "webSocketPassword must not be empty".to_string(),
                ));
            }
            config.web_socket_password = password;
        }
        if let Some(value) = self.profile_name {
            config.profile_name = value;
        }
        if let Some(value) = self.collection_name {
            config.collection_name = value;
        }
        if let Some(value) = self.scene_name {
            config.scene_name = value;
        }
        if let Some(value) = self.source_name {
            config.source_name = value;
        }
        if let Some(kind) = self.source_kind {
            config.source_kind = if kind.trim().is_empty() {
                None
            } else {
                Some(kind)
            };
        }
        if let Some(value) = self.display_index {
            config.display_index = value;
        }
        if let Some(value) = self.interval_ms {
            config.interval_ms = value;
        }
        if let Some(value) = self.capture_on_transitions {
            config.capture_on_transitions = value;
        }
        if let Some(format) = self.image_format {
            config.image_format = format.trim().to_ascii_lowercase();
        }
        if let Some(width) = self.image_width {
            config.image_width = if width == 0 { None } else { Some(width) };
        }
        if let Some(quality) = self.image_compression_quality {
            config.image_compression_quality = Some(quality);
        }
        if let Some(value) = self.max_frames {
            config.max_frames = value;
        }
        if let Some(value) = self.skew_tolerance_ms {
            config.skew_tolerance_ms = value;
        }
        if let Some(value) = self.require_clean_game {
            config.require_clean_game = value;
        }
        if let Some(value) = self.request_timeout_ms {
            config.request_timeout_ms = value;
        }
        if let Some(value) = self.start_timeout_ms {
            config.start_timeout_ms = value;
        }
        if let Some(value) = self.auto_start {
            config.auto_start = value;
        }
        if let Some(value) = self.auto_stop_grace_ms {
            config.auto_stop_grace_ms = value;
        }
        config.format = gegenschlag_engine::capture::config::CAPTURE_CONFIG_FORMAT;
        config.validate()?;
        Ok(config)
    }
}

/// Convert a capture error to a protocol error object.
pub fn capture_error_to_protocol(err: &CaptureError) -> crate::protocol::ProtocolError {
    crate::protocol::ProtocolError::new(err.code(), err.to_string(), err.details())
}

/// Build the `capture.preflight` protocol result.
pub fn preflight_result(config: &CaptureConfig, data_dir: &std::path::Path) -> Value {
    let guard = run_guard(config.require_clean_game);
    let target = ObsTarget::host();
    let resolved_exe =
        gegenschlag_engine::capture::config::resolve_obs_executable(config, data_dir, target);
    let (config_root, launch_plan_error) = match config.launch_mode {
        LaunchMode::Managed => match &resolved_exe {
            Some(exe) => match gegenschlag_engine::capture::build_launch_plan_for(
                target,
                config,
                data_dir,
                exe,
            ) {
                Ok(plan) => (
                    Some(plan.config_root.to_string_lossy().to_string()),
                    None,
                ),
                Err(err) => (None, Some(err.to_string())),
            },
            None => (
                None,
                Some(format!(
                    "OBS executable not found; configure obsExecutable or GEGENSCHLAG_OBS_EXE (expected OBS Studio {})",
                    EXPECTED_OBS_VERSION
                )),
            ),
        },
        LaunchMode::Existing => (None, None),
    };
    json!({
        "cleanGame": guard.clean_game,
        "hlaeDetected": guard.hlae_detected,
        "requireCleanGame": guard.require_clean_game,
        "checkedAtMs": guard.checked_at_ms,
        "method": guard.method,
        "bestEffort": true,
        "detected": guard.detected,
        "warnings": guard.warnings,
        "limitations": guard.limitations,
        "launchMode": config.launch_mode,
        "obsExecutable": resolved_exe.map(|p| p.to_string_lossy().to_string()),
        "obsConfigRoot": config_root,
        "launchPlanError": launch_plan_error,
        "webSocketEndpoint": format!("ws://127.0.0.1:{}", config.obs_web_socket_port),
        "config": config.sanitized_summary(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture_sample(seq: u64, received_at_ms: u64) -> GsiFrameSample {
        GsiFrameSample {
            seq,
            received_at_ms,
            map: Some("de_dust2".to_string()),
            round: Some(5),
            round_phase: Some("live".to_string()),
            map_phase: Some("live".to_string()),
            bomb: None,
            ct_score: Some(3),
            t_score: Some(1),
            player_activity: Some("playing".to_string()),
            map_removed: false,
        }
    }

    #[test]
    fn gsi_context_clears_on_session_change_and_bounds() {
        let mut context = CaptureGsiContext::default();
        context.set_session(Some("s1".to_string()));
        for seq in 1..=(MAX_GSI_SAMPLES as u64 + 5) {
            context.push_sample(capture_sample(seq, 1000 + seq));
        }
        let (session, samples) = context.snapshot();
        assert_eq!(session.as_deref(), Some("s1"));
        assert_eq!(samples.len(), MAX_GSI_SAMPLES);
        assert_eq!(samples.first().unwrap().seq, 6);
        context.set_session(Some("s2".to_string()));
        let (session, samples) = context.snapshot();
        assert_eq!(session.as_deref(), Some("s2"));
        assert!(samples.is_empty());
    }

    #[test]
    fn capture_snapshot_maps_frames_causally_with_context_intervals() {
        let mut context = CaptureGsiContext::default();
        context.set_session(Some("s1".to_string()));
        context.push_sample(capture_sample(1, 1000));
        context.push_sample(capture_sample(2, 1100));
        let mut next_round = capture_sample(3, 1600);
        next_round.round = Some(6);
        next_round.round_phase = Some("freezetime".to_string());
        context.push_sample(next_round);
        let (session, samples) = context.snapshot();
        let session = session.unwrap();
        let corr = correlate_frame(&session, 1650, &samples, 250);
        assert_eq!(corr.payload_seq, Some(3));
        assert_eq!(corr.round, Some(6));
        assert_eq!(corr.round_phase.as_deref(), Some("freezetime"));
        assert_eq!(corr.context_id.as_deref(), Some("ctx-3"));
        assert_eq!(corr.anchor_age_ms, Some(50));
        assert!(corr.boundary_ambiguous);
        assert_eq!(corr.alternatives.len(), 1);
        assert_eq!(corr.alternatives[0].round, Some(5));
        assert_eq!(
            corr.confidence,
            gegenschlag_engine::core::capture::CorrelationConfidence::Medium
        );

        // A frame just before the future transition stays on the old context.
        let corr = correlate_frame(&session, 1599, &samples, 250);
        assert_eq!(corr.payload_seq, Some(2));
        assert_eq!(corr.round, Some(5));
        assert_eq!(corr.context_id.as_deref(), Some("ctx-1"));
        assert!(!corr.boundary_ambiguous);
    }
}
