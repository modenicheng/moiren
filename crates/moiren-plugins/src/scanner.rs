//! Scanner subprocess entry shared by the desktop app and the standalone binary.

use std::{
    env,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, BufReader, BufWriter, Write as _},
    path::Path,
};

use serde::Serialize;

use crate::{
    sandbox::{PluginClassOutcome, SandboxFailure, SandboxReport, probe_candidate},
    scan::{PluginCandidate, discover_candidates},
};

/// The desktop executable dispatches this first argument before app startup.
pub const HOST_MODE_ARG: &str = "--internal-plugin-scanner";

#[cfg(windows)]
mod apartment {
    use std::io;

    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut std::ffi::c_void, coinit: u32) -> i32;
        fn CoUninitialize();
    }

    pub struct StaGuard;

    impl StaGuard {
        pub fn initialize() -> io::Result<Self> {
            // SAFETY: The scanner process enters this once on its main thread;
            // COM accepts a null reserved pointer and the STA flag is valid.
            let result = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
            if result == S_OK || result == S_FALSE {
                Ok(Self)
            } else {
                let message = if result == RPC_E_CHANGED_MODE {
                    "scanner thread already has a different COM apartment"
                } else {
                    "CoInitializeEx failed"
                };
                Err(io::Error::other(format!(
                    "{message} (HRESULT 0x{:08X})",
                    result as u32
                )))
            }
        }
    }

    impl Drop for StaGuard {
        fn drop(&mut self) {
            // SAFETY: This guard exists only after a successful initialization,
            // on the same scanner thread that must balance it.
            unsafe { CoUninitialize() };
        }
    }
}

// Kept inside one byte so POSIX and Windows expose the same exit code.
const TEST_CRASH_EXIT_CODE: i32 = 0x5C;

/// Runs the scanner CLI after the executable name and any host mode argument.
/// Call only in a scanner subprocess because probing executes plugin code.
/// `ROOT REPORT_PATH` writes the legacy report. `--probe-files MANIFEST
/// REPORT_PATH [HEARTBEAT_PATH]` probes the candidates from the JSON manifest.
pub fn run(arguments: impl Iterator<Item = OsString>) -> i32 {
    #[cfg(windows)]
    let _sta = match apartment::StaGuard::initialize() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("scanner COM initialization failed: {error}");
            return 3;
        }
    };
    run_initialized(arguments)
}

fn run_initialized(mut arguments: impl Iterator<Item = OsString>) -> i32 {
    let (Some(first), Some(second)) = (arguments.next(), arguments.next()) else {
        return 2;
    };
    let result = if first == "--probe-files" {
        let Some(report) = arguments.next() else {
            return 2;
        };
        let heartbeat = arguments.next();
        probe_files(
            Path::new(&second),
            Path::new(&report),
            heartbeat.as_deref().map(Path::new),
        )
    } else {
        scan_root(Path::new(&first), Path::new(&second))
    };
    if let Err(error) = result {
        eprintln!("scanner failed: {error}");
        return 3;
    }
    0
}

fn probe_files(manifest: &Path, report: &Path, heartbeat: Option<&Path>) -> io::Result<()> {
    let candidates: Vec<PluginCandidate> =
        serde_json::from_reader(BufReader::new(File::open(manifest)?))?;
    // Each byte starts the next module. The final byte marks report writing.
    let mut heartbeat = heartbeat
        .map(|path| OpenOptions::new().write(true).create_new(true).open(path))
        .transpose()?;
    let mut results = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        if let Some(file) = &mut heartbeat {
            file.write_all(b".")?;
        }
        test_fault(&candidate.path);
        results.push(probe_candidate(&candidate));
    }
    if let Some(file) = &mut heartbeat {
        file.write_all(b".")?;
    }
    write_report(report, &results)
}

fn scan_root(root: &Path, report_path: &Path) -> io::Result<()> {
    test_fault(root);
    let mut report = SandboxReport::default();
    for candidate in discover_candidates(&[root.to_path_buf()], true) {
        let result = probe_candidate(&candidate);
        for outcome in result.classes {
            match outcome {
                PluginClassOutcome::Usable(descriptor) => report.descriptors.push(descriptor),
                PluginClassOutcome::Unsupported { identity, reason } => {
                    report.failures.push(SandboxFailure {
                        path: identity.module,
                        reason: format!(
                            "{} {} could not be instantiated: {reason}",
                            identity.format.label(),
                            identity.name
                        ),
                    })
                }
                PluginClassOutcome::ProbeFailed { identity, kind } => {
                    let reason = if identity.class_id.is_some() {
                        format!(
                            "{} {} could not be instantiated: {kind}",
                            identity.format.label(),
                            identity.name
                        )
                    } else {
                        kind.to_string()
                    };
                    report.failures.push(SandboxFailure {
                        path: identity.module,
                        reason,
                    });
                }
            }
        }
    }
    write_report(report_path, &report)
}

fn write_report(path: &Path, report: &impl Serialize) -> io::Result<()> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, report)?;
    writer.flush()
}

fn test_fault(path: &Path) {
    if env::var_os("MOIREN_SCANNER_TEST_HANG").is_some_and(|hook| hook == path) {
        loop {
            std::thread::park();
        }
    }
    if env::var_os("MOIREN_SCANNER_TEST_CRASH").is_some_and(|hook| hook == path) {
        std::process::exit(TEST_CRASH_EXIT_CODE);
    }
}
