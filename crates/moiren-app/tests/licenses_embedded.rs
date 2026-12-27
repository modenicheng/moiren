//! The license texts embedded into the application: non-empty, carrying
//! Moiren's MIT grant and the dependency notices the release ships, and free
//! of machine-specific paths. The Diagnostics viewer (`src/licenses.rs`)
//! reads these same constants at runtime.

use moiren_app::licenses::{self, LicenseDocument, MOIREN_LICENSE, THIRD_PARTY_LICENSES};

#[test]
fn moiren_license_is_the_mit_grant() {
    assert!(MOIREN_LICENSE.starts_with("MIT License\n"));
    assert!(MOIREN_LICENSE.contains("Copyright (c) 2026 Moiren Contributors"));
    assert!(MOIREN_LICENSE.contains("Permission is hereby granted, free of charge"));
    assert!(MOIREN_LICENSE.contains("THE SOFTWARE IS PROVIDED \"AS IS\""));
}

#[test]
fn third_party_notices_cover_the_shipped_components() {
    // The four parts of the generated file.
    for part in [
        "Part 1 - Package index",
        "Part 2 - Copyright notices per package",
        "Part 3 - License texts",
        "Part 4 - Non-Cargo assets and plugin ABI declarations",
    ] {
        assert!(THIRD_PARTY_LICENSES.contains(part), "missing {part:?}");
    }
    // Packages and assets the release depends on, by name (versions move).
    for component in [
        "gpui-pre ",
        "gpui-pre-windows",
        "usbip-audio",
        "Inter (embedded font)",
        "Cascadia Mono (embedded font)",
        "Tabler Icons (embedded SVG icons)",
        "mp3lame-sys",
        "lame-4.0/COPYING",
        "symphonia-core",
        "option-ext",
    ] {
        assert!(
            THIRD_PARTY_LICENSES.contains(component),
            "missing component {component:?}"
        );
    }
    // The weak-copyleft and standard texts in full.
    for text in [
        "Mozilla Public License Version 2.0",
        "GNU LESSER GENERAL PUBLIC LICENSE",
        "GNU LIBRARY GENERAL PUBLIC LICENSE",
        "SIL OPEN FONT LICENSE Version 1.1",
        "Apache License",
        "Permission is hereby granted, free of charge",
    ] {
        assert!(
            THIRD_PARTY_LICENSES.contains(text),
            "missing license text {text:?}"
        );
    }
    // Copyright notices of the vendored and git dependencies.
    assert!(THIRD_PARTY_LICENSES.contains("Copyright 2022 - 2025 Zed Industries, Inc."));
    assert!(THIRD_PARTY_LICENSES.contains("Copyright 2020 The Inter Project Authors"));
    // Cascadia Mono's OFL header carries Microsoft's copyright and the
    // reserved font name, verbatim from the upstream LICENSE.
    assert!(THIRD_PARTY_LICENSES.contains("Microsoft Corporation"));
    assert!(THIRD_PARTY_LICENSES.contains("Reserved Font Name Cascadia Code"));
    assert!(THIRD_PARTY_LICENSES.contains("Copyright (c) 2020-2026 Paweł Kuna"));
    // The plugin ABI declarations carry no upstream text and say so.
    assert!(THIRD_PARTY_LICENSES.contains("CLAP (CLear Audio Plugin)"));
    assert!(THIRD_PARTY_LICENSES.contains("VST3 (Steinberg VST3 SDK pluginterfaces)"));
}

#[test]
fn embedded_notices_carry_no_local_paths() {
    for (name, text) in [
        ("LICENSE", MOIREN_LICENSE),
        ("THIRD-PARTY-LICENSES.txt", THIRD_PARTY_LICENSES),
    ] {
        for needle in ["C:\\Users\\", "C:/Users/", "/home/", "/Users/", ".cargo"] {
            assert!(
                !text.contains(needle),
                "{name} leaks a local path: {needle:?}"
            );
        }
    }
}

#[test]
fn the_third_party_summary_counts_the_embedded_tables() {
    let summary = licenses::third_party_summary();
    assert!(summary.packages >= 400, "packages: {}", summary.packages);
    assert!(
        summary.expressions >= 20,
        "expressions: {}",
        summary.expressions
    );
    assert!(
        summary.copyleft_packages > 0,
        "copyleft packages: {}",
        summary.copyleft_packages
    );
    assert!(summary.copyleft_packages < summary.packages);
    assert_eq!(
        LicenseDocument::ThirdParty.text(),
        THIRD_PARTY_LICENSES,
        "the viewer shows the same embedded text"
    );
    assert_eq!(LicenseDocument::Moiren.text(), MOIREN_LICENSE);
}
