//! Inspector editor for the candidate EQ. The engine owns the response math.
use super::*;
use crate::service::{AppRequest, BuiltinParameter, EqBandEdit, GraphEdit};
use crate::ui::pages::inspector_dials::{Dial, dial_bank};
use crate::ui::theme::controls::{ControlSize, Density};
use crate::ui::{ButtonVariant, theme};
use gpui_kit::{
    AnyElement, Bounds, Hsla, MouseButton, Pixels, Point, Window, canvas, fill, point, px, size,
};
use moiren_core::graph::NodeId;
use moiren_engine::processor::{Eq, EqBand, EqSettings, EqShape, EqSlope};

const MIN_HZ: f64 = 20.;
const MAX_HZ: f64 = 20_000.;
const DB_SPAN: f64 = 24.;
const DOT_RADIUS: f32 = 4.;
const AXIS_INSET: f32 = 10.;
const AXIS_FOOTER: f32 = 17.;

const SHAPES: [EqShape; 8] = [
    EqShape::Bell,
    EqShape::LowShelf,
    EqShape::HighShelf,
    EqShape::LowCut,
    EqShape::HighCut,
    EqShape::Notch,
    EqShape::BandPass,
    EqShape::TiltShelf,
];
const SLOPES: [(EqSlope, u8); 5] = [
    (EqSlope::Db6, 6),
    (EqSlope::Db12, 12),
    (EqSlope::Db24, 24),
    (EqSlope::Db36, 36),
    (EqSlope::Db48, 48),
];

fn shape_label(shape: EqShape) -> std::borrow::Cow<'static, str> {
    match shape {
        EqShape::Bell => t!("Bell"),
        EqShape::LowShelf => t!("Low shelf"),
        EqShape::HighShelf => t!("High shelf"),
        EqShape::LowCut => t!("Low cut"),
        EqShape::HighCut => t!("High cut"),
        EqShape::Notch => t!("Notch"),
        EqShape::BandPass => t!("Band pass"),
        EqShape::TiltShelf => t!("Tilt shelf"),
    }
}

fn slope_label(slope: EqSlope) -> String {
    let db = SLOPES
        .iter()
        .find(|(choice, _)| *choice == slope)
        .map_or(12, |(_, db)| *db);
    format!("{db} dB/oct")
}

fn edit_band(
    shell: &mut StudioShell,
    node: NodeId,
    edit: EqBandEdit,
    cx: &mut Context<StudioShell>,
) {
    shell.state.update(cx, |state, _| {
        state.dispatch(AppRequest::EditGraph(GraphEdit::EditEqBand { node, edit }));
    });
    cx.notify();
}

fn add_band(
    shell: &mut StudioShell,
    node: NodeId,
    point: Option<(f64, f64)>,
    cx: &mut Context<StudioShell>,
) {
    let snapshot = &shell.state.read(cx).snapshot;
    let Some(settings) = snapshot
        .graph
        .node(node)
        .and_then(|entry| entry.builtin.eq())
    else {
        return;
    };
    let Some(id) =
        (0..Eq::MAX_BANDS as u8).find(|id| !settings.bands.iter().any(|band| band.id == *id))
    else {
        return;
    };
    let (frequency_hz, gain_db) = point.unwrap_or_else(|| (free_frequency(&settings.bands), 0.));
    shell.inspector.dials.eq_selection = Some((node, id));
    edit_band(
        shell,
        node,
        EqBandEdit::Add(EqBand {
            id,
            frequency_hz,
            gain_db,
            ..EqBand::default()
        }),
        cx,
    );
}

fn free_frequency(bands: &[EqBand]) -> f64 {
    if bands.is_empty() {
        return EqBand::default().frequency_hz;
    }
    let mut xs = vec![0., 1.];
    xs.extend(bands.iter().map(|band| log_x(band.frequency_hz)));
    xs.sort_by(f64::total_cmp);
    let pair = xs
        .windows(2)
        .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
        .unwrap();
    frequency((pair[0] + pair[1]) / 2.)
}

fn compact(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
) -> crate::ui::widgets::actions::ActionButton {
    controls::button(id, label)
        .size(ControlSize::Small)
        .density(Density::Compact)
}

pub(super) fn eq_section(
    node: NodeId,
    entry: &crate::service::GraphNodeState,
    sample_rate: f64,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let Some(settings) = entry.builtin.eq() else {
        return div().into_any_element();
    };
    let this = cx.entity();
    let selected = shell.inspector.dials.eq_band(node, settings).copied();
    let menu_open = shell.inspector.dials.eq_shape_menu == Some(node);
    let mut selector = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::SPACE_1));
    for band in &settings.bands {
        let id = band.id;
        let this = this.clone();
        selector = selector.child(
            compact(("eq-band", usize::from(id)), (id + 1).to_string())
                .variant(if selected.is_some_and(|band| band.id == id) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .tooltip(format!(
                    "{} · {:.1} Hz",
                    shape_label(band.shape),
                    band.frequency_hz
                ))
                .on_click(move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.inspector.dials.eq_selection = Some((node, id));
                        shell.inspector.dials.eq_shape_menu = None;
                        cx.notify();
                    })
                }),
        );
    }
    selector = selector.child(
        compact("eq-add-band", t!("Add band"))
            .icon(ActionIcon::Plus)
            .icon_only()
            .tooltip(t!("Add band"))
            .disabled(settings.bands.len() >= Eq::MAX_BANDS)
            .on_click({
                let this = this.clone();
                move |_, _, cx| this.update(cx, |shell, cx| add_band(shell, node, None, cx))
            }),
    );

    let mut view = div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(plot(
            this.clone(),
            node,
            settings.clone(),
            selected.map(|band| band.id),
            sample_rate,
        ))
        .child(selector);
    if let Some(band) = selected {
        let id = band.id;
        let toggle_label = if band.enabled {
            t!("Disable band")
        } else {
            t!("Enable band")
        };
        view = view.child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(
                    div().flex_1().min_w_0().child(
                        compact("eq-shape", shape_label(band.shape))
                            .full_width()
                            .justify_start()
                            .trailing_icon(ActionIcon::ChevronDown)
                            .on_click({
                                let this = this.clone();
                                move |_, _, cx| {
                                    this.update(cx, |shell, cx| {
                                        shell.inspector.dials.eq_shape_menu =
                                            (!menu_open).then_some(node);
                                        cx.notify();
                                    })
                                }
                            }),
                    ),
                )
                .child(
                    compact("eq-toggle-band", toggle_label.clone())
                        .icon(if band.enabled {
                            ActionIcon::Check
                        } else {
                            ActionIcon::VolumeOff
                        })
                        .icon_only()
                        .tooltip(toggle_label)
                        .on_click({
                            let this = this.clone();
                            move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    edit_band(shell, node, EqBandEdit::Toggle(id), cx)
                                })
                            }
                        }),
                )
                .child(
                    compact("eq-remove-band", t!("Remove band"))
                        .variant(ButtonVariant::Ghost)
                        .icon(ActionIcon::Trash)
                        .icon_only()
                        .tooltip(t!("Remove band"))
                        .on_click({
                            let this = this.clone();
                            move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    shell.inspector.dials.eq_shape_menu = None;
                                    edit_band(shell, node, EqBandEdit::Remove(id), cx);
                                })
                            }
                        }),
                ),
        );
        if menu_open {
            view = view.child(div().flex().flex_wrap().gap(px(theme::SPACE_1)).children(
                SHAPES.into_iter().enumerate().map(|(index, shape)| {
                    let this = this.clone();
                    compact(("eq-shape-choice", index), shape_label(shape))
                        .variant(if shape == band.shape {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                shell.inspector.dials.eq_shape_menu = None;
                                if shape != band.shape {
                                    edit_band(shell, node, EqBandEdit::SetShape(id, shape), cx);
                                }
                                cx.notify();
                            })
                        })
                }),
            ));
        }
        if matches!(band.shape, EqShape::LowCut | EqShape::HighCut) {
            view = view.child(div().flex().flex_wrap().gap(px(theme::SPACE_1)).children(
                SLOPES.into_iter().enumerate().map(|(index, (slope, _))| {
                    let this = this.clone();
                    compact(("eq-slope", index), slope_label(slope))
                        .variant(if slope == band.slope {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Ghost
                        })
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                if slope != band.slope {
                                    edit_band(shell, node, EqBandEdit::SetSlope(id, slope), cx);
                                }
                            })
                        })
                }),
            ));
        }
        use BuiltinParameter::*;
        let mut dials = vec![Dial::Builtin(node, EqFrequency(id))];
        if band.gain_adjustable() {
            dials.push(Dial::Builtin(node, EqGain(id)));
        }
        if !matches!(band.shape, EqShape::LowCut | EqShape::HighCut) || band.slope != EqSlope::Db6 {
            dials.push(Dial::Builtin(node, EqQ(id)));
        }
        view = view.child(dial_bank(shell, &dials, cx));
    }
    view.into_any_element()
}

fn log_x(hz: f64) -> f64 {
    (hz / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln()
}
fn frequency(x: f64) -> f64 {
    MIN_HZ * (MAX_HZ / MIN_HZ).powf(x.clamp(0., 1.))
}

fn plot_area(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let inset = px(AXIS_INSET);
    Bounds {
        origin: bounds.origin + point(inset, inset),
        size: size(
            (bounds.size.width - inset * 2.).max(px(1.)),
            (bounds.size.height - inset - px(AXIS_FOOTER)).max(px(1.)),
        ),
    }
}

fn position(area: Bounds<Pixels>, hz: f64, db: f64) -> Point<Pixels> {
    let x = log_x(hz).clamp(0., 1.) as f32;
    let y = (0.5 - db.clamp(-DB_SPAN, DB_SPAN) / (2. * DB_SPAN)) as f32;
    area.origin + point(area.size.width * x, area.size.height * y)
}

fn band_gain(band: EqBand) -> f64 {
    if band.gain_adjustable() {
        band.gain_db
    } else {
        0.
    }
}

fn hit_band(
    settings: &EqSettings,
    area: Bounds<Pixels>,
    at: Point<Pixels>,
    selected: Option<u8>,
) -> Option<EqBand> {
    settings
        .bands
        .iter()
        .copied()
        .filter_map(|band| {
            let delta = position(area, band.frequency_hz, band_gain(band)) - at;
            let distance = f32::from(delta.x).hypot(f32::from(delta.y));
            (distance <= 10.).then_some((band, distance))
        })
        .min_by(|(a, da), (b, db)| {
            da.total_cmp(db)
                .then_with(|| (selected != Some(a.id)).cmp(&(selected != Some(b.id))))
        })
        .map(|(band, _)| band)
}

fn plot(
    this: Entity<StudioShell>,
    node: NodeId,
    settings: EqSettings,
    selected: Option<u8>,
    sample_rate: f64,
) -> impl IntoElement {
    let bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
    let paint_bounds = bounds.clone();
    let paint_settings = settings.clone();
    let wheel_settings = settings.clone();
    let down_bounds = bounds.clone();
    let move_bounds = bounds.clone();
    let release = {
        let this = this.clone();
        move |_: &gpui_kit::MouseUpEvent, _: &mut Window, cx: &mut App| {
            this.update(cx, |shell, _| {
                shell.inspector.dials.eq_drag = None;
            });
        }
    };
    div()
        .id("eq-editor")
        .relative()
        .w_full()
        .h(px(168.))
        .flex_none()
        .rounded(px(theme::RADIUS_MD))
        .overflow_hidden()
        .bg(theme::WINDOW_BG)
        .child(
            canvas(
                move |bounds, _, _| {
                    paint_bounds.set(bounds);
                    plot_area(bounds)
                },
                move |_, area, window, _| {
                    paint_plot(area, &paint_settings, selected, sample_rate, window)
                },
            )
            .size_full(),
        )
        .child(
            div()
                .absolute()
                .bottom(px(2.))
                .left(px(AXIS_INSET))
                .right(px(AXIS_INSET))
                .flex()
                .justify_between()
                .font_family(theme::FONT_MONO)
                .text_size(px(theme::TEXT_XS))
                .text_color(theme::TEXT_MUTED)
                .children(["20 Hz", "200", "2k", "20k"]),
        )
        .gpui_test_observe()
        .child(
            div()
                .id("eq-editor-input")
                .absolute()
                .inset_0()
                .on_mouse_down(MouseButton::Left, {
                    let this = this.clone();
                    move |event, _, cx| {
                        let area = plot_area(down_bounds.get());
                        this.update(cx, |shell, cx| {
                            if let Some(band) = hit_band(&settings, area, event.position, selected)
                            {
                                shell.inspector.dials.eq_selection = Some((node, band.id));
                                shell.inspector.dials.eq_drag = Some((node, band, event.position));
                                shell.inspector.dials.eq_shape_menu = None;
                                cx.notify();
                            } else if event.click_count == 2 {
                                let relative = event.position - area.origin;
                                let x = f64::from(relative.x / area.size.width);
                                let y = f64::from(relative.y / area.size.height);
                                add_band(
                                    shell,
                                    node,
                                    Some((
                                        frequency(x),
                                        (DB_SPAN * (1. - 2. * y)).clamp(-DB_SPAN, DB_SPAN),
                                    )),
                                    cx,
                                );
                            }
                        });
                        cx.stop_propagation();
                    }
                })
                .on_mouse_move({
                    let this = this.clone();
                    move |event, _, cx| {
                        if event.pressed_button != Some(MouseButton::Left) {
                            return;
                        }
                        this.update(cx, |shell, cx| {
                            let Some((owner, band, anchor)) = shell.inspector.dials.eq_drag else {
                                return;
                            };
                            if owner != node {
                                return;
                            }
                            let area = plot_area(move_bounds.get());
                            let delta = event.position - anchor;
                            let sensitivity = if event.modifiers.shift { 0.2 } else { 1. };
                            let fraction =
                                |value: Pixels, span: Pixels| f64::from(value / span) * sensitivity;
                            let frequency_hz = frequency(
                                log_x(band.frequency_hz) + fraction(delta.x, area.size.width),
                            );
                            let gain_db = band.gain_adjustable().then(|| {
                                (band.gain_db - 2. * DB_SPAN * fraction(delta.y, area.size.height))
                                    .clamp(-DB_SPAN, DB_SPAN)
                            });
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(GraphEdit::SetEqPoint {
                                    node,
                                    band: band.id,
                                    frequency_hz,
                                    gain_db,
                                }))
                            });
                        });
                    }
                })
                .on_mouse_up(MouseButton::Left, release.clone())
                .on_mouse_up_out(MouseButton::Left, release)
                .on_scroll_wheel(move |event, _, cx| {
                    let Some(band) = hit_band(
                        &wheel_settings,
                        plot_area(bounds.get()),
                        event.position,
                        selected,
                    ) else {
                        return;
                    };
                    if matches!(band.shape, EqShape::LowCut | EqShape::HighCut)
                        && band.slope == EqSlope::Db6
                    {
                        return;
                    }
                    let amount = match event.delta {
                        gpui_kit::ScrollDelta::Lines(lines) => lines.y,
                        gpui_kit::ScrollDelta::Pixels(delta) => f32::from(delta.y) / 60.,
                    };
                    this.update(cx, |shell, cx| {
                        shell.inspector.dials.eq_selection = Some((node, band.id));
                        shell.state.update(cx, |state, _| {
                            let q = state
                                .snapshot
                                .graph
                                .node(node)
                                .and_then(|entry| entry.builtin.eq())
                                .and_then(|settings| {
                                    settings.bands.iter().find(|latest| latest.id == band.id)
                                })
                                .map_or(band.q, |latest| latest.q);
                            state.dispatch(AppRequest::EditGraph(GraphEdit::SetBuiltinParameter {
                                node,
                                parameter: BuiltinParameter::EqQ(band.id),
                                value: (q * 1.12_f64.powf(f64::from(amount))).clamp(0.1, 20.),
                            }));
                        });
                        cx.notify();
                    });
                    cx.stop_propagation();
                })
                .gpui_test_observe(),
        )
}

fn paint_plot(
    area: Bounds<Pixels>,
    settings: &EqSettings,
    selected: Option<u8>,
    sample_rate: f64,
    window: &mut Window,
) {
    let mut stroke = |points: &[Point<Pixels>], width: f32, color: Hsla| {
        let mut path = gpui_kit::PathBuilder::stroke(px(width));
        if let Some((first, rest)) = points.split_first() {
            path.move_to(*first);
            for p in rest {
                path.line_to(*p);
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        }
    };
    for hz in [50., 100., 200., 500., 1_000., 2_000., 5_000., 10_000.] {
        stroke(
            &[position(area, hz, DB_SPAN), position(area, hz, -DB_SPAN)],
            1.,
            theme::HAIRLINE,
        );
    }
    for db in [-18., -12., -6., 0., 6., 12., 18.] {
        stroke(
            &[position(area, MIN_HZ, db), position(area, MAX_HZ, db)],
            1.,
            if db == 0. {
                theme::BORDER_STRONG
            } else {
                theme::HAIRLINE
            },
        );
    }
    let mut frequencies: Vec<_> = (0..=192)
        .map(|step| frequency(f64::from(step) / 192.))
        .collect();
    frequencies.extend(settings.bands.iter().map(|band| band.frequency_hz));
    frequencies.sort_by(f64::total_cmp);
    if let Some(band) = settings
        .bands
        .iter()
        .find(|band| Some(band.id) == selected && band.enabled)
    {
        let response: Vec<_> = frequencies
            .iter()
            .map(|&hz| position(area, hz, band.magnitude_db(sample_rate, hz)))
            .collect();
        stroke(&response, 1., theme::controls::FOCUS.opacity(0.85));
    }
    let aggregate: Vec<_> = frequencies
        .iter()
        .map(|&hz| position(area, hz, settings.magnitude_db(sample_rate, hz)))
        .collect();
    stroke(&aggregate, 2., theme::TEXT.opacity(0.9));
    for band in settings
        .bands
        .iter()
        .filter(|band| Some(band.id) != selected)
        .chain(
            settings
                .bands
                .iter()
                .filter(|band| Some(band.id) == selected),
        )
    {
        let active = Some(band.id) == selected;
        let radius = px(if active { DOT_RADIUS + 2. } else { DOT_RADIUS });
        let center = position(area, band.frequency_hz, band_gain(*band));
        window.paint_quad(
            fill(
                Bounds {
                    origin: center - point(radius, radius),
                    size: size(radius * 2., radius * 2.),
                },
                if !band.enabled {
                    theme::TEXT_FAINT
                } else if active {
                    theme::TEXT
                } else {
                    theme::TEXT_MUTED
                },
            )
            .corner_radii(radius),
        );
    }
}
