//! Process-liveness probe for the startup sweep of crashed atomic-write
//! temp files. The portable cleanup in `moiren-project` takes this as a
//! predicate; only this module touches the platform API.
//!
//! Conservative by construction: anything uncertain (access denied, a
//! probe error other than "no such PID", a non-Windows build without a
//! process API) counts as running, so a temp file a live writer still owns
//! is never swept.

/// Whether `pid` names a process that is still running. The current process
/// is always running.
pub(super) fn is_running(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        windows::is_running(pid)
    }
    #[cfg(not(windows))]
    {
        // No portable process probe is available here; stay conservative
        // and treat the PID as alive.
        let _ = pid;
        true
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use windows::Win32::{
        Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, STILL_ACTIVE},
        System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    };

    pub(super) fn is_running(pid: u32) -> bool {
        if pid == 0 {
            // PID 0 is the idle process: never a Moiren writer.
            return false;
        }
        // SAFETY: `OpenProcess` takes a PID and an access mask and returns
        // an owned handle (or an error); it dereferences no caller memory.
        // The handle is closed below before returning on every path that
        // opened one.
        let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(handle) => handle,
            Err(error) if error.code() == ERROR_INVALID_PARAMETER.to_hresult() => {
                // No process with this PID exists: its writer is dead.
                return false;
            }
            Err(_) => {
                // Access denied and any other failure: the PID may well be
                // a live protected process. Never sweep on uncertainty.
                return true;
            }
        };
        let mut exit_code = 0u32;
        // SAFETY: `handle` was returned by `OpenProcess` above and is still
        // open here; `exit_code` is a valid writable `u32` for the call.
        let queried = unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_ok();
        // SAFETY: the handle came from `OpenProcess` and is not used again.
        let _ = unsafe { CloseHandle(handle) };
        if !queried {
            return true;
        }
        exit_code == STILL_ACTIVE.0 as u32
    }
}

#[cfg(test)]
mod tests {
    use super::is_running;

    #[test]
    fn the_current_process_is_always_running() {
        assert!(is_running(std::process::id()));
    }

    #[cfg(windows)]
    #[test]
    fn a_pid_with_no_process_is_not_running() {
        // 0xFFFFFFFF is not a valid process id on Windows: `OpenProcess`
        // rejects it with `ERROR_INVALID_PARAMETER`.
        assert!(!is_running(u32::MAX));
    }
}
