mod applications;
mod card;
mod chips;
mod curve_thumb;
mod dial;
mod faults;
mod media;
mod meters;
mod previews;
mod recording;
mod shared;
mod spectrum;

pub(in crate::ui) use applications::paint_virtual_fader;
pub(in crate::ui::pages::graph) use applications::{
    ApplicationsPaint, paint_app_drag, paint_application_status, paint_applications,
};
pub(in crate::ui) use card::paint_node;
pub(in crate::ui) use curve_thumb::{dynamics_attenuation, paint_dynamics_attenuation};
pub(in crate::ui) use dial::paint_fader_track;
pub(in crate::ui) use faults::{paint_fault_banner, paint_fault_tooltip};
// The row content painter is shared with the hot layer's hover dress, so
// the dress's re-drawn row never drifts from the cached one.
pub(in crate::ui::pages::graph) use media::{
    MediaRowContext, paint_media_row_content, warning_lead,
};
pub(in crate::ui) use meters::paint_meter_bars;
pub(in crate::ui) use meters::{card_clip_hit, fader_clip_bounds};
pub(in crate::ui) use recording::paint_recording_clocks;
pub(in crate::ui) use shared::{CanvasShapesHandle, Paint};
pub(in crate::ui) use spectrum::paint_spectrum_body;
// The transport-look decision, re-exported for the canvas
// layout tests (see the parent module's cfg(test) re-export).
#[cfg(test)]
pub(in crate::ui) use recording::transport_look;
// The media card's glyph decisions, re-exported for its paint tests the
// same way; ungated once a hot-layer painter consumes them.
#[cfg(test)]
pub(in crate::ui) use media::{media_mode_glyph, media_play_glyph};
// The play mode's icon leads the inspector's play-mode options as well.
pub(in crate::ui) use media::media_mode_icon;
