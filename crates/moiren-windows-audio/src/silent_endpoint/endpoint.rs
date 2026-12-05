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
                CM_Get_Device_IDW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
                CONFIGRET, CR_NO_SUCH_DEVNODE, CR_SUCCESS, MAX_DEVICE_ID_LEN,
            },
            FunctionDiscovery::PKEY_Device_InstanceId,
        },
        Foundation::ERROR_NOT_FOUND,
        Media::Audio::{
            DEVICE_STATE_ACTIVE, ERole, IDeviceTopology, IMMDevice, IMMDeviceCollection,
            IMMDeviceEnumerator, MMDeviceEnumerator, eCommunications, eConsole, eMultimedia,
            eRender,
        },
        System::Com::{
            CLSCTX_ALL, CoCreateInstance, STGM_READ,
            StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
        },
    },
    core::HSTRING,
};

use crate::win32_raii::{Apartment, take_string};

use super::{
    SilentEndpointError,
    identity::{matching_default_role, usb_instance_matches},
};

const ENUM_TIMEOUT: Duration = Duration::from_secs(8);
const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_PNP_DEPTH: usize = 32;

pub(super) fn resolve(serial: &str) -> Result<String, SilentEndpointError> {
    let serial = serial.to_owned();
    let deadline = Instant::now() + ENUM_TIMEOUT;
    let (send, receive) = mpsc::channel();
    // Keep the startup deadline even if a foreign endpoint's topology or
    // AudioEndpointBuilder stalls. This thread only observes native state.
    thread::Builder::new()
        .name("moiren-silent-endpoint-enumeration".into())
        .spawn(move || {
            let _ = send.send(poll_for_endpoint(&serial, deadline));
        })
        .map_err(|error| enumeration_error("starting the enumeration worker", error))?;
    receive
        .recv_timeout(deadline.saturating_duration_since(Instant::now()) + POLL_INTERVAL)
        .map_err(|error| enumeration_error("waiting for the enumeration worker", error))?
}

fn poll_for_endpoint(serial: &str, deadline: Instant) -> Result<String, SilentEndpointError> {
    let _apartment =
        Apartment::new().map_err(|error| enumeration_error("CoInitializeEx", error))?;
    let enumerator = enumerator()?;
    loop {
        let observation = match find_render_endpoint(&enumerator, serial) {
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
    let devices = active_render_devices(&enumerator)?;
    for index in 0..device_count(&devices)? {
        let device = device_at(&devices, index)?;
        if endpoint_id(&device)? == id {
            return Ok(true);
        }
    }
    Ok(false)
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
) -> Result<Option<String>, SilentEndpointError> {
    let devices = active_render_devices(enumerator)?;
    let mut matched = None;
    let mut scan_error = None;
    for index in 0..device_count(&devices)? {
        let device = device_at(&devices, index)?;
        match belongs_to_usb_device(enumerator, &device, serial) {
            Ok(true) => {
                if matched.replace(endpoint_id(&device)?).is_some() {
                    return Err(SilentEndpointError::AmbiguousEndpoint);
                }
            }
            Ok(false) => {}
            Err(error) => scan_error = Some(error),
        }
    }
    // A positive result compares the full device identity. For an empty
    // result, a failed topology query must remain an enumeration error.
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

fn belongs_to_usb_device(
    enumerator: &IMMDeviceEnumerator,
    device: &IMMDevice,
    serial: &str,
) -> Result<bool, SilentEndpointError> {
    // SAFETY: these interfaces are created, consumed and released on this
    // apartment's thread. Both returned strings use COM task memory.
    let adapter_instance = unsafe {
        let topology: IDeviceTopology = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|error| enumeration_error("activating endpoint topology", error))?;
        let connector = topology
            .GetConnector(0)
            .map_err(|error| enumeration_error("getting endpoint connector", error))?;
        let adapter_id = connector
            .GetDeviceIdConnectedTo()
            .and_then(take_string)
            .map_err(|error| enumeration_error("getting connected adapter ID", error))?;
        let adapter = enumerator
            .GetDevice(&HSTRING::from(adapter_id))
            .map_err(|error| enumeration_error("opening connected adapter", error))?;
        let store = adapter
            .OpenPropertyStore(STGM_READ)
            .map_err(|error| enumeration_error("opening adapter properties", error))?;
        let mut value = store
            .GetValue(&PKEY_Device_InstanceId)
            .map_err(|error| enumeration_error("getting adapter instance ID", error))?;
        let instance = PropVariantToStringAlloc(&value).and_then(take_string);
        let _ = PropVariantClear(&mut value);
        instance.map_err(|error| enumeration_error("reading adapter instance ID", error))?
    };

    let mut node = 0;
    // SAFETY: CM receives a valid output pointer and a NUL-terminated ID.
    check_config("locating adapter devnode", unsafe {
        CM_Locate_DevNodeW(
            &mut node,
            &HSTRING::from(adapter_instance),
            CM_LOCATE_DEVNODE_NORMAL,
        )
    })?;
    for _ in 0..MAX_PNP_DEPTH {
        let mut instance = [0u16; MAX_DEVICE_ID_LEN as usize];
        // SAFETY: CM receives the node and the full writable buffer length.
        check_config("getting PnP instance ID", unsafe {
            CM_Get_Device_IDW(node, &mut instance, 0)
        })?;
        let length = instance
            .iter()
            .position(|unit| *unit == 0)
            .ok_or_else(|| enumeration_error("getting PnP instance ID", "missing terminator"))?;
        let actual = String::from_utf16(&instance[..length])
            .map_err(|error| enumeration_error("decoding PnP instance ID", error))?;
        if usb_instance_matches(&actual, serial) {
            return Ok(true);
        }
        let mut parent = 0;
        // SAFETY: CM receives a valid output pointer for the parent node.
        let result = unsafe { CM_Get_Parent(&mut parent, node, 0) };
        if result == CR_NO_SUCH_DEVNODE {
            return Ok(false);
        }
        check_config("getting parent devnode", result)?;
        node = parent;
    }
    Err(enumeration_error(
        "finding USB parent",
        "PnP depth exceeded",
    ))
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
