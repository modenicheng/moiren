use super::identity::{attach_port, matching_default_role, owned_port, usb_instance_suffix};

const SERIAL: &str = "MOIRENABC123";
const LOCATION: &str = "usbip://127.0.0.1:54321/1-1";

fn port_row(port: u32, location: &str, serial: &str) -> String {
    format!(
        "Port {port:02}: device in use at High Speed\r\n\
         Unknown product\r\n\
         \x20 -> {location}\r\n\
         \x20 -> remote bus/dev: 001/001\r\n\
         \x20 -> serial: {serial}\r\n\
         \x20 -> mode: zero-copy\r\n"
    )
}

#[test]
fn terse_attach_requires_one_positive_port() {
    assert_eq!(attach_port("04\r\n"), Some(4));
    for output in ["", "0", "-1", "65536", "2\n3", "attached to port 4"] {
        assert_eq!(attach_port(output), None, "{output:?}");
    }
}

#[test]
fn ownership_requires_port_location_and_serial_from_the_same_row() {
    let wrong_serial = port_row(2, LOCATION, "OTHER");
    let wrong_location = port_row(3, "usbip://127.0.0.1:54320/1-1", SERIAL);
    let rows = format!(
        "{wrong_serial}{wrong_location}{}",
        port_row(4, LOCATION, SERIAL)
    );
    assert_eq!(owned_port(&rows, LOCATION, SERIAL, Some(4)), Some(4));
    assert_eq!(owned_port(&rows, LOCATION, SERIAL, Some(2)), None);
    assert_eq!(owned_port(&rows, LOCATION, SERIAL, None), Some(4));
    assert_eq!(
        owned_port(
            &format!("{wrong_serial}{wrong_location}"),
            LOCATION,
            SERIAL,
            None
        ),
        None
    );
    assert_eq!(
        owned_port(&rows, "usbip://127.0.0.1:54321/1-11", SERIAL, None),
        None
    );
}

#[test]
fn ambiguous_or_malformed_ownership_does_not_authorize_detach() {
    let duplicate = format!(
        "{}{}",
        port_row(1, LOCATION, SERIAL),
        port_row(2, LOCATION, SERIAL)
    );
    assert_eq!(owned_port(&duplicate, LOCATION, SERIAL, Some(1)), None);
    let reused_number = format!(
        "{}{}",
        port_row(1, LOCATION, SERIAL),
        port_row(1, LOCATION, "OTHER")
    );
    assert_eq!(owned_port(&reused_number, LOCATION, SERIAL, Some(1)), None);
    assert_eq!(
        owned_port(&port_row(0, LOCATION, SERIAL), LOCATION, SERIAL, None),
        None
    );
}

#[test]
fn pnp_identity_checks_the_whole_usb_device_and_serial() {
    assert_eq!(
        usb_instance_suffix(r"usb\vid_1209&pid_0001\moirenabc123"),
        Some("moirenabc123"),
    );
    for unrelated in [
        r"USB\VID_1209&PID_0001&MI_00\MOIRENABC123",
        r"USB\VID_1209&PID_0001\MOIRENABC123\EXTRA",
        r"USB\VID_1209&PID_0002\MOIRENABC123",
        r"SWD\VID_1209&PID_0001\MOIRENABC123",
    ] {
        assert_eq!(usb_instance_suffix(unrelated), None);
    }
}

#[test]
fn attachment_matches_location_based_pnp_ids_only_on_the_owned_root_port() {
    use super::identity::usb_attachment_matches;

    let location_id = r"USB\VID_1209&PID_0001\2&3B7C36A2&0&1";
    let serial_id = r"USB\VID_1209&PID_0001\MOIRENABC123";
    let root = r"USB\ROOT_HUB30\1&2b53a856&0&0";
    let controller = r"ROOT\USB\0000";
    let matches = |instance, address, hub, parent, controllers: &[&str]| {
        usb_attachment_matches(instance, SERIAL, 1, address, hub, parent, controllers)
    };

    assert!(matches(location_id, 1, root, controller, &[controller]));
    assert!(matches(serial_id, 1, root, controller, &[controller]));
    assert!(!matches(location_id, 2, root, controller, &[controller]));
    assert!(!matches(location_id, 1, root, controller, &[]));
    assert!(!matches(
        location_id,
        1,
        root,
        controller,
        &[r"ROOT\USB\0001"],
    ));
    assert!(!matches(
        location_id,
        1,
        root,
        controller,
        &[controller, r"ROOT\USB\0001"],
    ));
    assert!(!matches(
        location_id,
        1,
        r"USB\VID_1234&PID_0001\HUB123",
        controller,
        &[controller],
    ));
    assert!(!matches(
        r"USB\VID_1209&PID_0001\OTHERIMPORT",
        1,
        root,
        controller,
        &[controller],
    ));
}

#[test]
fn exact_endpoint_in_any_default_role_takes_priority_over_failed_queries() {
    let roles = [
        ("console", Err("query failed")),
        ("multimedia", Ok(Some("other".to_owned()))),
        ("communications", Ok(Some("owned".to_owned()))),
    ];
    assert_eq!(
        matching_default_role("owned", roles),
        Ok(Some("communications"))
    );
}

#[test]
fn failed_default_query_cannot_be_reported_as_verified_safe() {
    let roles = [
        ("console", Ok(None)),
        ("multimedia", Err("query failed")),
        ("communications", Ok(Some("other".to_owned()))),
    ];
    assert_eq!(matching_default_role("owned", roles), Err("query failed"));
}

#[test]
fn render_configuration_is_render_only_and_uses_the_requested_name_and_layout() {
    use usbip_audio::{UsbDevice, uac2::Uac2Device};

    for channels in [1, 2] {
        let config = super::render_config("M123".into(), "Game audio", channels);
        let device = Uac2Device::new(
            config,
            super::pcm::Streams::new(channels, Default::default()),
        )
        .unwrap();
        assert_eq!(device.config().sample_rate, 48_000);
        assert_eq!(device.config().playback_channels, channels);
        assert_eq!(device.config().product, "Game audio");
        assert_eq!(device.config().capture_channels, 0);
        assert!(device.iso_endpoint(1).is_some());
        assert!(device.iso_endpoint(0x82).is_none());
        assert!(
            device
                .configuration_descriptor()
                .windows(6)
                .any(|d| d == [6, 0x24, 2, 1, 4, 24])
        );
    }
}
