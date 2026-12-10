//! Filesystem discovery and descriptor enumeration for CLAP, VST3 and VST2.

use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    spec::{PluginDescriptor, PluginError, PluginFormat},
    vst2, vst3,
};

/// A discovered module. `path` is the actual loadable binary, or the bundle
/// root when discovery could not resolve the platform binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCandidate {
    pub path: PathBuf,
    pub format: PluginFormat,
    pub failure: Option<DiscoveryFailureKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
pub enum DiscoveryFailureKind {
    #[error("VST3 bundle has no platform binary")]
    MissingPlatformBinary,
}

/// Filesystem metadata used by caches to fingerprint the actual module binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CandidateMetadata {
    pub modified: SystemTime,
    pub size: u64,
}

pub fn candidate_metadata(candidate: &PluginCandidate) -> io::Result<CandidateMetadata> {
    let metadata = fs::metadata(&candidate.path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "candidate is not a module file",
        ));
    }
    Ok(CandidateMetadata {
        modified: metadata.modified()?,
        size: metadata.len(),
    })
}

#[derive(Debug, Default)]
pub struct ScanOutcome {
    pub descriptors: Vec<PluginDescriptor>,
    pub failures: Vec<(PathBuf, String)>,
}

/// Enumerate descriptors in-process. This executes plugin code: the surface
/// is for tests and diagnostics only — hosts scan through
/// [`crate::sandbox::ScannerInvocation`], which isolates every plugin in a
/// scanner subprocess.
pub fn scan_directories(directories: &[PathBuf]) -> ScanOutcome {
    let mut outcome = ScanOutcome::default();
    for candidate in discover_candidates(directories, true) {
        if let Some(failure) = candidate.failure {
            outcome.failures.push((candidate.path, failure.to_string()));
            continue;
        }
        match enumerate_candidate(&candidate) {
            Ok(descriptors) => outcome.descriptors.extend(descriptors),
            Err(error) => outcome.failures.push((candidate.path, error.to_string())),
        }
    }
    outcome
}

/// Enumerate one resolved binary. This executes plugin code and is for
/// trusted plugins or the scanner subprocess.
pub(crate) fn enumerate_candidate(
    candidate: &PluginCandidate,
) -> Result<Vec<PluginDescriptor>, PluginError> {
    if let Some(failure) = &candidate.failure {
        return Err(PluginError::Load(failure.to_string()));
    }
    let path = &candidate.path;
    match candidate.format {
        PluginFormat::Clap => crate::clap::scan_descriptors(path),
        PluginFormat::Vst3 => vst3::scan_descriptors(path),
        PluginFormat::Vst2 => vst2::scan_descriptor(path).map(|descriptor| vec![descriptor]),
    }
}

/// Standard CLAP and VST3 search directories, plus `CLAP_PATH` and
/// `VST3_PATH` overrides. Pass `false` to discovery for these roots.
pub fn default_directories() -> Vec<PathBuf> {
    configured_directories(|name| env::var_os(name))
}

fn configured_directories(get: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    let mut push = |path: PathBuf| {
        if !path.as_os_str().is_empty() && !directories.contains(&path) {
            directories.push(path);
        }
    };
    for name in ["CLAP_PATH", "VST3_PATH"] {
        if let Some(paths) = get(name) {
            for path in env::split_paths(&paths) {
                push(path);
            }
        }
    }
    if let Some(common) = get("COMMONPROGRAMFILES") {
        let common = PathBuf::from(common);
        push(common.join("CLAP"));
        push(common.join("VST3"));
    }
    if let Some(local) = get("LOCALAPPDATA") {
        let local = PathBuf::from(local).join("Programs").join("Common");
        push(local.join("CLAP"));
        push(local.join("VST3"));
    }
    directories
}

/// Enumerate candidate module files using only the filesystem. Pass `true`
/// for custom roots or explicit imports where VST2 is enabled. Directory
/// symlinks inside a tree are skipped to avoid recursion cycles.
pub fn discover_candidates(roots: &[PathBuf], allow_vst2: bool) -> Vec<PluginCandidate> {
    let mut candidates = Vec::new();
    for root in roots {
        discover_path(root, allow_vst2, &mut candidates);
    }
    candidates
}

/// Resolve exactly one file or VST3 bundle. Ordinary directories are ignored.
pub fn resolve_candidate(path: &Path, allow_vst2: bool) -> Option<PluginCandidate> {
    resolve_candidate_with(path, allow_vst2, true)
}

/// Resolve a file or a standard named VST3 bundle binary using metadata only.
/// An unresolved bundle may still be resolved by directory discovery.
pub fn resolve_candidate_without_discovery(
    path: &Path,
    allow_vst2: bool,
) -> Option<PluginCandidate> {
    resolve_candidate_with(path, allow_vst2, false)
}

fn resolve_candidate_with(
    path: &Path,
    allow_vst2: bool,
    discover_bundle_binary: bool,
) -> Option<PluginCandidate> {
    let metadata = fs::metadata(path).ok()?;
    resolve_path(
        path,
        metadata.is_dir(),
        metadata.is_file(),
        allow_vst2,
        discover_bundle_binary,
    )
}

fn resolve_path(
    path: &Path,
    is_dir: bool,
    is_file: bool,
    allow_vst2: bool,
    discover_bundle_binary: bool,
) -> Option<PluginCandidate> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if is_dir && matches!(extension.as_str(), "vst3" | "vst") {
        let binary = vst3_bundle_binary(path, discover_bundle_binary);
        let failure = binary
            .is_none()
            .then_some(DiscoveryFailureKind::MissingPlatformBinary);
        return Some(PluginCandidate {
            path: binary.unwrap_or_else(|| path.to_path_buf()),
            format: PluginFormat::Vst3,
            failure,
        });
    }
    if !is_file {
        return None;
    }
    let format = match extension.as_str() {
        "clap" => PluginFormat::Clap,
        "vst3" => PluginFormat::Vst3,
        "dll" if cfg!(windows) && allow_vst2 => PluginFormat::Vst2,
        "so" if cfg!(target_os = "linux") && allow_vst2 => PluginFormat::Vst2,
        _ => return None,
    };
    Some(PluginCandidate {
        path: path.to_path_buf(),
        format,
        failure: None,
    })
}

fn discover_path(root: &Path, allow_vst2: bool, candidates: &mut Vec<PluginCandidate>) {
    if let Some(candidate) = resolve_candidate(root, allow_vst2) {
        candidates.push(candidate);
        return;
    }
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if let Some(candidate) =
                resolve_path(&path, kind.is_dir(), kind.is_file(), allow_vst2, true)
            {
                candidates.push(candidate);
            } else if kind.is_dir() {
                directories.push(path);
            }
        }
    }
}

fn vst3_bundle_binary(bundle: &Path, discover_bundle_binary: bool) -> Option<PathBuf> {
    let (platform, extension) = match (env::consts::OS, env::consts::ARCH) {
        ("windows", "x86_64") => ("x86_64-win", "vst3"),
        ("windows", "x86") => ("x86-win", "vst3"),
        ("windows", "aarch64") => ("arm64-win", "vst3"),
        ("linux", "x86_64") => ("x86_64-linux", "so"),
        ("linux", "x86") => ("i386-linux", "so"),
        ("linux", "aarch64") => ("aarch64-linux", "so"),
        ("macos", _) => ("MacOS", ""),
        _ => return None,
    };
    let contents = bundle.join("Contents");
    let mut directory = contents.join(platform);
    if cfg!(target_os = "macos") && !directory.is_dir() {
        directory = if cfg!(target_arch = "aarch64") {
            contents.join("arm64-mac")
        } else {
            contents.join("macos")
        };
    }
    let mut filename = bundle.file_stem()?.to_os_string();
    if !extension.is_empty() {
        filename.push(".");
        filename.push(extension);
    }
    let named = directory.join(filename);
    if named.is_file() {
        return Some(named);
    }
    if !discover_bundle_binary {
        return None;
    }
    fs::read_dir(directory)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("vst3") || ext.eq_ignore_ascii_case("vst")
                })
        })
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_bundle_binary_single_files_and_missing_bundle_binary() {
        let root = env::temp_dir().join(format!("moiren-discovery-{}", std::process::id()));
        let platform = match (env::consts::OS, env::consts::ARCH) {
            ("windows", "x86_64") => "x86_64-win",
            ("windows", "x86") => "x86-win",
            ("linux", "x86_64") => "x86_64-linux",
            ("macos", _) => "MacOS",
            _ => return,
        };
        let bundle = root.join("pkg.vst3");
        let binary = bundle.join("Contents").join(platform).join("inner.vst3");
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, b"fixture").unwrap();
        fs::write(bundle.join("unrelated.dll"), b"fixture").unwrap();
        let missing = root.join("broken.vst");
        fs::create_dir_all(&missing).unwrap();
        let single = root.join("single.vst3");
        fs::write(&single, b"fixture").unwrap();
        let found = discover_candidates(std::slice::from_ref(&root), false);
        assert_eq!(found.len(), 3);
        assert!(found.iter().any(|candidate| candidate.path == binary));
        assert!(found.iter().any(|candidate| candidate.path == single));
        assert!(found.iter().any(|candidate| candidate.path == missing
            && candidate.failure == Some(DiscoveryFailureKind::MissingPlatformBinary)));
        let imported = discover_candidates(std::slice::from_ref(&bundle), true);
        assert_eq!(imported, vec![resolve_candidate(&bundle, true).unwrap()]);
        assert_eq!(imported[0].path, binary);
        assert_eq!(candidate_metadata(&imported[0]).unwrap().size, 7);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_directory_list_uses_only_clap_and_vst3() {
        let found = configured_directories(|name| Some(OsString::from(name)));
        let common = PathBuf::from("COMMONPROGRAMFILES");
        let local = PathBuf::from("LOCALAPPDATA")
            .join("Programs")
            .join("Common");
        assert_eq!(
            found,
            [
                PathBuf::from("CLAP_PATH"),
                PathBuf::from("VST3_PATH"),
                common.join("CLAP"),
                common.join("VST3"),
                local.join("CLAP"),
                local.join("VST3")
            ]
        );
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn vst2_candidates_are_opt_in() {
        let root = env::temp_dir().join(format!("moiren-vst2-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let file = root.join(format!("legacy.{}", env::consts::DLL_EXTENSION));
        fs::write(&file, b"fixture").unwrap();
        assert!(resolve_candidate(&file, false).is_none());
        assert_eq!(
            resolve_candidate(&file, true).unwrap().format,
            PluginFormat::Vst2
        );
        assert!(discover_candidates(std::slice::from_ref(&root), false).is_empty());
        assert_eq!(
            discover_candidates(std::slice::from_ref(&root), true)[0].path,
            file
        );
        fs::remove_dir_all(root).unwrap();
    }
}
