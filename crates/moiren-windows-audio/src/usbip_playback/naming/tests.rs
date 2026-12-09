use super::display_name_matches;

#[test]
fn composed_names_compare_the_adapter_part_only() {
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
fn a_user_name_that_ends_the_display_string_still_matches() {
    assert!(display_name_matches("扬声器 (My (Device))", "My (Device)"));
    assert!(!display_name_matches("扬声器 (My (Device))", "Device"));
}
