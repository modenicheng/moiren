//! Out-of-process plugin scanner. `ROOT REPORT_PATH` writes the legacy report.
//! `--probe-files MANIFEST REPORT_PATH` reads a JSON array of candidates and
//! writes a JSON array of module results in the same order.

use std::{
    env,
    fs::{File, OpenOptions},
    io::{self, BufReader, BufWriter, Write as _},
    path::{Path, PathBuf},
};

use moiren_plugins::{
    sandbox::{PluginClassOutcome, SandboxFailure, SandboxReport, probe_candidate},
    scan::{PluginCandidate, discover_candidates},
};
use serde::Serialize;

// Kept inside one byte so POSIX and Windows expose the same exit code.
const TEST_CRASH_EXIT_CODE: i32 = 0x5C;

fn main() {
    let mut arguments = env::args_os().skip(1);
    let (Some(first), Some(second)) = (arguments.next(), arguments.next()) else {
        std::process::exit(2);
    };
    let result = if first == "--probe-files" {
        let Some(report) = arguments.next() else {
            std::process::exit(2);
        };
        let heartbeat = arguments.next();
        probe_files(
            Path::new(&second),
            Path::new(&report),
            heartbeat.as_deref().map(Path::new),
        )
    } else {
        scan_root(&PathBuf::from(first), Path::new(&second))
    };
    if let Err(error) = result {
        eprintln!("scanner failed: {error}");
        std::process::exit(3);
    }
}

fn probe_files(manifest: &Path, report: &Path, heartbeat: Option<&Path>) -> io::Result<()> {
    let candidates: Vec<PluginCandidate> =
        serde_json::from_reader(BufReader::new(File::open(manifest)?))?;
    // One byte per finished module resets the parent's per-file deadline.
    let mut heartbeat = heartbeat
        .map(|path| OpenOptions::new().write(true).create_new(true).open(path))
        .transpose()?;
    let mut results = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        test_fault(&candidate.path);
        results.push(probe_candidate(&candidate));
        if let Some(file) = &mut heartbeat {
            file.write_all(b".")?;
        }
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
