use gpui_kit::{
    App, Bounds, ContentMask, FontWeight, Hsla, PaintQuad, PathBuilder, TransformationMatrix,
    Window, point, px, size,
};
use moiren_core::graph::PortKind;
use moiren_i18n::t;

use crate::ui::pages::graph::graph_canvas::{
    CanvasFrame, CanvasNode, CurveSpec, NodeLayout, TextLayout,
};
use crate::ui::theme;

use super::super::{CardSelection, NodeLive};
use super::chips::paint_binding_chip;
use super::curve_thumb::paint_curve_thumb;
use super::dial::paint_knob;
use super::media::paint_media;
use super::meters::paint_meter_bars;
use super::previews::paint_matrix_preview;
use super::recording::paint_recording_strip;
use super::shared::{Label, Paint, ShapeStyle, paint_canvas_line, paint_label, rounded};
use super::spectrum::paint_spectrum_body;

/// The faulted card's "!" badge in the reserved header slot: a danger-red
/// disc with the dark status ink (WCAG AA on the red; white sinks into it).
/// The rect is camera-projected, so the badge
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
        background: theme::status::DANGER.into(),
        border_widths: 0f32.into(),
        border_color: theme::status::DANGER,
        border_style: gpui_kit::BorderStyle::default(),
    });
    let color = theme::fg::ON_DANGER;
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
    /// A sidechain-kind input paints as the inward triangle (design 27);
    /// every other port keeps the ring. The `SC` and `AUX` marks share the
    /// shape — only the hint text tells them apart.
    sidechain: bool,
    occupied: bool,
    /// The port is the shell's selection: a soft halo sits behind the socket.
    selected: bool,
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
    let (x, y) = port.anchor;
    if port.selected {
        let halo = if port.sidechain {
            diameter * 0.72 + 2. * scale
        } else {
            diameter / 2. + 3. * scale
        };
        rounded(
            frame.window_rect(Bounds {
                origin: point(x - halo, y - halo),
                size: size(halo * 2., halo * 2.),
            }),
            theme::soft(theme::accent::DEFAULT),
            halo,
            window,
        );
    }
    if port.sidechain {
        // The sidechain role reads through shape, never through the main
        // socket's ring (FRONTEND.md): an isosceles triangle pointing into
        // the card. Unwired it wears the ring's faint edge over the window
        // fill; wired it fills solid with the sidechain color, and the
        // hint's `SC · nch` term carries the width.
        let corners = sidechain_corners((x, y), diameter);
        if port.occupied {
            paint_triangle(frame, corners, theme::signal::SIDECHAIN, window);
        } else {
            paint_triangle(frame, corners, theme::fg::MUTED, window);
            paint_triangle(
                frame,
                inset_triangle(corners, theme::card::PORT_OUTLINE),
                theme::surface::CANVAS,
                window,
            );
        }
    } else {
        let radius = diameter / 2.;
        let socket = frame.window_rect(Bounds {
            origin: point(x - radius, y - radius),
            size: size(diameter, diameter),
        });
        window.paint_quad(PaintQuad {
            bounds: socket,
            corner_radii: radius.into(),
            background: theme::surface::CANVAS.into(),
            border_widths: theme::card::PORT_OUTLINE.into(),
            border_color: theme::fg::MUTED,
            border_style: gpui_kit::BorderStyle::default(),
        });
        if port.occupied {
            let pin = (theme::card::PORT_CONTACT * scale).max(1.);
            rounded(
                frame.window_rect(Bounds {
                    origin: point(x - pin / 2., y - pin / 2.),
                    size: size(pin, pin),
                }),
                theme::fg::MUTED,
                pin / 2.,
                window,
            );
        }
    }
    if let Some(hint) = port.hint {
        paint_label(
            frame,
            hint,
            Label {
                text: &port.hint_text,
                family: theme::FONT_MONO,
                color: theme::fg::MUTED,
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

/// The sidechain port triangle's corners — apex, upper base, lower base —
/// centered on the port anchor, so wires and hit-testing keep their point
/// however the triangle is posed. The apex reaches 0.70 diameters into the
/// card and the base sits 0.45 behind it (a [`theme::card::SIDECHAIN_BULK`]
/// bounding box either way); the base's backward offset tucks the wire
/// endpoint under the fill while the tip crosses the card edge.
fn sidechain_corners(anchor: (f32, f32), diameter: f32) -> [(f32, f32); 3] {
    let (x, y) = anchor;
    let half = theme::card::SIDECHAIN_BULK * diameter / 2.;
    [
        (x + 0.70 * diameter, y),
        (x - 0.45 * diameter, y - half),
        (x - 0.45 * diameter, y + half),
    ]
}

/// Erodes a triangle toward its incenter by `inset`: the inradius less the
/// inset scales every corner off the incenter, keeping each edge parallel to
/// the original — how the port outline's stroke becomes the triangle's inner
/// face. At or past the inradius (or at zero) it returns the corners
/// unchanged rather than a degenerate or flipped face.
fn inset_triangle(corners: [(f32, f32); 3], inset: f32) -> [(f32, f32); 3] {
    let [(ax, ay), (bx, by), (cx, cy)] = corners;
    // The sides opposite each corner are the incenter's barycentric
    // weights, and the perimeter the inradius divides (r = area / (p / 2)).
    let ab = dist((ax, ay), (bx, by));
    let bc = dist((bx, by), (cx, cy));
    let ca = dist((cx, cy), (ax, ay));
    let perimeter = ab + bc + ca;
    if perimeter <= 0. {
        return corners;
    }
    let area = ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)).abs() / 2.;
    let r = 2. * area / perimeter;
    if inset <= 0. || r <= 0. || inset >= r {
        return corners;
    }
    let incenter = (
        (bc * ax + ca * bx + ab * cx) / perimeter,
        (bc * ay + ca * by + ab * cy) / perimeter,
    );
    let k = (r - inset) / r;
    [
        (
            incenter.0 + (ax - incenter.0) * k,
            incenter.1 + (ay - incenter.1) * k,
        ),
        (
            incenter.0 + (bx - incenter.0) * k,
            incenter.1 + (by - incenter.1) * k,
        ),
        (
            incenter.0 + (cx - incenter.0) * k,
            incenter.1 + (cy - incenter.1) * k,
        ),
    ]
}

fn dist(from: (f32, f32), to: (f32, f32)) -> f32 {
    ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt()
}

/// One filled triangle in window space. The corners are canvas-space
/// points — the camera already put the anchor and the zoom into them — so
/// `window_rect` only shifts them by the canvas origin on the way into a
/// closed fill path.
fn paint_triangle(frame: &CanvasFrame, corners: [(f32, f32); 3], color: Hsla, window: &mut Window) {
    let at = |corner: (f32, f32)| {
        frame
            .window_rect(Bounds {
                origin: point(corner.0, corner.1),
                size: size(0., 0.),
            })
            .origin
    };
    let mut fill = PathBuilder::fill();
    fill.move_to(at(corners[0]));
    fill.line_to(at(corners[1]));
    fill.line_to(at(corners[2]));
    if let Ok(path) = fill.build() {
        window.paint_path(path, color);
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
    selection: CardSelection,
    live: NodeLive<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let selected = selection.selected;
    let selected_port = selection.port;
    let Paint { shapes, window } = paint;
    let tint = node.tint();
    let card = frame.window_rect(layout.card);
    let radius = theme::card::RADIUS * layout.scale;
    let (outline, outline_width) = if node.faulted {
        (theme::status::DANGER, theme::card::OUTLINE_W)
    } else if node.preparing {
        (theme::state::PENDING, theme::card::OUTLINE_REST_W)
    } else if selected {
        (theme::border::FOCUS, theme::card::OUTLINE_W)
    } else {
        (theme::border::GRIP, theme::card::OUTLINE_REST_W)
    };
    rounded(card, theme::surface::RAISED, radius, window);
    if node.faulted {
        rounded(card, theme::status::DANGER_WASH, radius, window);
    }
    window.with_content_mask(Some(ContentMask { bounds: card }), |window| {
        let header = frame.window_rect(layout.header);
        window.with_content_mask(Some(ContentMask { bounds: header }), |window| {
            rounded(card, theme::node::header_tint(tint), radius, window);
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
                color: theme::fg::PRIMARY,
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
            theme::fg::MUTED,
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
                if layout.output_fader {
                    let readout = &knob_layout.value;
                    let bounds = frame.window_rect(readout.bounds);
                    let scale = shapes.text_scale(frame.camera.zoom);
                    let color = theme::fg::SECONDARY;
                    let line = shapes.fitted(
                        window,
                        &frame.fader_text(node, knob),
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
            paint_curve_thumb(frame, bounds, spec, tint, layout.scale, window);
            // The second rail's right half has no output socket. Keep a
            // selected audition or bypass visible even with the inspector
            // shut (design 27 §3.1).
            if let Some((text, color)) = rail_status(node.audition_sidechain, &node.detail, spec)
                && let (Some(input), Some(output)) =
                    (layout.input_hints.get(1), layout.output_hints.first())
            {
                let mut hint = input.clone();
                let right = output.bounds.origin.x + output.bounds.size.width;
                hint.bounds.origin.x += hint.bounds.size.width + theme::SPACE_1 * layout.scale;
                hint.bounds.size.width = (right - hint.bounds.origin.x).max(0.);
                paint_label(
                    frame,
                    &hint,
                    Label {
                        text: &text,
                        family: theme::FONT_UI,
                        color,
                        right_aligned: true,
                        weight: FontWeight::NORMAL,
                    },
                    Paint {
                        shapes: &mut *shapes,
                        window: &mut *window,
                    },
                    cx,
                );
            }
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
        } else if let (Some(media), Some(media_layout)) = (&node.media, &layout.media) {
            paint_media(
                frame,
                media,
                media_layout,
                live.media,
                tint,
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
                    color: theme::fg::SECONDARY,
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
        }
        if layout.output_fader {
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
        background: theme::surface::TRANSPARENT.into(),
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
                hint_text: port.hint_text(),
                hint_right: false,
                sidechain: port.kind == PortKind::Sidechain,
                occupied: frame
                    .world
                    .wires
                    .iter()
                    .any(|wire| wire.dst_port == port.id),
                selected: selected_port == Some(port.id),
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
                sidechain: false,
                occupied: port.is_some_and(|port| {
                    frame
                        .world
                        .wires
                        .iter()
                        .any(|wire| wire.src_port == port.id)
                }),
                selected: port.is_some_and(|port| selected_port == Some(port.id)),
            },
            Paint {
                shapes: &mut *shapes,
                window: &mut *window,
            },
            cx,
        );
    }
}

/// What the second rail's right half of a curve card says (design 27 §3.1):
/// the sidechain audition badge, in the sidechain color, that every dynamics
/// card wears while its `audition` request is on — so a listener who hears
/// the detector feed knows why the output sounds thin. A Ducker names its
/// bypass first, then the audition, then its plain channel detail; the
/// transfer-curve kinds (Compressor, Gate, Expander, Limiter) say only the
/// audition and otherwise leave the half empty, as before. The request is
/// the card's projected flag, not an observation: audition routes the
/// detector to the output and nothing reports that back.
fn rail_status<'a>(
    audition: bool,
    detail: &'a str,
    spec: &CurveSpec,
) -> Option<(std::borrow::Cow<'a, str>, Hsla)> {
    match spec {
        CurveSpec::Ducker(settings) if settings.bypass => {
            Some((t!("Bypass"), theme::state::PENDING))
        }
        CurveSpec::Ducker(_) if audition => {
            Some((t!("Audition sidechain"), theme::signal::SIDECHAIN))
        }
        CurveSpec::Ducker(_) => Some((std::borrow::Cow::Borrowed(detail), theme::fg::SECONDARY)),
        CurveSpec::Dynamics(_) if audition => {
            Some((t!("Audition sidechain"), theme::signal::SIDECHAIN))
        }
        CurveSpec::Dynamics(_) | CurveSpec::Eq { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{inset_triangle, sidechain_corners};
    use crate::ui::theme::card::{PORT_OUTLINE, PORT_SOCKET, SIDECHAIN_BULK};

    fn dist(from: (f32, f32), to: (f32, f32)) -> f32 {
        ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt()
    }

    /// The inradius by the same formula the drawing code derives it from.
    fn inradius(corners: [(f32, f32); 3]) -> f32 {
        let [(ax, ay), (bx, by), (cx, cy)] = corners;
        let perimeter =
            dist((ax, ay), (bx, by)) + dist((bx, by), (cx, cy)) + dist((cx, cy), (ax, ay));
        let area = ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)).abs() / 2.;
        2. * area / perimeter
    }

    #[test]
    fn sidechain_triangle_points_into_the_card() {
        let anchor = (120., 300.);
        let [(tip_x, tip_y), (top_x, top_y), (bottom_x, bottom_y)] =
            sidechain_corners(anchor, PORT_SOCKET);
        assert!(
            tip_x > top_x && tip_x > bottom_x,
            "the apex crosses the card edge"
        );
        assert_eq!(top_x, bottom_x, "the base stands vertical");
        assert!(
            ((top_y + bottom_y) / 2. - anchor.1).abs() < 1e-4,
            "the base centers on the anchor"
        );
        assert_eq!(tip_y, anchor.1, "the apex rides the anchor");
    }

    #[test]
    fn sidechain_triangle_matches_the_socket_bulk() {
        let diameter = PORT_SOCKET;
        let corners = sidechain_corners((0., 0.), diameter);
        let xs = corners.map(|(x, _)| x);
        let ys = corners.map(|(_, y)| y);
        let width = xs.iter().cloned().fold(f32::MIN, f32::max)
            - xs.iter().cloned().fold(f32::MAX, f32::min);
        let height = ys.iter().cloned().fold(f32::MIN, f32::max)
            - ys.iter().cloned().fold(f32::MAX, f32::min);
        assert!((width - SIDECHAIN_BULK * diameter).abs() < 1e-4);
        assert!((height - SIDECHAIN_BULK * diameter).abs() < 1e-4);
    }

    #[test]
    fn sidechain_triangle_scales_with_the_socket() {
        let anchor = (40., -80.);
        let base = sidechain_corners(anchor, PORT_SOCKET);
        let scaled = sidechain_corners(anchor, 2. * PORT_SOCKET);
        for index in 0..3 {
            let (fx, fy) = base[index];
            let (tx, ty) = scaled[index];
            assert!((tx - anchor.0 - 2. * (fx - anchor.0)).abs() < 1e-4);
            assert!((ty - anchor.1 - 2. * (fy - anchor.1)).abs() < 1e-4);
        }
    }

    #[test]
    fn inset_triangle_shrinks_toward_the_incenter() {
        let corners = sidechain_corners((0., 0.), PORT_SOCKET);
        assert_eq!(inset_triangle(corners, 0.), corners);

        let inset = PORT_OUTLINE;
        let inner = inset_triangle(corners, inset);
        let [(ax, ay), (bx, by), (cx, cy)] = corners;
        let ab = dist((ax, ay), (bx, by));
        let bc = dist((bx, by), (cx, cy));
        let ca = dist((cx, cy), (ax, ay));
        let perimeter = ab + bc + ca;
        let r = inradius(corners);
        let center = (
            (bc * ax + ca * bx + ab * cx) / perimeter,
            (bc * ay + ca * by + ab * cy) / perimeter,
        );
        // Every inner corner rides its incenter→outer-corner ray at the
        // same share of the radius.
        let ratio = (r - inset) / r;
        for index in 0..3 {
            let (ox, oy) = corners[index];
            let (ix, iy) = inner[index];
            assert!((center.0 + ratio * (ox - center.0) - ix).abs() < 1e-4);
            assert!((center.1 + ratio * (oy - center.1) - iy).abs() < 1e-4);
        }
        // The face gives up exactly the stroke's width: the incenter stands
        // `r - inset` from the inner base edge.
        let to_edge = |point: (f32, f32), a: (f32, f32), b: (f32, f32)| {
            ((b.0 - a.0) * (a.1 - point.1) - (a.0 - point.0) * (b.1 - a.1)).abs() / dist(a, b)
        };
        let to_base = to_edge(center, inner[1], inner[2]);
        assert!((to_base - (r - inset)).abs() < 1e-4);
    }

    #[test]
    fn inset_triangle_refuses_impossible_insets() {
        let corners = sidechain_corners((0., 0.), PORT_SOCKET);
        let r = inradius(corners);
        assert_eq!(
            inset_triangle(corners, -0.5),
            corners,
            "a negative inset is no inset"
        );
        assert_eq!(
            inset_triangle(corners, r),
            corners,
            "a full-radius inset erases the face"
        );
        assert_eq!(
            inset_triangle(corners, r + 1.),
            corners,
            "an oversized inset never flips"
        );
        // A collapsed triangle has no inradius: the guard keeps it NaN-free.
        let collapsed = [(1., 1.); 3];
        assert_eq!(inset_triangle(collapsed, 0.5), collapsed);
    }

    /// The second rail's badge (design 27 §3.1): every dynamics card wears
    /// the audition in the sidechain color while the request is on, the
    /// transfer-curve kinds say nothing otherwise, and the Ducker alone
    /// names its bypass — outranking the audition — or its channel detail.
    #[test]
    fn every_dynamics_card_wears_the_audition_badge_and_only_the_ducker_names_bypass() {
        use super::rail_status;
        use crate::ui::pages::graph::graph_canvas::{CurveSpec, curves::DynamicsCurve};
        use crate::ui::theme;
        use moiren_engine::processor::{DuckerSettings, EqSettings, GateSettings, LimiterSettings};
        use moiren_i18n::t;

        let ducker = CurveSpec::Ducker(DuckerSettings::default());
        let gate = CurveSpec::Dynamics(DynamicsCurve::gate(&GateSettings::default()));
        let limiter = CurveSpec::Dynamics(DynamicsCurve::limiter(&LimiterSettings::default()));
        let eq = CurveSpec::Eq {
            settings: EqSettings::default(),
            sample_rate: 48_000.,
        };
        let (badge, color) = (t!("Audition sidechain"), theme::signal::SIDECHAIN);

        // Audition off: a transfer-curve kind leaves the half empty, the EQ
        // never wears one, and the Ducker keeps its channel detail.
        assert_eq!(rail_status(false, "L/R", &gate), None);
        assert_eq!(rail_status(false, "L/R", &limiter), None);
        assert_eq!(rail_status(true, "L/R", &eq), None);
        assert_eq!(
            rail_status(false, "L/R", &ducker),
            Some((std::borrow::Cow::Borrowed("L/R"), theme::fg::SECONDARY))
        );
        // Audition on: the badge in the sidechain color on every dynamics card.
        for spec in [&gate, &limiter, &ducker] {
            assert_eq!(
                rail_status(true, "L/R", spec),
                Some((badge.clone(), color)),
                "{spec:?}"
            );
        }
        // The Ducker's bypass outranks the audition.
        let bypassed = CurveSpec::Ducker(DuckerSettings {
            bypass: true,
            ..DuckerSettings::default()
        });
        assert_eq!(
            rail_status(true, "L/R", &bypassed),
            Some((t!("Bypass"), theme::state::PENDING))
        );
    }
}
