//! S4b-2 end-to-end plugin reuse: sidechain plug, width change, and unplug
//! ride the host's graph-update path — the same `PreparedPlan::with_reuse` +
//! `PlanSwap` funnel the supervisor drives, with the candidate's plugin slot
//! held by the reused-instance reservation (`bind_reused_plugin`) — while
//! one live instance keeps serving across all three swaps. The cross-block
//! counter stays observable in the main output, constructions stay at one,
//! the handover renders stay heap-neutral, and a main-width change still
//! refuses reuse at the swap gate. In-process fake instances only, so the
//! whole scenario belongs in CI's Miri matrix.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use moiren_core::graph::{LogicalGraph, NodeId, NodeKind, SendParams};
use moiren_engine::{
    boundary::{BoundaryReport, ConstantSource, RtAudioSink, RtAudioSource, audio_bridge},
    buffer::{AudioBlock, AudioBlockMut},
    compiler::{CompiledBindings, NodeBindings, UpdateCompileError, compile, compile_update},
    host::{
        AttachFailure, BackendError, BackendOwner, CancellationToken, EditOutcome, EngineBackend,
        EngineControl, EngineHost, EngineObserver, EngineProject, HostConfig, NodeConfig,
        OwnerReturn, OwnerStatus, OwnerTimeline, PluginLifecycleHost, PrepareMode, PrepareRequest,
        PreparedBackend, PreparedTransport, ProjectError,
    },
    node::{DeviceOptions, InputConfig, InputSource, OutputConfig, OutputTarget},
    processor::{PluginProcessor, PluginSettings, PreparedPluginInstance, ProcessContext},
    runtime::{Engine, PlanSwapError},
    sample::ProcessingSample,
};
use moiren_plugins::{
    PluginInstance, PluginParamEvent, PluginProcessAudio, PluginProcessError,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat},
};

use super::allocation::track_heap;
use super::common::{compile_config, connect_with, engine_config};

const MAIN: usize = 2;
/// The fake owner always renders this many frames, so output channel 1's
/// counter maps onto `frame / BLOCK`.
const BLOCK: u64 = 8;
const TIMEOUT: Duration = if cfg!(miri) {
    Duration::from_secs(120)
} else {
    Duration::from_secs(3)
};
/// Output capture bound: the scenario reads only frames below it; later
/// renders simply stop being captured.
const CAP_FRAMES: usize = 8192;

/// Shared telemetry of the fake instances: one construction counter for the
/// whole scenario, plus a mirror of the live instance's cross-block state and
/// its last aux view, so the test can observe them without touching the
/// render thread.
#[derive(Default)]
struct Telemetry {
    constructions: AtomicU64,
    connected: AtomicUsize,
    bus0_bits: [AtomicU32; 2],
}

impl Telemetry {
    fn constructions(&self) -> u64 {
        self.constructions.load(Ordering::SeqCst)
    }
}

/// The plugin under test. Channel 0 of the main output echoes aux bus 0's
/// first channel (the never-written zero plane once unconnected); channel 1
/// carries the instance's cross-block block counter, so a rebuilt instance
/// resets it into the audible output. Connectivity and the last aux frame
/// are mirrored into the telemetry.
struct ReuseProbe {
    descriptor: PluginDescriptor,
    blocks: u64,
    telemetry: Arc<Telemetry>,
}

impl ReuseProbe {
    fn new(descriptor: PluginDescriptor, telemetry: &Arc<Telemetry>) -> Self {
        telemetry.constructions.fetch_add(1, Ordering::SeqCst);
        Self {
            descriptor,
            blocks: 0,
            telemetry: Arc::clone(telemetry),
        }
    }
}

impl PluginInstance for ReuseProbe {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn parameters(&self) -> &[moiren_plugins::spec::PluginParameterSpec] {
        &[]
    }
    fn latency_frames(&self) -> u32 {
        0
    }
    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        _: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        self.blocks += 1;
        let telemetry = &*self.telemetry;
        let bus = audio.aux_inputs.first();
        telemetry.connected.store(
            bus.is_some_and(|bus| bus.connected) as usize,
            Ordering::SeqCst,
        );
        for (slot, channel) in telemetry.bus0_bits.iter().enumerate() {
            let bits = bus
                .and_then(|bus| bus.channels.get(slot))
                .and_then(|slice| slice.first())
                .map_or(0.0_f32.to_bits(), |sample| sample.to_bits());
            channel.store(bits, Ordering::SeqCst);
        }
        for (index, out) in audio.main_outputs.iter_mut().enumerate() {
            match index {
                // The aux echo: staged signal when wired, zero plane when not.
                0 => {
                    out.fill(0.0);
                    if let Some(source) = bus.and_then(|bus| bus.channels.first()) {
                        out.copy_from_slice(source);
                    }
                }
                // The cross-block counter: exact small integers survive the
                // f32 staging round trip, and a rebuilt instance restarts it.
                _ => out.fill(self.blocks as f32),
            }
        }
        Ok(())
    }
}

/// The fake split lifecycle host: every instantiate hands out one more
/// in-process probe and bumps the construction counter the reuse path must
/// hold at one.
struct ProbeHost(Arc<Telemetry>);

impl PluginLifecycleHost for ProbeHost {
    fn instantiate(
        &self,
        _: NodeId,
        settings: &PluginSettings,
        _: f64,
        _: usize,
        _: &CancellationToken,
    ) -> Result<PreparedPluginInstance, moiren_plugins::PluginError> {
        Ok(PreparedPluginInstance {
            instance: Box::new(ReuseProbe::new(settings.descriptor.clone(), &self.0)),
            parameters: Vec::new(),
            initial_values: Vec::new(),
            channels: settings.descriptor.channels() as usize,
        })
    }
}

/// Per-channel constant source for the stereo sidechain feed.
struct ChannelValues {
    values: Arc<[f64]>,
}

impl<S: ProcessingSample> RtAudioSource<S> for ChannelValues {
    fn channel_count(&self) -> usize {
        self.values.len()
    }
    fn read(&mut self, ctx: &ProcessContext, mut output: AudioBlockMut<'_, S>) -> BoundaryReport {
        for (channel, value) in self.values.iter().enumerate() {
            output.channel_mut(channel)[..ctx.frames].fill(S::from_f64(*value));
        }
        BoundaryReport {
            transferred_frames: ctx.frames,
            ..BoundaryReport::default()
        }
    }
}

/// Timeline-indexed capture of the sink stream; every sample lands in its
/// own cell exactly once (the engine timeline never rewinds), so reading a
/// slot after the timeline passed it is race-free.
struct Capture {
    cells: Vec<AtomicU64>,
    channels: usize,
}

impl Capture {
    fn sample(&self, frame: u64, channel: usize) -> f64 {
        f64::from_bits(
            self.cells[(frame as usize * self.channels) + channel].load(Ordering::SeqCst),
        )
    }
}

struct CaptureSink {
    channels: usize,
    capture: Arc<Capture>,
}

impl<S: ProcessingSample> RtAudioSink<S> for CaptureSink {
    fn channel_count(&self) -> usize {
        self.channels
    }
    fn write(&mut self, ctx: &ProcessContext, input: AudioBlock<'_, S>) -> BoundaryReport {
        for frame in 0..ctx.frames {
            let base = (ctx.timeline_start as usize + frame) * self.channels;
            if base + self.channels <= self.capture.cells.len() {
                for channel in 0..self.channels {
                    self.capture.cells[base + channel].store(
                        input.channel(channel)[frame].to_f64().to_bits(),
                        Ordering::SeqCst,
                    );
                }
            }
        }
        BoundaryReport {
            transferred_frames: ctx.frames,
            ..BoundaryReport::default()
        }
    }
}

/// Cumulative heap traffic of every owner-thread render.
#[derive(Default)]
struct Heap {
    alloc: AtomicU64,
    realloc: AtomicU64,
    dealloc: AtomicU64,
}

impl Heap {
    fn read(&self) -> (u64, u64, u64) {
        (
            self.alloc.load(Ordering::SeqCst),
            self.realloc.load(Ordering::SeqCst),
            self.dealloc.load(Ordering::SeqCst),
        )
    }
}

/// Minimal backend: named software constants on the input nodes, the capture
/// on the output node. Reused nodes are skipped exactly as the native backend
/// skips them, so update preparations bind nothing new.
#[derive(Clone)]
struct ProbeBackend {
    capture: Arc<Capture>,
    heap: Arc<Heap>,
    timeline: Arc<Mutex<Option<OwnerTimeline>>>,
    status: Arc<Mutex<OwnerStatus>>,
}

impl<S: ProcessingSample> EngineBackend<S> for ProbeBackend {
    fn prepare(
        &self,
        request: PrepareRequest<'_>,
        _: &CancellationToken,
    ) -> Result<PreparedBackend<S>, BackendError> {
        let mut bindings = NodeBindings::new();
        for (&node, config) in &request.project.nodes {
            if request.reuse.iter().any(|&(reused, _)| reused == node) {
                continue;
            }
            let failure = |error: moiren_engine::compiler::CompileError| {
                BackendError::Failed(error.to_string())
            };
            match config {
                NodeConfig::Input(input) => match &input.source {
                    InputSource::Software { name } if name == "side-mono" => bindings
                        .bind_source(
                            node,
                            ConstantSource {
                                channels: 1,
                                value: 0.5,
                            },
                        )
                        .map_err(failure)?,
                    InputSource::Software { name } if name == "side-stereo" => bindings
                        .bind_source(
                            node,
                            ChannelValues {
                                values: Arc::from([0.25, -0.75]),
                            },
                        )
                        .map_err(failure)?,
                    _ => bindings
                        .bind_source(
                            node,
                            ConstantSource {
                                channels: input.channels,
                                value: 0.125,
                            },
                        )
                        .map_err(failure)?,
                },
                NodeConfig::Output(output) => bindings
                    .bind_sink(
                        node,
                        CaptureSink {
                            channels: output.channels,
                            capture: Arc::clone(&self.capture),
                        },
                    )
                    .map_err(failure)?,
                _ => {}
            }
        }
        Ok(PreparedBackend {
            bindings,
            transport: (request.mode == PrepareMode::Initial).then(|| {
                Box::new(ProbeTransport {
                    heap: Arc::clone(&self.heap),
                    timeline: Arc::clone(&self.timeline),
                    status: Arc::clone(&self.status),
                }) as Box<dyn PreparedTransport<S>>
            }),
        })
    }
}

/// The engine owner renders `BLOCK`-frame blocks on its own thread, mirrors
/// the post-render timeline under a mutex, and accumulates every render's
/// heap counts — the thread-local counter stays on the thread that renders,
/// so the swap handover blocks are counted like any other.
struct ProbeTransport {
    heap: Arc<Heap>,
    timeline: Arc<Mutex<Option<OwnerTimeline>>>,
    status: Arc<Mutex<OwnerStatus>>,
}

impl<S: ProcessingSample> PreparedTransport<S> for ProbeTransport {
    fn attach(
        self: Box<Self>,
        mut engine: Engine<S>,
        _: &CompiledBindings,
        cancel: CancellationToken,
    ) -> Result<Box<dyn BackendOwner<S>>, Box<AttachFailure<S>>> {
        let status = Arc::clone(&self.status);
        let timeline = Arc::clone(&self.timeline);
        let heap = Arc::clone(&self.heap);
        let activated = Arc::new(AtomicBool::new(false));
        let driver_activated = Arc::clone(&activated);
        let driver_cancel = cancel.clone();
        // A plain named-builder spawn cannot fail in this environment.
        let thread = thread::Builder::new()
            .name("plugin-reuse-owner".into())
            .spawn(move || {
                while !driver_activated.load(Ordering::SeqCst) && !driver_cancel.is_cancelled() {
                    driver_cancel.wait_cancelled(Duration::from_millis(1));
                }
                let mut error = None;
                while !driver_cancel.is_cancelled() {
                    let (report, counts) = track_heap(|| engine.render(BLOCK as usize));
                    match report {
                        Ok(rendered) => {
                            heap.alloc.fetch_add(counts.0 as u64, Ordering::SeqCst);
                            heap.realloc.fetch_add(counts.1 as u64, Ordering::SeqCst);
                            heap.dealloc.fetch_add(counts.2 as u64, Ordering::SeqCst);
                            *timeline.lock().unwrap() = Some(OwnerTimeline {
                                epoch: engine.epoch(),
                                revision: engine.revision(),
                                frame: rendered.end,
                            });
                            *status.lock().unwrap() = OwnerStatus::Running;
                        }
                        Err(failure) => {
                            error = Some(BackendError::Failed(failure.to_string()));
                            break;
                        }
                    }
                    driver_cancel.wait_cancelled(Duration::from_millis(1));
                }
                if let Some(error) = &error {
                    *status.lock().unwrap() = OwnerStatus::Failed(error.clone());
                }
                OwnerReturn {
                    engine: Some(engine),
                    error,
                }
            })
            .expect("owner thread spawns");
        Ok(Box::new(ProbeOwner {
            thread,
            status: Arc::clone(&self.status),
            timeline: Arc::clone(&self.timeline),
            activated,
            cancel,
        }))
    }
}

struct ProbeOwner<S: ProcessingSample> {
    thread: JoinHandle<OwnerReturn<S>>,
    status: Arc<Mutex<OwnerStatus>>,
    timeline: Arc<Mutex<Option<OwnerTimeline>>>,
    activated: Arc<AtomicBool>,
    cancel: CancellationToken,
}

impl<S: ProcessingSample> BackendOwner<S> for ProbeOwner<S> {
    fn activate(&self) -> Result<(), BackendError> {
        if self.cancel.is_cancelled() {
            return Err(BackendError::Cancelled);
        }
        self.activated
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| BackendError::Failed("owner already activated".into()))?;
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
        self.thread.join().unwrap()
    }
}

/// Main `main`-channel descriptor with one declared 2-channel aux input bus.
fn descriptor(main: u32) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/test-reuse.clap".into(),
        id: "test.reuse".into(),
        name: "Test Reuse".into(),
        vendor: "Moiren".into(),
        version: "1".into(),
        input_channels: main,
        output_channels: main,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout {
            aux_inputs: vec![PluginAudioBus {
                index: 1,
                name: "Sidechain".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: true,
            }],
            aux_outputs: Vec::new(),
        },
    }
}

/// Source → plugin → sink with both sidechain feeds present but unconnected;
/// the plugin's sidechain port is declared once up front so the three edits
/// below only ever add, swap, and remove edges (node and configuration stay
/// structurally identical, which is what keeps the reuse reservation valid).
fn reuse_project() -> (EngineProject, NodeId, NodeId, NodeId) {
    let mut project = EngineProject::default();
    project.processing.engine = engine_config();
    let main = project.graph.create_node(NodeKind::Source, MAIN).unwrap();
    let side_mono = project.graph.create_node(NodeKind::Source, 1).unwrap();
    let side_stereo = project.graph.create_node(NodeKind::Source, MAIN).unwrap();
    let plugin = project.graph.create_node(NodeKind::Plugin, MAIN).unwrap();
    let output = project.graph.create_node(NodeKind::Sink, MAIN).unwrap();
    project.graph.sync_plugin_ports(plugin, MAIN, &[2]).unwrap();
    project.nodes.insert(
        main,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "main".into(),
            },
            channels: MAIN,
            device: DeviceOptions::default(),
        }),
    );
    project.nodes.insert(
        side_mono,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "side-mono".into(),
            },
            channels: 1,
            device: DeviceOptions::default(),
        }),
    );
    project.nodes.insert(
        side_stereo,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "side-stereo".into(),
            },
            channels: MAIN,
            device: DeviceOptions::default(),
        }),
    );
    project.nodes.insert(
        plugin,
        NodeConfig::Plugin(PluginSettings {
            descriptor: descriptor(MAIN as u32),
            parameters: Vec::new(),
            preset: None,
            preset_program: None,
            state_revision: 0,
        }),
    );
    project.nodes.insert(
        output,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Software {
                name: "probe".into(),
            },
            channels: MAIN,
            device: DeviceOptions::default(),
        }),
    );
    connect_with(&mut project.graph, main, plugin, SendParams::default());
    connect_with(&mut project.graph, plugin, output, SendParams::default());
    (project, plugin, side_mono, side_stereo)
}

fn capture() -> Arc<Capture> {
    Arc::new(Capture {
        cells: (0..CAP_FRAMES * MAIN).map(|_| AtomicU64::new(0)).collect(),
        channels: MAIN,
    })
}

fn open_host(
    project: EngineProject,
    telemetry: &Arc<Telemetry>,
    capture: &Arc<Capture>,
) -> (EngineHost<f64>, Arc<Heap>) {
    let heap = Arc::new(Heap::default());
    let backend = ProbeBackend {
        capture: Arc::clone(capture),
        heap: Arc::clone(&heap),
        timeline: Arc::new(Mutex::new(None)),
        status: Arc::new(Mutex::new(OwnerStatus::Starting)),
    };
    let config = HostConfig {
        plugin_host: Some(Arc::new(ProbeHost(Arc::clone(telemetry)))),
        ..HostConfig::default()
    };
    let host = EngineHost::<f64>::open(config, project, backend).unwrap();
    (host, heap)
}

/// First frame the observer has seen rendered by `revision`.
fn wait_revision(observer: &EngineObserver, revision: u64) -> u64 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let snapshot = observer.snapshot();
        if let Some(timeline) = &snapshot.timeline
            && timeline.revision == revision
        {
            return timeline.frame;
        }
        assert!(
            Instant::now() < deadline,
            "revision {revision} never rendered: {:?} / {:?}",
            snapshot.update,
            snapshot.fault,
        );
        thread::sleep(Duration::from_millis(2));
    }
}

/// Poll until the timeline advanced past `at_least`, then return that frame.
fn wait_frames(observer: &EngineObserver, at_least: u64) -> u64 {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let snapshot = observer.snapshot();
        if snapshot
            .timeline
            .is_some_and(|timeline| timeline.frame >= at_least)
        {
            return snapshot.timeline.unwrap().frame;
        }
        assert!(
            Instant::now() < deadline,
            "timeline stalled before {at_least}: {:?}",
            snapshot.fault,
        );
        thread::sleep(Duration::from_millis(2));
    }
}

/// Assert every captured frame in `from..to`: channel 0 echoes `echo`, and
/// channel 1 carries the cross-block counter `(frame / BLOCK) + 1`.
fn assert_window(capture: &Capture, from: u64, to: u64, echo: f64) {
    for frame in from..to {
        assert_eq!(capture.sample(frame, 0), echo, "frame {frame} aux echo");
        assert_eq!(
            capture.sample(frame, 1),
            (frame / BLOCK + 1) as f64,
            "frame {frame} lost the cross-block counter",
        );
    }
}

/// Drive one graph edit through the host, wait until `expected_revision` has
/// rendered at least two more blocks, and return the captured window `(from,
/// to)` of frames the new plan governed.
fn run_step(
    control: &EngineControl,
    observer: &EngineObserver,
    edit: impl FnOnce(&mut EngineProject) -> Result<(), ProjectError> + Send + 'static,
    expected_revision: u64,
) -> (u64, u64) {
    let receipt = control.edit(edit).unwrap();
    match receipt.wait(TIMEOUT) {
        EditOutcome::Activated { plan_revision, .. } => {
            assert_eq!(plan_revision, Some(expected_revision));
        }
        outcome => panic!("edit did not activate: {outcome:?}"),
    }
    let from = wait_revision(observer, expected_revision);
    let to = wait_frames(observer, from + 2 * BLOCK);
    (from, to)
}

/// The three sidechain edits — plug a mono feed, swap to a stereo feed,
/// unplug — each migrate the SAME plugin instance across a plan swap: the
/// construction counter stays at one, the cross-block counter keeps growing
/// through the main output, the echoed aux content follows the wiring
/// (1→2 fan-out, 2→2 identity, then bit-zero after the unplug although the
/// staging plane still holds the stereo signal), every render around the
/// handovers stays heap-neutral, and the node configuration satisfies
/// `same_structure` throughout.
#[test]
fn sidechain_plug_width_and_unplug_swaps_keep_one_plugin_instance() {
    let telemetry = Arc::new(Telemetry::default());
    let (project, plugin, side_mono, side_stereo) = reuse_project();
    let plugin_config = project.nodes[&plugin].clone();
    let sidechain_port = project.graph.get_node(plugin).unwrap().inputs()[1].id();
    let capture = capture();
    let (host, heap) = open_host(project, &telemetry, &capture);
    let control = host.control();
    let observer = host.observer();

    // Baseline: sidechain declared but unconnected; the zero plane serves.
    let from = wait_revision(&observer, 1);
    let to = wait_frames(&observer, from + 2 * BLOCK);
    assert_window(&capture, from, to, 0.0);
    assert_eq!(telemetry.constructions(), 1);
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 0);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
    assert_eq!(
        telemetry.bus0_bits[1].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
    assert_eq!(heap.read(), (0, 0, 0));

    // Step 1: wire the mono feed; the 1→2 adaptation echoes 0.5.
    let (from, to) = run_step(
        &control,
        &observer,
        move |project| {
            project.graph.connect(
                first_output(project, side_mono),
                sidechain_port,
                SendParams::default(),
            )?;
            Ok(())
        },
        2,
    );
    assert_window(&capture, from, to, 0.5);
    assert_eq!(telemetry.constructions(), 1);
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 1);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.5_f32.to_bits()
    );
    assert_eq!(
        telemetry.bus0_bits[1].load(Ordering::SeqCst),
        0.5_f32.to_bits()
    );
    assert_eq!(heap.read(), (0, 0, 0));
    assert!(plugin_config.same_structure(&observer.read().active.as_ref().unwrap().nodes[&plugin]));

    // Step 2: swap to the stereo feed; the 2→2 identity echoes channel 0.
    let (from, to) = run_step(
        &control,
        &observer,
        move |project| {
            let stale = project
                .graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == sidechain_port)
                .map(|edge| edge.id())
                .unwrap();
            project.graph.disconnect(stale)?;
            project.graph.connect(
                first_output(project, side_stereo),
                sidechain_port,
                SendParams::default(),
            )?;
            Ok(())
        },
        3,
    );
    assert_window(&capture, from, to, 0.25);
    assert_eq!(telemetry.constructions(), 1);
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 1);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.25_f32.to_bits()
    );
    assert_eq!(
        telemetry.bus0_bits[1].load(Ordering::SeqCst),
        (-0.75_f32).to_bits()
    );
    assert_eq!(heap.read(), (0, 0, 0));
    assert!(plugin_config.same_structure(&observer.read().active.as_ref().unwrap().nodes[&plugin]));

    // Step 3: unplug. The staging plane still holds [0.25, -0.75] from step
    // 2, so the bit-zero view can only come from the shared zero plane.
    let (from, to) = run_step(
        &control,
        &observer,
        move |project| {
            let stale = project
                .graph
                .edges()
                .iter()
                .find(|edge| edge.dst_port() == sidechain_port)
                .map(|edge| edge.id())
                .unwrap();
            project.graph.disconnect(stale)?;
            Ok(())
        },
        4,
    );
    assert_window(&capture, from, to, 0.0);
    assert_eq!(telemetry.constructions(), 1);
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 0);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
    assert_eq!(
        telemetry.bus0_bits[1].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
    assert_eq!(heap.read(), (0, 0, 0));
    assert!(plugin_config.same_structure(&observer.read().active.as_ref().unwrap().nodes[&plugin]));
    assert!(observer.snapshot().plugin_init_failures.is_empty());
}

/// First output port of `node` inside the edited project.
fn first_output(project: &EngineProject, node: NodeId) -> moiren_core::graph::PortId {
    project.graph.get_node(node).unwrap().outputs()[0].id()
}

/// The contrast case at the swap gate itself: with the dynamic-sidechain
/// opt-in enabled, a main-width change (2 → 4) still refuses to migrate the
/// live instance — the update compile reports the existing
/// `IncompatibleProcessor` rejection and the candidate (with its fresh
/// instance) is dropped, while the live instance keeps serving with its
/// counter unbroken.
#[test]
fn main_width_change_still_refuses_plugin_reuse_at_the_swap_gate() {
    let telemetry = Arc::new(Telemetry::default());
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, MAIN).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, MAIN).unwrap();
    let sink = graph.create_node(NodeKind::Sink, MAIN).unwrap();
    graph.sync_plugin_ports(plugin, MAIN, &[2]).unwrap();
    connect_with(&mut graph, source, plugin, SendParams::default());
    connect_with(&mut graph, plugin, sink, SendParams::default());
    let (writer, mut reader) = audio_bridge::<f64>(MAIN, 2 * BLOCK as usize, 4096).unwrap();
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            source,
            ConstantSource {
                channels: MAIN,
                value: 0.125,
            },
        )
        .unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    bindings
        .bind_plugin(
            plugin,
            live_probe(descriptor(MAIN as u32), Arc::clone(&telemetry)),
        )
        .unwrap();
    let mut active = compile(&graph, bindings, compile_config(1)).unwrap();
    active.engine.render(BLOCK as usize).unwrap();
    let live_plugin_node = plugin;

    // Candidate: the same plugin node widened to 4, with a fresh instance
    // that accepts the wider main pair — only the swap gate can refuse it.
    let wide = 4;
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, wide).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, wide).unwrap();
    let sink = graph.create_node(NodeKind::Sink, wide).unwrap();
    graph.sync_plugin_ports(plugin, wide, &[2]).unwrap();
    connect_with(&mut graph, source, plugin, SendParams::default());
    connect_with(&mut graph, plugin, sink, SendParams::default());
    let (writer, _) = audio_bridge::<f64>(wide, BLOCK as usize, 4096).unwrap();
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            source,
            ConstantSource {
                channels: wide,
                value: 0.125,
            },
        )
        .unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    let candidate_telemetry = Arc::new(Telemetry::default());
    bindings
        .bind_plugin(
            plugin,
            live_probe(descriptor(wide as u32), candidate_telemetry),
        )
        .unwrap();
    let reuse = [(plugin, active.bindings.node(live_plugin_node).unwrap())];
    let outcome = compile_update(
        &graph,
        bindings,
        compile_config(2),
        &active.engine.plan_snapshot(),
        &reuse,
        None,
    );
    let Err(UpdateCompileError::Swap(PlanSwapError::IncompatibleProcessor)) = outcome else {
        panic!("the widened candidate was expected to fail reuse, not compile");
    };

    // The live instance was neither replaced nor restarted: the counter
    // continues across the next block.
    active.engine.render(BLOCK as usize).unwrap();
    let mut samples = [0.0; (BLOCK as usize) * MAIN * 2];
    assert_eq!(
        reader
            .read_interleaved(&mut samples)
            .unwrap()
            .transferred_frames,
        2 * BLOCK as usize,
    );
    for (index, sample) in samples.iter().enumerate() {
        let (frame, channel) = ((index / MAIN) as u64, index % MAIN);
        let expected = match channel {
            0 => 0.0,
            _ => (frame / BLOCK + 1) as f64,
        };
        assert_eq!(*sample, expected, "sample {index} lost the counter");
    }
    assert_eq!(telemetry.constructions(), 1);
}

/// The direct-path probe builder the contrast test uses: wraps a
/// [`ReuseProbe`] into the prepared-instance shape the compiler takes.
fn live_probe(descriptor: PluginDescriptor, telemetry: Arc<Telemetry>) -> PluginProcessor<f64> {
    let channels = descriptor.channels() as usize;
    PluginProcessor::from_prepared(
        PreparedPluginInstance {
            instance: Box::new(ReuseProbe::new(descriptor, &telemetry)),
            parameters: Vec::new(),
            initial_values: Vec::new(),
            channels,
        },
        BLOCK as usize,
    )
}
