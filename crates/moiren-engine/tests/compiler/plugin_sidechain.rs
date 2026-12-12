//! Plugin aux staging through the compiled graph: the engine adapts every
//! wired sidechain stream to its declared aux bus width (the shared
//! `sidechain_map` kernel, in the f32 domain) and hands the plugin an
//! explicit multi-bus view. An in-process fake instance records what it
//! sees and echoes one bus into its main output, so numeric assertions run
//! through the engine's sink without any dylib fixture.

use std::sync::{Arc, Mutex};

use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};
use moiren_engine::{
    boundary::{AudioReader, BoundaryReport, ConstantSource, RtAudioSource, audio_bridge},
    buffer::{AudioBlockMut, BufferArena, BufferSlotLayout, PortAccess, PreparedIo},
    compiler::{CompiledGraph, NodeBindings, compile, compile_reference},
    processor::{
        PluginProcessor, PreparedPluginInstance, ProcessContext, ProcessorError, RtProcessor,
    },
    sample::ProcessingSample,
};
use moiren_plugins::{
    PluginInstance, PluginParamEvent, PluginProcessAudio, PluginProcessError,
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat},
};

use super::common::{connect_with as connect, output};
use super::config;

/// What the fake plugin saw for one aux bus in one call.
#[derive(Debug, Clone, PartialEq)]
struct AuxObservation {
    connected: bool,
    channels: usize,
    /// [channel][frame] — every channel's whole block, as the plugin saw it.
    samples: Vec<Vec<f32>>,
}

type Observations = Arc<Mutex<Vec<Vec<AuxObservation>>>>;

/// Fake instance: records every aux bus view and echoes one bus into the
/// main output. Uncovered output channels stay poisoned at 9.0, so
/// assertions see short echoes and leaks instead of stale zeros.
struct AuxEchoPlugin {
    descriptor: PluginDescriptor,
    echo_bus: usize,
    observations: Observations,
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
        let mut observed = Vec::new();
        for bus in audio.aux_inputs {
            observed.push(AuxObservation {
                connected: bus.connected,
                channels: bus.channels.len(),
                samples: bus
                    .channels
                    .iter()
                    .map(|channel| channel.to_vec())
                    .collect(),
            });
        }
        self.observations.lock().unwrap().push(observed);
        for out in audio.main_outputs.iter_mut() {
            out.fill(9.0);
        }
        if let Some(bus) = audio.aux_inputs.get(self.echo_bus) {
            for (out, source) in audio.main_outputs.iter_mut().zip(bus.channels) {
                out.copy_from_slice(source);
            }
        }
        Ok(())
    }
}

/// Boundary source with one constant per channel (the shared
/// `ConstantSource` fills every channel alike, which cannot distinguish
/// channel-mapping bugs).
struct ChannelConstants {
    values: Vec<f64>,
}

impl<S: ProcessingSample> RtAudioSource<S> for ChannelConstants {
    fn channel_count(&self) -> usize {
        self.values.len()
    }
    fn read(&mut self, ctx: &ProcessContext, mut output: AudioBlockMut<'_, S>) -> BoundaryReport {
        for (channel, value) in output.channels_mut().zip(&self.values) {
            channel.fill(S::from_f64(*value));
        }
        BoundaryReport {
            transferred_frames: ctx.frames,
            ..BoundaryReport::default()
        }
    }
}

fn aux_descriptor(main_channels: u32, bus_widths: &[u32]) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Clap,
        path: "/test-aux.clap".into(),
        id: "test.aux".into(),
        name: "Test Aux".into(),
        vendor: "Moiren".into(),
        version: "1".into(),
        input_channels: main_channels,
        output_channels: main_channels,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout {
            aux_inputs: bus_widths
                .iter()
                .enumerate()
                .map(|(index, &channels)| PluginAudioBus {
                    index: index as u32 + 1,
                    name: format!("Aux {index}"),
                    channels,
                    role: PluginBusRole::Sidechain,
                    default_active: true,
                })
                .collect(),
            aux_outputs: Vec::new(),
        },
    }
}

fn aux_processor<S: ProcessingSample>(
    main_channels: u32,
    bus_widths: &[u32],
    echo_bus: usize,
    observations: &Observations,
) -> PluginProcessor<S> {
    PluginProcessor::from_prepared(
        PreparedPluginInstance {
            instance: Box::new(AuxEchoPlugin {
                descriptor: aux_descriptor(main_channels, bus_widths),
                echo_bus,
                observations: Arc::clone(observations),
            }),
            parameters: Vec::new(),
            initial_values: Vec::new(),
            channels: main_channels as usize,
        },
        // Matches `config()`'s engine max_block_frames.
        8,
    )
}

/// Compile a main source -> plugin -> sink graph whose plugin declares
/// `bus_widths` aux buses; `sidechain` wires one extra source (one constant
/// per channel) onto the plugin's logical input port `port` (1-based aux
/// coordinate). The main bus carries 0.125 so aux-routed values are never
/// confusable with pass-through.
fn aux_graph<S: ProcessingSample>(
    main_channels: usize,
    bus_widths: &[usize],
    sidechain: Option<(&[f64], usize)>,
    processor: PluginProcessor<S>,
    reference: bool,
) -> (CompiledGraph<S>, AudioReader<S>) {
    let mut graph = LogicalGraph::new();
    let main = graph.create_node(NodeKind::Source, main_channels).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, main_channels).unwrap();
    let sink = graph.create_node(NodeKind::Sink, main_channels).unwrap();
    graph
        .sync_plugin_ports(plugin, main_channels, bus_widths)
        .unwrap();
    connect(&mut graph, main, plugin, SendParams::default());
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            main,
            ConstantSource {
                channels: main_channels,
                value: 0.125,
            },
        )
        .unwrap();
    if let Some((values, port)) = sidechain {
        let side = graph.create_node(NodeKind::Source, values.len()).unwrap();
        let port_id = graph.get_node(plugin).unwrap().inputs()[port].id();
        graph
            .connect(output(&graph, side), port_id, SendParams::default())
            .unwrap();
        bindings
            .bind_source(
                side,
                ChannelConstants {
                    values: values.to_vec(),
                },
            )
            .unwrap();
    }
    connect(&mut graph, plugin, sink, SendParams::default());
    let (writer, reader) = audio_bridge::<S>(main_channels, 16, 4096).unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    bindings.bind_plugin(plugin, processor).unwrap();
    let compiled = if reference {
        compile_reference(&graph, bindings, config()).unwrap()
    } else {
        compile(&graph, bindings, config()).unwrap()
    };
    (compiled, reader)
}

/// One 8-frame block, read back interleaved through the sink bridge.
fn render_and_read<S: ProcessingSample>(
    compiled: &mut CompiledGraph<S>,
    reader: &mut AudioReader<S>,
    main_channels: usize,
) -> Vec<S> {
    compiled.engine.render(8).unwrap();
    let mut samples = vec![S::ZERO; 8 * main_channels];
    assert_eq!(
        reader
            .read_interleaved(&mut samples)
            .unwrap()
            .transferred_frames,
        8
    );
    samples
}

/// Exact interleaved comparison against per-channel constants over the
/// 8-frame block.
fn assert_channels<S: ProcessingSample>(samples: &[S], expected_per_channel: &[f64]) {
    let mut expected = Vec::new();
    for _ in 0..8 {
        expected.extend_from_slice(expected_per_channel);
    }
    assert_eq!(samples.len(), expected.len());
    for (index, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
        assert_eq!(
            actual.to_f64(),
            *expected,
            "interleaved sample {index} (channel {}) diverged",
            index % expected_per_channel.len()
        );
    }
}

/// The declared view shape reaches the plugin untouched: one entry per
/// declared bus, each carrying exactly the declared width, every entry
/// unconnected and all-zero when nothing is wired.
#[test]
fn aux_view_matches_the_declared_bus_shape() {
    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let processor = aux_processor::<f64>(2, &[2, 1], 0, &observations);
    let (mut compiled, mut reader) = aux_graph::<f64>(2, &[2, 1], None, processor, false);
    let samples = render_and_read(&mut compiled, &mut reader, 2);
    // Echoed unconnected buses are the never-written zero plane, not the
    // 9.0 poison: the all-zero slice contract, observed through the sink.
    assert_channels(&samples, &[0.0, 0.0]);
    let log = observations.lock().unwrap();
    assert_eq!(log.len(), 1);
    let view = &log[0];
    assert_eq!(view.len(), 2);
    assert_eq!(view[0].channels, 2);
    assert_eq!(view[1].channels, 1);
    for bus in view {
        assert!(!bus.connected);
        assert!(
            bus.samples.iter().flatten().all(|sample| *sample == 0.0),
            "unconnected bus slices must be all zero"
        );
    }
}

/// One end-to-end mapping case: `source` (one constant per channel) feeds
/// aux port 1, whose bus declares `bus` channels; `aux_expected` is the
/// constant each declared channel must carry; `sink_channels` is the main
/// output per channel (the echoed bus; channels past the echo stay at the
/// 9.0 poison).
fn assert_mapping<S: ProcessingSample>(
    source: &[f64],
    bus: u32,
    aux_expected: &[f32],
    sink_channels: &[f64],
) {
    assert_eq!(aux_expected.len(), bus as usize);
    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let processor = aux_processor::<S>(2, &[bus], 0, &observations);
    let (mut compiled, mut reader) =
        aux_graph::<S>(2, &[bus as usize], Some((source, 1)), processor, false);
    let samples = render_and_read(&mut compiled, &mut reader, 2);
    assert_channels(&samples, sink_channels);
    let log = observations.lock().unwrap();
    assert_eq!(log.len(), 1);
    let view = &log[0];
    assert_eq!(view.len(), 1);
    assert!(view[0].connected);
    assert_eq!(view[0].channels, bus as usize);
    for (channel, expected) in view[0].samples.iter().zip(aux_expected) {
        assert!(
            channel.iter().all(|sample| *sample == *expected),
            "bus channel carries {channel:?}, expected constant {expected}"
        );
    }
}

/// 1 -> 2 fan-out, f64 graph: the mono feed replaces every declared channel.
/// Red if the engine staged the main bus instead of the aux source, skipped
/// the adaptation, or filled only the first channel.
#[test]
fn mono_feed_fans_out_to_every_declared_channel_f64() {
    assert_mapping::<f64>(&[0.5], 2, &[0.5, 0.5], &[0.5, 0.5]);
}

/// 2 -> 1 equal-weight mean, f32 graph: the bus channel is the mean of the
/// two distinct source channels, not either of them. Red if a fallback
/// picked channel 0 (0.25) or channel 1 (0.5) instead of averaging.
#[test]
fn stereo_feed_downmixes_to_the_equal_weight_mean_f32() {
    assert_mapping::<f32>(&[0.25, 0.5], 1, &[0.375], &[0.375, 9.0]);
}

/// 2 -> 2 equal widths pass through bit-identically (the kernel copies).
/// Red if any arithmetic touched the samples or channels were crossed.
#[test]
fn equal_width_aux_is_bit_identical_f32() {
    assert_mapping::<f32>(&[0.25, -0.75], 2, &[0.25, -0.75], &[0.25, -0.75]);
}

/// 3 -> 2 keeps the leading channels in order and drops the surplus.
/// Red if the engine folded energy (a 0.5 mean everywhere) or reordered.
#[test]
fn wider_feed_keeps_leading_channels_in_order_f64() {
    assert_mapping::<f64>(&[0.25, 0.5, 0.75], 2, &[0.25, 0.5], &[0.25, 0.5]);
}

/// 2 -> 3 copies in order and zero-pads the shortfall. Red if the pad
/// reused channel data (e.g. duplicating channel 1) or left the staging
/// plane's construction content visible as anything but zero.
#[test]
fn narrower_feed_zero_pads_the_shortfall_f32() {
    assert_mapping::<f32>(&[0.25, -0.5], 3, &[0.25, -0.5, 0.0], &[0.25, -0.5]);
}

/// With two declared buses and only the second wired (logical input port 2),
/// bus 0 stays unconnected and silent while bus 1 carries the stream — the
/// mapping is by port number, not by wiring order.
#[test]
fn aux_buses_map_to_ports_by_number_not_wiring_order() {
    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let processor = aux_processor::<f64>(2, &[2, 2], 1, &observations);
    let (mut compiled, mut reader) =
        aux_graph::<f64>(2, &[2, 2], Some((&[0.25, -0.75], 2)), processor, false);
    let samples = render_and_read(&mut compiled, &mut reader, 2);
    // The echo bus is the second: its signal reaches the sink.
    assert_channels(&samples, &[0.25, -0.75]);
    let log = observations.lock().unwrap();
    assert_eq!(log.len(), 1);
    let view = &log[0];
    assert_eq!(view.len(), 2);
    assert!(!view[0].connected);
    assert!(
        view[0]
            .samples
            .iter()
            .flatten()
            .all(|sample| *sample == 0.0)
    );
    assert!(view[1].connected);
    assert!(view[1].samples[0].iter().all(|sample| *sample == 0.25));
    assert!(view[1].samples[1].iter().all(|sample| *sample == -0.75));
}

/// A plugin whose descriptor declares no aux buses sees an empty
/// `aux_inputs`: zero behavior change for aux-free plugins, observed
/// end-to-end (the echo finds no bus, so the poisoned main output passes
/// through untouched).
#[test]
fn plugin_without_aux_buses_sees_an_empty_aux_view() {
    let observations: Observations = Arc::new(Mutex::new(Vec::new()));
    let processor = aux_processor::<f64>(2, &[], 0, &observations);
    let (mut compiled, mut reader) = aux_graph::<f64>(2, &[], None, processor, false);
    let samples = render_and_read(&mut compiled, &mut reader, 2);
    assert_channels(&samples, &[9.0, 9.0]);
    let log = observations.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert!(log[0].is_empty());
}

/// Hand-built `PreparedIo` for the `validate_io` matrix: slot i gets
/// `(channels, capacity_frames)`; `access` names slots by index.
fn with_prepared_io(
    slots: &[(usize, usize)],
    access: impl FnOnce(&BufferArena<f64>) -> Vec<PortAccess>,
) -> PreparedIo {
    let layouts: Vec<BufferSlotLayout> = slots
        .iter()
        .map(|(channels, frames)| BufferSlotLayout {
            channels: *channels,
            capacity_frames: *frames,
        })
        .collect();
    let arena = BufferArena::<f64>::new(&layouts, 65_536).unwrap();
    let access = access(&arena);
    arena.prepare_io(&access).unwrap()
}

/// `validate_io` matrix over hand-built port sets: the main pair keeps its
/// exact-width contract, any port past the declared aux count is rejected,
/// aux port widths are bounded by `MAX_CHANNELS`, width-1 aux ports are
/// accepted, and with no declared buses an extra port is rejected — the
/// pre-aux verdict, unchanged.
#[test]
fn validate_io_matrix_bounds_aux_ports() {
    fn processor(bus_widths: &[u32]) -> PluginProcessor<f64> {
        PluginProcessor::from_prepared(
            PreparedPluginInstance {
                instance: Box::new(AuxEchoPlugin {
                    descriptor: aux_descriptor(2, bus_widths),
                    echo_bus: 0,
                    observations: Arc::new(Mutex::new(Vec::new())),
                }),
                parameters: Vec::new(),
                initial_values: Vec::new(),
                channels: 2,
            },
            8,
        )
    }
    // Main pair width mismatch: rejected exactly as before.
    let io = with_prepared_io(&[(3, 8), (3, 8)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(
        processor(&[]).validate_io(&io),
        Err(ProcessorError::InvalidIo)
    );
    // An extra input port with no declared aux buses: the pre-aux verdict.
    let io = with_prepared_io(&[(2, 8), (2, 8), (2, 8)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Read {
                port: 1,
                slot: arena.slot(2).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(
        processor(&[]).validate_io(&io),
        Err(ProcessorError::InvalidIo)
    );
    // A port past the declared aux count has no bus to land on.
    let io = with_prepared_io(&[(2, 8), (2, 8), (2, 8)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Read {
                port: 2,
                slot: arena.slot(2).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(
        processor(&[1]).validate_io(&io),
        Err(ProcessorError::InvalidIo)
    );
    // Aux port width beyond the engine channel budget.
    let io = with_prepared_io(&[(2, 1), (2, 1), (257, 1)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Read {
                port: 1,
                slot: arena.slot(2).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(
        processor(&[1]).validate_io(&io),
        Err(ProcessorError::InvalidIo)
    );
    // Width-1 aux ports are accepted, for one and for two declared buses.
    let io = with_prepared_io(&[(2, 8), (2, 8), (1, 8)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Read {
                port: 1,
                slot: arena.slot(2).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(processor(&[1]).validate_io(&io), Ok(()));
    let io = with_prepared_io(&[(2, 8), (2, 8), (1, 8), (1, 8)], |arena| {
        vec![
            PortAccess::Read {
                port: 0,
                slot: arena.slot(0).unwrap(),
            },
            PortAccess::Read {
                port: 1,
                slot: arena.slot(2).unwrap(),
            },
            PortAccess::Read {
                port: 2,
                slot: arena.slot(3).unwrap(),
            },
            PortAccess::Write {
                port: 0,
                slot: arena.slot(1).unwrap(),
            },
        ]
    });
    assert_eq!(processor(&[1, 1]).validate_io(&io), Ok(()));
}

/// The optimized and reference schedules lower the aux route identically:
/// sink audio and the recorded bus views agree bit for bit across several
/// block lengths.
#[test]
fn aux_lowering_matches_the_reference_path_bit_for_bit() {
    fn run<S: ProcessingSample>(reference: bool) -> (Vec<u64>, Vec<Vec<AuxObservation>>) {
        let observations: Observations = Arc::new(Mutex::new(Vec::new()));
        let processor = aux_processor::<S>(2, &[2], 0, &observations);
        let (mut compiled, mut reader) =
            aux_graph::<S>(2, &[2], Some((&[0.25, -0.75], 1)), processor, reference);
        let mut bits = Vec::new();
        for frames in [8usize, 1, 3] {
            compiled.engine.render(frames).unwrap();
            let mut samples = vec![S::ZERO; frames * 2];
            assert_eq!(
                reader
                    .read_interleaved(&mut samples)
                    .unwrap()
                    .transferred_frames,
                frames
            );
            bits.extend(samples.iter().map(|sample| sample.to_f64().to_bits()));
        }
        (bits, observations.lock().unwrap().clone())
    }
    let (optimized, optimized_view) = run::<f64>(false);
    let (reference, reference_view) = run::<f64>(true);
    assert_eq!(optimized, reference);
    assert_eq!(optimized_view, reference_view);
    // The echo carried the wired bus, so the samples are not vacuously zero.
    assert!(optimized.iter().any(|&bits| bits == 0.25_f64.to_bits()));
}
