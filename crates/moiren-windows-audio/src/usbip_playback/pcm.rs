//! Conversion and publication are on the USB/IP thread, not the graph thread.
use crate::virtual_owner::{BoundaryProbe, PreparedVirtualPlayback, VirtualResourceSession};
use moiren_engine::{
    boundary::{AudioWriter, audio_bridge},
    host::{BackendError, OwnerStatus},
};
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use usbip_audio::uac2::Uac2Streams;

pub(super) struct Streams {
    channels: usize,
    retired: Arc<AtomicBool>,
    admission: Arc<AtomicU64>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    ticket: u64,
    producer: Option<Producer>,
}

struct Producer {
    lease: Arc<Lease>,
    writer: AudioWriter<f32>,
    observed_ticket: u64,
}

#[derive(Default)]
struct Lease {
    active: AtomicBool,
    stopped: AtomicBool,
    reset: Arc<AtomicU64>,
    producer: Arc<AtomicU64>,
    consumer: Arc<AtomicU64>,
    probe: Arc<BoundaryProbe>,
}

impl Streams {
    pub(super) fn new(channels: u16, admission: Arc<AtomicU64>) -> Self {
        Self {
            channels: usize::from(channels),
            retired: Arc::default(),
            admission,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn gate_open(&self) -> bool {
        let state = self.state();
        self.admitted_ticket(&state) != 0 && !self.retired.load(Ordering::Acquire)
    }

    fn admitted_ticket(&self, state: &State) -> u64 {
        if state.ticket == self.admission.load(Ordering::Acquire) {
            state.ticket
        } else {
            0
        }
    }

    pub(super) fn set_gate(&self, ticket: u64) {
        let mut state = self.state();
        state.ticket = ticket;
        let ticket = self.admitted_ticket(&state);
        if let Some(producer) = &mut state.producer {
            producer.synchronize(ticket);
        }
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    pub(super) fn prepare(
        self: &Arc<Self>,
        frames: usize,
        budget: usize,
    ) -> Result<PreparedVirtualPlayback, BackendError> {
        let mut state = self.state();
        if self.retired.load(Ordering::Acquire)
            || state
                .producer
                .as_ref()
                .is_some_and(|p| !p.lease.stopped.load(Ordering::Acquire))
        {
            return Err(BackendError::ResourceUnavailable(
                "USB/IP playback lease unavailable".into(),
            ));
        }
        let (writer, carrier) = audio_bridge(2, frames, budget)
            .map_err(|error| BackendError::Unsupported(error.to_string()))?;
        let lease = Arc::new(Lease::default());
        state.producer = Some(Producer {
            lease: lease.clone(),
            writer,
            observed_ticket: self.admitted_ticket(&state),
        });
        Ok(PreparedVirtualPlayback {
            carrier,
            reset_epoch: lease.reset.clone(),
            producer_quiesced_epoch: lease.producer.clone(),
            consumer_quiesced_epoch: lease.consumer.clone(),
            probe: lease.probe.clone(),
            session: Box::new(Session {
                streams: self.clone(),
                lease,
            }),
        })
    }

    fn synchronize(&self) {
        let mut state = self.state();
        let ticket = self.admitted_ticket(&state);
        if let Some(producer) = &mut state.producer {
            producer.synchronize(ticket);
        }
    }
}

impl Producer {
    fn synchronize(&mut self, ticket: u64) -> u64 {
        if ticket != self.observed_ticket {
            self.observed_ticket = ticket;
            self.lease.reset.fetch_add(1, Ordering::AcqRel);
        }
        let epoch = self.lease.reset.load(Ordering::Acquire);
        self.lease.producer.store(epoch, Ordering::Release);
        epoch
    }
}

impl Uac2Streams for Streams {
    fn playback(&self, _frame: u64, samples: &[i32]) {
        let mut state = self.state();
        let ticket = self.admitted_ticket(&state);
        let Some(p) = &mut state.producer else { return };
        if self.retired.load(Ordering::Acquire) || p.lease.stopped.load(Ordering::Acquire) {
            return;
        }
        let epoch = p.synchronize(ticket);
        if ticket == 0
            || !p.lease.active.load(Ordering::Acquire)
            || p.lease.consumer.load(Ordering::Acquire) != epoch
        {
            return;
        }
        let frames = samples
            .chunks_exact(self.channels)
            .map(|src| [pcm_sample(src[0]), pcm_sample(src[self.channels - 1])]);
        let report = p.writer.write_frames(frames).expect("stereo carrier");
        if report.xruns > 0 {
            p.lease.probe.record_transport_xrun();
        }
    }

    fn capture(&self, _frame: u64, samples: &mut [i32]) {
        samples.fill(0);
    }
}

fn pcm_sample(word: i32) -> f32 {
    // usbip-audio returns the raw left-aligned, signed 24-in-32 container.
    (word >> 8) as f32 * (1.0 / 8_388_608.0)
}

struct Session {
    streams: Arc<Streams>,
    lease: Arc<Lease>,
}

impl VirtualResourceSession for Session {
    fn activate(&self) -> Result<(), BackendError> {
        if self.streams.retired.load(Ordering::Acquire) {
            return Err(BackendError::Cancelled);
        }
        self.lease.active.store(true, Ordering::Release);
        Ok(())
    }

    fn cancel(&self) {
        self.lease.stopped.store(true, Ordering::Release);
    }

    fn status(&self) -> OwnerStatus {
        if self.streams.retired.load(Ordering::Acquire)
            || self.lease.stopped.load(Ordering::Acquire)
        {
            return OwnerStatus::Failed(BackendError::Cancelled);
        }
        self.streams.synchronize();
        if self.lease.active.load(Ordering::Acquire) {
            OwnerStatus::Running
        } else {
            OwnerStatus::Starting
        }
    }

    fn failure_flag(&self) -> Option<Arc<AtomicBool>> {
        Some(self.streams.retired.clone())
    }

    fn stop_and_join(self: Box<Self>) -> Result<(), BackendError> {
        self.cancel();
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_publishes_left_aligned_pcm_in_channel_order_only_when_admitted() {
        let admitted = Arc::new(AtomicU64::new(1));
        let streams = Arc::new(Streams::new(2, admitted.clone()));
        let mut prepared = streams.prepare(256, 8192).unwrap();
        prepared.session.activate().unwrap();
        streams.playback(0, &[0x4000_0000, -0x2000_0000]);
        assert_eq!(prepared.carrier.available_frames(), 0);
        streams.set_gate(1);
        prepared.consumer_quiesced_epoch.store(1, Ordering::Release);
        streams.playback(1, &[0x4000_0000, -0x2000_0000, i32::MIN, 0]);
        let mut pcm = [0.0; 4];
        assert_eq!(
            prepared
                .carrier
                .read_interleaved(&mut pcm)
                .unwrap()
                .transferred_frames,
            2
        );
        assert_eq!(pcm, [0.5, -0.25, -1.0, 0.0]);
        admitted.store(2, Ordering::Release);
        streams.playback(3, &[i32::MIN, i32::MIN]);
        assert_eq!(prepared.carrier.available_frames(), 0);
    }

    #[test]
    fn mono_is_duplicated_and_reset_never_refills_before_consumer_discards() {
        let streams = Arc::new(Streams::new(1, Arc::new(AtomicU64::new(7))));
        let mut prepared = streams.prepare(8, 1024).unwrap();
        streams.set_gate(7);
        prepared.session.activate().unwrap();
        prepared.consumer_quiesced_epoch.store(1, Ordering::Release);
        streams.playback(0, &[-0x2000_0000]);
        prepared.reset_epoch.fetch_add(1, Ordering::AcqRel);
        streams.playback(1, &[0x4000_0000]);
        assert_eq!(prepared.producer_quiesced_epoch.load(Ordering::Acquire), 2);
        assert_eq!(prepared.carrier.discard(), 1);
        prepared.consumer_quiesced_epoch.store(2, Ordering::Release);
        streams.playback(2, &[0x4000_0000]);
        let mut pcm = [0.0; 2];
        assert_eq!(
            prepared
                .carrier
                .read_interleaved(&mut pcm)
                .unwrap()
                .transferred_frames,
            1
        );
        assert_eq!(pcm, [0.5, 0.5]);
        streams.retire();
        assert!(
            prepared
                .session
                .failure_flag()
                .unwrap()
                .load(Ordering::Acquire)
        );
        streams.playback(3, &[-0x2000_0000]);
        assert_eq!(prepared.carrier.available_frames(), 0);
    }
}
