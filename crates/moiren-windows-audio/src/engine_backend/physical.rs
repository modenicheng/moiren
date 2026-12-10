//! Control-side physical endpoint admission, parallel open, and binding.
use super::absence::{AbsentEntry, RuntimeAbsenceReport, RuntimeAbsentMark};
use super::owner::{Opening, StreamFactory, WorkerRequest};
use super::*;
use crate::{
    asio::{AsioOptions, AsioStream},
    bridge::{CaptureWriteClock, RingSink, RingSource},
    native::{StereoFrame, canonical_asio_driver_id},
    wasapi::{WasapiOptions, WasapiStream, resolve_endpoint},
};
use moiren_engine::host::UnsupportedKind;
use rtrb::{Consumer, Producer, RingBuffer};

#[derive(Clone)]
pub(super) struct Direction {
    pub(super) node: NodeId,
    pub(super) device: DeviceOptions,
    // Catalog identity: the graph's pinned ID, or the resolved default ID.
    endpoint: String,
    selector: EndpointSelector,
}

impl Direction {
    fn new(node: NodeId, device: DeviceOptions, selector: &EndpointSelector) -> Self {
        let endpoint = match selector {
            EndpointSelector::PinnedEndpoint { endpoint_id, .. } => endpoint_id.clone(),
            EndpointSelector::FollowDefault(role) => format!("default ({role:?})"),
        };
        Self {
            node,
            device,
            endpoint,
            selector: selector.clone(),
        }
    }

    fn watch(
        &self,
        request: &PrepareRequest<'_>,
        input: bool,
        native_id: Option<String>,
        running_stream: Option<Arc<Counters>>,
    ) -> AbsentEntry {
        AbsentEntry {
            node: self.node,
            configuration: request.project.nodes[&self.node].clone(),
            device: AbsentDevice {
                selector: self.selector.clone(),
                backend: self.device.backend,
                input,
                native_id,
            },
            running_stream,
        }
    }
}

// Rejection is not absence: enumeration cannot tell us that a bad format
// or period is now valid. Only absence/stuck endpoints enter the return watch.
enum NullReason {
    Absent(Option<String>),
    Stuck(String),
    Rejected(BackendError),
}

struct NullStream {
    direction: Direction,
    input: bool,
    reason: NullReason,
}

pub(super) struct Group {
    pub(super) id: String,
    pub(super) backend: AudioBackend,
    pub(super) input: Option<Direction>,
    pub(super) output: Option<Direction>,
}
impl Group {
    fn directions(&self) -> impl Iterator<Item = (&Direction, bool)> {
        self.input
            .iter()
            .map(|d| (d, true))
            .chain(self.output.iter().map(|d| (d, false)))
    }

    fn validate_negotiated(&self, info: NativeStreamInfo, rate: u32) -> Result<(), BackendError> {
        for (direction, _) in self.directions() {
            let options = direction.device;
            if options.sample_format != SampleFormat::Native && options.sample_format != info.format
            {
                return Err(unsupported(
                    UnsupportedKind::SampleFormat,
                    "native driver encoding does not match requested sample format",
                ));
            }
            if options.hardware_sample_rate.unwrap_or(rate) != info.sample_rate {
                return Err(unsupported(
                    UnsupportedKind::SampleRate,
                    "native driver rate does not match requested sample rate",
                ));
            }
            if self.backend == AudioBackend::Asio
                && options
                    .period_frames
                    .is_some_and(|frames| frames != info.buffer_frames as usize)
            {
                return Err(unsupported(
                    UnsupportedKind::BufferShape,
                    "native driver buffer does not match the exact requested frame count",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn master(&self) -> bool {
        self.output
            .as_ref()
            .is_some_and(|d| d.device.clock_role == ClockRole::Master)
    }
    fn factory(&self, processing_rate: u32) -> Result<StreamFactory, BackendError> {
        match self.backend {
            AudioBackend::Wasapi => {
                let direction = self.input.as_ref().or(self.output.as_ref()).unwrap();
                let options = WasapiOptions {
                    endpoint_id: self.id.clone(),
                    sample_rate: direction
                        .device
                        .hardware_sample_rate
                        .unwrap_or(processing_rate),
                    device: direction.device,
                    input: self.input.is_some(),
                };
                Ok(Box::new(move || Ok(Box::new(WasapiStream::open(options)?))))
            }
            AudioBackend::Asio => {
                let (rate, buffer_frames) = asio_session_options(
                    self.input.as_ref().map(|d| d.device),
                    self.output.as_ref().map(|d| d.device),
                    processing_rate,
                )?;
                let options = AsioOptions {
                    driver_id: self.id.clone(),
                    sample_rate: rate,
                    buffer_frames,
                    input: self.input.is_some(),
                    output: self.output.is_some(),
                };
                Ok(Box::new(move || Ok(Box::new(AsioStream::open(options)?))))
            }
        }
    }
}

pub(super) fn asio_session_options(
    input: Option<DeviceOptions>,
    output: Option<DeviceOptions>,
    processing_rate: u32,
) -> Result<(u32, u32), BackendError> {
    let rate = input
        .or(output)
        .unwrap()
        .hardware_sample_rate
        .unwrap_or(processing_rate);
    let mut buffer = None;
    for device in input.into_iter().chain(output) {
        if device.hardware_sample_rate.unwrap_or(processing_rate) != rate {
            return Err(unsupported(
                UnsupportedKind::SampleRate,
                "one ASIO duplex session requires one sample rate",
            ));
        }
        if let Some(frames) = device.period_frames {
            if buffer.is_some_and(|b| b != frames) {
                return Err(unsupported(
                    UnsupportedKind::BufferShape,
                    "one ASIO duplex session requires one buffer size",
                ));
            }
            buffer = Some(frames);
        }
    }
    // Zero is the ASIO adapter's driver-preferred sentinel. One explicit side
    // selects the common duplex period; two explicit sides must agree.
    Ok((rate, buffer.unwrap_or(0) as u32))
}

/// Endpoint resolution outcome: a native device id, or absence — the device
/// is missing from the system right now and prepares as a null stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Resolved {
    Native(String),
    Absent,
}

pub(super) trait NativeDevices {
    fn resolve(
        &self,
        selector: &EndpointSelector,
        device: DeviceOptions,
        input: bool,
    ) -> Result<Resolved, BackendError>;
    fn factory(&self, group: &Group, rate: u32) -> Result<StreamFactory, BackendError>;
}

/// The production return probe: re-resolve one absent device to its native
/// id without any side effects. WASAPI asks the enumerator; ASIO checks the
/// registry. `None` reports the device missing from enumeration right now.
pub(super) fn system_endpoint_resolve(device: &AbsentDevice) -> Option<String> {
    match device.backend {
        AudioBackend::Wasapi => resolve_endpoint(&device.selector, device.input)
            .ok()
            .flatten(),
        AudioBackend::Asio => match &device.selector {
            EndpointSelector::PinnedEndpoint { endpoint_id, .. } => (|| {
                let id = canonical_asio_driver_id(endpoint_id.as_str()).ok()?;
                crate::asio::list_drivers()
                    .ok()?
                    .iter()
                    .any(|driver| driver.id == id)
                    .then_some(id)
            })(),
            EndpointSelector::FollowDefault(_) => None,
        },
    }
}

pub(super) struct SystemNativeDevices;
impl NativeDevices for SystemNativeDevices {
    fn resolve(
        &self,
        selector: &EndpointSelector,
        device: DeviceOptions,
        input: bool,
    ) -> Result<Resolved, BackendError> {
        match device.backend {
            AudioBackend::Wasapi => match resolve_endpoint(selector, input)? {
                Some(id) => Ok(Resolved::Native(id)),
                None => Ok(Resolved::Absent),
            },
            AudioBackend::Asio => match selector {
                EndpointSelector::PinnedEndpoint { endpoint_id, .. } => {
                    let id = canonical_asio_driver_id(endpoint_id)?;
                    if crate::asio::list_drivers()?
                        .iter()
                        .any(|driver| driver.id == id)
                    {
                        Ok(Resolved::Native(id))
                    } else {
                        Ok(Resolved::Absent)
                    }
                }
                _ => Err(unsupported(
                    UnsupportedKind::InvalidSelector,
                    "ASIO requires an explicitly selected driver CLSID",
                )),
            },
        }
    }
    fn factory(&self, group: &Group, rate: u32) -> Result<StreamFactory, BackendError> {
        group.factory(rate)
    }
}

fn observation(
    direction: &Direction,
    input: bool,
    master: bool,
    actual: NativeStreamInfo,
) -> ProfessionalStreamObservation {
    ProfessionalStreamObservation {
        node: direction.node,
        endpoint: StreamEndpoint::Physical(direction.endpoint.clone()),
        input,
        master,
        requested: direction.device,
        actual,
        dropped_frames: 0,
        silent_frames: 0,
        xruns: 0,
        native_callbacks: 0,
        native_dropped_frames: 0,
        native_silent_frames: 0,
        native_xruns: 0,
        engine_blocks: 0,
        engine_busy_100ns: 0,
        engine_peak_block_100ns: 0,
        engine_over_budget: 0,
        driver_latency: None,
        queued_boundary: None,
        absent: false,
        open_error: None,
    }
}

#[derive(Default)]
pub(super) struct PhysicalDevices {
    groups: Vec<Group>,
    nulls: Vec<NullStream>,
}

impl PhysicalDevices {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn resolve<S: ProcessingSample>(
        &mut self,
        backend: &ProfessionalBackend<S>,
        native: &dyn NativeDevices,
        node: NodeId,
        selector: &EndpointSelector,
        input: bool,
        device: DeviceOptions,
    ) -> Result<(), BackendError> {
        let mut direction = Direction::new(node, device, selector);
        if let Err(error) = validation::validate_device(device) {
            self.nulls.push(NullStream {
                direction,
                input,
                reason: NullReason::Rejected(error),
            });
            return Ok(());
        }
        let id = match native.resolve(selector, device, input) {
            Ok(Resolved::Native(id)) => id,
            Ok(Resolved::Absent) | Err(BackendError::ResourceAbsent { .. }) => {
                let native_id = backend.runtime_absent.take(device.backend, selector);
                self.nulls.push(NullStream {
                    direction,
                    input,
                    reason: NullReason::Absent(native_id),
                });
                return Ok(());
            }
            Err(BackendError::Cancelled) => return Err(BackendError::Cancelled),
            Err(error) => {
                self.nulls.push(NullStream {
                    direction,
                    input,
                    reason: NullReason::Rejected(error),
                });
                return Ok(());
            }
        };
        if matches!(selector, EndpointSelector::FollowDefault(_)) {
            direction.endpoint.clone_from(&id);
        }
        let reason = if backend.stuck.is_stuck(device.backend, &id) {
            Some(NullReason::Stuck(id.clone()))
        } else if backend
            .runtime_absent
            .is_marked(device.backend, selector, &id)
        {
            Some(NullReason::Absent(Some(id.clone())))
        } else {
            None
        };
        if let Some(reason) = reason {
            self.nulls.push(NullStream {
                direction,
                input,
                reason,
            });
            return Ok(());
        }
        // A followed default can move to a new native ID without a removal.
        backend.runtime_absent.take(device.backend, selector);
        if let Some(group) = self.groups.iter_mut().find(|g| {
            g.id == id
                && g.backend == device.backend
                && (device.backend == AudioBackend::Asio || g.input.is_some() == input)
        }) {
            let slot = if input {
                &mut group.input
            } else {
                &mut group.output
            };
            if slot.is_some() {
                return Err(unsupported(
                    UnsupportedKind::InvalidRequest,
                    "duplicate native endpoint ownership",
                ));
            }
            *slot = Some(direction);
        } else {
            let (capture, render) = if input {
                (Some(direction), None)
            } else {
                (None, Some(direction))
            };
            self.groups.push(Group {
                id,
                backend: device.backend,
                input: capture,
                output: render,
            });
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare<S: ProcessingSample>(
        mut self,
        backend: &ProfessionalBackend<S>,
        request: &PrepareRequest<'_>,
        native: &dyn NativeDevices,
        rate: u32,
        capacity: usize,
        bindings: &mut NodeBindings<S>,
        transport: &mut Transport<S>,
        cancel: &CancellationToken,
    ) -> Result<ProjectClock, BackendError> {
        let requested_clock = validation::requested_clock(request)?;
        if self
            .groups
            .iter()
            .filter(|g| g.backend == AudioBackend::Asio)
            .count()
            > 1
        {
            return Err(unsupported(
                UnsupportedKind::InvalidRequest,
                "direct ASIO hosts one driver session at a time",
            ));
        }
        let asio_configurations = self
            .groups
            .iter()
            .filter(|g| g.backend == AudioBackend::Asio)
            .flat_map(Group::directions)
            .map(|(d, _)| (d.node, request.project.nodes[&d.node].clone()))
            .collect();
        let recovery =
            backend
                .recovery
                .register(request.owner_generation, asio_configurations, rate);
        let mut pending = std::collections::VecDeque::with_capacity(self.groups.len());
        for group in self.groups {
            if cancel.is_cancelled() {
                return Err(BackendError::Cancelled);
            }
            match PendingOpen::start(
                &group,
                native,
                rate,
                capacity,
                transport,
                &recovery,
                &backend.runtime_absent,
            ) {
                Ok(open) => pending.push_back((group, open)),
                Err(BackendError::Cancelled) => return Err(BackendError::Cancelled),
                Err(error) => {
                    degrade_group(backend, &mut self.nulls, &group, OpenFailure::Error(error))
                }
            }
        }
        let mut watch = Vec::new();
        let groups_total = pending.len();
        let deadline = Instant::now() + backend.open_timeout;
        if groups_total > 0 {
            backend.observations.publish_progress(
                request.owner_generation,
                groups_total,
                0,
                pending.front().map(|(g, _)| group_endpoint(g)),
            );
        }
        // Always clear progress, including cancellation and binding failures.
        let result = (|| {
            let mut opened = 0;
            while let Some((group, mut open)) = pending.pop_front() {
                if cancel.is_cancelled() {
                    return Err(BackendError::Cancelled);
                }
                // Even after the deadline, harvest a ready handshake before
                // fencing it. A hung group must not hide a healthy sibling.
                let wait = OPEN_POLL_SLICE.min(deadline.saturating_duration_since(Instant::now()));
                match open.opening.settle(wait) {
                    Some(Ok(info)) => {
                        match open.bind(&group, info, rate, capacity, bindings, transport)? {
                            Ok(counters) => {
                                opened += 1;
                                watch.extend(group.directions().map(|(d, input)| {
                                    d.watch(
                                        request,
                                        input,
                                        Some(group.id.clone()),
                                        Some(counters.clone()),
                                    )
                                }));
                            }
                            Err(error) => degrade_group(
                                backend,
                                &mut self.nulls,
                                &group,
                                OpenFailure::Error(error),
                            ),
                        }
                    }
                    Some(Err(BackendError::Cancelled)) => return Err(BackendError::Cancelled),
                    Some(Err(error)) => {
                        degrade_group(backend, &mut self.nulls, &group, OpenFailure::Error(error))
                    }
                    None if Instant::now() >= deadline => {
                        degrade_group(backend, &mut self.nulls, &group, OpenFailure::Timeout)
                    }
                    None => {
                        pending.push_back((group, open));
                        continue;
                    }
                }
                backend.observations.publish_progress(
                    request.owner_generation,
                    groups_total,
                    opened,
                    pending.front().map(|(g, _)| group_endpoint(g)),
                );
            }
            Ok(())
        })();
        backend
            .observations
            .clear_progress(request.owner_generation);
        result?;

        let mut clock = requested_clock;
        for stream in self.nulls {
            if clock == ProjectClock::Physical(stream.direction.node) {
                clock = ProjectClock::VirtualRealtime;
            }
            stream.bind(request, rate, bindings, transport, &mut watch)?;
        }
        backend.absence.register(request.owner_generation, watch);
        Ok(clock)
    }
}

fn group_endpoint(group: &Group) -> String {
    group
        .directions()
        .next()
        .expect("native group has a direction")
        .0
        .endpoint
        .clone()
}

enum OpenFailure {
    Timeout,
    Error(BackendError),
}

fn degrade_group<S: ProcessingSample>(
    backend: &ProfessionalBackend<S>,
    nulls: &mut Vec<NullStream>,
    group: &Group,
    failure: OpenFailure,
) {
    if matches!(failure, OpenFailure::Timeout) {
        backend.stuck.mark(group.backend, &group.id);
    }
    for (direction, input) in group.directions() {
        let reason = match &failure {
            OpenFailure::Timeout => NullReason::Stuck(group.id.clone()),
            OpenFailure::Error(BackendError::ResourceAbsent { .. }) => {
                backend.runtime_absent.mark(RuntimeAbsentMark {
                    backend: group.backend,
                    selector: direction.selector.clone(),
                    native_id: group.id.clone(),
                });
                NullReason::Absent(Some(group.id.clone()))
            }
            OpenFailure::Error(error) => NullReason::Rejected(error.clone()),
        };
        nulls.push(NullStream {
            direction: direction.clone(),
            input,
            reason,
        });
    }
}

impl NullStream {
    fn bind<S: ProcessingSample>(
        self,
        request: &PrepareRequest<'_>,
        rate: u32,
        bindings: &mut NodeBindings<S>,
        transport: &mut Transport<S>,
        watch: &mut Vec<AbsentEntry>,
    ) -> Result<(), BackendError> {
        let Self {
            direction,
            input,
            reason,
        } = self;
        let node = direction.node;
        if input {
            bindings
                .bind_source(
                    node,
                    ConstantSource {
                        channels: 2,
                        value: 0.0,
                    },
                )
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
        } else {
            bindings
                .bind_sink(node, DiscardSink { channels: 2 })
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
            transport.sinks.push(node);
        }
        let mut stream = observation(
            &direction,
            input,
            false,
            NativeStreamInfo {
                sample_rate: direction.device.hardware_sample_rate.unwrap_or(rate),
                format: direction.device.sample_format,
                buffer_frames: 0,
                channels: 2,
            },
        );
        stream.absent = true;
        stream.open_error = match reason {
            NullReason::Absent(id) => {
                watch.push(direction.watch(request, input, id, None));
                None
            }
            NullReason::Stuck(id) => {
                watch.push(direction.watch(request, input, Some(id), None));
                Some(BackendError::ResourceUnavailable {
                    kind: UnavailableKind::Timeout,
                    detail: "native device open timed out".into(),
                })
            }
            NullReason::Rejected(error) => Some(error),
        };
        if let Some(error) = &stream.open_error {
            log::warn!(target: "moiren::audio::professional", "native device {:?} {:?} prepares as a null stream: {error}", direction.endpoint, direction.device);
        } else {
            log::info!(target: "moiren::audio::professional", "native device {:?} is absent; preparing a null stream", direction.endpoint);
        }
        transport.streams.push((stream, Arc::default()));
        Ok(())
    }
}

struct PendingOpen {
    opening: Opening,
    counters: Arc<Counters>,
    capture: Option<(Consumer<StereoFrame>, Arc<CaptureWriteClock>)>,
    render: Option<Producer<StereoFrame>>,
}

impl PendingOpen {
    #[allow(clippy::too_many_arguments)]
    fn start<S: ProcessingSample>(
        group: &Group,
        native: &dyn NativeDevices,
        rate: u32,
        capacity: usize,
        transport: &Transport<S>,
        recovery: &super::recovery::RecoveryTicket,
        runtime_absent: &Arc<RuntimeAbsent>,
    ) -> Result<Self, BackendError> {
        let factory = native.factory(group, rate)?;
        let counters = Arc::new(Counters::default());
        let (capture_tx, capture) = if group.input.is_some() {
            let (tx, rx) = RingBuffer::new(capacity);
            (Some(tx), Some((rx, Arc::new(CaptureWriteClock::new()))))
        } else {
            (None, None)
        };
        let (render, render_rx) = if group.output.is_some() {
            let (tx, rx) = RingBuffer::new(capacity);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let marks = group
            .directions()
            .map(|(direction, _)| RuntimeAbsentMark {
                backend: direction.device.backend,
                selector: direction.selector.clone(),
                native_id: group.id.clone(),
            })
            .collect();
        log::info!(target: "moiren::audio::professional", "opening {} device {:?}: input={:?} output={:?} master={}", group.backend.title(), group.id, group.input.as_ref().map(|d| d.device), group.output.as_ref().map(|d| d.device), group.master());
        let opening = owner::start_worker(WorkerRequest {
            factory,
            capture: capture_tx,
            capture_clock: capture.as_ref().map(|(_, clock)| clock.clone()),
            render: render_rx,
            counters: counters.clone(),
            state: transport.state.clone(),
            slot: transport.slot.clone(),
            timeline: transport.timeline.clone(),
            engine_rate: rate,
            capacity,
            master: group.master(),
            recovery: (group.backend == AudioBackend::Asio).then(|| recovery.clone()),
            absence: Some(RuntimeAbsenceReport::new(runtime_absent.clone(), marks)),
        })?;
        Ok(Self {
            opening,
            counters,
            capture,
            render,
        })
    }

    /// Driver and adapter admission precede installing any boundary. Binding
    /// errors after admission describe a broken graph/plan, not a device.
    fn bind<S: ProcessingSample>(
        self,
        group: &Group,
        info: NativeStreamInfo,
        rate: u32,
        capacity: usize,
        bindings: &mut NodeBindings<S>,
        transport: &mut Transport<S>,
    ) -> Result<Result<Arc<Counters>, BackendError>, BackendError> {
        let Self {
            opening,
            counters,
            capture,
            render,
        } = self;
        if let Err(error) = group.validate_negotiated(info, rate) {
            return Ok(Err(error));
        }
        if let (Some(direction), Some((rx, clock))) = (&group.input, capture) {
            let source = match RingSource::<S>::new(
                rx,
                info.sample_rate,
                rate,
                info.buffer_frames as usize,
                capacity,
                counters.clone(),
                clock,
            ) {
                Ok(source) => source,
                Err(error) => return Ok(Err(error)),
            };
            bindings
                .bind_source(direction.node, source)
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
        }
        if let (Some(direction), Some(tx)) = (&group.output, render) {
            bindings
                .bind_sink(
                    direction.node,
                    RingSink::<S> {
                        tx,
                        counters: counters.clone(),
                        marker: PhantomData,
                    },
                )
                .map_err(|error| unsupported(UnsupportedKind::InvalidRequest, error))?;
            transport.sinks.push(direction.node);
        }
        log::info!(target: "moiren::audio::professional", "opened {} device {:?}: {info:?}", group.backend.title(), group.id);
        transport
            .streams
            .extend(group.directions().map(|(d, input)| {
                (
                    observation(d, input, !input && group.master(), info),
                    counters.clone(),
                )
            }));
        transport.workers.push(opening.into_worker());
        Ok(Ok(counters))
    }
}
