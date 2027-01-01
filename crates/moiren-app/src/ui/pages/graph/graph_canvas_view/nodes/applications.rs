use gpui_kit::{
    App, BorderStyle, Bounds, ContentMask, FontWeight, PaintQuad, Pixels, Point,
    TransformationMatrix, Window, point, px, size,
};
use moiren_i18n::t;

use crate::service::{AppSnapshot, VadApplicationMoveFailure, VadApplicationMoveStatus};
use crate::ui::pages::graph::{
    graph_canvas::{ApplicationRowLayout, CanvasFrame, CanvasNode, NodeLayout, TextLayout},
    vad_sessions, virtual_apps,
};
use crate::ui::shell::AppMeterView;
use crate::ui::theme;
use moiren_windows_sessions::session_mixer::ApplicationSession;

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
        let y = px(axis.center(frame.fader_value(node).unwrap_or(knob.position)));
        let unity = px(axis.center(knob.origin));
        let scale = layout.scale;
        let middle = track.center().x;
        let rail_width = px(theme::card::VIRTUAL_INPUT_RAIL_W * scale);
        let rail = Bounds::new(
            point(middle - rail_width / 2., track.top()),
            size(rail_width, track.size.height),
        );
        rounded(rail, theme::surface::CANVAS, scale, window);
        let gain_fill = Bounds::new(
            point(rail.left(), y),
            size(rail_width, (track.bottom() - y).max(px(0.))),
        );
        rounded(gain_fill, theme::surface::TRACK, scale, window);
        let reference_left = frame.window_rect(layout.meter).right() + px(theme::SPACE_0_5 * scale);
        window.paint_quad(gpui_kit::fill(
            Bounds::new(
                point(reference_left, unity),
                size(rail.left() - reference_left, px(scale)),
            ),
            theme::fg::MUTED,
        ));
        let (cap_w, cap_h) = (
            px(theme::card::VIRTUAL_INPUT_THUMB_W * scale),
            px(theme::card::VIRTUAL_INPUT_THUMB_H * scale),
        );
        let cap = Bounds::new(
            point(middle - cap_w / 2., y - cap_h / 2.),
            size(cap_w, cap_h),
        );
        rounded(cap, theme::fg::PRIMARY, theme::SPACE_0_5 * scale, window);
        window.paint_quad(gpui_kit::fill(
            Bounds::new(
                point(cap.left() + px(2. * scale), y - px(scale / 2.)),
                size(cap_w - px(4. * scale), px(scale)),
            ),
            theme::border::GRIP,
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
    pub views: &'a [(usize, AppMeterView)],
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
            moiren_ui_kit::widgets::ActionIcon::AlertTriangle
                .path()
                .into(),
            None,
            TransformationMatrix::unit(),
            theme::status::DANGER,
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
                color: theme::fg::SECONDARY,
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
            let lifted = state.gesture.and_then(virtual_apps::Gesture::lifted);
            for (index, &session) in node.application_rows.iter().enumerate() {
                let Some(app) = sessions.rows.get(session) else {
                    continue;
                };
                let row = layout.application_row(rows, index, scroll);
                if !row.bounds.intersects(&list) || !row.bounds.intersects(&frame.viewport()) {
                    continue;
                }
                paint_application_row(
                    frame,
                    row,
                    scale,
                    ApplicationRowPaint {
                        app,
                        outcome: virtual_apps::move_status(state.snapshot, device, &app.key),
                        view: application_view(state.views, app),
                        hovered: state.pointer.is_some_and(|pointer| {
                            frame.window_rect(row.bounds).contains(&pointer)
                        }),
                        icon_hovered: state.pointer.is_some_and(|pointer| {
                            frame.window_rect(row.bounds).contains(&pointer)
                                && frame.window_rect(row.icon).contains(&pointer)
                        }),
                        active: state.gesture.is_some_and(|gesture| {
                            gesture.is_for(device, sessions.generation, &app.key)
                        }),
                        lifted: lifted.is_some_and(|lifted| {
                            lifted.is_for(device, sessions.generation, &app.key)
                        }),
                        in_hand: false,
                        movable: virtual_apps::movable(state.snapshot, device, sessions, app),
                    },
                    Paint {
                        shapes: paint.shapes,
                        window: paint.window,
                    },
                    cx,
                );
            }
        },
    );
}

/// One application row's paint request, shared by the list and the move
/// drag's ghost so both draw the same row.
pub(in crate::ui::pages::graph) struct ApplicationRowPaint<'a> {
    pub app: &'a ApplicationSession,
    pub outcome: Option<VadApplicationMoveStatus>,
    pub view: AppMeterView,
    /// The pointer rests inside this row of the list.
    pub hovered: bool,
    /// The pointer rests on the row's icon column.
    pub icon_hovered: bool,
    /// A press holds this row of the list.
    pub active: bool,
    /// The move drag lifted this row: the list shows only its empty slot.
    pub lifted: bool,
    /// Paint the grip glyph regardless of hover — the ghost is in hand.
    pub in_hand: bool,
    /// The row can be dragged to another input right now.
    pub movable: bool,
}

/// A row's shell projection, or the frozen empty view when the window's
/// display entry is absent.
fn application_view(views: &[(usize, AppMeterView)], app: &ApplicationSession) -> AppMeterView {
    // The paint reads only the shell's projection — never the
    // meter itself — so a row whose shell projection is absent
    // (the window closed mid-frame) freezes instead of jumping
    // to whatever the capture owner last published.
    app.meter
        .as_ref()
        .and_then(|meter| {
            views
                .iter()
                .find_map(|(id, view)| (*id == meter.id()).then_some(*view))
        })
        .unwrap_or(AppMeterView {
            levels: None,
            clips: [false; 2],
        })
}

pub(in crate::ui::pages::graph) fn paint_application_row(
    frame: &CanvasFrame,
    row: ApplicationRowLayout,
    scale: f32,
    request: ApplicationRowPaint<'_>,
    paint: Paint<'_>,
    cx: &mut App,
) {
    if request.lifted {
        // The row is in hand: the list keeps only its empty slot, so the
        // ghost under the pointer is the one place this row is drawn.
        let inset = theme::SPACE_0_5 * scale;
        let slot = Bounds::new(
            row.bounds.origin + point(inset, inset),
            size(
                row.bounds.size.width - inset * 2.,
                row.bounds.size.height - inset * 2.,
            ),
        );
        paint.window.paint_quad(PaintQuad {
            bounds: frame.window_rect(slot),
            corner_radii: (theme::RADIUS_SM * scale).into(),
            background: theme::surface::TRANSPARENT.into(),
            border_widths: (theme::HAIRLINE_W * scale).into(),
            border_color: theme::border::STRONG,
            border_style: BorderStyle::default(),
        });
        return;
    }
    let app = request.app;
    let failed = matches!(request.outcome, Some(VadApplicationMoveStatus::Failed(_)));
    let pending = matches!(
        request.outcome,
        Some(VadApplicationMoveStatus::Pending | VadApplicationMoveStatus::WaitingForStream)
    );
    let border = if failed {
        theme::status::DANGER
    } else if pending {
        theme::state::PENDING
    } else {
        theme::surface::TRANSPARENT
    };
    if request.hovered || request.active || failed || pending {
        paint.window.paint_quad(PaintQuad {
            bounds: frame.window_rect(row.bounds),
            corner_radii: (theme::RADIUS_SM * scale).into(),
            background: if failed {
                theme::status::DANGER_WASH
            } else if request.hovered || request.active {
                theme::surface::HOVER
            } else {
                theme::surface::TRANSPARENT
            }
            .into(),
            border_widths: (scale * theme::HAIRLINE_W).into(),
            border_color: border,
            border_style: BorderStyle::default(),
        });
    }
    let icon_size = theme::ICON_SM * scale;
    let app_icon = frame.window_rect(row.icon);
    if request.icon_hovered {
        // The icon is a button: a wash marks its press target, a touch
        // wider than the glyph so the column reads as one control.
        rounded(
            frame.window_rect(Bounds::new(
                point(
                    row.icon.origin.x - theme::SPACE_0_5 * scale,
                    row.bounds.origin.y,
                ),
                size(
                    row.icon.size.width + theme::SPACE_1 * scale,
                    row.bounds.size.height,
                ),
            )),
            theme::surface::INTERACTIVE,
            theme::RADIUS_SM * scale,
            paint.window,
        );
    }
    // A muted row's icon is greyed: the Windows readback, not a local
    // guess, decides it.
    let muted = app.muted;
    if let Some(image) = app
        .icon
        .as_ref()
        .and_then(|icon| paint.shapes.application_icon(icon, paint.window))
    {
        let _ = paint
            .window
            .paint_image(app_icon, app_icon, px(0.).into(), image, 0, muted);
    } else {
        let _ = paint.window.paint_svg(
            app_icon,
            moiren_ui_kit::widgets::ActionIcon::App.path().into(),
            None,
            TransformationMatrix::unit(),
            if muted {
                theme::fg::MUTED
            } else {
                theme::fg::SECONDARY
            },
            cx,
        );
    }
    if request.movable && (request.hovered || request.active || request.in_hand) {
        let _ = paint.window.paint_svg(
            frame.window_rect(Bounds::new(
                row.handle.center() - point(icon_size / 2., icon_size / 2.),
                size(icon_size, icon_size),
            )),
            moiren_ui_kit::widgets::ActionIcon::GripVertical
                .path()
                .into(),
            None,
            TransformationMatrix::unit(),
            theme::fg::PRIMARY,
            cx,
        );
    }
    let name = vad_sessions::application_name(app);
    let axis = virtual_apps::row_axis(frame, row, scale);
    let x = fader_track_start(axis, scale) - f32::from(frame.bounds.origin.x);
    let top = row.bounds.origin.y + theme::SPACE_1 * scale;
    let value_right = row.bounds.origin.x + row.bounds.size.width - theme::SPACE_2 * scale;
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
            color: theme::fg::PRIMARY,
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
                moiren_ui_kit::widgets::ActionIcon::AlertTriangle.path()
            } else {
                moiren_ui_kit::widgets::ActionIcon::Clock.path()
            }
            .into(),
            None,
            TransformationMatrix::unit(),
            border,
            cx,
        );
    }
    // Windows stores one scalar per session and the Volume Mixer shows it as
    // a percent; the row and the inspector share that same readout.
    let value = vad_sessions::application_volume_text(app);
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
            color: theme::fg::SECONDARY,
            right_aligned: true,
            weight: FontWeight::NORMAL,
        },
        Paint {
            shapes: paint.shapes,
            window: paint.window,
        },
        cx,
    );
    paint_fader_meter_track(
        frame.window_rect(row.fader),
        axis,
        scale,
        FaderMeterReading {
            position: app.volume,
            unity: None,
            levels: request.view.levels.as_ref().map(|levels| levels.as_slice()),
            clips: Some(request.view.clips),
        },
        paint.window,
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
        control,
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
    if control == virtual_apps::RowControl::Icon {
        // The icon is the one press target that changes something without a
        // drag: say what the click will do.
        let text = if app.muted {
            t!("Unmute application")
        } else {
            t!("Mute this application")
        };
        paint_hint(
            frame,
            frame.window_rect(row.bounds),
            &text,
            theme::fg::SECONDARY,
            paint,
            cx,
        );
        return;
    }
    let movement = virtual_apps::move_status(snapshot, device, &app.key);
    let (text, color) = match movement {
        Some(VadApplicationMoveStatus::Pending) => {
            (t!("Changing application output…"), theme::state::PENDING)
        }
        Some(VadApplicationMoveStatus::WaitingForStream) => (
            t!("Waiting for the application on the new output…"),
            theme::state::PENDING,
        ),
        Some(VadApplicationMoveStatus::Failed(failure)) => {
            (move_failure(failure), theme::status::DANGER)
        }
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
    lifted: &virtual_apps::LiftedApplication<'_>,
    views: &[(usize, AppMeterView)],
    paint: Paint<'_>,
    cx: &mut App,
) {
    let pointer = paint.window.mouse_position();
    let source = lifted.device();
    let destination = virtual_apps::target(snapshot, frame, pointer, source);
    // The ghost resolves the source card against the live frame, so a
    // mid-drag zoom or pan keeps it true to the list it left. A stale
    // generation or a row that left the card's list means the snapshot has
    // moved on: draw nothing and let the service reject the move.
    let Some((node, layout)) = frame
        .world
        .nodes
        .iter()
        .zip(&frame.nodes)
        .find(|(node, _)| {
            node.vad_playback == Some(source)
                && node.application_generation == Some(lifted.generation())
        })
    else {
        return;
    };
    let Some(position) = node
        .application_rows
        .iter()
        .position(|&index| index == lifted.row())
    else {
        return;
    };
    let Some(app) = virtual_apps::sessions(snapshot, source)
        .filter(|(_, sessions)| sessions.generation == lifted.generation())
        .and_then(|(_, sessions)| sessions.rows.get(lifted.row()))
    else {
        return;
    };
    if let Some((target, ..)) = destination
        && let Some((_, target_layout)) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(node, _)| node.vad_playback == Some(target))
    {
        paint.window.paint_quad(PaintQuad {
            bounds: frame.window_rect(target_layout.card),
            corner_radii: (theme::card::RADIUS * target_layout.scale).into(),
            background: theme::border::FOCUS.opacity(theme::ALPHA_SELECTION).into(),
            border_widths: theme::card::OUTLINE_W.into(),
            border_color: theme::border::FOCUS,
            border_style: BorderStyle::default(),
        });
    }
    // The ghost is the row itself, moved so the grab point stays under the
    // pointer; its geometry comes from the live frame, so a mid-drag zoom
    // or pan keeps it true to the list it left.
    let grab = lifted.grab();
    let list_row = layout.application_row(
        node.application_rows.len(),
        position,
        frame.scroll_for(node),
    );
    let list_origin = frame.window_rect(list_row.bounds).origin;
    let ghost = list_row.translated(
        f32::from(pointer.x - list_origin.x) - grab.x,
        f32::from(pointer.y - list_origin.y) - grab.y,
    );
    let pad = theme::SPACE_1 * layout.scale;
    let plate = Bounds::new(
        ghost.bounds.origin - point(pad, pad),
        size(
            ghost.bounds.size.width + pad * 2.,
            ghost.bounds.size.height + pad * 2.,
        ),
    );
    paint.window.paint_quad(PaintQuad {
        bounds: frame.window_rect(plate),
        corner_radii: (theme::card::RADIUS * layout.scale).into(),
        background: theme::surface::OVERLAY.into(),
        border_widths: px(theme::HAIRLINE_W).into(),
        border_color: if destination.is_some() {
            theme::border::FOCUS
        } else {
            theme::border::STRONG
        },
        border_style: BorderStyle::default(),
    });
    paint_application_row(
        frame,
        ghost,
        layout.scale,
        ApplicationRowPaint {
            app,
            outcome: None,
            view: application_view(views, app),
            hovered: false,
            icon_hovered: false,
            active: false,
            lifted: false,
            in_hand: true,
            movable: true,
        },
        Paint {
            shapes: paint.shapes,
            window: paint.window,
        },
        cx,
    );
    let target_name = destination.and_then(|(target, ..)| {
        frame
            .world
            .nodes
            .iter()
            .find(|node| node.vad_playback == Some(target))
            .map(|node| node.name.as_str())
    });
    let over_source = frame.window_rect(layout.card).contains(&pointer);
    let (text, border) = match virtual_apps::drop_hint(target_name, over_source) {
        virtual_apps::DropHint::MoveTo(name) => {
            (t!("Move to %{name}", name = name), theme::border::FOCUS)
        }
        virtual_apps::DropHint::PutBack => (t!("Release to put it back"), theme::fg::SECONDARY),
        virtual_apps::DropHint::MoveElsewhere => (
            t!("Drag to another input to move the app"),
            theme::fg::SECONDARY,
        ),
    };
    paint_hint(
        frame,
        frame.window_rect(plate),
        &text,
        border,
        Paint {
            shapes: paint.shapes,
            window: paint.window,
        },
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
            theme::fg::PRIMARY,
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
            rounded(bounds, theme::surface::OVERLAY, theme::RADIUS_SM, window);
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: theme::RADIUS_SM.into(),
                background: theme::surface::TRANSPARENT.into(),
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
