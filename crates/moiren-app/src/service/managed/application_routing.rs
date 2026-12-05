//! Reconciles active graph captures with the Windows app routing preferences.
//! Windows policy calls and USB/IP lifecycle operations live on one worker.
use super::*;
use moiren_engine::{
    boundary::CaptureIntent,
    host::NodeConfig,
    node::{InputSource, OutputTarget},
};
use moiren_windows_audio::{
    application_route::ApplicationRoute, engine_backend::StreamEndpoint,
    process_loopback::inspect_process, silent_endpoint::SilentEndpoint,
};
use std::{collections::BTreeSet, sync::Mutex, thread::JoinHandle};

type Identity = (u32, u64);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const ENDPOINT_RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Request {
    targets: BTreeSet<Identity>,
    stop: bool,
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
        if !request.stop && request.targets != targets {
            request.targets = targets;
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

fn run(shared: &Shared) {
    let mut endpoint = None::<SilentEndpoint>;
    let mut retry_endpoint_at = Instant::now();
    // A failed policy write is not retried until the capture leaves or the
    // endpoint is recreated. In particular, don't fight preference changes.
    let mut leases = BTreeMap::<Identity, Option<ApplicationRoute>>::new();
    let mut next_diagnostics = Instant::now();
    loop {
        let (stop, targets) = {
            let request = shared.request.lock().unwrap_or_else(|p| p.into_inner());
            (request.stop, request.targets.clone())
        };
        leases.retain(|identity, _| !stop && targets.contains(identity));
        if stop {
            break;
        }
        let present = endpoint.as_ref().is_none_or(|sink| {
            sink.is_present().unwrap_or_else(|error| {
                log::warn!("Silent endpoint status: {error}");
                false
            })
        });
        if targets.is_empty() || !present {
            leases.clear();
            endpoint = None;
        }
        if targets.is_empty() {
            retry_endpoint_at = Instant::now();
        }
        if !targets.is_empty() && endpoint.is_none() && Instant::now() >= retry_endpoint_at {
            report(shared, &targets, |_| ApplicationRouteStatus::Starting);
            match SilentEndpoint::start() {
                Ok(sink) => endpoint = Some(sink),
                Err(error) => {
                    log::warn!("Silent endpoint unavailable: {error}");
                    retry_endpoint_at = Instant::now() + ENDPOINT_RETRY;
                }
            }
        }
        // Startup can take seconds. Read the latest intent again before
        // changing persisted Windows preferences.
        let current = shared.request.lock().unwrap_or_else(|p| p.into_inner());
        if current.stop || current.targets != targets {
            continue;
        }
        drop(current);
        if let Some(sink) = &endpoint {
            let mut names = BTreeMap::<_, usize>::new();
            let identities: BTreeMap<_, _> = targets
                .iter()
                .filter_map(|&(pid, started)| {
                    let identity = inspect_process(pid).ok()?;
                    if identity.creation_time_100ns != started {
                        return None;
                    }
                    let name = identity.executable_name.to_lowercase();
                    *names.entry(name.clone()).or_default() += 1;
                    Some(((pid, started), name))
                })
                .collect();
            // PID-based policy can share a persisted key across instances
            // of one application. Avoid competing leases for either PID.
            let eligible = |id: &Identity| {
                identities
                    .get(id)
                    .is_some_and(|name| names.get(name) == Some(&1))
            };
            leases.retain(|id, _| eligible(id));
            for &(pid, started) in targets.iter().filter(|id| eligible(id)) {
                leases.entry((pid, started)).or_insert_with(|| {
                    ApplicationRoute::apply(pid, started, sink.endpoint_id())
                        .map_err(|error| log::warn!("Application route unavailable: {error}"))
                        .ok()
                });
            }
            if Instant::now() >= next_diagnostics {
                if let Some(pcm) = sink.diagnostics().pcm {
                    log::info!(target: "moiren::audio::silent_endpoint", "{pcm:?}");
                }
                next_diagnostics = Instant::now() + ENDPOINT_RETRY;
            }
        }
        report(shared, &targets, |identity| {
            let Some(Some(route)) = leases.get(identity) else {
                return ApplicationRouteStatus::Unavailable;
            };
            match route.is_observed() {
                Ok(true) => ApplicationRouteStatus::OnSilentEndpoint,
                Ok(false) | Err(_) => ApplicationRouteStatus::AwaitingSession,
            }
        });
        thread::park_timeout(POLL_INTERVAL);
    }
    // Restore the preferences while the silent endpoint still exists.
    drop(leases);
    drop(endpoint);
}

fn report(
    shared: &Shared,
    targets: &BTreeSet<Identity>,
    mut status: impl FnMut(&Identity) -> ApplicationRouteStatus,
) {
    let observations: Arc<[_]> = targets
        .iter()
        .map(|id| ApplicationRouteObservation {
            pid: id.0,
            creation_time_100ns: id.1,
            status: status(id),
        })
        .collect();
    let request = shared.request.lock().unwrap_or_else(|p| p.into_inner());
    if !request.stop && &request.targets == targets {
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
