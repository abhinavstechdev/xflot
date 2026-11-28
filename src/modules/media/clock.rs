use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStateKind {
    #[default]
    Closed,
    Opened,
    Changing,
    Stopped,
    Playing,
    Paused,
}

/// The immutable anchor distributed to renderers and the AI Bridge.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PlaybackAnchor {
    position_ms: f64,
    at: Option<Instant>,
    duration_ms: u64,
    state: PlaybackStateKind,
    rate: f64,
}

impl PlaybackAnchor {
    pub fn position_ms(self, now: Instant) -> u64 {
        self.position_at(now) as u64
    }

    fn position_at(self, now: Instant) -> f64 {
        let elapsed_ms = self.at.filter(|_| self.is_playing()).map_or(0.0, |at| {
            now.saturating_duration_since(at).as_secs_f64() * 1000.0
        });
        clamp_position(self.position_ms + elapsed_ms * self.rate, self.duration_ms)
    }

    pub fn duration_ms(self) -> u64 {
        self.duration_ms
    }

    pub fn is_playing(self) -> bool {
        self.state == PlaybackStateKind::Playing
    }

    pub fn progress(self, position_ms: u64) -> f32 {
        if self.duration_ms == 0 {
            0.0
        } else {
            position_ms as f32 / self.duration_ms as f32
        }
    }

    pub(crate) fn fixed(position_ms: u64, duration_ms: u64, is_playing: bool) -> Self {
        Self {
            position_ms: position_ms as f64,
            duration_ms,
            state: if is_playing {
                PlaybackStateKind::Playing
            } else {
                PlaybackStateKind::Paused
            },
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct TimelineSnapshot {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub observed_at: Instant,
    // GSMTC UTC time (100 ns ticks since 1601) and its age at observed_at.
    pub source_time: Option<(i64, Duration)>,
}

#[derive(Default)]
pub(super) struct PlaybackClock {
    anchor: PlaybackAnchor,
    generation: u64,
    last_timeline: Option<TimelineSnapshot>,
    source_high_water: Option<i64>,
    last_boundary: Option<Instant>,
    seek: Option<(u64, Instant)>,
}

const SEEK_TOLERANCE_MS: u64 = 750;
const TIMELINE_JITTER_MS: f64 = 1_250.0;

impl PlaybackClock {
    pub fn anchor(&self) -> PlaybackAnchor {
        self.anchor
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn expect_seek(&mut self, position_ms: u64, now: Instant) {
        self.seek = Some((position_ms, now + Duration::from_secs(3)));
    }

    pub fn seek_is_pending(&self) -> bool {
        self.seek.is_some()
    }

    pub fn update(
        &mut self,
        timeline: Option<TimelineSnapshot>,
        state: PlaybackStateKind,
        rate: Option<f64>,
        track_changed: bool,
        now: Instant,
    ) {
        let previous = self.anchor;
        let rate = rate.filter(|rate| rate.is_finite()).unwrap_or(1.0);
        let playing = state == PlaybackStateKind::Playing;
        let state_changed = previous.state != state || previous.rate != rate;
        let position = previous.position_at(now);

        let fresh = timeline.filter(|sample| {
            let ordered = !matches!(
                (sample.source_time, self.source_high_water),
                (Some((stamp, _)), Some(high_water)) if stamp <= high_water
            );
            let different = self.last_timeline.is_none_or(|last| {
                sample.position_ms != last.position_ms || sample.duration_ms != last.duration_ms
            });
            let observed_in_order = self
                .last_timeline
                .is_none_or(|last| sample.observed_at >= last.observed_at);
            let matches_seek = self.seek.is_some_and(|(target, expires)| {
                now <= expires && sample.position_ms.abs_diff(target) <= SEEK_TOLERANCE_MS
            });
            ordered
                && observed_in_order
                && (different || (sample.source_time.is_some() && (matches_seek || track_changed)))
        });

        if let Some(sample) = timeline {
            // Even a duplicate may advance the source high-water mark.
            if let Some((stamp, _)) = sample.source_time {
                self.source_high_water =
                    Some(self.source_high_water.map_or(stamp, |old| old.max(stamp)));
            }
        }

        let next = if let Some(sample) = fresh {
            let source_age_ms = sample
                .source_time
                .map_or(0.0, |(_, age)| age.as_secs_f64() * 1000.0);
            let observed_age_ms = now
                .saturating_duration_since(sample.observed_at)
                .as_secs_f64()
                * 1000.0;
            let projected = clamp_position(
                sample.position_ms as f64
                    + if playing {
                        (source_age_ms + observed_age_ms) * rate
                    } else {
                        0.0
                    },
                sample.duration_ms,
            );
            let seek_confirmed = self.seek.is_some_and(|(target, expires)| {
                now <= expires && sample.position_ms.abs_diff(target) <= SEEK_TOLERANCE_MS
            });
            let source_reversed = self.last_timeline.is_some_and(|last| {
                sample.source_time.is_some()
                    && rate >= 0.0
                    && last.position_ms.saturating_sub(sample.position_ms) >= 250
            });
            let discontinuity = self.last_timeline.is_none_or(|last| {
                let elapsed_ms = match (last.source_time, sample.source_time) {
                    (Some((old, _)), Some((new, _))) => (new - old) as f64 / 10_000.0,
                    _ => {
                        sample
                            .observed_at
                            .saturating_duration_since(last.observed_at)
                            .as_secs_f64()
                            * 1000.0
                    }
                };
                let expected = clamp_position(
                    last.position_ms as f64 + elapsed_ms * rate,
                    last.duration_ms,
                );
                let delta = sample.position_ms as f64 - expected;
                delta.abs() > TIMELINE_JITTER_MS
            });
            let boundary = previous.duration_ms != sample.duration_ms
                || (source_reversed && sample.position_ms <= 1_000);
            if boundary {
                self.last_boundary = Some(now);
            }
            self.last_timeline = Some(sample);
            if seek_confirmed || track_changed {
                self.seek = None;
            }

            if track_changed
                || seek_confirmed
                || !playing
                || previous.at.is_none()
                || source_reversed
                || (discontinuity
                    && !state_changed
                    && (position - projected).abs() > TIMELINE_JITTER_MS)
                || boundary
                || projected > position + TIMELINE_JITTER_MS
            {
                anchor(projected, sample.duration_ms, state, rate, now)
            } else if state_changed {
                // A rate or state transition is measured at receipt. Do not use the new
                // rate retroactively on a position stamped under the previous state.
                anchor(position, sample.duration_ms, state, rate, now)
            } else {
                // Normal samples near the estimate are clock jitter. Re-anchoring to
                // them would make the display alternate between native and local time.
                previous
            }
        } else if track_changed {
            self.seek = None;
            // Metadata and timeline events can arrive in either order.
            if self
                .last_boundary
                .take()
                .is_some_and(|at| now.saturating_duration_since(at) <= Duration::from_secs(1))
            {
                if state_changed {
                    anchor(position, previous.duration_ms, state, rate, now)
                } else {
                    previous
                }
            } else {
                PlaybackAnchor {
                    state,
                    rate,
                    ..PlaybackAnchor::default()
                }
            }
        } else if state_changed && previous.at.is_some() {
            anchor(position, previous.duration_ms, state, rate, now)
        } else if state_changed {
            PlaybackAnchor {
                state,
                rate,
                ..previous
            }
        } else {
            previous
        };

        if self.anchor != next {
            self.anchor = next;
            self.generation = self.generation.wrapping_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PlaybackStateKind::{Paused, Playing, Stopped};

    fn stamped(
        t0: Instant,
        position_ms: u64,
        duration_ms: u64,
        source_ms: u64,
        received_ms: u64,
    ) -> TimelineSnapshot {
        TimelineSnapshot {
            position_ms,
            duration_ms,
            observed_at: t0 + Duration::from_millis(received_ms),
            source_time: Some((
                source_ms as i64 * 10_000,
                Duration::from_millis(received_ms - source_ms),
            )),
        }
    }

    #[test]
    fn sparse_chromium_snapshots_do_not_reset_the_anchor() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        clock.update(
            Some(stamped(t0, 57_000, 600_000, 0, 250)),
            Playing,
            None,
            false,
            t0 + Duration::from_millis(250),
        );
        let generation = clock.generation();
        for seconds in 1..=300 {
            let now = t0 + Duration::from_secs(seconds);
            let snapshot = stamped(t0, 57_000, 600_000, 0, seconds * 1000);
            clock.update(Some(snapshot), Playing, Some(1.0), false, now);
            assert_eq!(clock.anchor().position_ms(now), 57_000 + seconds * 1000);
            assert_eq!(clock.generation(), generation);
        }
        // Re-publishing the same raw position under a newer timestamp is still a duplicate.
        let now = t0 + Duration::from_secs(301);
        clock.update(
            Some(stamped(t0, 57_000, 600_000, 301_000, 301_000)),
            Playing,
            None,
            false,
            now,
        );
        assert_eq!(clock.anchor().position_ms(now), 358_000);
        assert_eq!(clock.generation(), generation);
    }

    #[test]
    fn normal_source_jitter_and_out_of_order_snapshots_preserve_progress() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        clock.update(
            Some(stamped(t0, 57_000, 100_000, 0, 100)),
            Playing,
            None,
            false,
            t0 + Duration::from_millis(100),
        );
        let t1 = t0 + Duration::from_secs(3);
        clock.update(
            Some(stamped(t0, 59_600, 100_000, 2_900, 3_000)),
            Playing,
            None,
            false,
            t1,
        );
        clock.update(
            Some(stamped(t0, 12_000, 100_000, 2_000, 3_000)),
            Playing,
            None,
            false,
            t1,
        );
        clock.update(
            Some(stamped(t0, 45_000, 100_000, 2_900, 3_000)),
            Playing,
            None,
            false,
            t1,
        );
        assert_eq!(clock.anchor().position_ms(t1), 60_000);
        assert_eq!(clock.generation(), 1);
    }

    #[test]
    fn pace_changes_pause_resume_and_completion() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        let original = stamped(t0, 10_000, 90_000, 0, 0);
        clock.update(Some(original), Playing, Some(0.5), false, t0);
        let t = |seconds| t0 + Duration::from_secs(seconds);
        assert_eq!(clock.anchor().position_ms(t(4)), 12_000);
        clock.update(Some(original), Playing, Some(1.5), false, t(4));
        assert_eq!(clock.anchor().position_ms(t(6)), 15_000);
        clock.update(Some(original), Playing, Some(2.0), false, t(6));
        assert_eq!(clock.anchor().position_ms(t(7)), 17_000);
        clock.update(Some(original), Paused, Some(0.0), false, t(7));
        assert!(!clock.anchor().is_playing());
        assert_eq!(clock.anchor().position_ms(t(37)), 17_000);
        clock.update(Some(original), Playing, Some(1.0), false, t(37));
        assert!(clock.anchor().is_playing());
        assert_eq!(clock.anchor().position_ms(t(38)), 18_000);
        assert_eq!(clock.anchor().position_ms(t(137)), 90_000);
        clock.update(Some(original), Stopped, Some(0.0), false, t(137));
        assert!(!clock.anchor().is_playing());
        assert_eq!(clock.anchor().position_ms(t(197)), 90_000);
    }

    #[test]
    fn deliberate_seeks_restart_and_short_replacement_can_move_backward() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        let t = |ms| t0 + Duration::from_millis(ms);
        for (result, duration, elapsed) in [
            (57_000, 600_000, 0),
            (250_000, 600_000, 2000),
            (30_000, 600_000, 3000),
            (0, 600_000, 4000),
            (100, 15_000, 5000),
        ] {
            clock.update(
                Some(stamped(t0, result, duration, elapsed, elapsed)),
                Playing,
                None,
                false,
                t(elapsed),
            );
            assert_eq!(clock.anchor().position_ms(t(elapsed)), result);
            assert_eq!(clock.anchor().duration_ms(), duration);
        }
        // A successful xflot seek can confirm a correction smaller than the jitter allowance.
        clock.expect_seek(950, t(6000));
        clock.update(
            Some(stamped(t0, 950, 15_000, 6000, 6000)),
            Playing,
            None,
            false,
            t(6000),
        );
        assert_eq!(clock.anchor().position_ms(t(6000)), 950);
    }

    #[test]
    fn track_metadata_and_timeline_can_arrive_in_either_order() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        let old = stamped(t0, 49_000, 200_000, 0, 0);
        let t = |ms| t0 + Duration::from_millis(ms);
        clock.update(Some(old), Playing, None, false, t0);

        clock.update(Some(old), Playing, None, true, t(4000));
        assert_eq!(clock.anchor().position_ms(t(5000)), 0);
        assert_eq!(clock.anchor().duration_ms(), 0);
        let new = stamped(t0, 0, 110_000, 5100, 5100);
        clock.update(Some(new), Playing, None, false, t(5100));
        assert_eq!(clock.anchor().position_ms(t(6100)), 1000);

        let next = stamped(t0, 0, 70_000, 10_000, 10_000);
        clock.update(Some(next), Playing, None, false, t(10_000));
        clock.update(Some(next), Playing, None, true, t(10_500));
        assert_eq!(clock.anchor().position_ms(t(10_500)), 500);
        assert_eq!(clock.anchor().duration_ms(), 70_000);
    }

    #[test]
    fn missing_timestamps_deduplicate_by_value_and_missing_timeline_freezes_unconfirmed_position() {
        let t0 = Instant::now();
        let mut clock = PlaybackClock::default();
        let mut sample = TimelineSnapshot {
            position_ms: 20_000,
            duration_ms: 80_000,
            observed_at: t0,
            source_time: None,
        };
        clock.update(None, Playing, Some(1.0), false, t0);
        assert_eq!(clock.anchor().position_ms(t0 + Duration::from_secs(30)), 0);
        clock.update(Some(sample), Playing, None, false, t0);
        sample.observed_at += Duration::from_secs(2);
        clock.update(Some(sample), Playing, None, false, sample.observed_at);
        assert_eq!(clock.anchor().position_ms(sample.observed_at), 22_000);
    }
}

fn clamp_position(position_ms: f64, duration_ms: u64) -> f64 {
    if duration_ms == 0 {
        position_ms.max(0.0)
    } else {
        position_ms.clamp(0.0, duration_ms as f64)
    }
}

fn anchor(
    position_ms: f64,
    duration_ms: u64,
    state: PlaybackStateKind,
    rate: f64,
    now: Instant,
) -> PlaybackAnchor {
    PlaybackAnchor {
        position_ms,
        at: Some(now),
        duration_ms,
        state,
        rate,
    }
}
