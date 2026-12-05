use crate::win32_raii::Apartment;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Sender},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::*,
        System::Com::{CLSCTX_ALL, CoCreateInstance, IAgileObject, IAgileObject_Impl},
    },
    core::{PCWSTR, implement},
};

/// Owns the lifetime of the control worker's MMDevice subscription.
pub struct CatalogNotifications {
    changed: Arc<AtomicBool>,
    _stop: Sender<()>,
}

impl CatalogNotifications {
    pub fn start() -> std::io::Result<Self> {
        let changed = Arc::new(AtomicBool::new(false));
        let (stop, stopped) = mpsc::channel();
        let flag = changed.clone();
        let thread_guard = moiren_engine::threads::register_thread(
            "moiren-device-notify",
            moiren_engine::threads::ThreadClass::Control,
        );
        std::thread::Builder::new()
            .name("moiren-device-notify".into())
            .spawn(move || {
                thread_guard.enter();
                if let Err(error) = listen(flag, stopped) {
                    log::warn!("MMDevice catalog notifications unavailable: {error}");
                }
            })?;
        Ok(Self {
            changed,
            _stop: stop,
        })
    }

    pub fn take_change(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

fn listen(changed: Arc<AtomicBool>, stopped: mpsc::Receiver<()>) -> windows::core::Result<()> {
    let _apartment = Apartment::new()?;
    // SAFETY: The worker owns an MTA and retains both COM interfaces until
    // the callback has been unregistered on this same thread.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let callback: IMMNotificationClient = Notifications(changed.clone()).into();
        enumerator.RegisterEndpointNotificationCallback(&callback)?;
        // Cover changes between startup enumeration and registration.
        changed.store(true, Ordering::Release);
        let _ = stopped.recv();
        enumerator.UnregisterEndpointNotificationCallback(&callback)
    }
}

#[implement(IMMNotificationClient, IAgileObject)]
struct Notifications(Arc<AtomicBool>);

impl IAgileObject_Impl for Notifications_Impl {}

impl Notifications_Impl {
    fn changed(&self) -> windows::core::Result<()> {
        self.0.store(true, Ordering::Release);
        Ok(())
    }
}

impl IMMNotificationClient_Impl for Notifications_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.changed()
    }

    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows::core::Result<()> {
        self.changed()
    }

    fn OnDefaultDeviceChanged(
        &self,
        _: EDataFlow,
        _: ERole,
        _: &PCWSTR,
    ) -> windows::core::Result<()> {
        self.changed()
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows::core::Result<()> {
        self.changed()
    }
}
