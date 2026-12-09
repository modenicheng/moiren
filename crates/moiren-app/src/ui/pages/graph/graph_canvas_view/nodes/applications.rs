use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, FontWeight, PaintQuad, Pixels, Point,
    TransformationMatrix, Window, point, px, size,
};
use rust_i18n::t;

use crate::service::{AppSnapshot, VadApplicationMoveFailure, VadApplicationMoveStatus};
use crate::ui::monitoring::DisplayLevel;
use crate::ui::pages::graph::{
    graph_canvas::{CanvasFrame, CanvasNode, NodeLayout, TextLayout},
    vad_sessions, virtual_apps,
};
use crate::ui::theme;

use super::super::NodeMeterReading;
use super::dial::{FaderMeterReading, fader_track_start, paint_fader_meter_track};
use super::shared::{Label, Paint, paint_label, rounded};

pub(in crate::ui) fn paint_virtual_fader(
    frame: &CanvasFrame,
    node: &CanvasNode,
    layout: &NodeLayout,
    reading: Option<&NodeMeterReading>,
    window: &mut Window,
) {
    if let Some(knob) = node.knobs.first() {
        let Some(fader) = layout.knobs.first() else {
            return;
        };
        let axis = layout.fader_axis(frame, fader.dial);
        let dial = frame.window_rect(fader.dial);
        let track = Bounds::new(
            point(dial.left(), px(axis.center(1.))),
            size(dial.size.width, px(axis.center(0.) - axis.center(1.))),
        );
        let y = px(axis.center(knob.position));
        let unity = px(axis.center(knob.origin));
        let scale = layout.scale;
        let middle = track.center().x;
        let rail_width = px(theme::card::VIRTUAL_INPUT_RAIL_W * scale);
        let rail = Bounds::new(
            point(middle - rail_width / 2., track.top()),
            size(rail_width, track.size.height),
        );
        rounded(rail, theme::WINDOW_BG, scale, window);
        let gain_fill = Bounds::new(
            point(rail.left(), y),
            size(rail_width, (track.bottom() - y).max(px(0.))),
        );
        rounded(gain_fill, theme::TRACK_FILL, scale, window);
        let reference_left = frame.window_rect(layout.meter).right() + px(theme::SPACE_0_5 * scale);
        window.paint_quad(gpui_kit::fill(
            Bounds::new(
                point(reference_left, unity),
                size(rail.left() - reference_left, px(scale)),
            ),
            theme::TEXT_FAINT,
        ));
        let (cap_w, cap_h) = (
            px(theme::card::VIRTUAL_INPUT_THUMB_W * scale),
            px(theme::card::VIRTUAL_INPUT_THUMB_H * scale),
        );
        let cap = Bounds::new(
            point(middle - cap_w / 2., y - cap_h / 2.),
            size(cap_w, cap_h),
        );
        rounded(cap, theme::TEXT, theme::SPACE_0_5 * scale, window);
        window.paint_quad(gpui_kit::fill(
            Bounds::new(
                point(cap.left() + px(2. * scale), y - px(scale / 2.)),
                size(cap_w - px(4. * scale), px(scale)),
            ),
            theme::GRIP,
        ));
        let levels = reading.and_then(|reading| {
            reading
                .levels
                .as_ref()
                .map(|levels| levels.as_slice())
                .or_else(|| reading.mono.as_ref().map(std::slice::from_ref))
        });
        let clips = reading.map_or([false; 2], |reading| reading.clips);
        super::meters::paint_card_tracks(
            frame.window_rect(layout.meter),
            levels,
            node.channels,
            &clips,
            layout.scale,
            window,
        );
    }
}

pub(in crate::ui::pages::graph) struct ApplicationsPaint<'a> {
    pub snapshot: &'a AppSnapshot,
    pub pointer: Option<Point<Pixels>>,
    pub gesture: Option<&'a virtual_apps::Gesture>,
    pub readings: &'a [(usize, crate::ui::shell::ApplicationReading)],
}

pub(in crate::ui::pages::graph) fn paint_applications(
    frame: &CanvasFrame,
    node: &CanvasNode,
    layout: &NodeLayout,
    state: ApplicationsPaint<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Some(device) = node.vad_playback else {
        return;
    };
    let scale = layout.scale;
    let sessions = virtual_apps::sessions(state.snapshot, device)
        .map(|(_, sessions)| sessions)
        .filter(|sessions| Some(sessions.generation) == node.application_generation);
    let missing_failure =
        virtual_apps::move_statuses(state.snapshot, device).any(|(key, status)| {
            matches!(status, VadApplicationMoveStatus::Failed(_))
                && sessions.is_none_or(|sessions| !sessions.rows.iter().any(|row| row.key == key))
        });
    if missing_failure {
        let badge = frame.window_rect(layout.badge);
        let _ = paint.window.paint_svg(
            badge,
            "icons/alert-triangle.svg".into(),
            None,
            TransformationMatrix::unit(),
            theme::DANGER,
            cx,
        );
    }
    if sessions.is_none() || node.application_rows.is_empty() {
        let text = match sessions {
            _ if missing_failure => t!("Application output change failed"),
            Some(sessions) if sessions.error.is_some() => t!("Could not read all audio sessions"),
            Some(_) => t!("No applications playing here"),
            None => t!("Application sessions unavailable"),
        };
        let text_rect = TextLayout::new(
            layout.body.origin.x,
            layout.body.origin.y + theme::card::CHIP_BODY_H * scale,
            layout.body.size.width,
            theme::TEXT_SM * scale,
        );
        paint_label(
            frame,
            &text_rect,
            Label {
                text: &text,
                family: theme::FONT_UI,
                color: theme::TEXT_MUTED,
                right_aligned: false,
                weight: FontWeight::NORMAL,
            },
            paint,
            cx,
        );
        return;
    }
    let Some(sessions) = sessions else { return };
    let list = layout.application_list();
    let rows = node.application_rows.len();
    let max_scroll = layout.application_scroll_limit(rows);
    let scroll = frame.scroll_for(node).clamp(0., max_scroll);
    let list_bounds = frame.window_rect(list);
    paint.window.with_content_mask(
        Some(ContentMask {
            bounds: list_bounds,
        }),
        |window| {
            let paint = Paint {
                shapes: paint.shapes,
                window,
            };
            for (index, &session) in node.application_rows.iter().enumerate() {
                let Some(app) = sessions.rows.get(session) else {
                    continue;
                };
                let row = layout.application_row(rows, index, scroll);
                if !row.bounds.intersects(&list) || !row.bounds.intersects(&frame.viewport()) {
                    continue;
                }
                let pointer = state
                    .pointer
                    .filter(|pointer| frame.window_rect(row.bounds).contains(pointer));
                let outcome = virtual_apps::move_status(state.snapshot, device, &app.key);
                let failed = matches!(outcome, Some(VadApplicationMoveStatus::Failed(_)));
                let pending = matches!(
                    outcome,
                    Some(
                        VadApplicationMoveStatus::Pending
                            | VadApplicationMoveStatus::WaitingForStream
                    )
                );
                let border = if failed {
                    theme::DANGER
                } else if pending {
                    theme::WARNING
                } else {
                    theme::controls::TRANSPARENT
                };
                let active = state
                    .gesture
                    .is_some_and(|gesture| gesture.is_for(device, sessions.generation, &app.key));
                if pointer.is_some() || active || failed || pending {
                    paint.window.paint_quad(PaintQuad {
                        bounds: frame.window_rect(row.bounds),
                        corner_radii: (theme::RADIUS_SM * scale).into(),
                        background: if failed {
                            theme::DANGER_WASH
                        } else if pointer.is_some() || active {
                            theme::SURFACE_4
                        } else {
                            theme::controls::TRANSPARENT
                        }
                        .into(),
                        border_widths: (scale * theme::HAIRLINE_W).into(),
                        border_color: border,
                        border_style: BorderStyle::default(),
                    });
                }
                let icon_size = theme::ICON_SM * scale;
                let grip = app.can_move && sessions.error.is_none() && !pending;
                let app_icon = frame.window_rect(row.icon);
                if let Some(image) = app
                    .icon
                    .as_ref()
                    .and_then(|icon| paint.shapes.application_icon(icon, paint.window))
                {
                    let _ = paint.window.paint_image(
                        app_icon,
                        app_icon,
                        px(0.).into(),
                        image,
                        0,
                        false,
                    );
                } else {
                    let _ = paint.window.paint_svg(
                        app_icon,
                        "icons/app.svg".into(),
                        None,
                        TransformationMatrix::unit(),
                        theme::TEXT_MUTED,
                        cx,
                    );
                }
                if grip && (pointer.is_some() || active) {
                    let _ = paint.window.paint_svg(
                        frame.window_rect(Bounds::new(
                            row.handle.center() - point(icon_size / 2., icon_size / 2.),
                            size(icon_size, icon_size),
                        )),
                        "icons/grip-vertical.svg".into(),
                        None,
                        TransformationMatrix::unit(),
                        theme::TEXT,
                        cx,
                    );
                }
                let name = vad_sessions::application_name(app);
                let axis = virtual_apps::row_axis(frame, row, scale);
                let x = fader_track_start(axis, scale) - f32::from(frame.bounds.origin.x);
                let top = row.bounds.origin.y + theme::SPACE_1 * scale;
                let value_right =
                    row.bounds.origin.x + row.bounds.size.width - theme::SPACE_2 * scale;
                let value_left = value_right - theme::card::APPLICATION_VALUE_W * scale;
                let status_width = if failed || pending {
                    icon_size + theme::SPACE_1 * scale
                } else {
                    0.
                };
                let name_rect = TextLayout::new(
                    x,
                    top,
                    value_left - x - status_width,
                    theme::TEXT_SM * scale,
                );
                paint_label(
                    frame,
                    &name_rect,
                    Label {
                        text: &name,
                        family: theme::FONT_UI,
                        color: theme::TEXT,
                        right_aligned: false,
                        weight: FontWeight::NORMAL,
                    },
                    Paint {
                        shapes: paint.shapes,
                        window: paint.window,
                    },
                    cx,
                );
                if failed || pending {
                    let _ = paint.window.paint_svg(
                        frame.window_rect(Bounds::new(
                            point(value_left - status_width, top),
                            size(icon_size, icon_size),
                        )),
                        if failed {
                            "icons/alert-triangle.svg"
                        } else {
                            "icons/clock.svg"
                        }
                        .into(),
                        None,
                        TransformationMatrix::unit(),
                        border,
                        cx,
                    );
                }
                let value = if app.muted {
                    t!("Muted")
                } else if app.mixed {
                    t!("Mixed volumes")
                } else {
                    app.volume.map_or_else(
                        || "—".into(),
                        |gain| crate::ui::presentation::db_text(f64::from(gain)).into(),
                    )
                };
                let value_rect = TextLayout::new(
                    value_left,
                    top,
                    value_right - value_left,
                    theme::TEXT_SM * scale,
                );
                paint_label(
                    frame,
                    &value_rect,
                    Label {
                        text: &value,
                        family: theme::FONT_MONO,
                        color: theme::TEXT_MUTED,
                        right_aligned: true,
                        weight: FontWeight::NORMAL,
                    },
                    Paint {
                        shapes: paint.shapes,
                        window: paint.window,
                    },
                    cx,
                );
                let reading = app
                    .meter
                    .as_ref()
                    .map(|meter| {
                        state
                            .readings
                            .iter()
                            .find_map(|(id, reading)| (*id == meter.id()).then_some(*reading))
                            .unwrap_or_else(|| meter.read())
                    })
                    .unwrap_or(None);
                let levels = reading.map(|window| {
                    window.levels.map(|level| DisplayLevel {
                        bar: level.peak,
                        marker: level.peak,
                        rms: level.rms,
                    })
                });
                let clips = reading
                    .map(|window| [window.levels[0].clip, window.levels[1].clip])
                    .unwrap_or([false; 2]);
                paint_fader_meter_track(
                    frame.window_rect(row.fader),
                    axis,
                    scale,
                    FaderMeterReading {
                        position: app.volume,
                        unity: None,
                        levels: levels.as_ref().map(|levels| levels.as_slice()),
                        clips: Some(clips),
                    },
                    paint.window,
                );
            }
        },
    );
}

pub(in crate::ui::pages::graph) fn paint_application_status(
    frame: &CanvasFrame,
    snapshot: &AppSnapshot,
    pointer: Point<Pixels>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let coords = (f32::from(pointer.x), f32::from(pointer.y));
    let Some(crate::ui::pages::graph::graph_canvas::HitTarget::Application {
        node,
        index,
        row,
        ..
    }) = frame.hit_test(coords)
    else {
        return;
    };
    let Some(card) = frame.world.nodes.iter().find(|card| card.id == node) else {
        return;
    };
    let Some(device) = card.vad_playback else {
        return;
    };
    let Some(app) = virtual_apps::sessions(snapshot, device)
        .filter(|(_, sessions)| Some(sessions.generation) == card.application_generation)
        .and_then(|(_, sessions)| sessions.rows.get(index))
    else {
        return;
    };
    let movement = virtual_apps::move_status(snapshot, device, &app.key);
    let (text, color) = match movement {
        Some(VadApplicationMoveStatus::Pending) => {
            (t!("Changing application output…"), theme::WARNING)
        }
        Some(VadApplicationMoveStatus::WaitingForStream) => (
            t!("Waiting for the application on the new output…"),
            theme::WARNING,
        ),
        Some(VadApplicationMoveStatus::Failed(failure)) => (move_failure(failure), theme::DANGER),
        _ => return,
    };
    paint_hint(
        frame,
        frame.window_rect(row.bounds),
        &text,
        color,
        paint,
        cx,
    );
}

fn move_failure(failure: VadApplicationMoveFailure) -> std::borrow::Cow<'static, str> {
    use VadApplicationMoveFailure::*;
    match failure {
        Unsupported => t!("This version of Windows cannot change the application output here."),
        Unavailable | Busy => t!("Could not change the application output. Try again."),
        SourceChanged | ProcessChanged => {
            t!("The application audio session changed. Start playback and try again.")
        }
        TargetChanged => t!("The destination audio device changed. Choose an available input."),
        PolicyRejected => {
            t!("Windows rejected the output change. Check the application’s audio settings.")
        }
        PartialWrite => {
            t!("Windows only saved part of the output change. Check Windows Volume Mixer.")
        }
        SavedButUnconfirmed => t!(
            "Windows saved the output setting but could not confirm playback. Check Windows Volume Mixer."
        ),
        StreamNotObserved => {
            t!("The app did not start playing on the new output. Reopen its audio stream.")
        }
    }
}

pub(in crate::ui::pages::graph) fn paint_app_drag(
    frame: &CanvasFrame,
    snapshot: &AppSnapshot,
    source: moiren_engine::node::VirtualEndpointId,
    name: &str,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let pointer = window.mouse_position();
    let destination = virtual_apps::target(snapshot, frame, pointer, source);
    if let Some((target, ..)) = destination
        && let Some((_, layout)) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(node, _)| node.vad_playback == Some(target))
    {
        window.paint_quad(PaintQuad {
            bounds: frame.window_rect(layout.card),
            corner_radii: (theme::card::RADIUS * layout.scale).into(),
            background: theme::controls::FOCUS
                .opacity(theme::ALPHA_SELECTION)
                .into(),
            border_widths: theme::card::OUTLINE_W.into(),
            border_color: theme::controls::FOCUS,
            border_style: BorderStyle::default(),
        });
    }
    let anchor = Bounds::new(
        pointer + point(px(theme::SPACE_2), px(theme::SPACE_2)),
        size(px(0.), px(0.)),
    );
    paint_hint(
        frame,
        anchor,
        name,
        if destination.is_some() {
            theme::controls::FOCUS
        } else {
            theme::TEXT_MUTED
        },
        Paint { shapes, window },
        cx,
    );
}

fn paint_hint(
    frame: &CanvasFrame,
    anchor: Bounds<Pixels>,
    text: &str,
    border: gpui_kit::Hsla,
    paint: Paint<'_>,
    cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let pad = px(theme::SPACE_2);
    let line = shapes.fitted(
        window,
        text,
        super::shared::ShapeStyle::new(
            theme::TEXT_SM,
            theme::FONT_UI,
            FontWeight::NORMAL,
            theme::TEXT,
        ),
        f32::from((frame.bounds.size.width - pad * 4.).min(px(480.))),
    );
    let height = px(theme::TEXT_SM + theme::SPACE_3);
    let width = line.width() + pad * 2.;
    let left = anchor
        .left()
        .min(frame.bounds.right() - width - pad)
        .max(frame.bounds.left() + pad);
    let top = if anchor.bottom() + pad + height <= frame.bounds.bottom() {
        anchor.bottom() + pad
    } else {
        anchor.top() - pad - height
    };
    window.with_content_mask(
        Some(ContentMask {
            bounds: frame.bounds,
        }),
        |window| {
            let bounds = Bounds::new(point(left, top), size(width, height));
            rounded(bounds, theme::SURFACE, theme::RADIUS_SM, window);
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: theme::RADIUS_SM.into(),
                background: theme::controls::TRANSPARENT.into(),
                border_widths: px(theme::HAIRLINE_W).into(),
                border_color: border,
                border_style: BorderStyle::default(),
            });
            let _ = line.paint(
                point(left + pad, top),
                height,
                gpui_kit::TextAlign::Left,
                None,
                window,
                cx,
            );
        },
    );
}
