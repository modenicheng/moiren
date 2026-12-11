//! USB/IP callbacks may take the transport mutex; Engine render only sees the
//! preallocated SPSC carrier and atomic reset fences. Conversion allocates nothing.
use crate::virtual_owner::{
    BoundaryProbe, PreparedVirtualMicrophone, PreparedVirtualPlayback, VirtualResourceSession,
};
use moiren_engine::{
    boundary::{AudioReader, AudioWriter, audio_bridge},
    host::{BackendError, OwnerStatus, UnavailableKind, UnsupportedKind},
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
    /// The USB/IP server's transport counters, attached to each lease's probe:
    /// control side only, one server per device attachment.
    transport: Mutex<Option<usbip_audio::StatsHandle>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    ticket: u64,
    producer: Option<Producer>,
    consumer: Option<Consumer>,
}

struct Producer {
    lease: Arc<Lease>,
    writer: AudioWriter<f32>,
    observed_ticket: u64,
}

struct Consumer {
    lease: Arc<Lease>,
    reader: AudioReader<f32>,
    observed_ticket: u64,
    next_frame: Option<u64>,
}

const CAPTURE_CHUNK_FRAMES: usize = 128;
const PCM24_SCALE: f32 = 8_388_608.0;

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
            transport: Mutex::default(),
            state: Mutex::default(),
        }
    }

    /// Attaches the counters of the USB/IP server serving this device to its
    /// probes, so the device timing panel can show transport lateness next to
    /// the graph's own XRUNs. Control side; called once per device attachment.
    pub(crate) fn attach_transport(&self, handle: usbip_audio::StatsHandle) {
        let state = self.state();
        if let Some(producer) = &state.producer {
            producer.lease.probe.attach_transport(handle.clone());
        }
        if let Some(consumer) = &state.consumer {
            consumer.lease.probe.attach_transport(handle.clone());
        }
        *self.transport.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle);
    }

    /// A lease starts its own boundary counters, and carries the transport
    /// handle attached so far.
    fn new_lease(&self) -> Lease {
        let lease = Lease::default();
        if let Some(handle) = self
            .transport
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            lease.probe.attach_transport(handle.clone());
        }
        lease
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
        state.synchronize(ticket);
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
            return Err(BackendError::ResourceUnavailable {
                kind: UnavailableKind::Busy,
                detail: "USB/IP playback lease unavailable".into(),
            });
        }
        let (writer, carrier) =
            audio_bridge(2, frames, budget).map_err(|error| BackendError::Unsupported {
                kind: UnsupportedKind::BoundaryLayout,
                detail: error.to_string(),
            })?;
        let lease = Arc::new(self.new_lease());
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

    pub(super) fn prepare_microphone(
        self: &Arc<Self>,
        frames: usize,
        budget: usize,
    ) -> Result<PreparedVirtualMicrophone, BackendError> {
        if !(1..=2).contains(&self.channels) {
            return Err(BackendError::Unsupported {
                kind: UnsupportedKind::CapabilityMissing,
                detail: "USB/IP microphone requires mono or stereo".into(),
            });
        }
        let mut state = self.state();
        if self.is_retired()
            || state
                .consumer
                .as_ref()
                .is_some_and(|c| !c.lease.stopped.load(Ordering::Acquire))
        {
            return Err(BackendError::ResourceUnavailable {
                kind: UnavailableKind::Busy,
                detail: "USB/IP microphone lease unavailable".into(),
            });
        }
        let (carrier, reader) =
            audio_bridge(2, frames, budget).map_err(|error| BackendError::Unsupported {
                kind: UnsupportedKind::BoundaryLayout,
                detail: error.to_string(),
            })?;
        let lease = Arc::new(self.new_lease());
        // Do not queue audio before the first Windows capture callback, even
        // if this replacement lease was prepared with an open ticket.
        lease.reset.fetch_add(1, Ordering::Relaxed);
        state.consumer = Some(Consumer {
            lease: lease.clone(),
            reader,
            observed_ticket: self.admitted_ticket(&state),
            next_frame: None,
        });
        Ok(PreparedVirtualMicrophone {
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
        state.synchronize(ticket);
    }
}

impl State {
    fn synchronize(&mut self, ticket: u64) {
        if let Some(producer) = &mut self.producer {
            producer.synchronize(ticket);
        }
        if let Some(consumer) = &mut self.consumer {
            consumer
                .lease
                .synchronize_ticket(&mut consumer.observed_ticket, ticket);
        }
    }
}

impl Lease {
    fn synchronize_ticket(&self, observed: &mut u64, ticket: u64) -> u64 {
        if ticket != *observed {
            *observed = ticket;
            self.reset.fetch_add(1, Ordering::AcqRel);
        }
        self.reset.load(Ordering::Acquire)
    }
}

impl Producer {
    fn synchronize(&mut self, ticket: u64) -> u64 {
        let epoch = self
            .lease
            .synchronize_ticket(&mut self.observed_ticket, ticket);
        self.lease.producer.store(epoch, Ordering::Release);
        epoch
    }
}

impl Consumer {
    fn synchronize(&mut self, frame: u64, frames: usize, ticket: u64) -> Option<u64> {
        if self
            .next_frame
            .replace(frame.wrapping_add(frames as u64))
            .is_some_and(|next| next != frame)
        {
            // A Windows client can stop issuing URBs without closing our
            // device. Do not play back queued audio from before the gap.
            self.lease.reset.fetch_add(1, Ordering::AcqRel);
        }
        let epoch = self
            .lease
            .synchronize_ticket(&mut self.observed_ticket, ticket);
        if self.lease.consumer.load(Ordering::Acquire) != epoch {
            if self.lease.producer.load(Ordering::Acquire) == epoch {
                self.reader.discard();
                self.lease.consumer.store(epoch, Ordering::Release);
            }
            return None;
        }
        Some(epoch)
    }

    fn encode(&mut self, output: &mut [i32], channels: usize) {
        // Keep the missing tail silent even if the graph publishes more frames
        // halfway through this USB packet.
        let requested = output.len() / channels;
        let available = self.reader.available_frames().min(requested);
        let mut scratch = [0.; CAPTURE_CHUNK_FRAMES * 2];
        for chunk in output[..available * channels].chunks_mut(CAPTURE_CHUNK_FRAMES * channels) {
            let scratch = &mut scratch[..chunk.len() / channels * 2];
            self.reader
                .read_interleaved(scratch)
                .expect("complete stereo carrier frames");
            for (dst, src) in chunk
                .chunks_exact_mut(channels)
                .zip(scratch.as_chunks::<2>().0)
            {
                for (word, &sample) in dst.iter_mut().zip(src) {
                    *word = pcm_word(sample);
                }
            }
        }
        if available < requested {
            self.lease.probe.record_transport_xrun();
        }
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

    fn capture(&self, frame: u64, samples: &mut [i32]) {
        samples.fill(0);
        if samples.is_empty()
            || !(1..=2).contains(&self.channels)
            || !samples.len().is_multiple_of(self.channels)
        {
            return;
        }
        let mut state = self.state();
        let ticket = self.admitted_ticket(&state);
        let Some(consumer) = &mut state.consumer else {
            return;
        };
        let lease_is_live = |lease: &Lease| {
            !self.is_retired()
                && !lease.stopped.load(Ordering::Acquire)
                && lease.active.load(Ordering::Acquire)
        };
        if !lease_is_live(&consumer.lease) {
            return;
        }
        let Some(epoch) = consumer.synchronize(frame, samples.len() / self.channels, ticket) else {
            return;
        };
        if ticket == 0 {
            return;
        }
        consumer.encode(samples, self.channels);
        // The Engine or service can request revocation without taking the
        // transport mutex. Do not return a packet that raced a visible reset.
        if !lease_is_live(&consumer.lease)
            || self.admission.load(Ordering::Acquire) != ticket
            || consumer.lease.reset.load(Ordering::Acquire) != epoch
        {
            samples.fill(0);
        }
    }
}

fn pcm_sample(word: i32) -> f32 {
    // usbip-audio uses the raw left-aligned, signed 24-in-32 container.
    (word >> 8) as f32 * (1.0 / PCM24_SCALE)
}

fn pcm_word(sample: f32) -> i32 {
    let sample = crate::codec::finite(f64::from(sample));
    let scale = f64::from(PCM24_SCALE);
    let quantized = (sample.clamp(-1.0, 1.0) * scale)
        .round()
        .clamp(-scale, scale - 1.0) as i32;
    quantized.wrapping_shl(8)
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

    fn acknowledge_producer(prepared: &PreparedVirtualMicrophone) -> u64 {
        let epoch = prepared.reset_epoch.load(Ordering::Acquire);
        prepared
            .producer_quiesced_epoch
            .store(epoch, Ordering::Release);
        epoch
    }

    #[test]
    fn microphone_encodes_stereo_pcm24_and_zero_fills_short_or_invalid_packets() {
        let streams = Arc::new(Streams::new(2, Arc::new(AtomicU64::new(1))));
        let mut prepared = streams.prepare_microphone(256, 4096).unwrap();
        assert!(matches!(prepared.session.status(), OwnerStatus::Starting));
        prepared.session.activate().unwrap();
        assert!(matches!(prepared.session.status(), OwnerStatus::Running));
        let mut packet = [42; 8];
        streams.capture(0, &mut packet);
        assert_eq!(packet, [0; 8]);
        streams.set_gate(1);
        acknowledge_producer(&prepared);
        streams.capture(4, &mut packet);
        assert_eq!(packet, [0; 8]);
        let input = [0.5, -0.25, f32::NAN, f32::INFINITY, 1.5, -2.0];
        prepared.carrier.write_interleaved(&input).unwrap();
        // An incomplete frame neither leaks a sentinel nor consumes PCM.
        let mut malformed = [42; 3];
        streams.capture(8, &mut malformed);
        assert_eq!(malformed, [0; 3]);
        streams.capture(8, &mut packet);
        assert_eq!(
            packet,
            [0x4000_0000, -0x2000_0000, 0, 0, 0x7fff_ff00, i32::MIN, 0, 0]
        );
        assert_eq!(prepared.probe.snapshot().xruns, 1);
    }

    #[test]
    fn microphone_encodes_mono_from_slot_zero_across_bounded_scratch_chunks() {
        let streams = Arc::new(Streams::new(1, Arc::new(AtomicU64::new(1))));
        let frames = CAPTURE_CHUNK_FRAMES + 1;
        let mut prepared = streams.prepare_microphone(frames, 4096).unwrap();
        prepared.session.activate().unwrap();
        streams.set_gate(1);
        acknowledge_producer(&prepared);
        streams.capture(0, &mut [42]);
        prepared
            .carrier
            .write_frames((0..frames).map(|i| [if i % 2 == 0 { 0.5 } else { -0.25 }, 0.75]))
            .unwrap();
        let mut packet = [42; CAPTURE_CHUNK_FRAMES + 2];
        streams.capture(1, &mut packet);
        for (i, &word) in packet[..frames].iter().enumerate() {
            assert_eq!(
                word,
                if i % 2 == 0 {
                    0x4000_0000
                } else {
                    -0x2000_0000
                }
            );
        }
        assert_eq!(packet[frames], 0);
    }

    #[test]
    fn microphone_discards_old_audio_only_after_graph_quiesces() {
        let admission = Arc::new(AtomicU64::new(1));
        let streams = Arc::new(Streams::new(2, admission.clone()));
        let mut prepared = streams.prepare_microphone(8, 1024).unwrap();
        streams.set_gate(1);
        prepared.session.activate().unwrap();
        let epoch = acknowledge_producer(&prepared);
        let mut packet = [42; 2];
        streams.capture(0, &mut packet);
        assert_eq!(packet, [0; 2]);
        prepared.carrier.write_interleaved(&[1.0; 2]).unwrap();
        admission.store(2, Ordering::Release);
        streams.set_gate(2);
        streams.capture(1, &mut packet);
        assert_eq!(packet, [0; 2]);
        assert_eq!(
            prepared.consumer_quiesced_epoch.load(Ordering::Acquire),
            epoch
        );
        // An old write that crossed the reset is discarded as well.
        prepared.carrier.write_interleaved(&[1.0; 2]).unwrap();
        let epoch = acknowledge_producer(&prepared);
        streams.capture(2, &mut packet);
        assert_eq!(packet, [0; 2]);
        assert_eq!(
            prepared.consumer_quiesced_epoch.load(Ordering::Acquire),
            epoch
        );
        prepared.carrier.write_interleaved(&[0.5, -0.25]).unwrap();
        streams.capture(3, &mut packet);
        assert_eq!(packet, [0x4000_0000, -0x2000_0000]);
    }

    #[test]
    fn microphone_capture_gap_does_not_replay_audio_from_before_the_gap() {
        let streams = Arc::new(Streams::new(1, Arc::new(AtomicU64::new(1))));
        let mut prepared = streams.prepare_microphone(8, 1024).unwrap();
        prepared.session.activate().unwrap();
        streams.set_gate(1);
        acknowledge_producer(&prepared);
        let mut packet = [42];
        streams.capture(0, &mut packet);
        prepared.carrier.write_interleaved(&[1.0; 2]).unwrap();
        streams.capture(2000, &mut packet);
        assert_eq!(packet, [0]);
        acknowledge_producer(&prepared);
        streams.capture(2001, &mut packet);
        assert_eq!(packet, [0]);
        prepared.carrier.write_interleaved(&[-0.5, 0.0]).unwrap();
        streams.capture(2002, &mut packet);
        assert_eq!(packet, [-0x4000_0000]);
    }

    #[test]
    fn microphone_checks_budget_and_releases_its_lease_for_a_fresh_session() {
        let streams = Arc::new(Streams::new(1, Arc::new(AtomicU64::new(1))));
        assert!(streams.prepare_microphone(8, 63).is_err());
        let mut prepared = streams.prepare_microphone(8, 64).unwrap();
        assert!(streams.prepare_microphone(8, 64).is_err());
        streams.set_gate(1);
        prepared.session.activate().unwrap();
        acknowledge_producer(&prepared);
        let mut packet = [42];
        streams.capture(0, &mut packet);
        prepared.carrier.write_interleaved(&[1.0; 2]).unwrap();
        prepared.session.stop_and_join().unwrap();
        streams.capture(1, &mut packet);
        assert_eq!(packet, [0]);
        let replacement = streams.prepare_microphone(8, 128).unwrap();
        assert_eq!(replacement.carrier.available_frames(), 8);
        streams.retire();
        assert!(
            replacement
                .session
                .failure_flag()
                .unwrap()
                .load(Ordering::Acquire)
        );
        assert!(replacement.session.activate().is_err());
        assert!(streams.prepare_microphone(8, 128).is_err());
    }
}
