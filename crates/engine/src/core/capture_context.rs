//! Pure deterministic causal coercion of captured frame timestamps into a GSI
//! state-context timeline.
//!
//! A timeline is built from accepted payload timestamp samples (normally the
//! bounded in-memory history published by the engine). Semantically duplicate
//! payloads collapse into context intervals keyed by map, map phase, effective
//! round, round phase, bomb state and team scores. Mapping is strictly causal:
//! only payloads received at or before `capturedAtMs` are considered, so no
//! future payload can leak into frame metadata or later OCR back-mapping.
//!
//! Carry-forward and engine-like normalization rules are applied here so the
//! pure mapping also behaves correctly for fixture/synthetic samples:
//! - omitted fields carry forward from the prior sample;
//! - bomb state resets on effective-round change and on `over -> freezetime/live`;
//! - `map.phase=gameover` is the effective phase even when the captured
//!   `round.phase` is `freezetime` (CS2 gameover quirk);
//! - menu activity and map-removed flags are preserved/sticky within a session.

use super::capture::{
    no_payload_correlation, CorrelationConfidence, CorrelationFlag, CorrelationQuality,
    GsiContextAlternative, GsiContextRelation, GsiCorrelation, GsiFrameSample,
    DEFAULT_STALE_AFTER_MS,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct NormalizedState {
    map: Option<String>,
    map_phase: Option<String>,
    round: Option<u32>,
    round_phase: Option<String>,
    bomb: Option<String>,
    ct_score: Option<u32>,
    t_score: Option<u32>,
    player_activity: Option<String>,
    map_removed: bool,
}

impl NormalizedState {
    fn signature(&self) -> ContextSignature {
        ContextSignature {
            map: self.map.clone(),
            map_phase: self.map_phase.clone(),
            round: self.round,
            round_phase: self.round_phase.clone(),
            bomb: self.bomb.clone(),
            ct_score: self.ct_score,
            t_score: self.t_score,
        }
    }

    fn effective_phase(&self) -> Option<String> {
        if self.map_phase.as_deref() == Some("gameover") {
            Some("gameover".to_string())
        } else {
            self.round_phase.clone()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ContextSignature {
    map: Option<String>,
    map_phase: Option<String>,
    round: Option<u32>,
    round_phase: Option<String>,
    bomb: Option<String>,
    ct_score: Option<u32>,
    t_score: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NormalizedSample {
    seq: u64,
    received_at_ms: u64,
    state: NormalizedState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ContextInterval {
    context_id: String,
    signature: ContextSignature,
    state: NormalizedState,
    start_seq: u64,
    end_seq: u64,
    start_ms: u64,
    end_ms: u64,
    first_index: usize,
    last_index: usize,
}

/// Collapsed, normalized GSI state-context timeline.
///
/// Construct once from a payload sample slice (or rebuild per frame for small
/// bounded histories); mapping is a pure deterministic function of the samples,
/// `captured_at_ms` and tolerance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GsiContextTimeline {
    samples: Vec<NormalizedSample>,
    intervals: Vec<ContextInterval>,
}

impl Default for GsiContextTimeline {
    fn default() -> Self {
        Self::from_samples(&[])
    }
}

fn normalize_phase(value: Option<&String>) -> Option<String> {
    value
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

fn normalize_bomb(value: Option<&String>) -> Option<String> {
    let normalized = value?.trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized == "none" || normalized == "unknown" {
        None
    } else {
        Some(normalized)
    }
}

impl GsiContextTimeline {
    /// Build a timeline from GSI payload samples. Input order does not matter;
    /// samples are sorted by `(receivedAtMs, seq)` with later receipt and then
    /// higher sequence winning at equal timestamps.
    pub fn from_samples(samples: &[GsiFrameSample]) -> Self {
        let mut sorted: Vec<&GsiFrameSample> = samples.iter().collect();
        sorted.sort_by(|a, b| {
            a.received_at_ms
                .cmp(&b.received_at_ms)
                .then_with(|| a.seq.cmp(&b.seq))
        });
        let mut normalized_samples = Vec::with_capacity(sorted.len());
        let mut intervals: Vec<ContextInterval> = Vec::new();
        let mut state = NormalizedState::default();
        for sample in sorted {
            let prev_round = state.round;
            let prev_round_phase = state.round_phase.clone();
            if let Some(map) = &sample.map {
                if !map.trim().is_empty() {
                    state.map = Some(map.clone());
                }
            }
            if let Some(phase) = normalize_phase(sample.map_phase.as_ref()) {
                state.map_phase = Some(phase);
            }
            if let Some(phase) = normalize_phase(sample.round_phase.as_ref()) {
                state.round_phase = Some(phase);
            }
            let new_round = sample.round.or(state.round);
            let phase_reset = prev_round_phase.as_deref() == Some("over")
                && matches!(
                    state.round_phase.as_deref(),
                    Some("freezetime") | Some("live")
                );
            if new_round != prev_round || phase_reset {
                state.bomb = None;
            }
            state.round = new_round;
            if let Some(bomb) = normalize_bomb(sample.bomb.as_ref()) {
                state.bomb = Some(bomb);
            }
            if let Some(score) = sample.ct_score {
                state.ct_score = Some(score);
            }
            if let Some(score) = sample.t_score {
                state.t_score = Some(score);
            }
            if let Some(activity) = normalize_phase(sample.player_activity.as_ref()) {
                state.player_activity = Some(activity);
            }
            if sample.map_removed {
                state.map_removed = true;
            }
            let index = normalized_samples.len();
            normalized_samples.push(NormalizedSample {
                seq: sample.seq,
                received_at_ms: sample.received_at_ms,
                state: state.clone(),
            });
            let signature = state.signature();
            if let Some(last) = intervals.last_mut() {
                if last.signature == signature {
                    last.end_seq = sample.seq;
                    last.end_ms = sample.received_at_ms;
                    last.last_index = index;
                    continue;
                }
            }
            intervals.push(ContextInterval {
                context_id: format!("ctx-{}", sample.seq),
                signature,
                state: state.clone(),
                start_seq: sample.seq,
                end_seq: sample.seq,
                start_ms: sample.received_at_ms,
                end_ms: sample.received_at_ms,
                first_index: index,
                last_index: index,
            });
        }
        Self {
            samples: normalized_samples,
            intervals,
        }
    }

    /// Number of normalized payload samples in the timeline.
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// Number of collapsed semantic context intervals.
    pub fn interval_count(&self) -> usize {
        self.intervals.len()
    }

    /// Map a captured frame timestamp into the causal GSI context.
    ///
    /// - Anchor: latest sample with `received_at_ms <= captured_at_ms` (tie-break
    ///   by sorted `(receivedAtMs, seq)` order).
    /// - Primary context: the collapsed interval containing that anchor.
    /// - `tolerance_ms`: controls `within_tolerance` freshness and the window
    ///   for attaching the causal previous context as a boundary alternative.
    ///   It never permits future payloads.
    pub fn map_frame(
        &self,
        session_id: &str,
        captured_at_ms: u64,
        tolerance_ms: u64,
    ) -> GsiCorrelation {
        let anchor_count = self
            .samples
            .partition_point(|s| s.received_at_ms <= captured_at_ms);
        if anchor_count == 0 {
            return no_payload_correlation(session_id, tolerance_ms);
        }
        let anchor_index = anchor_count - 1;
        let anchor = &self.samples[anchor_index];
        let interval_pos = self
            .intervals
            .partition_point(|iv| iv.first_index <= anchor_index)
            .saturating_sub(1);
        let interval = &self.intervals[interval_pos];
        let age_ms = captured_at_ms.saturating_sub(anchor.received_at_ms);
        let since_context_start_ms = captured_at_ms.saturating_sub(interval.start_ms);
        let within_tolerance = age_ms <= tolerance_ms;
        let match_quality = if within_tolerance {
            CorrelationQuality::WithinTolerance
        } else {
            CorrelationQuality::OutsideTolerance
        };

        let mut alternatives = Vec::new();
        if interval_pos > 0 && since_context_start_ms <= tolerance_ms {
            let previous = &self.intervals[interval_pos - 1];
            alternatives.push(GsiContextAlternative {
                relation: GsiContextRelation::Previous,
                context_id: previous.context_id.clone(),
                context_start_seq: previous.start_seq,
                context_start_ms: previous.start_ms,
                transition_distance_ms: since_context_start_ms,
                round: previous.state.round,
                round_phase: previous.state.round_phase.clone(),
                map_phase: previous.state.map_phase.clone(),
                gsi_phase: previous.state.effective_phase(),
                bomb: previous.state.bomb.clone(),
                ct_score: previous.state.ct_score,
                t_score: previous.state.t_score,
            });
        }
        let boundary_ambiguous = !alternatives.is_empty();

        let gsi_phase = anchor.state.effective_phase();
        let mut flags = Vec::new();
        let stale = age_ms > DEFAULT_STALE_AFTER_MS;
        if stale {
            flags.push(CorrelationFlag::Stale);
        }
        if boundary_ambiguous {
            flags.push(CorrelationFlag::BoundaryAmbiguous);
        }
        let gameover = anchor.state.map_phase.as_deref() == Some("gameover");
        if gameover {
            flags.push(CorrelationFlag::Gameover);
        }
        if anchor.state.player_activity.as_deref() == Some("menu") {
            flags.push(CorrelationFlag::Menu);
        }
        if anchor.state.map_removed {
            flags.push(CorrelationFlag::MapRemoved);
        }
        let confidence = if gameover {
            CorrelationConfidence::Low
        } else if boundary_ambiguous || stale {
            CorrelationConfidence::Medium
        } else {
            CorrelationConfidence::High
        };

        GsiCorrelation {
            session_id: Some(session_id.to_string()),
            payload_seq: Some(anchor.seq),
            payload_received_at_ms: Some(anchor.received_at_ms),
            delta_ms: Some(age_ms as i64),
            abs_delta_ms: Some(age_ms),
            skew_tolerance_ms: tolerance_ms,
            within_tolerance,
            match_quality,
            round: anchor.state.round,
            round_phase: anchor.state.round_phase.clone(),
            map: anchor.state.map.clone(),
            map_phase: anchor.state.map_phase.clone(),
            context_id: Some(interval.context_id.clone()),
            context_start_seq: Some(interval.start_seq),
            context_start_ms: Some(interval.start_ms),
            anchor_age_ms: Some(age_ms),
            since_context_start_ms: Some(since_context_start_ms),
            gsi_phase,
            bomb: anchor.state.bomb.clone(),
            ct_score: anchor.state.ct_score,
            t_score: anchor.state.t_score,
            confidence,
            flags,
            boundary_ambiguous,
            alternatives,
            assumptions: super::capture::CORRELATION_ASSUMPTIONS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::capture::{correlate_frame, DEFAULT_SKEW_TOLERANCE_MS};

    fn sample(
        seq: u64,
        received_at_ms: u64,
        map_phase: &str,
        round: Option<u32>,
        round_phase: &str,
    ) -> GsiFrameSample {
        GsiFrameSample {
            seq,
            received_at_ms,
            map: Some("de_nuke".to_string()),
            round,
            round_phase: Some(round_phase.to_string()),
            map_phase: Some(map_phase.to_string()),
            bomb: None,
            ct_score: None,
            t_score: None,
            player_activity: None,
            map_removed: false,
        }
    }

    #[test]
    fn causal_mapping_uses_latest_payload_at_or_before_capture_and_ignores_future() {
        let samples = vec![
            sample(1, 1000, "live", Some(5), "live"),
            sample(2, 1200, "live", Some(6), "freezetime"),
        ];
        let timeline = GsiContextTimeline::from_samples(&samples);
        // Future payload at 1200 is closer to 1150 but must not be used.
        let mapping = timeline.map_frame("s", 1150, DEFAULT_SKEW_TOLERANCE_MS);
        assert_eq!(mapping.payload_seq, Some(1));
        assert_eq!(mapping.payload_received_at_ms, Some(1000));
        assert_eq!(mapping.delta_ms, Some(150));
        assert_eq!(mapping.abs_delta_ms, Some(150));
        assert_eq!(mapping.anchor_age_ms, Some(150));
        assert_eq!(mapping.round, Some(5));
        assert_eq!(mapping.round_phase.as_deref(), Some("live"));
        assert!(mapping.within_tolerance);
        assert_eq!(mapping.match_quality, CorrelationQuality::WithinTolerance);
        assert_eq!(mapping.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(mapping.context_start_seq, Some(1));
        assert_eq!(mapping.context_start_ms, Some(1000));
        assert_eq!(mapping.confidence, CorrelationConfidence::High);
        assert!(mapping.alternatives.is_empty());

        // Exactly at the future payload receipt time, it becomes causal.
        let mapping = timeline.map_frame("s", 1200, DEFAULT_SKEW_TOLERANCE_MS);
        assert_eq!(mapping.payload_seq, Some(2));
        assert_eq!(mapping.round, Some(6));
        assert_eq!(mapping.delta_ms, Some(0));

        // Before any sample there is no causal payload even though samples exist.
        let mapping = timeline.map_frame("s", 999, DEFAULT_SKEW_TOLERANCE_MS);
        assert_eq!(mapping.match_quality, CorrelationQuality::NoPayload);
        assert_eq!(mapping.payload_seq, None);
        assert_eq!(mapping.confidence, CorrelationConfidence::None);
        assert_eq!(mapping.context_id, None);
    }

    #[test]
    fn mapping_is_identical_for_prefix_timeline_and_full_timeline() {
        let samples = vec![
            sample(1, 1000, "live", Some(5), "live"),
            sample(2, 1300, "live", Some(5), "live"),
            sample(3, 1600, "live", Some(5), "over"),
            sample(4, 1800, "live", Some(6), "freezetime"),
        ];
        for captured in [1000, 1150, 1300, 1500, 1600, 1750, 1800, 900] {
            let full = GsiContextTimeline::from_samples(&samples).map_frame("s", captured, 250);
            let prefix_len = samples
                .iter()
                .filter(|s| s.received_at_ms <= captured)
                .count();
            let prefix = GsiContextTimeline::from_samples(&samples[..prefix_len])
                .map_frame("s", captured, 250);
            assert_eq!(prefix, full, "captured={captured}");
        }
    }

    #[test]
    fn duplicate_payloads_collapse_into_context_intervals_with_carry_forward() {
        let mut first = sample(1, 1000, "live", Some(5), "live");
        first.bomb = Some("planted".to_string());
        first.ct_score = Some(3);
        first.t_score = Some(1);
        // Payload 2 only updates scores/activity; state signature stays same except score change.
        let mut second = sample(2, 1200, "live", Some(5), "live");
        second.ct_score = Some(3);
        second.t_score = Some(1);
        // Payload 3 omits map/round/phase/bomb/scores but carries everything forward.
        let third = GsiFrameSample {
            seq: 3,
            received_at_ms: 1400,
            map: None,
            round: None,
            round_phase: None,
            map_phase: None,
            bomb: None,
            ct_score: None,
            t_score: None,
            player_activity: Some("playing".to_string()),
            map_removed: false,
        };
        // Payload 4 changes score => new context interval.
        let mut fourth = sample(4, 1600, "live", Some(5), "live");
        fourth.ct_score = Some(3);
        fourth.t_score = Some(2);
        let timeline = GsiContextTimeline::from_samples(&[fourth.clone(), first, second, third]);
        assert_eq!(timeline.sample_count(), 4);
        assert_eq!(timeline.interval_count(), 2);

        let m = timeline.map_frame("s", 1400, 250);
        assert_eq!(m.payload_seq, Some(3));
        assert_eq!(m.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(m.context_start_seq, Some(1));
        assert_eq!(m.context_start_ms, Some(1000));
        assert_eq!(m.since_context_start_ms, Some(400));
        assert_eq!(m.round, Some(5));
        assert_eq!(m.bomb.as_deref(), Some("planted"));
        assert_eq!(m.ct_score, Some(3));
        assert_eq!(m.t_score, Some(1));
        assert_eq!(m.payload_received_at_ms, Some(1400));
        assert_eq!(m.anchor_age_ms, Some(0));
        assert_eq!(m.confidence, CorrelationConfidence::High);

        let m2 = timeline.map_frame("s", 1650, 250);
        assert_eq!(m2.context_id.as_deref(), Some("ctx-4"));
        assert_eq!(m2.context_start_seq, Some(4));
        assert_eq!(m2.t_score, Some(2));
    }

    #[test]
    fn bomb_resets_on_round_change_and_over_to_freezetime() {
        let mut live = sample(1, 1000, "live", Some(13), "live");
        live.bomb = Some("planted".to_string());
        let mut over = sample(2, 1500, "live", Some(13), "over");
        over.bomb = None; // omitted on over payload; carry-forward keeps planted in same round
        let next = sample(3, 2000, "live", Some(14), "freezetime");
        let timeline = GsiContextTimeline::from_samples(&[live, over, next]);
        assert_eq!(timeline.interval_count(), 3);

        let over_map = timeline.map_frame("s", 1600, 250);
        assert_eq!(over_map.round, Some(13));
        assert_eq!(over_map.round_phase.as_deref(), Some("over"));
        assert_eq!(over_map.bomb.as_deref(), Some("planted"));

        let next_map = timeline.map_frame("s", 2100, 250);
        assert_eq!(next_map.round, Some(14));
        assert_eq!(next_map.round_phase.as_deref(), Some("freezetime"));
        assert_eq!(next_map.bomb, None);
    }

    #[test]
    fn gameover_phase_wins_over_freezetime_quirk_and_sets_low_confidence() {
        let gameover = sample(1, 1000, "gameover", Some(14), "freezetime");
        let timeline = GsiContextTimeline::from_samples(&[gameover]);
        let mapping = timeline.map_frame("s", 1100, 250);
        assert_eq!(mapping.map_phase.as_deref(), Some("gameover"));
        assert_eq!(mapping.round_phase.as_deref(), Some("freezetime"));
        assert_eq!(mapping.gsi_phase.as_deref(), Some("gameover"));
        assert!(mapping.flags.contains(&CorrelationFlag::Gameover));
        assert_eq!(mapping.confidence, CorrelationConfidence::Low);
    }

    #[test]
    fn boundary_ambiguity_attaches_only_causal_previous_context_within_tolerance() {
        let samples = vec![
            sample(1, 1000, "live", Some(5), "live"),
            sample(2, 2000, "live", Some(6), "freezetime"),
        ];
        let timeline = GsiContextTimeline::from_samples(&samples);

        // 100ms after transition, tolerance 250ms: primary new context, previous alternative.
        let m = timeline.map_frame("s", 2100, 250);
        assert_eq!(m.context_id.as_deref(), Some("ctx-2"));
        assert_eq!(m.round, Some(6));
        assert!(m.boundary_ambiguous);
        assert!(m.flags.contains(&CorrelationFlag::BoundaryAmbiguous));
        assert_eq!(m.alternatives.len(), 1);
        let alt = &m.alternatives[0];
        assert_eq!(alt.relation, GsiContextRelation::Previous);
        assert_eq!(alt.context_id, "ctx-1");
        assert_eq!(alt.context_start_seq, 1);
        assert_eq!(alt.round, Some(5));
        assert_eq!(alt.round_phase.as_deref(), Some("live"));
        assert_eq!(alt.transition_distance_ms, 100);
        assert_eq!(m.confidence, CorrelationConfidence::Medium);

        // 400ms after transition, tolerance 250ms: no boundary alternative.
        let m = timeline.map_frame("s", 2400, 250);
        assert!(!m.boundary_ambiguous);
        assert!(m.alternatives.is_empty());
        assert_eq!(m.confidence, CorrelationConfidence::High);

        // Before the future transition: primary old context, no look-ahead alternative.
        let m = timeline.map_frame("s", 1950, 250);
        assert_eq!(m.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(m.round, Some(5));
        assert!(!m.boundary_ambiguous);
        assert!(m.alternatives.is_empty());
        assert_eq!(m.confidence, CorrelationConfidence::High);
    }

    #[test]
    fn heartbeat_gap_marks_stale_but_keeps_carry_forward_context_and_refreshes_on_repeat() {
        let samples = vec![
            sample(1, 1000, "live", Some(5), "live"),
            sample(2, 16000, "live", Some(5), "live"),
        ];
        let timeline = GsiContextTimeline::from_samples(&samples);
        assert_eq!(timeline.interval_count(), 1);

        let m = timeline.map_frame("s", 14000, 250);
        assert_eq!(m.payload_seq, Some(1));
        assert_eq!(m.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(m.anchor_age_ms, Some(13000));
        assert!(m.flags.contains(&CorrelationFlag::Stale));
        assert_eq!(m.confidence, CorrelationConfidence::Medium);
        assert!(!m.within_tolerance);
        assert_eq!(m.match_quality, CorrelationQuality::OutsideTolerance);
        assert_eq!(m.round, Some(5));

        // Repeat heartbeat payload refreshes age without starting a new interval.
        let m = timeline.map_frame("s", 16000, 250);
        assert_eq!(m.payload_seq, Some(2));
        assert_eq!(m.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(m.anchor_age_ms, Some(0));
        assert!(!m.flags.contains(&CorrelationFlag::Stale));
        assert_eq!(m.confidence, CorrelationConfidence::High);
    }

    #[test]
    fn menu_and_map_removed_flags_are_sticky_and_preserved() {
        let mut playing = sample(1, 1000, "gameover", Some(14), "freezetime");
        playing.player_activity = Some("playing".to_string());
        let mut menu = sample(2, 2000, "gameover", Some(14), "freezetime");
        menu.player_activity = Some("menu".to_string());
        menu.map_removed = true;
        // Heartbeat after map removal omits all map/round/player fields.
        let heartbeat = GsiFrameSample {
            seq: 3,
            received_at_ms: 3000,
            map: None,
            round: None,
            round_phase: None,
            map_phase: None,
            bomb: None,
            ct_score: None,
            t_score: None,
            player_activity: None,
            map_removed: true,
        };
        let timeline = GsiContextTimeline::from_samples(&[playing, menu, heartbeat]);
        let m = timeline.map_frame("s", 2500, 250);
        assert_eq!(m.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(m.gsi_phase.as_deref(), Some("gameover"));
        assert!(m.flags.contains(&CorrelationFlag::Gameover));
        assert!(m.flags.contains(&CorrelationFlag::Menu));
        assert!(m.flags.contains(&CorrelationFlag::MapRemoved));
        assert_eq!(m.confidence, CorrelationConfidence::Low);

        let m = timeline.map_frame("s", 3100, 250);
        assert_eq!(m.payload_seq, Some(3));
        assert_eq!(m.map.as_deref(), Some("de_nuke"));
        assert_eq!(m.round, Some(14));
        assert_eq!(m.map_phase.as_deref(), Some("gameover"));
        assert!(m.flags.contains(&CorrelationFlag::Menu));
        assert!(m.flags.contains(&CorrelationFlag::MapRemoved));
        assert_eq!(m.confidence, CorrelationConfidence::Low);
    }

    #[test]
    fn correlate_frame_wrapper_is_deterministic_and_tie_breaks_by_seq() {
        let samples = vec![
            sample(1, 1000, "live", Some(5), "live"),
            sample(2, 1000, "live", Some(5), "live"),
        ];
        let first = correlate_frame("s", 1000, &samples, 250);
        let reversed: Vec<GsiFrameSample> = samples.iter().cloned().rev().collect();
        let second = correlate_frame("s", 1000, &reversed, 250);
        assert_eq!(first, second);
        assert_eq!(first.payload_seq, Some(2));
        assert_eq!(first.context_id.as_deref(), Some("ctx-1"));
        assert_eq!(first.context_start_seq, Some(1));
        assert!(!first.boundary_ambiguous);
    }
}
