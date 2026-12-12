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

/// An unconnected sidechain port owns no prepared slot: the sidechained
/// graph and its plain twin (same plugin node without sidechain ports)
/// must prepare identical storage.
#[test]
fn unconnected_sidechain_port_takes_no_slot() {
    fn stats(sidechain: bool) -> CompileStats {
        let mut graph = LogicalGraph::new();
        let source = graph.create_node(NodeKind::Source, 1).unwrap();
        let plugin = graph.create_node(NodeKind::Plugin, 1).unwrap();
        let sink = graph.create_node(NodeKind::Sink, 1).unwrap();
        if sidechain {
            graph.sync_plugin_ports(plugin, 1, &[2]).unwrap();
        }
        connect(&mut graph, source, plugin, SendParams::default());
        connect(&mut graph, plugin, sink, SendParams::default());
        let mut bindings = NodeBindings::new();
        constant(&mut bindings, source, 1);
        bindings.bind_silent_plugin(plugin, None).unwrap();
        let (writer, _reader) = audio_bridge::<f64>(1, 8, 4096).unwrap();
        bindings.bind_sink(sink, writer).unwrap();
        compile(&graph, bindings, config()).unwrap().stats
    }
    let plain = stats(false);
    let sidechained = stats(true);
    assert_eq!(sidechained.slot_count, plain.slot_count);
    assert_eq!(sidechained.audio_bytes, plain.audio_bytes);
}

/// The unconnected sidechain never reaches the processor: the observer reads
/// a dedicated silence slot whose width is the nominal, and nothing writes
/// it on any block.
#[test]
fn unconnected_sidechain_is_invisible_to_the_processor() {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 1).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 1).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 1).unwrap();
    graph.sync_plugin_ports(plugin, 1, &[2]).unwrap();
    connect(&mut graph, source, plugin, SendParams::default());
    connect(&mut graph, plugin, sink, SendParams::default());
    let port = graph.get_node(plugin).unwrap().inputs()[1].id();
    let observed = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let mut bindings = NodeBindings::new();
    constant(&mut bindings, source, 1);
    bindings.bind_silent_plugin(plugin, None).unwrap();
    bindings
        .observe_input(
            port,
            CaptureObserver {
                channels: 2,
                first: Arc::clone(&observed),
            },
        )
        .unwrap();
    let (writer, mut reader) = audio_bridge::<f64>(1, 8, 4096).unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    let mut compiled = compile(&graph, bindings, config()).unwrap();
    for frames in [8, 1, 3] {
        compiled.engine.render(frames).unwrap();
        assert_eq!(f64::from_bits(observed.load(Ordering::Relaxed)), 0.0);
        let mut samples = vec![f64::NAN; frames];
        reader.read_interleaved(&mut samples).unwrap();
    }
}

/// Constant main + sidechain sources into a plugin whose sidechain port
/// (nominal 2) is wired at `gain`; the sidechain observer captures the sent
/// stream and the sink proves the silent kernel still clears its output.
fn compiled_wired_sidechain(
    optimized: bool,
    sidechain_channels: usize,
    value: f64,
    gain: f64,
) -> (CompiledGraph<f64>, AudioReader<f64>, Arc<AtomicU64>) {
    let mut graph = LogicalGraph::new();
    let main = graph.create_node(NodeKind::Source, 1).unwrap();
    let sidechain = graph
        .create_node(NodeKind::Source, sidechain_channels)
        .unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 1).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 1).unwrap();
    graph.sync_plugin_ports(plugin, 1, &[2]).unwrap();
    connect(&mut graph, main, plugin, SendParams::default());
    let port = graph.get_node(plugin).unwrap().inputs()[1].id();
    graph
        .connect(
            output(&graph, sidechain),
            port,
            SendParams {
                gain,
                ..SendParams::default()
            },
        )
        .unwrap();
    connect(&mut graph, plugin, sink, SendParams::default());
    let observed = Arc::new(AtomicU64::new(f64::NAN.to_bits()));
    let mut bindings = NodeBindings::new();
    constant(&mut bindings, main, 1);
    bindings
        .bind_source(
            sidechain,
            ConstantSource {
                channels: sidechain_channels,
                value,
            },
        )
        .unwrap();
    bindings.bind_silent_plugin(plugin, None).unwrap();
    bindings
        .observe_input(
            port,
            CaptureObserver {
                channels: sidechain_channels,
                first: Arc::clone(&observed),
            },
        )
        .unwrap();
    let (writer, reader) = audio_bridge::<f64>(1, 8, 4096).unwrap();
    bindings.bind_sink(sink, writer).unwrap();
    let compiled = if optimized {
        compile(&graph, bindings, config())
    } else {
        compile_reference(&graph, bindings, config())
    }
    .unwrap();
    (compiled, reader, observed)
}

/// A mono sidechain send lands on the port at the source width and gain:
/// the observer reads `value * gain` on every block.
#[test]
fn wired_sidechain_reaches_its_observer_through_the_send() {
    let (mut compiled, mut reader, observed) = compiled_wired_sidechain(true, 1, 0.25, 0.5);
    for frames in [8, 1, 3] {
        let (report, counts) =
            crate::runtime::allocation::track_heap(|| compiled.engine.render(frames));
        report.unwrap();
        assert_eq!(counts, (0, 0, 0));
        assert_eq!(f64::from_bits(observed.load(Ordering::Relaxed)), 0.125);
        let mut samples = vec![f64::NAN; frames];
        reader.read_interleaved(&mut samples).unwrap();
        assert_eq!(samples, vec![0.0; frames]);
    }
}

/// The send and its slot take the source stream's width: a stereo source
/// feeds the same nominal-2 port as the mono one above, at stereo width.
#[test]
fn wired_sidechain_slot_takes_the_source_width() {
    let (mut compiled, _reader, observed) = compiled_wired_sidechain(true, 2, 0.25, 0.5);
    for frames in [8, 1, 3] {
        compiled.engine.render(frames).unwrap();
        assert_eq!(f64::from_bits(observed.load(Ordering::Relaxed)), 0.125);
    }
}

/// The Main port keeps its exact-width contract: a 1-channel source cannot
/// connect to a 2-channel plugin main input, at connect time.
#[test]
fn main_port_width_contract_is_untouched() {
    let mut graph = LogicalGraph::new();
    let source = graph.create_node(NodeKind::Source, 1).unwrap();
    let plugin = graph.create_node(NodeKind::Plugin, 2).unwrap();
    assert!(matches!(
        graph.connect(
            output(&graph, source),
            input(&graph, plugin),
            SendParams::default(),
        ),
        Err(GraphError::ChannelMismatch)
    ));
}

/// Sidechain lowering is identical on the reference and optimized schedules:
/// sink audio and the observed sidechain samples agree bit for bit.
#[test]
fn sidechain_lowering_matches_the_reference_path_bit_for_bit() {
    fn run(optimized: bool) -> (Vec<u64>, u64) {
        let (mut compiled, mut reader, observed) =
            compiled_wired_sidechain(optimized, 1, 0.25, 0.5);
        let mut bits = Vec::new();
        for frames in [8, 1, 3] {
            compiled.engine.render(frames).unwrap();
            let mut samples = vec![f64::NAN; frames];
            reader.read_interleaved(&mut samples).unwrap();
            bits.extend(samples.iter().map(|sample| sample.to_f64().to_bits()));
        }
        (bits, observed.load(Ordering::Relaxed))
    }
    let (reference, reference_sidechain) = run(false);
    let (optimized, optimized_sidechain) = run(true);
    assert_eq!(optimized, reference);
    assert_eq!(optimized_sidechain, reference_sidechain);
    // The silent kernel clears its main output even with the extra input.
    assert!(reference.iter().all(|&bits| bits == 0f64.to_bits()));
}
