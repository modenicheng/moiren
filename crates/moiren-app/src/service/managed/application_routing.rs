//! Reconciles active graph captures with the Windows app routing preferences.
//! Windows policy calls and USB/IP lifecycle operations live on one worker.
use super::*;
use moiren_engine::{
    boundary::CaptureIntent,
    host::NodeConfig,
    node::{InputSource, OutputTarget},
};
use moiren_windows_audio::{
    application_route::{ApplicationRoute, RouteObservation},
    engine_backend::StreamEndpoint,
    process_loopback::inspect_process,
    silent_endpoint::{SilentEndpoint, SilentEndpointError},
};
use std::{collections::BTreeSet, sync::Mutex, thread::JoinHandle};

type Identity = (u32, u64);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const DIAGNOSTICS_INTERVAL: Duration = Duration::from_secs(5);
const SHUTDOWN_RESTORE_PASSES: usize = 3;
const LOG_TARGET: &str = "moiren::audio::application_route";

#[derive(Clone, Default, PartialEq, Eq)]
struct Request {
    targets: BTreeMap<Identity, u64>,
    revision: u64,
    epoch: u64,
    stop: bool,
}

impl Request {
    fn set_targets(&mut self, targets: BTreeSet<Identity>) -> bool {
        if self.stop || self.targets.keys().copied().eq(targets.iter().copied()) {
            return false;
        }
        self.revision += 1;
        if targets.is_empty() {
            self.epoch += 1;
        }
        self.targets.retain(|id, _| targets.contains(id));
        for id in targets {
            self.targets.entry(id).or_insert(self.revision);
        }
        true
    }
}

#[derive(Default)]
struct Shared {
    request: Mutex<Request>,
    observations: Mutex<Arc<[ApplicationRouteObservation]>>,
}

pub(super) struct Worker {
    shared: Arc<Shared>,
    thread: JoinHandle<()>,
    basis: Option<(
        Arc<host::EngineProject>,
        Option<ProfessionalSessionObservations>,
    )>,
}

impl Worker {
    pub(super) fn start() -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let state = shared.clone();
        let thread = thread::Builder::new()
            .name("moiren-app-routes".into())
            .spawn(move || run(&state))?;
        Ok(Self {
            shared,
            thread,
            basis: None,
        })
    }

    pub(super) fn publish(&self, targets: BTreeSet<Identity>) {
        let mut request = self
            .shared
            .request
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if request.set_targets(targets) {
            *self
                .shared
                .observations
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Arc::default();
            self.thread.thread().unpark();
        }
    }

    pub(super) fn stop(&mut self) {
        self.shared
            .request
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .stop = true;
        self.thread.thread().unpark();
    }

    pub(super) fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }

    fn observations(&self) -> Arc<[ApplicationRouteObservation]> {
        self.shared
            .observations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

impl ManagedDriver {
    pub(super) fn poll_application_routing(&mut self, c: &mut ServiceContext) {
        let Some(worker) = &mut self.application_routing else {
            return;
        };
        let running = self.owner.as_ref().and_then(|owner| {
            if self.exiting || owner.document != self.document || !c.fresh(owner.generation) {
                return None;
            }
            let snapshot = owner.observer.read();
            (snapshot.state.execution == ExecutionState::Running).then_some(snapshot)
        });
        let observed = c.professional_observations.as_ref().filter(|o| {
            c.fresh(o.generation)
                && running.as_ref().is_some_and(|snapshot| {
                    snapshot.state.owner_generation == o.observation.owner_generation
                })
        });
        let active = running.and_then(|snapshot| snapshot.active);
        let same = match (&worker.basis, active.as_ref()) {
            (None, None) => true,
            (Some((previous, streams)), Some(active)) => {
                Arc::ptr_eq(previous, active) && streams.as_ref() == observed
            }
            _ => false,
        };
        if !same {
            worker.basis = active.map(|active| {
                let targets = observed.map_or_else(BTreeSet::new, |observed| {
                    wanted_targets(&active, &observed.observation.streams)
                });
                worker.publish(targets);
                (active, observed.cloned())
            });
            if worker.basis.is_none() {
                worker.publish(BTreeSet::new());
            }
        }
        c.application_routes = if worker.basis.is_some() {
            worker.observations()
        } else {
            Arc::default()
        };
    }
}

fn wanted_targets(
    active: &host::EngineProject,
    streams: &[moiren_windows_audio::engine_backend::ProfessionalStreamObservation],
) -> BTreeSet<Identity> {
    // Only redirect when there is a live destination downstream of capture.
    let mut predecessors = BTreeMap::<_, Vec<_>>::new();
    for edge in active.graph.edges() {
        predecessors.entry(edge.dst()).or_default().push(edge.src());
    }
    let mut pending = Vec::new();
    for stream in streams
        .iter()
        .filter(|stream| !stream.input && !stream.absent)
    {
        if matches!(active.nodes.get(&stream.node), Some(NodeConfig::Output(config))
            if !matches!(config.target, OutputTarget::Software { .. }))
        {
            pending.push(stream.node);
        }
    }
    let mut reachable = BTreeSet::new();
    while let Some(node) = pending.pop() {
        if reachable.insert(node)
            && let Some(nodes) = predecessors.get(&node)
        {
            pending.extend(nodes);
        }
    }
    let mut targets = BTreeSet::new();
    let mut keep = BTreeSet::new();
    for stream in streams
        .iter()
        .filter(|stream| stream.input && !stream.absent)
    {
        let StreamEndpoint::Application {
            pid,
            creation_time_100ns,
        } = stream.endpoint
        else {
            continue;
        };
        let Some(NodeConfig::Input(config)) = active.nodes.get(&stream.node) else {
            continue;
        };
        let InputSource::Application { executable, intent } = &config.source else {
            continue;
        };
        if executable != &format!("moiren:process:{pid}:{creation_time_100ns}") {
            continue;
        }
        if *intent == CaptureIntent::PassiveTap {
            keep.insert((pid, creation_time_100ns));
        } else if *intent == CaptureIntent::RoutedInput && reachable.contains(&stream.node) {
            targets.insert((pid, creation_time_100ns));
        }
    }
    targets.retain(|identity| !keep.contains(identity));
    targets
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndpointHealth {
    Present,
    Lost,
    Unknown,
}

impl EndpointHealth {
    fn from_status(status: &Result<bool, SilentEndpointError>) -> Self {
        match status {
            Ok(true) => Self::Present,
            Ok(false) | Err(SilentEndpointError::DefaultRenderEndpoint { .. }) => Self::Lost,
            Err(_) => Self::Unknown,
        }
    }
}

enum EndpointSlot<S> {
    Ready,
    Attached(S),
    Blocked,
}

impl<S> EndpointSlot<S> {
    fn start_if_ready(
        &mut self,
        start: impl FnOnce() -> Result<S, SilentEndpointError>,
    ) -> Result<(), SilentEndpointError> {
        if matches!(self, Self::Ready) {
            *self = Self::Blocked;
            *self = Self::Attached(start()?);
        }
        Ok(())
    }

    fn retire(&mut self, next: Self, restore: impl FnOnce()) {
        restore();
        *self = next;
    }
}

enum LeaseState<R> {
    Active(R),
    Recovering(R),
    Blocked,
}

impl<R> LeaseState<R> {
    fn release(&mut self) {
        if matches!(self, Self::Active(_))
            && let Self::Active(route) = std::mem::replace(self, Self::Blocked)
        {
            *self = Self::Recovering(route);
        }
    }

    fn retry(&mut self, restore: impl FnOnce(&mut R) -> bool) {
        if let Self::Recovering(route) = self
            && restore(route)
        {
            *self = Self::Blocked;
        }
    }
}

struct RouteEntry {
    binding: u64,
    state: LeaseState<Box<ApplicationRoute>>,
    last_restore_error: Option<String>,
}

type Routes = BTreeMap<Identity, RouteEntry>;

fn restore_pending(routes: &mut Routes, diagnostics_due: bool) {
    for (id, entry) in routes {
        let error = &mut entry.last_restore_error;
        entry.state.retry(|route| match route.restore() {
            Ok(_) => {
                if error.take().is_some() {
                    log::info!(target: LOG_TARGET, "target {id:?}: no further safe restore attempts needed");
                }
                true
            }
            Err(failure) => {
                let message = failure.to_string();
                if diagnostics_due || error.as_ref() != Some(&message) {
                    log::warn!(target: LOG_TARGET, "target {id:?}: {message}");
                }
                *error = Some(message);
                false
            }
        });
    }
}

fn has_recovery(routes: &Routes) -> bool {
    routes
        .values()
        .any(|entry| matches!(entry.state, LeaseState::Recovering(_)))
}

fn retire_endpoint(
    endpoint: &mut EndpointSlot<SilentEndpoint>,
    next: EndpointSlot<SilentEndpoint>,
    routes: &mut Routes,
    diagnostics_due: bool,
) {
    endpoint.retire(next, || {
        for entry in routes.values_mut() {
            entry.state.release();
        }
        restore_pending(routes, diagnostics_due);
    });
}

fn run(shared: &Shared) {
    let mut endpoint = EndpointSlot::Ready;
    // Leases outlive the sink if the first restoration pass fails. Declare
    // them last so even unwinding attempts restoration before detach.
    let mut routes = Routes::new();
    let mut epoch = 0;
    let mut next_diagnostics = Instant::now();
    let mut last_health_error = None;
    loop {
        let request = shared
            .request
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let now = Instant::now();
        let diagnostics_due = now >= next_diagnostics;
        if diagnostics_due {
            next_diagnostics = now + DIAGNOSTICS_INTERVAL;
        }
        if request.stop {
            retire_endpoint(&mut endpoint, EndpointSlot::Blocked, &mut routes, true);
            for _ in 1..SHUTDOWN_RESTORE_PASSES {
                if !has_recovery(&routes) {
                    break;
                }
                thread::sleep(POLL_INTERVAL);
                restore_pending(&mut routes, true);
            }
            break;
        }
        if epoch != request.epoch {
            retire_endpoint(
                &mut endpoint,
                EndpointSlot::Ready,
                &mut routes,
                diagnostics_due,
            );
            epoch = request.epoch;
            last_health_error = None;
        } else {
            for (id, entry) in &mut routes {
                if request.targets.get(id) != Some(&entry.binding) {
                    entry.state.release();
                }
            }
            restore_pending(&mut routes, diagnostics_due);
        }
        routes.retain(|id, entry| {
            request.targets.get(id) == Some(&entry.binding)
                || matches!(entry.state, LeaseState::Recovering(_))
        });
        if !request.targets.is_empty()
            && matches!(endpoint, EndpointSlot::Ready)
            && !has_recovery(&routes)
        {
            if !is_current(shared, &request) {
                continue;
            }
            report(shared, &request, |_| ApplicationRouteStatus::Starting);
            if let Err(error) = endpoint.start_if_ready(SilentEndpoint::start) {
                log::warn!(target: LOG_TARGET, "silent endpoint startup failed: {error}; clear and re-enable routing to retry");
            }
        }
        let mut statuses = BTreeMap::new();
        if let EndpointSlot::Attached(sink) = &endpoint {
            let status = sink.is_present();
            let health = EndpointHealth::from_status(&status);
            let error = status.err().map(|error| error.to_string());
            if let Some(message) = &error
                && (diagnostics_due || last_health_error.as_ref() != Some(message))
            {
                log::warn!(target: LOG_TARGET, "silent endpoint health {health:?}: {message}");
            }
            last_health_error = error;
            match health {
                EndpointHealth::Lost => {
                    log::warn!(target: LOG_TARGET, "retiring silent endpoint; clear and re-enable routing to retry");
                    retire_endpoint(
                        &mut endpoint,
                        EndpointSlot::Blocked,
                        &mut routes,
                        diagnostics_due,
                    );
                }
                EndpointHealth::Unknown => (),
                EndpointHealth::Present => {
                    if diagnostics_due && let Some(pcm) = sink.diagnostics().pcm {
                        log::info!(target: "moiren::audio::silent_endpoint", "{pcm:?}");
                    }
                    // Startup and health queries can block. Do not apply a
                    // stale snapshot after a newer request has arrived.
                    if !is_current(shared, &request) {
                        continue;
                    }
                    reconcile_routes(
                        shared,
                        &request,
                        sink,
                        &mut routes,
                        diagnostics_due,
                        &mut statuses,
                    );
                }
            }
        }
        report(shared, &request, |id| {
            statuses
                .get(id)
                .copied()
                .unwrap_or(ApplicationRouteStatus::Unavailable)
        });
        thread::park_timeout(POLL_INTERVAL);
    }
}

fn reconcile_routes(
    shared: &Shared,
    request: &Request,
    sink: &SilentEndpoint,
    routes: &mut Routes,
    diagnostics_due: bool,
    statuses: &mut BTreeMap<Identity, ApplicationRouteStatus>,
) {
    let mut names = BTreeMap::<_, usize>::new();
    let identities: BTreeMap<_, _> = request.targets.keys().filter_map(|&(pid, started)| {
        match inspect_process(pid) {
            Ok(identity) if identity.creation_time_100ns == started => {
                let name = identity.executable_name.to_lowercase();
                *names.entry(name.clone()).or_default() += 1;
                Some(((pid, started), name))
            }
            Ok(_) => None,
            Err(error) => {
                if diagnostics_due {
                    log::warn!(target: LOG_TARGET, "target ({pid}, {started}): cannot inspect identity: {error}");
                }
                None
            }
        }
    }).collect();
    // PID-based policy can share a persisted key across instances. Do not
    // apply while any requested target has unknown identity or while old
    // restoration debt may refer to the same persisted key.
    let can_apply = identities.len() == request.targets.len();
    for (id, entry) in routes.iter_mut() {
        if identities.get(id).is_some_and(|name| names[name] > 1)
            && matches!(entry.state, LeaseState::Active(_))
        {
            log::warn!(target: LOG_TARGET, "target {id:?}: multiple requested instances; releasing app render override");
            entry.state.release();
        }
        let LeaseState::Active(route) = &entry.state else {
            continue;
        };
        let status = match route.observe() {
            Ok(RouteObservation::OnSink) => ApplicationRouteStatus::OnSilentEndpoint,
            Ok(RouteObservation::AwaitingSession) => ApplicationRouteStatus::AwaitingSession,
            Ok(RouteObservation::PreferenceChanged(role)) => {
                log::info!(target: LOG_TARGET, "target {id:?}: {role} override changed outside Moiren; releasing lease");
                entry.state.release();
                ApplicationRouteStatus::Unavailable
            }
            Err(error) => {
                if diagnostics_due || error.target_exited() {
                    log::warn!(target: LOG_TARGET, "target {id:?}: observation failed: {error}");
                }
                if error.target_exited() {
                    entry.state.release();
                }
                ApplicationRouteStatus::Unavailable
            }
        };
        statuses.insert(*id, status);
    }
    if !can_apply || has_recovery(routes) {
        return;
    }
    for (&(pid, started), &binding) in &request.targets {
        let id = (pid, started);
        if routes.contains_key(&id) || names[&identities[&id]] > 1 {
            continue;
        }
        if !is_current(shared, request) {
            break;
        }
        let state = match ApplicationRoute::apply(pid, started, sink.endpoint_id()) {
            Ok(route) => {
                statuses.insert(id, ApplicationRouteStatus::AwaitingSession);
                LeaseState::Active(Box::new(route))
            }
            Err(failure) => {
                log::warn!(target: LOG_TARGET, "target {id:?}: apply failed: {}", failure.apply);
                failure
                    .recovery
                    .map_or(LeaseState::Blocked, LeaseState::Recovering)
            }
        };
        let recovering = matches!(state, LeaseState::Recovering(_));
        routes.insert(
            id,
            RouteEntry {
                binding,
                state,
                last_restore_error: None,
            },
        );
        if recovering {
            // Roll back immediately, but retain any changes that still need
            // reconciliation instead of letting Drop discard the snapshot.
            restore_pending(routes, diagnostics_due);
            if has_recovery(routes) {
                break;
            }
        }
    }
}

fn is_current(shared: &Shared, request: &Request) -> bool {
    *shared.request.lock().unwrap_or_else(|p| p.into_inner()) == *request
}

fn report(
    shared: &Shared,
    snapshot: &Request,
    mut status: impl FnMut(&Identity) -> ApplicationRouteStatus,
) {
    let observations: Arc<[_]> = snapshot
        .targets
        .keys()
        .map(|id| ApplicationRouteObservation {
            pid: id.0,
            creation_time_100ns: id.1,
            status: status(id),
        })
        .collect();
    let request = shared.request.lock().unwrap_or_else(|p| p.into_inner());
    if !request.stop && *request == *snapshot {
        *shared
            .observations
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = observations;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_core::graph::NodeKind;
    use moiren_engine::node::{DeviceOptions, InputConfig, OutputConfig};
    use moiren_windows_audio::{
        engine_backend::ProfessionalStreamObservation, native::NativeStreamInfo,
    };

    #[test]
    fn clear_and_reenable_rearms_even_if_worker_misses_the_empty_snapshot() {
        let target = (12, 34);
        let mut request = Request::default();
        assert!(request.set_targets(BTreeSet::from([target])));
        let previous = request.clone();
        assert!(!request.set_targets(BTreeSet::from([target])));
        assert!(request.set_targets(BTreeSet::new()));
        assert!(request.set_targets(BTreeSet::from([target])));
        assert_ne!(request.epoch, previous.epoch);
        assert_ne!(request.targets[&target], previous.targets[&target]);
    }

    #[test]
    fn changing_other_targets_does_not_rearm_or_invalidate_an_existing_binding() {
        let target = (12, 34);
        let mut request = Request::default();
        request.set_targets(BTreeSet::from([target]));
        let previous = request.clone();
        request.set_targets(BTreeSet::from([target, (56, 78)]));
        assert_eq!(request.epoch, previous.epoch);
        assert_eq!(request.targets[&target], previous.targets[&target]);
    }

    #[test]
    fn only_confirmed_endpoint_loss_retires_the_sink() {
        use EndpointHealth::*;
        assert_eq!(EndpointHealth::from_status(&Ok(true)), Present);
        assert_eq!(EndpointHealth::from_status(&Ok(false)), Lost);
        assert_eq!(
            EndpointHealth::from_status(&Err(SilentEndpointError::DefaultRenderEndpoint {
                role: "console"
            })),
            Lost
        );
        assert_eq!(
            EndpointHealth::from_status(&Err(SilentEndpointError::Enumeration("test".into()))),
            Unknown
        );
    }

    #[test]
    fn startup_default_conflict_is_latched_until_rearmed() {
        let mut endpoint = EndpointSlot::<()>::Ready;
        assert!(matches!(
            endpoint.start_if_ready(|| Err(SilentEndpointError::DefaultRenderEndpoint {
                role: "console"
            })),
            Err(SilentEndpointError::DefaultRenderEndpoint { .. })
        ));
        assert!(matches!(endpoint, EndpointSlot::Blocked));
        assert!(
            endpoint
                .start_if_ready(|| panic!("unchanged demand must not reattach"))
                .is_ok()
        );
        endpoint.retire(EndpointSlot::Ready, || {});
        assert!(endpoint.start_if_ready(|| Ok(())).is_ok());
        assert!(matches!(endpoint, EndpointSlot::Attached(())));
    }

    #[test]
    fn retirement_restores_before_detach_and_keeps_failed_debt() {
        use std::cell::RefCell;

        struct Sink<'a>(&'a RefCell<Vec<&'static str>>);
        impl Drop for Sink<'_> {
            fn drop(&mut self) {
                self.0.borrow_mut().push("detach");
            }
        }

        let events = RefCell::new(Vec::new());
        let mut endpoint = EndpointSlot::Attached(Sink(&events));
        let mut lease = LeaseState::Active(42);
        endpoint.retire(EndpointSlot::Blocked, || {
            lease.release();
            lease.retry(|_| {
                events.borrow_mut().push("restore failed");
                false
            });
        });
        assert_eq!(*events.borrow(), ["restore failed", "detach"]);
        assert!(matches!(endpoint, EndpointSlot::Blocked));
        assert!(matches!(lease, LeaseState::Recovering(42)));
        lease.retry(|_| true);
        assert!(matches!(lease, LeaseState::Blocked));
    }

    #[test]
    fn routing_needs_a_matching_live_capture_and_a_reachable_live_output() {
        let mut active = host::EngineProject::default();
        let source = active.graph.create_node(NodeKind::Source, 2).unwrap();
        let sink = active.graph.create_node(NodeKind::Sink, 2).unwrap();
        let selection = |intent| {
            NodeConfig::Input(InputConfig {
                source: InputSource::Application {
                    executable: "moiren:process:12:34".into(),
                    intent,
                },
                channels: 2,
                device: DeviceOptions::default(),
            })
        };
        active
            .nodes
            .insert(source, selection(CaptureIntent::RoutedInput));
        active.nodes.insert(
            sink,
            NodeConfig::Output(OutputConfig {
                target: OutputTarget::Physical(
                    moiren_engine::node::EndpointSelector::PinnedEndpoint {
                        endpoint_id: "monitor".into(),
                        stable_id: None,
                    },
                ),
                channels: 2,
                device: DeviceOptions::default(),
            }),
        );
        let mut streams = [
            observation(
                source,
                StreamEndpoint::Application {
                    pid: 12,
                    creation_time_100ns: 34,
                },
                true,
            ),
            observation(sink, StreamEndpoint::Physical("monitor".into()), false),
        ];
        assert!(wanted_targets(&active, &streams).is_empty());
        let output = active.graph.get_node(source).unwrap().outputs()[0].id();
        let input = active.graph.get_node(sink).unwrap().inputs()[0].id();
        active
            .graph
            .connect(output, input, Default::default())
            .unwrap();
        assert_eq!(
            wanted_targets(&active, &streams),
            BTreeSet::from([(12, 34)])
        );
        streams[1].absent = true;
        assert!(wanted_targets(&active, &streams).is_empty());
        streams[1].absent = false;
        active
            .nodes
            .insert(source, selection(CaptureIntent::PassiveTap));
        assert!(wanted_targets(&active, &streams).is_empty());
        active
            .nodes
            .insert(source, selection(CaptureIntent::RoutedInput));
        streams[0].endpoint = StreamEndpoint::Application {
            pid: 12,
            creation_time_100ns: 35,
        };
        assert!(wanted_targets(&active, &streams).is_empty());
    }

    fn observation(
        node: NodeId,
        endpoint: StreamEndpoint,
        input: bool,
    ) -> ProfessionalStreamObservation {
        ProfessionalStreamObservation {
            node,
            endpoint,
            input,
            master: !input,
            requested: DeviceOptions::default(),
            actual: NativeStreamInfo {
                sample_rate: 48_000,
                format: moiren_engine::audio_config::SampleFormat::Float32,
                buffer_frames: 480,
                channels: 2,
            },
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
        }
    }
}
