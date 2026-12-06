//! Private ABI from EarTrumpet's AudioPolicyConfigService and
//! IAudioPolicyConfigFactoryVariantFor21H2/ForDownlevel. The two interfaces
//! share the persisted endpoint slots. No global clear is exposed here.

use super::{
    ApplicationRouteError as Error,
    lease::{Policy, Preference, Role},
};
use crate::win32_raii::Process;
use std::{
    ffi::c_void,
    marker::PhantomData,
    ptr::{NonNull, null_mut},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, ERROR_NOT_FOUND},
        Media::Audio::{EDataFlow, ERole, eConsole, eMultimedia, eRender},
    },
    core::{GUID, HRESULT, IInspectable_Vtbl, IUnknown, Interface},
};

const MODERN_IID: GUID = GUID::from_u128(0xab3d4648_e242_459f_b02f_541c70306324);
const DOWNLEVEL_IID: GUID = GUID::from_u128(0x2a59116d_6c4f_45e0_a74f_707e3fef9258);
const CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";
const RO_INIT_MULTITHREADED: i32 = 1;

type RawHString = *mut c_void;

// The SDK need not ship combase.lib. Import the WinRT exports by DLL name.
#[cfg_attr(
    target_arch = "x86",
    link(
        name = "combase.dll",
        kind = "raw-dylib",
        modifiers = "+verbatim",
        import_name_type = "undecorated"
    )
)]
#[cfg_attr(
    not(target_arch = "x86"),
    link(name = "combase.dll", kind = "raw-dylib", modifiers = "+verbatim")
)]
unsafe extern "system" {
    fn RoInitialize(init_type: i32) -> HRESULT;
    fn RoUninitialize();
    fn RoGetActivationFactory(
        class: RawHString,
        iid: *const GUID,
        factory: *mut *mut c_void,
    ) -> HRESULT;
    fn WindowsCreateString(value: *const u16, len: u32, out: *mut RawHString) -> HRESULT;
    fn WindowsDeleteString(value: RawHString) -> HRESULT;
    fn WindowsGetStringRawBuffer(value: RawHString, len: *mut u32) -> *const u16;
}

#[repr(C)]
struct FactoryVtable {
    base: IInspectable_Vtbl,
    unused: [*const c_void; 19],
    set: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, RawHString) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut RawHString) -> HRESULT,
}

struct WinRtApartment(PhantomData<Rc<()>>);

impl WinRtApartment {
    fn new() -> Result<Self, Error> {
        // SAFETY: This worker enters an MTA. Drop balances S_OK and S_FALSE.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .ok()
            .map_err(|e| Error::native("RoInitialize(application route)", e))?;
        Ok(Self(PhantomData))
    }
}

impl Drop for WinRtApartment {
    fn drop(&mut self) {
        // SAFETY: This guard is created only on success and stays on that thread.
        unsafe { RoUninitialize() };
    }
}

struct OwnedHString(RawHString);

impl OwnedHString {
    fn new(value: &[u16]) -> Result<Self, Error> {
        let len = u32::try_from(value.len()).map_err(|_| Error::InvalidEndpoint)?;
        let mut owned = Self(null_mut());
        // SAFETY: `value` owns `len` initialized units. The output is initialized
        // to null and receives an owned HSTRING.
        unsafe { WindowsCreateString(value.as_ptr(), len, &mut owned.0) }
            .ok()
            .map_err(|e| Error::native("WindowsCreateString(application route)", e))?;
        Ok(owned)
    }

    fn preference(&self) -> Preference {
        let mut len = 0;
        // SAFETY: The handle is owned for the duration of the copy. WinRT also
        // accepts a null HSTRING and reports zero length. No override means
        // the app follows Windows policy, not a snapshot of the system default.
        unsafe {
            let buffer = WindowsGetStringRawBuffer(self.0, &mut len);
            (len != 0).then(|| std::slice::from_raw_parts(buffer, len as usize).to_vec())
        }
    }
}

impl Drop for OwnedHString {
    fn drop(&mut self) {
        // SAFETY: This guard owns the handle. Null is an allowed no-op.
        let _ = unsafe { WindowsDeleteString(self.0) };
    }
}

pub(super) struct NativePolicy {
    factory: IUnknown,
    target: Process,
    // The factory is released before leaving its creating apartment.
    _apartment: WinRtApartment,
}

impl NativePolicy {
    pub(super) fn new(target: Process) -> Result<Self, Error> {
        let apartment = WinRtApartment::new()?;
        let class = OwnedHString::new(&CLASS.encode_utf16().collect::<Vec<_>>())?;
        let factory = activate(&class, &MODERN_IID).or_else(|modern| {
            activate(&class, &DOWNLEVEL_IID).inspect_err(|_| {
                log::debug!(target: "moiren::audio::application_route", "modern audio policy activation: {modern}");
            })
        })?;
        let policy = Self {
            factory,
            target,
            _apartment: apartment,
        };
        policy.ensure_alive()?;
        Ok(policy)
    }

    pub(super) fn pid(&self) -> u32 {
        self.target.identity.pid
    }

    pub(super) fn ensure_alive(&self) -> Result<(), Error> {
        if self
            .target
            .exited()
            .map_err(|e| Error::native("routing target liveness", e))?
        {
            return Err(Error::TargetExited);
        }
        Ok(())
    }

    fn vtable(&self) -> &FactoryVtable {
        // SAFETY: `factory` contains the original pointer returned for one of
        // the two exact IIDs, without re-querying for IUnknown. Both expose
        // IInspectable followed by the same persisted endpoint slots.
        unsafe { &**self.factory.as_raw().cast::<*const FactoryVtable>() }
    }
}

fn activate(class: &OwnedHString, iid: &GUID) -> Result<IUnknown, Error> {
    let mut raw = null_mut();
    // SAFETY: COM/WinRT is initialized, `class` stays live, and `raw` is an
    // initialized out pointer for a reference owned by the caller on success.
    unsafe { RoGetActivationFactory(class.0, iid, &mut raw) }
        .ok()
        .map_err(|e| Error::native("RoGetActivationFactory(AudioPolicyConfig)", e))?;
    let ptr = NonNull::new(raw).ok_or_else(|| {
        Error::native(
            "RoGetActivationFactory(AudioPolicyConfig)",
            E_POINTER.into(),
        )
    })?;
    // SAFETY: Both ABI variants inherit IUnknown. Wrapping this pointer takes
    // the returned reference and preserves the original interface pointer.
    Ok(unsafe { IUnknown::from_raw(ptr.as_ptr()) })
}

pub(super) fn pack_render_id(id: &str) -> Vec<u16> {
    format!(r"\\?\SWD#MMDEVAPI#{id}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}")
        .encode_utf16()
        .collect()
}

impl Role {
    fn native(self) -> ERole {
        match self {
            Self::Console => eConsole,
            Self::Multimedia => eMultimedia,
        }
    }
}

impl Policy for NativePolicy {
    type Error = Error;

    fn read(&self, role: Role) -> Result<Preference, Error> {
        self.ensure_alive()?;
        let mut value = OwnedHString(null_mut());
        // SAFETY: The ABI receives its live factory `this` pointer and a
        // valid HSTRING out pointer. The guard releases any returned handle.
        let result = unsafe {
            (self.vtable().get)(
                self.factory.as_raw(),
                self.pid(),
                eRender,
                role.native(),
                &mut value.0,
            )
        };
        self.ensure_alive()?;
        if result == HRESULT::from_win32(ERROR_NOT_FOUND.0) && value.0.is_null() {
            return Ok(None);
        }
        result
            .ok()
            .map_err(|e| Error::native("GetPersistedDefaultAudioEndpoint", e))?;
        Ok(value.preference())
    }

    fn write(&self, role: Role, value: &Preference) -> Result<(), Error> {
        let value = match value {
            Some(value) => OwnedHString::new(value)?,
            // Clear just this process's render override for the specific role.
            None => OwnedHString(null_mut()),
        };
        self.ensure_alive()?;
        // SAFETY: The factory and optional input HSTRING stay live for the
        // call. The input is borrowed by the callee. Only eRender is passed.
        let result = unsafe {
            (self.vtable().set)(
                self.factory.as_raw(),
                self.pid(),
                eRender,
                role.native(),
                value.0,
            )
        };
        // Check the held process again before trusting the result. This PID
        // ABI cannot make the liveness check and setter atomic.
        self.ensure_alive()?;
        result
            .ok()
            .map_err(|e| Error::native("SetPersistedDefaultAudioEndpoint", e))
    }
}
