use super::*;
use crate::native::{NativeRecoveryRequest, NativeStream, StereoFrame};
use crate::virtual_owner::{
    BoundaryProbe, ClockWake, PreparedVirtualMicrophone, PreparedVirtualPlayback,
    VirtualBoundaryRequest, VirtualRealtimeClock, VirtualResourceSession,
};
use moiren_engine::{
    boundary::{AudioReader, AudioWriter, audio_bridge},
    host::{AbsentKind, OwnerStatus, UnavailableKind},
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Probe {
    pub prepared: AtomicUsize,
    pub activated: AtomicUsize,
    pub cancelled: AtomicUsize,
    pub joined: AtomicUsize,
    pub dropped: AtomicUsize,
    pub clock_prepared: AtomicUsize,
    pub requests: Mutex<Vec<VirtualBoundaryRequest>>,
    pub playback: Mutex<Vec<AudioWriter<f32>>>,
    pub microphones: Mutex<Vec<AudioReader<f32>>>,
    pub fail_playback: Arc<AtomicBool>,
    pub fail_activation: AtomicBool,
}

pub(super) struct FakeProvider {
    pub probe: Arc<Probe>,
    pub fail_microphone: bool,
    pub short_carrier: bool,
}
impl FakeProvider {
    pub fn new(probe: Arc<Probe>) -> Self {
        Self {
            probe,
            fail_microphone: false,
            short_carrier: false,
        }
    }
    fn session(
        &self,
        request: VirtualBoundaryRequest,
        playback: bool,
    ) -> Box<dyn VirtualResourceSession> {
        self.probe.prepared.fetch_add(1, Ordering::AcqRel);
        self.probe.requests.lock().unwrap().push(request);
        Box::new(FakeSession {
            probe: self.probe.clone(),
            active: AtomicBool::new(false),
            failed: playback.then(|| self.probe.fail_playback.clone()),
        })
    }
    fn carrier(&self) -> (AudioWriter<f32>, AudioReader<f32>) {
        audio_bridge(2, if self.short_carrier { 1 } else { 16_384 }, 1 << 20).unwrap()
    }
}
impl VirtualBoundaryProvider for FakeProvider {
    fn prepare_playback(
        &self,
        request: VirtualBoundaryRequest,
        _: &CancellationToken,
    ) -> Result<PreparedVirtualPlayback, BackendError> {
        let (mut writer, reader) = self.carrier();
        if !self.short_carrier {
            let capture = if self.probe.playback.lock().unwrap().is_empty() {
                [0.25, -0.5]
            } else {
                [-0.25, 0.5]
            };
            let samples = capture.repeat(12_288);
            writer.write_interleaved(&samples).unwrap();
        }
        self.probe.playback.lock().unwrap().push(writer);
        Ok(PreparedVirtualPlayback {
            carrier: reader,
            reset_epoch: Arc::new(AtomicU64::new(0)),
            producer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            consumer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            probe: Arc::new(BoundaryProbe::default()),
            session: self.session(request, true),
        })
    }
    fn prepare_microphone(
        &self,
        request: VirtualBoundaryRequest,
        _: &CancellationToken,
    ) -> Result<PreparedVirtualMicrophone, BackendError> {
        if self.fail_microphone {
            return Err(BackendError::ResourceUnavailable {
                kind: UnavailableKind::PlatformFailure,
                detail: "injected microphone preparation".into(),
            });
        }
        let (writer, reader) = self.carrier();
        self.probe.microphones.lock().unwrap().push(reader);
        Ok(PreparedVirtualMicrophone {
            carrier: writer,
            reset_epoch: Arc::new(AtomicU64::new(0)),
            producer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            consumer_quiesced_epoch: Arc::new(AtomicU64::new(0)),
            probe: Arc::new(BoundaryProbe::default()),
            session: self.session(request, false),
        })
    }
}

struct FakeSession {
    probe: Arc<Probe>,
    active: AtomicBool,
    failed: Option<Arc<AtomicBool>>,
}
impl VirtualResourceSession for FakeSession {
    fn activate(&self) -> Result<(), BackendError> {
        if self.probe.fail_activation.load(Ordering::Acquire) {
            return Err(session_error());
        }
        self.probe.activated.fetch_add(1, Ordering::AcqRel);
        self.active.store(true, Ordering::Release);
        Ok(())
    }
    fn cancel(&self) {
        self.probe.cancelled.fetch_add(1, Ordering::AcqRel);
        self.active.store(false, Ordering::Release);
    }
    fn status(&self) -> OwnerStatus {
        if self
            .failed
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            OwnerStatus::Failed(session_error())
        } else if self.active.load(Ordering::Acquire) {
            OwnerStatus::Running
        } else {
            OwnerStatus::Starting
        }
    }
    fn failure_flag(&self) -> Option<Arc<AtomicBool>> {
        self.failed.clone()
    }
    fn stop_and_join(self: Box<Self>) -> Result<(), BackendError> {
        self.probe.joined.fetch_add(1, Ordering::AcqRel);
        if self
            .failed
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            Err(session_error())
        } else {
            Ok(())
        }
    }
}
impl Drop for FakeSession {
    fn drop(&mut self) {
        self.probe.dropped.fetch_add(1, Ordering::AcqRel);
    }
}
pub(super) fn session_error() -> BackendError {
    BackendError::ResourceUnavailable {
        kind: UnavailableKind::PlatformFailure,
        detail: "injected VAD session failure".into(),
    }
}

pub(super) struct FakeClockFactory(pub Arc<Probe>);
impl VirtualClockFactory for FakeClockFactory {
    fn prepare(&self, _: crate::StopSignal) -> Result<Box<dyn VirtualRealtimeClock>, BackendError> {
        self.0.clock_prepared.fetch_add(1, Ordering::AcqRel);
        Ok(Box::new(FakeClock { now: 0, waits: 0 }))
    }
}
struct FakeClock {
    now: u64,
    waits: usize,
}
impl VirtualRealtimeClock for FakeClock {
    fn frequency(&self) -> u64 {
        96_000
    }
    fn now_ticks(&mut self) -> Result<u64, BackendError> {
        Ok(self.now)
    }
    fn wait_ticks(&mut self, ticks: u64) -> Result<ClockWake, BackendError> {
        // Finite even after an assertion unwinds; defensive owner Drop can join.
        if self.waits == 2048 {
            return Ok(ClockWake::Stopped);
        }
        self.waits += 1;
        self.now += ticks;
        std::thread::sleep(Duration::from_millis(1));
        Ok(ClockWake::Timer)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Faults {
    pub open: bool,
    pub start: bool,
    pub wait: bool,
    pub stop: bool,
    pub release: bool,
    pub drop: bool,
    pub recover: bool,
    pub wrong_rate: bool,
    pub wrong_format: bool,
    pub wrong_period: bool,
    /// `stop()` blocks on the teardown gate — a wedged driver release.
    pub hang_stop: bool,
    /// `wait()` blocks on the teardown gate from the first call — a worker
    /// wedged mid-run.
    pub hang_wait: bool,
}

/// One-shot release latch: fake factories block on [`Gate::wait`] like a
/// wedged driver call until the test opens (or never opens) the gate. The
/// entry count lets tests prove the wedged call was actually entered before
/// they cancel — otherwise a worker can observe the stop before it ever
/// blocks, and the teardown under test never happens.
#[derive(Clone, Default)]
pub(super) struct Gate {
    latch: Arc<(Mutex<bool>, std::sync::Condvar)>,
    entered: Arc<AtomicUsize>,
}
impl Gate {
    pub fn wait(&self) {
        self.entered.fetch_add(1, Ordering::AcqRel);
        let (lock, cvar) = &*self.latch;
        let mut opened = lock.lock().unwrap();
        while !*opened {
            opened = cvar.wait(opened).unwrap();
        }
    }
    pub fn open(&self) {
        let (lock, cvar) = &*self.latch;
        let mut opened = lock.lock().unwrap();
        *opened = true;
        cvar.notify_all();
    }
    /// How many callers are inside (or have passed through) `wait` while the
    /// gate is still closed.
    pub fn entered(&self) -> usize {
        self.entered.load(Ordering::Acquire)
    }
}

#[derive(Default)]
pub(super) struct NativeProbe {
    pub opened: AtomicUsize,
    pub started: AtomicUsize,
    pub stopped: AtomicUsize,
    pub released: AtomicUsize,
    pub dropped: AtomicUsize,
    pub written: AtomicUsize,
    pub marker_frames: AtomicUsize,
    pub master_groups: AtomicUsize,
}
pub(super) struct FakeNativeDevices {
    pub probe: Arc<NativeProbe>,
    pub faults: Faults,
    /// Endpoints that report absence at resolve time, driving the null-stream
    /// preparation path.
    pub absent: Vec<String>,
    /// Device loss between a successful resolve and native open.
    pub absent_on_open: Vec<String>,
    /// Endpoints whose stream dies with the runtime-unplug absence error on
    /// its first run-loop wait — a device removed mid-run.
    pub unplug: Vec<String>,
    /// Endpoints whose stream open blocks on `hang_gate` before returning —
    /// a wedged driver activation.
    pub hang: Vec<String>,
    pub hang_gate: Gate,
    /// When set, every stream open joins this barrier first: proves group
    /// opens actually run concurrently (a serial wave would time out).
    pub open_barrier: Option<Arc<std::sync::Barrier>>,
    /// Releases the `hang_stop`/`hang_wait` injections.
    pub teardown_gate: Gate,
}
impl NativeDevices for FakeNativeDevices {
    fn resolve(
        &self,
        selector: &EndpointSelector,
        _: DeviceOptions,
        _: bool,
    ) -> Result<Resolved, BackendError> {
        match selector {
            EndpointSelector::PinnedEndpoint { endpoint_id, .. } => {
                if self.absent.iter().any(|id| id == endpoint_id) {
                    Ok(Resolved::Absent)
                } else {
                    Ok(Resolved::Native(endpoint_id.clone()))
                }
            }
            _ => Err(unsupported(
                UnsupportedKind::InvalidSelector,
                "fake requires pinned identity",
            )),
        }
    }
    fn factory(&self, group: &Group, rate: u32) -> Result<StreamFactory, BackendError> {
        // Keep duplex validation in the fake path as well.
        if group.backend == AudioBackend::Asio {
            asio_session_options(
                group.input.as_ref().map(|d| d.device),
                group.output.as_ref().map(|d| d.device),
                rate,
            )?;
        }
        self.probe
            .master_groups
            .fetch_add(usize::from(group.master()), Ordering::AcqRel);
        let probe = self.probe.clone();
        let faults = self.faults;
        let hangs = self.hang.contains(&group.id);
        let lost_on_open = self.absent_on_open.contains(&group.id);
        let unplugs = self.unplug.contains(&group.id);
        let hang_gate = self.hang_gate.clone();
        let open_barrier = self.open_barrier.clone();
        let teardown_gate = self.teardown_gate.clone();
        let device = group
            .input
            .as_ref()
            .or(group.output.as_ref())
            .unwrap()
            .device;
        let info = NativeStreamInfo {
            sample_rate: if faults.wrong_rate {
                32_000
            } else {
                device.hardware_sample_rate.unwrap_or(rate)
            },
            format: if faults.wrong_format {
                SampleFormat::Pcm16
            } else {
                match device.sample_format {
                    SampleFormat::Native => SampleFormat::Float32,
                    format => format,
                }
            },
            buffer_frames: if faults.wrong_period {
                512
            } else {
                device.period_frames.unwrap_or(128) as u32
            },
            channels: 2,
        };
        Ok(Box::new(move || {
            probe.opened.fetch_add(1, Ordering::AcqRel);
            if let Some(barrier) = &open_barrier {
                barrier.wait();
            }
            if hangs {
                hang_gate.wait();
            }
            if lost_on_open {
                return Err(absence_error());
            }
            if faults.open {
                return Err(native_error("open"));
            }
            Ok(Box::new(FakeNative {
                info,
                probe,
                faults,
                unplug: unplugs,
                teardown_gate,
            }))
        }))
    }
}
struct FakeNative {
    info: NativeStreamInfo,
    probe: Arc<NativeProbe>,
    faults: Faults,
    /// This endpoint's device is yanked mid-run: `wait()` dies with the
    /// runtime-unplug absence error.
    unplug: bool,
    teardown_gate: Gate,
}
impl NativeStream for FakeNative {
    fn info(&self) -> NativeStreamInfo {
        self.info
    }
    fn start(&mut self) -> Result<(), BackendError> {
        if self.faults.start {
            return Err(native_error("start"));
        }
        self.probe.started.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
    fn stop(&mut self) -> Result<(), BackendError> {
        self.probe.stopped.fetch_add(1, Ordering::AcqRel);
        if self.faults.hang_stop {
            self.teardown_gate.wait();
        }
        if self.faults.stop {
            Err(native_error("stop"))
        } else {
            Ok(())
        }
    }
    fn release(&mut self) -> Result<(), BackendError> {
        self.probe.released.fetch_add(1, Ordering::AcqRel);
        if self.faults.release {
            Err(native_error("release"))
        } else {
            Ok(())
        }
    }
    fn recovery_request(&self) -> Option<NativeRecoveryRequest> {
        self.faults.recover.then_some(NativeRecoveryRequest::Reset)
    }
    fn wait(&mut self, _: Duration) -> Result<bool, BackendError> {
        if self.faults.hang_wait {
            self.teardown_gate.wait();
        }
        if self.unplug {
            // The device was yanked mid-run: the runtime-unplug absence class.
            return Err(absence_error());
        }
        if self.faults.wait {
            return Err(native_error("wait"));
        }
        std::thread::sleep(Duration::from_millis(1));
        Ok(true)
    }
    fn read(&mut self, output: &mut [StereoFrame]) -> Result<usize, BackendError> {
        output.fill([0.25, -0.5]);
        Ok(output.len())
    }
    fn write(&mut self, input: &[StereoFrame]) -> Result<usize, BackendError> {
        self.probe.written.fetch_add(input.len(), Ordering::AcqRel);
        self.probe.marker_frames.fetch_add(
            input.iter().filter(|frame| frame[0].abs() > 0.01).count(),
            Ordering::AcqRel,
        );
        Ok(input.len())
    }
}
impl Drop for FakeNative {
    fn drop(&mut self) {
        self.probe.dropped.fetch_add(1, Ordering::AcqRel);
        assert!(!self.faults.drop, "injected native drop panic");
    }
}
pub(super) fn native_error(phase: &str) -> BackendError {
    BackendError::Failed(format!("injected native {phase} failure"))
}
/// The runtime-unplug absence class a real WASAPI stream reports from its
/// endpoint-invalidation latch.
pub(super) fn absence_error() -> BackendError {
    BackendError::ResourceAbsent {
        kind: AbsentKind::RemovedOrInactive,
        detail: "selected WASAPI endpoint was removed or became inactive".into(),
    }
}
pub(super) fn wait_until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !condition() {
        assert!(Instant::now() < deadline, "fake owner watchdog");
        std::thread::yield_now();
    }
}
