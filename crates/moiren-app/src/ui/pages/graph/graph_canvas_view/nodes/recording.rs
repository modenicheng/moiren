use gpui_kit::{
    App, BorderStyle, Bounds, FontWeight, Hsla, PaintQuad, TransformationMatrix, point, px, size,
};

use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, CardRecording, RecordAction, RecordingLayout,
};
use crate::ui::theme;
use moiren_i18n::t;

use super::shared::{Label, Paint, paint_label, rounded};

pub(super) fn paint_recording_strip(
    frame: &CanvasFrame,
    recording: &CardRecording,
    layout: &RecordingLayout,
    scale: f32,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let (dot_color, word_color) = crate::ui::presentation::recording_phase_colors(recording.phase);
    let dot = frame.window_rect(layout.dot);
    window.paint_quad(PaintQuad {
        bounds: dot,
        corner_radii: (f32::from(dot.size.width) / 2.).into(),
        background: dot_color.into(),
        border_widths: 0f32.into(),
        border_color: theme::surface::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
    paint_label(
        frame,
        &layout.status,
        Label {
            text: &crate::ui::presentation::recording_phase_text(recording.phase),
            family: theme::FONT_UI,
            color: word_color,
            right_aligned: false,
            weight: FontWeight::SEMIBOLD,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    paint_label(
        frame,
        &layout.remaining_label,
        Label {
            text: &t!("Est. left"),
            family: theme::FONT_UI,
            color: theme::fg::SECONDARY,
            right_aligned: false,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: &mut *shapes,
            window: &mut *window,
        },
        cx,
    );
    // Transport bar: one rounded container under the session rows, its three
    // slots inset by a hairline so the row reads as a single control. The
    // container and the slots each project exactly one rect from the shared
    // layout — face, stroke, and glyphs all hang off those rects, so no
    // layer re-derives an offset and every layer scales with the camera.
    // Every slot is a real button in every phase (see [`transport_look`]);
    // which of them answer a press follows the same availability the hit
    // test consults, so paint and pointer never drift.
    let bar = frame.window_rect(layout.bar);
    let radius = theme::RADIUS_SM * scale;
    window.paint_quad(PaintQuad {
        bounds: bar,
        corner_radii: radius.into(),
        background: theme::surface::INTERACTIVE.into(),
        border_widths: theme::HAIRLINE_W.into(),
        border_color: theme::border::GRIP,
        border_style: BorderStyle::default(),
    });
    let slots = [
        (&layout.record, RecordAction::Record),
        (&layout.pause, RecordAction::Pause),
        (&layout.stop, RecordAction::Stop),
    ];
    for (bounds, action) in slots {
        let bounds = frame.window_rect(*bounds);
        let look = transport_look(action, recording.phase);
        rounded(bounds, look.background, radius, window);
        let glyph_px = px(10. * scale);
        let inset = (bounds.size.width - glyph_px) / 2.;
        let _ = window.paint_svg(
            Bounds {
                origin: bounds.origin + point(inset, inset),
                size: size(glyph_px, glyph_px),
            },
            format!("icons/{}.svg", look.glyph).into(),
            None,
            TransformationMatrix::unit(),
            look.glyph_color,
            cx,
        );
    }
}

/// One transport slot's resting look: the face it fills and the glyph it
/// wears. The single decision behind the strip's paint, so the layout tests
/// can pin the phase semantics without a window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::ui) struct TransportLook {
    pub(in crate::ui) background: Hsla,
    pub(in crate::ui) glyph: &'static str,
    pub(in crate::ui) glyph_color: Hsla,
}

/// Enabled record uses the danger wash; inactive slots use muted glyphs.
pub(in crate::ui) fn transport_look(
    action: RecordAction,
    phase: Option<crate::service::RecordingPhase>,
) -> TransportLook {
    let affordance = action.available(phase);
    // A disabled slot keeps its own glyph: the pause slot rests as ⏸, and
    // only a paused session flips it to the ▶ resume.
    let glyph = match affordance.unwrap_or(action) {
        RecordAction::Record => "player-record",
        RecordAction::Pause => "player-pause",
        RecordAction::Resume => "player-play",
        RecordAction::Stop => "player-stop",
    };
    let record = affordance == Some(RecordAction::Record);
    TransportLook {
        // The record affordance is the one loud element on the strip: a red
        // wash under the red glyph marks the card's armed state. The other
        // slots sit a step raised, at full strength while enabled and
        // muted once the phase takes them away.
        background: if record {
            theme::status::DANGER_WASH
        } else {
            theme::surface::RAISED
        },
        glyph,
        glyph_color: if record {
            theme::status::DANGER
        } else if affordance.is_some() {
            theme::fg::PRIMARY
        } else {
            theme::fg::SECONDARY
        },
    }
}

/// Paint the snapshot clocks without invalidating the cached strip.
pub(in crate::ui) fn paint_recording_clocks(
    frame: &CanvasFrame,
    layout: &RecordingLayout,
    elapsed: Option<u64>,
    remaining: Option<u64>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    for (slot, secs, color) in [
        (&layout.duration, elapsed, theme::fg::PRIMARY),
        (&layout.remaining, remaining, theme::fg::SECONDARY),
    ] {
        paint_label(
            frame,
            slot,
            Label {
                text: &crate::ui::presentation::recording_clock_text(secs),
                family: theme::FONT_MONO,
                color: if secs.is_some() {
                    color
                } else {
                    theme::fg::MUTED
                },
                right_aligned: true,
                weight: FontWeight::SEMIBOLD,
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
}
