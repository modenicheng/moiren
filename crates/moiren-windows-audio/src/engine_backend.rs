//! Resolve intent on control, then negotiate every native stream on its owner.
mod absence;
pub(crate) mod observations;
#[cfg(windows)]
mod owner;
mod physical;
#[cfg(any(windows, test))]
mod recovery;

#[cfg(windows)]
pub use observations::{
    ProfessionalObservationSnapshot, ProfessionalObservations, ProfessionalPrepareProgress,
    ProfessionalStreamObservation, QueuedBoundaryTiming, StreamEndpoint,
};

use crate::bridge::{ProcessSource, Tone, unsupported};
use crate::native::NativeStreamInfo;
use crate::resample::StereoResampler;
use crate::virtual_owner::{
    ProjectClock, QpcClockFactory, VirtualBoundaryProvider, VirtualClockFactory,
    VirtualPreparedTransport,
};
use absence::{AbsenceMonitor, AbsentDevice, RuntimeAbsent, StuckOpens};
use moiren_core::graph::NodeId;
use moiren_engine::{
    audio_config::{AudioBackend, SAMPLE_RATES, SampleFormat},
    boundary::{ClockRole, ConstantSource, DiscardSink},
    compiler::NodeBindings,
    host::{
        BackendError, CancellationToken, EngineBackend, NodeConfig, PrepareMode, PrepareRequest,
        PreparedBackend, UnavailableKind, UnsupportedKind,
    },
    node::{
        DeviceMode, DeviceOptions, EndpointSelector, InputSource, OutputTarget,
        UNBOUND_SOFTWARE_NAME,
    },
    sample::ProcessingSample,
};
use observations::Counters;
#[cfg(test)]
use owner::StreamFactory;
use owner::{AuxiliaryOwner, Transport};
#[cfg(test)]
use physical::{Group, Resolved, asio_session_options};
use physical::{NativeDevices, PhysicalDevices, SystemNativeDevices, system_endpoint_resolve};
use recovery::RecoveryMonitor;
use std::{
    marker::PhantomData,
    sync::Arc,
    time::{Duration, Instant},
};
#[cfg(test)]
use validation::requested_clock;

/// Preparation budget charged per native IO node: 32 bytes per capacity
/// frame — two stereo-f64 (`StereoFrame`) spans, covering the node's queue
/// ring plus the boundary resampler's frame buffer on the render side.
const NATIVE_IO_BUDGET_BYTES_PER_FRAME: usize = 32;
/// Fixed per-IO-node margin on top of the per-frame budget: 128 KiB of
/// headroom above the capacity-scaled estimate.
const NATIVE_IO_BUDGET_FIXED_MARGIN_BYTES: usize = 131_072;

/// Deadline for one native group open (issue #105 decision D1): healthy
/// devices negotiate in well under a second per stage, while a wedged
/// endpoint can block for a minute — this bound converts that hang into a
/// null-stream degradation instead of a frozen session start.
const OPEN_DEADLINE: Duration = Duration::from_secs(10);
/// How often the parallel handshake collector re-checks cancellation while
/// waiting for open settlements.
const OPEN_POLL_SLICE: Duration = Duration::from_millis(20);

#[cfg(test)]
#[path = "engine_backend/tests.rs"]
mod virtual_tests;

mod validation;
mod virtual_io;
use validation::validate;

/// Re-resolves one absent device to its native id (`None` = missing from
/// enumeration right now); production asks the enumerator/registry.
type AbsenceProbe = Arc<dyn Fn(&AbsentDevice) -> Option<String> + Send + Sync>;

pub struct ProfessionalBackend<S: ProcessingSample> {
    observations: ProfessionalObservations,
    recovery: RecoveryMonitor,
    absence: AbsenceMonitor,
    absence_probe: AbsenceProbe,
    /// Endpoints whose open was abandoned past the deadline in this backend
    /// instance's session (D3): re-prepares keep them as null streams until
    /// the device is observed missing or the user applies again.
    stuck: Arc<StuckOpens>,
    /// Endpoints whose RUNNING stream failed with an absence-class error (the
    /// runtime unplug): re-prepares keep them as null streams until the device
    /// is observed missing once — the re-plug signal — or the user applies
    /// again with a fresh backend.
    runtime_absent: Arc<RuntimeAbsent>,
    /// Per-group open deadline; production uses [`OPEN_DEADLINE`].
    open_timeout: Duration,
    virtual_provider: Option<Arc<dyn VirtualBoundaryProvider>>,
    virtual_clock: Arc<dyn VirtualClockFactory>,
    virtual_timeline: Arc<std::sync::atomic::AtomicU64>,
    marker: PhantomData<S>,
}
impl<S: ProcessingSample> ProfessionalBackend<S> {
    pub fn new() -> Result<Self, BackendError> {
        Ok(Self {
            observations: ProfessionalObservations::default(),
            recovery: RecoveryMonitor::default(),
            absence: AbsenceMonitor::default(),
            absence_probe: Arc::new(system_endpoint_resolve),
            stuck: Arc::default(),
            runtime_absent: Arc::default(),
            open_timeout: OPEN_DEADLINE,
            virtual_provider: None,
            virtual_clock: Arc::new(QpcClockFactory),
            virtual_timeline: Arc::default(),
            marker: PhantomData,
        })
    }
    pub fn observations(&self) -> ProfessionalObservations {
        self.observations.clone()
    }
    /// Enable virtual resource preparation without changing physical settings.
    pub fn with_virtual_provider(mut self, provider: Arc<dyn VirtualBoundaryProvider>) -> Self {
        self.virtual_provider = Some(provider);
        self
    }
    /// Select the clock used only when there are no physical render outputs.
    pub fn with_virtual_clock_factory(mut self, clock: Arc<dyn VirtualClockFactory>) -> Self {
        self.virtual_clock = clock;
        self
    }
    /// Shorten the native open deadline (tests bound abandoned-open
    /// behavior without sleeping for the production bound).
    #[cfg(test)]
    pub(crate) fn with_open_timeout(mut self, timeout: Duration) -> Self {
        self.open_timeout = timeout;
        self
    }
    /// Replace the absent-device return probe (tests flip device presence
    /// without touching the enumerator or the registry). The probe resolves
    /// the selector to its native id — `None` means the device is missing
    /// from enumeration right now.
    #[cfg(test)]
    pub(crate) fn with_absence_probe(mut self, probe: AbsenceProbe) -> Self {
        self.absence_probe = probe;
        self
    }
}

impl<S: ProcessingSample> EngineBackend<S> for ProfessionalBackend<S> {
    fn poll_resource(&self) -> Option<moiren_engine::host::ResourceEvent> {
        self.recovery
            .poll()
            .or_else(|| {
                self.virtual_provider
                    .as_ref()
                    .and_then(|p| p.poll_resource())
            })
            .or_else(|| {
                let probe = self.absence_probe.clone();
                let stuck = self.stuck.clone();
                let runtime_absent = self.runtime_absent.clone();
                // A device that enumerates has "returned" — unless its open
                // was abandoned past the deadline and it has not been seen
                // missing since (D3), or its running stream died of device
                // removal and no re-plug (a missing sighting) has cleared the
                // verdict yet. The first observation of a missing endpoint
                // clears both verdicts: a re-plug re-created the device
                // instance, so the next sighting may open promptly. The
                // check runs on the watch's own bounded probe thread (audit
                // X9), never on this host control thread.
                let check: absence::AbsenceCheck = Arc::new(move |device| match probe(device) {
                    Some(id) => {
                        !stuck.is_stuck(device.backend, &id)
                            && !runtime_absent.is_marked(device.backend, &device.selector, &id)
                    }
                    None => {
                        stuck.clear(device.backend, device.native_id.as_deref());
                        runtime_absent.clear_id(device.backend, device.native_id.as_deref());
                        false
                    }
                });
                self.absence.poll(check)
            })
    }
    fn prepare(
        &self,
        request: PrepareRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<PreparedBackend<S>, BackendError> {
        self.prepare_with_native(request, cancel, &SystemNativeDevices)
    }
}

impl<S: ProcessingSample> ProfessionalBackend<S> {
    fn prepare_with_native(
        &self,
        request: PrepareRequest<'_>,
        cancel: &CancellationToken,
        native: &dyn NativeDevices,
    ) -> Result<PreparedBackend<S>, BackendError> {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let rate = validate(&request)?;
        let mut bindings = NodeBindings::new();
        virtual_io::prepare(self, &request, rate, &mut bindings, cancel)?;
        if request.mode == PrepareMode::Update {
            validate_update_io(&request, rate, &mut bindings)?;
            return Ok(PreparedBackend {
                bindings,
                transport: None,
            });
        }
        let capacity = io_budget(&request)?;
        let mut transport = Box::new(Transport::<S>::new(
            request.owner_generation,
            self.observations.clone(),
        ));
        let physical = prepare_nodes(
            self,
            &request,
            native,
            rate,
            capacity,
            &mut bindings,
            transport.as_mut(),
            cancel,
        )?;
        let clock = prepare_physical_groups(
            self,
            &request,
            native,
            rate,
            capacity,
            &mut bindings,
            transport.as_mut(),
            cancel,
            physical,
        )?;
        assemble_transport(self, bindings, transport, clock, cancel)
    }
}

/// Stage 1 (Update fast path): validate that a live-transport update only
/// rebinds software sources to the still-matching native IO configuration.
fn validate_update_io<S: ProcessingSample>(
    request: &PrepareRequest<'_>,
    rate: u32,
    bindings: &mut NodeBindings<S>,
) -> Result<(), BackendError> {
    for (&node, config) in &request.project.nodes {
        if request.reuse.iter().any(|&(reused, _)| reused == node) {
            continue;
        }
        match config {
            NodeConfig::Input(input) => match &input.source {
                InputSource::Software { name } if name == UNBOUND_SOFTWARE_NAME => bindings
                    .bind_source(
                        node,
                        ConstantSource {
                            channels: input.channels,
                            value: 0.0,
                        },
                    )
                    .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?,
                InputSource::Software { name } => bindings
                    .bind_source(node, Tone::new(name, rate)?)
                    .map_err(|error| unsupported(UnsupportedKind::InvalidSelector, error))?,
                InputSource::VirtualPlayback { .. } => {}
                _ => {
                    return Err(unsupported(
                        UnsupportedKind::InvalidRequest,
                        "native IO changes require a stopped professional transport",
                    ));
                }
            },
            NodeConfig::Output(output)
                if matches!(output.target, OutputTarget::VirtualMicrophone { .. }) => {}
            NodeConfig::Output(output)
                if matches!(
                    &output.target,
                    OutputTarget::Software { name } if name == UNBOUND_SOFTWARE_NAME
                ) =>
            {
                bindings
                    .bind_sink(
                        node,
                        DiscardSink {
                            channels: output.channels,
                        },
                    )
                    .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
            }
            NodeConfig::Output(_) => {
                return Err(unsupported(
                    UnsupportedKind::InvalidRequest,
                    "native IO changes require a stopped professional transport",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Stage 2: check the native queue budget and return the per-node capacity.
fn io_budget(request: &PrepareRequest<'_>) -> Result<usize, BackendError> {
    let io_count = request
        .project
        .nodes
        .values()
        .filter(|c| match c {
            NodeConfig::Input(input) => !matches!(
                &input.source,
                InputSource::Software { name } if name == UNBOUND_SOFTWARE_NAME
            ),
            NodeConfig::Output(output) => !matches!(
                &output.target,
                OutputTarget::Software { name } if name == UNBOUND_SOFTWARE_NAME
            ),
            _ => false,
        })
        .count();
    let capacity = (request.project.processing.engine.max_block_frames * 8).max(16384);
    let prepared_bytes = io_count
        .checked_mul(
            capacity * NATIVE_IO_BUDGET_BYTES_PER_FRAME + NATIVE_IO_BUDGET_FIXED_MARGIN_BYTES,
        )
        .ok_or_else(|| {
            unsupported(
                UnsupportedKind::InvalidRequest,
                "native queue budget overflow",
            )
        })?;
    if prepared_bytes > request.project.processing.audio_byte_budget {
        return Err(unsupported(
            UnsupportedKind::InvalidRequest,
            "professional native queues/SRC exceed the audio preparation budget",
        ));
    }
    Ok(capacity)
}

/// Stage 3: dispatch prepared nodes to software, process-loopback or physical
/// endpoints, binding sources and returning the physical endpoint groups.
#[allow(clippy::too_many_arguments)]
fn prepare_nodes<S: ProcessingSample>(
    backend: &ProfessionalBackend<S>,
    request: &PrepareRequest<'_>,
    native: &dyn NativeDevices,
    rate: u32,
    capacity: usize,
    bindings: &mut NodeBindings<S>,
    transport: &mut Transport<S>,
    cancel: &CancellationToken,
) -> Result<PhysicalDevices, BackendError> {
    let mut physical = PhysicalDevices::default();
    let mut processes = Vec::new();
    for (&node, config) in &request.project.nodes {
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        let (selector, input, device) = match config {
            NodeConfig::Input(input) => match &input.source {
                InputSource::Software { name } if name == UNBOUND_SOFTWARE_NAME => {
                    bindings
                        .bind_source(
                            node,
                            ConstantSource {
                                channels: input.channels,
                                value: 0.0,
                            },
                        )
                        .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
                    continue;
                }
                InputSource::Software { name } => {
                    bindings
                        .bind_source(node, Tone::new(name, rate)?)
                        .map_err(|error| unsupported(UnsupportedKind::InvalidSelector, error))?;
                    continue;
                }
                InputSource::Application { executable, .. } => {
                    validation::validate_device(input.device)?;
                    if input.device.mode != DeviceMode::Shared
                        || input
                            .device
                            .hardware_sample_rate
                            .is_some_and(|r| r != 48000 && r != rate)
                        || !matches!(
                            input.device.sample_format,
                            SampleFormat::Native | SampleFormat::Float32
                        )
                    {
                        return Err(unsupported(
                            UnsupportedKind::InvalidRequest,
                            "process loopback requires a Shared 48 kHz f32 stream",
                        ));
                    }
                    let identity = process_selector(executable)?;
                    if processes.contains(&identity) {
                        return Err(unsupported(
                            UnsupportedKind::InvalidRequest,
                            "duplicate process capture ownership",
                        ));
                    }
                    processes.push(identity);
                    prepare_process(
                        node,
                        input.device,
                        identity,
                        rate,
                        capacity,
                        bindings,
                        transport,
                        cancel,
                    )?;
                    continue;
                }
                InputSource::Physical(selector) => (selector, true, input.device),
                InputSource::VirtualPlayback { .. } => continue,
            },
            NodeConfig::Output(output) => match &output.target {
                OutputTarget::Physical(selector) => (selector, false, output.device),
                OutputTarget::VirtualMicrophone { .. } => continue,
                OutputTarget::Software { name } if name == UNBOUND_SOFTWARE_NAME => {
                    bindings
                        .bind_sink(
                            node,
                            DiscardSink {
                                channels: output.channels,
                            },
                        )
                        .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
                    continue;
                }
                _ => unreachable!("validated output target"),
            },
            _ => continue,
        };
        physical.resolve(backend, native, node, selector, input, device)?;
    }
    Ok(physical)
}

/// Stage 4: prepare physical groups and install the virtual fallback clock
/// when the group selection yields a physical master.
#[allow(clippy::too_many_arguments)]
fn prepare_physical_groups<S: ProcessingSample>(
    backend: &ProfessionalBackend<S>,
    request: &PrepareRequest<'_>,
    native: &dyn NativeDevices,
    rate: u32,
    capacity: usize,
    bindings: &mut NodeBindings<S>,
    transport: &mut Transport<S>,
    cancel: &CancellationToken,
    physical: PhysicalDevices,
) -> Result<ProjectClock, BackendError> {
    let clock = physical.prepare(
        backend, request, native, rate, capacity, bindings, transport, cancel,
    )?;
    if matches!(clock, ProjectClock::Physical(_)) {
        owner::fallback::prepare(transport, &*backend.virtual_clock)?;
    }
    Ok(clock)
}

/// Stage 5: finalize the prepared transport, building the virtual realtime
/// session when that clock owns the Engine.
fn assemble_transport<S: ProcessingSample>(
    backend: &ProfessionalBackend<S>,
    bindings: NodeBindings<S>,
    mut transport: Box<Transport<S>>,
    clock: ProjectClock,
    cancel: &CancellationToken,
) -> Result<PreparedBackend<S>, BackendError> {
    if cancel.is_cancelled() {
        return Err(BackendError::Cancelled);
    }
    if clock == ProjectClock::VirtualRealtime {
        // QPC owns the Engine and protects every sink binding, including
        // live physical outputs fed by native follower workers.
        let sinks = std::mem::take(&mut transport.sinks);
        let mut sessions = crate::virtual_owner::VirtualSessions::default();
        sessions.push(transport.into_follower(cancel.clone())?);
        let stop = crate::StopSignal::new()
            .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
        let gate = crate::ActivationGate::new(stop.clone())
            .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
        let clock = backend.virtual_clock.prepare(stop.clone())?;
        if cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        return Ok(PreparedBackend {
            bindings,
            transport: Some(Box::new(
                VirtualPreparedTransport::new(sinks, sessions, stop, gate, clock)
                    .with_local_boundaries(backend.virtual_timeline.clone()),
            )),
        });
    }
    Ok(PreparedBackend {
        bindings,
        transport: Some(transport),
    })
}
fn process_selector(executable: &str) -> Result<(u32, u64), BackendError> {
    let (pid, creation) = executable
        .strip_prefix("moiren:process:")
        .and_then(|s| s.split_once(':'))
        .ok_or_else(|| {
            unsupported(
                UnsupportedKind::InvalidSelector,
                "process input requires a PID and creation time",
            )
        })?;
    pid.parse::<u32>()
        .ok()
        .filter(|&p| p > 0)
        .zip(creation.parse::<u64>().ok().filter(|&c| c > 0))
        .ok_or_else(|| unsupported(UnsupportedKind::InvalidSelector, "invalid process identity"))
}
struct ProcessOwner {
    capture: Option<crate::capture::CaptureSession>,
    gate: crate::ActivationGate,
    stop: crate::StopSignal,
}
impl AuxiliaryOwner for ProcessOwner {
    fn activate(&self) -> Result<(), BackendError> {
        self.gate
            .activate()
            .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))
    }
    fn cancel(&self) {
        let _ = self.stop.request_stop();
    }
    fn running(&self) -> bool {
        matches!(self.status(), moiren_engine::host::OwnerStatus::Running)
    }
    fn finished(&self) -> bool {
        matches!(self.status(), moiren_engine::host::OwnerStatus::Failed(_))
    }
    fn status(&self) -> moiren_engine::host::OwnerStatus {
        use crate::{capture::CaptureStatus, process_loopback::capture_is_unavailable};
        use moiren_engine::host::OwnerStatus;
        let Some(capture) = &self.capture else {
            return OwnerStatus::Failed(BackendError::Failed(
                "missing process capture worker".into(),
            ));
        };
        if capture.is_finished() {
            match capture.outcome() {
                Some(Ok(CaptureStatus::TargetExited)) => OwnerStatus::Running,
                Some(Err(error)) if capture_is_unavailable(error) => OwnerStatus::Running,
                Some(Err(error)) => OwnerStatus::Failed(process_failure(error)),
                Some(Ok(status)) => OwnerStatus::Failed(BackendError::Failed(format!(
                    "unexpected process capture outcome: {status:?}"
                ))),
                None => OwnerStatus::Failed(BackendError::WorkerPanicked),
            }
        } else if capture.has_started() {
            OwnerStatus::Running
        } else {
            OwnerStatus::Starting
        }
    }
    fn join(&mut self, deadline: Instant) -> Result<(), BackendError> {
        if let Some(capture) = self.capture.take() {
            // The loopback worker's COM wind-down gets the same teardown
            // bound as the native streams: a wedged release detaches the
            // worker instead of parking the cleanup lane (issue #105).
            let outcome = capture.outcome_handle();
            capture.join_within(deadline).map_err(process_failure)?;
            if let Some(Err(error)) = outcome.get().copied()
                && !crate::process_loopback::capture_is_unavailable(error)
                && error != crate::capture::CaptureError::Cancelled
            {
                return Err(process_failure(error));
            }
        }
        Ok(())
    }
}

fn process_failure(error: crate::capture::CaptureError) -> BackendError {
    use crate::capture::CaptureError;
    match error {
        CaptureError::WorkerPanicked => BackendError::WorkerPanicked,
        CaptureError::Cancelled => BackendError::Cancelled,
        CaptureError::TeardownTimeout => BackendError::ResourceUnavailable {
            kind: UnavailableKind::Timeout,
            detail: error.to_string(),
        },
        _ => BackendError::Failed(error.to_string()),
    }
}
#[allow(clippy::too_many_arguments)]
fn prepare_process<S: ProcessingSample>(
    node: NodeId,
    device: DeviceOptions,
    identity: (u32, u64),
    engine_rate: u32,
    capacity: usize,
    bindings: &mut NodeBindings<S>,
    transport: &mut Transport<S>,
    cancel: &CancellationToken,
) -> Result<(), BackendError> {
    // Open-bound parity (issue #105, audit X13): `inspect_process` issues
    // only non-pageable kernel queries (OpenProcess/GetProcessTimes — no
    // known hang mode), and the worker's startup handshake — including the
    // 10 s-bounded loopback activation, Initialize and SetEventHandle — is
    // bounded by `STARTUP_HANDSHAKE_DEADLINE` in `capture::wasapi`, equal
    // to this backend's `OPEN_DEADLINE`. A wedged loopback open therefore
    // degrades to a preparation error instead of freezing
    // `moiren-host-prepare`.
    let target = match crate::process_loopback::inspect_selected(identity.0, identity.1) {
        Ok(target) => target,
        Err(error) if crate::process_loopback::capture_is_unavailable(error) => {
            return bind_absent_process(node, device, identity, bindings, transport, error);
        }
        Err(error) => return Err(process_failure(error)),
    };
    let stop = crate::StopSignal::new()
        .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
    let gate = crate::ActivationGate::new(stop.clone())
        .map_err(|error| unsupported(UnsupportedKind::PlatformLimit, error))?;
    let cancel_stop = stop.clone();
    cancel.on_cancel(move || {
        let _ = cancel_stop.request_stop();
    })?;
    let prepared = match crate::process_loopback::prepare_process_capture_with_gate(
        crate::process_loopback::ProcessLoopbackOptions {
            target,
            duration: crate::SessionDuration::UntilStopped,
            buffer_duration_frames: device.period_frames.map(|frames| frames as u32),
            latency_telemetry: crate::latency::TelemetryMode::Summary,
        },
        stop.clone(),
        gate.clone(),
    ) {
        Ok(prepared) => prepared,
        Err(error) if crate::process_loopback::capture_is_unavailable(error) => {
            return bind_absent_process(node, device, identity, bindings, transport, error);
        }
        Err(error) => return Err(process_failure(error)),
    };
    let channels = prepared.channels;
    let sample_rate = prepared.sample_rate;
    let buffer_frames = prepared.buffer_frames;
    let unavailable = prepared.session.unavailable_flag();
    transport.auxiliaries.push(Box::new(ProcessOwner {
        capture: Some(prepared.session),
        gate,
        stop,
    }));
    let source = ProcessSource::<S> {
        source: prepared.source,
        unavailable: unavailable.clone(),
        src: StereoResampler::new(48000, engine_rate, capacity)
            .map_err(|error| unsupported(UnsupportedKind::BoundaryLayout, error))?,
        scratch: vec![0.0; 512].into_boxed_slice(),
        marker: PhantomData,
    };
    bindings
        .bind_source(node, source)
        .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
    transport.streams.push((
        process_observation(
            node,
            device,
            identity,
            NativeStreamInfo {
                sample_rate,
                format: SampleFormat::Float32,
                buffer_frames: buffer_frames.unwrap_or(0),
                channels,
            },
            false,
        ),
        Arc::new(Counters::for_process(prepared.observer, unavailable)),
    ));
    Ok(())
}

fn bind_absent_process<S: ProcessingSample>(
    node: NodeId,
    device: DeviceOptions,
    identity: (u32, u64),
    bindings: &mut NodeBindings<S>,
    transport: &mut Transport<S>,
    error: crate::capture::CaptureError,
) -> Result<(), BackendError> {
    log::warn!(target: "moiren::audio::professional", "process capture unavailable for {node:?} ({identity:?}): {error}");
    // The original PID may now refer to a different process. Keep only
    // the planned silence binding until the user selects a new instance.
    bindings
        .bind_source(
            node,
            ConstantSource {
                channels: 2,
                value: 0.0,
            },
        )
        .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
    transport.streams.push((
        process_observation(
            node,
            device,
            identity,
            NativeStreamInfo {
                sample_rate: crate::NATIVE_SAMPLE_RATE,
                format: SampleFormat::Float32,
                buffer_frames: 0,
                channels: 2,
            },
            true,
        ),
        Arc::default(),
    ));
    Ok(())
}

fn process_observation(
    node: NodeId,
    device: DeviceOptions,
    identity: (u32, u64),
    actual: NativeStreamInfo,
    absent: bool,
) -> ProfessionalStreamObservation {
    ProfessionalStreamObservation {
        absent,
        ..ProfessionalStreamObservation::baseline(
            node,
            StreamEndpoint::Application {
                pid: identity.0,
                creation_time_100ns: identity.1,
            },
            true,
            false,
            device,
            actual,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn asio_defaults_use_driver_preferred_and_one_explicit_side_wins() {
        let defaults = DeviceOptions {
            backend: AudioBackend::Asio,
            ..Default::default()
        };
        assert_eq!(
            asio_session_options(Some(defaults), Some(defaults), 96000).unwrap(),
            (96000, 0)
        );
        let exact = DeviceOptions {
            period_frames: Some(128),
            ..defaults
        };
        assert_eq!(
            asio_session_options(Some(defaults), Some(exact), 44100).unwrap(),
            (44100, 128)
        );
        assert_eq!(
            asio_session_options(Some(exact), Some(defaults), 44100).unwrap(),
            (44100, 128)
        );
        let conflict = DeviceOptions {
            period_frames: Some(256),
            ..defaults
        };
        assert!(asio_session_options(Some(exact), Some(conflict), 48000).is_err());
        assert!(
            asio_session_options(
                Some(exact),
                Some(DeviceOptions {
                    hardware_sample_rate: Some(96000),
                    ..exact
                }),
                48000
            )
            .is_err()
        );
    }
}
