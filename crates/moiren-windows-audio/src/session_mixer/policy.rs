//! The Windows Volume Mixer uses an internal WinRT interface for app defaults.
//! Treat the exact IID and its layout as one runtime capability.

use super::MoveFailure;
use std::{ffi::c_void, mem::ManuallyDrop};
use windows::{
    Win32::{
        Foundation::S_OK,
        Media::Audio::{EDataFlow, ERole, eCommunications, eConsole, eMultimedia, eRender},
        System::WinRT::{
            RO_INIT_MULTITHREADED, RoGetActivationFactory, RoInitialize, RoUninitialize,
        },
    },
    core::{HRESULT, HSTRING, IInspectable_Vtbl, Interface},
};

const CLASS: &str = "Windows.Media.Internal.AudioPolicyConfig";
// This IID and method layout are used by EarTrumpet's Windows 11 adapter.
// The lab's distinct build 26300 IID is excluded until its ABI is verified.
windows_core::imp::define_interface!(
    Policy21H2,
    PolicyVtbl,
    0xab3d4648_e242_459f_b02f_541c70306324
);

#[repr(C)]
pub struct PolicyVtbl {
    base: IInspectable_Vtbl,
    preceding_members: [usize; 19],
    set: unsafe extern "system" fn(
        *mut c_void,
        u32,
        EDataFlow,
        ERole,
        ManuallyDrop<HSTRING>,
    ) -> HRESULT,
    get: unsafe extern "system" fn(*mut c_void, u32, EDataFlow, ERole, *mut HSTRING) -> HRESULT,
}

struct WinRt;

impl Drop for WinRt {
    fn drop(&mut self) {
        // SAFETY: This guard lives on the thread that initialized WinRT.
        unsafe { RoUninitialize() };
    }
}

pub(super) struct Policy {
    factory: Policy21H2,
    _winrt: WinRt,
}

impl Policy {
    pub(super) fn open() -> Result<Self, MoveFailure> {
        // SAFETY: The mixer MTA owns this balanced WinRT initialization.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| MoveFailure::Unsupported)?;
        let winrt = WinRt;
        let name = HSTRING::from(CLASS);
        let factory =
            unsafe { RoGetActivationFactory(&name) }.map_err(|_| MoveFailure::Unsupported)?;
        Ok(Self {
            factory,
            _winrt: winrt,
        })
    }

    pub(super) fn set_output(
        &self,
        pids: &[u32],
        endpoint: &str,
        mut validate: impl FnMut() -> Result<(), MoveFailure>,
    ) -> Result<(), MoveFailure> {
        // The private ABI takes an endpoint interface ID. Keep the MMDevice ID
        // opaque and apply only the render wrapper expected by this ABI.
        let id = HSTRING::from(format!(
            r"\\?\SWD#MMDEVAPI#{endpoint}#{{e6327cad-dcec-4949-ae8a-991e976a79d2}}"
        ));
        let mut wrote = false;
        for pid in pids.iter().copied() {
            for role in [eConsole, eMultimedia, eCommunications] {
                if let Err(error) = validate() {
                    return Err(if wrote {
                        MoveFailure::PartialWrite
                    } else {
                        error
                    });
                }
                if let Err(error) = self.set(pid, role, &id) {
                    log::warn!(target: "moiren::audio::session_mixer", "Windows application output policy rejected role {}: {error}", role.0);
                    return Err(if wrote {
                        MoveFailure::PartialWrite
                    } else {
                        MoveFailure::PolicyRejected
                    });
                }
                wrote = true;
                if !self.matches(pid, role, &id) {
                    return Err(MoveFailure::PartialWrite);
                }
            }
        }
        Ok(())
    }

    fn set(&self, pid: u32, role: ERole, id: &HSTRING) -> windows::core::Result<()> {
        // SAFETY: An exact IID was obtained and the factory belongs to this
        // worker. The private setter borrows the HSTRING for the call.
        unsafe {
            let borrowed = ManuallyDrop::new(std::ptr::read(id));
            (self.factory.vtable().set)(self.factory.as_raw(), pid, eRender, role, borrowed)
        }
        .ok()
    }

    fn matches(&self, pid: u32, role: ERole, id: &HSTRING) -> bool {
        let mut readback = HSTRING::new();
        // SAFETY: The getter returns an owned HSTRING at this slot.
        let status = unsafe {
            (self.factory.vtable().get)(self.factory.as_raw(), pid, eRender, role, &mut readback)
        };
        status == S_OK
            && readback
                .to_string_lossy()
                .eq_ignore_ascii_case(&id.to_string_lossy())
    }
}
