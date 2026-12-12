//! Control-side export intent and lifecycle observations. No driver is opened here.
use std::collections::{BTreeMap, BTreeSet};

use moiren_engine::node::VirtualEndpointId;

mod display_name;
mod reconcile;
pub(crate) mod runtime;
pub use display_name::display_name_matches;
pub use reconcile::*;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

// The portable export intent domain (directions, intents, authorizations and
// their validators) moved to moiren-app-model; these re-exports keep the
// `crate::service::` and `super::` paths stable for the service and the UI.
pub use moiren_app_model::{
    ExportAuthorization, ExportDirection, ExportIntent, MAX_EXPORTS,
    validate_export_authorizations, validate_export_name_channels, validate_exports,
};

#[derive(Default)]
pub struct ExportService {
    pub(super) available: bool,
    microphone_unavailable: bool,
    default_unsupported: bool,
    /// The adapter can change a present endpoint's display name without
    /// replacing the Windows device instance.
    rename_in_place: bool,
    pub(super) authorizations: BTreeMap<VirtualEndpointId, bool>,
    pub(super) observations: BTreeMap<VirtualEndpointId, ExportObservation>,
    pub(super) windows_names: BTreeMap<VirtualEndpointId, WindowsEndpointNameObservation>,
    issues: BTreeMap<VirtualEndpointId, ExportIssue>,
    retry: BTreeSet<VirtualEndpointId>,
    /// Probe-only observations, never consulted for native action authority.
    #[cfg(feature = "vad-integration-probe")]
    pub(super) native_stamps: BTreeMap<VirtualEndpointId, [u64; 5]>,
    /// Content token for the snapshot publisher: bumped by every mutation
    /// that can change the statuses/reconcile projections. The service loop
    /// compares this instead of rebuilding those projections every round,
    /// so each mutating path here and in `runtime` must keep its bump in
    /// step with the writes it performs.
    state_epoch: u64,
}

impl ExportService {
    pub(super) fn request_retry(&mut self, id: VirtualEndpointId) {
        if self.issues.get(&id).is_some_and(|issue| issue.retryable()) && self.retry.insert(id) {
            self.mark_changed();
        }
    }

    pub(super) fn usbip_lifecycle(&self) -> bool {
        self.default_unsupported
    }

    fn supports(&self, direction: ExportDirection) -> bool {
        self.available && (direction != ExportDirection::Microphone || !self.microphone_unavailable)
    }

    fn set_microphone_available(&mut self, available: bool) {
        if self.microphone_unavailable == available {
            self.microphone_unavailable = !available;
            self.mark_changed();
        }
    }

    fn set_default_eligibility(&mut self, available: bool) {
        if self.default_unsupported == available {
            self.default_unsupported = !available;
            self.mark_changed();
        }
    }

    fn set_rename_in_place(&mut self, in_place: bool) {
        if self.rename_in_place != in_place {
            self.rename_in_place = in_place;
            self.mark_changed();
        }
    }

    pub(super) fn effective_default_eligibility(&self, intent: &ExportIntent) -> bool {
        !self.default_unsupported && self.allow_default(intent.endpoint_id)
    }
    /// Content token advanced by every statuses/reconcile input mutation.
    pub(super) fn state_epoch(&self) -> u64 {
        self.state_epoch
    }
    fn mark_changed(&mut self) {
        self.state_epoch = self.state_epoch.wrapping_add(1);
    }

    pub fn set_authorizations(&mut self, values: &[ExportAuthorization]) -> Result<(), String> {
        validate_export_authorizations(values)?;
        let authorizations = values
            .iter()
            .map(|value| (value.endpoint_id, value.allow_default))
            .collect::<BTreeMap<_, _>>();
        if authorizations != self.authorizations {
            self.authorizations = authorizations;
            self.mark_changed();
        }
        Ok(())
    }

    pub fn allow_default(&self, id: VirtualEndpointId) -> bool {
        self.authorizations.get(&id).copied().unwrap_or(false)
    }

    /// Only a real lifecycle adapter may report availability and observations.
    /// Enabling a project export never calls this method or grants default use.
    pub fn set_available(&mut self, available: bool) {
        // The retirement below is idempotent, so an unchanged value is a
        // no-op and must not churn the content token.
        if self.available == available {
            return;
        }
        if !available {
            #[cfg(feature = "vad-integration-probe")]
            if !self.native_stamps.is_empty() {
                self.native_stamps.clear();
                self.mark_changed();
            }
            for observation in self.observations.values_mut() {
                // Keep actual resource/gate observations until the adapter
                // closes them, but recovery must establish fresh admission.
                if observation.active_revision.is_some() {
                    observation.active_revision = None;
                }
            }
        }
        self.available = available;
        // One token advance covers the availability flip (which already
        // changes every projected resource state) and any retirement above.
        self.mark_changed();
    }

    pub fn observe(&mut self, observation: ExportObservation) -> Result<(), String> {
        observation.intent.validate()?;
        if !self.available || observation.generation == 0 {
            return Err(
                "virtual export lifecycle adapter is unavailable or generation is zero".into(),
            );
        }
        if self
            .observations
            .get(&observation.intent.endpoint_id)
            .is_some_and(|old| observation.generation <= old.generation)
        {
            return Err("stale virtual export lifecycle observation".into());
        }
        if (observation.active_revision.is_some()
            && observation.resource != ExportResourceState::Present)
            || (observation.gate_open
                && matches!(
                    observation.resource,
                    ExportResourceState::Absent | ExportResourceState::Unavailable
                ))
        {
            return Err(
                "export activity or gate observation contradicts its resource state".into(),
            );
        }
        // A newer unstamped observation must not inherit a previous raw stamp.
        #[cfg(feature = "vad-integration-probe")]
        {
            if self
                .native_stamps
                .remove(&observation.intent.endpoint_id)
                .is_some()
            {
                self.mark_changed();
            }
        }
        self.observations
            .insert(observation.intent.endpoint_id, observation);
        // The insert always lands: stale generations are rejected above, so
        // this observation carries new content.
        self.mark_changed();
        Ok(())
    }
}
