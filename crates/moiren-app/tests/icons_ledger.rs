//! Ledger guard for the icon asset manifest (audit 2026-12-10 B-1/B-3/B-4/H-7).
//!
//! `assets/icons/manifest.json` is the provenance ledger for every SVG
//! embedded from `assets/icons/`; the i18n ledger (`tests/i18n_ledger.rs`)
//! set the precedent that a ledger without a guard drifts silently. This
//! test pins the ledger to disk:
//!
//! 1. every svg under `assets/icons/` has exactly one manifest entry, and
//!    every entry names a file on disk;
//! 2. every `sha256` matches the file it names. Bytes are hashed after
//!    CRLF→LF normalization: `.gitattributes` keeps the blobs at LF, but a
//!    `core.autocrlf=true` checkout materializes CRLF in the working tree,
//!    and the recorded values must hold on either platform;
//! 3. the ledger's shape stays honest: Tabler entries carry `url`,
//!    `license`, and `sha256`; an entry without a `sha256` must carry a
//!    `note` explaining why — the exemption channel for glyphs drawn by
//!    hand with no upstream source (`fader-scale.svg`);
//! 4. version records follow one policy: a per-icon `collection_version`
//!    is recorded where the import evidence pins it (a repository url's
//!    release tag must equal the entry's version), an entry without one
//!    must carry a `note` and inherits the top-level `collection_version`
//!    by fallback, and the top-level version the fallback leans on exists;
//! 5. `assets/icons/README.md` documents the hash convention, the
//!    exemption channel, and the fallback — the prose cannot silently
//!    diverge from what this test enforces.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// One manifest entry; absent optional fields stay `None`.
struct Entry {
    file: String,
    icon: String,
    url: Option<String>,
    collection_version: Option<String>,
    license: Option<String>,
    sha256: Option<String>,
    note: Option<String>,
}

/// The parsed ledger: the top-level fallback version plus every entry.
struct Ledger {
    top_version: Option<String>,
    entries: Vec<Entry>,
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo test sets CARGO_MANIFEST_DIR"))
}

fn icons_dir() -> PathBuf {
    manifest_dir().join("assets").join("icons")
}

fn read_ledger() -> Ledger {
    let text = fs::read_to_string(icons_dir().join("manifest.json"))
        .expect("readable assets/icons/manifest.json");
    parse_ledger(&text)
}

/// Parse the ledger, failing loudly on structural drift so the file cannot
/// silently restructure around the fields this guard reads.
fn parse_ledger(text: &str) -> Ledger {
    let value: Value = serde_json::from_str(text).expect("manifest.json parses as JSON");
    let top_version = string_field(&value, "collection_version", "(top level)");
    let icons = value
        .get("icons")
        .and_then(Value::as_array)
        .expect("manifest.json has an `icons` array");
    let entries = icons
        .iter()
        .map(|icon| {
            let file =
                string_field(icon, "file", "(unnamed entry)").expect("manifest entry has a `file`");
            Entry {
                icon: string_field(icon, "icon", &file)
                    .unwrap_or_else(|| panic!("manifest entry {file:?} has an `icon`")),
                url: string_field(icon, "url", &file),
                collection_version: string_field(icon, "collection_version", &file),
                license: string_field(icon, "license", &file),
                sha256: string_field(icon, "sha256", &file),
                note: string_field(icon, "note", &file),
                file,
            }
        })
        .collect();
    Ledger {
        top_version,
        entries,
    }
}

/// The value of a top-level object field as a string.
fn string_field(object: &Value, key: &str, context: &str) -> Option<String> {
    object.get(key).map(|value| {
        value
            .as_str()
            .unwrap_or_else(|| panic!("manifest {context} field {key:?} is not a string"))
            .to_string()
    })
}

/// The svg file names under `assets/icons/`.
fn disk_svg_files() -> BTreeSet<String> {
    let dir = icons_dir();
    let mut files = BTreeSet::new();
    for child in fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("readable {}: {error}", dir.display()))
        .flatten()
    {
        let path = child.path();
        if path.extension().is_some_and(|extension| extension == "svg") {
            files.insert(file_name(&path));
        }
    }
    files
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .expect("walked file has a name")
        .to_string_lossy()
        .into_owned()
}

/// sha256 over the bytes after CRLF→LF normalization.
fn normalized_sha256(bytes: &[u8]) -> String {
    let mut normalized = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 1; // a CR feeding an LF is line-ending noise, not content
        }
        normalized.push(bytes[index]);
        index += 1;
    }
    let digest = Sha256::digest(&normalized);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// A `X.Y.Z` numeric release version.
fn is_release_version(value: &str) -> bool {
    let segments: Vec<&str> = value.split('.').collect();
    segments.len() == 3
        && segments
            .iter()
            .all(|segment| !segment.is_empty() && segment.bytes().all(|byte| byte.is_ascii_digit()))
}

/// The release version pinned by a tabler-icons repository raw url
/// (`https://raw.githubusercontent.com/tabler/tabler-icons/v<X>/…`).
fn url_pinned_version(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://raw.githubusercontent.com/tabler/tabler-icons/")?;
    let tag = rest.split('/').next()?;
    tag.strip_prefix('v')
        .filter(|version| is_release_version(version))
        .map(str::to_string)
}

#[test]
fn every_icon_file_has_exactly_one_ledger_entry() {
    let ledger = read_ledger();
    let disk = disk_svg_files();
    let mut listed = BTreeSet::new();
    let mut duplicated = Vec::new();
    for entry in &ledger.entries {
        if !listed.insert(entry.file.clone()) {
            duplicated.push(entry.file.clone());
        }
    }
    let unrecorded: Vec<&String> = disk.difference(&listed).collect();
    let phantom: Vec<&String> = listed.difference(&disk).collect();
    assert!(
        duplicated.is_empty() && unrecorded.is_empty() && phantom.is_empty(),
        "icon ledger drifted from disk:\n  duplicated entries: {duplicated:?}\n  \
         svg files without an entry: {unrecorded:?}\n  \
         entries without a file: {phantom:?}"
    );
}

#[test]
fn recorded_sha256_matches_disk_bytes() {
    let ledger = read_ledger();
    let mut stale = Vec::new();
    let mut malformed = Vec::new();
    for entry in &ledger.entries {
        let Some(expected) = entry.sha256.as_deref() else {
            continue;
        };
        let well_formed = expected.len() == 64
            && expected
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !well_formed {
            malformed.push(entry.file.clone());
            continue;
        }
        let path = icons_dir().join(&entry.file);
        let bytes =
            fs::read(&path).unwrap_or_else(|error| panic!("readable {}: {error}", path.display()));
        let actual = normalized_sha256(&bytes);
        if actual != expected {
            stale.push(format!(
                "{}: manifest {expected} != disk {actual}",
                entry.file
            ));
        }
    }
    assert!(
        malformed.is_empty(),
        "entries whose sha256 is not 64 lowercase hex digits (recompute it over the \
         CRLF→LF-normalized file bytes): {malformed:?}"
    );
    assert!(
        stale.is_empty(),
        "entries whose sha256 no longer matches the file on disk (if the change is \
         intended, re-derive the hash; if not, restore the file):\n{}",
        stale.join("\n")
    );
}

#[test]
fn ledger_entries_keep_an_honest_shape() {
    let ledger = read_ledger();
    let mut broken = Vec::new();
    for entry in &ledger.entries {
        let is_custom = entry.icon.starts_with("custom:");
        let note = entry
            .note
            .as_deref()
            .is_some_and(|note| !note.trim().is_empty());
        if is_custom {
            // Hand-drawn glyphs: the note is the whole provenance record.
            if entry.url.is_some() || entry.sha256.is_some() || !note {
                broken.push(format!(
                    "{}: custom icons carry a note and no url/sha256",
                    entry.file
                ));
            }
        } else {
            // Tabler glyphs: url, MIT license and sha256 are the baseline;
            // the note is the exemption channel for anything missing.
            if entry.url.is_none() || entry.license.as_deref() != Some("MIT") {
                broken.push(format!(
                    "{}: Tabler entries carry a url and the MIT license",
                    entry.file
                ));
            }
            if entry.sha256.is_none() && !note {
                broken.push(format!(
                    "{}: no sha256 and no note — record the hash or the exemption",
                    entry.file
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "ledger entries whose shape contradicts README.md's rules:\n{}",
        broken.join("\n")
    );
}

#[test]
fn version_records_follow_the_declared_policy() {
    let ledger = read_ledger();
    let top = ledger
        .top_version
        .as_deref()
        .filter(|version| is_release_version(version))
        .expect("manifest.json records a top-level X.Y.Z collection_version (the fallback target)");

    let mut broken = Vec::new();
    for entry in &ledger.entries {
        if let Some(version) = entry.collection_version.as_deref() {
            if !is_release_version(version) {
                broken.push(format!(
                    "{}: collection_version {version:?} is not X.Y.Z",
                    entry.file
                ));
            }
            if let Some(pinned) = entry.url.as_deref().and_then(url_pinned_version)
                && version != pinned
            {
                broken.push(format!(
                    "{}: collection_version {version:?} contradicts the {pinned:?} its url pins",
                    entry.file
                ));
            }
        } else if !entry.icon.starts_with("custom:") {
            let note = entry
                .note
                .as_deref()
                .is_some_and(|note| !note.trim().is_empty());
            if !note {
                broken.push(format!(
                    "{}: no collection_version and no note — record the version that the \
                     import evidence pins, or a note pointing at the top-level {top} fallback",
                    entry.file
                ));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "version records that contradict README.md's policy:\n{}",
        broken.join("\n")
    );
}

/// README.md must keep describing the rules this test enforces. The anchors
/// are the load-bearing terms: deleting any of the documented conventions
/// (hash normalization, the hand-drawn exemption, the version fallback)
/// breaks this test instead of letting prose and guard drift apart.
#[test]
fn readme_documents_the_enforced_rules() {
    let readme =
        fs::read_to_string(icons_dir().join("README.md")).expect("readable assets/icons/README.md");
    for anchor in [
        "manifest.json",
        "sha256",
        "CRLF",
        "note",
        "hand-drawn",
        "collection_version",
        "fallback",
    ] {
        assert!(
            readme.contains(anchor),
            "assets/icons/README.md no longer mentions {anchor:?}; keep it in sync with \
             the rules tests/icons_ledger.rs enforces"
        );
    }
}
