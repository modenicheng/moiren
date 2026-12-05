use super::ApplicationRouteError as Error;
use crate::win32_raii::take_string;
use windows::{
    Win32::{
        Foundation::S_OK,
        Media::Audio::{
            AudioSessionStateActive, AudioSessionStateExpired, DEVICE_STATE_ACTIVE,
            IAudioSessionControl2, IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator,
            IMMEndpoint, MMDeviceEnumerator, eRender,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::{HSTRING, Interface},
};

pub(super) fn active_render_id(id: &str) -> Result<String, Error> {
    let enumerator = enumerator()?;
    // SAFETY: The caller owns the MTA for the lifetime of these COM objects.
    unsafe {
        let device = enumerator
            .GetDevice(&HSTRING::from(id))
            .map_err(|e| Error::native("GetDevice(application route)", e))?;
        let endpoint: IMMEndpoint = device
            .cast()
            .map_err(|e| Error::native("IMMEndpoint(application route)", e))?;
        if endpoint
            .GetDataFlow()
            .map_err(|e| Error::native("GetDataFlow(application route)", e))?
            != eRender
            || device
                .GetState()
                .map_err(|e| Error::native("GetState(application route endpoint)", e))?
                != DEVICE_STATE_ACTIVE
        {
            return Err(Error::InvalidEndpoint);
        }
        endpoint_id(&device)
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator, Error> {
    // SAFETY: Called only on the routing worker after successful MTA entry.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| Error::native("MMDeviceEnumerator(application route)", e))
}

fn endpoint_id(device: &IMMDevice) -> Result<String, Error> {
    // SAFETY: `device` is live, and `take_string` frees its task-allocated ID.
    unsafe { device.GetId().and_then(take_string) }
        .map_err(|e| Error::native("GetId(application route endpoint)", e))
}

pub(super) fn on_sink(pid: u32, sink_id: &str) -> Result<bool, Error> {
    let mut active_on_sink = false;
    let mut ambiguous_elsewhere = false;
    let enumerator = enumerator()?;
    // SAFETY: These interfaces stay in the calling MTA. GetProcessId receives
    // a valid out pointer. Using its vtable preserves the shared-session status.
    unsafe {
        let devices = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(|e| Error::native("EnumAudioEndpoints(application route)", e))?;
        for index in 0..devices
            .GetCount()
            .map_err(|e| Error::native("GetCount(render endpoints)", e))?
        {
            let device = devices
                .Item(index)
                .map_err(|e| Error::native("Item(render endpoints)", e))?;
            let on_sink = endpoint_id(&device)? == sink_id;
            let manager: IAudioSessionManager2 = device
                .Activate(CLSCTX_ALL, None)
                .map_err(|e| Error::native("IAudioSessionManager2(application route)", e))?;
            let sessions = manager
                .GetSessionEnumerator()
                .map_err(|e| Error::native("GetSessionEnumerator(application route)", e))?;
            for index in 0..sessions
                .GetCount()
                .map_err(|e| Error::native("GetCount(render sessions)", e))?
            {
                let session: IAudioSessionControl2 = sessions
                    .GetSession(index)
                    .and_then(|session| session.cast())
                    .map_err(|e| Error::native("IAudioSessionControl2(application route)", e))?;
                let state = session
                    .GetState()
                    .map_err(|e| Error::native("GetState(render session)", e))?;
                if state == AudioSessionStateExpired || session.IsSystemSoundsSession() == S_OK {
                    continue;
                }
                let mut session_pid = 0;
                let attribution =
                    (session.vtable().GetProcessId)(session.as_raw(), &mut session_pid);
                attribution
                    .ok()
                    .map_err(|e| Error::native("GetProcessId(render session)", e))?;
                if attribution != S_OK {
                    ambiguous_elsewhere |= !on_sink;
                } else if session_pid == pid {
                    if !on_sink {
                        return Ok(false);
                    }
                    active_on_sink |= state == AudioSessionStateActive;
                }
            }
        }
    }
    if active_on_sink && ambiguous_elsewhere {
        return Err(Error::AmbiguousSession);
    }
    Ok(active_on_sink)
}
