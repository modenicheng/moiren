//! S4b-2 end-to-end plugin reuse. The synchronous cases build bare `Engine`
//! pairs and drive `PreparedPlan::with_reuse` + `PlanSwap` directly: a mono
//! sidechain plug migrates the live plugin instance onto the new plan (the
//! cross-block counter never rewinds, the echo channel follows the new
//! wiring, every render stays heap-neutral), the unplug returns the echo to
//! bit-zero although the staging plane still holds the feed, and a
//! main-width change still refuses reuse at the swap gate. They run under
//! Miri, which must keep checking the plugin staging on the post-swap plan.
//! The host-driven cases live in the `host` submodule and are compiled out
//! under Miri (see its module docs). In-process fake instances only.

use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering},
};

use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};
use moiren_engine::{
    boundary::{ConstantSource, audio_bridge},
    compiler::{NodeBindings, UpdateCompileError, compile, compile_update},
    processor::{PluginProcessor, PreparedPluginInstance},
    runtime::{Engine, PlanSwapError, RetireOutcome},
};
use moiren_plugins::{
    PluginInstance, PluginParamEvent, PluginProcessAudio, PluginProcessError,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat},
};

use super::allocation::track_heap;
use crate::common::{compile_config, connect_with, output};

const MAIN: usize = 2;
/// The fake owner always renders this many frames, so output channel 1's
/// counter maps onto `frame / BLOCK`.
const BLOCK: u64 = 8;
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

/// Render one `BLOCK`-frame block on a bare engine, require success, and
/// fold the block's heap counts into `total`, which must stay flat.
fn render_block(engine: &mut Engine<f64>, total: &mut (u64, u64, u64)) {
    let (report, counts) = track_heap(|| engine.render(BLOCK as usize));
    report.unwrap();
    total.0 += counts.0 as u64;
    total.1 += counts.1 as u64;
    total.2 += counts.2 as u64;
    assert_eq!(*total, (0, 0, 0), "render allocated or deallocated");
}

/// The synchronous reuse chain over bare engines: wiring a mono feed onto
/// the declared sidechain port compiles through `with_reuse`, and at the
/// block boundary the SAME instance migrates onto the new plan — its counter
/// keeps growing in the main output while the echo channel starts serving
/// the staged sidechain, so the staging layer demonstrably runs on the new
/// plan's wiring rather than the first plan's cached views. Unplugging again
/// returns the echo to bit-zero although the staging plane still holds the
/// feed. Every render around both handovers stays heap-neutral.
#[test]
fn sidechain_plug_and_unplug_swaps_run_the_moved_instance_on_the_new_plan() {
    let telemetry = Arc::new(Telemetry::default());

    // Basis: the plugin declares one aux bus and only the main input is
    // connected; two blocks establish the counter and the zero echo.
    let mut graph = LogicalGraph::new();
    let b_source = graph.create_node(NodeKind::Source, MAIN).unwrap();
    let b_plugin = graph.create_node(NodeKind::Plugin, MAIN).unwrap();
    let b_sink = graph.create_node(NodeKind::Sink, MAIN).unwrap();
    graph.sync_plugin_ports(b_plugin, MAIN, &[2]).unwrap();
    connect_with(&mut graph, b_source, b_plugin, SendParams::default());
    connect_with(&mut graph, b_plugin, b_sink, SendParams::default());
    let (writer, mut reader) = audio_bridge::<f64>(MAIN, 2 * BLOCK as usize, 4096).unwrap();
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            b_source,
            ConstantSource {
                channels: MAIN,
                value: 0.125,
            },
        )
        .unwrap();
    bindings.bind_sink(b_sink, writer).unwrap();
    bindings
        .bind_plugin(
            b_plugin,
            live_probe(descriptor(MAIN as u32), Arc::clone(&telemetry)),
        )
        .unwrap();
    let mut active = compile(&graph, bindings, compile_config(1)).unwrap();
    let basis = active.engine.plan_snapshot();
    let mut plans = active.engine.enable_plan_switching(1).unwrap();
    let mut heap = (0u64, 0u64, 0u64);
    render_block(&mut active.engine, &mut heap);
    render_block(&mut active.engine, &mut heap);
    let mut samples = [0.0; 2 * BLOCK as usize * MAIN];
    reader.read_interleaved(&mut samples).unwrap();
    for (index, sample) in samples.iter().enumerate() {
        let (frame, channel) = ((index / MAIN) as u64, index % MAIN);
        let expected = match channel {
            0 => 0.0,
            _ => (frame / BLOCK + 1) as f64,
        };
        assert_eq!(*sample, expected, "basis frame {frame} channel {channel}");
    }

    // Candidate: same main IO, plus a mono feed wired into the sidechain
    // port. The update compiles through the reuse mapping and hands the
    // live instance over at the block boundary.
    let mut candidate = LogicalGraph::new();
    let c_source = candidate.create_node(NodeKind::Source, MAIN).unwrap();
    let c_feed = candidate.create_node(NodeKind::Source, 1).unwrap();
    let c_plugin = candidate.create_node(NodeKind::Plugin, MAIN).unwrap();
    let c_sink = candidate.create_node(NodeKind::Sink, MAIN).unwrap();
    candidate.sync_plugin_ports(c_plugin, MAIN, &[2]).unwrap();
    let sidechain_port = candidate.get_node(c_plugin).unwrap().inputs()[1].id();
    connect_with(&mut candidate, c_source, c_plugin, SendParams::default());
    connect_with(&mut candidate, c_plugin, c_sink, SendParams::default());
    candidate
        .connect(
            output(&candidate, c_feed),
            sidechain_port,
            SendParams::default(),
        )
        .unwrap();
    let (writer, mut reader) = audio_bridge::<f64>(MAIN, 3 * BLOCK as usize, 4096).unwrap();
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            c_source,
            ConstantSource {
                channels: MAIN,
                value: 0.125,
            },
        )
        .unwrap();
    bindings
        .bind_source(
            c_feed,
            ConstantSource {
                channels: 1,
                value: 0.5,
            },
        )
        .unwrap();
    bindings.bind_sink(c_sink, writer).unwrap();
    bindings
        .bind_plugin(
            c_plugin,
            live_probe(descriptor(MAIN as u32), Arc::clone(&telemetry)),
        )
        .unwrap();
    let reuse = [(c_plugin, active.bindings.node(b_plugin).unwrap())];
    let update = compile_update(
        &candidate,
        bindings,
        compile_config(2),
        &basis,
        &reuse,
        None,
    )
    .unwrap();
    plans.publish(update.plan).unwrap();
    render_block(&mut active.engine, &mut heap); // the handover block
    assert!(matches!(
        plans.poll_retired().unwrap().outcome(),
        RetireOutcome::Replaced { .. }
    ));
    render_block(&mut active.engine, &mut heap);
    render_block(&mut active.engine, &mut heap);
    let mut samples = [0.0; 3 * BLOCK as usize * MAIN];
    reader.read_interleaved(&mut samples).unwrap();
    for (index, sample) in samples.iter().enumerate() {
        let (frame, channel) = ((index / MAIN) as u64, index % MAIN);
        let expected = match channel {
            // The staged mono feed fans out to the declared bus width.
            0 => 0.5,
            _ => (frame / BLOCK + 3) as f64,
        };
        assert_eq!(*sample, expected, "plugged frame {frame} channel {channel}");
    }
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 1);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.5_f32.to_bits()
    );

    // Candidate: unplug the feed again. The staging plane still holds 0.5,
    // so a bit-zero echo can only come from the shared zero plane wired up
    // on the new plan.
    let basis = active.engine.plan_snapshot();
    let mut unplugged = LogicalGraph::new();
    let u_source = unplugged.create_node(NodeKind::Source, MAIN).unwrap();
    let u_plugin = unplugged.create_node(NodeKind::Plugin, MAIN).unwrap();
    let u_sink = unplugged.create_node(NodeKind::Sink, MAIN).unwrap();
    unplugged.sync_plugin_ports(u_plugin, MAIN, &[2]).unwrap();
    connect_with(&mut unplugged, u_source, u_plugin, SendParams::default());
    connect_with(&mut unplugged, u_plugin, u_sink, SendParams::default());
    let (writer, mut reader) = audio_bridge::<f64>(MAIN, 2 * BLOCK as usize, 4096).unwrap();
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            u_source,
            ConstantSource {
                channels: MAIN,
                value: 0.125,
            },
        )
        .unwrap();
    bindings.bind_sink(u_sink, writer).unwrap();
    bindings
        .bind_plugin(
            u_plugin,
            live_probe(descriptor(MAIN as u32), Arc::clone(&telemetry)),
        )
        .unwrap();
    let reuse = [(u_plugin, update.bindings.node(c_plugin).unwrap())];
    let update = compile_update(
        &unplugged,
        bindings,
        compile_config(3),
        &basis,
        &reuse,
        None,
    )
    .unwrap();
    plans.publish(update.plan).unwrap();
    render_block(&mut active.engine, &mut heap); // the handover block
    assert!(matches!(
        plans.poll_retired().unwrap().outcome(),
        RetireOutcome::Replaced { .. }
    ));
    render_block(&mut active.engine, &mut heap);
    let mut samples = [0.0; 2 * BLOCK as usize * MAIN];
    reader.read_interleaved(&mut samples).unwrap();
    for (index, sample) in samples.iter().enumerate() {
        let (frame, channel) = ((index / MAIN) as u64, index % MAIN);
        let expected = match channel {
            0 => 0.0,
            _ => (frame / BLOCK + 6) as f64,
        };
        assert_eq!(
            *sample, expected,
            "unplugged frame {frame} channel {channel}"
        );
    }
    assert_eq!(telemetry.connected.load(Ordering::SeqCst), 0);
    assert_eq!(
        telemetry.bus0_bits[0].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
    assert_eq!(
        telemetry.bus0_bits[1].load(Ordering::SeqCst),
        0.0_f32.to_bits()
    );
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

// The host-driven cases wait on supervisor and preparation threads with
// wall-clock receipts, the wait class Miri's tree borrows already timed out
// on in this repository, so they are compiled out there. The synchronous
// cases above keep the staging-after-swap coverage in CI's Miri matrix.
#[cfg(not(miri))]
#[path = "plugin_reuse_host.rs"]
mod host;
