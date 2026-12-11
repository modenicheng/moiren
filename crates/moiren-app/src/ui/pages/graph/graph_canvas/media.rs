//! The media playlist card's hit targets and the paint-time state bundle.
//! The geometry lives in [`super::MediaLayout`]; this module names what a
//! hit resolves to and what a paint needs beyond the cached projection.

/// A control inside the media card; the hit test's check order fixes their
/// priority. Card controls all answer before the card body (the application
/// row rule), so a press never grows into a card drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaControl {
    Prev,
    PlayPause,
    Next,
    Mode,
    /// The active playlist chip (opens the playlist menu; the menu itself
    /// is wired by a later task).
    PlaylistChip,
    /// A row's drag handle: drag sorting (the gesture starts with F2b).
    Handle {
        index: usize,
    },
    /// A row's body: selects that track.
    Row {
        index: usize,
    },
    /// A row's trailing remove button.
    Remove {
        index: usize,
    },
    ImportFiles,
    ImportFolder,
    Clear,
    /// List-window space on no row (the wheel target; the drop target for
    /// G2).
    List,
}

impl MediaControl {
    /// The row this control sits on (handle / row body / remove button),
    /// else `None`.
    // F2b's drag-sort gesture resolves the row number from a handle hit;
    // the tests walk it first.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn row(&self) -> Option<usize> {
        match self {
            Self::Handle { index } | Self::Row { index } | Self::Remove { index } => Some(*index),
            Self::Prev
            | Self::PlayPause
            | Self::Next
            | Self::Mode
            | Self::PlaylistChip
            | Self::ImportFiles
            | Self::ImportFolder
            | Self::Clear
            | Self::List => None,
        }
    }
}

/// The scroll / hover / drag state the cached layer's paint needs
/// (assembled on every paint, never part of the cache key). F2a only
/// assembles the bundle at its three call sites; the fields wait for the
/// painting to read them, and until then `deny(unused)` needs the
/// exemption.
#[derive(Clone, Copy, Default)]
#[allow(dead_code)]
pub(in crate::ui) struct MediaPaint<'a> {
    /// The unscaled scroll offset (`frame.media_scroll(node)`).
    pub scroll: f32,
    /// The control of this card under the pointer: from
    /// `shell.graph_view.hovered_media` (kept by
    /// `interactions::background_move`, which notifies on every change).
    /// The cached layer always sees `None` here — its closure cannot reach
    /// the shell; hover visuals are the hot layer's to paint.
    pub hovered: Option<MediaControl>,
    /// The track being drag-sorted (F2b wires it; `None` until then).
    pub dragging: Option<&'a super::super::media_card::Gesture>,
}
