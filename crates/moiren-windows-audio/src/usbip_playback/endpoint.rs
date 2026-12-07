use std::{
    fmt::Display,
    sync::{Arc, mpsc},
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
            FunctionDiscovery::PKEY_Device_InstanceId,
            Properties::{DEVPKEY_Device_Address, DEVPROP_TYPE_UINT32, DEVPROPTYPE},
        },
        Foundation::ERROR_NOT_FOUND,
        Media::Audio::{
            DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATE_DISABLED, DEVICE_STATEMASK_ALL,
            EDataFlow, IDeviceTopology, IMMDevice, IMMDeviceCollection, IMMDeviceEnumerator,
            MMDeviceEnumerator,
        },
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ},
            Variant::VT_LPWSTR,
        },
    },
    core::HSTRING,
};

use crate::{
    negotiation::friendly_name,
    win32_raii::{Apartment, take_string},
};

use super::{
    PlaybackError, Streams,
    identity::{usb_attachment_matches, usb_instance_suffix},
};

#[cfg(test)]
mod tests;

const ENUM_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_PNP_DEPTH: usize = 32;

pub(super) type Resolved = (String, Option<String>, DEVICE_STATE);

pub(super) fn resolve(
    serial: &str,
    port: u16,
    flow: EDataFlow,
    streams: Arc<Streams>,
) -> Result<Resolved, PlaybackError> {
    let serial = serial.to_owned();
    let deadline = Instant::now() + ENUM_TIMEOUT;
    let (send, receive) = mpsc::channel();
    // Keep the startup deadline even if a foreign endpoint's topology or
    // AudioEndpointBuilder stalls. This thread only observes native state.
    thread::Builder::new()
        .name("moiren-usbip-playback-enumeration".into())
        .spawn(move || {
            let _ = send.send(poll_for_endpoint(&serial, port, flow, deadline, &streams));
        })
        .map_err(|error| enumeration_error("starting the enumeration worker", error))?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()) + POLL_INTERVAL)
        .map_err(|error| enumeration_error("waiting for the enumeration worker", error))?
}

fn poll_for_endpoint(
    serial: &str,
    port: u16,
    flow: EDataFlow,
    deadline: Instant,
    streams: &Streams,
) -> Result<Resolved, PlaybackError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    let enumerator = enumerator()?;
    loop {
        if streams.is_retired() {
            return Err(PlaybackError::Cancelled);
        }
        let observation = match find_endpoint(&enumerator, serial, port, flow) {
            Ok(Some(endpoint)) => return Ok(endpoint),
            Err(PlaybackError::AmbiguousEndpoint) => {
                return Err(PlaybackError::AmbiguousEndpoint);
            }
            Ok(None) => PlaybackError::EndpointTimeout,
            Err(error) => error,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(observation);
        }
        thread::sleep(POLL_INTERVAL.min(remaining));
    }
}

pub(super) fn rediscover(
    serial: &str,
    port: u16,
    flow: EDataFlow,
) -> Result<Option<Resolved>, PlaybackError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    find_endpoint(&enumerator()?, serial, port, flow)
}

pub(super) fn state(id: &str) -> Result<Option<DEVICE_STATE>, PlaybackError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    let enumerator = enumerator()?;
    endpoint_state(&enumerator, id)
}

fn endpoint_state(
    enumerator: &IMMDeviceEnumerator,
    id: &str,
) -> Result<Option<DEVICE_STATE>, PlaybackError> {
    // SAFETY: the enumerator stays in its COM apartment and the ID is terminated.
    let device = match unsafe { enumerator.GetDevice(&HSTRING::from(id)) } {
        Ok(device) => device,
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => return Ok(None),
        Err(error) => return Err(enumeration_error("opening USB/IP audio device", error)),
    };
    device_state(&device).map(Some)
}

fn device_state(device: &IMMDevice) -> Result<DEVICE_STATE, PlaybackError> {
    // SAFETY: `device` belongs to this apartment.
    unsafe { device.GetState() }
        .map_err(|error| enumeration_error("querying USB/IP audio device state", error))
}

fn find_endpoint(
    enumerator: &IMMDeviceEnumerator,
    serial: &str,
    port: u16,
    flow: EDataFlow,
) -> Result<Option<Resolved>, PlaybackError> {
    let devices = audio_devices(enumerator, flow)?;
    let mut matched = None;
    let mut scan_error = None;
    for index in 0..device_count(&devices)? {
        let device = device_at(&devices, index)?;
        let id = endpoint_id(&device)?;
        let belongs = belongs_to_usb_device(&format!(r"SWD\MMDEVAPI\{id}"), serial, port).and_then(
            |matched| {
                if matched {
                    Ok(true)
                } else {
                    // Some Windows builds do not parent the software MMDevice
                    // under the USB audio function; follow the actual connector.
                    match adapter_instance(enumerator, &device) {
                        Ok(instance) => belongs_to_usb_device(&instance, serial, port),
                        Err(error) => {
                            Err(enumeration_error("reading audio adapter topology", error))
                        }
                    }
                }
            },
        );
        match belongs {
            Ok(true) => match device_state(&device) {
                Ok(state) if matches!(state, DEVICE_STATE_ACTIVE | DEVICE_STATE_DISABLED) => {
                    if matched
                        .replace((id, friendly_name(&device).ok(), state))
                        .is_some()
                    {
                        return Err(PlaybackError::AmbiguousEndpoint);
                    }
                }
                Ok(_) => {}
                Err(error) => scan_error = Some(error),
            },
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

fn enumerator() -> Result<IMMDeviceEnumerator, PlaybackError> {
    // SAFETY: the caller holds its apartment until all COM objects are released.
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| enumeration_error("creating IMMDeviceEnumerator", error))
}

fn audio_devices(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
) -> Result<IMMDeviceCollection, PlaybackError> {
    // SAFETY: the enumerator is apartment-local; the flow is render or capture.
    unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE(DEVICE_STATEMASK_ALL)) }
        .map_err(|error| enumeration_error("enumerating USB/IP audio devices", error))
}

fn device_count(devices: &IMMDeviceCollection) -> Result<u32, PlaybackError> {
    // SAFETY: the collection belongs to the caller's live apartment.
    unsafe { devices.GetCount() }
        .map_err(|error| enumeration_error("IMMDeviceCollection::GetCount", error))
}

fn device_at(devices: &IMMDeviceCollection, index: u32) -> Result<IMMDevice, PlaybackError> {
    // SAFETY: index is within the count reported by this collection.
    unsafe { devices.Item(index) }
        .map_err(|error| enumeration_error("IMMDeviceCollection::Item", error))
}

fn endpoint_id(device: &IMMDevice) -> Result<String, PlaybackError> {
    // SAFETY: GetId returns an owned COM task-memory string.
    unsafe { device.GetId() }
        .and_then(take_string)
        .map_err(|error| enumeration_error("IMMDevice::GetId", error))
}

fn adapter_instance(
    enumerator: &IMMDeviceEnumerator,
    device: &IMMDevice,
) -> windows::core::Result<String> {
    // SAFETY: all objects are apartment-local and the PROPVARIANT owns its string.
    unsafe {
        let topology: IDeviceTopology = device.Activate(CLSCTX_ALL, None)?;
        let connector = topology.GetConnector(0)?;
        let adapter_id = take_string(connector.GetDeviceIdConnectedTo()?)?;
        let adapter = enumerator.GetDevice(&HSTRING::from(adapter_id))?;
        let property = adapter
            .OpenPropertyStore(STGM_READ)?
            .GetValue(&PKEY_Device_InstanceId)?;
        let value = &property.Anonymous.Anonymous;
        if value.vt != VT_LPWSTR || value.Anonymous.pwszVal.is_null() {
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_UNEXPECTED,
            ));
        }
        Ok(value.Anonymous.pwszVal.to_string()?)
    }
}

fn belongs_to_usb_device(instance: &str, serial: &str, port: u16) -> Result<bool, PlaybackError> {
    let mut node = 0;
    // The MMDevice software devnode's parent is the audio function. Walking
    // PnP ancestry avoids activating topology on unrelated audio hardware.
    let endpoint = HSTRING::from(instance);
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

fn parent(node: u32) -> Result<Option<u32>, PlaybackError> {
    let mut parent = 0;
    // SAFETY: CM receives a valid output pointer for the parent node.
    let result = unsafe { CM_Get_Parent(&mut parent, node, 0) };
    if result == CR_NO_SUCH_DEVNODE {
        return Ok(None);
    }
    check_config("getting parent devnode", result)?;
    Ok(Some(parent))
}

fn instance_id(node: u32) -> Result<String, PlaybackError> {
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

fn usb_address(node: u32) -> Result<u32, PlaybackError> {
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

fn usbip_controllers() -> Result<Vec<String>, PlaybackError> {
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

fn check_config(stage: &str, result: CONFIGRET) -> Result<(), PlaybackError> {
    if result == CR_SUCCESS {
        Ok(())
    } else {
        Err(enumeration_error(
            stage,
            format!("CONFIGRET {:#x}", result.0),
        ))
    }
}

fn enumeration_error(stage: &str, error: impl Display) -> PlaybackError {
    PlaybackError::Enumeration(format!("{stage}: {error}"))
}
