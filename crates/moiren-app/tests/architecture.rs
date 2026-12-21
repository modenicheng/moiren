//! Machine check of the CI red lines behind the diff-to-surface mapping:
//! every workspace crate's `[package.metadata.moiren.ci]` schema, the tier
//! DAG over real manifest edges, the locked tier table, portable-closure
//! purity, zero-GPUI below the desktop shell and the `includes` shape. The
//! facts are read from `cargo metadata --no-deps`, so there is no second
//! copy of them to drift. The fact schema lives beside its consumer: see the
//! header of `.github/scripts/detect-changes.sh` and `moiren-core`'s
//! `Cargo.toml`.
//!
//! A module of the merged `tests` binary (Wave B1 keeps the app lane at one
//! link). Run:
//! cargo nextest -p moiren-app --test tests -E 'binary(=tests) & test(architecture::)'

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

/// Locked tier table. A new crate must add its row here on purpose: an
/// unmapped tier is the guardrail firing, not something the graph infers.
const EXPECTED_TIERS: &[(&str, u64)] = &[
    ("moiren-core", 10),
    ("moiren-i18n", 15),
    ("moiren-signal", 20),
    ("moiren-plugins", 30),
    // Process-wide thread registry; depends on plugins for the CLAP tag prime.
    ("moiren-threads", 35),
    ("moiren-engine", 40),
    // Recording pipeline over the engine recorder endpoints; depends on
    // engine (queue endpoints) and threads (worker registration).
    ("moiren-recorder", 42),
    // Playback pipeline over the engine media endpoints; depends on engine
    // (ring endpoints) and threads (worker registration).
    ("moiren-media", 43),
    ("moiren-app-model", 44),
    ("moiren-audio-clock", 45),
    ("moiren-project", 46),
    // The VAD contract suite uses audio-clock as a dev-dependency.
    ("moiren-vad-protocol", 47),
    ("moiren-plugin-host", 48),
    // Session row models consumed by windows-audio, service and the UI.
    ("moiren-windows-sessions", 49),
    ("moiren-windows-audio", 50),
    ("moiren-service", 52),
    ("moiren-ui-kit", 55),
    ("moiren-app", 60),
];

const PLATFORMS: &[&str] = &["portable", "windows"];
const MIRI_MODELS: &[&str] = &["stacked", "tree"];
/// gpui may only enter the dependency graph through a `platform = "windows"`
/// desktop crate.
const UI_ONLY_CRATES: &[&str] = &["gpui", "gpui-kit"];

// --- loading ---------------------------------------------------------------

/// `crates/moiren-app` -> `crates` -> workspace root.
fn workspace_manifest() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CARGO_MANIFEST_DIR sits two levels below the workspace root")
        .join("Cargo.toml")
}

fn cargo_exe() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn metadata() -> Value {
    let output = Command::new(cargo_exe())
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(workspace_manifest())
        .output()
        .expect("failed to spawn cargo: is a cargo toolchain available?");
    if !output.status.success() {
        panic!(
            "cargo metadata failed with {}:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let stdout = String::from_utf8(output.stdout).expect("cargo metadata stdout is utf-8");
    serde_json::from_str(&stdout).expect("cargo metadata stdout is valid JSON")
}

// --- accessors -------------------------------------------------------------

fn packages_of(metadata: &Value) -> &[Value] {
    metadata
        .get("packages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .expect("cargo metadata carries a packages array")
}

fn name_of(package: &Value) -> &str {
    package
        .get("name")
        .and_then(Value::as_str)
        .expect("cargo metadata package carries a name")
}

fn ci_of(package: &Value) -> Option<&Value> {
    package.get("metadata")?.get("moiren")?.get("ci")
}

fn deps_of(package: &Value) -> &[Value] {
    package
        .get("dependencies")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .expect("cargo metadata package carries dependencies")
}

fn tier_of(ci: &Value) -> Result<u64, String> {
    match ci.get("tier") {
        None => Err("tier is missing".to_owned()),
        Some(value) => value
            .as_u64()
            .ok_or_else(|| format!("tier {value} is not a non-negative integer")),
    }
}

fn platform_of(ci: &Value) -> Option<&str> {
    ci.get("platform").and_then(Value::as_str)
}

/// Human-readable edge descriptor for failure messages, e.g. "kind=dev" or
/// "kind=normal, target=cfg(windows)".
fn edge_label(dep: &Value) -> String {
    let kind = match dep.get("kind") {
        None | Some(Value::Null) => "normal",
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => "unknown",
    };
    match dep.get("target").and_then(Value::as_str) {
        Some(target) => format!("kind={kind}, target={target}"),
        None => format!("kind={kind}"),
    }
}

/// name -> tier for every crate whose tier parses; crates with invalid tiers
/// are reported by `ci_schema_is_complete`.
fn tier_table(metadata: &Value) -> BTreeMap<&str, u64> {
    let mut tiers = BTreeMap::new();
    for package in packages_of(metadata) {
        if let Some(ci) = ci_of(package)
            && let Ok(tier) = tier_of(ci)
        {
            tiers.insert(name_of(package), tier);
        }
    }
    tiers
}

/// Exit helper: collect every violation of a group first, then panic once
/// with all of them so one CI run shows the full picture.
fn fail(group: &str, violations: &[String]) {
    if violations.is_empty() {
        return;
    }
    panic!(
        "{group}: {} violation(s):\n  - {}",
        violations.len(),
        violations.join("\n  - ")
    );
}

// --- schema ----------------------------------------------------------------

/// miri = true needs non-empty suites with a known borrows model; miri =
/// false must not carry leftover suites.
fn check_miri(crate_name: &str, ci: &Value, violations: &mut Vec<String>) {
    match ci.get("miri") {
        Some(Value::Bool(true)) => {
            let Some(suites) = ci.get("miri_suites") else {
                violations.push(format!(
                    "{crate_name}: miri = true but miri_suites is missing"
                ));
                return;
            };
            let Some(suites) = suites.as_array() else {
                violations.push(format!(
                    "{crate_name}: miri_suites must be an array, got {suites}"
                ));
                return;
            };
            if suites.is_empty() {
                violations.push(format!(
                    "{crate_name}: miri = true but miri_suites is empty"
                ));
            }
            for suite in suites {
                match suite.get("model").and_then(Value::as_str) {
                    Some(model) if MIRI_MODELS.contains(&model) => {}
                    other => violations.push(format!(
                        "{crate_name}: miri suite {suite} needs model stacked|tree, got {other:?}"
                    )),
                }
                match suite.get("suite").and_then(Value::as_str) {
                    Some(suite_name) if !suite_name.is_empty() => {}
                    _ => violations.push(format!(
                        "{crate_name}: miri suite {suite} needs a non-empty suite name"
                    )),
                }
            }
        }
        Some(Value::Bool(false)) => {
            if ci.get("miri_suites").is_some() {
                violations.push(format!(
                    "{crate_name}: miri = false but miri_suites is present"
                ));
            }
        }
        other => violations.push(format!(
            "{crate_name}: miri must be a bool, got {:?}",
            other.unwrap_or(&Value::Null)
        )),
    }
}

#[test]
fn ci_schema_is_complete() {
    let metadata = metadata();
    let mut violations = Vec::new();
    let mut tiers: BTreeMap<u64, Vec<&str>> = BTreeMap::new();

    for package in packages_of(&metadata) {
        let name = name_of(package);
        let Some(ci) = ci_of(package) else {
            violations.push(format!("{name}: [package.metadata.moiren.ci] is missing"));
            continue;
        };
        if !ci.is_object() {
            violations.push(format!(
                "{name}: [package.metadata.moiren.ci] is not a table"
            ));
            continue;
        }

        match tier_of(ci) {
            Ok(tier) => {
                tiers.entry(tier).or_default().push(name);
            }
            Err(reason) => violations.push(format!("{name}: {reason}")),
        }

        match platform_of(ci) {
            None => violations.push(format!("{name}: platform is missing")),
            Some(platform) if PLATFORMS.contains(&platform) => {}
            Some(platform) => violations.push(format!(
                "{name}: platform {platform:?} is not one of {PLATFORMS:?}"
            )),
        }

        for key in ["features-test", "features-lint"] {
            let Some(csv) = ci.get(key).and_then(Value::as_str) else {
                violations.push(format!("{name}: {key} is missing or not a string"));
                continue;
            };
            let declared = package.get("features").and_then(Value::as_object);
            for entry in csv
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
            {
                let known = declared.is_some_and(|features| features.contains_key(entry));
                if !known {
                    violations.push(format!(
                        "{name}: {key} lists feature {entry:?} which is not declared in [features]"
                    ));
                }
            }
        }

        check_miri(name, ci, &mut violations);
    }

    for (tier, names) in &tiers {
        if names.len() > 1 {
            violations.push(format!(
                "tier {tier} is shared by {names:?}; tiers must be pairwise distinct so the surface ordering stays stable"
            ));
        }
    }

    fail("ci schema", &violations);
}

// --- tier DAG --------------------------------------------------------------

#[test]
fn tiers_increase_along_dependency_edges() {
    let metadata = metadata();
    let tiers = tier_table(&metadata);
    let mut violations = Vec::new();

    for package in packages_of(&metadata) {
        let dependent = name_of(package);
        for dep in deps_of(package) {
            let Some(dependency) = dep.get("name").and_then(Value::as_str) else {
                continue;
            };
            // External crates have no tier; the rule covers workspace edges
            // of every kind (normal, dev, build) and every target. The edge
            // runs dependency -> dependent, and tiers increase along it.
            if !tiers.contains_key(dependency) {
                continue;
            }
            let label = edge_label(dep);
            match (tiers.get(dependency), tiers.get(dependent)) {
                (Some(&dependency_tier), Some(&dependent_tier)) if dependent_tier > dependency_tier => {}
                (Some(&dependency_tier), Some(&dependent_tier)) => violations.push(format!(
                    "{dependent}: edge {dependency} -> {dependent} ({label}) runs tier {dependency_tier} -> {dependent_tier}, but tiers must strictly increase from dependency to dependent along every workspace edge (which also proves the graph is acyclic)"
                )),
                _ => violations.push(format!(
                    "{dependent}: edge {dependency} -> {dependent} ({label}) cannot be checked: a tier is missing or invalid"
                )),
            }
        }
    }

    fail("tier DAG", &violations);
}

#[test]
fn tier_table_is_current() {
    let metadata = metadata();
    let mut violations = Vec::new();
    let mut unmatched_rows: BTreeSet<&str> = EXPECTED_TIERS.iter().map(|row| row.0).collect();

    for package in packages_of(&metadata) {
        let name = name_of(package);
        let Some(&(_, expected_tier)) = EXPECTED_TIERS.iter().find(|(row, _)| *row == name) else {
            violations.push(format!(
                "{name}: has no row in the locked tier table; add one to EXPECTED_TIERS in tests/architecture.rs so the layering stays explicit"
            ));
            continue;
        };
        unmatched_rows.remove(name);
        match ci_of(package).map(tier_of) {
            Some(Ok(actual)) if actual == expected_tier => {}
            Some(Ok(actual)) => violations.push(format!(
                "{name}: metadata tier {actual} does not match locked tier {expected_tier}; change one of them deliberately"
            )),
            Some(Err(reason)) => violations.push(format!("{name}: {reason}")),
            None => violations.push(format!("{name}: [package.metadata.moiren.ci] is missing")),
        }
    }

    for row in unmatched_rows {
        violations.push(format!(
            "{row}: locked tier table row has no workspace package; remove the row or restore the crate"
        ));
    }

    fail("tier table", &violations);
}

// --- portable closure ------------------------------------------------------

/// "Who pulled this crate in" chain for a failure message; each " -> " step
/// reads "depends on", starting at the portable crate that began the walk.
fn chain(pulled_in_by: &BTreeMap<&str, &str>, name: &str) -> String {
    let mut steps = vec![name];
    let mut current = name;
    while let Some(&from) = pulled_in_by.get(current) {
        steps.push(from);
        current = from;
    }
    steps.reverse();
    steps.join(" -> ")
}

/// True for a dependency edge the Linux builds never compile: an entry under
/// `[target.'cfg(windows)'.dependencies]`. Such an edge may lead to a
/// windows-platform crate without making its dependent non-portable, so the
/// portable-closure walk skips it. Other target expressions are not
/// special-cased: they stay in the walk and fail conservatively.
fn windows_only(dep: &Value) -> bool {
    dep.get("target").and_then(Value::as_str) == Some("cfg(windows)")
}

#[test]
fn windows_only_edges_are_recognized_by_their_exact_target_cfg() {
    assert!(windows_only(
        &serde_json::json!({ "name": "x", "target": "cfg(windows)" })
    ));
    assert!(!windows_only(&serde_json::json!({ "name": "x" })));
    assert!(!windows_only(
        &serde_json::json!({ "name": "x", "target": "cfg(unix)" })
    ));
    assert!(!windows_only(&serde_json::json!(
        { "name": "x", "target": "cfg(all(windows, target_pointer_width = \"64\"))" }
    )));
}

#[test]
fn portable_closure_excludes_windows_crates() {
    let metadata = metadata();
    let packages = packages_of(&metadata);
    let workspace: BTreeSet<&str> = packages.iter().map(name_of).collect();
    let mut violations = Vec::new();

    let mut platforms: BTreeMap<&str, &str> = BTreeMap::new();
    let mut workspace_deps: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for package in packages {
        let name = name_of(package);
        if let Some(platform) = ci_of(package).and_then(platform_of) {
            platforms.insert(name, platform);
        }
        let edges = workspace_deps.entry(name).or_default();
        for dep in deps_of(package) {
            let Some(to) = dep.get("name").and_then(Value::as_str) else {
                continue;
            };
            if windows_only(dep) {
                // The walk models the Linux builds, which never compile
                // this edge.
                continue;
            }
            if to != name && workspace.contains(to) {
                edges.push(to);
            }
        }
    }

    // Seed with every portable crate, then follow manifest edges outward:
    // anything a portable crate transitively depends on must build on Linux.
    let mut pulled_in_by: BTreeMap<&str, &str> = BTreeMap::new();
    let mut closure: BTreeSet<&str> = BTreeSet::new();
    let mut queue: Vec<&str> = Vec::new();
    for (&name, &platform) in &platforms {
        if platform == "portable" {
            closure.insert(name);
            queue.push(name);
        }
    }
    while let Some(from) = queue.pop() {
        for &to in &workspace_deps[from] {
            if closure.insert(to) {
                pulled_in_by.insert(to, from);
                queue.push(to);
            }
        }
    }

    for &name in &closure {
        let Some(&platform) = platforms.get(name) else {
            violations.push(format!(
                "{name}: platform is missing, so the portable closure cannot be classified"
            ));
            continue;
        };
        if platform != "windows" {
            continue;
        }
        let path = chain(&pulled_in_by, name);
        violations.push(format!(
            "{name}: platform = \"windows\" is reached from the portable set via {path}; the Linux lane cannot build it"
        ));
    }

    fail("portable closure", &violations);
}

#[test]
fn portable_crates_do_not_depend_on_gpui() {
    let metadata = metadata();
    let mut violations = Vec::new();

    for package in packages_of(&metadata) {
        let name = name_of(package);
        let Some(ci) = ci_of(package) else {
            continue; // already reported by ci_schema_is_complete
        };
        if platform_of(ci) != Some("portable") {
            continue;
        }
        for dep in deps_of(package) {
            let Some(dep_name) = dep.get("name").and_then(Value::as_str) else {
                continue;
            };
            if UI_ONLY_CRATES.contains(&dep_name) {
                let label = edge_label(dep);
                violations.push(format!(
                    "{name}: portable crate must not depend on {dep_name} directly ({label}); gpui may only enter through a platform = \"windows\" desktop crate"
                ));
            }
        }
    }

    fail("zero gpui", &violations);
}

// --- includes --------------------------------------------------------------

#[test]
fn includes_paths_are_repo_relative() {
    let metadata = metadata();
    let mut violations = Vec::new();

    for package in packages_of(&metadata) {
        let name = name_of(package);
        let Some(includes) = ci_of(package).and_then(|ci| ci.get("includes")) else {
            continue;
        };
        let Some(paths) = includes.get("paths") else {
            violations.push(format!("{name}: includes is present but paths is missing"));
            continue;
        };
        let Some(paths) = paths.as_array() else {
            violations.push(format!(
                "{name}: includes.paths must be an array of strings, got {paths}"
            ));
            continue;
        };
        for pattern in paths {
            let Some(pattern) = pattern.as_str() else {
                violations.push(format!(
                    "{name}: includes.paths entries must be strings, got {pattern}"
                ));
                continue;
            };
            if pattern.is_empty() {
                violations.push(format!("{name}: includes.paths has an empty pattern"));
            }
            if pattern.contains('\\') {
                violations.push(format!(
                    "{name}: includes pattern {pattern:?} must separate path parts with '/', not backslashes"
                ));
            }
            if pattern.starts_with('/') {
                violations.push(format!(
                    "{name}: includes pattern {pattern:?} must be repo-relative and not start with '/'"
                ));
            }
        }
    }

    fail("includes shape", &violations);
}
