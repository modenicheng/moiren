//! Exercise real, third-party plugins from the command line.
//!
//! Scans the given directories (default: the crate's standard directories),
//! then for every discovered descriptor: prints its metadata and parameter
//! table, instantiates it at 48 kHz with 256-frame blocks, renders a short
//! 440 Hz sine through it, reports per-channel output statistics, and
//! round-trips a state save/load. Scan failures are reported per file.
//!
//! With `--buses` as the first argument the per-descriptor work is swapped
//! for read-only bus diagnostics: VST3 audio-bus tables from the production
//! discovery (`vst3::buses::discover_buses`, design 27 §4.2.3) around its
//! one `setBusArrangements` negotiation attempt (the S0-a experiment,
//! retained for log comparison), CLAP audio port tables from the production
//! discovery (`clap::ports::discover_ports`, design 27 §4.2.4) with the S0-b
//! main-flag positions derived on top, and VST2 pin properties read from
//! `effGetInputProperties` / `effGetOutputProperties` (S0-b) plus the
//! extra-input grouping the host's open path uses
//! (`vst2::pins::split_extra_inputs`, design 27 §4.2.5) — no render, no
//! state round-trip.
//!
//! Usage:
//!
//! ```text
//! cargo run -p moiren-plugins --example probe -- [directory...]
//! cargo run -p moiren-plugins --example probe -- --buses <directory...>
//! ```
//!
//! This crate has no crash isolation, so a misbehaving plugin can crash or
//! hang the probe; that is part of what the probe reveals.

use std::{collections::HashMap, io::Write as _, path::PathBuf, time::Instant};

use moiren_plugins::{
    PluginDescriptor, PluginFormat, PluginInstance, PluginProcessAudio,
    clap::ports,
    instantiate,
    scan::{default_directories, scan_directories},
    spec::{PluginAudioBus, PluginBusLayout},
    vst2::pins,
    vst3::{abi, buses},
};

const SAMPLE_RATE: f64 = 48_000.0;
const MAX_BLOCK_FRAMES: u32 = 256;
const BLOCKS: usize = 20;
const TEST_FREQUENCY_HZ: f32 = 440.0;
const TEST_AMPLITUDE: f32 = 0.25;
const MAX_LISTED_PARAMETERS: usize = 16;

fn main() {
    let mut arguments: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let buses_mode = arguments
        .first()
        .is_some_and(|argument| argument.as_os_str() == "--buses");
    if buses_mode {
        arguments.remove(0);
    }
    let directories = if arguments.is_empty() {
        default_directories()
    } else {
        arguments
    };
    println!("Scanning {} director(y/ies):", directories.len());
    for directory in &directories {
        println!("  {}", directory.display());
    }
    let outcome = scan_directories(&directories);
    for (path, reason) in &outcome.failures {
        println!("[scan failure] {}: {reason}", path.display());
    }
    println!(
        "\n{} usable descriptor(s), {} scan failure(s)",
        outcome.descriptors.len(),
        outcome.failures.len()
    );
    // CLAP factories serve one plugin per index; the scan yields the
    // non-null factory descriptors in order, so a running count per path
    // reproduces each scanned descriptor's scan-order index (the probe
    // resolves that index the same way).
    let mut clap_factory_indexes: HashMap<PathBuf, usize> = HashMap::new();
    for (index, descriptor) in outcome.descriptors.iter().enumerate() {
        println!();
        if buses_mode {
            probe_buses(index, descriptor, &mut clap_factory_indexes);
        } else {
            probe(index, descriptor);
        }
    }
}

fn probe(index: usize, descriptor: &PluginDescriptor) {
    println!(
        "=== [{index}] {} {} ===",
        descriptor.format.label(),
        descriptor.name
    );
    println!("  id: {}", descriptor.id);
    println!(
        "  vendor: {}, version: {}",
        descriptor.vendor, descriptor.version
    );
    println!(
        "  scanned buses: {} in / {} out; synth: {}; editor: {}",
        descriptor.input_channels,
        descriptor.output_channels,
        descriptor.is_synth,
        descriptor.has_editor
    );
    println!("  path: {}", descriptor.path.display());

    // Flush before the plugin runs: if it hangs or crashes, this line is the
    // only clue about which plugin was at fault.
    print!("  instantiating at {SAMPLE_RATE} Hz, {MAX_BLOCK_FRAMES}-frame blocks... ");
    std::io::stdout().flush().expect("stdout flush");
    let mut instance = match instantiate(descriptor, SAMPLE_RATE, MAX_BLOCK_FRAMES) {
        Ok(instance) => instance,
        Err(error) => {
            println!("FAILED: {error}");
            return;
        }
    };
    println!("ok");
    let live = instance.descriptor();
    println!(
        "  live buses: {} in / {} out; latency: {} frames",
        live.input_channels,
        live.output_channels,
        instance.latency_frames()
    );
    print_buses_beyond_main(&live.buses);

    let parameters = instance.parameters();
    println!("  parameters: {}", parameters.len());
    for parameter in parameters.iter().take(MAX_LISTED_PARAMETERS) {
        println!(
            "    #{} {} default {:.4} range [{:.4}, {:.4}]{}",
            parameter.id,
            parameter.name,
            parameter.default,
            parameter.min,
            parameter.max,
            if parameter.stepped { " stepped" } else { "" },
        );
    }
    if parameters.len() > MAX_LISTED_PARAMETERS {
        println!("    ... {} more", parameters.len() - MAX_LISTED_PARAMETERS);
    }

    render_sine(&mut *instance);
    round_trip_state(&mut *instance);
}

/// Prints the read-only bus diagnostic for one scanned descriptor
/// (design 27 S0): the format-specific tables from the probe modules.
/// Skips instantiation for render and the state round-trip.
fn probe_buses(
    index: usize,
    descriptor: &PluginDescriptor,
    clap_factory_indexes: &mut HashMap<PathBuf, usize>,
) {
    println!(
        "=== [{index}] {} {} ===",
        descriptor.format.label(),
        descriptor.name
    );
    println!("  id: {}", descriptor.id);
    println!(
        "  vendor: {}, version: {}",
        descriptor.vendor, descriptor.version
    );
    println!("  path: {}", descriptor.path.display());
    match descriptor.format {
        PluginFormat::Vst3 => probe_vst3_buses(descriptor),
        PluginFormat::Clap => probe_clap_ports(descriptor, clap_factory_indexes),
        PluginFormat::Vst2 => probe_vst2_pins(descriptor),
    }
}

/// Prints the read-only VST3 bus report (design 27 S0-a): the bus tables
/// from the production discovery around its one-shot `setBusArrangements`
/// fallback, printed in the S0 log format for comparison.
fn probe_vst3_buses(descriptor: &PluginDescriptor) {
    // Flush before the plugin runs: if it hangs or crashes, this line is
    // the only clue about which plugin was at fault.
    print!("  probing component buses... ");
    std::io::stdout().flush().expect("stdout flush");
    let report = match buses::probe_component_buses(&descriptor.path, &descriptor.id) {
        Ok(report) => report,
        Err(error) => {
            println!("FAILED: {error}");
            return;
        }
    };
    println!("ok");

    println!("  buses before negotiation:");
    for bus in &report.before {
        println!("    {}", bus_line(bus));
    }
    match report.negotiation_result {
        buses::NEGOTIATION_NOT_ATTEMPTED => println!("  negotiation: not attempted"),
        result => println!("  negotiation: tresult 0x{result:08X}"),
    }
    println!("  buses after negotiation:");
    for bus in &report.after {
        println!("    {}", bus_line(bus));
    }
}

/// Prints the read-only CLAP port report for one scanned descriptor
/// (design 27 S0-b): the production discovery's port tables (design 27
/// §4.2.4) plus the main-flag position (hypothesis A-3). No activation; a
/// plugin without the extension falls back to the spec-default stereo 2/2
/// note.
fn probe_clap_ports(
    descriptor: &PluginDescriptor,
    clap_factory_indexes: &mut HashMap<PathBuf, usize>,
) {
    // The scan serves the factory's non-null descriptors in order, so the
    // running per-path count is this descriptor's scan-order index (the
    // probe resolves that index the same way).
    let slot = clap_factory_indexes
        .entry(descriptor.path.clone())
        .or_default();
    let plugin_index = *slot;
    *slot += 1;

    // Flush before the plugin runs: if it hangs or crashes, this line is
    // the only clue about which plugin was at fault.
    print!("  probing plugin ports... ");
    std::io::stdout().flush().expect("stdout flush");
    let report = match ports::probe_plugin_ports(&descriptor.path, plugin_index) {
        Ok(report) => report,
        Err(error) => {
            println!("FAILED: {error}");
            return;
        }
    };
    println!("ok");

    println!(
        "  audio-ports extension: {}",
        if report.has_audio_ports_ext {
            "yes"
        } else {
            "no (spec default: stereo 2 in / 2 out)"
        }
    );
    println!(
        "  audio-ports-activation extension: {}",
        if report.has_activation_ext {
            "yes"
        } else {
            "no"
        }
    );
    for port in report.inputs.iter().chain(&report.outputs) {
        println!("    {}", port_line(port));
    }
    let format_index =
        |index: Option<u32>| index.map_or_else(|| "none".to_owned(), |value| value.to_string());
    println!(
        "  main flag index: in {}, out {}",
        format_index(report.main_flag_index_in),
        format_index(report.main_flag_index_out),
    );
}

/// One grep-able line per port.
fn port_line(port: &ports::PortReport) -> String {
    format!(
        "port {}[{}] id={} main={} name=\"{}\" ch={} type={} in_place_pair={} flags=0x{:x}",
        port.direction,
        port.index,
        port.id,
        port.is_main,
        port.name,
        port.channel_count,
        if port.port_type.is_empty() {
            "<unspecified>"
        } else {
            port.port_type.as_str()
        },
        port.in_place_pair,
        port.flags,
    )
}

/// Prints the descriptor's buses beyond the main pair, if any: the extra
/// inputs (and, where a format declares them, outputs) a live instance
/// accepted (design 27 §4.2).
fn print_buses_beyond_main(buses: &PluginBusLayout) {
    if buses.aux_inputs.is_empty() && buses.aux_outputs.is_empty() {
        return;
    }
    println!("  buses beyond the main pair:");
    for bus in buses.aux_inputs.iter().chain(&buses.aux_outputs) {
        println!("    {}", extra_bus_line(bus));
    }
}

/// One grep-able line per extra bus.
fn extra_bus_line(bus: &PluginAudioBus) -> String {
    format!(
        "bus [{}] name=\"{}\" ch={} role={:?} default_active={}",
        bus.index, bus.name, bus.channels, bus.role, bus.default_active
    )
}

/// Prints the read-only VST2 pin report for one scanned descriptor
/// (design 27 S0-b): header pin counts plus per-pin properties from
/// `effGetInputProperties` / `effGetOutputProperties` (hypothesis A-2),
/// then the extra-input grouping the host's open path fills the
/// descriptor's `buses` with (design 27 §4.2.5). No activation, no
/// rendering.
fn probe_vst2_pins(descriptor: &PluginDescriptor) {
    // Flush before the plugin runs: if it hangs or crashes, this line is
    // the only clue about which plugin was at fault.
    print!("  probing effect pins... ");
    std::io::stdout().flush().expect("stdout flush");
    let report = match pins::probe_effect_pins(&descriptor.path) {
        Ok(report) => report,
        Err(error) => {
            println!("FAILED: {error}");
            return;
        }
    };
    println!("ok");

    println!(
        "  pins: num_inputs={} num_outputs={} flags=0x{:x} initial_delay={}",
        report.num_inputs, report.num_outputs, report.flags, report.initial_delay
    );
    for pin in report.inputs.iter().chain(&report.outputs) {
        println!("    {}", pin_line(pin));
    }
    let num_outputs = report.num_outputs.max(0) as u32;
    let num_inputs = report.num_inputs.max(0) as u32;
    if num_inputs > num_outputs {
        println!("  extra input buses:");
        for bus in pins::split_extra_inputs(&report.inputs[num_outputs as usize..], num_outputs) {
            println!("    {}", extra_bus_line(&bus));
        }
    }
}

/// One grep-able line per pin.
fn pin_line(pin: &pins::PinReport) -> String {
    format!(
        "pin {}[{}] query={} label=\"{}\" short=\"{}\" active={} stereo={} arrangement=0x{:x}",
        pin.direction,
        pin.index,
        pin.query_result,
        pin.label,
        pin.short_label,
        pin.is_active,
        pin.is_stereo,
        pin.arrangement_type,
    )
}

/// One grep-able line per bus.
fn bus_line(bus: &buses::BusReport) -> String {
    format!(
        "bus {}[{}] type={} name=\"{}\" ch={} default_active={} arrangement=0x{:x} ({})",
        bus.direction,
        bus.index,
        bus.bus_type,
        bus.name,
        bus.channel_count,
        bus.default_active,
        bus.arrangement,
        arrangement_label(bus.arrangement),
    )
}

/// Names a speaker arrangement matching a combination the VST3 SDK defines
/// (`abi::K_SPEAKER_*`, transcribed from vstspeaker.h); unknown masks fall
/// back to the channel count (popcount).
fn arrangement_label(arrangement: u64) -> String {
    let name = match arrangement {
        abi::K_SPEAKER_EMPTY => "empty",
        abi::K_SPEAKER_MONO => "mono",
        abi::K_SPEAKER_STEREO => "stereo",
        abi::K_SPEAKER_STEREO_SURROUND => "stereo surround",
        abi::K_SPEAKER_STEREO_CENTER => "stereo center",
        abi::K_SPEAKER_STEREO_SIDE => "stereo side",
        abi::K_SPEAKER_STEREO_CLFE => "stereo C+Lfe",
        abi::K_SPEAKER_30_CINE => "3.0",
        abi::K_SPEAKER_31_CINE => "3.1",
        abi::K_SPEAKER_30_MUSIC => "3.0 music",
        abi::K_SPEAKER_31_MUSIC => "3.1 music",
        abi::K_SPEAKER_40_CINE => "4.0",
        abi::K_SPEAKER_41_CINE => "4.1",
        abi::K_SPEAKER_40_MUSIC => "quadro",
        abi::K_SPEAKER_41_MUSIC => "quadro+lfe",
        abi::K_SPEAKER_50 => "5.0",
        abi::K_SPEAKER_51 => "5.1",
        abi::K_SPEAKER_60_CINE => "6.0 cine",
        abi::K_SPEAKER_61_CINE => "6.1 cine",
        abi::K_SPEAKER_60_MUSIC => "6.0 music",
        abi::K_SPEAKER_61_MUSIC => "6.1 music",
        abi::K_SPEAKER_70_CINE => "7.0 cine",
        abi::K_SPEAKER_71_CINE => "7.1 cine",
        abi::K_SPEAKER_70_MUSIC => "7.0 music",
        abi::K_SPEAKER_71_MUSIC => "7.1 music",
        _ => return format!("unknown, {} ch", arrangement.count_ones()),
    };
    name.to_owned()
}

/// Renders sine blocks through the instance and reports output statistics.
fn render_sine(instance: &mut dyn PluginInstance) {
    let live = instance.descriptor();
    let input_channels = live.input_channels as usize;
    let output_channels = live.output_channels as usize;
    if output_channels == 0 {
        println!("  audio: skipped (no output channels)");
        return;
    }
    let frames = MAX_BLOCK_FRAMES as usize;
    let mut inputs = vec![vec![0.0f32; frames]; input_channels];
    let mut outputs = vec![vec![0.0f32; frames]; output_channels];
    let mut peaks = vec![0.0f32; output_channels];
    let mut sums = vec![0.0f64; output_channels];
    let mut non_finite = false;
    let mut first_block_time = None;
    for block in 0..BLOCKS {
        for samples in inputs.iter_mut() {
            for (frame, sample) in samples.iter_mut().enumerate() {
                let seconds = ((block * frames + frame) as f32) / SAMPLE_RATE as f32;
                *sample =
                    TEST_AMPLITUDE * (std::f32::consts::TAU * TEST_FREQUENCY_HZ * seconds).sin();
            }
        }
        for samples in &mut outputs {
            samples.fill(0.0);
        }
        let borrowed_inputs: Vec<&[f32]> = inputs.iter().map(|s| s.as_slice()).collect();
        let mut borrowed_outputs: Vec<&mut [f32]> =
            outputs.iter_mut().map(|s| s.as_mut_slice()).collect();
        let started = Instant::now();
        if let Err(error) = instance.process(
            PluginProcessAudio {
                main_inputs: &borrowed_inputs,
                main_outputs: &mut borrowed_outputs,
                aux_inputs: &[],
            },
            &[],
        ) {
            println!("  audio: process FAILED at block {block}: {error}");
            return;
        }
        if block == 0 {
            first_block_time = Some(started.elapsed());
        }
        for (channel, samples) in outputs.iter().enumerate() {
            for sample in samples {
                if !sample.is_finite() {
                    non_finite = true;
                    continue;
                }
                peaks[channel] = peaks[channel].max(sample.abs());
                sums[channel] += f64::from(*sample) * f64::from(*sample);
            }
        }
    }
    if let Some(elapsed) = first_block_time {
        println!("  audio: {BLOCKS} blocks rendered (first block {elapsed:?})");
    }
    let total_frames = (BLOCKS * frames) as f64;
    for (channel, sum) in sums.iter().enumerate() {
        println!(
            "  audio: out ch{} peak {:+.4} rms {:+.4}",
            channel,
            peaks[channel],
            (sum / total_frames).sqrt()
        );
    }
    if non_finite {
        println!("  audio: WARNING non-finite output samples");
    }
}

fn round_trip_state(instance: &mut dyn PluginInstance) {
    match instance.save_state() {
        Ok(Some(state)) => {
            println!("  state: {} bytes saved", state.len());
            match instance.load_state(&state) {
                Ok(()) => println!("  state: reload ok"),
                Err(error) => println!("  state: reload FAILED: {error}"),
            }
        }
        Ok(None) => println!("  state: plugin stores none"),
        Err(error) => println!("  state: save FAILED: {error}"),
    }
}
