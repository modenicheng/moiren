//! Compile-path evidence that only exists since the design-27 layout flip:
//! the builtin dynamics nodes declare a sidechain input (port index 1), so a
//! wired sidechain edge reaches them in a plain logical graph. These tests
//! cover the logical graph → compile → render path — preparation, feed slot
//! widths, send routing, and the zero-allocation render contract; the DSP
//! itself is pinned by the processor-level tests under `src/processor/tests/`.
//!
//! The two out-of-contract feed widths of the dynamics IO validator: a
//! zero-width feed is unconstructible through the public API (sources reject
//! a zero strip at node creation and prepared slots are at least mono), so
//! that rejection stays with the unit tests
//! `moiren_engine::processor::tests::{compressor,gate,limiter}_sidechain::
//! validate_io_admits_the_sidechain_matrix_within_the_channel_budget` via
//! their unbound-port-1 stand-in. A feed wider than the builtins' channel
//! budget *is* constructible here — core only rejects a zero strip — and the
//! closing test pins its rejection at preparation.
use super::*;
use moiren_engine::{buffer::*, signal::ProcessSignals};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Captures the first sample of channel 0 on every block; `channels` must
/// match the width of the observed slot.
struct CaptureObserver {
    channels: usize,
    first: Arc<AtomicU64>,
}
impl RtObserver<f64> for CaptureObserver {
    fn validate_inputs(&self, io: &PreparedIo) -> Result<(), ProcessorError> {
        if io.input_count() == 1 && io.input_channels(0) == Some(self.channels) {
            Ok(())
        } else {
            Err(ProcessorError::InvalidIo)
        }
    }
    fn observe(&mut self, _: &ProcessContext, inputs: ReadPorts<'_, f64>, _: ProcessSignals<'_>) {
        self.first.store(
            inputs.get(0).unwrap().channel(0)[0].to_bits(),
            Ordering::Relaxed,
        );
    }
}

/// The builtin kinds that carry a declared sidechain port.
const DYNAMICS_KINDS: [NodeKind; 5] = [
    NodeKind::Expander,
    NodeKind::Ducker,
    NodeKind::Compressor,
    NodeKind::Gate,
    NodeKind::Limiter,
];

/// Every pipeline here is stereo, so one rendered block of `frames` frames
/// lands on the sink bridge as `frames * CHANNELS` interleaved samples.
const CHANNELS: usize = 2;

/// Kind dispatch for the dynamics binding entries; every arm keeps the
/// settings at their defaults (external only for Ducker, Auto otherwise).
fn bind_dynamics(bindings: &mut NodeBindings<f64>, kind: NodeKind, node: NodeId) {
    match kind {
        NodeKind::Compressor => bindings.bind_compressor(node, CompressorSettings::default()),
        NodeKind::Ducker => bindings.bind_ducker(node, Default::default()),
        NodeKind::Expander => bindings.bind_expander(node, Default::default()),
        NodeKind::Gate => bindings.bind_gate(node, GateSettings::default()),
        NodeKind::Limiter => bindings.bind_limiter(node, LimiterSettings::default()),
        _ => unreachable!("only the builtin dynamics kinds carry a sidechain port"),
    }
    .unwrap();
}

/// `main` (constant `main_value`) → a dynamics node of `kind` (2 channels) →
/// sink, plus — when `sidechain` is `Some((channels, value))` — a second
/// constant source feeding the node's sidechain input (port index 1) through
/// a default send. A wired feed also carries a `CaptureObserver` expecting
/// the feed's width; its first observed sample comes back as the third
/// element. `optimized` selects the fused schedule over the reference one.
fn compiled(
    kind: NodeKind,
    main_value: f64,
    sidechain: Option<(usize, f64)>,
    optimized: bool,
) -> (CompiledGraph<f64>, AudioReader<f64>, Option<Arc<AtomicU64>>) {
    let mut graph = LogicalGraph::new();
    let main = graph.create_node(NodeKind::Source, 2).unwrap();
    let dynamics = graph.create_node(kind, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    connect(&mut graph, main, dynamics, SendParams::default());
    connect(&mut graph, dynamics, sink, SendParams::default());
    let sidechain_port = graph.get_node(dynamics).unwrap().inputs()[1].id();
    let observed = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let mut observer = None;
    let mut bindings = NodeBindings::new();
    bindings
        .bind_source(
            main,
            ConstantSource {
                channels: 2,
                value: main_value,
            },
        )
        .unwrap();
    bind_dynamics(&mut bindings, kind, dynamics);
    if let Some((channels, value)) = sidechain {
        let feed = graph.create_node(NodeKind::Source, channels).unwrap();
        graph
            .connect(output(&graph, feed), sidechain_port, SendParams::default())
            .unwrap();
        bindings
            .bind_source(feed, ConstantSource { channels, value })
            .unwrap();
        bindings
            .observe_input(
                sidechain_port,
                CaptureObserver {
                    channels,
                    first: Arc::clone(&observed),
                },
            )
            .unwrap();
        observer = Some(observed);
    }
    let (writer, reader) = audio_bridge::<f64>(2, 8, 4096).unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    let compiled = if optimized {
        compile(&graph, bindings, config())
    } else {
        compile_reference(&graph, bindings, config())
    }
    .unwrap();
    (compiled, reader, observer)
}

/// An unwired sidechain port never disturbs the plain pipeline: every kind
/// compiles with the port declared, renders without heap work, and the
/// silent main is delivered as exact zeros (silence times any gain).
#[test]
fn unwired_sidechain_compiles_and_renders_exact_silence_allocation_free() {
    for kind in DYNAMICS_KINDS {
        let (mut compiled, mut reader, _observed) = compiled(kind, 0.0, None, true);
        for frames in [8, 1, 3] {
            let (report, counts) =
                crate::runtime::allocation::track_heap(|| compiled.engine.render(frames));
            report.unwrap();
            assert_eq!(counts, (0, 0, 0));
            let mut samples = vec![f64::NAN; frames * CHANNELS];
            reader.read_interleaved(&mut samples).unwrap();
            assert_eq!(samples, vec![0.0; frames * CHANNELS]);
        }
    }
}

/// A full-scale wired feed stays on the detection path only: the observer
/// proves the feed reaches the port, and the silent main output remains
/// exact zeros with zero heap work.
#[test]
fn wired_sidechain_never_bleeds_into_the_main_audio() {
    for kind in DYNAMICS_KINDS {
        let (mut compiled, mut reader, observed) = compiled(kind, 0.0, Some((2, 1.0)), true);
        let observed = observed.unwrap();
        for frames in [8, 1, 3] {
            let (report, counts) =
                crate::runtime::allocation::track_heap(|| compiled.engine.render(frames));
            report.unwrap();
            assert_eq!(counts, (0, 0, 0));
            assert_eq!(f64::from_bits(observed.load(Ordering::Relaxed)), 1.0);
            let mut samples = vec![f64::NAN; frames * CHANNELS];
            reader.read_interleaved(&mut samples).unwrap();
            assert_eq!(samples, vec![0.0; frames * CHANNELS]);
        }
    }
}

/// The feed slot takes the source stream's width, not the port's nominal:
/// the observer's preparation-time `validate_inputs` rejects any other
/// width, so compiling at feed widths 1, 2 and 6 is the proof, and the
/// observed first sample identifies the feed's constant.
#[test]
fn dynamics_sidechain_slot_takes_the_source_width() {
    for kind in DYNAMICS_KINDS {
        for channels in [1, 2, 6] {
            let (mut compiled, _reader, observed) =
                compiled(kind, 0.25, Some((channels, 0.5)), true);
            let observed = observed.unwrap();
            for frames in [8, 1, 3] {
                compiled.engine.render(frames).unwrap();
                assert_eq!(f64::from_bits(observed.load(Ordering::Relaxed)), 0.5);
            }
        }
    }
}

/// The Main port keeps its exact-width contract: a 1-channel source cannot
/// connect to a 2-channel dynamics main input, at connect time. The
/// sidechain port is `Any`: the same source connects to port 1.
#[test]
fn dynamics_main_port_width_contract_is_untouched() {
    for kind in DYNAMICS_KINDS {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 1).unwrap();
        let dynamics = graph.create_node(kind, 2).unwrap();
        let sidechain_port = graph.get_node(dynamics).unwrap().inputs()[1].id();
        assert!(matches!(
            graph.connect(
                output(&graph, source),
                input(&graph, dynamics),
                SendParams::default(),
            ),
            Err(GraphError::ChannelMismatch)
        ));
        assert!(
            graph
                .connect(
                    output(&graph, source),
                    sidechain_port,
                    SendParams::default()
                )
                .is_ok()
        );
    }
}

/// Sidechain lowering is identical on the reference and optimized schedules
/// for every kind: sink audio and the observed feed sample agree bit for
/// bit. Nonzero constants keep any path difference visible.
#[test]
fn dynamics_sidechain_lowering_matches_the_reference_path_bit_for_bit() {
    fn run(kind: NodeKind, optimized: bool) -> (Vec<u64>, u64) {
        let (mut compiled, mut reader, observed) = compiled(kind, 0.25, Some((1, 0.5)), optimized);
        let observed = observed.unwrap();
        let mut bits = Vec::new();
        for frames in [8, 1, 3] {
            compiled.engine.render(frames).unwrap();
            let mut samples = vec![f64::NAN; frames * CHANNELS];
            reader.read_interleaved(&mut samples).unwrap();
            bits.extend(samples.iter().map(|sample| sample.to_f64().to_bits()));
        }
        (bits, observed.load(Ordering::Relaxed))
    }
    for kind in DYNAMICS_KINDS {
        let (reference, reference_feed) = run(kind, false);
        let (optimized, optimized_feed) = run(kind, true);
        assert_eq!(optimized, reference);
        assert_eq!(optimized_feed, reference_feed);
    }
}

/// The one out-of-contract feed width the graph layer can build: core
/// rejects only a zero strip, so a source wider than the builtins' channel
/// budget is constructible, and preparation must reject the plan instead of
/// preparing an out-of-contract feed slot.
#[test]
fn over_wide_sidechain_feed_is_rejected_at_preparation() {
    for kind in DYNAMICS_KINDS {
        let mut graph = LogicalGraph::new();
        let main = graph.create_node(NodeKind::Source, 2).unwrap();
        let dynamics = graph.create_node(kind, 2).unwrap();
        let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
        connect(&mut graph, main, dynamics, SendParams::default());
        connect(&mut graph, dynamics, sink, SendParams::default());
        let feed = graph.create_node(NodeKind::Source, 257).unwrap();
        let sidechain_port = graph.get_node(dynamics).unwrap().inputs()[1].id();
        graph
            .connect(output(&graph, feed), sidechain_port, SendParams::default())
            .unwrap();
        let mut bindings = NodeBindings::new();
        bindings
            .bind_source(
                main,
                ConstantSource {
                    channels: 2,
                    value: 0.25,
                },
            )
            .unwrap();
        bindings
            .bind_source(
                feed,
                ConstantSource {
                    channels: 257,
                    value: 0.5,
                },
            )
            .unwrap();
        bind_dynamics(&mut bindings, kind, dynamics);
        let (writer, _reader) = audio_bridge::<f64>(2, 8, 4096).unwrap();
        bindings.bind_sink(sink, writer).unwrap();
        assert!(matches!(
            compile(&graph, bindings, config()),
            Err(CompileError::Runtime(RuntimeError::Processor(
                ProcessorError::InvalidIo
            )))
        ));
    }
}
