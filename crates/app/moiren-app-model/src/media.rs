//! Persisted media playlist state: the playlist/track values, the play
//! modes, and the reversible `MediaEdit` vocabulary the service applies.
//! Everything here is control-side index and content bookkeeping over owned
//! data — no I/O, no locks, no audio thread involvement. Validation errors
//! are plain English sentences, mirroring the other service-layer
//! validators; user-facing wording is chosen later through the fault-catalog
//! layer.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The four play modes, in the order the mode button cycles through. The
/// serde names are the persisted form in project documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    #[default]
    Sequential,
    SingleLoop,
    ListLoop,
    Shuffle,
}

impl PlayMode {
    /// Icon button rotation order: Sequential → SingleLoop → ListLoop →
    /// Shuffle → Sequential.
    pub fn next(self) -> Self {
        match self {
            PlayMode::Sequential => PlayMode::SingleLoop,
            PlayMode::SingleLoop => PlayMode::ListLoop,
            PlayMode::ListLoop => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::Sequential,
        }
    }
}

/// Track capacity of one playlist.
pub const MAX_TRACKS: usize = 4096;
/// Playlist name limit, counted in characters.
pub const MAX_PLAYLIST_NAME: usize = 64;
/// Longest track title the document accepts, in bytes.
pub const MAX_TITLE_BYTES: usize = 256;

/// Persisted playlist content of a media node: at least one playlist, the
/// active one, the selected/last-played track inside it, and the play mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MediaState {
    pub playlists: Vec<Playlist>,
    /// Index into `playlists` of the list the UI edits and the transport
    /// plays from.
    pub active: usize,
    /// Selected/last-played track as an index into the active list. Loading
    /// a project only selects; it never starts playback.
    pub current: Option<usize>,
    pub mode: PlayMode,
}

/// One named, ordered list of tracks. `id` is unique within a document and
/// survives rename and reorder, so UI selection can key on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playlist {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<Track>,
}

/// One entry of a playlist. `title` is derived from the file name at import
/// time and not user-editable in v1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub path: PathBuf,
    pub title: String,
    /// Whole seconds; `None` when the probe could not tell (shown as `—`).
    pub duration_secs: Option<u64>,
}

/// One reversible playlist edit. Indexes address the active state the edit
/// is applied to; every failure leaves the state untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaEdit {
    /// `at` is the insert position inside the playlist, `None` appends.
    /// Paths already present in the list (case-insensitively) are skipped.
    AddTracks {
        playlist: usize,
        tracks: Vec<Track>,
        at: Option<usize>,
    },
    RemoveTrack {
        playlist: usize,
        index: usize,
    },
    Clear {
        playlist: usize,
    },
    /// Remove `from` first, then insert at `to` in the shortened list.
    MoveTrack {
        playlist: usize,
        from: usize,
        to: usize,
    },
    SetMode(PlayMode),
    AddPlaylist {
        name: String,
    },
    RenamePlaylist {
        playlist: usize,
        name: String,
    },
    /// The last remaining playlist cannot be removed.
    RemovePlaylist {
        playlist: usize,
    },
    SetActivePlaylist {
        playlist: usize,
    },
}

impl MediaState {
    /// One empty list named "Playlist"; `current = None`;
    /// `mode = Sequential`.
    pub fn empty() -> Self {
        Self {
            playlists: vec![Playlist {
                // The seeded list takes id 0 so a fresh state still offers
                // id 1 as the next free one; every later AddPlaylist
                // allocates upward from there.
                id: 0,
                name: "Playlist".into(),
                tracks: Vec::new(),
            }],
            active: 0,
            current: None,
            mode: PlayMode::Sequential,
        }
    }

    pub fn active(&self) -> Option<&Playlist> {
        self.playlists.get(self.active)
    }

    pub fn active_mut(&mut self) -> Option<&mut Playlist> {
        self.playlists.get_mut(self.active)
    }

    /// Next free playlist id: one above the current maximum, starting at 1.
    pub fn next_playlist_id(&self) -> u64 {
        self.playlists.iter().map(|list| list.id).max().unwrap_or(0) + 1
    }

    /// Structural validity of the whole state. This checks indexes and
    /// content only; whether a node may carry media state at all is the
    /// graph layer's business.
    pub fn validate(&self) -> Result<(), String> {
        if self.playlists.is_empty() {
            return Err("media state requires at least one playlist".into());
        }
        if self.active >= self.playlists.len() {
            return Err("active playlist index is out of range".into());
        }
        let mut ids = BTreeSet::new();
        for playlist in &self.playlists {
            validate_playlist_name(&playlist.name)?;
            if !ids.insert(playlist.id) {
                return Err(format!("playlist id {} is not unique", playlist.id));
            }
            if playlist.tracks.len() > MAX_TRACKS {
                return Err(format!("a playlist holds at most {MAX_TRACKS} tracks"));
            }
            for track in &playlist.tracks {
                validate_track(track)?;
            }
        }
        if let Some(current) = self.current
            && current >= self.active().map_or(0, |list| list.tracks.len())
        {
            return Err("current track index is out of range".into());
        }
        Ok(())
    }

    /// Apply one edit. On failure `self` is left unchanged; on success
    /// `current` has been corrected so it still names the same track, or
    /// `None` where the contract demands it.
    pub fn apply(&mut self, edit: MediaEdit) -> Result<(), String> {
        // Work on a scratch copy so a failed edit discards its partial
        // result wholesale; control-side edits are small enough that the
        // clone costs nothing worth optimizing.
        let mut next = self.clone();
        match edit {
            MediaEdit::AddTracks {
                playlist,
                tracks,
                at,
            } => {
                let list = playlist_mut(&mut next, playlist)?;
                let at = at.unwrap_or(list.tracks.len());
                if at > list.tracks.len() {
                    return Err("track insert position is out of range".into());
                }
                let mut added = 0;
                for track in tracks {
                    // Check against the evolving list, so a path repeated
                    // inside the batch is skipped with its first copy too.
                    if list
                        .tracks
                        .iter()
                        .any(|existing| same_track_path(&existing.path, &track.path))
                    {
                        continue;
                    }
                    if list.tracks.len() >= MAX_TRACKS {
                        return Err(format!("a playlist holds at most {MAX_TRACKS} tracks"));
                    }
                    list.tracks.insert(at + added, track);
                    added += 1;
                }
                // Tracks at or after the insert position moved back; a
                // current pointing at one of them follows (only when editing
                // the active playlist, which `next.current` indexes into).
                if playlist == next.active
                    && let Some(current) = next.current
                    && current >= at
                {
                    next.current = Some(current + added);
                }
            }
            MediaEdit::RemoveTrack { playlist, index } => {
                let list = playlist_mut(&mut next, playlist)?;
                if index >= list.tracks.len() {
                    return Err("track index is out of range".into());
                }
                list.tracks.remove(index);
                if playlist == next.active {
                    match next.current {
                        Some(current) if current == index => next.current = None,
                        Some(current) if current > index => next.current = Some(current - 1),
                        _ => {}
                    }
                }
            }
            MediaEdit::Clear { playlist } => {
                let list = playlist_mut(&mut next, playlist)?;
                list.tracks.clear();
                if playlist == next.active {
                    next.current = None;
                }
            }
            MediaEdit::MoveTrack { playlist, from, to } => {
                let list = playlist_mut(&mut next, playlist)?;
                if from >= list.tracks.len() {
                    return Err("track index is out of range".into());
                }
                // `to` addresses the list after `from` was removed, so it
                // tops out one below the original length.
                if to >= list.tracks.len() {
                    return Err("track insert position is out of range".into());
                }
                let track = list.tracks.remove(from);
                list.tracks.insert(to, track);
                // Current follows the moved track itself only on the active
                // playlist. Everything strictly between `from` and `to` shifts
                // by one toward the vacated slot: moving down (to < from) bumps
                // `to..from` up, moving up (to > from) pulls `from+1..=to` down.
                // Outside that window nothing changes.
                if playlist == next.active {
                    next.current = next.current.map(|index| {
                        if index == from {
                            to
                        } else if to < from && (to..from).contains(&index) {
                            index + 1
                        } else if to > from && (from + 1..=to).contains(&index) {
                            index - 1
                        } else {
                            index
                        }
                    });
                }
            }
            MediaEdit::SetMode(mode) => next.mode = mode,
            MediaEdit::AddPlaylist { name } => {
                validate_playlist_name(&name)?;
                next.playlists.push(Playlist {
                    id: next.next_playlist_id(),
                    name,
                    tracks: Vec::new(),
                });
                // Appending a list deliberately leaves active/current alone:
                // the user is still looking at the list they had selected.
            }
            MediaEdit::RenamePlaylist { playlist, name } => {
                validate_playlist_name(&name)?;
                playlist_mut(&mut next, playlist)?.name = name;
            }
            MediaEdit::RemovePlaylist { playlist } => {
                if next.playlists.len() <= 1 {
                    return Err("the last playlist cannot be removed".into());
                }
                if playlist >= next.playlists.len() {
                    return Err("playlist index is out of range".into());
                }
                next.playlists.remove(playlist);
                if playlist < next.active {
                    // Removed before the active list: active follows its
                    // content left, and current keeps pointing at the same
                    // track of the same (unmoved) list.
                    next.active -= 1;
                } else if playlist == next.active {
                    // The active list is gone: fall back to the previous
                    // list, or the new first list when it was the first.
                    next.active = next.active.saturating_sub(1).min(next.playlists.len() - 1);
                    next.current = None;
                }
            }
            MediaEdit::SetActivePlaylist { playlist } => {
                if playlist >= next.playlists.len() {
                    return Err("playlist index is out of range".into());
                }
                next.active = playlist;
                next.current = None;
            }
        }
        next.reconcile_current();
        *self = next;
        Ok(())
    }

    /// Correction pass for `current`: after removals, clears, moves and
    /// list switches it must still name the same track, or be `None`. The
    /// per-edit rules above do the precise shifts; this pass is idempotent
    /// and only catches an index left past the end of the active list.
    pub fn reconcile_current(&mut self) {
        let len = self.active().map_or(0, |list| list.tracks.len());
        if let Some(current) = self.current
            && current >= len
        {
            self.current = None;
        }
    }
}

impl Track {
    /// Build a track from a file path: the title is the file name without
    /// its extension, derived once because the user cannot edit it in v1.
    /// A name longer than [`MAX_TITLE_BYTES`] is cut on a character boundary
    /// so every imported track passes `validate`.
    pub fn from_path(path: &Path, duration_secs: Option<u64>) -> Self {
        Self {
            path: path.to_path_buf(),
            title: fit_title(
                path.file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            ),
            duration_secs,
        }
    }
}

/// Cut `text` to at most [`MAX_TITLE_BYTES`] without splitting a character.
fn fit_title(text: String) -> String {
    if text.len() <= MAX_TITLE_BYTES {
        return text;
    }
    let mut end = MAX_TITLE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Whether two paths name the same track. Windows paths are
/// case-insensitive, so compare the lossy lowercased forms; no
/// canonicalization, matching the import scan's duplicate rule.
pub fn same_track_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Shared playlist-name check for validation and the two name edits.
fn validate_playlist_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('\0') || name.chars().count() > MAX_PLAYLIST_NAME {
        return Err(format!(
            "playlist name must contain 1..{MAX_PLAYLIST_NAME} characters without NUL"
        ));
    }
    Ok(())
}

fn validate_track(track: &Track) -> Result<(), String> {
    if track.title.is_empty() || track.title.contains('\0') || track.title.len() > MAX_TITLE_BYTES {
        return Err("track title must contain 1..256 bytes without NUL".into());
    }
    if track.path.as_os_str().is_empty() || track.path.to_string_lossy().contains('\0') {
        return Err("track path must not be empty or contain NUL".into());
    }
    Ok(())
}

fn playlist_mut(state: &mut MediaState, playlist: usize) -> Result<&mut Playlist, String> {
    state
        .playlists
        .get_mut(playlist)
        .ok_or_else(|| "playlist index is out of range".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(index: usize) -> Track {
        Track::from_path(
            &PathBuf::from(format!("C:/music/{index}.mp3")),
            Some(index as u64),
        )
    }

    fn state_with_tracks(count: usize) -> MediaState {
        let mut state = MediaState::empty();
        let list = state.active_mut().expect("empty state has an active list");
        list.tracks = (0..count).map(track).collect();
        state
    }

    fn applied(state: &mut MediaState, edit: MediaEdit) {
        state.apply(edit).expect("edit applies");
    }

    #[test]
    fn empty_state_is_valid_and_allocates_playlist_ids_from_one() {
        let mut state = MediaState::empty();
        state.validate().expect("empty state is valid");
        assert_eq!(state.playlists.len(), 1);
        assert_eq!(state.playlists[0].name, "Playlist");
        assert!(state.playlists[0].tracks.is_empty());
        assert_eq!(state.active, 0);
        assert_eq!(state.current, None);
        assert_eq!(state.mode, PlayMode::Sequential);
        assert_eq!(state.next_playlist_id(), 1);
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        assert_eq!(state.playlists[1].id, 1);
        assert_eq!(state.next_playlist_id(), 2);
    }

    #[test]
    fn validate_rejects_a_state_without_playlists() {
        let mut state = MediaState::empty();
        state.playlists.clear();
        assert!(state.validate().is_err());
    }

    #[test]
    fn validate_rejects_an_active_index_past_the_last_playlist() {
        let mut state = MediaState::empty();
        state.active = 1;
        assert!(state.validate().is_err());
    }

    #[test]
    fn validate_rejects_duplicate_playlist_ids() {
        let mut state = MediaState::empty();
        let mut second = state.playlists[0].clone();
        second.id = state.playlists[0].id;
        second.name = "twin".into();
        state.playlists.push(second);
        assert!(state.validate().is_err());
    }

    #[test]
    fn validate_rejects_playlist_names_outside_one_to_64_characters() {
        for name in [
            String::new(),
            "x".repeat(MAX_PLAYLIST_NAME + 1),
            "\0nul".into(),
        ] {
            let mut state = MediaState::empty();
            state.playlists[0].name = name;
            assert!(state.validate().is_err(), "{state:?}");
        }
    }

    #[test]
    fn validate_rejects_playlists_over_the_track_capacity() {
        let mut state = state_with_tracks(MAX_TRACKS + 1);
        assert!(state.validate().is_err());
        state.playlists[0].tracks.truncate(MAX_TRACKS);
        state.validate().expect("at capacity is valid");
    }

    #[test]
    fn validate_rejects_track_titles_outside_one_to_256_bytes() {
        for title in [String::new(), "x".repeat(257), "\0nul".into()] {
            let mut state = MediaState::empty();
            state.playlists[0].tracks = vec![Track {
                path: PathBuf::from("C:/music/a.mp3"),
                title,
                duration_secs: None,
            }];
            assert!(state.validate().is_err(), "{state:?}");
        }
    }

    #[test]
    fn validate_rejects_empty_or_nul_track_paths() {
        for path in [PathBuf::new(), PathBuf::from("C:/bad\0.mp3")] {
            let mut state = MediaState::empty();
            state.playlists[0].tracks = vec![Track {
                path,
                title: "ok".into(),
                duration_secs: None,
            }];
            assert!(state.validate().is_err(), "{state:?}");
        }
    }

    #[test]
    fn validate_rejects_a_current_index_past_the_active_list() {
        let mut state = state_with_tracks(2);
        state.current = Some(2);
        assert!(state.validate().is_err());
        state.current = Some(1);
        state.validate().expect("in-range current is valid");
    }

    #[test]
    fn apply_add_tracks_appends_by_default_and_inserts_shifting_current() {
        let mut state = state_with_tracks(2);
        applied(
            &mut state,
            MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![track(2)],
                at: None,
            },
        );
        assert_eq!(state.playlists[0].tracks.len(), 3);
        // current stays on the same track while appending.
        state.current = Some(2);
        applied(
            &mut state,
            MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![track(3), track(4)],
                at: Some(0),
            },
        );
        let titles: Vec<&str> = state.playlists[0]
            .tracks
            .iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(titles, vec!["3", "4", "0", "1", "2"]);
        // The selected track "2" moved from index 2 to 4.
        assert_eq!(state.current, Some(4));
    }

    #[test]
    fn apply_add_tracks_skips_paths_already_present_case_insensitively() {
        let mut state = state_with_tracks(1);
        let upper = Track::from_path(&PathBuf::from("C:/MUSIC/0.MP3"), None);
        applied(
            &mut state,
            MediaEdit::AddTracks {
                playlist: 0,
                tracks: vec![upper, track(1), track(1)],
                at: None,
            },
        );
        // The case-variant of track 0 and the batch-internal duplicate of
        // track 1 are both dropped.
        assert_eq!(state.playlists[0].tracks.len(), 2);
    }

    #[test]
    fn apply_add_tracks_fails_without_changes_on_limit_overflow_or_bad_position() {
        let mut state = state_with_tracks(MAX_TRACKS);
        let before = state.clone();
        assert!(
            state
                .apply(MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: vec![track(MAX_TRACKS)],
                    at: None,
                })
                .is_err()
        );
        assert_eq!(state, before);
        assert!(
            state
                .apply(MediaEdit::AddTracks {
                    playlist: 0,
                    tracks: vec![track(MAX_TRACKS)],
                    at: Some(MAX_TRACKS + 1),
                })
                .is_err()
        );
        assert_eq!(state, before);
    }

    #[test]
    fn apply_remove_track_drops_current_and_backfills_later_indices() {
        let mut state = state_with_tracks(3);
        state.current = Some(1);
        applied(
            &mut state,
            MediaEdit::RemoveTrack {
                playlist: 0,
                index: 1,
            },
        );
        assert_eq!(state.playlists[0].tracks.len(), 2);
        assert_eq!(state.current, None);

        let mut state = state_with_tracks(3);
        state.current = Some(2);
        applied(
            &mut state,
            MediaEdit::RemoveTrack {
                playlist: 0,
                index: 0,
            },
        );
        assert_eq!(state.current, Some(1));

        let mut state = state_with_tracks(3);
        state.current = Some(0);
        applied(
            &mut state,
            MediaEdit::RemoveTrack {
                playlist: 0,
                index: 2,
            },
        );
        assert_eq!(state.current, Some(0));
        assert!(
            state
                .apply(MediaEdit::RemoveTrack {
                    playlist: 0,
                    index: 9
                })
                .is_err()
        );
    }

    #[test]
    fn apply_clear_empties_the_list_and_forgets_current() {
        let mut state = state_with_tracks(2);
        state.current = Some(1);
        applied(&mut state, MediaEdit::Clear { playlist: 0 });
        assert!(state.playlists[0].tracks.is_empty());
        assert_eq!(state.current, None);
        assert!(state.apply(MediaEdit::Clear { playlist: 5 }).is_err());
    }

    #[test]
    fn apply_move_track_moves_current_in_all_three_position_relations() {
        // current on the moved track itself.
        let mut state = state_with_tracks(4);
        state.current = Some(0);
        applied(
            &mut state,
            MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 2,
            },
        );
        assert_eq!(state.current, Some(2));

        // Moving down (to < from): indexes in [to, from) shift up by one.
        let mut state = state_with_tracks(4);
        state.current = Some(1);
        applied(
            &mut state,
            MediaEdit::MoveTrack {
                playlist: 0,
                from: 3,
                to: 0,
            },
        );
        assert_eq!(state.current, Some(2));

        // Moving up (to > from): indexes in (from, to] shift down by one.
        let mut state = state_with_tracks(4);
        state.current = Some(2);
        applied(
            &mut state,
            MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 3,
            },
        );
        assert_eq!(state.current, Some(1));

        // Outside the affected window: unchanged.
        let mut state = state_with_tracks(4);
        state.current = Some(3);
        applied(
            &mut state,
            MediaEdit::MoveTrack {
                playlist: 0,
                from: 0,
                to: 2,
            },
        );
        assert_eq!(state.current, Some(3));

        // Out-of-range source and target.
        let mut state = state_with_tracks(2);
        assert!(
            state
                .apply(MediaEdit::MoveTrack {
                    playlist: 0,
                    from: 2,
                    to: 0
                })
                .is_err()
        );
        assert!(
            state
                .apply(MediaEdit::MoveTrack {
                    playlist: 0,
                    from: 0,
                    to: 2
                })
                .is_err()
        );
    }

    #[test]
    fn apply_set_mode_updates_the_play_mode() {
        let mut state = MediaState::empty();
        applied(&mut state, MediaEdit::SetMode(PlayMode::Shuffle));
        assert_eq!(state.mode, PlayMode::Shuffle);
    }

    #[test]
    fn apply_add_playlist_appends_with_a_fresh_id_without_touching_active_or_current() {
        let mut state = state_with_tracks(2);
        state.active = 0;
        state.current = Some(1);
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "road trip".into(),
            },
        );
        assert_eq!(state.playlists.len(), 2);
        assert_eq!(state.playlists[1].id, 1);
        assert!(state.playlists[1].tracks.is_empty());
        assert_eq!(state.active, 0);
        assert_eq!(state.current, Some(1));
        assert!(
            state
                .apply(MediaEdit::AddPlaylist {
                    name: String::new(),
                })
                .is_err()
        );
    }

    #[test]
    fn apply_rename_playlist_updates_the_name_and_validates_length() {
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::RenamePlaylist {
                playlist: 0,
                name: "renamed".into(),
            },
        );
        assert_eq!(state.playlists[0].name, "renamed");
        let before = state.clone();
        assert!(
            state
                .apply(MediaEdit::RenamePlaylist {
                    playlist: 0,
                    name: "x".repeat(MAX_PLAYLIST_NAME + 1),
                })
                .is_err()
        );
        assert_eq!(state, before);
        assert!(
            state
                .apply(MediaEdit::RenamePlaylist {
                    playlist: 3,
                    name: "elsewhere".into(),
                })
                .is_err()
        );
    }

    #[test]
    fn apply_remove_playlist_refuses_the_last_list_and_bad_indexes() {
        let mut state = MediaState::empty();
        assert!(
            state
                .apply(MediaEdit::RemovePlaylist { playlist: 0 })
                .is_err()
        );
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        assert!(
            state
                .apply(MediaEdit::RemovePlaylist { playlist: 7 })
                .is_err()
        );
        assert_eq!(state.playlists.len(), 2);
    }

    #[test]
    fn apply_remove_playlist_falls_back_when_the_active_list_is_removed() {
        // Removing the middle list of three: active falls to the previous.
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "third".into(),
            },
        );
        state.active = 1;
        // Real tracks make `current` meaningful; with an empty list the
        // reconcile pass would clear it regardless of the removal rule.
        state.active_mut().expect("active list exists").tracks = vec![track(0), track(1)];
        state.current = Some(0);
        applied(&mut state, MediaEdit::RemovePlaylist { playlist: 1 });
        assert_eq!(state.active, 0);
        assert_eq!(state.current, None);

        // Removing the first list while it is active: active falls to the
        // new first list.
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        state.active = 0;
        state.active_mut().expect("active list exists").tracks = vec![track(0)];
        state.current = Some(0);
        applied(&mut state, MediaEdit::RemovePlaylist { playlist: 0 });
        assert_eq!(state.active, 0);
        assert_eq!(state.playlists[0].name, "second");
        assert_eq!(state.current, None);
    }

    #[test]
    fn apply_remove_playlist_shifts_or_keeps_active_before_and_after() {
        // Removed before the active list: active follows left, current is
        // kept because the active list itself is untouched.
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "third".into(),
            },
        );
        state.active = 1;
        state.active_mut().expect("active list exists").tracks = vec![track(0), track(1)];
        state.current = Some(0);
        applied(&mut state, MediaEdit::RemovePlaylist { playlist: 0 });
        assert_eq!(state.active, 0);
        assert_eq!(state.current, Some(0));

        // Removed after the active list: nothing moves.
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "third".into(),
            },
        );
        state.active = 1;
        state.active_mut().expect("active list exists").tracks = vec![track(0), track(1)];
        state.current = Some(0);
        applied(&mut state, MediaEdit::RemovePlaylist { playlist: 2 });
        assert_eq!(state.active, 1);
        assert_eq!(state.current, Some(0));
    }

    #[test]
    fn apply_set_active_playlist_switches_and_clears_current() {
        let mut state = MediaState::empty();
        applied(
            &mut state,
            MediaEdit::AddPlaylist {
                name: "second".into(),
            },
        );
        state.current = Some(0);
        applied(&mut state, MediaEdit::SetActivePlaylist { playlist: 1 });
        assert_eq!(state.active, 1);
        assert_eq!(state.current, None);
        assert!(
            state
                .apply(MediaEdit::SetActivePlaylist { playlist: 2 })
                .is_err()
        );
    }

    #[test]
    fn reconcile_current_drops_an_index_past_the_end_of_the_active_list() {
        let mut state = state_with_tracks(3);
        state.current = Some(2);
        state.reconcile_current();
        assert_eq!(state.current, Some(2));
        state.playlists[0].tracks.truncate(2);
        state.reconcile_current();
        assert_eq!(state.current, None);
        state.reconcile_current();
        assert_eq!(state.current, None);
    }

    #[test]
    fn track_titles_from_long_file_names_are_cut_on_a_character_boundary() {
        // A CJK file name easily passes 256 bytes while staying a legal
        // Windows file name; the title must still validate.
        let long_cjk = format!("{}.wav", "曲".repeat(100));
        let track = Track::from_path(&PathBuf::from(long_cjk), None);
        assert!(
            track.title.len() <= MAX_TITLE_BYTES,
            "{}",
            track.title.len()
        );
        assert_eq!(track.title.chars().count(), 85);
        let mut state = MediaState::empty();
        state.playlists[0].tracks = vec![track.clone()];
        state.validate().expect("a long file name still validates");

        let exact = format!("{}.wav", "a".repeat(MAX_TITLE_BYTES));
        let track = Track::from_path(&PathBuf::from(exact), None);
        assert_eq!(track.title.len(), MAX_TITLE_BYTES);
        let short = Track::from_path(&PathBuf::from("song.mp3"), None);
        assert_eq!(short.title, "song");
    }

    #[test]
    fn media_state_round_trips_through_json_with_a_snake_case_mode() {
        let mut state = state_with_tracks(2);
        state.mode = PlayMode::SingleLoop;
        state.current = Some(1);
        let json = serde_json::to_string(&state).expect("serialize");
        assert!(json.contains("\"mode\":\"single_loop\""), "{json}");
        let restored: MediaState = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(restored, state);

        state.mode = PlayMode::ListLoop;
        let json = serde_json::to_string(&state).expect("serialize");
        assert!(json.contains("\"mode\":\"list_loop\""), "{json}");
        state.mode = PlayMode::Shuffle;
        let json = serde_json::to_string(&state).expect("serialize");
        assert!(json.contains("\"mode\":\"shuffle\""), "{json}");
    }

    #[test]
    fn json_with_unknown_fields_is_rejected() {
        let json = r#"{
            "playlists": [{"id": 1, "name": "Playlist", "tracks": []}],
            "active": 0,
            "current": null,
            "mode": "sequential",
            "surprise": true
        }"#;
        assert!(serde_json::from_str::<MediaState>(json).is_err());
        let track_json = r#"{
            "path": "C:\\music\\a.mp3",
            "title": "a",
            "duration_secs": 3,
            "extra": 1
        }"#;
        assert!(serde_json::from_str::<Track>(track_json).is_err());
    }

    #[test]
    fn editing_an_inactive_playlist_leaves_active_current_untouched() {
        let mut state = state_with_tracks(3);
        state
            .apply(MediaEdit::AddPlaylist {
                name: "Second".into(),
            })
            .unwrap();
        state
            .apply(MediaEdit::AddTracks {
                playlist: 1,
                tracks: vec![track(10), track(11), track(12)],
                at: Some(0),
            })
            .unwrap();
        state.current = Some(1);

        // Insert before index 1 on the inactive playlist.
        state
            .apply(MediaEdit::AddTracks {
                playlist: 1,
                tracks: vec![track(13)],
                at: Some(0),
            })
            .unwrap();
        assert_eq!(state.active, 0);
        assert_eq!(state.current, Some(1));

        // Remove index 0 and index 1 on the inactive playlist.
        state
            .apply(MediaEdit::RemoveTrack {
                playlist: 1,
                index: 0,
            })
            .unwrap();
        assert_eq!(state.current, Some(1));
        state
            .apply(MediaEdit::RemoveTrack {
                playlist: 1,
                index: 1,
            })
            .unwrap();
        assert_eq!(state.current, Some(1));

        // Move across index 1 on the inactive playlist.
        state
            .apply(MediaEdit::MoveTrack {
                playlist: 1,
                from: 0,
                to: 1,
            })
            .unwrap();
        assert_eq!(state.current, Some(1));

        // Clear the inactive playlist.
        state.apply(MediaEdit::Clear { playlist: 1 }).unwrap();
        assert_eq!(state.current, Some(1));
    }
}
