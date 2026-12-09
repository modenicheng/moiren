//! Endpoint display names for USB/IP UAC2 devices.
//!
//! Windows seeds an audio endpoint's name once, when EndpointBuilder first
//! creates the endpoint, from the device interface's friendly name. Re-attaching
//! the same PnP instance (the serial, or Windows' port-derived fallback) does
//! not re-seed it, so a device that comes back on an old instance keeps the old
//! name even though the USB product string changed.
//!
//! `PKEY_DeviceInterface_FriendlyName` is user-writable inside the endpoint's
//! persistent property store and is the same value the Windows sound UI edits.
//! Writing it updates `PKEY_Device_FriendlyName` ("speakers (name)") without
//! touching the device instance, so per-device volume and routing survive.

use super::super::win32_raii::Apartment;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::PROPERTYKEY,
        Media::Audio::{IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator},
        System::{
            Com::{
                CLSCTX_ALL, CoCreateInstance, CoTaskMemAlloc, STGM_READWRITE,
                StructuredStorage::PROPVARIANT,
            },
            Variant::VT_LPWSTR,
        },
        UI::Shell::PropertiesSystem::IPropertyStore,
    },
    core::{GUID, HSTRING, PWSTR},
};

#[cfg(test)]
mod tests;

const DEVICE_INTERFACE_NAME: GUID = GUID::from_u128(0xb3f8fa53_0004_438e_9003_51a46e139bfc);

pub(super) const PKEY_DEVICE_INTERFACE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: DEVICE_INTERFACE_NAME,
    pid: 6,
};

const NAME_SETTLE_TIMEOUT: Duration = Duration::from_secs(1);
const NAME_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Writes `name` into the endpoint's persistent property store and returns the
/// composed `PKEY_Device_FriendlyName` Windows now reports.
///
/// A busy or disabled endpoint can reject the write; the caller keeps the
/// attachment and reports the observed name instead of failing audio.
pub(super) fn set_endpoint_name(endpoint_id: &str, name: &str) -> Result<String, String> {
    let _apartment = Apartment::new().map_err(|error| format!("CoInitializeEx: {error}"))?;
    let enumerator = enumerator()?;
    let device = get_device(&enumerator, endpoint_id)?;
    let store = unsafe { device.OpenPropertyStore(STGM_READWRITE) }
        .map_err(|error| format!("OpenPropertyStore(read/write): {error}"))?;
    let current = property_string(&store, &PKEY_DEVICE_INTERFACE_FRIENDLY_NAME)
        .ok_or_else(|| "endpoint has no device-interface friendly name".to_owned())?;
    if current != name {
        write_string(&store, &PKEY_DEVICE_INTERFACE_FRIENDLY_NAME, name)?;
    }
    let deadline = Instant::now() + NAME_SETTLE_TIMEOUT;
    loop {
        let display = property_string(&store, &PKEY_Device_FriendlyName)
            .ok_or_else(|| "endpoint has no composed friendly name".to_owned())?;
        if display_name_matches(&display, name) {
            return Ok(display);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Windows still reports {display:?} instead of {name:?}"
            ));
        }
        std::thread::sleep(NAME_POLL_INTERVAL);
    }
}

/// Windows composes "speakers (device name)" from the endpoint description and
/// the adapter name. Only the parenthesised adapter name is user text. The
/// description is a fixed form-factor word, so the first " (" delimits it even
/// when the user name itself contains " (".
pub(super) fn display_name_matches(display: &str, name: &str) -> bool {
    if display == name {
        return true;
    }
    match display
        .strip_suffix(')')
        .and_then(|rest| rest.find(" (").map(|at| &rest[at + 2..]))
    {
        Some(adapter) => adapter == name,
        None => false,
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator, String> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| format!("CoCreateInstance(MMDeviceEnumerator): {error}"))
}

fn get_device(enumerator: &IMMDeviceEnumerator, endpoint_id: &str) -> Result<IMMDevice, String> {
    unsafe { enumerator.GetDevice(&HSTRING::from(endpoint_id)) }
        .map_err(|error| format!("IMMDeviceEnumerator::GetDevice({endpoint_id}): {error}"))
}

fn property_string(store: &IPropertyStore, key: &PROPERTYKEY) -> Option<String> {
    let property = unsafe { store.GetValue(key) }.ok()?;
    let value = unsafe { &property.Anonymous.Anonymous };
    if value.vt != VT_LPWSTR {
        return None;
    }
    let pointer = unsafe { value.Anonymous.pwszVal };
    if pointer.is_null() {
        return None;
    }
    unsafe { pointer.to_string() }.ok()
}

fn write_string(store: &IPropertyStore, key: &PROPERTYKEY, text: &str) -> Result<(), String> {
    let variant = string_variant(text);
    unsafe { store.SetValue(key, &variant) }
        .map_err(|error| format!("IPropertyStore::SetValue: {error}"))?;
    unsafe { store.Commit() }.map_err(|error| format!("IPropertyStore::Commit: {error}"))
}

fn string_variant(text: &str) -> PROPVARIANT {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: CoTaskMemAlloc returns a task-allocator block that the
    // PROPVARIANT's Drop clears with PropVariantClear.
    let pointer = unsafe { CoTaskMemAlloc(bytes) } as *mut u16;
    assert!(!pointer.is_null(), "CoTaskMemAlloc failed");
    unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len()) };
    let mut variant = PROPVARIANT::default();
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = PWSTR(pointer);
    }
    variant
}
