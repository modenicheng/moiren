//! Inspector editor for the candidate EQ. The engine owns the response math.
use super::*;
use crate::service::{AppRequest, BuiltinParameter, EqBandEdit, GraphEdit, SessionPhase};
use crate::ui::inspector::dials::{Dial, EqDrag, dial_bank};
#[cfg(test)]
use crate::ui::monitoring::SPECTRUM_FLOOR_DB;
use crate::ui::state::UiState;
use crate::ui::widgets::actions::ControlSize;
use crate::ui::widgets::fader::LabelShapes;
use crate::ui::widgets::layout::PopoverSurface;
use crate::ui::widgets::plot::{self, Domain, Plot, XAxis};
use crate::ui::widgets::segmented::{Segment, SegmentedControl};
use crate::ui::{ButtonVariant, theme};
use gpui_kit::{
    AnyElement, App, Bounds, CursorStyle, MouseButton, Pixels, Point, TextAlign, Window, canvas,
    fill, point, px, size,
};
use moiren_core::graph::NodeId;
use moiren_engine::processor::{Eq, EqBand, EqSettings, EqShape, EqSlope};

use super::graph_canvas::curves::{EQ_SPAN_DB as DB_SPAN, FREQUENCY_AXIS_HZ, eq_response};
pub(super) const MIN_HZ: f64 = FREQUENCY_AXIS_HZ.0;
pub(super) const MAX_HZ: f64 = FREQUENCY_AXIS_HZ.1;
const DOT_RADIUS: f32 = 6.;
const HIT_RADIUS: f32 = 14.;
const AXIS_INSET: f32 = 10.;
const AXIS_FOOTER: f32 = 17.;
/// The plate's resting height inside the inspector column.
const PLOT_HEIGHT: f32 = 168.;
/// The plate's height while the same editor is temporarily widened: the
/// column gets wider, the graph gets taller, and every coordinate rule,
/// interaction and paint path stays the same.
const EXPANDED_PLOT_HEIGHT: f32 = 280.;

/// Display-only vertical gain zoom for the EQ response plot. Band parameters
/// still span the full ±24 dB engine domain; narrower ranges give finer visual
/// resolution and drag precision for everyday ±3..±6 dB mixing moves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EqDbRange {
    Db6,
    #[default]
    Db12,
    Db24,
}

impl EqDbRange {
    pub(crate) const ALL: [Self; 3] = [Self::Db6, Self::Db12, Self::Db24];

    pub(crate) const fn span_db(self) -> f64 {
        match self {
            Self::Db6 => 6.,
            Self::Db12 => 12.,
            Self::Db24 => DB_SPAN,
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Db6 => "±6",
            Self::Db12 => "±12",
            Self::Db24 => "±24",
        }
    }

    pub(crate) const fn grid_lines(self) -> &'static [f64] {
        match self {
            Self::Db6 => &[-4.5, -3., -1.5, 0., 1.5, 3., 4.5],
            Self::Db12 => &[-9., -6., -3., 0., 3., 6., 9.],
            Self::Db24 => &[-18., -12., -6., 0., 6., 12., 18.],
        }
    }

    pub(crate) const fn major_ticks(self) -> [(f64, &'static str); 3] {
        match self {
            Self::Db6 => [(3., "+3"), (0., "0"), (-3., "-3")],
            Self::Db12 => [(6., "+6"), (0., "0"), (-6., "-6")],
            Self::Db24 => [(12., "+12"), (0., "0"), (-12., "-12")],
        }
    }
}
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
    shell.inspector.update(cx, |inspector, _| {
        inspector.dials.eq_selection = Some((node, id))
    });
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
    controls::button(id, label).size(ControlSize::Xs)
}

/// The plate height for one editor state. The resting height is the one this
/// editor has always had; only an explicit enlarge moves it.
pub(super) fn plot_height(expanded: bool) -> f32 {
    if expanded {
        EXPANDED_PLOT_HEIGHT
    } else {
        PLOT_HEIGHT
    }
}

/// The temporary-enlarge entry: the same section and the same plate, one
/// state over. The shell owns the widened column and the restore path; this
/// button only flips the node's flag, so nothing about the resting editor
/// changes.
fn expand_toggle(this: &Entity<StudioShell>, node: NodeId, expanded: bool) -> impl IntoElement {
    let this = this.clone();
    let (label, icon) = if expanded {
        (t!("Restore EQ view"), ActionIcon::Restore)
    } else {
        (t!("Expand EQ view"), ActionIcon::Maximize)
    };
    compact("eq-expand", label)
        .icon(icon)
        .icon_only()
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                shell.inspector.update(cx, |inspector, _| {
                    let open = inspector.dials.eq_expanded == Some(node);
                    inspector.dials.eq_expanded = (!open).then_some(node);
                });
                cx.notify();
            });
        })
}

pub(super) fn eq_section(
    node: NodeId,
    entry: &crate::service::GraphNodeState,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let Some(settings) = entry.builtin.eq() else {
        return div().into_any_element();
    };
    let this = cx.entity();
    let (selected, menu_open, expanded, db_range, plots) = {
        let inspector = shell.inspector.read(cx);
        (
            inspector.dials.eq_band(node, settings).copied(),
            inspector.dials.eq_shape_menu == Some(node),
            inspector.dials.eq_expanded == Some(node),
            inspector.dials.eq_db_range,
            inspector.plots.clone(),
        )
    };
    let mut range_control = SegmentedControl::new("eq-db-range").size(ControlSize::Xs);
    for choice in EqDbRange::ALL {
        let this = this.clone();
        range_control =
            range_control.segment(choice.label(), db_range == choice, move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    shell.inspector.update(cx, |inspector, _| {
                        inspector.dials.eq_db_range = choice;
                    });
                    cx.notify();
                });
            });
    }
    let header = div()
        .flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .id("eq-db-range-help")
                .child(range_control)
                .tooltip(|window, cx| {
                    component::tooltip::Tooltip::new(t!("EQ vertical gain range").into_owned())
                        .build(window, cx)
                }),
        )
        .child(expand_toggle(&this, node, expanded));

    let mut band_group = SegmentedControl::new("eq-bands")
        .size(ControlSize::Xs)
        .wrap(true);
    for band in &settings.bands {
        let id = band.id;
        let this = this.clone();
        band_group = band_group.item(
            Segment::new(
                (id + 1).to_string(),
                selected.is_some_and(|band| band.id == id),
                move |_, _, cx| {
                    this.update(cx, |shell, cx| {
                        shell.inspector.update(cx, |inspector, _| {
                            inspector.dials.eq_selection = Some((node, id));
                            inspector.dials.eq_shape_menu = None;
                        });
                        cx.notify();
                    })
                },
            )
            .id(("eq-band", usize::from(id)))
            .tooltip(format!(
                "{} · {:.1} Hz",
                shape_label(band.shape),
                band.frequency_hz
            )),
        );
    }
    let selector = div()
        .flex()
        .items_start()
        .gap(px(theme::SPACE_1))
        .child(div().flex_1().min_w_0().child(band_group))
        .child(
            compact("eq-add-band", t!("Add band"))
                .icon(ActionIcon::Plus)
                .icon_only()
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
        .child(header)
        .child(plot(
            this.clone(),
            node,
            settings.clone(),
            selected.map(|band| band.id),
            db_range,
            plots,
            plot_height(expanded),
        ))
        // The analyzer controls for the trace under the response: one row
        // shared by both editor sizes, wired by the spectrum surface.
        .child(super::spectrum_controls::view(shell, cx))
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
                                        shell.inspector.update(cx, |inspector, _| {
                                            inspector.dials.eq_shape_menu =
                                                (!menu_open).then_some(node);
                                        });
                                        cx.notify();
                                    })
                                }
                            }),
                    ),
                )
                .child(
                    compact("eq-toggle-band", toggle_label)
                        .icon(if band.enabled {
                            ActionIcon::Check
                        } else {
                            ActionIcon::VolumeOff
                        })
                        .icon_only()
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
                        .on_click({
                            let this = this.clone();
                            move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    shell.inspector.update(cx, |inspector, _| {
                                        inspector.dials.eq_shape_menu = None
                                    });
                                    edit_band(shell, node, EqBandEdit::Remove(id), cx);
                                })
                            }
                        }),
                ),
        );
        if menu_open {
            let mut menu = PopoverSurface::menu("eq-shape-menu").w_full();
            for (index, shape) in SHAPES.into_iter().enumerate() {
                let this = this.clone();
                menu = menu.child(
                    ActionButton::menu_item(
                        ("eq-shape-choice", index),
                        shape_label(shape),
                        Some(shape == band.shape),
                    )
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell
                                .inspector
                                .update(cx, |inspector, _| inspector.dials.eq_shape_menu = None);
                            if shape != band.shape {
                                edit_band(shell, node, EqBandEdit::SetShape(id, shape), cx);
                            }
                            cx.notify();
                        })
                    }),
                );
            }
            view = view.child(menu);
        }
        if matches!(band.shape, EqShape::LowCut | EqShape::HighCut) {
            let mut slopes = SegmentedControl::new("eq-slopes")
                .size(ControlSize::Xs)
                .wrap(true);
            for (index, (slope, _)) in SLOPES.into_iter().enumerate() {
                let this = this.clone();
                slopes = slopes.item(
                    Segment::new(slope_label(slope), slope == band.slope, move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            if slope != band.slope {
                                edit_band(shell, node, EqBandEdit::SetSlope(id, slope), cx);
                            }
                        })
                    })
                    .id(("eq-slope", index)),
                );
            }
            view = view.child(slopes);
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

pub(super) fn log_x(hz: f64) -> f64 {
    (hz / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln()
}
pub(super) fn frequency(x: f64) -> f64 {
    MIN_HZ * (MAX_HZ / MIN_HZ).powf(x.clamp(0., 1.))
}

fn eq_wheel_amount(delta: gpui_kit::ScrollDelta, modifiers: &Modifiers) -> Option<f32> {
    if modifiers.shift {
        return None;
    }
    match delta {
        gpui_kit::ScrollDelta::Lines(lines) => {
            moiren_ui_kit::widgets::scroll_step::line_notches(&lines, Axis::Vertical)
        }
        gpui_kit::ScrollDelta::Pixels(delta) => {
            let step = f32::from(delta.y) / 60.;
            (step != 0.).then_some(step)
        }
    }
}

pub(super) fn plot_area(bounds: Bounds<Pixels>) -> Bounds<Pixels> {
    let inset = px(AXIS_INSET);
    Bounds {
        origin: bounds.origin + point(inset, inset),
        size: size(
            (bounds.size.width - inset * 2.).max(px(1.)),
            (bounds.size.height - inset - px(AXIS_FOOTER)).max(px(1.)),
        ),
    }
}

/// The frequency axis labels under a plot plate, shared by the EQ editor and
/// the spectrum inspector so the two axes cannot drift apart. The ticks are
/// the same decade grid the rules draw: each label is centered on its line,
/// the end labels clamp to the plate instead of hanging half a glyph
/// outside it.
pub(super) fn paint_frequency_axis_ticks(
    area: Bounds<Pixels>,
    labels: &mut LabelShapes,
    window: &mut Window,
    cx: &mut App,
) {
    let size = theme::TEXT_XS;
    let tick_top = area.origin.y + area.size.height + px(3.);
    let x_of = |hz: f64| area.origin.x + area.size.width * log_x(hz) as f32;
    labels.paint_text(
        "20 Hz",
        point(x_of(MIN_HZ), tick_top),
        size,
        TextAlign::Left,
        None,
        window,
        cx,
    );
    for (text, hz) in [("200", 200.), ("2k", 2_000.)] {
        let x = x_of(hz);
        labels.paint_text(
            text,
            point(x - px(30.), tick_top),
            size,
            TextAlign::Center,
            Some(px(60.)),
            window,
            cx,
        );
    }
    let right = x_of(MAX_HZ);
    labels.paint_text(
        "20k",
        point(area.origin.x, tick_top),
        size,
        TextAlign::Right,
        Some(right - area.origin.x),
        window,
        cx,
    );
}

fn position(area: Bounds<Pixels>, hz: f64, db: f64, span_db: f64) -> Point<Pixels> {
    let x = log_x(hz).clamp(0., 1.) as f32;
    let y = (0.5 - db.clamp(-span_db, span_db) / (2. * span_db)) as f32;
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
    span_db: f64,
) -> Option<EqBand> {
    settings
        .bands
        .iter()
        .copied()
        .filter_map(|band| {
            let delta = position(area, band.frequency_hz, band_gain(band), span_db) - at;
            let distance = f32::from(delta.x).hypot(f32::from(delta.y));
            (distance <= HIT_RADIUS).then_some((band, distance))
        })
        .min_by(|(a, da), (b, db)| {
            da.total_cmp(db)
                .then_with(|| (selected != Some(a.id)).cmp(&(selected != Some(b.id))))
        })
        .map(|(band, _)| band)
}

pub(super) fn format_freq_hz(hz: f64) -> String {
    if hz >= 1_000. {
        format!("{:.2} kHz", hz / 1_000.)
    } else if hz >= 100. {
        format!("{hz:.0} Hz")
    } else {
        format!("{hz:.1} Hz")
    }
}

/// Nearest 12-TET pitch name for a positive frequency (`A4 = 440 Hz`), e.g.
/// `"A4"` or `"C#3"`. Returns `None` for non-positive or non-finite inputs.
pub(super) fn nearest_note_name(hz: f64) -> Option<String> {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    if !hz.is_finite() || hz <= 0. {
        return None;
    }
    let midi = (69. + 12. * (hz / 440.).log2()).round() as i32;
    let name = NAMES[midi.rem_euclid(12) as usize];
    let octave = midi.div_euclid(12) - 1;
    Some(format!("{name}{octave}"))
}

pub(super) fn format_freq_with_note(hz: f64) -> String {
    match nearest_note_name(hz) {
        Some(note) => format!("{} ({note})", format_freq_hz(hz)),
        None => format_freq_hz(hz),
    }
}

fn format_freq_compact(hz: f64) -> String {
    if hz >= 1_000. {
        format!("{:.2}k", hz / 1_000.)
    } else if hz >= 100. {
        format!("{hz:.0}Hz")
    } else {
        format!("{hz:.1}Hz")
    }
}

fn band_readout(band: EqBand) -> String {
    let idx = band.id + 1;
    let freq = format_freq_compact(band.frequency_hz);
    if band.gain_adjustable() {
        format!("#{idx} {freq} {:+.1}dB Q{:.1}", band.gain_db, band.q)
    } else if matches!(band.shape, EqShape::LowCut | EqShape::HighCut) && band.slope == EqSlope::Db6
    {
        format!("#{idx} {freq} {}", slope_label(band.slope))
    } else {
        format!("#{idx} {freq} Q{:.1}", band.q)
    }
}

fn cursor_readout(area: Bounds<Pixels>, at: Point<Pixels>, span_db: f64) -> Option<String> {
    if !area.contains(&at) {
        return None;
    }
    let relative = at - area.origin;
    let x = f64::from(relative.x / area.size.width);
    let y = f64::from(relative.y / area.size.height);
    let hz = frequency(x);
    let db = (span_db * (1. - 2. * y)).clamp(-span_db, span_db);
    Some(format!("{} · {db:+.1} dB", format_freq_with_note(hz)))
}

fn plot(
    this: Entity<StudioShell>,
    node: NodeId,
    settings: EqSettings,
    selected: Option<u8>,
    db_range: EqDbRange,
    plots: InspectorPlotFrame,
    height: f32,
) -> impl IntoElement {
    let span_db = db_range.span_db();
    let bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
    let canvas_bounds = bounds.clone();
    let wheel_settings = settings.clone();
    let down_bounds = bounds.clone();
    let move_bounds = bounds.clone();
    let geometry = plots;
    let release = {
        let this = this.clone();
        move |_: &gpui_kit::MouseUpEvent, _: &mut Window, cx: &mut App| {
            this.update(cx, |shell, cx| {
                shell
                    .inspector
                    .update(cx, |inspector, _| inspector.dials.eq_drag = None);
            });
        }
    };
    div()
        .id("eq-editor")
        .relative()
        .w_full()
        // The section's width follows the column; only the height is the
        // editor's own choice. Enlarging it must not move a single
        // coordinate rule: `plot_area`/`position` derive everything from the
        // plate bounds, so the same interactions paint where they hit.
        .h(px(height))
        .flex_none()
        .rounded(px(theme::RADIUS_MD))
        .overflow_hidden()
        .bg(theme::surface::CANVAS)
        .child(
            // Painting belongs to the sidebar's plot layer: the cached panel
            // freezes per-frame paint, and the live analyzer trace must move.
            // This canvas only publishes the plate the layer paints into.
            canvas(
                move |plate, window, _| {
                    canvas_bounds.set(plate);
                    geometry.update(|plots| plots.register(node, plate, window.content_mask()));
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
        .gpui_test_observe()
        .child(
            div()
                .id("eq-editor-input")
                .absolute()
                .inset_0()
                .cursor(CursorStyle::Crosshair)
                .on_hover({
                    let this = this.clone();
                    move |hovered, window, cx| {
                        if !hovered {
                            this.update(cx, |shell, cx| {
                                shell.inspector.update(cx, |inspector, _| {
                                    if inspector
                                        .dials
                                        .eq_hover
                                        .is_some_and(|(owner, _)| owner == node)
                                    {
                                        inspector.dials.eq_hover = None;
                                    }
                                });
                            });
                            window.refresh();
                        }
                    }
                })
                .on_mouse_down(MouseButton::Left, {
                    let this = this.clone();
                    move |event, _, cx| {
                        let area = plot_area(down_bounds.get());
                        this.update(cx, |shell, cx| {
                            if let Some(band) =
                                hit_band(&settings, area, event.position, selected, span_db)
                            {
                                shell.inspector.update(cx, |inspector, _| {
                                    inspector.dials.eq_selection = Some((node, band.id));
                                    inspector.dials.eq_shape_menu = None;
                                });
                                if event.modifiers.alt {
                                    edit_band(shell, node, EqBandEdit::Toggle(band.id), cx);
                                } else if event.click_count >= 2 && band.gain_adjustable() {
                                    shell.inspector.update(cx, |inspector, _| {
                                        inspector.dials.eq_drag = None;
                                    });
                                    shell.state.update(cx, |state, _| {
                                        state.dispatch(AppRequest::EditGraph(
                                            GraphEdit::SetEqPoint {
                                                node,
                                                band: band.id,
                                                frequency_hz: band.frequency_hz,
                                                gain_db: Some(0.),
                                            },
                                        ));
                                    });
                                    cx.notify();
                                } else {
                                    shell.inspector.update(cx, |inspector, _| {
                                        inspector.dials.eq_drag = Some(EqDrag {
                                            node,
                                            band: band.id,
                                            gain_adjustable: band.gain_adjustable(),
                                            frequency_hz: band.frequency_hz,
                                            gain_db: band.gain_db,
                                            last_pos: event.position,
                                        });
                                    });
                                    cx.notify();
                                }
                            } else if event.click_count == 2 {
                                let relative = event.position - area.origin;
                                let x = f64::from(relative.x / area.size.width);
                                let y = f64::from(relative.y / area.size.height);
                                add_band(
                                    shell,
                                    node,
                                    Some((
                                        frequency(x),
                                        (span_db * (1. - 2. * y)).clamp(-span_db, span_db),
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
                    move |event, window, cx| {
                        this.update(cx, |shell, cx| {
                            let area = plot_area(move_bounds.get());
                            let edit = shell.inspector.update(cx, |inspector, _| {
                                inspector.dials.eq_hover = Some((node, event.position));
                                if event.pressed_button != Some(MouseButton::Left) {
                                    return None;
                                }
                                let mut drag = inspector.dials.eq_drag?;
                                if drag.node != node {
                                    return None;
                                }
                                let delta = event.position - drag.last_pos;
                                let sensitivity = if event.modifiers.shift { 0.2 } else { 1. };
                                let fraction = |value: Pixels, span: Pixels| {
                                    f64::from(value / span) * sensitivity
                                };
                                let prev_freq = drag.frequency_hz;
                                let prev_gain = drag.gain_db;
                                drag.last_pos = event.position;
                                drag.frequency_hz = frequency(
                                    log_x(drag.frequency_hz) + fraction(delta.x, area.size.width),
                                );
                                let gain_db = drag.gain_adjustable.then(|| {
                                    drag.gain_db = (drag.gain_db
                                        - 2. * span_db * fraction(delta.y, area.size.height))
                                    .clamp(-DB_SPAN, DB_SPAN);
                                    drag.gain_db
                                });
                                inspector.dials.eq_drag = Some(drag);
                                let freq_changed = (drag.frequency_hz - prev_freq).abs() > 1e-6;
                                let gain_changed =
                                    gain_db.is_some_and(|g| (g - prev_gain).abs() > 1e-6);
                                (freq_changed || gain_changed).then_some(GraphEdit::SetEqPoint {
                                    node,
                                    band: drag.band,
                                    frequency_hz: drag.frequency_hz,
                                    gain_db,
                                })
                            });
                            if let Some(edit) = edit {
                                shell.state.update(cx, |state, _| {
                                    state.dispatch(AppRequest::EditGraph(edit))
                                });
                            }
                        });
                        window.refresh();
                    }
                })
                .on_mouse_up(MouseButton::Left, release.clone())
                .on_mouse_up_out(MouseButton::Left, release)
                .on_scroll_wheel(move |event, _, cx| {
                    let Some(amount) = eq_wheel_amount(event.delta, &event.modifiers) else {
                        return;
                    };
                    let band = hit_band(
                        &wheel_settings,
                        plot_area(bounds.get()),
                        event.position,
                        selected,
                        span_db,
                    )
                    .or_else(|| {
                        selected.and_then(|id| {
                            wheel_settings.bands.iter().find(|b| b.id == id).copied()
                        })
                    });
                    let Some(band) = band else {
                        return;
                    };
                    if matches!(band.shape, EqShape::LowCut | EqShape::HighCut)
                        && band.slope == EqSlope::Db6
                    {
                        return;
                    }
                    this.update(cx, |shell, cx| {
                        shell.inspector.update(cx, |inspector, _| {
                            inspector.dials.eq_selection = Some((node, band.id))
                        });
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

/// The response polyline cache: the EQ response changes only when the
/// candidate bands, the processing rate, or the selection changes, so
/// a display-rate paint must not rebuild every band's biquad coefficients for
/// every frequency each frame.
#[derive(Default)]
pub(super) struct EqResponseCache {
    key: Option<EqResponseKey>,
    aggregate: Vec<(f64, f64)>,
    band: Vec<(f64, f64)>,
}

struct EqResponseKey {
    node: NodeId,
    settings: EqSettings,
    sample_rate: f64,
    selected: Option<u8>,
}

impl EqResponseCache {
    fn sync(
        &mut self,
        node: NodeId,
        settings: &EqSettings,
        sample_rate: f64,
        selected: Option<u8>,
    ) {
        let fresh = self.key.as_ref().is_some_and(|key| {
            key.node == node
                && key.sample_rate == sample_rate
                && key.selected == selected
                && key.settings == *settings
        });
        if fresh {
            return;
        }
        self.aggregate = eq_response(settings, sample_rate);
        self.band.clear();
        if let Some(band) = settings
            .bands
            .iter()
            .find(|band| Some(band.id) == selected && band.enabled)
        {
            self.band.extend(
                self.aggregate
                    .iter()
                    .map(|&(hz, _)| (hz, band.magnitude_db(sample_rate, hz))),
            );
        }
        self.key = Some(EqResponseKey {
            node,
            settings: settings.clone(),
            sample_rate,
            selected,
        });
    }
}

pub(super) fn spectrum_status_text(
    phase: SessionPhase,
    status: crate::ui::monitoring::MeterStatus,
) -> String {
    if phase != SessionPhase::Running {
        return t!("Stopped").to_string();
    }
    status.text()
}

fn eq_spectrum_status(state: &UiState, node: NodeId) -> String {
    spectrum_status_text(state.snapshot.phase, state.node_spectra.status(node))
}

pub(super) struct EqInteraction {
    pub(super) selection: Option<(NodeId, u8)>,
    pub(super) hover: Option<Point<Pixels>>,
    pub(super) drag: Option<EqDrag>,
    pub(super) db_range: EqDbRange,
}

pub(super) struct EqOverlay {
    pub(super) status: Option<String>,
    pub(super) readout: Option<String>,
    pub(super) badges: Vec<(Point<Pixels>, u8)>,
    pub(super) db_range: EqDbRange,
}

/// Paint one EQ plate: the shared logarithmic grid, the Eq node's real
/// post-strip spectrum and its max-hold line under it, then the response and
/// the band points. The two vertical scales stay distinct: the analyzer trace
/// is dBFS down to the shared spectrum floor, the response is band gain in dB
/// around unity.
pub(super) fn paint_eq_plot(
    bounds: Bounds<Pixels>,
    node: NodeId,
    state: &UiState,
    interaction: EqInteraction,
    response: &mut EqResponseCache,
    window: &mut Window,
) -> Option<EqOverlay> {
    let EqInteraction {
        selection,
        hover,
        drag,
        db_range,
    } = interaction;
    let span_db = db_range.span_db();
    let dragging = drag.map(|d| d.band);
    let area = plot_area(bounds);
    let plot = Plot::new(area)?;
    let settings = state
        .snapshot
        .graph
        .node(node)
        .and_then(|entry| entry.builtin.eq())?;
    let sample_rate = state.snapshot.audio_settings.processing.sample_rate as f64;
    let selected = selection
        .filter(|(owner, _)| *owner == node)
        .and_then(|(_, id)| settings.bands.iter().find(|band| band.id == id))
        .or_else(|| settings.bands.first())
        .map(|band| band.id);
    let hovered_band = hover.and_then(|at| hit_band(settings, area, at, selected, span_db));
    let spectrum = state.node_spectra.curve(node);
    let status = spectrum.is_none().then(|| eq_spectrum_status(state, node));
    let readout = drag
        .and_then(|d| {
            let mut band = settings.bands.iter().find(|b| b.id == d.band).copied()?;
            band.frequency_hz = d.frequency_hz;
            if d.gain_adjustable {
                band.gain_db = d.gain_db;
            }
            Some(band)
        })
        .or(hovered_band)
        .map(band_readout)
        .or_else(|| hover.and_then(|at| cursor_readout(area, at, span_db)));
    response.sync(node, settings, sample_rate, selected);
    let response_domain = Domain::new(XAxis::Log, (MIN_HZ, MAX_HZ), (-span_db, span_db));
    let stroke = 1.0_f32;
    let mut badges = Vec::with_capacity(settings.bands.len());
    plot::clip(&plot, window, |window| {
        plot::frequency_grid(&plot, (MIN_HZ, MAX_HZ), stroke, window);
        for &db in db_range.grid_lines() {
            plot::hline(
                &plot,
                plot.y_of(db, -span_db, span_db),
                if db == 0. {
                    theme::border::STRONG
                } else {
                    theme::border::HAIRLINE
                },
                stroke,
                window,
            );
        }
        if let Some(at) = hover
            && dragging.is_none()
            && area.contains(&at)
        {
            plot::vline(
                &plot,
                f32::from(at.x),
                theme::border::STRONG.opacity(0.45),
                stroke,
                window,
            );
            plot::hline(
                &plot,
                f32::from(at.y),
                theme::border::STRONG.opacity(0.45),
                stroke,
                window,
            );
        }
        if let Some(spectrum) = spectrum {
            plot::spectrum(
                &plot,
                (MIN_HZ, MAX_HZ),
                spectrum,
                theme::signal::INPUT,
                1.,
                window,
            );
        }
        // The selected band first (with soft fill to unity), then the aggregate
        // response over it: the summed curve is what the cascade actually does.
        if !response.band.is_empty() {
            plot::curve_fill(
                &plot,
                response.band.iter().copied(),
                response_domain,
                0.,
                theme::halo(theme::signal::ACTIVE),
                window,
            );
            plot::curve(
                &plot,
                response.band.iter().copied(),
                response_domain,
                theme::signal::ACTIVE.opacity(0.85),
                1.25,
                window,
            );
        }
        plot::curve(
            &plot,
            response.aggregate.iter().copied(),
            response_domain,
            theme::fg::PRIMARY.opacity(0.9),
            plot::curve_width(1.0),
            window,
        );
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
            let emphasized =
                dragging == Some(band.id) || hovered_band.is_some_and(|h| h.id == band.id);
            let radius = if active { DOT_RADIUS + 1.5 } else { DOT_RADIUS };
            let center = position(area, band.frequency_hz, band_gain(*band), span_db);
            badges.push((center, band.id));
            if emphasized || active {
                let halo_r = radius + if emphasized { 4.5 } else { 2.5 };
                window.paint_quad(
                    fill(
                        Bounds {
                            origin: center - point(px(halo_r), px(halo_r)),
                            size: size(px(halo_r * 2.), px(halo_r * 2.)),
                        },
                        theme::halo(theme::signal::ACTIVE),
                    )
                    .corner_radii(px(halo_r)),
                );
            }
            window.paint_quad(
                fill(
                    Bounds {
                        origin: center - point(px(radius), px(radius)),
                        size: size(px(radius * 2.), px(radius * 2.)),
                    },
                    if !band.enabled {
                        theme::fg::MUTED
                    } else if active || emphasized {
                        theme::signal::ACTIVE
                    } else {
                        theme::fg::SECONDARY
                    },
                )
                .corner_radii(px(radius)),
            );
            // Crisp center dot so the handle reads as a precision point.
            let core_r = 2.0_f32;
            window.paint_quad(
                fill(
                    Bounds {
                        origin: center - point(px(core_r), px(core_r)),
                        size: size(px(core_r * 2.), px(core_r * 2.)),
                    },
                    theme::surface::CANVAS,
                )
                .corner_radii(px(core_r)),
            );
        }
    });
    Some(EqOverlay {
        status,
        readout,
        badges,
        db_range,
    })
}

/// The plot's scale furniture: the response is dB of band gain, the analyzer
/// trace is dBFS, the frequency ticks sit on their own grid lines, and a
/// missing trace says why instead of drawing a flat line. Painted at display
/// rate through the shared label cache.
pub(super) fn paint_eq_captions(
    bounds: Bounds<Pixels>,
    labels: &mut LabelShapes,
    overlay: Option<&EqOverlay>,
    window: &mut Window,
    cx: &mut App,
) {
    let area = plot_area(bounds);
    let size = theme::TEXT_XS;
    let top = area.origin.y + px(2.);
    let has_readout = overlay.and_then(|o| o.readout.as_ref()).is_some();
    if !has_readout {
        labels.paint_text(
            "dB",
            point(area.origin.x + px(3.), top),
            size,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        labels.paint_text(
            "dBFS",
            point(area.origin.x, top),
            size,
            TextAlign::Right,
            Some(area.size.width - px(3.)),
            window,
            cx,
        );
    }
    paint_frequency_axis_ticks(area, labels, window, cx);
    if let Some(overlay) = overlay {
        let span_db = overlay.db_range.span_db();
        if let Some(plot) = Plot::new(area) {
            for (db, tick) in overlay.db_range.major_ticks() {
                let y = px(plot.y_of(db, -span_db, span_db) - size - 2.);
                labels.paint_text(
                    tick,
                    point(area.origin.x + px(3.), y),
                    size,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
        for &(center, id) in &overlay.badges {
            let label = (id + 1).to_string();
            let above_y = center.y - px(DOT_RADIUS + size + 4.);
            let y = if above_y < area.origin.y + px(size + 2.) {
                center.y + px(DOT_RADIUS + 3.)
            } else {
                above_y
            };
            labels.paint_text(
                &label,
                point(center.x - px(12.), y),
                size,
                TextAlign::Center,
                Some(px(24.)),
                window,
                cx,
            );
        }
        if let Some(readout) = &overlay.readout {
            labels.paint_text(
                readout,
                point(area.origin.x, top),
                size,
                TextAlign::Center,
                Some(area.size.width),
                window,
                cx,
            );
        } else if let Some(status) = &overlay.status {
            // Above the response's unity line, where a resting EQ curve is not:
            // the status must not read as a trace.
            labels.paint_text(
                status,
                point(area.origin.x, area.origin.y + px(size + 6.)),
                size,
                TextAlign::Center,
                Some(area.size.width),
                window,
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: the pages prelude re-exports gpui's test macro, so
    // the plain `#[test]` below would expand into itself. Import the units
    // under test by name.
    use super::{
        DB_SPAN, EXPANDED_PLOT_HEIGHT, EqDbRange, MAX_HZ, MIN_HZ, PLOT_HEIGHT, SPECTRUM_FLOOR_DB,
        frequency, log_x, plot_area, plot_height, position, spectrum_status_text,
    };
    use crate::service::SessionPhase;
    use crate::ui::monitoring::MeterStatus;
    use gpui_kit::{Bounds, Pixels, point, px, size};
    use moiren_i18n::t;

    fn plate() -> Bounds<Pixels> {
        plot_area(Bounds::new(
            point(px(0.), px(0.)),
            size(px(280.), px(PLOT_HEIGHT)),
        ))
    }

    #[test]
    fn enlarging_the_editor_leaves_the_resting_plate_alone() {
        // The resting editor is the one this section always had; the enlarged
        // state is opt-in, taller, and the only thing that moves. Bit
        // comparison keeps the assertion exact without a float `==`.
        assert_eq!(plot_height(false).to_bits(), PLOT_HEIGHT.to_bits());
        assert_eq!(PLOT_HEIGHT.to_bits(), 168_f32.to_bits());
        assert_eq!(plot_height(true).to_bits(), EXPANDED_PLOT_HEIGHT.to_bits());
        assert!(plot_height(true).to_bits() > plot_height(false).to_bits());
    }

    #[test]
    fn the_enlarged_plate_keeps_the_same_coordinate_mapping() {
        // Same rules, bigger box: the log span still starts at the left edge,
        // the response still spans ±24 dB over the plate's full height, and a
        // hit at a band's projected center still lands on that band.
        let area = plot_area(Bounds::new(
            point(px(0.), px(0.)),
            size(px(720.), px(EXPANDED_PLOT_HEIGHT)),
        ));
        let left = position(area, MIN_HZ, 0., DB_SPAN);
        let right = position(area, MAX_HZ, 0., DB_SPAN);
        assert!((f32::from(right.x) - f32::from(left.x) - f32::from(area.size.width)).abs() < 1e-3);
        assert!(
            (f32::from(position(area, 1_000., DB_SPAN, DB_SPAN).y) - f32::from(area.origin.y))
                .abs()
                < 1e-3
        );
        assert!(
            (f32::from(position(area, 1_000., -DB_SPAN, DB_SPAN).y)
                - f32::from(area.origin.y + area.size.height))
            .abs()
                < 1e-3
        );
        assert!(
            (f32::from(position(area, 1_000., 0., DB_SPAN).y)
                - f32::from(area.origin.y + area.size.height * 0.5))
            .abs()
                < 1e-3
        );
        let mut settings = super::EqSettings::default();
        settings.bands[0].frequency_hz = 1_000.;
        settings.bands[0].gain_db = 6.;
        let center = position(area, 1_000., 6., DB_SPAN);
        assert_eq!(
            super::hit_band(&settings, area, center, None, DB_SPAN).map(|band| band.id),
            Some(settings.bands[0].id)
        );
    }

    #[test]
    fn the_frequency_axis_is_logarithmic_across_the_shared_span() {
        let area = plate();
        assert_eq!(log_x(MIN_HZ), 0.);
        assert_eq!(log_x(MAX_HZ), 1.);
        assert!((frequency(log_x(440.)) - 440.).abs() < 1e-9);
        // Two of three decades from 20 Hz to 20 kHz: 2 kHz sits two thirds in.
        assert!((log_x(2_000.) - 2. / 3.).abs() < 1e-12);
        let left = position(area, MIN_HZ, 0., DB_SPAN);
        let right = position(area, MAX_HZ, 0., DB_SPAN);
        assert!((f32::from(right.x) - f32::from(left.x) - f32::from(area.size.width)).abs() < 1e-3);
    }

    #[test]
    fn the_spectrum_and_response_keep_their_own_vertical_scales() {
        let area = plate();
        // Response: +24 dB at the top, −24 dB at the bottom, unity centered.
        assert!(
            (f32::from(position(area, 1_000., DB_SPAN, DB_SPAN).y) - f32::from(area.origin.y))
                .abs()
                < 1e-3
        );
        assert!(
            (f32::from(position(area, 1_000., -DB_SPAN, DB_SPAN).y)
                - f32::from(area.origin.y + area.size.height))
            .abs()
                < 1e-3
        );
        assert!(
            (f32::from(position(area, 1_000., 0., DB_SPAN).y)
                - f32::from(area.origin.y + area.size.height * 0.5))
            .abs()
                < 1e-3
        );
        // Spectrum: 0 dBFS at the top, the shared floor at the bottom, so the
        // same pixel never claims the same value on both scales.
        let plot = super::Plot::new(area).expect("a non-empty plate");
        assert_eq!(plot.y_of(0., f64::from(SPECTRUM_FLOOR_DB), 0.), plot.top());
        assert_eq!(
            plot.y_of(
                f64::from(SPECTRUM_FLOOR_DB),
                f64::from(SPECTRUM_FLOOR_DB),
                0.
            ),
            plot.top() + plot.height()
        );
    }

    #[test]
    fn a_stopped_session_reports_stopped_not_a_missing_window() {
        assert_eq!(
            spectrum_status_text(SessionPhase::Idle, MeterStatus::Waiting),
            t!("Stopped").to_string()
        );
        assert_eq!(
            spectrum_status_text(SessionPhase::Running, MeterStatus::NoPublisher),
            MeterStatus::NoPublisher.text()
        );
    }

    #[test]
    fn response_sampling_covers_the_axis_and_band_centers() {
        // The response polyline must sample both axis ends and every band
        // center, so a narrow peak is painted where the band actually is.
        let mut settings = super::EqSettings::default();
        settings.bands[0].frequency_hz = 441.5;
        settings.bands[0].gain_db = 12.;
        settings.bands[0].q = 20.;
        let points = super::eq_response(&settings, 48_000.);
        assert!(
            points
                .iter()
                .any(|&(hz, db)| hz == 441.5 && (db - 12.).abs() < 1e-6)
        );
        let swept: Vec<_> = points.into_iter().map(|p| p.0).collect();
        assert_eq!(swept.first().copied(), Some(MIN_HZ));
        assert!((swept.last().copied().unwrap() - MAX_HZ).abs() < 1e-9);
        assert!(swept.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn readouts_format_frequency_band_and_cursor() {
        assert_eq!(super::format_freq_hz(80.5), "80.5 Hz");
        assert_eq!(super::format_freq_hz(440.), "440 Hz");
        assert_eq!(super::format_freq_hz(1_250.), "1.25 kHz");
        let band = super::EqBand {
            id: 0,
            frequency_hz: 1_000.,
            gain_db: 3.5,
            q: 1.4,
            ..Default::default()
        };
        assert_eq!(super::band_readout(band), "#1 1.00k +3.5dB Q1.4");
        let area = plate();
        let mid = area.center();
        let text = super::cursor_readout(area, mid, EqDbRange::Db12.span_db())
            .expect("center is inside plot");
        assert!(text.contains("Hz"));
        assert!(text.contains("dB"));
        assert_eq!(super::nearest_note_name(440.).as_deref(), Some("A4"));
        assert_eq!(super::nearest_note_name(261.63).as_deref(), Some("C4"));
        assert_eq!(super::nearest_note_name(0.), None);
    }

    #[test]
    fn eq_wheel_normalizes_lines_ignores_shift_and_skips_zero() {
        let plain = gpui_kit::Modifiers::default();
        let shift = gpui_kit::Modifiers {
            shift: true,
            ..gpui_kit::Modifiers::default()
        };
        assert_eq!(
            super::eq_wheel_amount(gpui_kit::ScrollDelta::Lines(point(0., 3.)), &plain),
            Some(1.)
        );
        assert_eq!(
            super::eq_wheel_amount(gpui_kit::ScrollDelta::Lines(point(0., -3.)), &plain),
            Some(-1.)
        );
        assert_eq!(
            super::eq_wheel_amount(gpui_kit::ScrollDelta::Lines(point(0., 0.)), &plain),
            None
        );
        assert_eq!(
            super::eq_wheel_amount(gpui_kit::ScrollDelta::Pixels(point(px(0.), px(0.))), &plain),
            None
        );
        assert_eq!(
            super::eq_wheel_amount(gpui_kit::ScrollDelta::Lines(point(0., 3.)), &shift),
            None
        );
    }

    #[test]
    fn eq_db_range_scales_vertical_mapping_and_clamps_out_of_range_handles() {
        let area = plate();
        assert_eq!(EqDbRange::default(), EqDbRange::Db12);
        let span6 = EqDbRange::Db6.span_db();
        let span12 = EqDbRange::Db12.span_db();
        // +6 dB sits at the top edge under ±6 dB, and a quarter down under ±12 dB.
        assert!(
            (f32::from(position(area, 1_000., 6., span6).y) - f32::from(area.origin.y)).abs()
                < 1e-3
        );
        assert!(
            (f32::from(position(area, 1_000., 6., span12).y)
                - f32::from(area.origin.y + area.size.height * 0.25))
            .abs()
                < 1e-3
        );
        // A band above the current zoom stays clamped on the top edge so it remains clickable.
        assert!(
            (f32::from(position(area, 1_000., 18., span6).y) - f32::from(area.origin.y)).abs()
                < 1e-3
        );
    }
}
