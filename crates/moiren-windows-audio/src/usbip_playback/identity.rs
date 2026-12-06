use moiren_engine::node::VirtualEndpointId;
use std::collections::HashSet;

pub(super) const VENDOR_ID: u16 = 0x1209;
pub(super) const PRODUCT_ID: u16 = 0x0001;

pub(super) fn serial(id: VirtualEndpointId) -> String {
    // Stable across processes/reloads. usbip-win2 accepts at most 15 ASCII
    // alphanumerics, so the 128-bit project identity cannot be sent verbatim.
    let hash = id
        .to_bytes()
        .into_iter()
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
    format!("M{:014X}", hash & 0x00ff_ffff_ffff_ffff)
}

pub(super) fn attach_port(output: &str) -> Option<u16> {
    let value = output.trim();
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        return value.parse().ok().filter(|port| *port != 0);
    }
    None
}

pub(super) fn owned_port(
    output: &str,
    location: &str,
    serial: &str,
    expected_port: Option<u16>,
) -> Option<u16> {
    let mut port = None;
    let mut seen = HashSet::new();
    // usbip-win2 v0.9.8.1 prints an unindented Port heading per import.
    // Never borrow a location or serial line from the neighboring port.
    for row in output
        .split("\nPort ")
        .skip(if output.starts_with("Port ") { 0 } else { 1 })
    {
        let row = row.strip_prefix("Port ").unwrap_or(row);
        let mut lines = row.lines();
        let (number, state) = lines.next()?.split_once(": ")?;
        let number = attach_port(number)?;
        if !state.starts_with("device in use at ") || !seen.insert(number) {
            return None;
        }
        let mut locations = lines.clone().filter_map(|line| {
            line.trim()
                .strip_prefix("-> ")
                .filter(|value| value.starts_with("usbip://"))
        });
        let mut serials = lines.filter_map(|line| line.trim().strip_prefix("-> serial: "));
        if locations.next() == Some(location)
            && locations.next().is_none()
            && serials
                .next()
                .is_some_and(|value| value.eq_ignore_ascii_case(serial))
            && serials.next().is_none()
            && port.replace(number).is_some()
        {
            return None;
        }
    }
    port.filter(|number| expected_port.is_none_or(|expected| *number == expected))
}

pub(super) fn usb_instance_suffix(instance: &str) -> Option<&str> {
    let mut parts = instance.split('\\');
    let hardware_id = format!("VID_{VENDOR_ID:04X}&PID_{PRODUCT_ID:04X}");
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(bus), Some(hardware), Some(suffix), None)
            if bus.eq_ignore_ascii_case("USB")
                && hardware.eq_ignore_ascii_case(&hardware_id)
                && !suffix.is_empty() =>
        {
            Some(suffix)
        }
        _ => None,
    }
}

pub(super) fn usb_attachment_matches(
    instance: &str,
    serial: &str,
    vhci_port: u16,
    address: u32,
    hub: &str,
    controller: &str,
    controllers: &[impl AsRef<str>],
) -> bool {
    let Some(suffix) = usb_instance_suffix(instance) else {
        return false;
    };
    if suffix.eq_ignore_ascii_case(serial) {
        return true;
    }
    // Windows can replace the serial with a topology ID such as 2&HASH&0&1.
    // This fallback needs a unique controller because usbip.exe only reports
    // a hub port number, not a controller instance ID.
    let location_based = suffix.contains('&')
        && suffix
            .split('&')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut parts = hub.split('\\');
    location_based
        && address == u32::from(vhci_port)
        && parts
            .next()
            .is_some_and(|bus| bus.eq_ignore_ascii_case("USB"))
        && parts.next().is_some_and(|id| {
            ["ROOT_HUB", "ROOT_HUB20", "ROOT_HUB30"]
                .iter()
                .any(|hub| id.eq_ignore_ascii_case(hub))
        })
        && matches!(controllers, [only] if only.as_ref().eq_ignore_ascii_case(controller))
}

pub(super) fn matching_default_role<E>(
    id: &str,
    roles: impl IntoIterator<Item = (&'static str, Result<Option<String>, E>)>,
) -> Result<Option<&'static str>, E> {
    let mut query_error = None;
    for (role, result) in roles {
        match result {
            Ok(Some(default)) if default == id => return Ok(Some(role)),
            Ok(_) => {}
            Err(error) => query_error = Some(error),
        }
    }
    query_error.map_or(Ok(None), Err)
}
