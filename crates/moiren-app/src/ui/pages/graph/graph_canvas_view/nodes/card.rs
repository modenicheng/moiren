use gpui_kit::{
    App, Bounds, ContentMask, FontWeight, Hsla, PaintQuad, TransformationMatrix, point, px, size,
};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasNode, NodeLayout, TextLayout};
use crate::ui::theme;

use super::super::NodeLive;
use super::chips::paint_binding_chip;
use super::curve_thumb::paint_curve_thumb;
use super::dial::paint_knob;
use super::meters::paint_meter_bars;
use super::previews::{paint_matrix_preview, paint_rack_chain};
use super::recording::paint_recording_strip;
use super::shared::{Label, Paint, ShapeStyle, paint_label, rounded};
use super::spectrum::paint_spectrum_body;

/// The faulted card's "!" badge in the reserved header slot: a danger-red
/// disc with a white glyph. The rect is camera-projected, so the badge
/// reads at every zoom like the outline does. Hit-tested as
/// `HitTarget::Badge`; clicking opens the fault detail popover.
fn paint_fault_badge(frame: &CanvasFrame, badge: &Bounds<f32>, paint: Paint<'_>, cx: &mut App) {
    let Paint { shapes, window } = paint;
    let bounds = frame.window_rect(*badge);
    let glyph_size = f32::from(bounds.size.width) * 0.72;
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: (f32::from(bounds.size.width) / 2.).into(),
        background: theme::DANGER.into(),
        border_widths: 0f32.into(),
        border_color: theme::DANGER,
        border_style: gpui_kit::BorderStyle::default(),
    });
    let glyph = shapes.fitted(
        window,
        "!",
        ShapeStyle::new(
            glyph_size,
            theme::FONT_UI,
            FontWeight::SEMIBOLD,
            theme::controls::ON_ACCENT,
        ),
        f32::from(bounds.size.width),
    );
    let left =
        f32::from(bounds.origin.x) + (f32::from(bounds.size.width) - f32::from(glyph.width())) / 2.;
    let top = f32::from(bounds.origin.y) + (f32::from(bounds.size.height) - glyph_size) / 2.;
    let _ = glyph.paint(
        point(px(left), px(top)),
        px(glyph_size),
        gpui_kit::TextAlign::Left,
        None,
        window,
        cx,
    );
}

/// A socket straddles the edge with a stem into the card and a channel count.
struct PortPaint<'a> {
    anchor: (f32, f32),
    output: bool,
    hint: Option<&'a TextLayout>,
    hint_text: String,
    hint_right: bool,
    occupied: bool,
}

fn paint_port(
    frame: &CanvasFrame,
    tint: Hsla,
    scale: f32,
    port: PortPaint<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let diameter = (theme::card::PORT_SOCKET * scale).max(4.);
    let radius = diameter / 2.;
    let corner = if port.output { radius } else { 2.2 * scale };
    let (x, y) = port.anchor;
    let stem = (theme::card::PORT_STEM * scale).max(radius);
    let stem_height = (4. * scale).max(1.);
    let mark = if port.occupied {
        tint
    } else {
        tint.opacity(0.82)
    };
    rounded(
        frame.window_rect(Bounds {
            origin: point(if port.output { x - stem } else { x }, y - stem_height / 2.),
            size: size(stem, stem_height),
        }),
        mark,
        stem_height / 2.,
        window,
    );
    let socket = frame.window_rect(Bounds {
        origin: point(x - radius, y - radius),
        size: size(diameter, diameter),
    });
    rounded(socket, mark, corner, window);
    let inset = (1.5 * scale).clamp(0.8, radius * 0.5);
    let hole = diameter - inset * 2.;
    rounded(
        frame.window_rect(Bounds {
            origin: point(x - hole / 2., y - hole / 2.),
            size: size(hole, hole),
        }),
        if port.occupied {
            tint
        } else {
            theme::WINDOW_BG
        },
        (corner - inset).max(0.),
        window,
    );
    if port.occupied {
        let pin = (2.8 * scale).max(1.);
        rounded(
            frame.window_rect(Bounds {
                origin: point(x - pin / 2., y - pin / 2.),
                size: size(pin, pin),
            }),
            theme::WINDOW_BG,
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
        } else if let (Some(bounds), false) = (layout.rack, node.rack_stages.is_empty()) {
            paint_rack_chain(
                frame,
                bounds,
                &node.rack_stages,
                tint,
                layout.scale,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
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
                &node.detail,
                strip,
                layout.scale,
                Paint {
                    shapes: &mut *shapes,
                    window: &mut *window,
                },
                cx,
            );
        } else if node.knobs.is_empty() && node.binding.is_none() {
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
        paint_meter_bars(frame, layout, live.meters, window);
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
            tint,
            scale,
            PortPaint {
                anchor,
                output: false,
                hint: Some(hint),
                hint_text: format!("{}ch", port.channels),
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
            tint,
            scale,
            PortPaint {
                anchor,
                output: true,
                hint_right: true,
                hint: Some(hint),
                hint_text: format!("{}ch", port.map_or(node.channels, |port| port.channels)),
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
