//! The media playlist card's painter. F2a lands only the pipeline — the
//! paint_node branch, the hit test and the paint-state bundle around this
//! stub. F1 replaces this file with the real transport, list, footer and
//! notice painting; the signature below is the seam it inherits.

use gpui_kit::{App, Hsla};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, MediaLayout, MediaPaint, NodeLayout};

use super::super::Paint;

pub(in crate::ui) fn paint_media(
    _frame: &CanvasFrame,
    _media: &MediaLayout,
    _layout: &NodeLayout,
    _state: MediaPaint<'_>,
    _tint: Hsla,
    _paint: Paint<'_>,
    _cx: &mut App,
) {
}
