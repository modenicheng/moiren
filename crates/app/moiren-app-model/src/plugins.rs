//! The persisted half of a plugin binding. The plugin library, scan runtime
//! and descriptor resolution stay with the application service; only the
//! project-document value lives here.

use serde::{Deserialize, Serialize};

/// The project's stable plugin ID and optional saved state or factory preset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginAssignment {
    pub id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "preset_serde"
    )]
    pub preset: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_program: Option<u32>,
}

/// Zero-dependency RFC 4648 standard base64 codec for `Option<Vec<u8>>`.
/// Serializes presets as compact base64 strings (~1.33x overhead instead of
/// ~15x for pretty-printed JSON integer arrays) and still accepts legacy byte
/// arrays on deserialization for backwards compatibility.
mod preset_serde {
    use serde::{
        Deserializer, Serializer,
        de::{self, SeqAccess, Visitor},
    };
    use std::fmt;

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    fn encode_base64(input: &[u8]) -> String {
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        let (chunks, remainder) = input.as_chunks::<3>();
        for chunk in chunks {
            let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
            out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
            out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
            out.push(ALPHABET[(n & 0x3f) as usize] as char);
        }
        match remainder {
            [a] => {
                let n = u32::from(*a) << 16;
                out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
                out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
                out.push('=');
                out.push('=');
            }
            [a, b] => {
                let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
                out.push(ALPHABET[((n >> 18) & 0x3f) as usize] as char);
                out.push(ALPHABET[((n >> 12) & 0x3f) as usize] as char);
                out.push(ALPHABET[((n >> 6) & 0x3f) as usize] as char);
                out.push('=');
            }
            _ => {}
        }
        out
    }

    fn decode_val(byte: u8) -> Result<u8, &'static str> {
        match byte {
            b'A'..=b'Z' => Ok(byte - b'A'),
            b'a'..=b'z' => Ok(byte - b'a' + 26),
            b'0'..=b'9' => Ok(byte - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err("invalid base64 character"),
        }
    }

    fn decode_base64(input: &str) -> Result<Vec<u8>, &'static str> {
        let bytes = input.as_bytes();
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        if !bytes.len().is_multiple_of(4) {
            return Err("invalid base64 length");
        }
        let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
        let total_chunks = bytes.len() / 4;
        let (chunks, _) = bytes.as_chunks::<4>();
        for (idx, chunk) in chunks.iter().enumerate() {
            let is_last = idx + 1 == total_chunks;
            let a = decode_val(chunk[0])?;
            let b = decode_val(chunk[1])?;
            match (chunk[2], chunk[3]) {
                (b'=', b'=') if is_last => {
                    if (b & 0x0f) != 0 {
                        return Err("non-zero base64 padding bits");
                    }
                    out.push((a << 2) | (b >> 4));
                }
                (c_byte, b'=') if is_last => {
                    let c = decode_val(c_byte)?;
                    if (c & 0x03) != 0 {
                        return Err("non-zero base64 padding bits");
                    }
                    out.push((a << 2) | (b >> 4));
                    out.push((b << 4) | (c >> 2));
                }
                (b'=', _) => return Err("unexpected base64 padding"),
                (c_byte, d_byte) => {
                    let c = decode_val(c_byte)?;
                    let d = decode_val(d_byte)?;
                    out.push((a << 2) | (b >> 4));
                    out.push((b << 4) | (c >> 2));
                    out.push((c << 6) | d);
                }
            }
        }
        Ok(out)
    }

    pub fn serialize<S>(value: &Option<Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(bytes) => serializer.serialize_str(&encode_base64(bytes)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct PresetVisitor;

        impl<'de> Visitor<'de> for PresetVisitor {
            type Value = Option<Vec<u8>>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("null, a base64 string, or a legacy byte array")
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }

            fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
            where
                D: Deserializer<'de>,
            {
                deserializer.deserialize_any(self)
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                decode_base64(v).map(Some).map_err(E::custom)
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut bytes = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(b) = seq.next_element::<u8>()? {
                    bytes.push(b);
                }
                Ok(Some(bytes))
            }
        }

        deserializer.deserialize_any(PresetVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::PluginAssignment;

    #[test]
    fn preset_round_trips_as_base64_and_reads_legacy_byte_arrays() {
        for len in [0usize, 1, 2, 3, 4, 1025] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 % 256) as u8).collect();
            let assignment = PluginAssignment {
                id: "com.example.plugin".into(),
                preset: Some(bytes.clone()),
                preset_program: None,
            };
            let json = serde_json::to_string(&assignment).unwrap();
            assert!(
                json.contains("\"preset\":\""),
                "expected base64 string for len={len}, got: {json}"
            );
            let parsed: PluginAssignment = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed.preset.as_deref(), Some(bytes.as_slice()));
        }

        let legacy = r#"{"id":"com.example.legacy","preset":[0,1,255,42]}"#;
        let parsed: PluginAssignment = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.preset.as_deref(), Some(&[0u8, 1, 255, 42][..]));

        let null_preset = r#"{"id":"com.example.null","preset":null}"#;
        let parsed: PluginAssignment = serde_json::from_str(null_preset).unwrap();
        assert_eq!(parsed.preset, None);

        let absent = r#"{"id":"com.example.none"}"#;
        let parsed: PluginAssignment = serde_json::from_str(absent).unwrap();
        assert_eq!(parsed.preset, None);
        assert!(!serde_json::to_string(&parsed).unwrap().contains("preset"));

        for bad in [
            r#"{"id":"x","preset":"abc"}"#,
            r#"{"id":"x","preset":"ab$="}"#,
            r#"{"id":"x","preset":"===="}"#,
            r#"{"id":"x","preset":"AB=="}"#,
        ] {
            assert!(
                serde_json::from_str::<PluginAssignment>(bad).is_err(),
                "expected base64 error for {bad}"
            );
        }
    }

    #[test]
    fn preset_base64_matches_rfc4648_vectors() {
        for (bytes, encoded) in [
            (b"".as_slice(), ""),
            (b"f".as_slice(), "Zg=="),
            (b"fo".as_slice(), "Zm8="),
            (b"foo".as_slice(), "Zm9v"),
            (b"foob".as_slice(), "Zm9vYg=="),
            (b"fooba".as_slice(), "Zm9vYmE="),
            (b"foobar".as_slice(), "Zm9vYmFy"),
        ] {
            let assignment = PluginAssignment {
                id: "com.example.vectors".into(),
                preset: Some(bytes.to_vec()),
                preset_program: None,
            };
            let json: serde_json::Value = serde_json::to_value(&assignment).unwrap();
            assert_eq!(json["preset"], encoded, "encode {bytes:?}");
            let decoded: PluginAssignment = serde_json::from_value(json).unwrap();
            assert_eq!(decoded.preset.as_deref(), Some(bytes));
        }
    }
}
