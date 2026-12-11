//! Scanner subprocess entry shared by the desktop app and the standalone binary.

use std::{
    env,
    ffi::OsString,
    fs::{File, OpenOptions},
    io::{self, BufReader, BufWriter, Write as _},
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::{
    sandbox::{ScannerFailure, probe_candidate},
    scan::PluginCandidate,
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

/// The exit code of a diagnosed scanner failure. The child persists a
/// [`ScannerFailure`] record in the report path before exiting, and the
/// parent maps this code to [`crate::sandbox::SandboxError::Failed`] instead
/// of a crash. Exit 3 keeps its reserved crash-mapping meaning and is no
/// longer emitted by this protocol.
pub const EXPECTED_FAILURE_EXIT_CODE: i32 = 4;

/// The parsed `--probe-files` arguments of one scanner invocation.
struct ProbeRequest {
    manifest: PathBuf,
    report: PathBuf,
    heartbeat: Option<PathBuf>,
}

impl ProbeRequest {
    /// `None` is a usage error: the mode argument, the manifest and the
    /// report path are required; the heartbeat path is optional.
    fn parse(mut arguments: impl Iterator<Item = OsString>) -> Option<Self> {
        let mode = arguments.next()?;
        if mode != "--probe-files" {
            return None;
        }
        let manifest = arguments.next()?.into();
        let report = arguments.next()?.into();
        Some(Self {
            manifest,
            report,
            heartbeat: arguments.next().map(Into::into),
        })
    }

    /// Persist the failure reason where the parent reads it, then exit with
    /// the dedicated expected-failure code. Writing the record is
    /// best-effort: a lost diagnostic still exits non-zero.
    fn fail(&self, reason: String) -> i32 {
        let _ = write_report(&self.report, &ScannerFailure { error: reason });
        EXPECTED_FAILURE_EXIT_CODE
    }
}

/// Runs the scanner CLI after the executable name and any host mode argument.
/// Call only in a scanner subprocess because probing executes plugin code;
/// hosts launch it through [`crate::sandbox::ScannerInvocation`]. The only
/// mode is `--probe-files MANIFEST REPORT_PATH [HEARTBEAT_PATH]`, which
/// probes the candidates from the JSON manifest. A diagnosed failure writes
/// a [`ScannerFailure`] record to `REPORT_PATH` and exits with
/// [`EXPECTED_FAILURE_EXIT_CODE`]; 0 means the report was written, 2 a usage
/// error, and any other exit a crash the child did not report on.
pub fn run(arguments: impl Iterator<Item = OsString>) -> i32 {
    // Parse before COM initialization so a startup failure can still persist
    // its diagnostic in the report path.
    let Some(request) = ProbeRequest::parse(arguments) else {
        return 2;
    };
    #[cfg(windows)]
    let _sta = match apartment::StaGuard::initialize() {
        Ok(guard) => guard,
        Err(error) => {
            eprintln!("scanner COM initialization failed: {error}");
            return request.fail(error.to_string());
        }
    };
    if let Err(error) = probe_files(
        &request.manifest,
        &request.report,
        request.heartbeat.as_deref().map(Path::new),
    ) {
        eprintln!("scanner failed: {error}");
        return request.fail(error.to_string());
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

fn write_report(path: &Path, report: &impl Serialize) -> io::Result<()> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    serde_json::to_writer(&mut writer, report)?;
    writer.flush()
}

/// Test-only injection point for the sandbox crash/hang isolation tests in
/// `tests/sandbox.rs`. A hook fires only when its env value equals the
/// scanned path exactly, so any other value stays inert.
/// `MOIREN_SCANNER_TEST_HANG` parks the thread forever (parent kills on
/// timeout); `MOIREN_SCANNER_TEST_CRASH` exits with [`TEST_CRASH_EXIT_CODE`].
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
