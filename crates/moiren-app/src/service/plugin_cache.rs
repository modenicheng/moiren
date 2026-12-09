//! Versioned, best-effort cache for sandbox results of individual module binaries.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use log::warn;
use moiren_plugins::{
    sandbox::{PluginClassOutcome, PluginProbeResult, SandboxError},
    scan::{PluginCandidate, candidate_metadata},
    spec::PluginFormat,
};
use serde::{Deserialize, Serialize};

const CACHE_FILENAME: &str = "plugin-scan-cache.json";
const CACHE_VERSION: u32 = 3;

pub(crate) fn cache_path_at(preferences: &Path) -> PathBuf {
    preferences.with_file_name(CACHE_FILENAME)
}

/// Normalize a path spelling without looking at the filesystem. The worker
/// also canonicalizes existing module files before looking them up in the cache.
pub(super) fn path_key(path: &Path) -> PathBuf {
    // `absolute` resolves the spelling against the process working directory
    // without consulting the target. This also keeps a root of `.` bounded.
    let absolute = (!path.is_absolute())
        .then(|| std::path::absolute(path).ok())
        .flatten();
    let path = absolute.as_deref().unwrap_or(path);
    #[cfg(windows)]
    let windows_path = {
        let path = path.to_string_lossy().replace('/', "\\").to_lowercase();
        if let Some(unc) = path.strip_prefix(r"\\?\unc\") {
            format!(r"\\{unc}")
        } else if let Some(disk) = path.strip_prefix(r"\\?\")
            && disk.as_bytes().get(1) == Some(&b':')
        {
            disk.to_owned()
        } else {
            path
        }
    };
    #[cfg(windows)]
    let path = Path::new(&windows_path);

    let mut key = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(key.components().next_back(), Some(Component::Normal(_))) =>
            {
                key.pop();
            }
            Component::ParentDir if key.has_root() => {}
            _ => key.push(component),
        }
    }
    key
}

pub(super) fn binary_key(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(|absolute| path_key(&absolute))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Fingerprint {
    modified: SystemTime,
    size: u64,
}

impl Fingerprint {
    pub(super) fn read(candidate: &PluginCandidate) -> io::Result<Self> {
        let metadata = candidate_metadata(candidate)?;
        Ok(Self {
            modified: metadata.modified,
            size: metadata.size,
        })
    }
}

// The scanner error is shared with the public diagnostics API. The on-disk
// representation is local so updating the cache does not change that API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum ProcessFailure {
    Timeout,
    Crashed(Option<i32>),
    Spawn(String),
    InvalidReport(String),
}

impl ProcessFailure {
    pub(super) fn quarantines(&self) -> bool {
        matches!(self, Self::Timeout | Self::Crashed(_))
    }

    pub(super) fn error(&self) -> SandboxError {
        match self {
            Self::Timeout => SandboxError::Timeout,
            Self::Crashed(code) => SandboxError::Crashed(*code),
            Self::Spawn(message) => SandboxError::Spawn(message.clone()),
            Self::InvalidReport(message) => SandboxError::InvalidReport(message.clone()),
        }
    }
}

impl From<SandboxError> for ProcessFailure {
    fn from(error: SandboxError) -> Self {
        match error {
            SandboxError::Timeout => Self::Timeout,
            SandboxError::Crashed(code) => Self::Crashed(code),
            SandboxError::Spawn(message) => Self::Spawn(message),
            SandboxError::InvalidReport(message) => Self::InvalidReport(message),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) enum ModuleReport {
    Probed(PluginProbeResult),
    ProcessFailed(ProcessFailure),
}

impl ModuleReport {
    pub(super) fn reusable(&self) -> bool {
        match self {
            Self::Probed(_) => true,
            Self::ProcessFailed(error) => error.quarantines(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct CachedModule {
    pub path: PathBuf,
    pub format: PluginFormat,
    pub fingerprint: Fingerprint,
    pub report: ModuleReport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ScanCacheFile {
    version: u32,
    modules: BTreeMap<PathBuf, CachedModule>,
}

impl Default for ScanCacheFile {
    fn default() -> Self {
        Self {
            version: CACHE_VERSION,
            modules: BTreeMap::new(),
        }
    }
}

/// A worker stages each change here. Only the driver that accepts the result
/// may call `save`, so a cancelled or superseded scan cannot overwrite disk.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScanCache {
    file: ScanCacheFile,
    dirty: bool,
}

impl PartialEq for ScanCache {
    fn eq(&self, other: &Self) -> bool {
        self.file == other.file
    }
}

impl ScanCache {
    pub(super) fn load_at(path: &Path) -> Self {
        let file: Option<ScanCacheFile> = fs::File::open(path)
            .ok()
            .and_then(|file| serde_json::from_reader(io::BufReader::new(file)).ok());
        match file {
            Some(file) if file.version == CACHE_VERSION => Self { file, dirty: false },
            Some(mut file) if file.version == 2 => {
                // Older hosts rejected VST3 messages, which could fail a class
                // or crash its scanner. Keep healthy records so already bound
                // effects can still start from cache while a new scan runs.
                file.modules.retain(|_, module| {
                    module.format != PluginFormat::Vst3
                        || matches!(&module.report, ModuleReport::Probed(result)
                            if result.classes.iter().all(|class| matches!(class, PluginClassOutcome::Usable(_) | PluginClassOutcome::Unsupported { .. })))
                });
                file.version = CACHE_VERSION;
                Self { file, dirty: true }
            }
            _ => Self::default(),
        }
    }

    pub(super) fn modules(&self) -> impl Iterator<Item = (&Path, &CachedModule)> {
        self.file
            .modules
            .iter()
            .map(|(key, module)| (key.as_path(), module))
    }

    pub(super) fn matching(
        &self,
        key: &Path,
        format: PluginFormat,
        fingerprint: Fingerprint,
    ) -> Option<&ModuleReport> {
        let entry = self.file.modules.get(key)?;
        (entry.format == format && entry.fingerprint == fingerprint).then_some(&entry.report)
    }

    pub(super) fn record(&mut self, key: PathBuf, entry: CachedModule) {
        self.dirty |= self.file.modules.get(&key) != Some(&entry);
        self.file.modules.insert(key, entry);
    }

    pub(super) fn remove(&mut self, key: &Path) {
        self.dirty |= self.file.modules.remove(key).is_some();
    }

    pub(crate) fn save(&self, path: &Path) {
        if !self.dirty {
            return;
        }
        let result = (|| {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            crate::project::write_plugin_cache(path, &self.file).map_err(|error| error.to_string())
        })();
        if let Err(error) = result {
            warn!(target: "moiren::audio::service", "plugin scan cache write failed: {error}");
        }
    }
}

#[cfg(test)]
pub(in crate::service) mod test_support {
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT: AtomicU64 = AtomicU64::new(0);

    pub(in crate::service) struct TempDir(PathBuf);

    impl TempDir {
        pub(in crate::service) fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "moiren-plugin-cache-test-{}-{}-{name}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            fs::create_dir_all(&dir).expect("scratch directory");
            Self(dir)
        }

        pub(in crate::service) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_corrupt_and_version_one_are_empty() {
        let dir = test_support::TempDir::new("obsolete");
        let path = dir.path().join(CACHE_FILENAME);
        assert_eq!(ScanCache::load_at(&path).modules().count(), 0);
        fs::write(&path, "not JSON").unwrap();
        assert_eq!(ScanCache::load_at(&path).modules().count(), 0);
        fs::write(&path, br#"{"version":1,"roots":{}}"#).unwrap();
        assert_eq!(ScanCache::load_at(&path).modules().count(), 0);
    }

    #[test]
    fn cache_can_persist_a_library_larger_than_a_project_document() {
        let dir = test_support::TempDir::new("large-cache");
        let cache_path = dir.path().join(CACHE_FILENAME);
        let mut cache = ScanCache::default();
        let reason = "diagnostic data from an imported plugin module: ".repeat(340);
        let fingerprint = Fingerprint {
            modified: SystemTime::UNIX_EPOCH,
            size: 1,
        };
        for index in 0..530 {
            let key = dir.path().join(format!("plugin-{index}.clap"));
            cache.record(
                key.clone(),
                CachedModule {
                    path: key,
                    format: PluginFormat::Clap,
                    fingerprint,
                    report: ModuleReport::ProcessFailed(ProcessFailure::InvalidReport(
                        reason.clone(),
                    )),
                },
            );
        }
        cache.save(&cache_path);
        assert!(fs::metadata(&cache_path).unwrap().len() > 8 * 1024 * 1024);
        assert_eq!(ScanCache::load_at(&cache_path), cache);
    }

    #[test]
    fn cache_round_trips_all_process_failures_and_checks_size_and_mtime() {
        let dir = test_support::TempDir::new("fingerprint");
        let cache_path = dir.path().join(CACHE_FILENAME);
        let failures = [
            ProcessFailure::Timeout,
            ProcessFailure::Crashed(Some(-1)),
            ProcessFailure::Spawn("missing executable".into()),
            ProcessFailure::InvalidReport("invalid JSON".into()),
        ];
        let mut cache = ScanCache::default();
        let modules = failures.map(|failure| {
            let path = dir.path().join(format!("{}.clap", cache.modules().count()));
            fs::write(&path, b"module").unwrap();
            let key = binary_key(&path).unwrap();
            let candidate = PluginCandidate {
                path: path.clone(),
                format: PluginFormat::Clap,
                failure: None,
            };
            let fingerprint = Fingerprint::read(&candidate).unwrap();
            let report = ModuleReport::ProcessFailed(failure);
            cache.record(
                key.clone(),
                CachedModule {
                    path,
                    format: candidate.format,
                    fingerprint,
                    report: report.clone(),
                },
            );
            (key, candidate, fingerprint, report)
        });
        cache.save(&cache_path);
        let loaded = ScanCache::load_at(&cache_path);
        for (key, candidate, fingerprint, report) in modules {
            assert_eq!(
                loaded.matching(&key, candidate.format, fingerprint),
                Some(&report)
            );
            let modified = fingerprint.modified + std::time::Duration::from_secs(1);
            let file = fs::OpenOptions::new()
                .write(true)
                .open(&candidate.path)
                .unwrap();
            file.set_modified(modified).unwrap();
            assert!(
                loaded
                    .matching(
                        &key,
                        candidate.format,
                        Fingerprint::read(&candidate).unwrap()
                    )
                    .is_none()
            );
            file.set_len(fingerprint.size + 1).unwrap();
            file.set_modified(fingerprint.modified).unwrap();
            assert!(
                loaded
                    .matching(
                        &key,
                        candidate.format,
                        Fingerprint::read(&candidate).unwrap()
                    )
                    .is_none()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn normalized_windows_keys_ignore_case_separator_and_verbatim_prefix() {
        assert_eq!(
            path_key(Path::new(r"C:/Program Files/MODULE.CLAP")),
            path_key(Path::new(r"\\?\c:\program files\module.clap"))
        );
        assert_eq!(
            path_key(Path::new(r"\\server\share\module.clap")),
            path_key(Path::new(r"\\?\UNC\SERVER\SHARE\MODULE.CLAP"))
        );
    }
}
