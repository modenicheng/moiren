//! Per-application render policy for the off-RT routing worker. Keep each
//! lease on its creating MTA thread, including explicit restore and Drop.
//! Native calls can block. Policy readback and session observation are separate.

use crate::win32_raii::Process;
use lease::{ChangeError, Lease, Role};
use native::NativePolicy;

const LOG_TARGET: &str = "moiren::audio::application_route";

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
    #[error("could not {operation} the {role} app render override: {source}")]
    RolePolicy {
        operation: &'static str,
        role: &'static str,
        #[source]
        source: Box<Self>,
    },
    #[error("could not verify {role} app render restoration: {read}; setter error: {write:?}")]
    RestoreReadback {
        role: &'static str,
        write: Option<Box<Self>>,
        #[source]
        read: Box<Self>,
    },
    #[error("a live shared render session prevents attribution to a single process")]
    AmbiguousSession,
    #[error("application route restoration failed: {failures:?}")]
    Restore { failures: Vec<Self> },
}

impl ApplicationRouteError {
    fn native(operation: &'static str, source: windows::core::Error) -> Self {
        Self::Native { operation, source }
    }

    pub fn target_exited(&self) -> bool {
        match self {
            Self::TargetExited => true,
            Self::RolePolicy { source, .. } => source.target_exited(),
            _ => false,
        }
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
            ChangeError::Read(role, error) => Self::RolePolicy {
                operation: "read",
                role: role.name(),
                source: Box::new(error),
            },
            ChangeError::Write(role, error) => Self::RolePolicy {
                operation: "write",
                role: role.name(),
                source: Box::new(error),
            },
            ChangeError::PreferenceChanged(role) => Self::PreferenceChanged(role.name()),
            ChangeError::WriteNotObserved(role) => Self::WriteNotObserved(role.name()),
            ChangeError::RestoreReadback { role, write, read } => Self::RestoreReadback {
                role: role.name(),
                write: write.map(Box::new),
                read: Box::new(read),
            },
        }
    }
}

pub struct ApplyFailure {
    pub apply: ApplicationRouteError,
    /// The worker must keep this lease and retry; it is not an active route.
    pub recovery: Option<Box<ApplicationRoute>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteObservation {
    OnSink,
    AwaitingSession,
    PreferenceChanged(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOutcome {
    Resolved,
    TargetExited,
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
    ) -> Result<Self, ApplyFailure> {
        let mut route =
            Self::prepare(pid, creation_time_100ns, endpoint_id).map_err(|apply| ApplyFailure {
                apply,
                recovery: None,
            })?;
        match route.lease.apply(&route.policy) {
            Ok(()) => {
                route.active = true;
                Ok(route)
            }
            Err(error) => {
                let has_debt = route.lease.pending_roles().next().is_some();
                Err(ApplyFailure {
                    apply: error.into(),
                    recovery: has_debt.then(|| Box::new(route)),
                })
            }
        }
    }

    fn prepare(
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
        Ok(Self {
            policy,
            lease,
            endpoint_id,
            active: false,
        })
    }

    /// Restore each changed preference if its current value still matches the
    /// leased value. Failed roles are retained for retry. An exited target
    /// cannot safely be addressed through this PID-based ABI.
    pub fn restore(&mut self) -> Result<RestoreOutcome, ApplicationRouteError> {
        self.active = false;
        if self.lease.pending_roles().next().is_none() {
            return Ok(RestoreOutcome::Resolved);
        }
        let pid = self.policy.pid();
        let failures = self.lease.restore(&self.policy, |role, outcome| {
            log::info!(target: LOG_TARGET, "PID {pid} {} render override: {outcome:?}", role.name());
        });
        if failures.is_empty() {
            Ok(RestoreOutcome::Resolved)
        } else if matches!(
            self.policy.ensure_alive(),
            Err(ApplicationRouteError::TargetExited)
        ) {
            let pending: Vec<_> = self.lease.pending_roles().map(Role::name).collect();
            log::warn!(target: LOG_TARGET, "PID {pid} exited with unresolved app render overrides: {pending:?}; refusing to address another process");
            self.lease.abandon();
            Ok(RestoreOutcome::TargetExited)
        } else {
            Err(ApplicationRouteError::Restore {
                failures: failures.into_iter().map(Into::into).collect(),
            })
        }
    }

    /// Takes a point-in-time observation of live render sessions for the
    /// selected PID. `OnSink` requires an active session on the sink, no
    /// non-expired session for that PID on another active render endpoint,
    /// and intact persisted preferences.
    /// Native failures and ambiguous off-sink sessions return an error.
    /// This does not attribute sessions to descendants or measure audio.
    pub fn observe(&self) -> Result<RouteObservation, ApplicationRouteError> {
        if !self.active {
            return Ok(RouteObservation::AwaitingSession);
        }
        self.policy.ensure_alive()?;
        for role in Role::ALL {
            if !self.lease.matches(&self.policy, role)? {
                return Ok(RouteObservation::PreferenceChanged(role.name()));
            }
        }
        let on_sink = observation::on_sink(self.policy.pid(), &self.endpoint_id);
        self.policy.ensure_alive()?;
        Ok(if on_sink? {
            RouteObservation::OnSink
        } else {
            RouteObservation::AwaitingSession
        })
    }
}

impl Drop for ApplicationRoute {
    fn drop(&mut self) {
        if let Err(error) = self.restore() {
            log::warn!(target: LOG_TARGET, "PID {}: final restore attempt failed: {error}", self.policy.pid());
        }
    }
}
