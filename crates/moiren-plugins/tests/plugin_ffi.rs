//! End-to-end FFI tests against the self-built gain fixture: one cdylib
//! exporting `clap_entry`, `VSTPluginMain` and `GetPluginFactory`. The
//! fixture is an independent ABI transcription, so a passing suite means
//! both sides agree byte-for-byte on every struct layout and vtable order.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use libloading::Library;
use moiren_plugins::{
    EditorHostCallbacks, EditorSize, PluginInstance, PluginProcessAudio, RawWindowHandle,
    instantiate, instantiate_split, scan,
    spec::{PluginBusLayout, PluginDescriptor, PluginFormat, PluginParamEvent},
};

const SAMPLE_RATE: f64 = 48_000.0;
const BLOCK: u32 = 256;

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
