use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Serialize, de::DeserializeOwned};
use thiserror::Error;

use super::{AppPreferences, ProjectDocument};

pub(crate) const MAX_DOCUMENT_BYTES: u64 = 32 * 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum PersistenceError {
    #[error("could not {operation} {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid JSON in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("invalid {field}: {reason}")]
    Invalid { field: String, reason: String },
    #[error("unsupported {document} document version {version}")]
    UnsupportedVersion {
        document: &'static str,
        version: u32,
    },
    #[error("document {path} exceeds the 32 MiB limit")]
    TooLarge { path: PathBuf },
    #[error("user configuration directory is unavailable")]
    ConfigurationDirectoryUnavailable,
}

impl PersistenceError {
    pub fn invalid(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.into(),
            reason: reason.into(),
        }
    }
}

fn io_error(operation: &'static str, path: &Path, source: io::Error) -> PersistenceError {
    PersistenceError::Io {
        operation,
        path: path.to_owned(),
        source,
    }
}

pub fn load_project(path: impl AsRef<Path>) -> Result<ProjectDocument, PersistenceError> {
    let document: ProjectDocument = read_json(path.as_ref())?;
    document.migrate()
}

pub fn save_project(
    path: impl AsRef<Path>,
    document: &ProjectDocument,
) -> Result<(), PersistenceError> {
    document.validate()?;
    write_json(path.as_ref(), document)
}

/// Resolves a user-owned configuration directory without writing into the repo.
fn configuration_directory() -> Result<PathBuf, PersistenceError> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(value).join(".config"))
        });
    base.map(|base| base.join("Moiren"))
        .ok_or(PersistenceError::ConfigurationDirectoryUnavailable)
}

pub fn preferences_path() -> Result<PathBuf, PersistenceError> {
    configuration_directory().map(|directory| directory.join("preferences.json"))
}

const AUTOSAVE_FILENAME: &str = "autosave.moiren.json";

/// The recovery document beside the preferences: a regular project document
/// carrying the user's latest graph edits, so it can be restored at startup
/// and also opened explicitly from disk like any saved project.
pub fn autosave_path() -> Result<PathBuf, PersistenceError> {
    Ok(autosave_at_preferences(&preferences_path()?))
}

pub fn autosave_at_preferences(preferences: &Path) -> PathBuf {
    preferences.with_file_name(AUTOSAVE_FILENAME)
}

/// A missing autosave means there is nothing to recover; a damaged one must
/// never block startup, so it is reported and dropped.
pub fn load_autosave_at(path: impl AsRef<Path>) -> Option<ProjectDocument> {
    match load_project(path) {
        Ok(document) => Some(document),
        Err(PersistenceError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            None
        }
        Err(error) => {
            log::warn!(target: "moiren::project", "Moiren autosave: {error}");
            None
        }
    }
}

pub fn save_autosave_at(
    path: impl AsRef<Path>,
    document: &ProjectDocument,
) -> Result<(), PersistenceError> {
    create_parent_directory(path.as_ref())?;
    save_project(path, document)
}

pub fn load_preferences() -> Result<AppPreferences, PersistenceError> {
    load_preferences_at(preferences_path()?)
}

pub fn save_preferences(preferences: &AppPreferences) -> Result<(), PersistenceError> {
    save_preferences_at(preferences_path()?, preferences)
}

/// A missing preference file is a first launch; corrupted files remain errors.
pub fn load_preferences_at(path: impl AsRef<Path>) -> Result<AppPreferences, PersistenceError> {
    match read_json::<AppPreferences>(path.as_ref()) {
        Ok(preferences) => preferences.migrate(),
        Err(PersistenceError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            Ok(AppPreferences::default())
        }
        Err(error) => Err(error),
    }
}

pub fn save_preferences_at(
    path: impl AsRef<Path>,
    preferences: &AppPreferences,
) -> Result<(), PersistenceError> {
    preferences.validate()?;
    let path = path.as_ref();
    create_parent_directory(path)?;
    write_json(path, preferences)
}

fn create_parent_directory(path: &Path) -> Result<(), PersistenceError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| io_error("create configuration directory", parent, error))
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, PersistenceError> {
    let file = File::open(path).map_err(|error| io_error("open", path, error))?;
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| io_error("read", path, error))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(PersistenceError::TooLarge {
            path: path.to_owned(),
        });
    }
    serde_json::from_slice(&bytes).map_err(|source| PersistenceError::Json {
        path: path.to_owned(),
        source,
    })
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), PersistenceError> {
    let mut bytes = serde_json::to_vec_pretty(value).map_err(|source| PersistenceError::Json {
        path: path.to_owned(),
        source,
    })?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(PersistenceError::TooLarge {
            path: path.to_owned(),
        });
    }
    replace_file_atomically(path, |file| {
        file.write_all(&bytes)
            .map_err(|error| io_error("write temporary file", path, error))
    })
}

/// Stream the derived plugin cache without the document size limit used for projects and preferences.
pub fn write_plugin_cache<T: Serialize>(path: &Path, cache: &T) -> Result<(), PersistenceError> {
    replace_file_atomically(path, |file| {
        let mut writer = io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, cache).map_err(|source| PersistenceError::Json {
            path: path.to_owned(),
            source,
        })?;
        writer
            .flush()
            .map_err(|error| io_error("flush plugin cache", path, error))
    })
}

fn replace_file_atomically(
    path: &Path,
    write: impl FnOnce(&mut File) -> Result<(), PersistenceError>,
) -> Result<(), PersistenceError> {
    let filename = path
        .file_name()
        .ok_or_else(|| PersistenceError::invalid("path", "must name a file"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary_name = filename.to_os_string();
    temporary_name.push(format!(
        ".{}.{}.tmp",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = parent.join(temporary_name);
    // create_new never overwrites another process's temporary file. The final
    // rename stays on one filesystem, replacing the destination atomically on
    // Windows and Unix; failure leaves the previously saved project intact.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| io_error("create temporary file", &temporary, error))?;
    let result = (|| {
        write(&mut file)?;
        file.sync_all()
            .map_err(|error| io_error("sync temporary file", &temporary, error))?;
        drop(file);
        fs::rename(&temporary, path).map_err(|error| io_error("replace saved file", path, error))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Default minimum age before an atomic-write `.tmp` file from a dead PID is
/// treated as a crashed orphan. Real atomic writes finish in milliseconds;
/// the age guard is a second, independent fence so a file that cannot be
/// attributed to a live process is still kept during a concurrent save.
const ORPHAN_TEMP_MIN_AGE: Duration = Duration::from_secs(60);

/// Best-effort startup sweep of crashed atomic-write `.tmp` files in `dir`.
/// Removes only files matching `<name>.<pid>.<counter>.tmp` written by a
/// different, no-longer-running process (`pid_is_running` is the platform
/// probe supplied by the caller, which keeps this crate portable and free of
/// process APIs) and older than [`ORPHAN_TEMP_MIN_AGE`]. Returns how many
/// files were removed.
pub fn cleanup_orphan_temp_files(dir: &Path, pid_is_running: impl Fn(u32) -> bool) -> usize {
    cleanup_orphan_temp_files_older_than(dir, ORPHAN_TEMP_MIN_AGE, pid_is_running)
}

/// Like [`cleanup_orphan_temp_files`], with an explicit minimum file age for
/// deterministic testing.
pub fn cleanup_orphan_temp_files_older_than(
    dir: &Path,
    min_age: Duration,
    pid_is_running: impl Fn(u32) -> bool,
) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let current_pid = std::process::id();
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(pid) = parse_atomic_temp_pid(name) else {
            continue;
        };
        // Another live Moiren instance may be writing this PID's file right
        // now: never sweep it, however old it looks.
        if pid == current_pid || pid_is_running(pid) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        if !min_age.is_zero() {
            let Ok(modified) = metadata.modified() else {
                continue;
            };
            let Ok(age) = now.duration_since(modified) else {
                continue;
            };
            if age < min_age {
                continue;
            }
        }
        if fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn parse_atomic_temp_pid(name: &str) -> Option<u32> {
    let without_tmp = name.strip_suffix(".tmp")?;
    let (prefix, counter) = without_tmp.rsplit_once('.')?;
    counter.parse::<u64>().ok()?;
    let (base, pid) = prefix.rsplit_once('.')?;
    if base.is_empty() {
        return None;
    }
    pid.parse::<u32>().ok()
}

/// Moves an unreadable recovery file aside under a timestamped `.corrupt-` name
/// so user data is never silently deleted while the live slot becomes writable
/// again. Returns `Ok(None)` when `path` is already absent.
pub fn quarantine_corrupt_file(path: &Path) -> Result<Option<PathBuf>, PersistenceError> {
    if !path.exists() {
        return Ok(None);
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PersistenceError::invalid("path", "must name a UTF-8 file"))?;
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let (stem, suffix) = match filename.strip_suffix(".moiren.json") {
        Some(stem) => (stem, ".moiren.json"),
        None => match filename.rsplit_once('.') {
            Some((stem, _ext)) => (stem, &filename[stem.len()..]),
            None => (filename, ""),
        },
    };
    for attempt in 0..1000u32 {
        let candidate_name = if attempt == 0 {
            format!("{stem}.corrupt-{secs}{suffix}")
        } else {
            format!("{stem}.corrupt-{secs}-{attempt}{suffix}")
        };
        let candidate = parent.join(candidate_name);
        if candidate.exists() {
            continue;
        }
        match fs::rename(path, &candidate) {
            Ok(()) => return Ok(Some(candidate)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("quarantine corrupt file", path, error)),
        }
    }
    Err(PersistenceError::invalid(
        "path",
        "could not allocate a quarantine filename",
    ))
}
