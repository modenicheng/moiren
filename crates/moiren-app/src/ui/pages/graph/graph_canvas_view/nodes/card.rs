use gpui_kit::{
    App, Bounds, ContentMask, FontWeight, PaintQuad, TransformationMatrix, point, px, size,
};
use rust_i18n::t;

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasNode, NodeLayout, TextLayout};
use crate::ui::theme;

use super::super::NodeLive;
use super::chips::paint_binding_chip;
use super::curve_thumb::paint_curve_thumb;
use super::dial::paint_knob;
use super::meters::paint_meter_bars;
use super::previews::paint_matrix_preview;
use super::recording::paint_recording_strip;
use super::shared::{Label, Paint, ShapeStyle, paint_canvas_line, paint_label, rounded};
use super::spectrum::paint_spectrum_body;

/// The faulted card's "!" badge in the reserved header slot: a danger-red
/// disc with a white glyph. The rect is camera-projected, so the badge
/// reads at every zoom like the outline does. Hit-tested as
/// `HitTarget::Badge`; clicking opens the fault detail popover.
fn paint_fault_badge(frame: &CanvasFrame, badge: &Bounds<f32>, paint: Paint<'_>, _cx: &mut App) {
    let Paint { shapes, window } = paint;
    let bounds = frame.window_rect(*badge);
    let glyph_size = f32::from(bounds.size.width) * 0.72;
    let glyph_scale = shapes.text_scale(frame.camera.zoom);
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: (f32::from(bounds.size.width) / 2.).into(),
        background: theme::DANGER.into(),
        border_widths: 0f32.into(),
        border_color: theme::DANGER,
        border_style: gpui_kit::BorderStyle::default(),
    });
    let color = theme::controls::ON_ACCENT;
    let glyph = shapes.fitted(
        window,
        "!",
        ShapeStyle::new(
            glyph_size / glyph_scale,
            theme::FONT_UI,
            FontWeight::SEMIBOLD,
            color,
        ),
        f32::from(bounds.size.width) / glyph_scale,
    );
    let left = bounds.center().x - glyph.width() * (glyph_scale / 2.);
    let top = bounds.center().y - px(glyph_size / 2.);
    paint_canvas_line(
        glyph,
        point(left, top),
        px(glyph_size),
        glyph_scale,
        color,
        window,
    );
}

/// A socket straddles the card edge, with the channel count on the inside.
struct PortPaint<'a> {
    anchor: (f32, f32),
    hint: Option<&'a TextLayout>,
    hint_text: String,
    hint_right: bool,
    occupied: bool,
}

fn paint_port(
    frame: &CanvasFrame,
    scale: f32,
    port: PortPaint<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let diameter = (theme::card::PORT_SOCKET * scale).max(4.);
    let radius = diameter / 2.;
    let (x, y) = port.anchor;
    let socket = frame.window_rect(Bounds {
        origin: point(x - radius, y - radius),
        size: size(diameter, diameter),
    });
    window.paint_quad(PaintQuad {
        bounds: socket,
        corner_radii: radius.into(),
        background: theme::WINDOW_BG.into(),
        border_widths: theme::card::PORT_OUTLINE.into(),
        border_color: theme::TEXT_FAINT,
        border_style: gpui_kit::BorderStyle::default(),
    });
    if port.occupied {
        let pin = (theme::card::PORT_CONTACT * scale).max(1.);
        rounded(
            frame.window_rect(Bounds {
                origin: point(x - pin / 2., y - pin / 2.),
                size: size(pin, pin),
            }),
            theme::TEXT_FAINT,
            pin / 2.,
            window,
        );
    }
    if let Some(hint) = port.hint {
        paint_label(
            frame,
            hint,
            Label {
                text: &port.hint_text,
                family: theme::FONT_MONO,
                color: theme::TEXT_FAINT,
                right_aligned: port.hint_right,
                weight: FontWeight::NORMAL,
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
}

/// The node card's category header, task-specific body and right-hand meters.
/// Every card wears a gray outline so stacked cards keep
/// their edges, and the outline carries state — danger while a fault names
/// the node, warning while the engine re-prepares it, the primary highlight
/// while selected — so a card's body never changes with its state except
/// for a fault, which additionally tints the surface with the faint danger
/// wash and pins the "!" badge. Fault details surface in
/// [`paint_fault_tooltip`] on hover and in the fault popover via the badge.
pub(in crate::ui) fn paint_node(
    frame: &CanvasFrame,
    node: &CanvasNode,
    layout: &NodeLayout,
    selected: bool,
    live: NodeLive<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let tint = node.tint();
    let card = frame.window_rect(layout.card);
    let radius = theme::card::RADIUS * layout.scale;
    let (outline, outline_width) = if node.faulted {
        (theme::DANGER, theme::card::OUTLINE_W)
    } else if node.preparing {
        (theme::WARNING, theme::card::OUTLINE_REST_W)
    } else if selected {
        (theme::controls::FOCUS, theme::card::OUTLINE_W)
    } else {
        (theme::GRIP, theme::card::OUTLINE_REST_W)
    };
    rounded(card, theme::controls::RAISED, radius, window);
    if node.faulted {
        rounded(card, theme::DANGER_WASH, radius, window);
    }
    window.with_content_mask(Some(ContentMask { bounds: card }), |window| {
        let header = frame.window_rect(layout.header);
        window.with_content_mask(Some(ContentMask { bounds: header }), |window| {
            rounded(card, tint.opacity(0.25), radius, window);
        });
        // Header.
        // Every kind icon is a Tabler glyph (24-unit box, 2-unit padding,
        // stroke 2), so all cards read at the same visual size.
        if let Some(name) = node.icon {
            let _ = window.paint_svg(
                frame.window_rect(layout.icon),
                format!("icons/{name}.svg").into(),
                None,
                TransformationMatrix::unit(),
                tint,
                cx,
            );
        }
        paint_label(
            frame,
            &layout.title,
            Label {
                text: &node.name,
                family: theme::FONT_UI,
                color: theme::TEXT,
                right_aligned: false,
                weight: FontWeight::SEMIBOLD,
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
        let _ = window.paint_svg(
            frame.window_rect(layout.expand),
            "figma-nodes/more.svg".into(),
            None,
            TransformationMatrix::unit(),
            theme::TEXT_FAINT,
            cx,
        );
        if node.faulted {
            paint_fault_badge(
                frame,
                &layout.badge,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        }
        // Body: knobs where the kind exposes its main control, else the
        // detail line. States never touch the body — a faulted or
        // preparing card keeps every control usable under its outline.
        if !node.knobs.is_empty() {
            for (knob, knob_layout) in node.knobs.iter().zip(&layout.knobs) {
                if layout.virtual_fader {
                    let readout = &knob_layout.value;
                    let bounds = frame.window_rect(readout.bounds);
                    let scale = shapes.text_scale(frame.camera.zoom);
                    let color = theme::TEXT_MUTED;
                    let line = shapes.fitted(
                        window,
                        &knob.value_text,
                        ShapeStyle::new(
                            readout.font_size / scale,
                            theme::FONT_MONO,
                            FontWeight::NORMAL,
                            color,
                        ),
                        readout.bounds.size.width / scale,
                    );
                    paint_canvas_line(
                        line,
                        point(bounds.center().x - line.width() * scale / 2., bounds.top()),
                        px(readout.line_height),
                        scale,
                        color,
                        window,
                    );
                    break;
                }
                paint_knob(
                    frame,
                    knob_layout,
                    knob,
                    layout.scale,
                    live.meters.and_then(|meter| meter.levels.as_ref()),
                    Paint {
                        shapes: &mut *shapes,
                        window: &mut *window,
                    },
                    cx,
                );
            }
        }
        if let Some(chip) = node.binding.as_ref().zip(layout.chip.as_ref()) {
            let (chip, chip_layout) = chip;
            paint_binding_chip(
                frame,
                chip_layout,
                chip,
                tint,
                layout,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        }
        if let (Some(matrix), Some(bounds)) = (&node.matrix, layout.matrix) {
            paint_matrix_preview(
                frame,
                bounds,
                matrix,
                tint,
                layout.scale,
                Paint { shapes, window },
                cx,
            );
        } else if layout.spectrum.is_some() {
            paint_spectrum_body(
                frame,
                layout,
                &node.detail,
                tint,
                live.spectrum,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        } else if let (Some(spec), Some(bounds)) = (&node.curve, layout.curve) {
            paint_curve_thumb(frame, bounds, spec, layout.scale, window);
        } else if let (Some(recording), Some(strip)) = (&node.recording, layout.recording.as_ref())
        {
            paint_recording_strip(
                frame,
                recording,
                strip,
                layout.scale,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        } else if node.is_bus && node.input_count == 0 {
            paint_label(
                frame,
                &layout.detail,
                Label {
                    text: &t!("Drop a cable here to add an input"),
                    family: theme::FONT_UI,
                    color: theme::TEXT_MUTED,
                    right_aligned: false,
                    weight: FontWeight::NORMAL,
                },
                Paint { shapes, window },
                cx,
            );
        } else if !node.is_bus && node.knobs.is_empty() && node.binding.is_none() {
            paint_label(
                frame,
                &layout.detail,
                Label {
                    text: &node.detail,
                    family: theme::FONT_UI,
                    color: theme::TEXT_MUTED,
                    right_aligned: false,
                    weight: FontWeight::NORMAL,
                },
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        }
        if layout.virtual_fader {
            super::paint_virtual_fader(frame, node, layout, live.meters, window);
        } else {
            paint_meter_bars(frame, layout, live.meters, window);
        }
    });
    // The outline last, above the rail and the body, so the ring stays
    // whole on every side whatever the state paints underneath.
    window.paint_quad(PaintQuad {
        bounds: card,
        corner_radii: radius.into(),
        background: theme::controls::TRANSPARENT.into(),
        border_widths: outline_width.into(),
        border_color: outline,
        border_style: gpui_kit::BorderStyle::default(),
    });
    // Draw the sockets after the outline, outside the card content mask.
    let scale = layout.scale;
    for ((anchor, port), hint) in layout
        .inputs
        .iter()
        .copied()
        .zip(&node.input_ports)
        .zip(&layout.input_hints)
    {
        paint_port(
            frame,
            scale,
            PortPaint {
                anchor,
                hint: Some(hint),
                // A sidechain's declared width is only a nominal (design 27):
                // the term alone until a wire lands, then the width actually
                // plugged in. `SC` stays English on purpose.
                hint_text: match port.kind {
                    moiren_core::graph::PortKind::Main => format!("{}ch", port.channels),
                    moiren_core::graph::PortKind::Sidechain => match port.connected_channels {
                        Some(channels) => format!("SC · {channels}ch"),
                        None => "SC".into(),
                    },
                },
                hint_right: false,
                occupied: frame
                    .world
                    .wires
                    .iter()
                    .any(|wire| wire.dst_port == port.id),
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
    for (index, (&anchor, hint)) in layout.outputs.iter().zip(&layout.output_hints).enumerate() {
        let port = node.output_ports.get(index);
        paint_port(
            frame,
            scale,
            PortPaint {
                anchor,
                hint_right: true,
                hint: Some(hint),
                hint_text: if node.channel_splitter {
                    t!("CH %{n}", n = index + 1).into_owned()
                } else {
                    format!("{}ch", port.map_or(node.channels, |port| port.channels))
                },
                occupied: port.is_some_and(|port| {
                    frame
                        .world
                        .wires
                        .iter()
                        .any(|wire| wire.src_port == port.id)
                }),
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
}
