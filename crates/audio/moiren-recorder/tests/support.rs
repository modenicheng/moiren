//! Verbatim mirror of `moiren-engine`'s `tests/host/support.rs`. The recorder
//! crate owns its copy so the host recording suite travels with the worker it
//! tests (the plain `record_*` semantics it pins are this crate's own).
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use moiren_core::graph::{NodeId, NodeKind, SendParams};
use moiren_engine::{
    boundary::{BoundaryReport, ConstantSource, RtAudioSink},
    buffer::AudioBlock,
    compiler::{CompiledBindings, NodeBindings},
    host::*,
    node::{DeviceOptions, InputConfig, InputSource, OutputConfig, OutputTarget},
    processor::ProcessContext,
    runtime::Engine,
    sample::ProcessingSample,
};

pub const TIMEOUT: Duration = if cfg!(miri) {
    Duration::from_secs(120)
} else {
    Duration::from_secs(3)
};

#[derive(Default)]
pub struct State {
    pub prepares: AtomicUsize,
    pub starts: AtomicUsize,
    pub attaches: AtomicUsize,
    pub hold_attach: AtomicBool,
    pub stops: AtomicUsize,
    pub sinks: AtomicUsize,
    pub sources: AtomicUsize,
    pub last_sample: AtomicU64,
    pub unavailable: AtomicBool,
    pub block_update: AtomicBool,
    pub ignore_update_cancel: AtomicBool,
    pub panic_prepare: AtomicBool,
    pub fail_update: AtomicBool,
    pub fail_owner: AtomicBool,
    /// One-shot runtime absence-class owner failure: the owner dies exactly
    /// once with `BackendError::ResourceAbsent` (a mid-run device unplug).
    pub absent_owner_once: AtomicBool,
    pub pause_audio: AtomicBool,
    /// Larger windows need not wait for a timer tick per eight samples.
    pub render_frames: AtomicUsize,
    pub fail_stop: AtomicBool,
    /// The owner's stop keeps the runtime, like a wedged native owner
    /// abandoned past its teardown deadline.
    pub lose_engine: AtomicBool,
    pub events: Mutex<VecDeque<ResourceEvent>>,
    pub drops: Mutex<Vec<String>>,
}
#[derive(Clone, Default)]
pub struct FakeBackend(pub Arc<State>);
impl<S: ProcessingSample> EngineBackend<S> for FakeBackend {
    fn prepare(
        &self,
        request: PrepareRequest<'_>,
        cancel: &CancellationToken,
    ) -> Result<PreparedBackend<S>, BackendError> {
        self.0.prepares.fetch_add(1, Ordering::SeqCst);
        if self.0.panic_prepare.swap(false, Ordering::SeqCst) {
            panic!("injected prepare panic");
        }
        if self.0.unavailable.load(Ordering::SeqCst) {
            return Err(BackendError::ResourceUnavailable {
                kind: UnavailableKind::Busy,
                detail: "selected endpoint".into(),
            });
        }
        if request.mode == PrepareMode::Update {
            while self.0.block_update.load(Ordering::SeqCst) {
                if self.0.ignore_update_cancel.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(2));
                } else if cancel.wait_cancelled(Duration::from_millis(2)) {
                    return Err(BackendError::Cancelled);
                }
            }
            if self.0.fail_update.load(Ordering::SeqCst) {
                return Err(BackendError::Unsupported {
                    kind: UnsupportedKind::InvalidRequest,
                    detail: "injected update failure".into(),
                });
            }
        }
        let mut bindings = NodeBindings::new();
        for (&node, config) in &request.project.nodes {
            if request.reuse.iter().any(|&(reused, _)| reused == node) {
                continue;
            }
            match config {
                NodeConfig::Input(config) => {
                    self.0.sources.fetch_add(1, Ordering::SeqCst);
                    bindings
                        .bind_source(
                            node,
                            ConstantSource {
                                channels: config.channels,
                                value: 1.0,
                            },
                        )
                        .unwrap();
                }
                NodeConfig::Output(config) => {
                    self.0.sinks.fetch_add(1, Ordering::SeqCst);
                    bindings
                        .bind_sink(
                            node,
                            Sink {
                                state: Arc::clone(&self.0),
                                channels: config.channels,
                            },
                        )
                        .unwrap();
                }
                _ => {}
            }
        }
        Ok(PreparedBackend {
            bindings,
            transport: (request.mode == PrepareMode::Initial)
                .then(|| Box::new(Transport(Arc::clone(&self.0))) as Box<dyn PreparedTransport<S>>),
        })
    }
    fn poll_resource(&self) -> Option<ResourceEvent> {
        self.0.events.lock().unwrap().pop_front()
    }
}
struct Sink {
    state: Arc<State>,
    channels: usize,
}
impl<S: ProcessingSample> RtAudioSink<S> for Sink {
    fn channel_count(&self) -> usize {
        self.channels
    }
    fn write(&mut self, _: &ProcessContext, input: AudioBlock<'_, S>) -> BoundaryReport {
        self.state
            .last_sample
            .store(input.channel(0)[0].to_f64().to_bits(), Ordering::SeqCst);
        BoundaryReport {
            transferred_frames: input.frames(),
            ..Default::default()
        }
    }
}
impl Drop for Sink {
    fn drop(&mut self) {
        self.state
            .drops
            .lock()
            .unwrap()
            .push(thread::current().name().unwrap_or("unnamed").to_string());
    }
}
struct Transport(Arc<State>);
impl<S: ProcessingSample> PreparedTransport<S> for Transport {
    fn attach(
        self: Box<Self>,
        mut engine: Engine<S>,
        _: &CompiledBindings,
        cancel: CancellationToken,
    ) -> Result<Box<dyn BackendOwner<S>>, Box<AttachFailure<S>>> {
        let state = Arc::clone(&self.0);
        let status = Arc::new(Mutex::new(OwnerStatus::Starting));
        let timeline = Arc::new(Mutex::new(None));
        let driver_status = Arc::clone(&status);
        let driver_timeline = Arc::clone(&timeline);
        let driver_cancel = cancel.clone();
        let activated = Arc::new(AtomicBool::new(false));
        let driver_activated = Arc::clone(&activated);
        self.0.attaches.fetch_add(1, Ordering::SeqCst);
        let thread = thread::Builder::new()
            .name("fake-audio-owner".into())
            .spawn(move || {
                while !driver_activated.load(Ordering::SeqCst) && !driver_cancel.is_cancelled() {
                    driver_cancel.wait_cancelled(Duration::from_millis(1));
                }
                let mut error = None;
                let frames = state.render_frames.load(Ordering::Relaxed).max(8);
                while !driver_cancel.is_cancelled() {
                    if state.fail_owner.load(Ordering::SeqCst) {
                        error = Some(BackendError::ResourceUnavailable {
                            kind: UnavailableKind::OwnerStopped,
                            detail: "owner disconnected".into(),
                        });
                        break;
                    }
                    if state.absent_owner_once.swap(false, Ordering::SeqCst) {
                        error = Some(BackendError::ResourceAbsent {
                            kind: AbsentKind::RemovedOrInactive,
                            detail: "selected endpoint was removed or became inactive".into(),
                        });
                        break;
                    }
                    if state.pause_audio.load(Ordering::SeqCst) {
                        driver_cancel.wait_cancelled(Duration::from_millis(1));
                        continue;
                    }
                    match catch_unwind(AssertUnwindSafe(|| engine.render(frames))) {
                        Ok(Ok(_)) => {
                            *driver_timeline.lock().unwrap() = Some(OwnerTimeline {
                                epoch: engine.epoch(),
                                revision: engine.revision(),
                                frame: engine.timeline(),
                            });
                            *driver_status.lock().unwrap() = OwnerStatus::Running;
                        }
                        Ok(Err(failure)) => {
                            error = Some(BackendError::Failed(failure.to_string()));
                            break;
                        }
                        Err(_) => {
                            error = Some(BackendError::WorkerPanicked);
                            break;
                        }
                    }
                    driver_cancel.wait_cancelled(Duration::from_millis(1));
                }
                if let Some(error) = &error {
                    *driver_status.lock().unwrap() = OwnerStatus::Failed(error.clone());
                }
                OwnerReturn {
                    engine: Some(engine),
                    error,
                }
            })
            .unwrap();
        while self.0.hold_attach.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(2));
        }
        Ok(Box::new(Owner {
            state: Arc::clone(&self.0),
            thread,
            status,
            timeline,
            cancel,
            activated,
        }))
    }
}
struct Owner<S: ProcessingSample> {
    state: Arc<State>,
    thread: JoinHandle<OwnerReturn<S>>,
    status: Arc<Mutex<OwnerStatus>>,
    timeline: Arc<Mutex<Option<OwnerTimeline>>>,
    cancel: CancellationToken,
    activated: Arc<AtomicBool>,
}
impl<S: ProcessingSample> BackendOwner<S> for Owner<S> {
    fn activate(&self) -> Result<(), BackendError> {
        if self.cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        self.activated
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| BackendError::Failed("owner already activated".into()))?;
        self.state.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn cancel(&self) {
        self.cancel.cancel();
    }
    fn status(&self) -> OwnerStatus {
        self.status.lock().unwrap().clone()
    }
    fn timeline(&self) -> Option<OwnerTimeline> {
        *self.timeline.lock().unwrap()
    }
    fn stop_and_join(self: Box<Self>) -> OwnerReturn<S> {
        self.cancel.cancel();
        let mut result = self.thread.join().unwrap();
        if self.state.fail_stop.load(Ordering::SeqCst) {
            result.error = Some(BackendError::Failed("injected stop failure".into()));
        }
        if self.state.lose_engine.load(Ordering::SeqCst) {
            result.engine = None;
        }
        self.state.stops.fetch_add(1, Ordering::SeqCst);
        result
    }
}

pub fn project() -> (EngineProject, NodeId, NodeId, NodeId) {
    project_with_channels(1)
}

pub fn project_with_channels(channels: usize) -> (EngineProject, NodeId, NodeId, NodeId) {
    let mut project = EngineProject::default();
    let input = project
        .graph
        .create_node(NodeKind::Source, channels)
        .unwrap();
    let gain = project.graph.create_node(NodeKind::Gain, channels).unwrap();
    let output = project.graph.create_node(NodeKind::Sink, channels).unwrap();
    project.nodes.insert(
        input,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "constant".into(),
            },
            channels,
            device: DeviceOptions::default(),
        }),
    );
    project
        .nodes
        .insert(gain, NodeConfig::Gain { initial: 1.0 });
    project.nodes.insert(
        output,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Software {
                name: "probe".into(),
            },
            channels,
            device: DeviceOptions::default(),
        }),
    );
    let source = project.graph.get_node(input).unwrap().outputs()[0].id();
    let gain_input = project.graph.get_node(gain).unwrap().inputs()[0].id();
    let gain_output = project.graph.get_node(gain).unwrap().outputs()[0].id();
    let destination = project.graph.get_node(output).unwrap().inputs()[0].id();
    project
        .graph
        .connect(source, gain_input, SendParams::default())
        .unwrap();
    project
        .graph
        .connect(gain_output, destination, SendParams::default())
        .unwrap();
    (project, input, gain, output)
}
pub fn wait(observer: &EngineObserver, predicate: impl Fn(&HostSnapshot) -> bool) -> HostSnapshot {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let snapshot = observer.snapshot();
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "host did not progress: {snapshot:?}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

/// Polls `poll` every 2 ms until it yields a value, then returns it.
///
/// This is the generic deadline loop behind the [`wait`] family, shared by
/// host-side progress that has no dedicated helper (managed subscriptions,
/// write gates, coordinator queues). Panics with `what` once `timeout`
/// (normally [`TIMEOUT`]) elapses.
pub fn wait_until<T>(what: &str, timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = poll() {
            return value;
        }
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(2));
    }
}

pub fn wait_count(counter: &AtomicUsize, expected: usize) {
    wait_until("counter did not reach the expected count", TIMEOUT, || {
        (counter.load(Ordering::SeqCst) >= expected).then_some(())
    });
}
pub fn wait_sample(state: &State, expected: f64) {
    let deadline = Instant::now() + TIMEOUT;
    while (f64::from_bits(state.last_sample.load(Ordering::SeqCst)) - expected).abs() > 1e-5 {
        assert!(
            Instant::now() < deadline,
            "expected {expected}, got {}",
            f64::from_bits(state.last_sample.load(Ordering::SeqCst))
        );
        thread::sleep(Duration::from_millis(2));
    }
}

pub fn wait_parameter_consumed(receipt: &ParameterReceipt) -> ParameterOutcome {
    wait_until("parameter command remained queued", TIMEOUT, || {
        let outcome = receipt.outcome();
        (outcome != ParameterOutcome::Queued).then_some(outcome)
    })
}
