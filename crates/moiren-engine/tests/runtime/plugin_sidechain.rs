//! The plugin aux path allocates nothing on the render thread: per-bus
//! staging planes, pointer tables, view elements, adaptation scratch, and
//! the shared zero plane are all preallocated at construction and rebuilt
//! by overwrite. Driven by an in-process fake instance (no dylib), so the
//! whole path — engine sends, aux staging, view build, plugin call, echo
//! back — runs inside the counted allocator and stays Miri-compatible.

use super::{
    allocation::track_heap,
    support::{EPOCH, REV},
};
use crate::common::connect_with as connect;
use moiren_core::graph::*;
use moiren_engine::{
    boundary::{ConstantSource, audio_bridge},
    compiler::{CompileConfig, NodeBindings, compile},
    processor::{PluginProcessor, PreparedPluginInstance},
    runtime::EngineConfig,
};
use moiren_plugins::{
    PluginInstance, PluginParamEvent, PluginProcessAudio, PluginProcessError,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat},
};

const MAIN: usize = 2;
/// Block bound of the scenario: the engine config, the processor staging
/// capacity, and the bridge capacity all match it.
const MAX_BLOCK: usize = 256;

/// Allocation-free fake instance: poisons the main bus, then echoes aux bus
/// 0 over it. Nothing here allocates, so the render-thread counter sees the
/// engine's own path only.
struct AuxEchoPlugin {
    descriptor: PluginDescriptor,
}

impl PluginInstance for AuxEchoPlugin {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn parameters(&self) -> &[moiren_plugins::spec::PluginParameterSpec] {
        &[]
    }
    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        _: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        for out in audio.main_outputs.iter_mut() {
            out.fill(9.0);
        }
        if let Some(bus) = audio.aux_inputs.first() {
            for (out, source) in audio.main_outputs.iter_mut().zip(bus.channels) {
                out.copy_from_slice(source);
            }
        }
        Ok(())
    }
}

/// One declared 2-channel aux bus (bus 0), exercised through the 1 -> 2
/// fan-out adaptation when wired.
fn descriptor() -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/test-aux-rt.clap".into(),
        id: "test.aux.rt".into(),
        name: "Test Aux RT".into(),
        vendor: "Moiren".into(),
        version: "1".into(),
        input_channels: MAIN as u32,
        output_channels: MAIN as u32,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout {
            aux_inputs: vec![PluginAudioBus {
                index: 1,
                name: "Aux 0".into(),
                channels: 2,
                role: PluginBusRole::Sidechain,
                default_active: true,
            }],
            aux_outputs: Vec::new(),
        },
    }
}

/// Compile a main source -> plugin -> sink graph; `sidechain_value` wires a
/// mono constant onto aux port 1 when set. The main bus carries 0.125 so an
/// echoed 0.5 can only come from the aux route.
fn scenario<S: moiren_engine::sample::ProcessingSample>(
    sidechain_value: Option<f64>,
) -> (
    moiren_engine::compiler::CompiledGraph<S>,
    moiren_engine::boundary::AudioReader<S>,
) {
    let mut graph = LogicalGraph::new();
    let main = graph.create_node(NodeKind::Source, MAIN).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, MAIN).unwrap();
    let sink = graph.create_node(NodeKind::Sink, MAIN).unwrap();
    graph.sync_plugin_ports(plugin, MAIN, &[2]).unwrap();
    connect(&mut graph, main, plugin, SendParams::default());
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            main,
            ConstantSource {
                channels: MAIN,
                value: 0.125,
            },
        )
        .unwrap();
    if let Some(value) = sidechain_value {
        let side = graph.create_node(NodeKind::Source, 1).unwrap();
        let port = graph.get_node(plugin).unwrap().inputs()[1].id();
        graph
            .connect(
                graph.get_node(side).unwrap().outputs()[0].id(),
                port,
                SendParams::default(),
            )
            .unwrap();
        bindings
            .bind_source(side, ConstantSource { channels: 1, value })
            .unwrap();
    }
    connect(&mut graph, plugin, sink, SendParams::default());
    let (writer, reader) = audio_bridge::<S>(MAIN, MAX_BLOCK, 65_536).unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    bindings
        .bind_plugin(
            plugin,
            PluginProcessor::<S>::from_prepared(
                PreparedPluginInstance {
                    instance: Box::new(AuxEchoPlugin {
                        descriptor: descriptor(),
                    }),
                    parameters: Vec::new(),
                    initial_values: Vec::new(),
                    channels: MAIN,
                },
                MAX_BLOCK,
            ),
        )
        .unwrap();
    let compiled = compile(
        &graph,
        bindings,
        CompileConfig {
            engine: EngineConfig {
                max_block_frames: MAX_BLOCK,
                ..crate::common::engine_config()
            },
            // 256-frame slots for both main buses and the sidechain send
            // exceed the shared 4 KiB default.
            audio_byte_budget: 65_536,
            timeline_epoch: EPOCH,
            ..crate::common::compile_config(REV)
        },
    )
    .unwrap();
    (compiled, reader)
}

/// Wired (1 -> 2 adaptation) and unwired (zero plane) scenarios each render
/// alternating block lengths; every block must show a `(0, 0, 0)` heap
/// readout around the render call. The echoed aux content proves the views
/// were actually rebuilt and routed on every block.
#[test]
fn plugin_aux_staging_allocates_nothing_per_block() {
    fn check<S: moiren_engine::sample::ProcessingSample>(sidechain_value: Option<f64>) {
        // Wired: the adapted aux stream echoes through; unwired: the
        // never-written zero plane replaces the 9.0 poison.
        let expected = sidechain_value.unwrap_or(0.0);
        let (mut compiled, mut reader) = scenario::<S>(sidechain_value);
        for frames in [1usize, 7, 64, MAX_BLOCK] {
            let (report, counts) = track_heap(|| compiled.engine.render(frames));
            report.unwrap();
            assert_eq!(counts, (0, 0, 0), "block of {frames} frames allocated");
            let mut samples = vec![S::ZERO; frames * MAIN];
            assert_eq!(
                reader
                    .read_interleaved(&mut samples)
                    .unwrap()
                    .transferred_frames,
                frames
            );
            for sample in &samples {
                assert_eq!(sample.to_f64(), expected, "block of {frames} frames");
            }
        }
    }
    check::<f64>(Some(0.5));
    check::<f64>(None);
}
