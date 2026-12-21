//! Creation owns callback storage until SwDeviceClose has joined callbacks.
use super::{ENUMERATOR, unexpected};
use crate::win32_raii::OwnedHandle;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Devices::Enumeration::Pnp::{
            HSWDEVICE, SW_DEVICE_CREATE_INFO, SWDeviceCapabilitiesDriverRequired,
            SWDeviceCapabilitiesNoDisplayInUI, SWDeviceCapabilitiesRemovable,
            SWDeviceCapabilitiesSilentInstall, SwDeviceClose, SwDeviceCreate,
        },
        Foundation::WAIT_OBJECT_0,
        System::Threading::{SetEvent, WaitForSingleObject},
    },
    core::{HRESULT, HSTRING, PCWSTR, Result, w},
};

#[derive(Clone)]
pub(super) struct Completion {
    pub(super) result: HRESULT,
    pub(super) id: Option<String>,
}
struct Context {
    event: OwnedHandle,
    completion: Mutex<Option<Completion>>,
    panicked: AtomicBool,
}
// SAFETY: Registered only as the SW_DEVICE_CREATE_CALLBACK for a
// SwDeviceCreate whose pContext points to a live Box<Context>; SwDeviceClose
// drains all callbacks before that box is freed. The OS may call this on an
// arbitrary pool thread, so the body touches only Context's mutex, atomics and
// process-wide event handle, and checks the optional pointers before use.
unsafe extern "system" fn completed(
    _: HSWDEVICE,
    result: HRESULT,
    context: *const c_void,
    id: PCWSTR,
) {
    if context.is_null() {
        return;
    }
    // The box stays alive through SwDeviceClose, which joins late callbacks.
    // SAFETY: The callback contract supplies the non-null pContext originally
    // passed to SwDeviceCreate (null was checked above); `Created` keeps its
    // heap Box<Context> in place until SwDeviceClose has drained callbacks.
    let context = unsafe { &*context.cast::<Context>() };
    if catch_unwind(AssertUnwindSafe(|| {
        let id = if id.is_null() {
            None
        } else {
            // SAFETY: The callback contract makes a non-null pszDeviceInstanceId
            // a valid NUL-terminated UTF-16 string for this callback call.
            unsafe { id.to_string().ok() }
        };
        *context.completion.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Completion { result, id });
    }))
    .is_err()
    {
        context.panicked.store(true, Ordering::Release);
    }
    // SAFETY: `context.event.0` is an open OwnedHandle event; Context stays
    // alive until SwDeviceClose drains callbacks, and Win32 event handles may be
    // signaled from the callback's OS pool thread.
    let _ = unsafe { SetEvent(context.event.0) };
}

struct SwLease(Option<HSWDEVICE>);
impl SwLease {
    fn close(&mut self) {
        if let Some(handle) = self.0.take() {
            // SAFETY: the Option is taken once, so this is the single
            // SwDeviceClose for a live handle returned by SwDeviceCreate.
            unsafe { SwDeviceClose(handle) };
        }
    }
}
impl Drop for SwLease {
    fn drop(&mut self) {
        self.close();
    }
}
pub(super) struct Created {
    // Struct fields drop in declaration order: close/join before freeing context.
    lease: SwLease,
    context: Box<Context>,
}
impl Created {
    pub(super) fn handle(&self) -> Result<HSWDEVICE> {
        self.lease.0.ok_or_else(unexpected)
    }

    pub(super) fn close(&mut self) {
        self.lease.close();
    }

    pub(super) fn completion(&self) -> Option<Completion> {
        // SwDeviceClose joins callbacks before the owner reads late completion.
        self.context
            .completion
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn wait(&self) -> Result<Completion> {
        // SAFETY: WaitForSingleObject reads the live auto-reset event handle
        // stored in self.context; self keeps the Context (and handle) alive for
        // the duration of this wait.
        if unsafe { WaitForSingleObject(self.context.event.0, 5_000) } != WAIT_OBJECT_0 {
            return Err(windows::core::Error::from_hresult(HRESULT::from_win32(
                1460,
            )));
        }
        if self.context.panicked.load(Ordering::Acquire) {
            return Err(unexpected());
        }
        self.completion().ok_or_else(unexpected)
    }
}

pub(super) fn create(instance: &str, driver_required: bool) -> Result<Created> {
    let context = Box::new(Context {
        event: OwnedHandle::event()?,
        completion: Mutex::new(None),
        panicked: AtomicBool::new(false),
    });
    let instance = HSTRING::from(instance);
    let info = SW_DEVICE_CREATE_INFO {
        cbSize: size_of::<SW_DEVICE_CREATE_INFO>() as u32,
        pszInstanceId: PCWSTR(instance.as_ptr()),
        // No installed audio package matches this W00-only hardware identity.
        pszzHardwareIds: w!("Moiren\\W00NoDriver\0"),
        pszzCompatibleIds: w!("Moiren\\W00Probe\0"),
        CapabilityFlags: (SWDeviceCapabilitiesRemovable.0
            | SWDeviceCapabilitiesSilentInstall.0
            | SWDeviceCapabilitiesNoDisplayInUI.0
            | if driver_required {
                SWDeviceCapabilitiesDriverRequired.0
            } else {
                0
            }) as u32,
        pszDeviceDescription: w!("Moiren W00 temporary lifecycle probe - no audio driver"),
        ..Default::default()
    };
    // SAFETY: `info`, its instance HSTRING and the temporary enumerator HSTRING
    // all outlive the SwDeviceCreate call, and `context`'s Box allocation stays
    // fixed and alive through the call and afterwards inside `Created`. The
    // returned handle carries the callback registration until SwDeviceClose
    // drains callbacks; a failed call leaves no callback registered behind.
    let handle = unsafe {
        SwDeviceCreate(
            &HSTRING::from(ENUMERATOR),
            w!("HTREE\\ROOT\\0"),
            &info,
            None,
            Some(completed),
            Some((&*context as *const Context).cast()),
        )?
    };
    Ok(Created {
        lease: SwLease(Some(handle)),
        context,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn callback_records_identity_before_create_returns_without_real_device() {
        let context = Context {
            event: OwnedHandle::event().unwrap(),
            completion: Mutex::new(None),
            panicked: AtomicBool::new(false),
        };
        // SAFETY: `context` is a live stack Context for this direct callback
        // call, and the static wide ID is a valid NUL-terminated string; the
        // event handle inside stays open for the rest of the test.
        unsafe {
            completed(
                HSWDEVICE::default(),
                HRESULT(0),
                (&context as *const Context).cast(),
                w!("SWD\\MOIRENW00\\W00-abc"),
            );
        }
        // SAFETY: `context.event.0` is the open event just signaled by the
        // direct callback call; `context` remains alive and owns it here.
        assert_eq!(
            unsafe { WaitForSingleObject(context.event.0, 100) },
            WAIT_OBJECT_0
        );
        assert_eq!(
            context
                .completion
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .id
                .as_deref(),
            Some("SWD\\MOIRENW00\\W00-abc")
        );
    }
}
