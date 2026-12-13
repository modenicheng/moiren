//! Drift guard for the pre-rendered branding assets under `assets/generated/`.
//!
//! `tools/gen-icons` writes `manifest.json` next to the artifacts, pinning the
//! SHA-256 of every input SVG, every produced file, and the generator source.
//! Any of the three changing without a regeneration fails here and prints the
//! regeneration command. This is the committed-artifact counterpart of
//! `icons_ledger.rs`: bytes on disk must agree with their recorded hashes.
//!
//! A module of the merged `tests` binary. Run:
//! cargo nextest -p moiren-app --test tests -E 'binary(=tests) & test(generated_assets::)'

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent() // crates
        .and_then(Path::parent) // workspace root
        .expect("CARGO_MANIFEST_DIR sits two levels below the workspace root")
        .to_path_buf()
}

fn generated_dir() -> PathBuf {
    repo_root().join("assets/generated")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Every violation collected before panicking, so one CI run shows the full
/// picture; each line ends with the regeneration command.
fn report(violations: &[String]) {
    if violations.is_empty() {
        return;
    }
    let regen = "cargo run --release --manifest-path tools/gen-icons/Cargo.toml";
    panic!(
        "assets/generated drifted from manifest.json ({} violation(s)); regenerate with `{regen}`:\n  - {}",
        violations.len(),
        violations.join("\n  - ")
    );
}

fn verify_table(
    manifest: &Value,
    key: &str,
    violations: &mut Vec<String>,
) -> Vec<(String, String)> {
    let Some(entries) = manifest.get(key).and_then(Value::as_object) else {
        violations.push(format!("manifest.json: missing or malformed {key:?} table"));
        return Vec::new();
    };
    let mut seen = Vec::new();
    for (rel, expected) in entries {
        let Some(expected) = expected.as_str() else {
            violations.push(format!(
                "manifest.json: {key}[{rel:?}] is not a sha256 string"
            ));
            continue;
        };
        seen.push((rel.clone(), expected.to_owned()));
        let path = repo_root().join(rel);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) => {
                violations.push(format!(
                    "{rel:?} is pinned in the manifest but missing on disk ({e})"
                ));
                continue;
            }
        };
        let actual = sha256_hex(&bytes);
        if actual != *expected {
            violations.push(format!("{rel:?} drifted from its manifest sha256"));
        }
    }
    seen
}

/// Manifest entries never removed while stray files stay unverified: walk the
/// generated tree and flag anything the manifest does not pin.
fn check_for_unpinned_files(manifest: &Value, violations: &mut Vec<String>) {
    let pinned: std::collections::BTreeSet<String> = ["inputs", "outputs", "generator"]
        .iter()
        .filter_map(|key| manifest.get(*key).and_then(Value::as_object))
        .flat_map(|table| table.keys().cloned())
        .collect();

    fn walk(
        dir: &Path,
        root: &Path,
        pinned: &std::collections::BTreeSet<String>,
        out: &mut Vec<String>,
    ) {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                out.push(format!("assets/generated is unreadable ({e})"));
                return;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, root, pinned, out);
                continue;
            }
            let rel = match path.strip_prefix(root) {
                Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            // The manifest cannot pin its own bytes (chicken and egg), so it
            // is exempt from the stray-file check; everything else on disk
            // must appear under its repo-relative manifest key.
            if rel == "manifest.json" {
                continue;
            }
            let key = format!("assets/generated/{rel}");
            if !pinned.contains(&key) {
                out.push(format!(
                    "{rel:?} exists on disk but is not pinned in manifest.json"
                ));
            }
        }
    }

    let root = generated_dir();
    let mut unlisted = Vec::new();
    walk(&root, &root, &pinned, &mut unlisted);
    violations.extend(unlisted);
}

#[test]
fn generated_assets_match_the_manifest() {
    let manifest_text = fs::read_to_string(generated_dir().join("manifest.json")).expect(
        "assets/generated/manifest.json exists; regenerate with \
         `cargo run --release --manifest-path tools/gen-icons/Cargo.toml`",
    );
    let manifest: Value =
        serde_json::from_str(&manifest_text).expect("manifest.json parses as JSON");

    let mut violations = Vec::new();
    verify_table(&manifest, "inputs", &mut violations);
    verify_table(&manifest, "outputs", &mut violations);
    verify_table(&manifest, "generator", &mut violations);
    check_for_unpinned_files(&manifest, &mut violations);
    report(&violations);
}

/// Every plain `<file>.svg` literal of a Rust source, wherever one is
/// spelled (code, comment or doc). Each quote is tried as an opener, so the
/// scan keeps no state and a stray quote in a character literal cannot
/// desynchronize it.
fn svg_file_names(source: &str) -> Vec<&str> {
    source
        .match_indices('"')
        .filter_map(|(open, _)| {
            let after = &source[open + 1..];
            let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || "._-".contains(c)))?;
            let name = &after[..end];
            (name.ends_with(".svg") && after[end..].starts_with('"')).then_some(name)
        })
        .collect()
}

#[test]
fn svg_file_names_keep_their_bearings_across_quotes() {
    let source = "let q = '\"'; // \"logo.svg\"\njoin(\"pin.svg\").join(\"x.svg\")\n\"not an svg.svg name\"\n";
    assert_eq!(svg_file_names(source), ["logo.svg", "pin.svg", "x.svg"]);
}

/// The manifest only proves what it lists: an SVG the generator reads without
/// pinning lets its artifacts go stale silently. The generator names each SVG
/// it reads by a plain file-name literal, so every such name must appear
/// under `inputs`.
#[test]
fn every_svg_the_generator_names_is_a_pinned_input() {
    let source = fs::read_to_string(repo_root().join("tools/gen-icons/src/main.rs"))
        .expect("tools/gen-icons/src/main.rs is tracked");
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(generated_dir().join("manifest.json"))
            .expect("assets/generated/manifest.json exists"),
    )
    .expect("manifest.json parses as JSON");
    let pinned = manifest["inputs"]
        .as_object()
        .expect("manifest.json has an inputs table");
    let names = svg_file_names(&source);
    let unpinned: Vec<&str> = names
        .iter()
        .filter(|name| {
            !pinned
                .keys()
                .any(|key| Path::new(key).file_name().and_then(|f| f.to_str()) == Some(**name))
        })
        .copied()
        .collect();
    assert!(
        names.len() >= 2,
        "tools/gen-icons/src/main.rs names no SVG file literal; the cross-check lost its subject"
    );
    assert!(
        unpinned.is_empty(),
        "the generator names {unpinned:?} but manifest.json does not pin them; \
         regenerate with `cargo run --release --manifest-path tools/gen-icons/Cargo.toml`"
    );
}
