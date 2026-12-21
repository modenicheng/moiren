//! Coherent latest readings shared by the process meter and its UI readers.
//!
//! The reading handle is public surface; its writer side (`new`, `publish`,
//! `latch`, `reset_clip`, `retire`) is produced inside this crate and, for
//! live meters, exercised only by the capture owner thread in
//! moiren-windows-audio's process-loopback meter worker. The single-publisher
//! contract below is what keeps the sequence bookkeeping meaningful — one
//! publisher per meter, whoever holds the writing side.

use super::ApplicationLevel;
use std::{
    fmt,
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU8, AtomicU32, AtomicU64,
            Ordering::{Relaxed, SeqCst},
        },
    },
    time::Duration,
};

/// One complete stereo window: a per-publication sequence, per-channel levels
/// whose `clip` flag carries the source-side sticky lamp (reset handshake and
/// fixtures; the display layer keeps its own latch), and the window duration
/// (frame count over the native sample rate).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ApplicationWindow {
    pub sequence: u64,
    pub levels: [ApplicationLevel; 2],
    pub window: Duration,
}

/// Read-only handle to one admitted application's stereo meter.
#[derive(Clone)]
pub struct ApplicationMeter(Arc<Readings>);

impl ApplicationMeter {
    /// Makes a fixed reading for a device-free preview or test fixture.
    /// Fixture readings never retire, publish one 10 ms window at sequence 1,
    /// and report [`ApplicationMeter::is_live`] as false.
    pub fn from_levels(levels: [ApplicationLevel; 2]) -> Self {
        let readings = Arc::new(Readings {
            fixture: true,
            ..Readings::default()
        });
        readings.publish_at(
            std::array::from_fn(|ch| (levels[ch].peak, levels[ch].rms)),
            crate::NATIVE_SAMPLE_RATE as usize / 100,
        );
        readings.latch(levels.map(|level| level.clip));
        Self(readings)
    }

    /// Latest complete stereo window, or `None` before the first publication
    /// and after retirement. This never waits for the capture thread and does
    /// not consume the reading; staleness judgement belongs to the display.
    pub fn read(&self) -> Option<ApplicationWindow> {
        self.0.read()
    }

    /// Source identity, unique per meter in this process and stable while any
    /// clone of the handle is alive.
    pub fn id(&self) -> usize {
        self.0.id
    }

    /// Whether a real capture owner publishes to this meter. Preview and test
    /// fixtures made with [`ApplicationMeter::from_levels`] are not live.
    pub fn is_live(&self) -> bool {
        !self.0.fixture
    }

    /// Creates a live meter. Production meters are built by the capture owner
    /// in moiren-windows-audio, which keeps the publishing side for its
    /// worker thread; outside tests nothing else should hold it.
    #[cfg(any(windows, test))]
    pub fn new() -> Self {
        Self(Arc::new(Readings::default()))
    }

    /// Test construction: a live meter together with the publisher that
    /// drives it. Production meters are built by their capture owner, which
    /// keeps the publishing side ([`ApplicationPublisher`]) private —
    /// publishing is a single-owner contract — so a consumer crate cannot
    /// otherwise exercise a live (`is_live`) row in tests.
    #[cfg(any(windows, test))]
    pub fn from_publisher() -> (Self, ApplicationPublisher) {
        let readings = Arc::new(Readings::default());
        (Self(readings.clone()), ApplicationPublisher(readings))
    }

    /// Publishes one complete stereo window. Writer side: only the single
    /// capture owner thread publishes; see the module header.
    #[cfg(any(windows, test))]
    pub fn publish(&self, levels: [(f32, f32); 2], frames: usize) {
        self.0.publish_at(levels, frames);
    }

    /// Sticks the source-side clip lamps. Writer side: the capture owner only.
    #[cfg(any(windows, test))]
    pub fn latch(&self, clips: [bool; 2]) {
        self.0.latch(clips);
    }

    /// Clears the sticky clip lamps for a new observation round. Writer side:
    /// the session mixer worker, on the UI's reset request.
    #[cfg(any(windows, test))]
    pub fn reset_clip(&self) {
        self.0.clips.store(0, SeqCst);
    }

    /// Retires the meter: every later `read` returns `None`. Writer side: the
    /// capture owner on exit and the session mixer worker on row teardown.
    #[cfg(any(windows, test))]
    pub fn retire(&self) {
        self.0.retired.store(true, SeqCst);
    }
}

/// A live handle with nobody publishing: same construction as
/// [`ApplicationMeter::new`], so a test fixture can hold it before its
/// publisher exists. Reading it yields `None` until a window is published.
#[cfg(any(windows, test))]
impl Default for ApplicationMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for ApplicationMeter {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for ApplicationMeter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ApplicationMeter").field(&self.0.id).finish()
    }
}

/// The publishing side of one [`ApplicationMeter`], handed out only by
/// [`ApplicationMeter::from_publisher`] for tests: a production meter's
/// publisher stays private to the capture thread that owns it, and the
/// single-publisher contract below holds whoever holds this handle — one
/// publisher per meter, or the sequence bookkeeping loses its meaning.
#[cfg(any(windows, test))]
pub struct ApplicationPublisher(Arc<Readings>);

#[cfg(any(windows, test))]
impl ApplicationPublisher {
    /// Publish one complete stereo window: `levels` are the per-channel
    /// `(peak, rms)` readings and `frames` its length at the native sample
    /// rate. The window sequence advances by exactly one per call.
    pub fn publish(&self, levels: [(f32, f32); 2], frames: usize) {
        self.0.publish_at(levels, frames);
    }

    /// Retire the meter: every later `read` returns `None`, exactly as the
    /// capture owner's exit does.
    pub fn retire(&self) {
        self.0.retired.store(true, SeqCst);
    }
}

#[derive(Default)]
struct Slot {
    channels: [AtomicU64; 2],
    frames: AtomicU32,
}

struct Readings {
    sequence: AtomicU64,
    slots: [Slot; 2],
    clips: AtomicU8,
    retired: AtomicBool,
    fixture: bool,
    id: usize,
}

impl Default for Readings {
    fn default() -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Self {
            sequence: AtomicU64::new(0),
            slots: Default::default(),
            clips: AtomicU8::new(0),
            retired: AtomicBool::new(false),
            fixture: false,
            id: NEXT_ID.fetch_add(1, Relaxed) as usize,
        }
    }
}

impl Readings {
    /// One capture owner publishes. The inactive slot can be written while
    /// lock-free readers still use the previous complete stereo window. The
    /// sequence is derived and stored here, under the single-publisher
    /// contract, so every publication advances it exactly once: a caller
    /// computing `load + 1` itself could hand two windows the same number.
    fn publish_at(&self, levels: [(f32, f32); 2], frames: usize) {
        let next = self.sequence.load(SeqCst).wrapping_add(1);
        let slot = &self.slots[(next & 1) as usize];
        for (channel, (peak, rms)) in slot.channels.iter().zip(levels) {
            channel.store(
                u64::from(peak.to_bits()) << 32 | u64::from(rms.to_bits()),
                SeqCst,
            );
        }
        slot.frames.store(frames as u32, SeqCst);
        self.sequence.store(next, SeqCst);
    }

    fn latch(&self, clips: [bool; 2]) {
        let bits = u8::from(clips[0]) | (u8::from(clips[1]) << 1);
        if bits != 0 {
            self.clips.fetch_or(bits, SeqCst);
        }
    }

    fn read(&self) -> Option<ApplicationWindow> {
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
            let frames = u64::from(slot.frames.load(SeqCst));
            if self.sequence.load(SeqCst) != sequence {
                continue;
            }
            window = Some((sequence, channels, frames));
            break;
        }
        if self.retired.load(SeqCst) {
            return None;
        }
        let clips = self.clips.load(SeqCst);
        let clips = [clips & 1 != 0, clips & 2 != 0];
        window.map(|(sequence, channels, frames)| ApplicationWindow {
            sequence,
            levels: std::array::from_fn(|ch| ApplicationLevel {
                peak: f32::from_bits((channels[ch] >> 32) as u32),
                rms: f32::from_bits(channels[ch] as u32),
                clip: clips[ch],
            }),
            window: Duration::from_secs_f64(frames as f64 / f64::from(crate::NATIVE_SAMPLE_RATE)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_read_latest_complete_stereo_windows() {
        let meter = ApplicationMeter::new();
        let clone = meter.clone();
        assert_eq!(clone.read(), None);
        meter.publish([(0.75, 0.5), (1.25, 1.0)], 480);
        assert_eq!(clone.read().unwrap().levels.map(|ch| ch.peak), [0.75, 1.25]);
        meter.publish([(0.125, 0.0625), (0.25, 0.125)], 480);
        assert_eq!(
            clone.read().unwrap().levels.map(|ch| ch.rms),
            [0.0625, 0.125]
        );
        assert_eq!(clone, meter);
        assert_ne!(
            ApplicationMeter::from_levels(clone.read().unwrap().levels),
            meter
        );
    }

    #[test]
    fn clip_reset_and_retirement_have_distinct_semantics() {
        let meter = ApplicationMeter::new();
        meter.publish([(0.75, 0.5), (0.75, 0.5)], 480);
        meter.latch([false, true]);
        assert_eq!(
            meter.read().unwrap().levels.map(|ch| ch.clip),
            [false, true]
        );
        meter.reset_clip();
        assert_eq!(meter.read().unwrap().levels.map(|ch| ch.clip), [false; 2]);
        meter.retire();
        assert_eq!(meter.read(), None);
    }

    #[test]
    fn fixture_levels_do_not_decay() {
        let levels = [ApplicationLevel {
            peak: 1.2,
            rms: 0.4,
            clip: true,
        }; 2];
        let meter = ApplicationMeter::from_levels(levels);

        assert_eq!(
            meter.read(),
            Some(ApplicationWindow {
                sequence: 1,
                levels,
                window: Duration::from_millis(10),
            })
        );
    }

    #[test]
    fn ids_are_unique_and_stable() {
        let meter = ApplicationMeter::new();
        assert_ne!(meter.id(), ApplicationMeter::new().id());
        assert_eq!(meter.clone().id(), meter.id());
    }

    #[test]
    fn fixtures_are_not_live() {
        assert!(!ApplicationMeter::from_levels([ApplicationLevel::default(); 2]).is_live());
        assert!(ApplicationMeter::new().is_live());
    }

    #[test]
    fn window_duration_is_frames_over_native_rate() {
        let meter = ApplicationMeter::new();
        meter.publish([(0., 0.); 2], 480);
        assert_eq!(meter.read().unwrap().window, Duration::from_millis(10));
    }
}
