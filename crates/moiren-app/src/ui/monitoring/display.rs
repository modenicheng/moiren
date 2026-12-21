//! The display half of a meter subscription: the raw reading a source
//! delivered, the ballistics-smoothed presentation built from it, and the
//! delivery bookkeeping (sequence fence, staleness) both need. One
//! [`MeterDisplay`] per source, owned exclusively by the UI thread.
//!
//! The layer carries no clip state: latching is [`ClipLatch`]'s job, and a
//! latch's lifetime belongs to whoever shows the lamp (a node's lamp
//! outlives its subscription), never to the display that feeds it.
use std::time::{Duration, Instant};

use super::ballistics::ChannelBallistics;
use super::{ChannelLevel, DisplayLevel, MeterStatus};
use crate::project::MeterDisplayPreferences;

/// How long a manually reset clip latch refuses to re-latch. A running
/// stream at or over 0 dBFS republishes an overloading window every few
/// milliseconds, so without a hold a reset would be undone between the
/// press's own frame and the next one and the lamp would never appear to
/// go out. The hold covers the click's visual acknowledgement; after it a
/// genuinely continuing overload latches again, so the lamp still warns
/// about a signal that keeps clipping instead of hiding it.
pub(crate) const CLIP_RESET_HOLD: Duration = Duration::from_millis(300);

/// One source's display state. `raw` carries the newest accepted window's
/// readings; `display` carries their ballistics-smoothed presentation and
/// is `None` exactly when `raw` is. `status` follows the delivery
/// bookkeeping: a fresh accepted window is [`MeterStatus::Live`], a
/// silently elapsed [`Self::stale_after`] is [`MeterStatus::Stale`], a
/// source with no window yet is [`MeterStatus::Waiting`], and a source
/// whose publisher vanished is [`MeterStatus::NoPublisher`].
pub(crate) struct MeterDisplay {
    ballistics: Vec<ChannelBallistics>,
    display: Option<Box<[DisplayLevel]>>,
    raw: Option<Box<[ChannelLevel]>>,
    /// The sequence of the last accepted window: anything at or under it
    /// is a replay, not fresh audio. Reset whenever the source's own
    /// numbering restarts ([`Self::reset_sequence_fence`],
    /// [`Self::drop_source`]).
    last_sequence: Option<u64>,
    last_delivery: Option<Instant>,
    /// The instant of the last accepted window, on the pump's clock. The
    /// RMS body's ingest weight is the span between *accepted* windows —
    /// not the incoming window's own length — because sources publish at
    /// their own granularity (the engine's ~4 ms graph windows, loopback
    /// packets) and the display pump reads at its own rate, so only
    /// elapsed wall clock is comparable across all of them. `None` until
    /// the first window, which bootstraps its weight from the window
    /// length; cleared wherever the ballistics are ([`Self::drop_source`]
    /// and the stale migration), so a fresh stream bootstraps again.
    last_ingest: Option<Instant>,
    /// Whether a window was accepted since the last [`Self::poll`]; only
    /// such a window may latch a clip, so a manual clip reset holds while
    /// the stream stalls instead of re-latching off a persisted reading.
    observed_since_poll: bool,
    /// The drained [`Self::observed_since_poll`], read by the table's
    /// caller after a pump.
    took_window: bool,
    status: MeterStatus,
    stale_after: Duration,
    settings: MeterDisplayPreferences,
}

impl MeterDisplay {
    pub(crate) fn new(stale_after: Duration) -> Self {
        Self {
            ballistics: Vec::new(),
            display: None,
            raw: None,
            last_sequence: None,
            last_delivery: None,
            last_ingest: None,
            observed_since_poll: false,
            took_window: false,
            status: MeterStatus::Waiting,
            stale_after,
            settings: MeterDisplayPreferences::default(),
        }
    }

    /// Apply the display preferences the ballistics follow, before the
    /// next poll.
    pub(crate) fn set_preferences(&mut self, settings: MeterDisplayPreferences) {
        self.settings = settings;
    }

    /// Accept one delivered window. A sequence that does not advance past
    /// the last accepted one is a replay and is refused; `fresh = false`
    /// marks a re-read of the same window, which folds its peaks into the
    /// stored reading and carries no RMS weight.
    ///
    /// `window` is only the bootstrap duration for the first accepted
    /// window, which has no predecessor instant to measure from; every
    /// later window's weight is the wall-clock span since the last
    /// *accepted* window, so the integrated reading follows real time
    /// whatever the source's window size or the pump's read rate.
    ///
    /// Returns whether the raw reading moved, which is the drain's wake
    /// signal: a new window counts as a move even when its readings are
    /// identical, so every new window wakes the interface exactly as the
    /// subscription-side drain did.
    pub(crate) fn observe(
        &mut self,
        sequence: u64,
        fresh: bool,
        levels: &[ChannelLevel],
        window: Duration,
        now: Instant,
    ) -> bool {
        if self
            .last_sequence
            .is_some_and(|accepted| sequence <= accepted)
        {
            return false;
        }
        self.last_sequence = Some(sequence);
        let changed = match self.raw.as_deref_mut() {
            Some(raw) => {
                // `raw` carries one published window's readings. The max
                // fold below only re-reads the *same* window between polls,
                // so a peak may hold what that window reported — never a
                // peak from an earlier window: a carried-over full-scale
                // peak latched the clip lamp long after the signal had
                // settled below 0 dBFS. A new window replaces the readings
                // instead.
                if fresh {
                    for (level, element) in raw.iter_mut().zip(levels) {
                        *level = *element;
                    }
                    true
                } else {
                    let mut changed = false;
                    for (level, element) in raw.iter_mut().zip(levels) {
                        changed |= element.peak > level.peak || element.rms != level.rms;
                        level.peak = level.peak.max(element.peak);
                        level.rms = element.rms;
                    }
                    changed
                }
            }
            None => {
                self.raw = Some(levels.to_vec().into_boxed_slice());
                true
            }
        };
        sync_ballistics(&mut self.ballistics, &mut self.display, levels.len());
        // The RMS body's weight is the wall-clock span since the last
        // accepted window, not the incoming window's own length: weighting
        // by window length under-integrates whenever the pump misses
        // windows between reads (a 4.17 ms window read by a 60 Hz pump
        // carries a sixth of the audio it covered). A same-window re-read
        // (`fresh = false`) spans zero time and skips the ingest loop
        // outright — ingesting the zero span would move nothing either,
        // but the skip says so without a loop that has no work. The fresh
        // arm always ingests, zero span included: `ingest` also carries
        // the window's peak into the ballistics and marks the delivery
        // for the next `advance`.
        let span = if fresh {
            let span = self
                .last_ingest
                .map_or(window, |last| now.saturating_duration_since(last));
            self.last_ingest = Some(now);
            span
        } else {
            Duration::ZERO
        };
        if fresh || span != Duration::ZERO {
            for (channel, element) in self.ballistics.iter_mut().zip(levels) {
                channel.settings = self.settings;
                channel.ingest(*element, span, now);
            }
        }
        self.last_delivery = Some(now);
        self.status = MeterStatus::Live;
        self.observed_since_poll = true;
        changed
    }

    /// The source's engine topic was renewed and its sequence numbering
    /// restarted with it: forget the old numbering so the renewed topic's
    /// first windows are accepted again. The stored readings stay — a
    /// renewed subscription is continuity, not a drop.
    pub(crate) fn reset_sequence_fence(&mut self) {
        self.last_sequence = None;
    }

    /// Advance the presentation and the delivery bookkeeping by one pump.
    /// Returns whether anything the interface must repaint changed: a
    /// status transition, a stored reading appearing or clearing, or any
    /// display layer moving. A stream whose windows move nothing returns
    /// false.
    ///
    /// `source_present` says whether this pump read at a live publisher
    /// (the caller knows already). The staleness migration only runs then —
    /// exactly where the subscription-side drain used to reach it: a pump
    /// whose publisher is absent reports [`MeterStatus::NoPublisher`]
    /// through [`Self::drop_source`] instead, and must not be re-migrated
    /// into waiting or stale states behind its back.
    pub(crate) fn poll(&mut self, now: Instant, source_present: bool) -> bool {
        // Drain the pump's acceptances for the table's caller.
        self.took_window = self.observed_since_poll;
        self.observed_since_poll = false;
        let mut changed = false;
        if source_present {
            if let Some(last) = self.last_delivery {
                if now.saturating_duration_since(last) >= self.stale_after {
                    // A complete window must keep arriving; a retained
                    // value is not proof that the audio thread or publisher
                    // is still advancing. The cleared reading is itself a
                    // change: the raw layer went from some readings to
                    // none.
                    changed |= self.raw.is_some();
                    self.raw = None;
                    self.last_delivery = None;
                    // The integrator's clock goes with its ballistics: the
                    // first window after the gap bootstraps from the window
                    // length again instead of ingesting the whole outage in
                    // one step.
                    self.last_ingest = None;
                    changed |= self.status != MeterStatus::Stale;
                    self.status = MeterStatus::Stale;
                }
            } else if self.last_sequence.is_none() {
                // No delivery at all, and never one on this source: the
                // meter waits for its first complete window. A source that
                // already delivered stays Stale instead of flapping back.
                changed |= self.status != MeterStatus::Waiting;
                self.status = MeterStatus::Waiting;
            }
        }
        // A frame that drained no window holds every layer, and the
        // display is `None` exactly when the raw observation is.
        match self.raw.as_deref() {
            None => {
                changed |= self.display.is_some();
                self.display = None;
                changed |= !self.ballistics.is_empty();
                self.ballistics.clear();
            }
            Some(levels) => {
                sync_ballistics(&mut self.ballistics, &mut self.display, levels.len());
                let display = self.display.as_deref_mut().expect("sized with ballistics");
                for (channel, shown) in self.ballistics.iter_mut().zip(display.iter_mut()) {
                    channel.settings = self.settings;
                    channel.advance(now);
                    let level = channel.level();
                    changed |= *shown != level;
                    *shown = level;
                }
            }
        }
        changed
    }

    /// The publisher is gone: forget the readings, the presentation, and
    /// the sequence fence, and report [`MeterStatus::NoPublisher`]. The
    /// next delivery snaps the ballistics (their tick instant is gone with
    /// them), exactly as a fresh subscription's first window always did.
    pub(crate) fn drop_source(&mut self) {
        self.raw = None;
        self.display = None;
        self.ballistics.clear();
        self.last_sequence = None;
        self.last_delivery = None;
        self.last_ingest = None;
        self.status = MeterStatus::NoPublisher;
        self.took_window = false;
        self.observed_since_poll = false;
    }

    pub(crate) fn raw_levels(&self) -> Option<&[ChannelLevel]> {
        self.raw.as_deref()
    }

    pub(crate) fn levels(&self) -> Option<&[DisplayLevel]> {
        self.display.as_deref()
    }

    pub(crate) fn status(&self) -> MeterStatus {
        self.status.clone()
    }

    /// Whether the last poll accepted a window: only a published window
    /// may latch a clip, so a manual clip reset holds while the stream
    /// stalls instead of re-latching off the persisted reading. The
    /// table's caller reads this after the pass.
    pub(crate) fn took_window(&self) -> bool {
        self.took_window
    }

    /// Whether every layer of every channel is parked at the scale bottom:
    /// further frames would not move anything a viewer can see.
    pub(crate) fn at_rest(&self) -> bool {
        self.ballistics.iter().all(|channel| channel.at_rest())
    }
}

/// Size the ballistics to the window's channel count, rebuilding on a
/// width change (the display rides with the source's layout).
fn sync_ballistics(
    ballistics: &mut Vec<ChannelBallistics>,
    display: &mut Option<Box<[DisplayLevel]>>,
    channels: usize,
) {
    if ballistics.len() != channels
        || display
            .as_deref()
            .is_none_or(|display| display.len() != channels)
    {
        *ballistics = (0..channels).map(|_| ChannelBallistics::new()).collect();
        *display = Some(
            vec![
                DisplayLevel {
                    bar: 0.,
                    marker: 0.,
                    rms: 0.
                };
                channels
            ]
            .into(),
        );
    }
}

/// The clip lamp's latch: the latching rule every surface that shows a
/// lamp shares. The rule is shared; the lifetime is not — each owner keeps
/// its own `ClipLatch`, so a lamp survives its meter being dropped (a
/// node's latch outlives its subscription's grace window, and an
/// application row's lamp outlives visibility flaps).
///
/// Latching judges the delivered window's own peak (`>= 1.0`) — never a
/// source-side sticky bit — and a manual reset holds the latch off for
/// [`CLIP_RESET_HOLD`], covering the click's visual acknowledgement before
/// a genuinely continuing overload latches again.
#[derive(Default)]
pub(crate) struct ClipLatch {
    channels: Vec<bool>,
    reset_at: Option<Instant>,
}

impl ClipLatch {
    /// Latches overload per channel and reports whether the latch state
    /// changed, so the pump can wake on a freshly lit clip without cloning
    /// the latch vector to compare (HC-14). A widening (new channels)
    /// counts as a change, exactly as the previous before/after compare
    /// did. While the manual reset's hold lasts, an overload is observed
    /// but not latched: the next window after the hold expires latches it
    /// normally.
    /// `peaks` yields the peak of channel `i` by index, so the caller can
    /// read straight off its stored window without copying it (HC-14).
    pub(crate) fn observe(
        &mut self,
        channels: usize,
        peaks: impl Fn(usize) -> f32,
        now: Instant,
    ) -> bool {
        let held = self.held(now);
        let mut changed = self.channels.len() != channels;
        self.channels.resize(channels, false);
        for (index, clip) in self.channels.iter_mut().enumerate() {
            if !*clip && !held && peaks(index) >= 1. {
                *clip = true;
                changed = true;
            }
        }
        changed
    }

    /// Slice-driven convenience over [`Self::observe`] for tests, which
    /// spell their windows as literal peak arrays.
    #[cfg(test)]
    pub(crate) fn observe_slice(&mut self, peaks: &[f32], now: Instant) -> bool {
        self.observe(peaks.len(), |index| peaks[index], now)
    }

    /// Clear one latch by hand. The clear is acknowledged before this
    /// returns, and the latch refuses to re-latch for [`CLIP_RESET_HOLD`],
    /// so an ongoing overload cannot undo the click faster than the user
    /// can see it. Takes the reset's instant so tests can drive the hold;
    /// the click handler passes the live clock.
    pub(crate) fn reset(&mut self, now: Instant) {
        self.channels.clear();
        self.reset_at = Some(now);
    }

    pub(crate) fn clips(&self) -> &[bool] {
        &self.channels
    }

    /// Whether a manual reset still holds this latch off at `now`. The
    /// hold is time, not a latch: it is judged live against the pump's
    /// clock, so it expires without anyone pruning state.
    pub(crate) fn held(&self, now: Instant) -> bool {
        self.reset_at
            .is_some_and(|reset| now.saturating_duration_since(reset) < CLIP_RESET_HOLD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The engine publishes one graph window per `floor(sr/240)` frames
    /// (≈ 4.17 ms at 48 kHz); loopback packets arrive at ~10 ms. Since the
    /// RMS weight follows the wall clock, neither number may shape the
    /// reading, so the streams below are spelled exactly like the paths
    /// they stand in for.
    const GRAPH_WINDOW: Duration = Duration::from_nanos(4_166_667);
    const PACKET_WINDOW: Duration = Duration::from_millis(10);

    /// One second of a constant RMS 0.5 signal must integrate to the same
    /// reading whether it arrived as engine-sized windows or loopback-sized
    /// packets, because the weight is the span between accepted windows,
    /// not the window's own length. The floor assertions keep the
    /// comparison honest: both sides must have actually converged towards
    /// 0.5, not merely agreed on the same wrong number.
    #[test]
    fn rms_weight_is_wall_clock_not_window_length() {
        let start = Instant::now();
        let levels = [ChannelLevel { peak: 0., rms: 0.5 }; 2];
        // 4.17 ms windows published at 200 Hz, read by a 200 Hz pump.
        let mut engine = MeterDisplay::new(Duration::from_millis(500));
        for tick in 1..=200u32 {
            let now = start + Duration::from_millis(5) * tick;
            engine.observe(u64::from(tick), true, &levels, GRAPH_WINDOW, now);
            engine.poll(now, true);
        }
        // 10 ms packets published and read at 100 Hz.
        let mut loopback = MeterDisplay::new(Duration::from_millis(500));
        for tick in 1..=100u32 {
            let now = start + PACKET_WINDOW * tick;
            loopback.observe(u64::from(tick), true, &levels, PACKET_WINDOW, now);
            loopback.poll(now, true);
        }
        let engine_db = 20. * engine.levels().expect("live after 1 s")[0].rms.log10();
        let loopback_db = 20. * loopback.levels().expect("live after 1 s")[0].rms.log10();
        println!("4.17 ms @ 200 Hz: {engine_db:.4} dB; 10 ms @ 100 Hz: {loopback_db:.4} dB");
        assert!(
            (engine_db - loopback_db).abs() < 0.5,
            "window size must not shape the RMS: {engine_db:.4} vs {loopback_db:.4} dB"
        );
        assert!(
            engine.levels().unwrap()[0].rms > 0.5 * 0.99,
            "must converge"
        );
        assert!(
            loopback.levels().unwrap()[0].rms > 0.5 * 0.99,
            "must converge"
        );
    }

    /// The pump's read rate must not shape the RMS either. Both displays
    /// are fed the same 10 ms @ 100 Hz window stream; one pump reads every
    /// window, the other reads every 16.667 ms and catches whatever has
    /// been published by then — one window, sometimes two. `observe` takes
    /// the pump's `now` for every window it folds, exactly as the
    /// production drain passes one clock reading per pump, so a two-window
    /// read ingests the first with the full elapsed span and the second
    /// with a zero span: the pair carries one weight, namely the wall
    /// clock the two windows actually covered.
    #[test]
    fn rms_weight_is_pump_rate_independent() {
        let start = Instant::now();
        let levels = [ChannelLevel { peak: 0., rms: 0.5 }; 2];
        let mut fast = MeterDisplay::new(Duration::from_millis(500));
        for tick in 1..=100u32 {
            let now = start + PACKET_WINDOW * tick;
            fast.observe(u64::from(tick), true, &levels, PACKET_WINDOW, now);
            fast.poll(now, true);
        }
        let slow_pump = Duration::from_nanos(16_666_667);
        let mut slow = MeterDisplay::new(Duration::from_millis(500));
        let mut next_window = 1u32;
        for pump_tick in 1..=60u32 {
            let now = start + slow_pump * pump_tick;
            while PACKET_WINDOW * next_window <= slow_pump * pump_tick {
                slow.observe(u64::from(next_window), true, &levels, PACKET_WINDOW, now);
                next_window += 1;
            }
            slow.poll(now, true);
        }
        assert_eq!(
            next_window, 101,
            "the slow pump must have read all 100 windows"
        );
        let fast_db = 20. * fast.levels().expect("live after 1 s")[0].rms.log10();
        let slow_db = 20. * slow.levels().expect("live after 1 s")[0].rms.log10();
        println!("100 Hz pump: {fast_db:.4} dB; 60 Hz pump: {slow_db:.4} dB");
        assert!(
            (fast_db - slow_db).abs() < 0.5,
            "the pump rate must not shape the RMS: {fast_db:.4} vs {slow_db:.4} dB"
        );
    }

    /// A same-window re-read (`fresh = false`, accepted because the engine
    /// republished the window under a new sequence) folds its peaks into
    /// the raw reading but carries no RMS weight: the integrator must not
    /// move by a single bit. It is still a delivery — the status
    /// bookkeeping advances; only the ingest loop is skipped.
    #[test]
    fn a_reread_does_not_advance_the_integrator() {
        let start = Instant::now();
        let levels = [ChannelLevel {
            peak: 0.5,
            rms: 0.3,
        }; 2];
        let mut display = MeterDisplay::new(Duration::from_millis(500));
        assert!(display.observe(1, true, &levels, PACKET_WINDOW, start));
        display.poll(start, true);
        let rms = display.levels().expect("live after the first window")[0].rms;
        // Sequence 2 > 1 passes the fence, so the re-read is processed and
        // folded; identical readings report no raw move.
        assert!(
            !display.observe(2, false, &levels, PACKET_WINDOW, start + PACKET_WINDOW),
            "an identical re-read must be accepted yet report no raw move"
        );
        display.poll(start + PACKET_WINDOW, true);
        assert_eq!(
            display.levels().expect("still live")[0].rms,
            rms,
            "a re-read must not advance the integrator by any bit"
        );
    }
}
