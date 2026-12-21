//! Recursive import scan: turns a mix of user-provided file and directory
//! paths into track candidates. Control-side logic over `std::fs` only; any
//! per-item failure (permissions, broken reparse points, `read_dir` errors)
//! is counted and skipped so one bad entry never aborts the whole import.

use std::collections::HashSet;
use std::fs::{self, FileType};
use std::path::{Path, PathBuf};

/// Safety valves for scanning arbitrary user-picked trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanLimits {
    /// Directories at this depth are no longer descended into; the root
    /// arguments count as depth 0.
    pub max_depth: usize,
    /// Once this many files have been accounted for (collected tracks +
    /// skipped unsupported + skipped unreadable; duplicates don't count),
    /// the scan stops and keeps what it has.
    pub max_entries: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        Self {
            max_depth: 32,
            max_entries: 50_000,
        }
    }
}

/// Result of probing one candidate file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    Ok { duration_secs: Option<u64> },
    Unsupported,
    Unreadable,
}

/// What a scan collected. The `skipped_*` counters only include files seen
/// once (duplicates are dropped silently).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOutcome<T> {
    pub tracks: Vec<T>,
    pub skipped_unsupported: usize,
    pub skipped_unreadable: usize,
}

// Hand-written instead of derived: `#[derive(Default)]` would add a
// `T: Default` bound even though `Vec<T>: Default` holds for every `T`, and
// `scan_paths` needs `default()` for an unconstrained `T`.
impl<T> Default for ScanOutcome<T> {
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            skipped_unsupported: 0,
            skipped_unreadable: 0,
        }
    }
}

/// Supported audio extensions, compared case-insensitively.
const SUPPORTED_EXTENSIONS: [&str; 5] = ["wav", "flac", "mp3", "ogg", "m4a"];

/// Whether `path` has a file extension the import accepts.
///
/// The probe callback owns the actual accept/reject decision; this helper
/// exists for probes that want the extension as a cheap pre-filter.
pub fn is_supported_extension(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase());
    extension.is_some_and(|ext| SUPPORTED_EXTENSIONS.contains(&ext.as_str()))
}

/// Scan `paths` (files and directories mixed) into tracks.
///
/// - Directories are recursed with an explicit stack; `max_depth` bounds how
///   deep the walk goes (root arguments are depth 0).
/// - Symbolic links are never followed — neither directory nor file links,
///   one uniform rule: a directory link can loop, a file link escapes the
///   picked tree, and either may dangle. They are counted as unreadable.
/// - `probe` decides whether a file becomes a track; `make_track` builds the
///   track value from the absolutized path, the file name without extension,
///   and the probed duration.
/// - The same path (compared case-insensitively — Windows paths are) is only
///   collected on its first encounter.
/// - Within one directory, files are ordered case-insensitively by name;
///   multiple root arguments keep their argument order.
pub fn scan_paths<T>(
    paths: &[PathBuf],
    limits: ScanLimits,
    probe: impl Fn(&Path) -> ProbeResult,
    make_track: impl FnMut(PathBuf, String, Option<u64>) -> T,
) -> ScanOutcome<T> {
    scan_from(
        paths,
        limits,
        std::env::current_dir().ok(),
        probe,
        make_track,
    )
}

/// [`scan_paths`] with the base for relative input passed in explicitly, so
/// tests never touch the process-wide current directory.
fn scan_from<T>(
    paths: &[PathBuf],
    limits: ScanLimits,
    current_dir: Option<PathBuf>,
    probe: impl Fn(&Path) -> ProbeResult,
    mut make_track: impl FnMut(PathBuf, String, Option<u64>) -> T,
) -> ScanOutcome<T> {
    let mut outcome = ScanOutcome::default();
    // Lowercased absolute paths already seen; Windows paths are
    // case-insensitive, so duplicates must match ignoring case.
    let mut seen: HashSet<String> = HashSet::new();
    let current_dir = current_dir.as_deref();
    // Pushed in reverse so the pop order follows the argument order, and each
    // root's whole subtree is explored before the next root starts.
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    for path in paths.iter().rev() {
        let absolute = absolutize(path, current_dir);
        match fs::symlink_metadata(&absolute) {
            Ok(metadata) if metadata.is_symlink() => outcome.skipped_unreadable += 1,
            Ok(metadata) if metadata.is_dir() => {
                if mark_seen(&mut seen, &absolute) {
                    stack.push((absolute, 0));
                }
            }
            Ok(metadata) if metadata.is_file() => {
                if mark_seen(&mut seen, &absolute)
                    && account_file(&absolute, limits, &probe, &mut make_track, &mut outcome)
                {
                    return outcome;
                }
            }
            Ok(_) => outcome.skipped_unreadable += 1,
            Err(_) => outcome.skipped_unreadable += 1,
        }
    }
    while let Some((dir, depth)) = stack.pop() {
        if depth >= limits.max_depth {
            continue;
        }
        let read_dir = match fs::read_dir(&dir) {
            Ok(read_dir) => read_dir,
            Err(_) => {
                outcome.skipped_unreadable += 1;
                continue;
            }
        };
        let mut entries: Vec<(PathBuf, FileType)> = Vec::new();
        for entry in read_dir {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    outcome.skipped_unreadable += 1;
                    continue;
                }
            };
            match entry.file_type() {
                // Resolved without following the link.
                Ok(file_type) => entries.push((entry.path(), file_type)),
                Err(_) => outcome.skipped_unreadable += 1,
            }
        }
        entries.sort_by_key(|(path, _)| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        });
        // Handle this directory's own files first, then descend, so one
        // directory's tracks stay contiguous in the output.
        let mut subdirectories = Vec::new();
        for (path, file_type) in entries {
            if file_type.is_symlink() {
                // Uniform rule: never follow links, file or directory.
                outcome.skipped_unreadable += 1;
            } else if file_type.is_dir() {
                subdirectories.push(path);
            } else if file_type.is_file() {
                if mark_seen(&mut seen, &path)
                    && account_file(&path, limits, &probe, &mut make_track, &mut outcome)
                {
                    return outcome;
                }
            } else {
                outcome.skipped_unreadable += 1;
            }
        }
        // Pushed reversed so the lexicographically first directory pops first.
        for path in subdirectories.into_iter().rev() {
            if mark_seen(&mut seen, &path) {
                stack.push((path, depth + 1));
            }
        }
    }
    outcome
}

/// Absolute form of a user-provided path: relative input is joined onto the
/// current directory. No `canonicalize` — it resolves symlinks (which the
/// scan must not follow) and on Windows rewrites paths to `\\?\` form.
fn absolutize(path: &Path, current_dir: Option<&Path>) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        match current_dir {
            Some(current_dir) => current_dir.join(path),
            None => path.to_path_buf(),
        }
    }
}

/// Record `path` as seen; `false` means it was already present (a duplicate,
/// dropped silently because only the first occurrence is kept).
fn mark_seen(seen: &mut HashSet<String>, path: &Path) -> bool {
    seen.insert(path.to_string_lossy().to_lowercase())
}

/// Probe one file and turn it into a track. Returns `true` when the entry
/// budget is exhausted and the whole scan should stop.
fn account_file<T>(
    path: &Path,
    limits: ScanLimits,
    probe: &impl Fn(&Path) -> ProbeResult,
    make_track: &mut impl FnMut(PathBuf, String, Option<u64>) -> T,
    outcome: &mut ScanOutcome<T>,
) -> bool {
    if outcome.tracks.len() + outcome.skipped_unsupported + outcome.skipped_unreadable
        >= limits.max_entries
    {
        return true;
    }
    match probe(path) {
        ProbeResult::Ok { duration_secs } => {
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            outcome
                .tracks
                .push(make_track(path.to_path_buf(), name, duration_secs));
        }
        ProbeResult::Unsupported => outcome.skipped_unsupported += 1,
        ProbeResult::Unreadable => outcome.skipped_unreadable += 1,
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_track(
        path: PathBuf,
        name: String,
        duration_secs: Option<u64>,
    ) -> (PathBuf, String, Option<u64>) {
        (path, name, duration_secs)
    }

    /// Accepts every file, reporting a fixed duration.
    fn probe_ok(_path: &Path) -> ProbeResult {
        ProbeResult::Ok {
            duration_secs: Some(3),
        }
    }

    /// Extension pre-filter plus fixed duration, like a realistic probe.
    fn probe_realistic(path: &Path) -> ProbeResult {
        if !is_supported_extension(path) {
            return ProbeResult::Unsupported;
        }
        ProbeResult::Ok {
            duration_secs: Some(3),
        }
    }

    /// Temp root under the system temp dir with a unique suffix; removed on
    /// drop, which also runs when an assertion fails and unwinds.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos() as u64)
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "moiren-scan-{}-{}-{}",
                tag,
                std::process::id(),
                nanos
            ));
            fs::create_dir_all(&dir).expect("create temp root");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(dir: &Path, name: &str) {
        fs::write(dir.join(name), b"stub").expect("write test file");
    }

    fn stems(outcome: &ScanOutcome<(PathBuf, String, Option<u64>)>) -> Vec<String> {
        outcome
            .tracks
            .iter()
            .map(|(_, name, _)| name.clone())
            .collect()
    }

    #[test]
    fn nested_directories_are_scanned_in_stable_case_insensitive_order() {
        let root = TempRoot::new("nested");
        write_file(root.path(), "B.mp3");
        write_file(root.path(), "a.mp3");
        write_file(root.path(), "skipme.txt");
        let sub = root.path().join("Sub");
        fs::create_dir_all(&sub).expect("create sub");
        write_file(&sub, "c.flac");
        let deeper = sub.join("deeper");
        fs::create_dir_all(&deeper).expect("create deeper");
        write_file(&deeper, "d.ogg");

        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_realistic,
            make_track,
        );
        // Case-insensitive order within a directory, depth-first across
        // directories; the unsupported extension never reaches the list.
        assert_eq!(stems(&outcome), vec!["a", "B", "c", "d"]);
        assert_eq!(outcome.skipped_unsupported, 1);
        assert_eq!(outcome.skipped_unreadable, 0);
        // Durations from the probe flow into the builder, paths are absolute.
        for (path, _, duration) in &outcome.tracks {
            assert!(path.is_absolute());
            assert_eq!(*duration, Some(3));
        }
    }

    #[test]
    fn unreadable_probe_results_are_counted_and_do_not_stop_the_scan() {
        let root = TempRoot::new("unreadable");
        write_file(root.path(), "bad.mp3");
        write_file(root.path(), "good1.mp3");
        write_file(root.path(), "good2.mp3");
        let probe = |path: &Path| {
            if path.file_name().is_some_and(|name| name == "bad.mp3") {
                ProbeResult::Unreadable
            } else {
                ProbeResult::Ok {
                    duration_secs: None,
                }
            }
        };
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe,
            make_track,
        );
        assert_eq!(stems(&outcome), vec!["good1", "good2"]);
        assert_eq!(outcome.skipped_unreadable, 1);
        assert_eq!(outcome.skipped_unsupported, 0);
    }

    #[test]
    fn unsupported_extensions_are_skipped_and_counted() {
        let root = TempRoot::new("unsupported");
        write_file(root.path(), "song.mp3");
        write_file(root.path(), "notes.txt");
        write_file(root.path(), "clip.mp4");
        write_file(root.path(), "backup.mp3.bak");
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_realistic,
            make_track,
        );
        assert_eq!(stems(&outcome), vec!["song"]);
        assert_eq!(outcome.skipped_unsupported, 3);
    }

    #[test]
    fn directories_at_max_depth_are_not_descended_into() {
        let root = TempRoot::new("depth");
        write_file(root.path(), "l0.mp3");
        let d1 = root.path().join("d1");
        fs::create_dir_all(&d1).expect("create d1");
        write_file(&d1, "l1.mp3");
        let d2 = d1.join("d2");
        fs::create_dir_all(&d2).expect("create d2");
        write_file(&d2, "l2.mp3");
        let d3 = d2.join("d3");
        fs::create_dir_all(&d3).expect("create d3");
        write_file(&d3, "l3.mp3");

        let limited = ScanLimits {
            max_depth: 2,
            max_entries: 50_000,
        };
        let outcome = scan_paths(&[root.path().to_path_buf()], limited, probe_ok, make_track);
        // d2 sits at depth 2 == max_depth, so l2 and l3 are never seen.
        assert_eq!(stems(&outcome), vec!["l0", "l1"]);

        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert_eq!(stems(&outcome), vec!["l0", "l1", "l2", "l3"]);
    }

    #[test]
    fn scanning_stops_once_the_entry_budget_is_exhausted() {
        let root = TempRoot::new("budget");
        for name in ["f1.mp3", "f2.mp3", "f3.mp3", "f4.mp3", "f5.mp3"] {
            write_file(root.path(), name);
        }
        let limited = ScanLimits {
            max_depth: 32,
            max_entries: 3,
        };
        let outcome = scan_paths(&[root.path().to_path_buf()], limited, probe_ok, make_track);
        assert_eq!(stems(&outcome), vec!["f1", "f2", "f3"]);

        // Skipped files consume the same budget.
        let root = TempRoot::new("budget-skip");
        write_file(root.path(), "a.txt");
        write_file(root.path(), "b.mp3");
        write_file(root.path(), "c.mp3");
        write_file(root.path(), "d.mp3");
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            limited,
            probe_realistic,
            make_track,
        );
        // a.txt (unsupported) + b.mp3 + c.mp3 = 3 accounted; d.mp3 never probed.
        assert_eq!(stems(&outcome), vec!["b", "c"]);
        assert_eq!(outcome.skipped_unsupported, 1);
    }

    #[test]
    fn duplicate_paths_are_only_collected_once() {
        let root = TempRoot::new("dedup");
        write_file(root.path(), "a.mp3");
        let file = root.path().join("a.mp3");
        let paths = vec![root.path().to_path_buf(), root.path().to_path_buf(), file];
        let outcome = scan_paths(&paths, ScanLimits::default(), probe_ok, make_track);
        assert_eq!(stems(&outcome), vec!["a"]);
        // Duplicates are dropped silently, not counted as failures.
        assert_eq!(outcome.skipped_unsupported, 0);
        assert_eq!(outcome.skipped_unreadable, 0);

        // Case-insensitive match (Windows path semantics).
        let upper = PathBuf::from(root.path().to_string_lossy().to_uppercase());
        let paths = vec![upper, root.path().to_path_buf()];
        let outcome = scan_paths(&paths, ScanLimits::default(), probe_ok, make_track);
        assert_eq!(stems(&outcome), vec!["a"]);

        // A subdirectory also given as its own root argument is walked once,
        // and argument order decides output order.
        let sub = root.path().join("sub");
        fs::create_dir_all(&sub).expect("create sub");
        write_file(&sub, "s.mp3");
        let paths = vec![root.path().to_path_buf(), sub.clone()];
        let outcome = scan_paths(&paths, ScanLimits::default(), probe_ok, make_track);
        assert_eq!(stems(&outcome), vec!["a", "s"]);
        let paths = vec![sub, root.path().to_path_buf()];
        let outcome = scan_paths(&paths, ScanLimits::default(), probe_ok, make_track);
        assert_eq!(stems(&outcome), vec!["s", "a"]);
    }

    #[test]
    fn an_empty_directory_yields_an_empty_outcome() {
        let root = TempRoot::new("empty");
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert!(outcome.tracks.is_empty());
        assert_eq!(outcome.skipped_unsupported, 0);
        assert_eq!(outcome.skipped_unreadable, 0);
        // A missing path counts as unreadable without aborting the rest.
        let missing = root.path().join("does-not-exist");
        let outcome = scan_paths(
            &[missing, root.path().to_path_buf()],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert_eq!(outcome.skipped_unreadable, 1);
        assert_eq!(outcome.tracks.len(), 0);
    }

    #[test]
    fn supported_extensions_match_case_insensitively() {
        assert!(is_supported_extension(Path::new("song.MP3")));
        assert!(is_supported_extension(Path::new("song.WaV")));
        assert!(is_supported_extension(Path::new("song.flac")));
        assert!(is_supported_extension(Path::new("song.OGG")));
        assert!(is_supported_extension(Path::new("song.m4a")));
        assert!(!is_supported_extension(Path::new("song.txt")));
        assert!(!is_supported_extension(Path::new("no-extension")));
        assert!(!is_supported_extension(Path::new("song.mp3.bak")));
    }

    #[test]
    fn directory_symlinks_are_skipped_and_counted_unreadable() {
        // The link target lives outside the scanned tree, so "hidden" could
        // only ever reach the outcome by following the link.
        let target_root = TempRoot::new("symlink-target");
        let target = target_root.path().join("target");
        fs::create_dir_all(&target).expect("create target");
        write_file(&target, "hidden.mp3");
        let root = TempRoot::new("symlink-dir");
        write_file(root.path(), "real.mp3");
        let link = root.path().join("link");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&target, &link).is_ok();
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(not(any(windows, unix)))]
        let created = false;
        if !created {
            // Windows needs developer mode or admin rights for symlinks; the
            // environment may legitimately refuse, so skip without failing.
            log::warn!(
                target: "moiren::audio::service",
                "skipping directory symlink case: symbolic link creation not permitted"
            );
            return;
        }
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert_eq!(stems(&outcome), vec!["real"]);
        assert_eq!(outcome.skipped_unreadable, 1);
    }

    #[test]
    fn file_symlinks_are_skipped_and_counted_unreadable() {
        let root = TempRoot::new("symlink-file");
        write_file(root.path(), "real.mp3");
        write_file(root.path(), "target.mp3");
        let target = root.path().join("target.mp3");
        let link = root.path().join("link.mp3");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        #[cfg(not(any(windows, unix)))]
        let created = false;
        if !created {
            log::warn!(
                target: "moiren::audio::service",
                "skipping file symlink case: symbolic link creation not permitted"
            );
            return;
        }
        let outcome = scan_paths(
            &[root.path().to_path_buf()],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert_eq!(stems(&outcome), vec!["real", "target"]);
        assert_eq!(outcome.skipped_unreadable, 1);
    }

    #[test]
    fn relative_root_paths_are_resolved_against_the_current_directory() {
        let root = TempRoot::new("relative");
        write_file(root.path(), "song.mp3");
        // An explicit base keeps this test off the process-wide current
        // directory, which other tests in the same binary depend on.
        let from_file = scan_from(
            &[PathBuf::from("song.mp3")],
            ScanLimits::default(),
            Some(root.path().to_path_buf()),
            probe_ok,
            make_track,
        );
        let from_dir = scan_from(
            &[PathBuf::from(".")],
            ScanLimits::default(),
            Some(root.path().to_path_buf()),
            probe_ok,
            make_track,
        );
        assert_eq!(stems(&from_file), vec!["song"]);
        assert_eq!(stems(&from_dir), vec!["song"]);
        for (path, _, _) in from_file.tracks.iter().chain(from_dir.tracks.iter()) {
            assert!(path.is_absolute());
            assert!(path.starts_with(root.path()));
        }
        // No base available: the relative path is used as given, and a miss
        // is reported unreadable instead of panicking.
        let nowhere = scan_from(
            &[PathBuf::from("moiren-scan-no-such-file.mp3")],
            ScanLimits::default(),
            None,
            probe_ok,
            make_track,
        );
        assert_eq!(nowhere.skipped_unreadable, 1);
        // The public entry point resolves against the real current directory.
        // `cargo test` runs this binary from the package root, where
        // `Cargo.toml` exists as a relative path.
        let real = scan_paths(
            &[PathBuf::from("Cargo.toml")],
            ScanLimits::default(),
            probe_ok,
            make_track,
        );
        assert_eq!(stems(&real), vec!["Cargo"]);
        assert!(real.tracks[0].0.is_absolute());
    }
}
