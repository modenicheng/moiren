use super::*;
use windows::{
    Win32::{
        Foundation::E_NOTIMPL,
        Media::Audio::{
            EDataFlow, ERole, IMMDevice_Impl, IMMDeviceEnumerator_Impl, IMMNotificationClient,
        },
        System::Com::{CLSCTX, STGM, StructuredStorage::PROPVARIANT},
        UI::Shell::PropertiesSystem::IPropertyStore,
    },
    core::{GUID, PCWSTR, PWSTR, Ref, Result as ComResult, implement},
};

const ENDPOINT: &str = "moiren-playback";

#[implement(IMMDeviceEnumerator)]
struct Enumerator(DEVICE_STATE);

impl IMMDeviceEnumerator_Impl for Enumerator_Impl {
    fn EnumAudioEndpoints(&self, _: EDataFlow, _: DEVICE_STATE) -> ComResult<IMMDeviceCollection> {
        Err(E_NOTIMPL.into())
    }

    fn GetDefaultAudioEndpoint(&self, _: EDataFlow, _: ERole) -> ComResult<IMMDevice> {
        if self.0 == DEVICE_STATE_ACTIVE {
            Ok(Device(self.0).into())
        } else {
            Err(ERROR_NOT_FOUND.to_hresult().into())
        }
    }

    fn GetDevice(&self, id: &PCWSTR) -> ComResult<IMMDevice> {
        // SAFETY: the caller supplies a terminated HSTRING.
        if unsafe { id.to_string()? } == ENDPOINT {
            Ok(Device(self.0).into())
        } else {
            Err(ERROR_NOT_FOUND.to_hresult().into())
        }
    }

    fn RegisterEndpointNotificationCallback(&self, _: Ref<IMMNotificationClient>) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnregisterEndpointNotificationCallback(
        &self,
        _: Ref<IMMNotificationClient>,
    ) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IMMDevice)]
struct Device(DEVICE_STATE);

impl IMMDevice_Impl for Device_Impl {
    fn Activate(
        &self,
        _: *const GUID,
        _: CLSCTX,
        _: *const PROPVARIANT,
        _: *mut *mut std::ffi::c_void,
    ) -> ComResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn OpenPropertyStore(&self, _: STGM) -> ComResult<IPropertyStore> {
        Err(E_NOTIMPL.into())
    }

    fn GetId(&self) -> ComResult<PWSTR> {
        let id = HSTRING::from(ENDPOINT);
        let len = id.len() + 1;
        // SAFETY: allocate space for the full terminated string. The COM caller frees it.
        unsafe {
            let ptr = windows::Win32::System::Com::CoTaskMemAlloc(len * size_of::<u16>());
            if ptr.is_null() {
                return Err(windows::Win32::Foundation::E_OUTOFMEMORY.into());
            }
            let ptr = ptr.cast::<u16>();
            std::ptr::copy_nonoverlapping(id.as_ptr(), ptr, len);
            Ok(PWSTR(ptr))
        }
    }

    fn GetState(&self) -> ComResult<DEVICE_STATE> {
        Ok(self.0)
    }
}

#[test]
fn active_endpoint_is_kept_even_when_windows_uses_it_as_default() {
    let enumerator = Enumerator(DEVICE_STATE_ACTIVE).into();
    assert_eq!(
        endpoint_state(&enumerator, ENDPOINT).unwrap(),
        Some(DEVICE_STATE_ACTIVE)
    );
    assert_eq!(endpoint_state(&enumerator, "missing").unwrap(), None);
}

#[test]
fn disabled_endpoint_is_not_active() {
    let enumerator = Enumerator(DEVICE_STATE_DISABLED).into();
    assert_eq!(
        endpoint_state(&enumerator, ENDPOINT).unwrap(),
        Some(DEVICE_STATE_DISABLED)
    );
}
