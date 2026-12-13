//! Scanner selection for the app service and its embedders.

use std::{io, sync::OnceLock};

use moiren_plugins::sandbox::{DEFAULT_ROOT_TIMEOUT, SandboxConfig, ScannerInvocation};

static DESKTOP_SCANNER: OnceLock<io::Result<ScannerInvocation>> = OnceLock::new();

/// Register the desktop binary before starting the app service. Library
/// callers may run in an executable that cannot dispatch the scanner CLI.
pub fn use_current_executable() {
    DESKTOP_SCANNER.get_or_init(|| {
        std::env::current_exe().map(|path| ScannerInvocation::hosted(path, DEFAULT_ROOT_TIMEOUT))
    });
}

pub(crate) fn invocation() -> io::Result<ScannerInvocation> {
    match DESKTOP_SCANNER.get() {
        Some(Ok(scanner)) => Ok(scanner.clone()),
        Some(Err(error)) => Err(io::Error::new(error.kind(), error.to_string())),
        None => SandboxConfig::discover().map(ScannerInvocation::from),
    }
}
