//! Coherent latest readings shared by the process meter and its UI readers.

use super::ApplicationLevel;
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

pub(crate) const STALE_AFTER: Duration = Duration::from_millis(100);

/// Read-only handle to one admitted application's stereo meter.
#[derive(Clone)]
pub struct ApplicationMeter(Arc<Readings>);

impl ApplicationMeter {
    /// Makes a fixed reading for a device-free preview or test fixture.
    pub fn from_levels(levels: [ApplicationLevel; 2]) -> Self {
        let readings = Arc::new(Readings::default());
        readings.publish_at(
            std::array::from_fn(|ch| (levels[ch].peak, levels[ch].rms)),
            0,
        );
        readings.latch(levels.map(|level| level.clip));
        Self(readings)
    }

    /// Latest complete stereo window and latched clip lamps. This never waits
    /// for the capture thread and does not consume the reading.
    pub fn read(&self) -> (Option<[ApplicationLevel; 2]>, [bool; 2]) {
        self.0.read_at(Instant::now())
    }

    /// Source identity, stable while any clone of the handle is alive.
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    #[cfg(test)]
    pub(crate) fn read_at(&self, now: Instant) -> (Option<[ApplicationLevel; 2]>, [bool; 2]) {
        self.0.read_at(now)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn new() -> Self {
        Self(Arc::new(Readings::default()))
    }

    #[cfg(any(windows, test))]
    pub(crate) fn publish(&self, levels: [(f32, f32); 2], observed: Instant) {
        self.0
            .publish_at(levels, self.0.elapsed_ms(observed).saturating_add(1));
    }

    #[cfg(any(windows, test))]
    pub(crate) fn latch(&self, clips: [bool; 2]) {
        self.0.latch(clips);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn reset_clip(&self) {
        self.0.clips.store(0, SeqCst);
    }

    #[cfg(any(windows, test))]
    pub(crate) fn retire(&self) {
        self.0.retired.store(true, SeqCst);
    }
}

impl PartialEq for ApplicationMeter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for ApplicationMeter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ApplicationMeter")
            .field(&Arc::as_ptr(&self.0))
            .finish()
    }
}

#[derive(Default)]
struct Slot {
    channels: [AtomicU64; 2],
    tick: AtomicU64,
}

struct Readings {
    started: Instant,
    sequence: AtomicU64,
    slots: [Slot; 2],
    clips: AtomicU8,
    retired: AtomicBool,
}

impl Default for Readings {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            sequence: AtomicU64::new(0),
            slots: Default::default(),
            clips: AtomicU8::new(0),
            retired: AtomicBool::new(false),
        }
    }
}

impl Readings {
    fn elapsed_ms(&self, now: Instant) -> u64 {
        now.saturating_duration_since(self.started).as_millis() as u64
    }

    fn publish_at(&self, levels: [(f32, f32); 2], tick: u64) {
        // One capture owner publishes. The inactive slot can be written while
        // lock-free readers still use the previous complete stereo window.
        let next = self.sequence.load(SeqCst).wrapping_add(1);
        let slot = &self.slots[(next & 1) as usize];
        for (channel, (peak, rms)) in slot.channels.iter().zip(levels) {
            channel.store(
                u64::from(peak.to_bits()) << 32 | u64::from(rms.to_bits()),
                SeqCst,
            );
        }
        slot.tick.store(tick, SeqCst);
        self.sequence.store(next, SeqCst);
    }

    fn latch(&self, clips: [bool; 2]) {
        let bits = u8::from(clips[0]) | (u8::from(clips[1]) << 1);
        if bits != 0 {
            self.clips.fetch_or(bits, SeqCst);
        }
    }

    fn fresh(&self, tick: u64, now: Instant) -> bool {
        tick == 0 || self.elapsed_ms(now).saturating_sub(tick - 1) < STALE_AFTER.as_millis() as u64
    }

    fn read_at(&self, now: Instant) -> (Option<[ApplicationLevel; 2]>, [bool; 2]) {
        // Validate both channel words against one published slot. A racing
        // writer costs this read only; the next display frame can try again.
        let mut window = None;
        for _ in 0..3 {
            if self.retired.load(SeqCst) {
                break;
            }
            let sequence = self.sequence.load(SeqCst);
            if sequence == 0 {
                break;
            }
            let slot = &self.slots[(sequence & 1) as usize];
            let channels = slot.channels.each_ref().map(|channel| channel.load(SeqCst));
            let tick = slot.tick.load(SeqCst);
            if self.sequence.load(SeqCst) != sequence {
                continue;
            }
            if self.fresh(tick, now) {
                window = Some(channels);
            }
            break;
        }
        if self.retired.load(SeqCst) {
            return (None, [false; 2]);
        }
        let clips = self.clips.load(SeqCst);
        let clips = [clips & 1 != 0, clips & 2 != 0];
        let levels = window.map(|channels| {
            std::array::from_fn(|ch| ApplicationLevel {
                peak: f32::from_bits((channels[ch] >> 32) as u32),
                rms: f32::from_bits(channels[ch] as u32),
                clip: clips[ch],
            })
        });
        (levels, clips)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_read_latest_complete_stereo_windows() {
        let meter = ApplicationMeter::new();
        let clone = meter.clone();
        let now = meter.0.started;
        assert_eq!(clone.read(), (None, [false; 2]));
        meter.publish([(0.75, 0.5), (1.25, 1.0)], now);
        assert_eq!(
            clone.read_at(now).0.unwrap().map(|ch| ch.peak),
            [0.75, 1.25]
        );
        meter.publish([(0.125, 0.0625), (0.25, 0.125)], now);
        assert_eq!(
            clone.read_at(now).0.unwrap().map(|ch| ch.rms),
            [0.0625, 0.125]
        );
        assert_eq!(clone, meter);
        assert_ne!(
            ApplicationMeter::from_levels(clone.read_at(now).0.unwrap()),
            meter
        );
    }

    #[test]
    fn clip_reset_stale_levels_and_retirement_have_distinct_semantics() {
        let meter = ApplicationMeter::new();
        let now = meter.0.started;
        meter.publish([(0.75, 0.5), (0.75, 0.5)], now);
        meter.latch([false, true]);
        assert_eq!(meter.read().1, [false, true]);
        assert_eq!(meter.0.read_at(now + STALE_AFTER), (None, [false, true]));
        meter.reset_clip();
        assert_eq!(meter.0.read_at(now + STALE_AFTER), (None, [false; 2]));
        meter.retire();
        assert_eq!(meter.read(), (None, [false; 2]));
    }

    #[test]
    fn fixture_levels_and_clips_do_not_decay() {
        let levels = [ApplicationLevel {
            peak: 1.2,
            rms: 0.4,
            clip: true,
        }; 2];
        let meter = ApplicationMeter::from_levels(levels);

        assert_eq!(
            meter.read_at(meter.0.started + STALE_AFTER),
            (Some(levels), [true; 2])
        );
    }
}
