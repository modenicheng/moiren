//! `vad-integration-probe` observation stamps: read-only diagnostic evidence
//! attached to published export statuses. Nothing here grants readiness or
//! gate authority or feeds reconciliation.

use super::runtime::NativeObservation;
use super::*;
#[cfg(windows)]
use crate::service::ManagedDriver;

impl ExportService {
    /// Drop every remembered stamp, bumping the content token only when a
    /// stamp was actually cleared.
    pub(super) fn clear_native_stamps(&mut self) {
        if !self.native_stamps.is_empty() {
            self.native_stamps.clear();
            self.mark_changed();
        }
    }

    /// A newer unstamped observation must not inherit a previous raw stamp.
    pub(super) fn forget_native_stamp(&mut self, id: VirtualEndpointId) {
        if self.native_stamps.remove(&id).is_some() {
            self.mark_changed();
        }
    }

    /// Latest accepted probe stamp for an endpoint, if any.
    pub(super) fn status_native_stamp(&self, id: VirtualEndpointId) -> Option<[u64; 5]> {
        self.native_stamps.get(&id).copied()
    }

    /// Record one observation's filtered stamp; write and bump the content
    /// token only when the value changes.
    pub(super) fn record_native_stamp(&mut self, id: VirtualEndpointId, stamp: Option<[u64; 5]>) {
        if let Some(stamp) = stamp
            && self.native_stamps.get(&id) != Some(&stamp)
        {
            self.native_stamps.insert(id, stamp);
            self.mark_changed();
        }
    }
}

/// The stamp an observation is allowed to publish: no error, no issue and not
/// unavailable, with a nonzero session generation.
pub(super) fn admitted_native_stamp(native: &NativeObservation) -> Option<[u64; 5]> {
    native.snapshot.filter(|_| {
        native.error.is_none()
            && native.resource != ExportResourceState::Unavailable
            && native.issue.is_none()
            && native.snapshot.is_some_and(|stamp| stamp[1] != 0)
    })
}

#[cfg(windows)]
impl ManagedDriver {
    /// Exercise the native driver ABI on both directions, not USB/IP.
    pub fn windows_for_native_vad_probe() -> Self {
        Self::windows_with_playback(false)
    }
}
