//! Per-application render policy for the off-RT routing worker. Keep each
//! lease on its creating MTA thread, including explicit restore and Drop.
//! Native calls can block. Policy readback and session observation are separate.

use crate::win32_raii::Process;
use lease::{ChangeError, Lease, Role};
use native::NativePolicy;

mod lease;
mod native;
mod observation;

#[derive(Debug, thiserror::Error)]
pub enum ApplicationRouteError {
    #[error("invalid application routing process identity")]
    InvalidProcess,
    #[error("cannot route the Moiren process")]
    SelfRoute,
    #[error("application routing process identity changed")]
    ProcessIdentityChanged,
    #[error("application routing target exited")]
    TargetExited,
    #[error("the supplied endpoint is not an active render endpoint")]
    InvalidEndpoint,
    #[error("{operation}: {source}")]
    Native {
        operation: &'static str,
        #[source]
        source: windows::core::Error,
    },
    #[error("the {0} render preference changed before the write")]
    PreferenceChanged(&'static str),
    #[error("the {0} render preference did not match the write")]
    WriteNotObserved(&'static str),
    #[error("a live shared render session prevents attribution to a single process")]
    AmbiguousSession,
    #[error("application route restoration failed: {failures:?}")]
    Restore { failures: Vec<Self> },
    #[error("application route apply failed: {apply}; rollback failed: {rollback:?}")]
    ApplyAndRollback {
        #[source]
        apply: Box<Self>,
        rollback: Vec<Self>,
    },
}

impl ApplicationRouteError {
    fn native(operation: &'static str, source: windows::core::Error) -> Self {
        Self::Native { operation, source }
    }
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Console => "console",
            Self::Multimedia => "multimedia",
        }
    }
}

impl From<ChangeError<ApplicationRouteError>> for ApplicationRouteError {
    fn from(error: ChangeError<ApplicationRouteError>) -> Self {
        match error {
            ChangeError::Policy(error) => error,
            ChangeError::PreferenceChanged(role) => Self::PreferenceChanged(role.name()),
            ChangeError::WriteNotObserved(role) => Self::WriteNotObserved(role.name()),
        }
    }
}

/// Reversible lease for the normal Windows per-application output roles.
///
/// The caller supplies the dedicated silent sink's MMDevice ID and serializes
/// leases for the same Windows application identity. The private API takes a
/// PID but Windows can share a persisted preference across app instances.
/// There is no atomic ownership check in this API.
pub struct ApplicationRoute {
    policy: NativePolicy,
    lease: Lease,
    endpoint_id: String,
    active: bool,
}

impl ApplicationRoute {
    /// Set and read back the console and multimedia render preferences for a
    /// verified process. Capture, communications and system defaults are
    /// outside this lease. A successful result confirms persisted preferences.
    pub fn apply(
        pid: u32,
        creation_time_100ns: u64,
        endpoint_id: &str,
    ) -> Result<Self, ApplicationRouteError> {
        use ApplicationRouteError as Error;
        if pid == 0 || creation_time_100ns == 0 {
            return Err(Error::InvalidProcess);
        }
        if pid == std::process::id() {
            return Err(Error::SelfRoute);
        }
        if endpoint_id.trim().is_empty() || endpoint_id.contains('\0') {
            return Err(Error::InvalidEndpoint);
        }
        let target = Process::open(pid).map_err(|e| Error::native("open routing target", e))?;
        if target.identity.creation_time_100ns != creation_time_100ns {
            return Err(Error::ProcessIdentityChanged);
        }
        let policy = NativePolicy::new(target)?;
        let endpoint_id = observation::active_render_id(endpoint_id)?;
        let lease = Lease::snapshot(&policy, native::pack_render_id(&endpoint_id))?;
        let mut route = Self {
            policy,
            lease,
            endpoint_id,
            active: false,
        };
        match route.lease.apply(&route.policy) {
            Ok(()) => {
                route.active = true;
                Ok(route)
            }
            Err(error) => {
                let apply = Error::from(error);
                let rollback = route.restore_pending();
                if rollback.is_empty() {
                    Err(apply)
                } else {
                    // Drop gives the still-pending roles one final attempt.
                    Err(Error::ApplyAndRollback {
                        apply: Box::new(apply),
                        rollback,
                    })
                }
            }
        }
    }

    /// Restore each changed preference if its current value still matches the
    /// leased value. Failed roles are retained for retry. An exited target
    /// cannot safely be addressed through this PID-based ABI.
    pub fn restore(&mut self) -> Result<(), ApplicationRouteError> {
        self.active = false;
        let failures = self.restore_pending();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(ApplicationRouteError::Restore { failures })
        }
    }

    /// Takes a point-in-time observation of live render sessions for the
    /// selected PID. `true` requires an active session on the sink, no
    /// non-expired session for that PID on another active render endpoint,
    /// and intact persisted preferences. `false` means movement is unconfirmed.
    /// Native failures and ambiguous off-sink sessions return an error.
    /// This does not attribute sessions to descendants or measure audio.
    pub fn is_observed(&self) -> Result<bool, ApplicationRouteError> {
        if !self.active {
            return Ok(false);
        }
        self.policy.ensure_alive()?;
        if !observation::on_sink(self.policy.pid(), &self.endpoint_id)? {
            return Ok(false);
        }
        for role in Role::ALL {
            if !self.lease.matches(&self.policy, role)? {
                return Ok(false);
            }
        }
        self.policy.ensure_alive()?;
        Ok(true)
    }

    fn restore_pending(&mut self) -> Vec<ApplicationRouteError> {
        self.lease
            .restore(&self.policy)
            .into_iter()
            .map(Into::into)
            .collect()
    }
}

impl Drop for ApplicationRoute {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            log::warn!(target: "moiren::audio::application_route", "{error}");
        }
    }
}
