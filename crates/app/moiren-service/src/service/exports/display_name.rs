//! How Windows composes an audio endpoint's displayed name.
//!
//! The endpoint property store keeps the device description and the adapter's
//! device-interface name separately; `PKEY_Device_FriendlyName` renders them as
//! `"<description> (<device name>)"`. Only the parenthesised part is the name a
//! user typed for the virtual device, so status comparisons must not require
//! the whole string to equal the requested name.

pub fn display_name_matches(display: &str, name: &str) -> bool {
    if display == name {
        return true;
    }
    // The description is a fixed form-factor word, so the first " (" delimits
    // it even when the device name itself contains " (".
    match display
        .strip_suffix(')')
        .and_then(|rest| rest.find(" (").map(|at| &rest[at + 2..]))
    {
        Some(adapter) => adapter == name,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::display_name_matches;

    #[test]
    fn only_the_parenthesised_device_name_is_compared() {
        for (display, name, expected) in [
            ("扬声器 (Moiren 播放 1)", "Moiren 播放 1", true),
            ("扬声器 (Moiren 播放 1)", "Moiren 播放 2", false),
            ("Speakers (Virtual Cable)", "Virtual Cable", true),
            ("Microphone", "Microphone", true),
            ("Speakers (A) (B)", "A) (B", true),
            ("Speakers (A) (B)", "B", false),
            ("Speakers (Unclosed", "Unclosed", false),
            ("", "", true),
        ] {
            assert_eq!(
                display_name_matches(display, name),
                expected,
                "display={display:?} name={name:?}"
            );
        }
    }

    #[test]
    fn a_device_name_containing_parentheses_still_matches() {
        assert!(display_name_matches("扬声器 (My (Device))", "My (Device)"));
        assert!(!display_name_matches("扬声器 (My (Device))", "Device"));
    }
}
