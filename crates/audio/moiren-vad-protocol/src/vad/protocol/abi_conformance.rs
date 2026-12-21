//! The kernel header `driver/vad/include/moiren_vad.h` is the wire contract's
//! canonical owner. These tests parse it and fail whenever the Rust mirror
//! drifts, instead of letting a one-sided edit compile green everywhere and
//! mismatch IOCTLs or layouts on hardware.
use super::*;
use std::collections::HashMap;

// Six levels up reach the repository root from crates/audio/<crate>/src/vad/protocol.
const HEADER: &str = include_str!("../../../../../../driver/vad/include/moiren_vad.h");

/// Collapse line continuations so multi-line defines parse as one record.
fn normalized() -> String {
    HEADER.replace("\r\n", "\n").replace("\\\n", " ")
}

/// Plain numeric `#define` values; expression-valued defines are skipped and
/// covered by dedicated tests below.
fn defines() -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for line in normalized().lines() {
        let Some(rest) = line.trim().strip_prefix("#define ") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let (Some(name), Some(value), None) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let digits = value.strip_suffix('u').unwrap_or(value);
        let parsed = if let Some(hex) = digits.strip_prefix("0x") {
            u64::from_str_radix(hex, 16)
        } else {
            digits.parse::<u64>()
        };
        if let Ok(number) = parsed {
            map.insert(name.to_string(), number);
        }
    }
    map
}

/// `static_assert(sizeof(NAME) == N)` records the ABI's authoritative layout
/// sizes; the header compiler enforces them for C, this map for Rust.
fn struct_sizes() -> HashMap<String, u64> {
    let mut map = HashMap::new();
    for line in HEADER.lines() {
        let Some(rest) = line.trim().strip_prefix("static_assert(sizeof(") else {
            continue;
        };
        let Some(split) = rest.find(") == ") else {
            continue;
        };
        if let Ok(size) = rest[split + 5..].trim_end_matches(");").parse::<u64>() {
            map.insert(rest[..split].to_string(), size);
        }
    }
    map
}

/// Every `VAD_OFFSET(type, field, offset)` record the header publishes, keyed
/// by `(type, field)`. The header's own `offsetof` static_asserts keep C true;
/// this map feeds the Rust mirror check below.
fn field_offsets() -> HashMap<(String, String), u64> {
    let mut map = HashMap::new();
    for line in normalized().lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("VAD_OFFSET(") else {
            continue;
        };
        let body = rest
            .strip_suffix(");")
            .unwrap_or_else(|| panic!("malformed VAD_OFFSET record: {trimmed}"));
        let parts: Vec<&str> = body.split(',').map(str::trim).collect();
        let [type_name, field, offset] = parts.as_slice() else {
            panic!("malformed VAD_OFFSET record: {trimmed}");
        };
        let offset = offset
            .parse::<u64>()
            .unwrap_or_else(|_| panic!("VAD_OFFSET offset is not a literal: {trimmed}"));
        assert!(
            map.insert((type_name.to_string(), field.to_string()), offset)
                .is_none(),
            "duplicate VAD_OFFSET record: {trimmed}"
        );
    }
    map
}

/// The Rust codec constant that encodes one header-published field offset.
fn codec_field_offset(type_name: &str, field: &str) -> Option<usize> {
    Some(match (type_name, field) {
        ("MOIREN_VAD_CREATE_REQUEST", "StableId") => CREATE_REQUEST_STABLE_ID_OFFSET,
        ("MOIREN_VAD_CREATE_REQUEST", "AllowDefault") => CREATE_REQUEST_ALLOW_DEFAULT_OFFSET,
        ("MOIREN_VAD_CREATE_REQUEST", "Name") => CREATE_REQUEST_NAME_OFFSET,
        ("MOIREN_VAD_ENDPOINT_REQUEST", "SessionEpoch") => ENDPOINT_REQUEST_SESSION_EPOCH_OFFSET,
        ("MOIREN_VAD_ENDPOINT_REQUEST", "EndpointGeneration") => {
            ENDPOINT_REQUEST_ENDPOINT_GENERATION_OFFSET
        }
        ("MOIREN_VAD_GATE_REQUEST", "Open") => GATE_REQUEST_OPEN_OFFSET,
        ("MOIREN_VAD_GATE_REQUEST", "GateEpoch") => GATE_REQUEST_GATE_EPOCH_OFFSET,
        ("MOIREN_VAD_CAPABILITIES", "SessionEpoch") => CAPABILITIES_SESSION_EPOCH_OFFSET,
        ("MOIREN_VAD_CAPABILITIES", "MaxPacketFrames") => CAPABILITIES_MAX_PACKET_FRAMES_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "SessionEpoch") => SNAPSHOT_SESSION_EPOCH_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "EndpointGeneration") => {
            SNAPSHOT_ENDPOINT_GENERATION_OFFSET
        }
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "StreamGeneration") => SNAPSHOT_STREAM_GENERATION_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "GateEpoch") => SNAPSHOT_GATE_EPOCH_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "StableId") => SNAPSHOT_STABLE_ID_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "SampleFormat") => SNAPSHOT_SAMPLE_FORMAT_OFFSET,
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", "DroppedPackets") => SNAPSHOT_DROPPED_PACKETS_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Size") => HEADER_SIZE_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Version") => HEADER_VERSION_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "EndpointId") => CREATE_DEFERRED_ENDPOINT_ID_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Kind") => CREATE_DEFERRED_KIND_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Intent") => CREATE_DEFERRED_INTENT_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Channels") => CREATE_DEFERRED_CHANNELS_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Reserved0") => CREATE_DEFERRED_RESERVED0_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "SessionEpoch") => CREATE_DEFERRED_SESSION_EPOCH_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Reserved1") => CREATE_DEFERRED_RESERVED1_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "StableId") => CREATE_DEFERRED_STABLE_ID_OFFSET,
        ("MOIREN_VAD_CREATE_DEFERRED", "Reserved2") => CREATE_DEFERRED_RESERVED2_OFFSET,
        ("MOIREN_VAD_PCM_HEADER", "Sequence") => PCM_HEADER_SEQUENCE_OFFSET,
        ("MOIREN_VAD_PCM_HEADER", "Qpc") => PCM_HEADER_QPC_OFFSET,
        ("MOIREN_VAD_PCM_HEADER", "SampleFormat") => PCM_HEADER_SAMPLE_FORMAT_OFFSET,
        ("MOIREN_VAD_PCM_HEADER", "Frames") => PCM_HEADER_FRAMES_OFFSET,
        ("MOIREN_VAD_PCM_HEADER", "Channels") => PCM_HEADER_CHANNELS_OFFSET,
        _ => return None,
    })
}

fn header_define(header: &HashMap<String, u64>, name: &str) -> u64 {
    *header
        .get(name)
        .unwrap_or_else(|| panic!("header define {name} missing or not a plain literal"))
}

#[test]
fn scalar_constants_match_header() {
    let header = defines();
    let cases = [
        ("MOIREN_VAD_ABI_VERSION", ABI_VERSION as u64),
        ("MOIREN_VAD_MAX_ENDPOINTS", MAX_ENDPOINTS as u64),
        ("MOIREN_VAD_MAX_STREAMS_PER_PIN", MAX_STREAMS_PER_PIN as u64),
        ("MOIREN_VAD_SAMPLE_RATE", SAMPLE_RATE as u64),
        ("MOIREN_VAD_REQUEST_SLOTS", REQUEST_SLOTS as u64),
        ("MOIREN_VAD_MAX_PACKET_FRAMES", MAX_PACKET_FRAMES as u64),
        ("MOIREN_VAD_MAX_NAME_UNITS", MAX_NAME_UNITS as u64),
        ("MOIREN_VAD_CAP_RAW_PDO", CAP_RAW_PDO as u64),
        ("MOIREN_VAD_CAP_POLICY_STAGED", CAP_POLICY_STAGED as u64),
        ("MOIREN_VAD_CAP_AUDIO", CAP_AUDIO as u64),
        ("MOIREN_VAD_CAP_STREAMS", CAP_STREAMS as u64),
        ("MOIREN_VAD_CAP_PCM", CAP_PCM as u64),
        ("MOIREN_VAD_CAP_CREATE_DEFERRED", CAP_CREATE_DEFERRED as u64),
        ("MOIREN_VAD_FORMAT_PCM16", FORMAT_PCM16 as u64),
        ("MOIREN_VAD_FORMAT_FLOAT32", FORMAT_FLOAT32 as u64),
        ("MOIREN_VAD_INTENT_PLAYBACK", Intent::Playback as u64),
        ("MOIREN_VAD_INTENT_MICROPHONE", Intent::Microphone as u64),
        ("MOIREN_VAD_STATE_PRESENT", PdoState::Present as u64),
        ("MOIREN_VAD_STATE_REMOVING", PdoState::Removing as u64),
        ("MOIREN_VAD_STATE_REMOVED", PdoState::Removed as u64),
        ("MOIREN_VAD_STATE_CREATING", PdoState::Creating as u64),
        ("MOIREN_VAD_STREAM_CLOSED", StreamState::Closed as u64),
        ("MOIREN_VAD_STREAM_PAUSED", StreamState::Paused as u64),
        ("MOIREN_VAD_STREAM_RUNNING", StreamState::Running as u64),
    ];
    for (name, value) in cases {
        assert_eq!(
            header_define(&header, name),
            value,
            "{name} disagrees with protocol.rs"
        );
    }
}

#[test]
fn ioctl_codes_match_header() {
    let header = defines();
    let cases = [
        ("IOCTL_MOIREN_VAD_CAPABILITIES", IOCTL_CAPABILITIES),
        ("IOCTL_MOIREN_VAD_CREATE", IOCTL_CREATE),
        ("IOCTL_MOIREN_VAD_QUERY", IOCTL_QUERY),
        ("IOCTL_MOIREN_VAD_REMOVE", IOCTL_REMOVE),
        ("IOCTL_MOIREN_VAD_SET_GATE", IOCTL_SET_GATE),
        ("IOCTL_MOIREN_VAD_READ_PCM", IOCTL_READ_PCM),
        ("IOCTL_MOIREN_VAD_WRITE_PCM", IOCTL_WRITE_PCM),
    ];
    for (name, value) in cases {
        assert_eq!(
            header_define(&header, name),
            value as u64,
            "{name} disagrees with protocol.rs"
        );
    }
}

#[test]
fn wire_struct_sizes_match_header() {
    let header = struct_sizes();
    let cases = [
        ("MOIREN_VAD_CAPABILITIES", CAPABILITIES_SIZE),
        ("MOIREN_VAD_ENDPOINT_SNAPSHOT", SNAPSHOT_SIZE),
        ("MOIREN_VAD_CREATE_REQUEST", CREATE_SIZE),
        ("MOIREN_VAD_ENDPOINT_REQUEST", ENDPOINT_REQUEST_SIZE),
        ("MOIREN_VAD_GATE_REQUEST", GATE_REQUEST_SIZE),
        ("MOIREN_VAD_PCM_HEADER", PCM_HEADER_SIZE),
    ];
    for (name, value) in cases {
        let size = *header
            .get(name)
            .unwrap_or_else(|| panic!("header static_assert for {name} missing"));
        assert_eq!(size, value as u64, "{name} disagrees with protocol.rs");
    }
}

#[test]
fn wire_field_offsets_match_header_vad_offset_records() {
    let header = field_offsets();
    assert_eq!(header.len(), 32, "header VAD_OFFSET record count changed");
    for ((type_name, field), &offset) in &header {
        let rust = codec_field_offset(type_name, field).unwrap_or_else(|| {
            panic!("header VAD_OFFSET({type_name}, {field}) has no Rust codec mirror")
        });
        assert_eq!(
            offset, rust as u64,
            "VAD_OFFSET({type_name}, {field}) disagrees with protocol.rs"
        );
    }
    // The header publishes no VAD_OFFSET for these snapshot fields, so the
    // struct size is their only guard and the codec keeps inline offsets:
    // PacketFrames @92, LastStatus @96, StreamState @100, SilencePackets @112.
}

#[test]
fn max_pcm_bytes_derive_matches_header() {
    let header = defines();
    let frames = header_define(&header, "MOIREN_VAD_MAX_PACKET_FRAMES");
    assert_eq!(MAX_PCM_BYTES as u64, frames * 2 * 4);
}

#[test]
fn control_interface_guid_matches_header() {
    let text = normalized();
    let line = text
        .lines()
        .find(|line| line.contains("MOIREN_VAD_CONTROL_INTERFACE_GUID"))
        .expect("control interface GUID define present in header");
    let body = line[line.find('{').expect("GUID opening brace")..].replace("0x", "");
    let words: Vec<u128> = body
        .split(|c: char| !c.is_ascii_hexdigit())
        .filter(|token| !token.is_empty())
        .map(|token| u128::from_str_radix(token, 16).expect("hex word"))
        .collect();
    assert_eq!(words.len(), 11, "GUID data words: {words:?}");
    // Data1 (32) + Data2 (16) + Data3 (16) + Data4 (8x8) fill the u128 in
    // header word order; GUID::from_u128 reads the same layout.
    let mut value = (words[0] << 16) | words[1];
    value = (value << 16) | words[2];
    for word in &words[3..] {
        value = (value << 8) | word;
    }
    assert_eq!(value, CONTROL_INTERFACE_GUID_U128);
}
