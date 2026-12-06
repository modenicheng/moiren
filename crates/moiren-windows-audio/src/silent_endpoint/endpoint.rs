use std::{
    fmt::Display,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_GETIDLIST_FILTER_PRESENT, CM_GETIDLIST_FILTER_SERVICE, CM_Get_DevNode_PropertyW,
                CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW, CM_Get_Device_IDW,
                CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CONFIGRET,
                CR_NO_SUCH_DEVNODE, CR_SUCCESS, MAX_DEVICE_ID_LEN,
            },
            Properties::{DEVPKEY_Device_Address, DEVPROP_TYPE_UINT32, DEVPROPTYPE},
        },
        Foundation::ERROR_NOT_FOUND,
        Media::Audio::{
            DEVICE_STATE_ACTIVE, ERole, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator,
            MMDeviceEnumerator, eCommunications, eConsole, eMultimedia, eRender,
        },
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::HSTRING,
};

use crate::win32_raii::{Apartment, take_string};

use super::{
    SilentEndpointError,
    identity::{matching_default_role, usb_attachment_matches, usb_instance_suffix},
};

const ENUM_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_PNP_DEPTH: usize = 32;

pub(super) fn resolve(serial: &str, port: u16) -> Result<String, SilentEndpointError> {
    let serial = serial.to_owned();
    let deadline = Instant::now() + ENUM_TIMEOUT;
    let (send, receive) = mpsc::channel();
    // Keep the startup deadline even if a foreign endpoint's topology or
    // AudioEndpointBuilder stalls. This thread only observes native state.
    thread::Builder::new()
        .name("moiren-silent-endpoint-enumeration".into())
        .spawn(move || {
            let _ = send.send(poll_for_endpoint(&serial, port, deadline));
        })
        .map_err(|error| enumeration_error("starting the enumeration worker", error))?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()) + POLL_INTERVAL)
        .map_err(|error| enumeration_error("waiting for the enumeration worker", error))?
}

fn poll_for_endpoint(
    serial: &str,
    port: u16,
    deadline: Instant,
) -> Result<String, SilentEndpointError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    let enumerator = enumerator()?;
    loop {
        let observation = match find_render_endpoint(&enumerator, serial, port) {
            Ok(Some(id)) => {
                check_render_defaults(&enumerator, &id)?;
                return Ok(id);
            }
            Err(SilentEndpointError::AmbiguousEndpoint) => {
                return Err(SilentEndpointError::AmbiguousEndpoint);
            }
            Ok(None) => SilentEndpointError::EndpointTimeout,
            Err(error) => error,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(observation);
        }
        thread::sleep(POLL_INTERVAL.min(remaining));
    }
}

pub(super) fn is_active(id: &str) -> Result<bool, SilentEndpointError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    let enumerator = enumerator()?;
    check_render_defaults(&enumerator, id)?;
    // SAFETY: the enumerator stays in its COM apartment and the ID is terminated.
    let device = match unsafe { enumerator.GetDevice(&HSTRING::from(id)) } {
        Ok(device) => device,
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(false),
        Err(error) => return Err(enumeration_error("opening silent render endpoint", error)),
    };
    // SAFETY: `device` belongs to this apartment.
    let state = unsafe { device.GetState() }
        .map_err(|error| enumeration_error("querying silent render endpoint state", error))?;
    Ok(state == DEVICE_STATE_ACTIVE)
}

fn check_render_defaults(
    enumerator: &IMMDeviceEnumerator,
    id: &str,
) -> Result<(), SilentEndpointError> {
    const ROLES: [(&str, ERole); 3] = [
        ("console", eConsole),
        ("multimedia", eMultimedia),
        ("communications", eCommunications),
    ];
    let defaults = ROLES.into_iter().map(|(name, role)| {
        // SAFETY: enumerator is apartment-local, and role is a render role.
        let result = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, role) } {
            Ok(device) => endpoint_id(&device).map(Some),
            Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(None),
            Err(error) => Err(enumeration_error(
                "GetDefaultAudioEndpoint(render)",
                format_args!("{name}: {error}"),
            )),
        };
        (name, result)
    });
    if let Some(role) = matching_default_role(id, defaults)? {
        return Err(SilentEndpointError::DefaultRenderEndpoint { role });
    }
    Ok(())
}

fn find_render_endpoint(
    enumerator: &IMMDeviceEnumerator,
    serial: &str,
    port: u16,
) -> Result<Option<String>, SilentEndpointError> {
    let devices = active_render_devices(enumerator)?;
    let mut matched = None;
    let mut scan_error = None;
    for index in 0..device_count(&devices)? {
        let id = endpoint_id(&device_at(&devices, index)?)?;
        match belongs_to_usb_device(&id, serial, port) {
            Ok(true) => {
                if matched.replace(id).is_some() {
                    return Err(SilentEndpointError::AmbiguousEndpoint);
                }
            }
            Ok(false) => {}
            Err(error) => scan_error = Some(error),
        }
    }
    // A positive result compares the full device identity. For an empty
    // result, a failed PnP query must remain an enumeration error.
    match (matched, scan_error) {
        (None, Some(error)) => Err(error),
        (id, _) => Ok(id),
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator, SilentEndpointError> {
    // SAFETY: the caller holds its apartment until all COM objects are released.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| enumeration_error("creating IMMDeviceEnumerator", error))
}

fn active_render_devices(
    enumerator: &IMMDeviceEnumerator,
) -> Result<IMMDeviceCollection, SilentEndpointError> {
    // SAFETY: enumerator is apartment-local and the flags select render only.
    unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(|error| enumeration_error("EnumAudioEndpoints(active render)", error))
}

fn device_count(devices: &IMMDeviceCollection) -> Result<u32, SilentEndpointError> {
    // SAFETY: the collection belongs to the caller's live apartment.
    unsafe { devices.GetCount() }
        .map_err(|error| enumeration_error("IMMDeviceCollection::GetCount", error))
}

fn device_at(devices: &IMMDeviceCollection, index: u32) -> Result<IMMDevice, SilentEndpointError> {
    // SAFETY: index is within the count reported by this collection.
    unsafe { devices.Item(index) }
        .map_err(|error| enumeration_error("IMMDeviceCollection::Item", error))
}

fn endpoint_id(device: &IMMDevice) -> Result<String, SilentEndpointError> {
    // SAFETY: GetId returns an owned COM task-memory string.
    unsafe { device.GetId() }
        .and_then(take_string)
        .map_err(|error| enumeration_error("IMMDevice::GetId", error))
}

fn belongs_to_usb_device(id: &str, serial: &str, port: u16) -> Result<bool, SilentEndpointError> {
    let mut node = 0;
    // The MMDevice software devnode's parent is the audio function. Walking
    // PnP ancestry avoids activating topology on unrelated audio hardware.
    let endpoint = HSTRING::from(format!(r"SWD\MMDEVAPI\{id}"));
    // SAFETY: CM receives a valid output pointer and a NUL-terminated ID.
    let result = unsafe { CM_Locate_DevNodeW(&mut node, &endpoint, CM_LOCATE_DEVNODE_NORMAL) };
    if result == CR_NO_SUCH_DEVNODE {
        return Ok(false);
    }
    check_config("locating render endpoint devnode", result)?;
    for _ in 0..MAX_PNP_DEPTH {
        let instance = instance_id(node)?;
        if let Some(suffix) = usb_instance_suffix(&instance) {
            if suffix.eq_ignore_ascii_case(serial) {
                return Ok(true);
            }
            if !suffix.contains('&') {
                return Ok(false);
            }
            let Some(hub) = parent(node)? else {
                return Ok(false);
            };
            let Some(controller) = parent(hub)? else {
                return Ok(false);
            };
            return Ok(usb_attachment_matches(
                &instance,
                serial,
                port,
                usb_address(node)?,
                &instance_id(hub)?,
                &instance_id(controller)?,
                &usbip_controllers()?,
            ));
        }
        let Some(next) = parent(node)? else {
            return Ok(false);
        };
        node = next;
    }
    Err(enumeration_error(
        "finding USB parent",
        "PnP depth exceeded",
    ))
}

fn parent(node: u32) -> Result<Option<u32>, SilentEndpointError> {
    let mut parent = 0;
    // SAFETY: CM receives a valid output pointer for the parent node.
    let result = unsafe { CM_Get_Parent(&mut parent, node, 0) };
    if result == CR_NO_SUCH_DEVNODE {
        return Ok(None);
    }
    check_config("getting parent devnode", result)?;
    Ok(Some(parent))
}

fn instance_id(node: u32) -> Result<String, SilentEndpointError> {
    let mut instance = [0u16; MAX_DEVICE_ID_LEN as usize];
    // SAFETY: CM receives the node and the full writable buffer length.
    check_config("getting PnP instance ID", unsafe {
        CM_Get_Device_IDW(node, &mut instance, 0)
    })?;
    let length = instance
        .iter()
        .position(|&unit| unit == 0)
        .ok_or_else(|| enumeration_error("getting PnP instance ID", "missing terminator"))?;
    String::from_utf16(&instance[..length])
        .map_err(|error| enumeration_error("decoding PnP instance ID", error))
}

fn usb_address(node: u32) -> Result<u32, SilentEndpointError> {
    let mut data = [0u8; 4];
    let mut length = data.len() as u32;
    let mut kind = DEVPROPTYPE::default();
    // SAFETY: CM receives a buffer of the advertised length and valid out pointers.
    check_config("reading USB port address", unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_Address,
            &mut kind,
            Some(data.as_mut_ptr()),
            &mut length,
            0,
        )
    })?;
    if kind != DEVPROP_TYPE_UINT32 || length != 4 {
        return Err(enumeration_error(
            "reading USB port address",
            "expected a UINT32",
        ));
    }
    Ok(u32::from_le_bytes(data))
}

fn usbip_controllers() -> Result<Vec<String>, SilentEndpointError> {
    const FILTER: u32 = CM_GETIDLIST_FILTER_SERVICE | CM_GETIDLIST_FILTER_PRESENT;
    let service = HSTRING::from("usbip2_ude");
    let mut length = 0;
    // SAFETY: both calls use the same NUL-terminated filter; the second gets
    // a writable UTF-16 buffer of the length returned by the first.
    check_config("sizing USB/IP controller list", unsafe {
        CM_Get_Device_ID_List_SizeW(&mut length, &service, FILTER)
    })?;
    let mut ids = vec![0; length as usize];
    check_config("getting present USB/IP controllers", unsafe {
        CM_Get_Device_ID_ListW(&service, &mut ids, FILTER)
    })?;
    ids.split(|&c| c == 0)
        .take_while(|id| !id.is_empty())
        .map(|id| {
            String::from_utf16(id)
                .map_err(|error| enumeration_error("decoding USB/IP controller ID", error))
        })
        .collect()
}

fn check_config(stage: &str, result: CONFIGRET) -> Result<(), SilentEndpointError> {
    if result == CR_SUCCESS {
        Ok(())
    } else {
        Err(enumeration_error(
            stage,
            format!("CONFIGRET {:#x}", result.0),
        ))
    }
}

fn enumeration_error(stage: &str, error: impl Display) -> SilentEndpointError {
    SilentEndpointError::Enumeration(format!("{stage}: {error}"))
}
