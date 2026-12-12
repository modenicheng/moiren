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
    /// The console's identity block (cover tile, title, artist): bubbles
    /// the full title and artist when the card cut either line.
    NowPlaying,
    /// The waveform strip: press or drag to seek.
    Seek,
    /// The active playlist chip (opens the playlist menu).
    PlaylistChip,
    /// A row's drag handle: starts the drag-sort gesture.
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
    /// List-window space on no row (the wheel target).
    List,
}

impl MediaControl {
    /// The row this control sits on (handle / row body / remove button),
    /// else `None`.
    pub fn row(&self) -> Option<usize> {
        match self {
            Self::Handle { index } | Self::Row { index } | Self::Remove { index } => Some(*index),
            Self::Prev
            | Self::PlayPause
            | Self::Next
            | Self::Mode
            | Self::NowPlaying
            | Self::Seek
            | Self::PlaylistChip
            | Self::ImportFiles
            | Self::ImportFolder
            | Self::Clear
            | Self::List => None,
        }
    }
}

/// The scroll / drag state the cached layer's paint needs (assembled on
/// every paint, never part of the projection). The hover state is not here:
/// the cache closure cannot reach the shell, so the hot layer paints it.
#[derive(Clone, Copy, Default)]
pub struct MediaPaint {
    /// The unscaled scroll offset (`frame.media_scroll(node)`).
    pub scroll: f32,
    /// The row a drag-sort has picked up, once the gesture is past its
    /// threshold: the cache paints its slot empty and the hot layer's ghost
    /// stands in for it. `None` when no row is dragged.
    pub dragging: Option<usize>,
}
