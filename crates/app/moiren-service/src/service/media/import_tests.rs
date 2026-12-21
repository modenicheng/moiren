//! Tests for the import adapter: real engine probes against the shared
//! fixture set (embedded here and copied into per-test temp roots), plus the
//! pure batch helpers. Read-only use of the repository fixtures.

use std::fs;
use std::path::{Path, PathBuf};

use super::*;

const WAV: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.wav"
));
const FLAC: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.flac"
));
const MP3: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.mp3"
));
const OGG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.ogg"
));
const M4A: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/tone-440-8k-2s.m4a"
));
const TRUNCATED_MP3: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../audio/moiren-media/tests/fixtures/media/truncated-440-8k.mp3"
));

/// RIFF header plus a fmt chunk header whose data is cut off: the marker
/// scan still recognizes the container, but the reader cannot finish opening
/// it, which is the import's "corrupt file" case.
fn corrupt_wav() -> &'static [u8] {
    &WAV[..28]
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
            "moiren-import-{}-{}-{}",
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

fn write_bytes(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, bytes).expect("write fixture copy");
    path
}

#[test]
fn classify_reports_two_seconds_for_all_five_playlist_format_fixtures() {
    let root = TempRoot::new("classify-formats");
    for (name, bytes) in [
        ("tone.wav", WAV),
        ("tone.flac", FLAC),
        ("tone.mp3", MP3),
        ("tone.ogg", OGG),
        ("tone.m4a", M4A),
    ] {
        let path = write_bytes(root.path(), name, bytes);
        assert_eq!(
            classify(&path),
            ProbeResult::Ok {
                duration_secs: Some(2)
            },
            "{name} classifies with a whole-second length"
        );
    }
}

#[test]
fn classify_reports_the_truncated_mp3_by_its_header_without_panicking() {
    let root = TempRoot::new("classify-truncated");
    let path = write_bytes(root.path(), "truncated.mp3", TRUNCATED_MP3);
    // Reaching the assertion at all proves the probe decides instead of
    // panicking. Measured verdict, recorded per the brief: `Ok` with two
    // seconds. The fixture's Xing header still advertises the full length
    // and the probe reads container headers only, so the truncation is
    // invisible here and only surfaces as a decode/corrupt failure later.
    let verdict = classify(&path);
    assert_eq!(
        verdict,
        ProbeResult::Ok {
            duration_secs: Some(2)
        },
        "truncated mp3 classifies by its (intact) header"
    );
}

#[test]
fn classify_skips_text_files_without_probing_and_reports_missing_files_unreadable() {
    let root = TempRoot::new("classify-edges");
    let txt = write_bytes(root.path(), "notes.txt", b"plain text, no audio container");
    assert_eq!(classify(&txt), ProbeResult::Unsupported);
    // The extension filter is case-insensitive, so an upper-case suffix is
    // skipped without opening the file either.
    let upper = write_bytes(root.path(), "notes.TXT", b"plain text, no audio container");
    assert_eq!(classify(&upper), ProbeResult::Unsupported);
    // A supported extension on a path that does not exist is a read failure.
    let missing = root.path().join("gone.wav");
    assert_eq!(classify(&missing), ProbeResult::Unreadable);
}

#[test]
fn scan_import_turns_mixed_file_and_directory_arguments_into_ordered_tracks() {
    let root = TempRoot::new("scan-import");
    let wav = write_bytes(root.path(), "alpha.wav", WAV);
    let flac = write_bytes(root.path(), "beta.flac", FLAC);
    write_bytes(root.path(), "corrupt.wav", corrupt_wav());
    write_bytes(root.path(), "notes.txt", b"plain text, no audio container");
    let sub = root.path().join("sub");
    fs::create_dir_all(&sub).expect("create sub");
    let ogg = write_bytes(&sub, "gamma.ogg", OGG);

    // The flac is both a root argument and inside the directory: collected
    // once, at its argument position; the directory copy is a silent
    // duplicate, like every repeated path.
    let paths = vec![flac.clone(), root.path().to_path_buf()];
    let outcome = scan_import(&paths, ScanLimits::default());

    let found: Vec<&Path> = outcome
        .tracks
        .iter()
        .map(|track| track.path.as_path())
        .collect();
    assert_eq!(found, vec![flac.as_path(), wav.as_path(), ogg.as_path()]);
    let titles: Vec<&str> = outcome
        .tracks
        .iter()
        .map(|track| track.title.as_str())
        .collect();
    assert_eq!(titles, vec!["beta", "alpha", "gamma"]);
    for track in &outcome.tracks {
        assert!(track.path.is_absolute());
        assert_eq!(track.duration_secs, Some(2), "{}", track.title);
    }
    assert_eq!(outcome.skipped_unsupported, 1, "the .txt file");
    assert_eq!(
        outcome.skipped_unreadable, 1,
        "the corrupt wav: measured counters after a failed run tell the truth"
    );
}

#[test]
fn missing_indexes_reports_only_the_tracks_whose_file_is_gone() {
    let root = TempRoot::new("missing");
    let first = write_bytes(root.path(), "a.wav", WAV);
    let second = write_bytes(root.path(), "b.wav", WAV);
    let third = write_bytes(root.path(), "c.wav", WAV);
    let tracks = vec![
        Track::from_path(&first, Some(2)),
        Track::from_path(&second, Some(2)),
        Track::from_path(&third, Some(2)),
    ];
    assert_eq!(missing_indexes(&tracks), Vec::<usize>::new());
    fs::remove_file(&second).expect("remove the middle file");
    assert_eq!(missing_indexes(&tracks), vec![1]);
    // The check follows the list it is given: after the gone entry is
    // removed, the shifted batch reports the new position of the other
    // deleted file.
    fs::remove_file(&third).expect("remove the last file");
    let rest = vec![tracks[0].clone(), tracks[2].clone()];
    assert_eq!(missing_indexes(&rest), vec![1]);
}

#[test]
fn dedupe_and_cap_drops_case_insensitive_duplicates_of_existing_and_batch_paths() {
    let existing = vec![Track::from_path(Path::new("C:/music/a.mp3"), None)];
    let incoming = vec![
        // Case variant of an existing path.
        Track::from_path(Path::new("C:/MUSIC/A.MP3"), Some(1)),
        Track::from_path(Path::new("C:/music/b.flac"), Some(2)),
        // Case variant of a path already kept from this same batch.
        Track::from_path(Path::new("c:/Music/B.FLAC"), Some(3)),
    ];
    let (kept, deduped, capped) = dedupe_and_cap(&existing, incoming);
    assert_eq!(deduped, 2);
    assert_eq!(capped, 0);
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].path, PathBuf::from("C:/music/b.flac"));
    assert_eq!(kept[0].duration_secs, Some(2));
}

#[test]
fn dedupe_and_cap_truncates_to_the_remaining_capacity_and_counts_the_drops() {
    let existing: Vec<Track> = (0..MAX_TRACKS - 2)
        .map(|index| Track::from_path(Path::new(&format!("C:/m/{index}.mp3")), None))
        .collect();
    let incoming: Vec<Track> = (0..5)
        .map(|index| Track::from_path(Path::new(&format!("C:/new/{index}.mp3")), None))
        .collect();
    let (kept, deduped, capped) = dedupe_and_cap(&existing, incoming);
    assert_eq!(deduped, 0);
    assert_eq!(capped, 3);
    assert_eq!(kept.len(), 2);
    // The first incoming tracks win the remaining capacity, order preserved.
    assert_eq!(kept[0].title, "0");
    assert_eq!(kept[1].title, "1");
    assert_eq!(existing.len() + kept.len(), MAX_TRACKS);

    // At full capacity every incoming track is counted over the limit; the
    // batch is fresh here, so nothing can count as a duplicate.
    let mut full = existing.clone();
    full.extend(kept);
    let fresh: Vec<Track> = (0..3)
        .map(|index| Track::from_path(Path::new(&format!("C:/fresh/{index}.mp3")), None))
        .collect();
    let (kept, deduped, capped) = dedupe_and_cap(&full, fresh);
    assert!(kept.is_empty());
    assert_eq!(deduped, 0);
    assert_eq!(capped, 3);
}
