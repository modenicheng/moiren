//! End-to-end FFI tests against the self-built gain fixture: one cdylib
//! exporting `clap_entry`, `VSTPluginMain` and `GetPluginFactory`. The
//! fixture is an independent ABI transcription, so a passing suite means
//! both sides agree byte-for-byte on every struct layout and vtable order.
//! A second fixture (`ducker_plugin.rs`) adds the sidechain-declaring
//! ducker class in its own directory for the design 27 smoke tests.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    ffi::c_void,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use libloading::Library;
use moiren_plugins::{
    EditorHostCallbacks, EditorSize, PluginAuxInput, PluginInstance, PluginProcessAudio,
    RawWindowHandle, instantiate, instantiate_split,
    sandbox::{
        DEFAULT_BATCH_SIZE, ModuleProbeOutcome, PluginClassOutcome, SandboxConfig,
        ScannerInvocation,
    },
    scan,
    spec::{
        PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginError,
        PluginFormat, PluginParamEvent,
    },
};
use moiren_plugins::{
    clap::{ClapTestInstance, constant_mask, input_port_entry, ports},
    vst2::pins,
    vst3::{buses, input_bus_entry, silence_mask},
};

const SAMPLE_RATE: f64 = 48_000.0;
const BLOCK: u32 = 256;

// ---------------------------------------------------------------------------
// Host-side allocation counting. Mirrored from
// `crates/moiren-engine/tests/runtime/allocation.rs` — the two copies must be
// kept in sync: moiren-plugins is a leaf crate (it cannot depend on the
// engine) and the engine must not re-export its test facilities.
// ---------------------------------------------------------------------------

/// Counts only this test thread while a tracked region is active, so
/// unrelated parallel-test allocations cannot contaminate a reading; the
/// rustc fixture builds and scanner children this binary spawns run outside
/// every tracked region. TLS uses constant initialization, so the hooks
/// never allocate and cannot re-enter the allocator.
struct CountingAllocator;
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static COUNTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static REALLOCS: Cell<usize> = const { Cell::new(0) };
}
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = TRACK.try_with(|track| {
            if track.get() {
                let _ = COUNTS.try_with(|n| {
                    let (a, d) = n.get();
                    n.set((a + 1, d));
                });
            }
        });
        // SAFETY: forwarding the caller's allocation contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = TRACK.try_with(|track| {
            if track.get() {
                let _ = COUNTS.try_with(|n| {
                    let (a, d) = n.get();
                    n.set((a, d + 1));
                });
            }
        });
        // SAFETY: ptr/layout originated from this allocator's System call.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = TRACK.try_with(|track| {
            if track.get() {
                let _ = REALLOCS.try_with(|counts| counts.set(counts.get() + 1));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// `(allocations, reallocations, deallocations)` around one region: the
/// counters are zeroed and tracking enabled on entry, read and disabled on
/// exit, and a panic cannot leave tracking enabled on a reused test thread.
fn track_heap<R>(f: impl FnOnce() -> R) -> (R, (usize, usize, usize)) {
    struct Tracking;
    impl Drop for Tracking {
        fn drop(&mut self) {
            TRACK.with(|track| track.set(false));
        }
    }

    COUNTS.with(|counts| counts.set((0, 0)));
    REALLOCS.with(|counts| counts.set(0));
    TRACK.with(|track| track.set(true));
    let tracking = Tracking;
    let result = f();
    drop(tracking);
    let (allocations, deallocations) = COUNTS.with(Cell::get);
    (
        result,
        (allocations, REALLOCS.with(Cell::get), deallocations),
    )
}

/// The engine facility's folded variant, kept in lockstep: a reallocation is
/// booked as one allocation and one deallocation.
fn track_allocations<R>(f: impl FnOnce() -> R) -> (R, (usize, usize)) {
    let (result, (allocations, reallocations, deallocations)) = track_heap(f);
    (
        result,
        (allocations + reallocations, deallocations + reallocations),
    )
}

/// The counter's liveness proof: one heap allocation created and freed
/// inside the region reads exactly `(1 alloc, 0 realloc, 1 dealloc)` — the
/// facility's ordering for "one allocation, one deallocation" — so an
/// all-zero render readout cannot come from a silently disabled counter.
#[test]
fn allocator_counts_a_deliberate_box_alloc_and_free() {
    let (_, counts) = track_heap(|| drop(Box::new(1u64)));
    assert_eq!(counts, (1, 0, 1));
}

/// Mirrors the engine facility's self-check: a growth in place is a
/// reallocation, and the folded variant books it on both sides of the pair.
#[test]
fn allocator_distinguishes_reallocation_and_keeps_pair_detection() {
    let mut buffer = Vec::<u64>::with_capacity(1);
    buffer.push(1);
    let (_, counts) = track_heap(|| buffer.reserve_exact(16));
    assert_eq!(counts, (0, 1, 0));
    let (_, counts) = track_allocations(|| buffer.reserve_exact(64));
    assert_eq!(counts, (1, 1));
}

/// Build the fixture once per test binary and expose it under three
/// format-specific names so directory scanning can discover each one.
fn fixture_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("plugin-ffi");
        std::fs::create_dir_all(&dir).expect("fixture directory");
        let extension = std::env::consts::DLL_EXTENSION;
        let binary = dir.join(format!("moiren_test_gain.{extension}"));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gain_plugin.rs");
        let status = Command::new("rustc")
            .args(["--edition", "2024", "--crate-type", "cdylib", "-O"])
            .arg(&source)
            .args(["-o", binary.to_str().expect("utf-8 tmpdir")])
            .status()
            .expect("rustc must be available to build the fixture");
        assert!(status.success(), "fixture compilation failed");
        // Always refresh the aliases: the tmpdir persists across runs, and a
        // stale copy would pair a scanned id with a different binary.
        for alias in ["moiren_test_gain.clap", "moiren_test_gain.vst3"] {
            let alias = dir.join(alias);
            std::fs::copy(&binary, &alias).expect("alias copy");
        }
        // Nonstandard-but-real `.vst` bundle layout (Hit'n'Mix style): the
        // scanner must resolve it to the inner platform binary.
        if let Some(platform) = bundle_platform() {
            let bundle = dir.join("moiren_test_gain.vst/Contents").join(platform);
            std::fs::create_dir_all(&bundle).expect("bundle layout");
            std::fs::copy(&binary, bundle.join("moiren_test_gain.vst3")).expect("bundle copy");
        }
        dir
    })
}

/// The platform directory name the scanner resolves VST3 bundles against.
fn bundle_platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("x86_64-win"),
        ("windows", "x86") => Some("x86-win"),
        ("linux", "x86_64") => Some("x86_64-linux"),
        ("macos", "aarch64") => Some("arm64-mac"),
        ("macos", "x86_64") => Some("macos"),
        _ => None,
    }
}

/// Build the ducker fixture once per test binary, into a directory beside
/// the tmpdir: directory discovery recurses into plain subdirectories, so a
/// folder inside `CARGO_TARGET_TMPDIR` would surface the ducker in every
/// gain-fixture scan and change the counts the existing tests pin. The
/// sibling stays inside the same cargo-owned target tree, and only this
/// test binary builds it (no concurrent rustc on the same outputs).
fn ducker_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .parent()
            .expect("tmpdir inside the cargo target tree")
            .join("moiren_ducker_fixture");
        std::fs::create_dir_all(&dir).expect("ducker fixture dir");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ducker_plugin.rs");
        // One source, two products. The default build exports `clap_entry`
        // and `GetPluginFactory`; directory discovery keys the format off
        // the file extension, so the `.clap` binary is copied as `.vst3`.
        // The VST2 `.dll` is the second product, built with `--cfg
        // ducker_vst2` to select the VST2 `VSTPluginMain` (one VST2 DLL
        // exports exactly one plugin).
        let clap_binary = dir.join("moiren_test_ducker.clap");
        let status = Command::new("rustc")
            .args(["--edition", "2024", "--crate-type", "cdylib", "-O"])
            .arg(&source)
            .args(["-o", clap_binary.to_str().expect("utf-8 fixture dir")])
            .status()
            .expect("rustc must be available to build the fixture");
        assert!(status.success(), "ducker fixture compilation failed");
        let vst3_binary = dir.join("moiren_test_ducker.vst3");
        std::fs::copy(&clap_binary, &vst3_binary).expect("vst3 alias copy");
        let extension = std::env::consts::DLL_EXTENSION;
        let vst2_binary = dir.join(format!("moiren_test_ducker.{extension}"));
        let status = Command::new("rustc")
            .args([
                "--edition",
                "2024",
                "--crate-type",
                "cdylib",
                "-O",
                "--cfg",
                "ducker_vst2",
            ])
            .arg(&source)
            .args(["-o", vst2_binary.to_str().expect("utf-8 fixture dir")])
            .status()
            .expect("rustc must be available to build the fixture");
        assert!(status.success(), "ducker vst2 compilation failed");
        dir
    })
}

/// Build the negative-path VST3 ducker variants once per test binary, into
/// their own directory beside the ducker fixture: each variant is the same
/// fixture source compiled with the `--cfg` that swaps the class its
/// factory exposes, so the base fixture's directory — and every scan count
/// pinned against it — stays untouched. Only the tests below scan here.
fn ducker_variant_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .parent()
            .expect("tmpdir inside the cargo target tree")
            .join("moiren_ducker_variants");
        std::fs::create_dir_all(&dir).expect("ducker variant fixture dir");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ducker_plugin.rs");
        for (file, cfg) in [
            (
                "moiren_test_ducker_aux_refusal.vst3",
                "ducker_refuse_aux_activation",
            ),
            (
                "moiren_test_ducker_aux_negotiation.vst3",
                "ducker_negotiate_aux",
            ),
            (
                "moiren_test_ducker_no_negotiation.vst3",
                "ducker_refuse_negotiation",
            ),
        ] {
            let binary = dir.join(file);
            let status = Command::new("rustc")
                .args([
                    "--edition",
                    "2024",
                    "--crate-type",
                    "cdylib",
                    "-O",
                    "--cfg",
                    cfg,
                ])
                .arg(&source)
                .args(["-o", binary.to_str().expect("utf-8 fixture dir")])
                .status()
                .expect("rustc must be available to build the fixture");
            assert!(status.success(), "ducker variant {cfg} compilation failed");
        }
        dir
    })
}

/// One directory holding every product of both fixtures (three ducker
/// formats and three gain formats), so a single sandboxed scan sees all six
/// classes through the real scanner path. Built beside the tmpdir for the
/// same reason as `ducker_dir`: a folder inside `CARGO_TARGET_TMPDIR` would
/// surface in every gain-fixture scan and shift the counts the existing
/// tests pin. The copies refresh on every test-binary run, so stale
/// products cannot survive a fixture edit.
fn rescan_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .parent()
            .expect("tmpdir inside the cargo target tree")
            .join("moiren_rescan_fixture");
        std::fs::create_dir_all(&dir).expect("rescan fixture dir");
        let extension = std::env::consts::DLL_EXTENSION;
        let products = [
            ducker_dir().join("moiren_test_ducker.clap"),
            ducker_dir().join("moiren_test_ducker.vst3"),
            ducker_dir().join(format!("moiren_test_ducker.{extension}")),
            fixture_dir().join(format!("moiren_test_gain.{extension}")),
            fixture_dir().join("moiren_test_gain.clap"),
            fixture_dir().join("moiren_test_gain.vst3"),
        ];
        for source in &products {
            let target = dir.join(source.file_name().expect("product file name"));
            std::fs::copy(source, target).expect("product copy");
        }
        dir
    })
}

/// A hand-built descriptor for one of the VST3 ducker variants: the
/// instantiate path rediscovers the live layout anyway, so the id (class
/// CID hex) and path pair is all that matters.
fn vst3_variant(id: &str, file: &str) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Vst3,
        path: ducker_variant_dir().join(file),
        id: id.to_string(),
        name: "Moiren Test Ducker Variant".into(),
        vendor: "Moiren".into(),
        version: "1.0.0".into(),
        input_channels: 2,
        output_channels: 2,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    }
}

fn descriptor(format: PluginFormat, id: &str) -> PluginDescriptor {
    let extension = std::env::consts::DLL_EXTENSION;
    PluginDescriptor {
        format,
        path: fixture_dir().join(format!("moiren_test_gain.{extension}")),
        id: id.to_string(),
        name: "Moiren Test Gain".into(),
        vendor: "Moiren".into(),
        version: "1.0.0".into(),
        input_channels: 2,
        output_channels: 2,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    }
}

fn run_block(instance: &mut Box<dyn PluginInstance>, gain_events: &[PluginParamEvent]) -> [f32; 4] {
    let left = [0.25f32, -0.5, 0.75, -1.0];
    let right = [1.0f32, 0.5, -0.25, 0.125];
    let mut out_left = [0f32; 4];
    let mut out_right = [0f32; 4];
    let inputs = [left.as_slice(), right.as_slice()];
    let mut outputs = [out_left.as_mut_slice(), out_right.as_mut_slice()];
    instance
        .process(
            PluginProcessAudio {
                main_inputs: &inputs,
                main_outputs: &mut outputs,
                aux_inputs: &[],
            },
            gain_events,
        )
        .expect("process succeeds");
    [out_left[1], out_right[1], out_left[3], out_right[3]]
}

fn assert_close(actual: f32, expected: f32, context: &str) {
    assert!(
        (actual - expected).abs() < 1e-6,
        "{context}: {actual} vs {expected}"
    );
}

#[test]
fn scan_discovers_all_three_formats() {
    let outcome = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    let formats: Vec<_> = outcome
        .descriptors
        .iter()
        .map(|d| (d.format, d.id.clone(), d.name.clone()))
        .collect();
    let has = |format: PluginFormat| formats.iter().any(|(f, _, _)| *f == format);
    assert!(has(PluginFormat::Clap), "{formats:?}");
    assert!(has(PluginFormat::Vst3), "{formats:?}");
    assert!(has(PluginFormat::Vst2), "{formats:?}");
    // The flat `.vst3` alias and the `.vst` bundle both yield the plugin.
    if bundle_platform().is_some() {
        let vst3_count = formats
            .iter()
            .filter(|(format, _, _)| *format == PluginFormat::Vst3)
            .count();
        assert_eq!(vst3_count, 2, "{formats:?}");
    }
    for (_, _, name) in &formats {
        assert_eq!(name, "Moiren Test Gain");
    }
}

#[test]
fn clap_lifecycle_process_and_state() {
    let source = descriptor(PluginFormat::Clap, "org.moiren.test.gain");
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("clap instantiate");

    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2);
    assert_eq!(live.output_channels, 2);
    assert_eq!(instance.latency_frames(), 3);
    let params = instance.parameters();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name, "Gain");
    assert_eq!(params[0].min, 0.0);
    assert_eq!(params[0].max, 4.0);
    assert_eq!(params[0].default, 1.0);

    // Default gain multiplies by one.
    for (sample, expected) in run_block(&mut instance, &[])
        .iter()
        .zip([-0.5, 0.5, -1.0, 0.125])
    {
        assert_close(*sample, expected, "clap default gain");
    }
    // Real-unit event of 2.0 doubles the signal.
    let events = [PluginParamEvent {
        parameter: 0,
        value: 2.0,
    }];
    for (sample, expected) in run_block(&mut instance, &events)
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "clap param event");
    }

    // State round-trip into a fresh instance restores the automated gain.
    let state = instance.save_state().expect("state present");
    let state = state.expect("clap state chunk");
    let mut restored = instantiate(&source, SAMPLE_RATE, BLOCK).expect("second instance");
    restored.load_state(&state).expect("state load");
    for (sample, expected) in run_block(&mut restored, &[])
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "clap restored gain");
    }
}

#[test]
fn vst2_lifecycle_process_and_chunk() {
    let source = descriptor(PluginFormat::Vst2, "4D746731");
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst2 instantiate");

    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2);
    assert_eq!(live.output_channels, 2);
    assert_eq!(instance.latency_frames(), 3);
    let params = instance.parameters();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name, "Gain");
    assert_eq!(params[0].min, 0.0);
    assert_eq!(params[0].max, 1.0);
    // Default comes from getParameter right after open: 0.25 normalized.
    assert_close(params[0].default as f32, 0.25, "vst2 default");

    // 0.25 normalized over the fixture's 4.0 span is unity gain.
    for (sample, expected) in run_block(&mut instance, &[])
        .iter()
        .zip([-0.5, 0.5, -1.0, 0.125])
    {
        assert_close(*sample, expected, "vst2 default gain");
    }
    // 0.5 normalized doubles the signal.
    let events = [PluginParamEvent {
        parameter: 0,
        value: 0.5,
    }];
    for (sample, expected) in run_block(&mut instance, &events)
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst2 param event");
    }

    let chunk = instance.save_state().expect("state present");
    let chunk = chunk.expect("vst2 chunk");
    let mut restored = instantiate(&source, SAMPLE_RATE, BLOCK).expect("second instance");
    restored.load_state(&chunk).expect("chunk load");
    for (sample, expected) in run_block(&mut restored, &[])
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst2 restored gain");
    }
}

#[test]
fn vst2_factory_presets_enumerate_and_select() {
    let source = descriptor(PluginFormat::Vst2, "4D746731");
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst2 instantiate");

    // The fixture exposes three named factory programs, in order.
    assert_eq!(
        instance.preset_names(),
        vec!["Flat".to_string(), "Boost".to_string(), "Cut".to_string()]
    );

    // Selecting a program restores the program's gain: the parameter table
    // (read fresh off the instance) and the rendered output both follow.
    instance.select_preset(1).expect("program 1");
    assert_close(
        instance.parameters()[0].default as f32,
        1.0,
        "boost program default",
    );
    // 4.0 gain quadruples the signal.
    for (sample, expected) in run_block(&mut instance, &[])
        .iter()
        .zip([-2.0, 2.0, -4.0, 0.5])
    {
        assert_close(*sample, expected, "boost program gain");
    }

    instance.select_preset(2).expect("program 2");
    assert_close(
        instance.parameters()[0].default as f32,
        0.125,
        "cut program default",
    );
    instance.select_preset(0).expect("program 0");
    assert_close(
        instance.parameters()[0].default as f32,
        0.25,
        "flat program default",
    );

    // An index the plugin never advertised is rejected, not dispatched.
    assert!(instance.select_preset(3).is_err());
    // Out-of-range indexes must not disturb the running program.
    assert_close(
        instance.parameters()[0].default as f32,
        0.25,
        "failed selection leaves the program",
    );
}

#[test]
fn vst3_lifecycle_process_and_state() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    // Instantiate the scanned descriptor itself so path and id are the pair
    // the scanner actually saw.
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 descriptor scanned")
        .clone();
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst3 instantiate");

    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2);
    assert_eq!(live.output_channels, 2);
    assert_eq!(instance.latency_frames(), 3);
    let params = instance.parameters();
    assert_eq!(params.len(), 130);
    assert_eq!(params[0].name, "Gain");
    assert_close(params[0].default as f32, 0.25, "vst3 default");

    // 0.25 normalized over the fixture's 4.0 span is unity gain.
    for (sample, expected) in run_block(&mut instance, &[])
        .iter()
        .zip([-0.5, 0.5, -1.0, 0.125])
    {
        assert_close(*sample, expected, "vst3 default gain");
    }
    // The gain event lands behind the original 128-queue limit; all
    // other changes are valid ids that do not affect this fixture's audio.
    let events: Vec<_> = (1..130)
        .map(|parameter| PluginParamEvent {
            parameter,
            value: 0.75,
        })
        .chain([PluginParamEvent {
            parameter: 0,
            value: 0.5,
        }])
        .collect();
    for (sample, expected) in run_block(&mut instance, &events)
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst3 param event");
    }

    let state = instance.save_state().expect("state present");
    let state = state.expect("vst3 state blob");
    let mut restored = instantiate(&source, SAMPLE_RATE, BLOCK).expect("second instance");
    restored.load_state(&state).expect("state load");
    assert_eq!(restored.parameters()[0].default, 0.25);
    assert_eq!(restored.parameter_value(0).unwrap(), Some(0.5));
    for (sample, expected) in run_block(&mut restored, &[])
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst3 restored gain");
    }
}

#[test]
fn instantiate_rejects_mismatched_plugin_id() {
    let source = descriptor(PluginFormat::Clap, "org.unknown.plugin");
    let error = match instantiate(&source, SAMPLE_RATE, BLOCK) {
        Err(error) => error,
        Ok(instance) => panic!("unknown id must fail, got {:?}", instance.descriptor()),
    };
    assert!(error.to_string().contains("not in factory"));
}

/// The fixture factory serves IPluginFactory2 from the same object, so this
/// pins the full inheritance chain: with the IPluginFactory2 vtable missing
/// the IPluginFactory prefix, the getClassInfo2 dispatch landed on the
/// getFactoryInfo slot and real plugins segfaulted while the metadata stayed
/// empty — exactly what this assertion rejects.
#[test]
fn vst3_scan_reads_factory2_metadata() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 descriptor scanned");
    assert_eq!(source.vendor, "Moiren", "vendor comes from getClassInfo2");
    assert_eq!(source.version, "1.0.0", "version comes from getClassInfo2");
    assert!(!source.is_synth, "Fx subcategory is not an instrument");
}

/// Observes the fixture's module-init counters through a fresh handle to the
/// already-mapped image: the OS refcounts the same file, so the statics are
/// the live module's, and the raw handle bypasses the host's dedup registry.
fn module_init_counts(path: &Path) -> (i32, i32) {
    // SAFETY: the instance keeps the module mapped; this handle is read-only.
    let library = unsafe { Library::new(path) }.expect("fixture module still mapped");
    // SAFETY: exported plain functions on the mapped fixture module.
    let (inits, exits) = unsafe {
        let inits = library
            .get::<unsafe extern "C" fn() -> i32>(b"moiren_module_init_count\0")
            .expect("init counter export");
        let exits = library
            .get::<unsafe extern "C" fn() -> i32>(b"moiren_module_exit_count\0")
            .expect("exit counter export");
        (inits(), exits())
    };
    drop(library);
    (inits, exits)
}

#[test]
fn vst3_module_init_runs_once_per_load() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 descriptor scanned")
        .clone();

    // Two live instances share one module load: InitDll ran exactly once and
    // ExitDll has not run while any instance lives.
    let first = instantiate(&source, SAMPLE_RATE, BLOCK).expect("first instantiate");
    let second = instantiate(&source, SAMPLE_RATE, BLOCK).expect("second instantiate");
    assert_eq!(
        module_init_counts(&source.path),
        (1, 0),
        "one load runs InitDll exactly once"
    );
    drop(first);
    assert_eq!(
        module_init_counts(&source.path),
        (1, 0),
        "ExitDll waits for the last release"
    );
    drop(second);
}

#[derive(Default)]
struct TestCallbacks {
    dirty: AtomicBool,
    callback_requested: AtomicBool,
    resize_w: AtomicU32,
    resize_h: AtomicU32,
}

impl EditorHostCallbacks for TestCallbacks {
    fn request_resize(&self, size: EditorSize) -> bool {
        self.resize_w.store(size.width, Ordering::SeqCst);
        self.resize_h.store(size.height, Ordering::SeqCst);
        true
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::SeqCst);
    }

    fn request_callback(&self) {
        self.callback_requested.store(true, Ordering::SeqCst);
    }
}

#[test]
fn clap_split_gui_thread_check_and_idle() {
    let source = descriptor(PluginFormat::Clap, "org.moiren.test.gain");
    let (mut audio, mut controller) =
        instantiate_split(&source, SAMPLE_RATE, BLOCK).expect("clap split");
    assert!(controller.has_editor());
    let callbacks = Arc::new(TestCallbacks::default());
    let dummy_hwnd = RawWindowHandle(std::ptr::dangling_mut::<c_void>());
    let initial = controller
        .open_editor(dummy_hwnd, 1.0, Arc::clone(&callbacks) as Arc<_>)
        .expect("clap open_editor");
    assert_eq!(
        initial,
        EditorSize {
            width: 400,
            height: 300
        }
    );
    assert!(controller.is_editor_open());

    let resized = controller
        .resize_editor(EditorSize {
            width: 453,
            height: 312,
        })
        .expect("clap resize");
    assert_eq!(
        resized,
        EditorSize {
            width: 460,
            height: 320
        }
    );

    let scaled = controller
        .set_editor_scale(1.5)
        .expect("clap scale")
        .expect("scaled size");
    assert_eq!(
        scaled,
        EditorSize {
            width: 600,
            height: 450
        }
    );

    // Running process sets audio thread tag; idle invokes on_main_thread after request_callback.
    let _ = run_block(&mut audio, &[]);
    controller.idle();

    // SAFETY: fixture module stays mapped while audio/controller are live.
    let library = unsafe { Library::new(&source.path) }.expect("fixture mapped");
    unsafe {
        let calls = library
            .get::<unsafe extern "C" fn() -> i32>(b"moiren_test_clap_main_thread_calls\0")
            .unwrap()();
        assert!(calls >= 1, "idle must dispatch on_main_thread");
        let thread_ok = library
            .get::<unsafe extern "C" fn() -> bool>(b"moiren_test_clap_thread_check_ok\0")
            .unwrap()();
        assert!(thread_ok, "clap.thread-check saw wrong thread");
    }

    controller.reclaim_audio(audio);
}

#[test]
fn vst2_split_gui_automate_and_resize() {
    let source = descriptor(PluginFormat::Vst2, "4D746731");
    let (mut audio, mut controller) =
        instantiate_split(&source, SAMPLE_RATE, BLOCK).expect("vst2 split");
    assert!(controller.has_editor());
    let callbacks = Arc::new(TestCallbacks::default());
    let dummy_hwnd = RawWindowHandle(std::ptr::dangling_mut::<c_void>());
    let initial = controller
        .open_editor(dummy_hwnd, 1.0, Arc::clone(&callbacks) as Arc<_>)
        .expect("vst2 open_editor");
    assert_eq!(
        initial,
        EditorSize {
            width: 360,
            height: 280
        }
    );
    controller.idle();

    // Simulate user automating parameter 0 from the plugin GUI + plugin resize request.
    let library = unsafe { Library::new(&source.path) }.expect("fixture mapped");
    unsafe {
        let can_do = library
            .get::<unsafe extern "C" fn() -> bool>(b"moiren_test_vst2_can_do_size_window\0")
            .unwrap()();
        assert!(can_do, "audioMasterCanDo(\"sizeWindow\") must succeed");
        let idle_calls = library
            .get::<unsafe extern "C" fn() -> i32>(b"moiren_test_vst2_edit_idle_calls\0")
            .unwrap()();
        assert!(idle_calls >= 1, "EFF_EDIT_IDLE must run");
        let edit_ok = library
            .get::<unsafe extern "C" fn(f32) -> i32>(b"moiren_test_vst2_simulate_gui_edit\0")
            .unwrap()(0.5);
        assert_eq!(edit_ok, 1);
        let resize_ok = library
            .get::<unsafe extern "C" fn(i32, i32) -> i32>(b"moiren_test_vst2_simulate_resize\0")
            .unwrap()(512, 384);
        assert_eq!(resize_ok, 1);
    }
    assert!(callbacks.dirty.load(Ordering::SeqCst));
    assert!(controller.take_state_dirty());
    assert_eq!(callbacks.resize_w.load(Ordering::SeqCst), 512);
    assert_eq!(callbacks.resize_h.load(Ordering::SeqCst), 384);

    // 0.5 normalized -> 2.0x gain delivered locklessly via rtrb without extra engine events.
    for (sample, expected) in run_block(&mut audio, &[])
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst2 gui rtrb param");
    }

    controller.reclaim_audio(audio);
}

#[test]
fn vst3_split_gui_perform_edit_dedup_and_resize() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 descriptor scanned")
        .clone();
    assert!(source.categories.iter().any(|c| c == "Fx"));
    let (mut audio, mut controller) =
        instantiate_split(&source, SAMPLE_RATE, BLOCK).expect("vst3 split");
    assert!(controller.has_editor());
    let callbacks = Arc::new(TestCallbacks::default());
    let dummy_hwnd = RawWindowHandle(std::ptr::dangling_mut::<c_void>());
    let initial = controller
        .open_editor(dummy_hwnd, 1.0, Arc::clone(&callbacks) as Arc<_>)
        .expect("vst3 open_editor");
    assert_eq!(
        initial,
        EditorSize {
            width: 320,
            height: 240
        }
    );

    let resized = controller
        .resize_editor(EditorSize {
            width: 342,
            height: 251,
        })
        .expect("vst3 resize");
    assert_eq!(
        resized,
        EditorSize {
            width: 350,
            height: 260
        }
    );

    let scaled = controller
        .set_editor_scale(1.5)
        .expect("vst3 scale")
        .expect("scaled rect");
    assert_eq!(
        scaled,
        EditorSize {
            width: 480,
            height: 360
        }
    );

    let library = unsafe { Library::new(&source.path) }.expect("fixture mapped");
    unsafe {
        let f_unknown_ok = library
            .get::<unsafe extern "C" fn() -> bool>(b"moiren_test_vst3_handler_f_unknown_ok\0")
            .unwrap()();
        assert!(f_unknown_ok, "IComponentHandler must answer FUnknown");
        let edit_ok = library
            .get::<unsafe extern "C" fn(f64) -> i32>(b"moiren_test_vst3_simulate_gui_edit\0")
            .unwrap()(0.5);
        assert_eq!(edit_ok, 1);
        let resize_ok = library
            .get::<unsafe extern "C" fn(i32, i32) -> i32>(b"moiren_test_vst3_simulate_resize\0")
            .unwrap()(640, 480);
        assert_eq!(resize_ok, 1);
    }
    assert!(callbacks.dirty.load(Ordering::SeqCst));
    assert!(controller.take_state_dirty());
    assert_eq!(callbacks.resize_w.load(Ordering::SeqCst), 640);
    assert_eq!(callbacks.resize_h.load(Ordering::SeqCst), 480);

    // GUI performEdit delivered 0.5 normalized -> 2.0x gain via rtrb.
    for (sample, expected) in run_block(&mut audio, &[])
        .iter()
        .zip([-1.0, 1.0, -2.0, 0.25])
    {
        assert_close(*sample, expected, "vst3 gui rtrb param");
    }

    // Duplicate ParamID 0 events in one process call deduplicate to the latest value (0.25 -> 1.0x).
    let dedup_events = [
        PluginParamEvent {
            parameter: 0,
            value: 0.9,
        },
        PluginParamEvent {
            parameter: 0,
            value: 0.25,
        },
    ];
    for (sample, expected) in run_block(&mut audio, &dedup_events)
        .iter()
        .zip([-0.5, 0.5, -1.0, 0.125])
    {
        assert_close(*sample, expected, "vst3 param_id dedup");
    }

    controller.reclaim_audio(audio);
}

// ---------------------------------------------------------------------------
// Ducker fixture (design 27 S4a-3): one sidechain-ducking class declared in
// all three formats, built into its own directory by `ducker_dir`.
// ---------------------------------------------------------------------------

/// Scans only the ducker directory; every descriptor found there must be
/// the ducker class.
fn scan_ducker() -> Vec<PluginDescriptor> {
    let outcome = scan::scan_directories(&[ducker_dir().to_path_buf()]);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    // The directory holds exactly one product per format; a stale or extra
    // binary here would silently shift which descriptor `scanned_ducker`
    // returns.
    assert_eq!(outcome.descriptors.len(), 3, "{:?}", outcome.descriptors);
    outcome.descriptors
}

fn scanned_ducker(descriptors: &[PluginDescriptor], format: PluginFormat) -> &PluginDescriptor {
    descriptors
        .iter()
        .find(|d| d.format == format)
        .unwrap_or_else(|| panic!("{format:?} ducker descriptor scanned"))
}

/// Runs one stereo block through `instance` with no aux inputs — exactly
/// what today's main-bus-only host wires — and returns both output
/// channels in full.
fn run_ducker_block(instance: &mut Box<dyn PluginInstance>) -> (Vec<f32>, Vec<f32>) {
    let left = [0.25f32, -0.5, 0.75, -1.0];
    let right = [1.0f32, 0.5, -0.25, 0.125];
    let mut out_left = vec![0f32; 4];
    let mut out_right = vec![0f32; 4];
    let inputs = [left.as_slice(), right.as_slice()];
    let mut outputs = [out_left.as_mut_slice(), out_right.as_mut_slice()];
    instance
        .process(
            PluginProcessAudio {
                main_inputs: &inputs,
                main_outputs: &mut outputs,
                aux_inputs: &[],
            },
            &[],
        )
        .expect("process succeeds");
    (out_left, out_right)
}

/// The ducker class is enumerable in all three formats from its own
/// binaries, and the sibling layout keeps the two fixtures' scans isolated
/// (existing tests pin the gain scan's shape).
#[test]
fn scan_discovers_ducker_in_all_three_formats() {
    let descriptors = scan_ducker();
    let clap = scanned_ducker(&descriptors, PluginFormat::Clap);
    assert_eq!(clap.id, "org.moiren.test.ducker");
    assert_eq!(clap.name, "Moiren Test Ducker");
    assert_eq!(clap.input_channels, 2);
    assert_eq!(clap.output_channels, 2);
    let vst3 = scanned_ducker(&descriptors, PluginFormat::Vst3);
    assert_eq!(vst3.name, "Moiren Test Ducker");
    assert_eq!(vst3.input_channels, 2);
    assert_eq!(vst3.output_channels, 2);
    // The VST3 id is the factory CID in hex, not the CLAP string id; the
    // exact bytes pin the fixture's DUCKER_CID against silent edits.
    assert_eq!(vst3.id, "D5A31C6BF0512B4E8A45C7D9E3B260F2");
    let vst2 = scanned_ducker(&descriptors, PluginFormat::Vst2);
    assert_eq!(vst2.id, "4D746431", "unique_id 'Mtd1' as hex");
    assert_eq!(vst2.name, "Moiren Test Ducker");

    // No scan leaks into the other fixture's directory: the gain scan sees
    // only the gain class even with the ducker binaries built.
    let gain_scan = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(gain_scan.failures.is_empty(), "{:?}", gain_scan.failures);
    assert!(
        !gain_scan.descriptors.is_empty(),
        "the gain fixture must still be discoverable"
    );
    assert!(
        gain_scan
            .descriptors
            .iter()
            .all(|d| d.name == "Moiren Test Gain"),
        "{:?}",
        gain_scan.descriptors
    );
}

/// VST3 bus table through the S0 read-only probe: two input and two output
/// buses with the declared types, widths, names and default-active flags.
#[test]
fn vst3_ducker_declares_sidechain_buses() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Vst3);
    let report = buses::probe_component_buses(&source.path, &source.id).expect("bus probe");
    let expected = |direction: &'static str,
                    index: i32,
                    bus_type: &'static str,
                    name: &'static str,
                    default_active: bool| {
        buses::BusReport {
            direction,
            index,
            bus_type,
            name: name.to_string(),
            channel_count: 2,
            default_active,
            // Every declared bus reports its stereo arrangement.
            arrangement: 3,
        }
    };
    assert_eq!(
        report.before,
        vec![
            expected("in", 0, "main", "Stereo Input", true),
            expected("in", 1, "aux", "Stereo Side Chain", true),
            expected("out", 0, "main", "Stereo Output", true),
            // The tap aux output ships inactive: hosts record its metadata
            // but never activate it (pinned again by the passthrough test).
            expected("out", 1, "aux", "Side Chain Tap", false),
        ]
    );
    // The aux input already reports a non-empty arrangement, so the probe's
    // A-1 negotiation experiment has nothing to offer and does not fire.
    assert_eq!(report.negotiation_result, buses::NEGOTIATION_NOT_ATTEMPTED);
    assert_eq!(report.after, report.before);
}

/// CLAP port table through the S0 read-only probe: two ports per direction,
/// main flag only on index 0.
#[test]
fn clap_ducker_declares_sidechain_ports() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Clap);
    // The ducker factory exposes exactly one class, so the scan-order index
    // into the factory is 0.
    let report = ports::probe_plugin_ports(&source.path, 0).expect("port probe");
    assert!(report.has_audio_ports_ext);
    assert_eq!(report.inputs.len(), 2);
    assert_eq!(report.outputs.len(), 2);
    let expect_port = |report: &ports::PortReport, name: &str, id: u32, is_main: bool| {
        assert_eq!(report.id, id, "{:?} port id", report.direction);
        assert_eq!(report.name, name);
        assert_eq!(report.is_main, is_main);
        assert_eq!(report.channel_count, 2);
        assert_eq!(report.port_type, "stereo");
        assert_eq!(report.in_place_pair, 0);
    };
    expect_port(&report.inputs[0], "Stereo Input", 1, true);
    expect_port(&report.inputs[1], "Stereo Side Chain", 2, false);
    expect_port(&report.outputs[0], "Stereo Output", 3, true);
    expect_port(&report.outputs[1], "Side Chain Tap", 4, false);
    assert_eq!(report.main_flag_index_in, Some(0));
    assert_eq!(report.main_flag_index_out, Some(0));
}

/// VST2 pin table through the S0 read-only probe, plus the hostable
/// classification since the multi-input task (design 27 §4.2.5): the main
/// pair is the first `numOutputs` inputs, the scanned descriptor carries
/// the sidechain bus, and the class sits on the equal-width effect bus.
#[test]
fn vst2_ducker_declares_sidechain_pins_and_is_hostable() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Vst2);
    let report = pins::probe_effect_pins(&source.path).expect("pin probe");
    assert_eq!(report.num_inputs, 4);
    assert_eq!(report.num_outputs, 2);
    let expect_pin = |report: &pins::PinReport, label: &str, is_stereo: bool| {
        assert_eq!(report.query_result, 1, "pin {} answered", report.index);
        assert_eq!(report.label, label);
        assert!(report.is_active, "pin {} is active", report.index);
        assert_eq!(report.is_stereo, is_stereo, "pin {}", report.index);
    };
    expect_pin(&report.inputs[0], "Stereo Input", true);
    expect_pin(&report.inputs[1], "Stereo Input", false);
    expect_pin(&report.inputs[2], "Stereo Side Chain", true);
    expect_pin(&report.inputs[3], "Stereo Side Chain", false);
    expect_pin(&report.outputs[0], "Stereo Output", true);
    expect_pin(&report.outputs[1], "Stereo Output", false);

    // Flipped by the VST2 multi-input task (was: MismatchedBusWidths 4/2):
    // the first two inputs are the main pair and the surplus groups into
    // buses, so the scanned descriptor is hostable with the sidechain
    // declared.
    assert_eq!(source.input_channels, 2, "main width = numOutputs");
    assert_eq!(source.output_channels, 2);
    assert_eq!(source.effect_bus_width().map(|width| width.get()), Ok(2));
    assert_ducker_vst2_buses(&source.buses);
}

/// With nothing routed into the sidechain (VST3: the exposed aux input is
/// active but the engine passes no entries, so the backend serves its zero
/// plane marked silent; CLAP: a single port buffer), the fixture must treat
/// the absent sidechain as silence and render the main signal bit-exact
/// through the real instantiate path (R-ab passthrough).
#[test]
fn ducker_passes_main_through_when_only_main_bus_is_fed() {
    let descriptors = scan_ducker();
    let left = [0.25f32, -0.5, 0.75, -1.0];
    let right = [1.0f32, 0.5, -0.25, 0.125];
    for format in [PluginFormat::Vst3, PluginFormat::Clap] {
        let source = scanned_ducker(&descriptors, format).clone();
        let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK)
            .unwrap_or_else(|error| panic!("{format:?} instantiate: {error}"));
        for block in 0..3 {
            let (out_left, out_right) = run_ducker_block(&mut instance);
            for (channel, (actual, expected)) in out_left.iter().zip(left).enumerate() {
                assert_eq!(
                    actual.to_bits(),
                    expected.to_bits(),
                    "{format:?} block {block} left[{channel}]"
                );
            }
            for (channel, (actual, expected)) in out_right.iter().zip(right).enumerate() {
                assert_eq!(
                    actual.to_bits(),
                    expected.to_bits(),
                    "{format:?} block {block} right[{channel}]"
                );
            }
        }
    }
}

/// The bus layout the VST3 ducker must report after a real instantiation:
/// exactly its declared sidechain input and tap output, with the
/// VST3-native indices, names, widths, roles and default-active flags
/// (design 27 §4.2.3).
fn assert_ducker_vst3_buses(buses: &PluginBusLayout) {
    assert_eq!(
        buses.aux_inputs,
        vec![PluginAudioBus {
            index: 1,
            name: "Stereo Side Chain".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: true,
        }]
    );
    // The tap ships inactive (pinned by the probe test above); discovery
    // records that fact without acting on it.
    assert_eq!(
        buses.aux_outputs,
        vec![PluginAudioBus {
            index: 1,
            name: "Side Chain Tap".into(),
            channels: 2,
            role: PluginBusRole::Aux,
            default_active: false,
        }]
    );
}

/// The instantiate path writes the discovered buses into the live
/// descriptor, and the main widths stay untouched by the extra output bus.
#[test]
fn vst3_instantiation_writes_discovered_buses_into_the_descriptor() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Vst3).clone();
    let instance = instantiate(&source, SAMPLE_RATE, BLOCK)
        .unwrap_or_else(|error| panic!("vst3 instantiate: {error}"));
    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2, "main width unchanged");
    assert_eq!(live.output_channels, 2, "main width unchanged");
    assert_ducker_vst3_buses(&live.buses);
}

/// The gain class declares no auxiliary buses; discovery leaves the layout
/// at its default empty value.
#[test]
fn vst3_gain_descriptor_has_no_auxiliary_buses() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(scanned.failures.is_empty(), "{:?}", scanned.failures);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 descriptor scanned")
        .clone();
    let instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst3 gain instantiate");
    assert_eq!(instance.descriptor().buses, PluginBusLayout::default());
}

/// The port layout the CLAP ducker must report after a real instantiation:
/// its declared sidechain input and tap output ports at port index 1, with
/// CLAP's `default_active` false (the flag has no CLAP equivalent).
fn assert_ducker_clap_buses(buses: &PluginBusLayout) {
    assert_eq!(
        buses.aux_inputs,
        vec![PluginAudioBus {
            index: 1,
            name: "Stereo Side Chain".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: false,
        }]
    );
    assert_eq!(
        buses.aux_outputs,
        vec![PluginAudioBus {
            index: 1,
            name: "Side Chain Tap".into(),
            channels: 2,
            role: PluginBusRole::Aux,
            default_active: false,
        }]
    );
}

/// The bus layout the VST2 ducker must report: the two pins beyond the
/// stereo main pair group into one sidechain bus named after their first
/// pin label, at channel offset 2 (design 27 §4.2.5). VST2 declares no
/// extra outputs, and `default_active` has no VST2 equivalent.
fn assert_ducker_vst2_buses(buses: &PluginBusLayout) {
    assert_eq!(
        buses.aux_inputs,
        vec![PluginAudioBus {
            index: 2,
            name: "Stereo Side Chain".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: false,
        }]
    );
    assert!(buses.aux_outputs.is_empty(), "{:?}", buses.aux_outputs);
}

/// The CLAP instantiate path writes the discovered ports into the live
/// descriptor (design 27 §4.2.4): index 0 stays the main pair (widths
/// unchanged) and the port at index 1 becomes a sidechain input / aux
/// output entry.
#[test]
fn clap_instantiation_writes_discovered_ports_into_the_descriptor() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Clap).clone();
    let instance = instantiate(&source, SAMPLE_RATE, BLOCK)
        .unwrap_or_else(|error| panic!("clap instantiate: {error}"));
    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2, "main width unchanged");
    assert_eq!(live.output_channels, 2, "main width unchanged");
    assert_ducker_clap_buses(&live.buses);
}

/// The gain class declares one stereo main port per direction and nothing
/// beyond it; discovery leaves the layout at its default empty value.
#[test]
fn clap_gain_descriptor_has_no_auxiliary_ports() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(scanned.failures.is_empty(), "{:?}", scanned.failures);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Clap)
        .expect("clap descriptor scanned")
        .clone();
    let instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("clap gain instantiate");
    assert_eq!(instance.descriptor().input_channels, 2);
    assert_eq!(instance.descriptor().output_channels, 2);
    assert_eq!(instance.descriptor().buses, PluginBusLayout::default());
}

/// Probe every candidate under `root` through the real scanner child and
/// return the usable descriptors. Enumeration is filesystem-only and runs in
/// the parent; the child instantiates each module and merges the live buses
/// into the enumerated descriptor (`merge_probe`). Every fixture product
/// scans clean, so any other outcome fails the test.
fn sandboxed_descriptors(root: &Path) -> Vec<PluginDescriptor> {
    let config = SandboxConfig::new(
        env!("CARGO_BIN_EXE_moiren-plugin-scanner"),
        Duration::from_secs(60),
    );
    let candidates = scan::discover_candidates(&[root.to_path_buf()], true);
    assert!(
        !candidates.is_empty(),
        "no plugin candidates under {}",
        root.display()
    );
    let outcomes = ScannerInvocation::from(config).probe_candidates(
        &candidates,
        DEFAULT_BATCH_SIZE,
        || false,
        |_, _| {},
    );
    let mut descriptors = Vec::new();
    for outcome in &outcomes {
        match outcome {
            ModuleProbeOutcome::Probed(result) => {
                for class in &result.classes {
                    match class {
                        PluginClassOutcome::Usable(probed) => {
                            descriptors.push(probed.descriptor.clone())
                        }
                        other => panic!(
                            "class of {} did not probe clean: {other:?}",
                            result.module.display()
                        ),
                    }
                }
            }
            ModuleProbeOutcome::ProcessFailed { module, error } => {
                panic!("scanner failed on {}: {error}", module.display())
            }
        }
    }
    descriptors
}

/// The sandboxed scanner path (enumeration → live instance probe →
/// `merge_probe`) carries the discovered buses into the scanned descriptor:
/// task 16 wired the pass-through with synthetic values, this exercises it
/// through the real scanner child.
#[test]
fn sandboxed_scan_carries_ducker_buses_from_the_live_probe() {
    let descriptors = sandboxed_descriptors(ducker_dir());
    // Every product of the fixture sits on the equal-width effect bus since
    // the VST2 multi-input task (its 4-pin surplus groups into a declared
    // sidechain bus instead of failing the main-pair check), so the scan
    // carries no failures.
    let vst3 = descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 ducker descriptor in the sandbox report");
    assert_ducker_vst3_buses(&vst3.buses);
    let clap = descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Clap)
        .expect("clap ducker descriptor in the sandbox report");
    assert_ducker_clap_buses(&clap.buses);
    // The VST2 descriptor rides `merge_probe` like the other formats: the
    // live instance's buses land in the scanned descriptor wholesale.
    let vst2 = descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst2)
        .expect("vst2 ducker descriptor in the sandbox report");
    assert_ducker_vst2_buses(&vst2.buses);
}

/// The rescan contract behind the descriptor-cache version bump (S4a-9): a
/// sandboxed probe over one directory holding every fixture product rides the
/// real scanner path — candidate enumeration, child-process live instance
/// probe, `merge_probe` — and reports descriptors whose main widths and bus
/// lists carry the discovered layouts. Every format's ducker keeps the
/// equal-width main pair plus exactly one stereo sidechain input, and every
/// format's gain class declares no buses beyond the main pair.
#[test]
fn sandboxed_rescan_reports_buses_for_every_format() {
    let descriptors = sandboxed_descriptors(rescan_dir());
    // Three ducker products plus three gain products, nothing else.
    assert_eq!(descriptors.len(), 6, "{descriptors:?}");
    for format in [PluginFormat::Vst3, PluginFormat::Clap, PluginFormat::Vst2] {
        let ducker = descriptors
            .iter()
            .find(|d| d.format == format && d.name == "Moiren Test Ducker")
            .unwrap_or_else(|| panic!("{format:?} ducker descriptor in the rescan report"));
        assert_eq!(ducker.input_channels, 2, "{format:?} ducker main width");
        assert_eq!(ducker.output_channels, 2, "{format:?} ducker main width");
        match format {
            PluginFormat::Vst3 => assert_ducker_vst3_buses(&ducker.buses),
            PluginFormat::Clap => assert_ducker_clap_buses(&ducker.buses),
            PluginFormat::Vst2 => assert_ducker_vst2_buses(&ducker.buses),
        }
        let gain = descriptors
            .iter()
            .find(|d| d.format == format && d.name == "Moiren Test Gain")
            .unwrap_or_else(|| panic!("{format:?} gain descriptor in the rescan report"));
        assert_eq!(gain.input_channels, 2, "{format:?} gain main width");
        assert_eq!(gain.output_channels, 2, "{format:?} gain main width");
        assert_eq!(
            gain.buses,
            PluginBusLayout::default(),
            "{format:?} gain declares no buses beyond the main pair"
        );
    }
}

/// Runs one constant-level block through a ducker instance and returns both
/// output channels in full (format-agnostic: every backend rides the same
/// `PluginProcessAudio` view). `side: Some(slices)` feeds auxiliary bus 0
/// with `connected` as given (the unconnected mode deliberately passes
/// nonzero slices — the backend must not read them); `side: None` passes no
/// entry at all (`aux_inputs: &[]`), the shape the engine keeps using until
/// S4b wires the routing.
fn render_ducker(
    instance: &mut dyn PluginInstance,
    main: f32,
    side: Option<&[&[f32]]>,
    connected: bool,
) -> (Vec<f32>, Vec<f32>) {
    let inputs = [[main; 4], [main; 4]];
    let input_refs: [&[f32]; 2] = [&inputs[0], &inputs[1]];
    let mut out_left = vec![0f32; 4];
    let mut out_right = vec![0f32; 4];
    let mut outputs = [out_left.as_mut_slice(), out_right.as_mut_slice()];
    let aux_storage: Option<[PluginAuxInput; 1]> = side.map(|channels| {
        [PluginAuxInput {
            channels,
            connected,
        }]
    });
    let aux_inputs: &[PluginAuxInput] = match &aux_storage {
        Some(storage) => storage.as_slice(),
        None => &[],
    };
    instance
        .process(
            PluginProcessAudio {
                main_inputs: &input_refs,
                main_outputs: &mut outputs,
                aux_inputs,
            },
            &[],
        )
        .expect("process succeeds");
    (out_left, out_right)
}

/// Reads the fixture's process-time aux-input activation state through a
/// fresh handle to the already-mapped image: the OS refcounts the same
/// file, so the static is the live module's (same trick as
/// `module_init_counts`).
fn ducker_aux_input_state(path: &Path) -> u32 {
    // SAFETY: the instance keeps the module mapped; this handle is read-only.
    let library = unsafe { Library::new(path) }.expect("ducker fixture module still mapped");
    // SAFETY: exported plain function on the mapped fixture module.
    let state = unsafe {
        library
            .get::<unsafe extern "C" fn() -> u32>(b"moiren_ducker_aux_input_state\0")
            .expect("aux activation state export")()
    };
    drop(library);
    state
}

/// The host keeps every exposed auxiliary input active (design 27 §4.2.3)
/// and owns the silence of the unconnected ones (R-be): connected slices
/// duck by the R-ab law, an unconnected entry with deliberately nonzero
/// slices passes the main signal through bit-exact (the backend substituted
/// its zero plane and flagged it silent), a missing entry — the engine's
/// pre-S4b shape — does the same, and the fixture reports its aux input
/// active at process time.
#[test]
fn vst3_aux_inputs_stay_active_and_unconnected_buses_render_silent() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Vst3).clone();
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst3 instantiate");

    // Connected sidechain, R-ab law: constant 0.8 mains with a full-scale
    // sidechain render as constant 0.4, with 0.6 as 0.56.
    let full = [1.0f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&full, &full]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.4, "connected full-scale sidechain");
    }
    let quiet = [0.6f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&quiet, &quiet]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.56, "connected partial sidechain");
    }

    // R-be, unconnected with nonzero slices: the caller's buffers must not
    // reach the plugin — the output is the main signal, bit-exact.
    let garbage = [9.0f32; 4];
    let (out_left, out_right) =
        render_ducker(&mut *instance, 0.8, Some(&[&garbage, &garbage]), false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(sample.to_bits(), 0.8f32.to_bits(), "unconnected sidechain");
    }

    // R-be, missing entry (`aux_inputs: &[]`): same silence substitution,
    // same bit-exact passthrough — this is the path real plugins ride from
    // the S4a merge until S4b lands.
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, None, false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(
            sample.to_bits(),
            0.8f32.to_bits(),
            "missing sidechain entry"
        );
    }

    // The fixture's own record of the activation state: the host activated
    // the aux input during instantiation and nothing ever deactivated it,
    // so the bus was active while process ran.
    assert_eq!(
        ducker_aux_input_state(&source.path),
        1,
        "aux input active at process time"
    );
}

/// White-box evidence for the silence contract: the free bus constructor
/// folds "silent" into `silenceFlags` as the low `channels` bits all set
/// (saturating at the u64 field width) and "live audio" as 0 — the exact
/// mask the RT path stamps onto unconnected auxiliary buses (R-be).
#[test]
fn silence_flags_mask_covers_exactly_the_declared_channels() {
    let mut table = [std::ptr::null_mut::<f32>(); 2];
    let silent = input_bus_entry(table.as_mut_ptr(), 2, true);
    assert_eq!(silent.num_channels, 2);
    assert_eq!(silent.silence_flags, 0b11);
    let live = input_bus_entry(table.as_mut_ptr(), 2, false);
    assert_eq!(live.num_channels, 2);
    assert_eq!(live.silence_flags, 0);
    assert_eq!(silence_mask(1), 1);
    assert_eq!(silence_mask(63), (1u64 << 63) - 1);
    assert_eq!(silence_mask(64), u64::MAX);
    assert_eq!(silence_mask(65), u64::MAX, "saturates at the field width");
    assert_eq!(silence_mask(0), 0, "a channel-free bus is vacuously silent");
}

/// R-al: a plugin refusing to activate an exposed auxiliary input fails the
/// instantiation with a contextual typed error — no silent degradation and
/// no half-initialized state left behind (the same process immediately
/// instantiates the well-behaved gain fixture through the same path).
#[test]
fn vst3_aux_activation_refusal_fails_instantiation_with_context() {
    let source = vst3_variant(
        "A9E8C472573B169DC2E84FA39157B6D8",
        "moiren_test_ducker_aux_refusal.vst3",
    );
    let error = match instantiate(&source, SAMPLE_RATE, BLOCK) {
        Err(error) => error,
        Ok(instance) => panic!(
            "aux activation refusal must fail: {:?}",
            instance.descriptor()
        ),
    };
    let PluginError::Init(message) = &error else {
        panic!("typed Init error expected: {error:?}");
    };
    assert!(
        message.contains("auxiliary input bus 1") && message.contains("Stereo Side Chain"),
        "the error must name the refused bus: {message}"
    );

    // Nothing half-initialized: the gain fixture still instantiates.
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(scanned.failures.is_empty(), "{:?}", scanned.failures);
    let gain = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst3)
        .expect("vst3 gain descriptor scanned")
        .clone();
    let instance = instantiate(&gain, SAMPLE_RATE, BLOCK).expect("gain still instantiates");
    assert_eq!(instance.descriptor().buses, PluginBusLayout::default());
}

/// Negotiation fallback (design 27 §4.2.3): an aux input shipping an empty
/// arrangement is offered the main arrangement once. The accepting variant
/// exposes the bus at its native index with two channels — and the
/// negotiated bus is wired end-to-end: the connected sidechain ducks.
#[test]
fn vst3_empty_aux_arrangement_negotiates_into_an_exposed_bus() {
    let source = vst3_variant(
        "B2F7D583694C27AED3F950B4A268C7E9",
        "moiren_test_ducker_aux_negotiation.vst3",
    );
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst3 instantiate");
    assert_eq!(
        instance.descriptor().buses.aux_inputs,
        vec![PluginAudioBus {
            index: 1,
            name: "Stereo Side Chain".into(),
            channels: 2,
            role: PluginBusRole::Sidechain,
            default_active: true,
        }]
    );
    let side = [1.0f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&side, &side]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.4, "negotiated sidechain ducks");
    }
}

/// The refusing variant keeps its aux input hidden and loads main-only:
/// the layout stays empty and the plugin renders the main signal bit-exact
/// while the inactive second bus slot rides along in the process table.
#[test]
fn vst3_refused_negotiation_loads_main_only() {
    let source = vst3_variant(
        "C308E6947A5D38BFE40A61C5B379D8FA",
        "moiren_test_ducker_no_negotiation.vst3",
    );
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst3 instantiate");
    let buses = &instance.descriptor().buses;
    assert!(
        buses.aux_inputs.is_empty(),
        "no negotiated aux input: {:?}",
        buses.aux_inputs
    );
    // The refusal only hides the input; the tap output is still discovered
    // as metadata (recorded-but-inactive).
    assert_eq!(buses.aux_outputs.len(), 1, "{:?}", buses.aux_outputs);
    let left = [0.25f32, -0.5, 0.75, -1.0];
    let right = [1.0f32, 0.5, -0.25, 0.125];
    let (out_left, out_right) = run_ducker_block(&mut instance);
    for (actual, expected) in out_left.iter().zip(left) {
        assert_eq!(actual.to_bits(), expected.to_bits(), "main-only left");
    }
    for (actual, expected) in out_right.iter().zip(right) {
        assert_eq!(actual.to_bits(), expected.to_bits(), "main-only right");
    }
}

// ---------------------------------------------------------------------------
// CLAP multi-port processing (design 27 §4.2.4, S4a-7): every declared port
// gets a buffer; the sidechain input rides the same R-be rules as the VST3
// auxiliary buses, and the tap output rides a cleared scratch plane.
// ---------------------------------------------------------------------------

/// The CLAP ducker routes the sidechain end-to-end: connected slices duck by
/// the R-ab law (0.8 main / 1.0 side → 0.4, 0.8 / 0.6 → 0.56), an
/// unconnected entry with deliberately nonzero slices passes the main
/// signal through bit-exact (the backend substituted its own zero plane and
/// flagged the port constant), and a missing entry — the engine's pre-S4b
/// shape — does the same.
#[test]
fn clap_sidechain_routes_and_unconnected_renders_silent() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Clap).clone();
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("clap instantiate");

    let full = [1.0f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&full, &full]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.4, "connected full-scale sidechain");
    }
    let quiet = [0.6f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&quiet, &quiet]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.56, "connected partial sidechain");
    }

    // R-be, unconnected with nonzero slices: the caller's buffers must not
    // reach the plugin — the output is the main signal, bit-exact.
    let garbage = [9.0f32; 4];
    let (out_left, out_right) =
        render_ducker(&mut *instance, 0.8, Some(&[&garbage, &garbage]), false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(sample.to_bits(), 0.8f32.to_bits(), "unconnected sidechain");
    }

    // R-be, missing entry (`aux_inputs: &[]`): same silence substitution,
    // same bit-exact passthrough — this is the path real plugins ride from
    // the S4a merge until S4b lands.
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, None, false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(
            sample.to_bits(),
            0.8f32.to_bits(),
            "missing sidechain entry"
        );
    }
}

/// White-box evidence for the constant-mask contract: the free port-entry
/// constructor folds "unconnected" into `constant_mask` as the low
/// `channels` bits all set and "connected" as 0 — the exact hint the RT
/// path stamps onto unconnected auxiliary input ports (R-be). CLAP's field
/// is u64 (official `audio-buffer.h`), so the mask saturates at 64 bits,
/// well past any realistic channel count. The end-to-end path cannot see
/// the mask (the fixture renders "zero slice + mask" and "zero slice + no
/// mask" identically), so this constructor is the evidence.
#[test]
fn constant_mask_hint_covers_exactly_the_declared_channels() {
    let mut table = [std::ptr::null_mut::<f32>(); 2];
    let live = input_port_entry(table.as_mut_ptr(), 2, true);
    assert_eq!(live.channel_count, 2);
    assert_eq!(live.constant_mask, 0, "connected ports carry no hint");
    assert_eq!(live.data32, table.as_mut_ptr());
    assert!(live.data64.is_null());
    let unconnected = input_port_entry(table.as_mut_ptr(), 2, false);
    assert_eq!(unconnected.channel_count, 2);
    assert_eq!(unconnected.constant_mask, 0b11);
    assert_eq!(constant_mask(1), 1);
    assert_eq!(constant_mask(31), (1u64 << 31) - 1);
    assert_eq!(constant_mask(32), u32::MAX as u64);
    assert_eq!(
        constant_mask(33),
        (1u64 << 33) - 1,
        "the mask follows the u64 field width, not 32"
    );
    assert_eq!(constant_mask(63), (1u64 << 63) - 1);
    assert_eq!(constant_mask(64), u64::MAX);
    assert_eq!(constant_mask(65), u64::MAX, "saturates at the field width");
    assert_eq!(
        constant_mask(0),
        0,
        "a channel-free port is vacuously constant"
    );
}

/// The ducker's second output port (`Side Chain Tap`) receives a buffer,
/// per the official process contract that every declared port gets one: a
/// connected sidechain's signal lands in the host's scratch plane, and a
/// following unconnected call finds the plane cleared beforehand. The clear
/// is proven by the frames past the written block: the fixture only ever
/// rewrites the first `frames_count` frames, so only the host's
/// unconditional clear can zero the rest. The poison phase alone can only
/// separate "cleared somewhere" from "never cleared"; what rules out a
/// clear *after* the call is the connected phase's readback of the
/// fixture's tap writes — a clear-after-call implementation would wipe the
/// 1.0 it leaves behind — so that first-phase readback is load-bearing
/// evidence, not a redundant assertion. Evidence runs through the
/// test-only audio-half harness — the public instantiate path returns a
/// trait object and the trait deliberately has no downcast hook.
#[test]
fn clap_aux_output_port_is_fed_a_cleared_scratch_plane() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Clap).clone();
    let mut instance =
        ClapTestInstance::instantiate(&source, SAMPLE_RATE, BLOCK).expect("clap test instantiate");
    let block = BLOCK as usize;

    // Connected full-scale sidechain: the main output ducks and the tap
    // mirrors the sidechain frame-by-frame, one row per channel in one
    // plane sized channels × max-block-frames.
    let full = [1.0f32; 4];
    let (out_left, out_right) = render_ducker(&mut instance, 0.8, Some(&[&full, &full]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.4, "connected sidechain ducks");
    }
    let plane = instance.aux_output_plane(0).expect("tap scratch plane");
    assert_eq!(plane.len(), 2 * block, "channels × max-block-frames");
    for frame in 0..full.len() {
        assert_eq!(
            plane[frame].to_bits(),
            1.0f32.to_bits(),
            "tap ch0 frame {frame}"
        );
        assert_eq!(
            plane[block + frame].to_bits(),
            1.0f32.to_bits(),
            "tap ch1 frame {frame}"
        );
    }

    // Clear-before-call: poison the whole plane, then run an unconnected
    // block (nonzero slices the backend must not read). Every frame comes
    // back zero — frames 0..4 through the fixture's own tap write of its
    // zeroed sidechain view, the rest only through the host's clear. This
    // phase alone would also pass a clear-after-the-call implementation;
    // the connected phase's readback above is what excludes that variant.
    instance.poison_aux_output_plane(0, 7.0);
    let garbage = [9.0f32; 4];
    let (out_left, out_right) =
        render_ducker(&mut instance, 0.8, Some(&[&garbage, &garbage]), false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(sample.to_bits(), 0.8f32.to_bits(), "unconnected sidechain");
    }
    let plane = instance.aux_output_plane(0).expect("tap scratch plane");
    let nonzero = plane
        .iter()
        .filter(|sample| sample.to_bits() != 0.0f32.to_bits())
        .count();
    assert_eq!(nonzero, 0, "scratch plane must be cleared before the call");
}

// ---------------------------------------------------------------------------
// VST2 multi-input processing (design 27 §4.2.5, S4a-8): the pointer table
// spans the effect's full `numInputs`; the main width feeds the first
// `numOutputs` pins and every extra bus rides the same R-be rules, with a
// never-written zero plane standing in for silence (VST2 has no silence
// flags).
// ---------------------------------------------------------------------------

/// The live descriptor carries the main widths and the grouped sidechain
/// bus, and the VST2 ducker routes the sidechain end-to-end: connected
/// slices duck by the R-ab law (0.8 main / 1.0 side → 0.4, 0.8 / 0.6 →
/// 0.56), an unconnected entry with deliberately nonzero slices passes the
/// main signal through bit-exact (the backend substituted its own zero
/// plane — real zeros are the only silence VST2 can express), and a missing
/// entry — the engine's pre-S4b shape — does the same without panicking.
#[test]
fn vst2_sidechain_routes_and_unconnected_renders_silent() {
    let descriptors = scan_ducker();
    let source = scanned_ducker(&descriptors, PluginFormat::Vst2).clone();
    let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst2 instantiate");

    let live = instance.descriptor();
    assert_eq!(live.input_channels, 2, "main width unchanged");
    assert_eq!(live.output_channels, 2);
    assert_ducker_vst2_buses(&live.buses);

    let full = [1.0f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&full, &full]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.4, "connected full-scale sidechain");
    }
    let quiet = [0.6f32; 4];
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, Some(&[&quiet, &quiet]), true);
    for sample in out_left.iter().chain(&out_right) {
        assert_close(*sample, 0.56, "connected partial sidechain");
    }

    // R-be, unconnected with nonzero slices: the caller's buffers must not
    // reach the plugin — the output is the main signal, bit-exact.
    let garbage = [9.0f32; 4];
    let (out_left, out_right) =
        render_ducker(&mut *instance, 0.8, Some(&[&garbage, &garbage]), false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(sample.to_bits(), 0.8f32.to_bits(), "unconnected sidechain");
    }

    // R-be, missing entry (`aux_inputs: &[]`): same zero-plane substitution,
    // same bit-exact passthrough — the path real plugins ride from the S4a
    // merge until S4b lands. The fixture renders null sidechain pins as
    // bit-exact zeros (a real plugin would crash on them), so this
    // assertion also fails an implementation that leaves pointer-table
    // entries null instead of pointing at the zero plane.
    let (out_left, out_right) = render_ducker(&mut *instance, 0.8, None, false);
    for sample in out_left.iter().chain(&out_right) {
        assert_eq!(
            sample.to_bits(),
            0.8f32.to_bits(),
            "missing sidechain entry"
        );
    }
}

/// The gain class declares two inputs against two outputs: the main-pair
/// ruling changes nothing (its main width was already the output width), so
/// discovery leaves the layout at its default empty value and every
/// declared input pin is a main pin.
#[test]
fn vst2_gain_descriptor_has_no_auxiliary_buses() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(scanned.failures.is_empty(), "{:?}", scanned.failures);
    let source = scanned
        .descriptors
        .iter()
        .find(|d| d.format == PluginFormat::Vst2)
        .expect("vst2 descriptor scanned")
        .clone();
    let instance = instantiate(&source, SAMPLE_RATE, BLOCK).expect("vst2 gain instantiate");
    assert_eq!(instance.descriptor().input_channels, 2);
    assert_eq!(instance.descriptor().output_channels, 2);
    assert_eq!(instance.descriptor().buses, PluginBusLayout::default());
}

// ---------------------------------------------------------------------------
// Host-side zero-allocation evidence for the RT contract (S4a-9): the
// counting facility at the top of this file is clamped around the `process`
// call itself, so any heap traffic on the render path — one `Vec` push, one
// format string, one map insert — turns a `(0, 0, 0)` readout nonzero and
// reds the per-block assertion. The counter cannot read falsely zero:
// `allocator_counts_a_deliberate_box_alloc_and_free` proves a tracked region
// can count.
// ---------------------------------------------------------------------------

/// Block lengths varied so a path that dodges allocation only at one
/// particular size cannot pass; 256 is the instantiated max block length,
/// so the largest blocks carve the zero planes at their full row width.
const TRACKED_BLOCKS: [usize; 4] = [1, 7, 64, 256];

/// Renders one `frames`-frame block through `instance` with the counting
/// region clamped around the `process` call itself (the ruled scope: the
/// call plus the host code it synchronously runs on this thread). The
/// caller-side buffers and event slices are built before the region opens —
/// they are test scaffolding, not part of the counted call — and the fixture
/// is a separately compiled cdylib with its own allocator, so plugin-internal
/// allocations are neither visible here nor the host's responsibility.
/// Returns the raw `(allocations, reallocations, deallocations)` triple.
fn render_tracked_block(
    instance: &mut dyn PluginInstance,
    frames: usize,
    main: f32,
    side: Option<(&[&[f32]], bool)>,
    events: &[PluginParamEvent],
) -> (usize, usize, usize) {
    let left = vec![main; frames];
    let right = vec![main; frames];
    let mut out_left = vec![0f32; frames];
    let mut out_right = vec![0f32; frames];
    let inputs = [left.as_slice(), right.as_slice()];
    let mut outputs = [out_left.as_mut_slice(), out_right.as_mut_slice()];
    let aux_storage: Option<[PluginAuxInput; 1]> = side.map(|(channels, connected)| {
        [PluginAuxInput {
            channels,
            connected,
        }]
    });
    let aux_inputs: &[PluginAuxInput] = match &aux_storage {
        Some(storage) => storage.as_slice(),
        None => &[],
    };
    let (result, counts) = track_heap(|| {
        instance.process(
            PluginProcessAudio {
                main_inputs: &inputs,
                main_outputs: &mut outputs,
                aux_inputs,
            },
            events,
        )
    });
    result.expect("tracked process succeeds");
    counts
}

/// The multi-bus render path allocates nothing host-side (design 27 S4a-9):
/// for every backend, a connected sidechain, an unconnected one (zero-plane
/// substitution), and the engine's missing-entry shape (`aux_inputs: &[]`)
/// all read `(0, 0, 0)` per block, at every block length, and parameter
/// events riding the preallocated per-backend queues allocate nothing too.
#[test]
fn process_allocates_nothing_for_the_ducker_in_all_formats() {
    let descriptors = scan_ducker();
    let side_signal = [1.0f32; 256];
    let garbage = [9.0f32; 256];
    for format in [PluginFormat::Vst3, PluginFormat::Clap, PluginFormat::Vst2] {
        let source = scanned_ducker(&descriptors, format).clone();
        let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK)
            .unwrap_or_else(|error| panic!("{format:?} instantiate: {error}"));

        // Connected sidechain: two full-width channels ride the caller's
        // slices.
        for &frames in TRACKED_BLOCKS.iter() {
            let side = [&side_signal[..frames], &side_signal[..frames]];
            let counts =
                render_tracked_block(&mut *instance, frames, 0.8, Some((&side, true)), &[]);
            assert_eq!(
                counts,
                (0, 0, 0),
                "{format:?} connected sidechain, {frames}-frame block"
            );
        }

        // Unconnected (`connected: false`) with deliberately nonzero slices:
        // the zero-plane substitution must not allocate either.
        for &frames in TRACKED_BLOCKS.iter() {
            let side = [&garbage[..frames], &garbage[..frames]];
            let counts =
                render_tracked_block(&mut *instance, frames, 0.8, Some((&side, false)), &[]);
            assert_eq!(
                counts,
                (0, 0, 0),
                "{format:?} unconnected sidechain, {frames}-frame block"
            );
        }

        // Missing entries (`aux_inputs: &[]`, the engine's pre-S4b shape):
        // the backend-owned zero planes serve every aux bus.
        for &frames in TRACKED_BLOCKS.iter() {
            let counts = render_tracked_block(&mut *instance, frames, 0.8, None, &[]);
            assert_eq!(
                counts,
                (0, 0, 0),
                "{format:?} missing sidechain entries, {frames}-frame block"
            );
        }

        // Parameter events flow through the preallocated per-backend queues
        // (arbitrary ids: the fixture exposes no parameters).
        let events = [
            PluginParamEvent {
                parameter: 0,
                value: 0.5,
            },
            PluginParamEvent {
                parameter: 1,
                value: 0.25,
            },
            PluginParamEvent {
                parameter: 2,
                value: 0.75,
            },
        ];
        let counts = render_tracked_block(&mut *instance, 64, 0.8, None, &events);
        assert_eq!(counts, (0, 0, 0), "{format:?} block with parameter events");
    }
}

/// The gain fixture (main bus only, one real parameter) is the "already true
/// today" regression half of the evidence: its renders read `(0, 0, 0)` for
/// every block length and with parameter events flowing.
#[test]
fn process_allocates_nothing_for_the_gain_fixture_in_all_formats() {
    let scanned = scan::scan_directories(&[fixture_dir().to_path_buf()]);
    assert!(scanned.failures.is_empty(), "{:?}", scanned.failures);
    for format in [PluginFormat::Vst3, PluginFormat::Clap, PluginFormat::Vst2] {
        let source = scanned
            .descriptors
            .iter()
            .find(|d| d.format == format)
            .unwrap_or_else(|| panic!("{format:?} gain descriptor scanned"))
            .clone();
        let mut instance = instantiate(&source, SAMPLE_RATE, BLOCK)
            .unwrap_or_else(|error| panic!("{format:?} gain instantiate: {error}"));
        for &frames in TRACKED_BLOCKS.iter() {
            let counts = render_tracked_block(&mut *instance, frames, 0.25, None, &[]);
            assert_eq!(counts, (0, 0, 0), "{format:?} gain, {frames}-frame block");
        }
        // Both events carry the gain parameter's id: the second upsert
        // overwrites the first queue slot instead of claiming a fresh one.
        let events = [
            PluginParamEvent {
                parameter: 0,
                value: 0.5,
            },
            PluginParamEvent {
                parameter: 0,
                value: 0.25,
            },
        ];
        let counts = render_tracked_block(&mut *instance, 64, 0.25, None, &events);
        assert_eq!(
            counts,
            (0, 0, 0),
            "{format:?} gain block with parameter events"
        );
    }
}
