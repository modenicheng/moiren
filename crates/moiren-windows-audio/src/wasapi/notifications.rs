//! Endpoint notifications for WASAPI streams: the COM `IMMNotificationClient`
//! object that latches invalidation of the selected endpoint, and the
//! registration that a `WasapiStream` holds for its lifetime.
use super::api;
use moiren_engine::host::{AbsentKind, BackendError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{
            DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IMMDeviceEnumerator,
            IMMNotificationClient, IMMNotificationClient_Impl,
        },
        System::Com::{IAgileObject, IAgileObject_Impl},
    },
    core::{PCWSTR, implement},
};

/// Endpoint notifications are control events, not a PCM-progress watchdog.
/// Callbacks only latch invalidation; the native owner observes it on its
/// existing bounded wait and reports the concrete endpoint state change.
pub(super) struct EndpointNotificationRegistration {
    enumerator: IMMDeviceEnumerator,
    callback: IMMNotificationClient,
    invalidated: Arc<AtomicBool>,
    registered: bool,
}

#[implement(IMMNotificationClient, IAgileObject)]
struct EndpointNotifications {
    endpoint_id: Box<[u16]>,
    invalidated: Arc<AtomicBool>,
}

impl IAgileObject_Impl for EndpointNotifications_Impl {}

impl EndpointNotifications {
    fn matches(&self, endpoint_id: &PCWSTR) -> bool {
        if endpoint_id.0.is_null() {
            return false;
        }
        for (index, expected) in self.endpoint_id.iter().enumerate() {
            // Stop at the callback's terminator so a shorter unrelated ID
            // never causes reads beyond the borrowed string allocation.
            let actual = unsafe { endpoint_id.0.add(index).read() };
            if actual != *expected {
                return false;
            }
            if *expected == 0 {
                return true;
            }
        }
        false
    }

    fn invalidate_if_matching(&self, endpoint_id: &PCWSTR) {
        if self.matches(endpoint_id) {
            self.invalidated.store(true, Ordering::Release);
        }
    }
}

impl IMMNotificationClient_Impl for EndpointNotifications_Impl {
    fn OnDeviceStateChanged(
        &self,
        endpoint_id: &PCWSTR,
        state: DEVICE_STATE,
    ) -> windows::core::Result<()> {
        if state != DEVICE_STATE_ACTIVE {
            self.invalidate_if_matching(endpoint_id);
        }
        Ok(())
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, endpoint_id: &PCWSTR) -> windows::core::Result<()> {
        self.invalidate_if_matching(endpoint_id);
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        Ok(())
    }
}

impl EndpointNotificationRegistration {
    pub(super) fn register(
        enumerator: IMMDeviceEnumerator,
        endpoint_id: &str,
    ) -> Result<Self, BackendError> {
        let invalidated = Arc::new(AtomicBool::new(false));
        let callback: IMMNotificationClient = EndpointNotifications {
            endpoint_id: endpoint_id.encode_utf16().chain([0]).collect(),
            invalidated: invalidated.clone(),
        }
        .into();
        api("RegisterEndpointNotificationCallback", unsafe {
            enumerator.RegisterEndpointNotificationCallback(&callback)
        })?;
        Ok(Self {
            enumerator,
            callback,
            invalidated,
            registered: true,
        })
    }

    pub(super) fn check(&self) -> Result<(), BackendError> {
        if self.invalidated.load(Ordering::Acquire) {
            // The runtime unplug signal: OnDeviceRemoved or a transition away
            // from ACTIVE latched while the stream was running. Absence-class,
            // so the owner degrades the endpoint to a null stream and the
            // absence watch revives the real device on its return.
            Err(BackendError::ResourceAbsent {
                kind: AbsentKind::RemovedOrInactive,
                detail: "selected WASAPI endpoint was removed or became inactive".into(),
            })
        } else {
            Ok(())
        }
    }

    pub(super) fn unregister(&mut self) -> Result<(), BackendError> {
        if self.registered {
            api("UnregisterEndpointNotificationCallback", unsafe {
                self.enumerator
                    .UnregisterEndpointNotificationCallback(&self.callback)
            })?;
            self.registered = false;
        }
        Ok(())
    }
}

impl Drop for EndpointNotificationRegistration {
    fn drop(&mut self) {
        let _ = self.unregister();
    }
}

#[cfg(test)]
mod tests {
    use super::EndpointNotifications;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use windows::core::PCWSTR;

    #[test]
    fn endpoint_notifications_match_only_the_selected_identity() {
        let selected = EndpointNotifications {
            endpoint_id: "selected-endpoint".encode_utf16().chain([0]).collect(),
            invalidated: Arc::new(AtomicBool::new(false)),
        };
        let selected_id: Vec<_> = "selected-endpoint\0".encode_utf16().collect();
        let other_id: Vec<_> = "other-endpoint\0".encode_utf16().collect();
        selected.invalidate_if_matching(&PCWSTR(selected_id.as_ptr()));
        assert!(selected.invalidated.load(Ordering::Acquire));

        selected.invalidated.store(false, Ordering::Release);
        selected.invalidate_if_matching(&PCWSTR(other_id.as_ptr()));
        assert!(!selected.invalidated.load(Ordering::Acquire));
    }

    #[test]
    fn shorter_endpoint_id_stops_comparison_at_its_terminator() {
        let selected = EndpointNotifications {
            endpoint_id: "selected-endpoint".encode_utf16().chain([0]).collect(),
            invalidated: Arc::new(AtomicBool::new(false)),
        };
        let shorter_id: Vec<_> = "selected\0".encode_utf16().collect();
        selected.invalidate_if_matching(&PCWSTR(shorter_id.as_ptr()));
        assert!(!selected.invalidated.load(Ordering::Acquire));
    }

    #[test]
    fn null_endpoint_identity_is_ignored() {
        let selected = EndpointNotifications {
            endpoint_id: "selected-endpoint".encode_utf16().chain([0]).collect(),
            invalidated: Arc::new(AtomicBool::new(false)),
        };
        selected.invalidate_if_matching(&PCWSTR::null());
        assert!(!selected.invalidated.load(Ordering::Acquire));
    }
}
