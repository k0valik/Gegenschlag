//! Pure frame-capture descriptors and GSI<->frame correlation types.
//!
//! No IO, process control or network here: this module only defines the
//! serializable manifest shape and deterministic causal timestamp coercion
//! against already-received GSI payload samples. Actual OBS/display-capture
//! integration lives in `gegenschlag-capture` and the engine runtime.

use serde::{Deserialize, Serialize};

/// Manifest format tag (no backwards-compatibility promise).
pub const FRAME_MANIFEST_FORMAT: u32 = 0;

/// Default maximum causal anchor age considered "within tolerance" for freshness.
pub const DEFAULT_SKEW_TOLERANCE_MS: u64 = 250;

/// Default anchor age after which a frame mapping is flagged `stale` (heartbeat
/// gap awareness; round context may still be valid).
pub const DEFAULT_STALE_AFTER_MS: u64 = 5_000;

/// Default correlation assumptions exposed with every correlation record.
pub const CORRELATION_ASSUMPTIONS: &[&str] = &[
    "frame capturedAtMs is the midpoint of the OBS GetSourceScreenshot request/response timestamps",
    "frame context uses the latest GSI payload received at or before capturedAtMs (strictly causal; no future payloads)",
    "deltaMs/anchorAgeMs = frame.capturedAtMs - gsi.receivedAtMs (non-negative age; frame after payload receipt)",
    "GSI receivedAtMs is the sidecar HTTP listener receipt time; CS2 GSI buffer/throttle can lag game state (for example round.bomb planted)",
    "semantically duplicate payloads collapse into state-context intervals keyed by map/mapPhase/effective round/roundPhase/bomb/scores; payloadSeq is the causal anchor sample",
    "boundaryAmbiguous/alternatives include only causal contexts within skewToleranceMs; confidence is a heuristic, not frame-exact game state",
];

fn is_false(value: &bool) -> bool {
    !*value
}

/// One accepted GSI payload timestamp sample used for frame correlation.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GsiFrameSample {
    /// Session-local payload sequence number.
    pub seq: u64,
    /// Listener receipt timestamp (epoch ms).
    pub received_at_ms: u64,
    /// Map name observed at this payload, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<String>,
    /// Effective normalized round number, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// Round phase string (`freezetime`/`live`/`over`/`unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_phase: Option<String>,
    /// Map phase string (`warmup`/`live`/`intermission`/`gameover`/`unknown`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_phase: Option<String>,
    /// Bomb state string (`planted`/`defused`/`exploded`/`none`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bomb: Option<String>,
    /// CT team score, if observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ct_score: Option<u32>,
    /// T team score, if observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_score: Option<u32>,
    /// Observed player/spectated activity label (`playing`/`menu`/`textinput`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_activity: Option<String>,
    /// True when the raw payload omitted the map block after a map had been seen.
    #[serde(default, skip_serializing_if = "is_false")]
    pub map_removed: bool,
}

/// Why a frame was captured.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTrigger {
    /// Timed periodic low-rate capture.
    #[default]
    Timed,
    /// Explicit on-demand `capture.screenshot` request.
    Manual,
    /// GSI round/phase/bomb transition trigger.
    Transition,
}

impl CaptureTrigger {
    /// Stable string label used in manifests/protocol.
    pub fn as_str(&self) -> &'static str {
        match self {
            CaptureTrigger::Timed => "timed",
            CaptureTrigger::Manual => "manual",
            CaptureTrigger::Transition => "transition",
        }
    }
}

/// Temporal correlation quality label (freshness hint; explicitly avoids false exactness).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationQuality {
    /// Causal anchor payload is within the configured skew tolerance age.
    WithinTolerance,
    /// A causal anchor payload exists but its age exceeds the skew tolerance.
    OutsideTolerance,
    /// No GSI payload sample was available at or before the frame timestamp.
    NoPayload,
}

/// Heuristic confidence in the mapped frame context (not frame-exact state).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationConfidence {
    /// No causal GSI payload/context available.
    #[default]
    None,
    /// Current context, fresh anchor, no transition-boundary ambiguity.
    High,
    /// Stale anchor or transition-boundary ambiguity, but still mapped.
    Medium,
    /// Post-game/gameover context (or otherwise not an active-round mapping).
    Low,
}

/// Explicit flags on a mapped frame context (raw edge cases preserved).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CorrelationFlag {
    /// Causal anchor payload is older than the stale threshold.
    Stale,
    /// Frame lies within tolerance of a causal context transition; alternatives are attached.
    BoundaryAmbiguous,
    /// Mapped context is at `map.phase=gameover`.
    Gameover,
    /// Anchor payload/context observed `player.activity=menu`.
    Menu,
    /// Raw payload omitted the map block after a map had been seen.
    MapRemoved,
}

/// Relation of a boundary alternative to the primary mapped context.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum GsiContextRelation {
    /// The context immediately before the primary context (causal only).
    Previous,
}

/// One causal alternative context attached when the frame lies within tolerance
/// of a context transition. Never contains future/look-ahead payloads.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GsiContextAlternative {
    /// Relationship to the primary context (`previous`).
    pub relation: GsiContextRelation,
    /// Stable context interval id (`ctx-<startSeq>`).
    pub context_id: String,
    /// First payload sequence of the alternative context interval.
    pub context_start_seq: u64,
    /// Receipt timestamp of the first payload in the alternative interval.
    pub context_start_ms: u64,
    /// Time from the alternative -> primary transition to frame capture (ms).
    pub transition_distance_ms: u64,
    /// Effective round number in this alternative context.
    pub round: Option<u32>,
    /// Round phase in this alternative context.
    pub round_phase: Option<String>,
    /// Map phase in this alternative context.
    pub map_phase: Option<String>,
    /// Effective phase (`gameover` when mapPhase is gameover, else roundPhase).
    pub gsi_phase: Option<String>,
    /// Normalized bomb state in this alternative context.
    pub bomb: Option<String>,
    /// CT score in this alternative context.
    pub ct_score: Option<u32>,
    /// T score in this alternative context.
    pub t_score: Option<u32>,
}

/// Deterministic causal mapping of one captured frame to the GSI context at or
/// before `capturedAtMs` (see `core::capture_context::GsiContextTimeline`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GsiCorrelation {
    /// Session id the frame/correlation belongs to.
    pub session_id: Option<String>,
    /// Causal anchor payload sequence (latest received <= capturedAtMs), if any.
    pub payload_seq: Option<u64>,
    /// Causal anchor payload listener receipt timestamp (epoch ms), if any.
    pub payload_received_at_ms: Option<u64>,
    /// Signed delta `capturedAtMs - payloadReceivedAtMs` in ms (non-negative for causal anchors).
    pub delta_ms: Option<i64>,
    /// Absolute delta in ms.
    pub abs_delta_ms: Option<u64>,
    /// Configured skew/boundary tolerance in ms.
    pub skew_tolerance_ms: u64,
    /// Whether `anchorAgeMs <= skewToleranceMs` (freshness hint, not a context-validity gate).
    pub within_tolerance: bool,
    /// Explicit freshness quality classification.
    pub match_quality: CorrelationQuality,
    /// Effective round number from the causal context.
    pub round: Option<u32>,
    /// Round phase from the causal context (`freezetime`/`live`/`over`).
    pub round_phase: Option<String>,
    /// Map name from the causal context.
    pub map: Option<String>,
    /// Map phase from the causal context.
    pub map_phase: Option<String>,
    /// Stable collapsed context interval id (`ctx-<startSeq>`).
    #[serde(default)]
    pub context_id: Option<String>,
    /// First payload sequence of the collapsed context interval.
    #[serde(default)]
    pub context_start_seq: Option<u64>,
    /// Receipt timestamp of the first payload in the collapsed context interval.
    #[serde(default)]
    pub context_start_ms: Option<u64>,
    /// Age of the causal anchor (`capturedAtMs - payloadReceivedAtMs`), ms.
    #[serde(default)]
    pub anchor_age_ms: Option<u64>,
    /// Time since the current context interval started, ms.
    #[serde(default)]
    pub since_context_start_ms: Option<u64>,
    /// Effective phase (`gameover` when mapPhase is gameover, else roundPhase).
    #[serde(default)]
    pub gsi_phase: Option<String>,
    /// Normalized bomb state in the mapped context.
    #[serde(default)]
    pub bomb: Option<String>,
    /// CT team score in the mapped context.
    #[serde(default)]
    pub ct_score: Option<u32>,
    /// T team score in the mapped context.
    #[serde(default)]
    pub t_score: Option<u32>,
    /// Heuristic confidence label for the mapped context.
    #[serde(default)]
    pub confidence: CorrelationConfidence,
    /// Explicit edge-case/quality flags.
    #[serde(default)]
    pub flags: Vec<CorrelationFlag>,
    /// True when `alternatives` is non-empty (near a causal context transition).
    #[serde(default)]
    pub boundary_ambiguous: bool,
    /// Causal alternative contexts within tolerance (never future payloads).
    #[serde(default)]
    pub alternatives: Vec<GsiContextAlternative>,
    /// Assumptions/caveats for interpreting this correlation.
    pub assumptions: Vec<String>,
}

/// Captured image rectangle within the source (full source bounds today).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameRoi {
    /// Left offset in source pixels.
    pub x: u32,
    /// Top offset in source pixels.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// One persisted capture frame record (manifest entry).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameRecord {
    /// Monotonic per-session frame identifier (starts at 1).
    pub frame_id: u64,
    /// Session id the frame belongs to.
    pub session_id: String,
    /// Capture timestamp (epoch ms, midpoint of request/response).
    pub captured_at_ms: u64,
    /// Epoch ms before the OBS screenshot request was sent.
    pub requested_at_ms: u64,
    /// Epoch ms after the OBS screenshot response was received.
    pub response_at_ms: u64,
    /// OBS request/response latency in ms (`responseAtMs - requestedAtMs`).
    pub request_latency_ms: u64,
    /// Trigger that produced this frame.
    pub trigger: CaptureTrigger,
    /// OBS source name used for capture.
    pub source_name: String,
    /// OBS source kind (must be a display-capture kind).
    pub source_kind: String,
    /// Display/monitor index targeted.
    pub display_index: u32,
    /// Captured ROI (full source bounds; future cropping may narrow it).
    pub roi: FrameRoi,
    /// Captured image width in pixels.
    pub width: u32,
    /// Captured image height in pixels.
    pub height: u32,
    /// Image format (`png`/`jpg`/`jpeg`/`bmp`).
    pub format: String,
    /// Image compression quality hint `-1..=100`.
    pub quality: Option<i32>,
    /// Frame file path relative to the session directory.
    pub file_path: String,
    /// Frame file size in bytes.
    pub bytes: u64,
    /// GSI correlation metadata.
    pub correlation: GsiCorrelation,
}

/// Persisted per-session capture manifest (`capture/manifest.json`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FrameManifest {
    /// Format tag (`FRAME_MANIFEST_FORMAT`).
    pub format: u32,
    /// Session id.
    pub session_id: String,
    /// Retained frame records, oldest first.
    pub frames: Vec<FrameRecord>,
}

impl FrameManifest {
    /// Create an empty manifest for a session.
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            format: FRAME_MANIFEST_FORMAT,
            session_id: session_id.into(),
            frames: Vec::new(),
        }
    }
}

/// Deterministically coerce a frame timestamp into the causal GSI context:
/// latest payload received at or before `captured_at_ms`, collapsed into
/// semantic context intervals with carry-forward and engine-like effective
/// round/bomb reset rules. No future payloads are considered.
///
/// Pure convenience wrapper over
/// [`crate::core::capture_context::GsiContextTimeline`].
pub fn correlate_frame(
    session_id: &str,
    captured_at_ms: u64,
    samples: &[GsiFrameSample],
    skew_tolerance_ms: u64,
) -> GsiCorrelation {
    crate::core::capture_context::GsiContextTimeline::from_samples(samples).map_frame(
        session_id,
        captured_at_ms,
        skew_tolerance_ms,
    )
}

/// Empty/no-payload correlation skeleton with assumptions populated.
pub(crate) fn no_payload_correlation(session_id: &str, skew_tolerance_ms: u64) -> GsiCorrelation {
    GsiCorrelation {
        session_id: Some(session_id.to_string()),
        payload_seq: None,
        payload_received_at_ms: None,
        delta_ms: None,
        abs_delta_ms: None,
        skew_tolerance_ms,
        within_tolerance: false,
        match_quality: CorrelationQuality::NoPayload,
        round: None,
        round_phase: None,
        map: None,
        map_phase: None,
        context_id: None,
        context_start_seq: None,
        context_start_ms: None,
        anchor_age_ms: None,
        since_context_start_ms: None,
        gsi_phase: None,
        bomb: None,
        ct_score: None,
        t_score: None,
        confidence: CorrelationConfidence::None,
        flags: Vec::new(),
        boundary_ambiguous: false,
        alternatives: Vec::new(),
        assumptions: CORRELATION_ASSUMPTIONS
            .iter()
            .map(|s| s.to_string())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(seq: u64, received_at_ms: u64) -> GsiFrameSample {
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
    fn correlates_causal_anchor_with_age_and_tolerance() {
        let samples = vec![sample(1, 1000), sample(2, 1100), sample(3, 1300)];
        let corr = correlate_frame("sess", 1115, &samples, 50);
        assert_eq!(corr.payload_seq, Some(2));
        assert_eq!(corr.payload_received_at_ms, Some(1100));
        assert_eq!(corr.delta_ms, Some(15));
        assert_eq!(corr.abs_delta_ms, Some(15));
        assert_eq!(corr.anchor_age_ms, Some(15));
        assert!(corr.within_tolerance);
        assert_eq!(corr.match_quality, CorrelationQuality::WithinTolerance);
        assert_eq!(corr.round, Some(5));
        assert_eq!(corr.gsi_phase.as_deref(), Some("live"));
        assert_eq!(corr.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(corr.context_start_seq, Some(1));
        assert_eq!(corr.context_start_ms, Some(1000));
        assert_eq!(corr.ct_score, Some(3));
        assert_eq!(corr.t_score, Some(1));
        assert_eq!(corr.confidence, CorrelationConfidence::High);
        assert!(corr.flags.is_empty());
        assert!(!corr.assumptions.is_empty());

        // Outside skew tolerance is a freshness label, not a missing mapping.
        let corr = correlate_frame("sess", 1050, &samples, 10);
        assert_eq!(corr.payload_seq, Some(1));
        assert_eq!(corr.abs_delta_ms, Some(50));
        assert!(!corr.within_tolerance);
        assert_eq!(corr.match_quality, CorrelationQuality::OutsideTolerance);
        assert_eq!(corr.context_id.as_deref(), Some("ctx-1"));
    }

    #[test]
    fn correlation_is_strictly_causal_even_when_future_payload_is_closer() {
        let samples = vec![sample(1, 1000), sample(2, 1200)];
        // Future payload at 1200 is 50ms away; causal anchor at 1000 is 150ms away.
        let corr = correlate_frame("sess", 1150, &samples, 200);
        assert_eq!(corr.payload_seq, Some(1));
        assert_eq!(corr.delta_ms, Some(150));
        assert_eq!(corr.abs_delta_ms, Some(150));

        // Only future samples -> no payload; never leaks the future sample.
        let corr = correlate_frame("sess", 900, &samples, 200);
        assert_eq!(corr.match_quality, CorrelationQuality::NoPayload);
        assert_eq!(corr.payload_seq, None);
        assert_eq!(corr.context_id, None);
    }

    #[test]
    fn correlation_without_samples_is_explicit_no_payload() {
        let corr = correlate_frame("sess", 1000, &[], 250);
        assert_eq!(corr.session_id.as_deref(), Some("sess"));
        assert_eq!(corr.match_quality, CorrelationQuality::NoPayload);
        assert_eq!(corr.payload_seq, None);
        assert_eq!(corr.delta_ms, None);
        assert_eq!(corr.anchor_age_ms, None);
        assert_eq!(corr.context_id, None);
        assert_eq!(corr.confidence, CorrelationConfidence::None);
        assert!(corr.flags.is_empty());
        assert!(!corr.within_tolerance);
        assert_eq!(corr.skew_tolerance_ms, 250);
    }

    #[test]
    fn frame_records_serialize_with_camel_case_contract_names() {
        let record = FrameRecord {
            frame_id: 7,
            session_id: "20261225T101500000Z-ab12cd".to_string(),
            captured_at_ms: 1100,
            requested_at_ms: 1090,
            response_at_ms: 1110,
            request_latency_ms: 20,
            trigger: CaptureTrigger::Manual,
            source_name: "GegenschlagDisplay".to_string(),
            source_kind: "monitor_capture".to_string(),
            display_index: 0,
            roi: FrameRoi {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            width: 1920,
            height: 1080,
            format: "png".to_string(),
            quality: Some(80),
            file_path: "capture/frames/frame-00000007.png".to_string(),
            bytes: 1234,
            correlation: correlate_frame(
                "20261225T101500000Z-ab12cd",
                1100,
                &[sample(1, 1090)],
                50,
            ),
        };
        let json = serde_json::to_value(&record).unwrap();
        assert_eq!(json["frameId"], 7);
        assert_eq!(json["capturedAtMs"], 1100);
        assert_eq!(json["trigger"], "manual");
        assert_eq!(json["roi"]["width"], 1920);
        assert_eq!(json["filePath"], "capture/frames/frame-00000007.png");
        assert_eq!(json["correlation"]["payloadSeq"], 1);
        assert_eq!(json["correlation"]["deltaMs"], 10);
        assert_eq!(json["correlation"]["matchQuality"], "within_tolerance");
        assert_eq!(json["correlation"]["contextId"], "ctx-1");
        assert_eq!(json["correlation"]["contextStartSeq"], 1);
        assert_eq!(json["correlation"]["contextStartMs"], 1090);
        assert_eq!(json["correlation"]["anchorAgeMs"], 10);
        assert_eq!(json["correlation"]["sinceContextStartMs"], 10);
        assert_eq!(json["correlation"]["gsiPhase"], "live");
        assert_eq!(json["correlation"]["ctScore"], 3);
        assert_eq!(json["correlation"]["tScore"], 1);
        assert_eq!(json["correlation"]["confidence"], "high");
        assert_eq!(json["correlation"]["flags"], serde_json::json!([]));
        assert_eq!(json["correlation"]["boundaryAmbiguous"], false);
        let manifest = FrameManifest {
            format: FRAME_MANIFEST_FORMAT,
            session_id: record.session_id.clone(),
            frames: vec![record],
        };
        let round: FrameManifest =
            serde_json::from_value(serde_json::to_value(&manifest).unwrap()).unwrap();
        assert_eq!(round, manifest);
        assert_eq!(manifest.format, 0);
    }
}
