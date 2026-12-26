//! Inspector headline spectrum plot for `SpectrumAnalyzer` nodes with a
//! hover frequency / pitch / dBFS probe. Live traces paint on the inspector's
//! hot plot layer so cached panels never rebuild at frame rate.

use super::eq_editor::{
    MAX_HZ, MIN_HZ, format_freq_with_note, frequency, log_x, plot_area, plot_height,
    spectrum_status_text,
};
use super::*;
use crate::ui::monitoring::{SPECTRUM_FLOOR_DB, SpectrumCurve};
use crate::ui::state::UiState;
use crate::ui::theme::controls::Density;
use crate::ui::widgets::fader::LabelShapes;
use crate::ui::widgets::plot::{self, Plot};
use gpui_kit::{
    AnyElement, App, Bounds, CursorStyle, Pixels, Point, TextAlign, Window, canvas, fill, point,
    px, size,
};
use moiren_core::graph::NodeId;
use moiren_engine::spectrum::SpectrumSettings;

const DBFS_GRID_LINES: [f64; 4] = [-20., -40., -60., -80.];
const DBFS_TICKS: [(f64, &str); 4] = [(-20., "-20"), (-40., "-40"), (-60., "-60"), (-80., "-80")];
const PROBE_DOT_RADIUS: f32 = 4.;

fn expand_toggle(this: &Entity<StudioShell>, node: NodeId, expanded: bool) -> impl IntoElement {
    let this = this.clone();
    let (label, icon) = if expanded {
        (t!("Restore spectrum view"), ActionIcon::Restore)
    } else {
        (t!("Expand spectrum view"), ActionIcon::Maximize)
    };
    controls::button("spectrum-expand", label)
        .density(Density::Compact)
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

pub(super) fn spectrum_section(
    node: NodeId,
    entry: &crate::service::GraphNodeState,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let this = cx.entity();
    let (expanded, plots) = {
        let inspector = shell.inspector.read(cx);
        (
            inspector.dials.eq_expanded == Some(node),
            inspector.plots.clone(),
        )
    };
    let height = plot_height(expanded);
    let plot_plate = div()
        .id("spectrum-inspector-plot")
        .relative()
        .w_full()
        .h(px(height))
        .flex_none()
        .rounded(px(theme::RADIUS_MD))
        .overflow_hidden()
        .bg(theme::WINDOW_BG)
        .child(
            canvas(
                move |plate, window, _| {
                    plots.update(|tracks| tracks.register(node, plate, window.content_mask()));
                },
                |_, _, _, _| {},
            )
            .size_full(),
        )
        .gpui_test_observe()
        .child(
            div()
                .id("spectrum-inspector-input")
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
                                        .spectrum_hover
                                        .is_some_and(|(owner, _)| owner == node)
                                    {
                                        inspector.dials.spectrum_hover = None;
                                    }
                                });
                            });
                            window.refresh();
                        }
                    }
                })
                .on_mouse_move({
                    let this = this.clone();
                    move |event, window, cx| {
                        this.update(cx, |shell, cx| {
                            shell.inspector.update(cx, |inspector, _| {
                                inspector.dials.spectrum_hover = Some((node, event.position));
                            });
                        });
                        window.refresh();
                    }
                })
                .gpui_test_observe(),
        );

    let header = div()
        .flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_1))
        .child(super::spectrum_controls::smoothing_control(shell, cx))
        .child(expand_toggle(&this, node, expanded));

    let mut section = div()
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_2))
        .child(header)
        .child(plot_plate);

    if let Some(settings) = entry.builtin.spectrum() {
        let meta = div()
            .id("spectrum-fft-help")
            .flex()
            .items_center()
            .gap(px(theme::SPACE_1_5))
            .text_size(px(theme::TEXT_XS))
            .text_color(theme::TEXT_MUTED)
            .child(t!("FFT"))
            .child("·")
            .child(format!("{} {}", t!("Hop"), settings.hop_frames))
            .tooltip(|window, cx| {
                component::tooltip::Tooltip::new(
                    t!("Larger FFT sizes resolve finer frequencies but take longer to fill.")
                        .into_owned(),
                )
                .build(window, cx)
            });
        let footer = div()
            .flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(theme::SPACE_1))
            .child(meta)
            .child(super::spectrum_controls::peak_hold_button(shell, cx));
        let fft_buttons = div().flex().flex_wrap().gap(px(theme::SPACE_1)).children(
            SpectrumSettings::SELECTABLE_FFT_SIZES
                .into_iter()
                .filter_map(|size| {
                    let choice = SpectrumSettings::for_fft_size(size)?;
                    Some(
                        controls::button(format!("spectrum-size-{size}"), size.to_string())
                            .density(Density::Compact)
                            .choice(settings.fft_size == size)
                            .on_click(controls::edit(
                                this.clone(),
                                crate::service::GraphEdit::SetBuiltin {
                                    node,
                                    state: crate::service::BuiltinState::SpectrumAnalyzer(choice),
                                },
                            )),
                    )
                }),
        );
        section = section.child(footer).child(fft_buttons);
    } else {
        section = section.child(super::spectrum_controls::peak_hold_button(shell, cx));
    }

    section.into_any_element()
}

/// Interpolate the measured spectrum curve at `hz` in the log-frequency domain.
/// Returns `None` when `hz` is outside the curve's span or both surrounding
/// bins are missing / at or below the floor (truthful state: never fabricate
/// a dBFS reading from silence).
pub(super) fn sample_spectrum_db(curve: SpectrumCurve<'_>, hz: f64) -> Option<f32> {
    let count = curve.points.len();
    if count < 2
        || ![hz, curve.lo_hz, curve.hi_hz]
            .into_iter()
            .all(f64::is_finite)
        || hz <= 0.
        || curve.lo_hz <= 0.
        || curve.hi_hz <= curve.lo_hz
        || hz < curve.lo_hz
        || hz > curve.hi_hz
    {
        return None;
    }
    let t = (hz.ln() - curve.lo_hz.ln()) / (curve.hi_hz.ln() - curve.lo_hz.ln());
    let pos = (t * (count - 1) as f64).clamp(0., (count - 1) as f64);
    let lo = pos.floor() as usize;
    let hi = (lo + 1).min(count - 1);
    let frac = (pos - lo as f64) as f32;
    let a = curve.points[lo];
    let b = curve.points[hi];
    let a_valid = a.is_finite() && a > SPECTRUM_FLOOR_DB;
    let b_valid = b.is_finite() && b > SPECTRUM_FLOOR_DB;
    if !a_valid && !b_valid {
        return None;
    }
    let a = if a_valid { a } else { SPECTRUM_FLOOR_DB };
    let b = if b_valid { b } else { SPECTRUM_FLOOR_DB };
    let db = a + (b - a) * frac;
    (db > SPECTRUM_FLOOR_DB).then(|| db.clamp(SPECTRUM_FLOOR_DB, 0.))
}

fn probe_readout(hz: f64, measured_db: Option<f32>, live: bool) -> String {
    let freq_note = format_freq_with_note(hz);
    match measured_db {
        Some(db) => format!("{freq_note} · {db:.1} dBFS"),
        None if live => format!("{freq_note} · -\u{221e} dBFS"),
        None => format!("{freq_note} · \u{2014} dBFS"),
    }
}

pub(super) struct SpectrumOverlay {
    pub(super) status: Option<String>,
    pub(super) readout: Option<String>,
}

pub(super) fn paint_spectrum_plot(
    bounds: Bounds<Pixels>,
    node: NodeId,
    state: &UiState,
    hover: Option<Point<Pixels>>,
    window: &mut Window,
) -> Option<SpectrumOverlay> {
    let area = plot_area(bounds);
    let plot = Plot::new(area)?;
    let floor = f64::from(SPECTRUM_FLOOR_DB);
    let spectrum = state.node_spectra.curve(node);
    let status = spectrum
        .is_none()
        .then(|| spectrum_status_text(state.snapshot.phase, state.node_spectra.status(node)));
    let probe = hover.filter(|at| area.contains(at)).map(|at| {
        let relative = at - area.origin;
        let x_frac = f64::from(relative.x / area.size.width);
        let hz = frequency(x_frac);
        let db = spectrum.and_then(|curve| sample_spectrum_db(curve, hz));
        (at, hz, db)
    });
    let readout = probe.map(|(_, hz, db)| probe_readout(hz, db, spectrum.is_some()));
    let stroke = 1.0_f32;
    plot::clip(&plot, window, |window| {
        plot::frequency_grid(&plot, (MIN_HZ, MAX_HZ), stroke, window);
        for db in DBFS_GRID_LINES {
            plot::hline(
                &plot,
                plot.y_of(db, floor, 0.),
                theme::HAIRLINE,
                stroke,
                window,
            );
        }
        if let Some(curve) = spectrum {
            plot::spectrum(
                &plot,
                (MIN_HZ, MAX_HZ),
                curve,
                theme::SIGNAL_DEVICE,
                1.,
                window,
            );
        }
        if let Some((at, _, db)) = probe {
            let guide = theme::BORDER_STRONG.opacity(0.45);
            plot::vline(&plot, f32::from(at.x), guide, stroke, window);
            if let Some(db) = db {
                let py = plot.y_of(f64::from(db), floor, 0.);
                plot::hline(&plot, py, guide, stroke, window);
                let center = point(at.x, px(py));
                let halo_r = PROBE_DOT_RADIUS + 3.;
                window.paint_quad(
                    fill(
                        Bounds {
                            origin: center - point(px(halo_r), px(halo_r)),
                            size: size(px(halo_r * 2.), px(halo_r * 2.)),
                        },
                        theme::halo(theme::SIGNAL_DEVICE),
                    )
                    .corner_radii(px(halo_r)),
                );
                window.paint_quad(
                    fill(
                        Bounds {
                            origin: center - point(px(PROBE_DOT_RADIUS), px(PROBE_DOT_RADIUS)),
                            size: size(px(PROBE_DOT_RADIUS * 2.), px(PROBE_DOT_RADIUS * 2.)),
                        },
                        theme::SIGNAL_DEVICE,
                    )
                    .corner_radii(px(PROBE_DOT_RADIUS)),
                );
                let core_r = 1.5_f32;
                window.paint_quad(
                    fill(
                        Bounds {
                            origin: center - point(px(core_r), px(core_r)),
                            size: size(px(core_r * 2.), px(core_r * 2.)),
                        },
                        theme::WINDOW_BG,
                    )
                    .corner_radii(px(core_r)),
                );
            } else {
                plot::hline(&plot, f32::from(at.y), guide, stroke, window);
            }
        }
    });
    Some(SpectrumOverlay { status, readout })
}

pub(super) fn paint_spectrum_captions(
    bounds: Bounds<Pixels>,
    labels: &mut LabelShapes,
    overlay: Option<&SpectrumOverlay>,
    window: &mut Window,
    cx: &mut App,
) {
    let area = plot_area(bounds);
    let size = theme::TEXT_XS;
    let top = area.origin.y + px(2.);
    let has_readout = overlay.and_then(|o| o.readout.as_ref()).is_some();
    if !has_readout {
        labels.paint_text(
            "dBFS",
            point(area.origin.x + px(3.), top),
            size,
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
    if let Some(plot) = Plot::new(area) {
        let floor = f64::from(SPECTRUM_FLOOR_DB);
        for (db, tick) in DBFS_TICKS {
            let y = px(plot.y_of(db, floor, 0.) - size - 2.);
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
    if let Some(overlay) = overlay {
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
    use super::{probe_readout, sample_spectrum_db};
    use crate::ui::monitoring::{SPECTRUM_FLOOR_DB, SpectrumCurve};

    #[test]
    fn sample_spectrum_db_interpolates_log_frequency_and_rejects_floor() {
        let points = [-40.0_f32, -20.0, -60.0];
        let curve = SpectrumCurve {
            points: &points,
            peaks: None,
            lo_hz: 100.,
            hi_hz: 400.,
        };
        // Midpoint in log frequency between 100 Hz and 400 Hz is 200 Hz -> index 1 (-20 dBFS).
        let at_200 = sample_spectrum_db(curve, 200.).expect("valid mid band");
        assert!((at_200 - (-20.0)).abs() < 1e-4);
        // Out of range returns None.
        assert_eq!(sample_spectrum_db(curve, 50.), None);
        assert_eq!(sample_spectrum_db(curve, 800.), None);

        // Silent curve at floor returns None instead of fabricating a level.
        let silent = [SPECTRUM_FLOOR_DB; 3];
        let silent_curve = SpectrumCurve {
            points: &silent,
            peaks: None,
            lo_hz: 100.,
            hi_hz: 400.,
        };
        assert_eq!(sample_spectrum_db(silent_curve, 200.), None);
    }

    #[test]
    fn probe_readout_shows_note_and_truthful_dbfs_state() {
        assert_eq!(
            probe_readout(440., Some(-18.2), true),
            "440 Hz (A4) · -18.2 dBFS"
        );
        assert_eq!(probe_readout(440., None, true), "440 Hz (A4) · -∞ dBFS");
        assert_eq!(probe_readout(440., None, false), "440 Hz (A4) · — dBFS");
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod gpui_tests {
    use crate::service::{AppRequest, GraphEdit};
    use crate::ui::pages::{Page, WorkspaceView};
    use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell, wait_for};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{px, size};
    use moiren_core::graph::NodeKind;
    use std::time::Duration;

    #[gpui_kit::test]
    fn spectrum_inspector_registers_paints_and_tracks_hover_probe(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (view, cx, runtime) = test_shell(cx);
        cx.update(|window, cx| {
            window.resize(size(px(1440.), px(900.)));
            window.render_frame(cx);
        });
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                    kind: NodeKind::SpectrumAnalyzer,
                    channels: 2,
                }));
            });
        });
        let analyzer = wait_for(Duration::from_secs(3), || {
            view.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| state.poll());
                shell
                    .state
                    .read(cx)
                    .snapshot
                    .graph
                    .graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::SpectrumAnalyzer)
                    .map(|node| node.id())
            })
        });
        view.update(cx, |shell, cx| {
            shell.presentation.workspace = WorkspaceView::Page(Page::Graph);
            shell.chrome.inspector_open = true;
            shell.selection.node = Some(analyzer);
            cx.notify();
        });
        settle_panels(cx);
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        });
        let (registered, painted) = view.update(cx, |shell, cx| {
            let plots = shell.inspector.read(cx).plot_layer.read(cx).surface();
            let plots = plots.borrow();
            (plots.registered_plots(), plots.painted_plots())
        });
        assert!(
            registered > 0,
            "the spectrum inspector must register its plate with the plot layer"
        );
        assert!(
            painted >= registered,
            "the plot layer must paint every registered spectrum plate"
        );
        let center =
            cx.update(|window, _| window.find("spectrum-inspector-input").bounds().center());
        cx.simulate_mouse_move(center, None, Default::default());
        cx.update(|window, cx| {
            window.render_frame(cx);
        });
        let hover = view.update(cx, |shell, cx| {
            shell.inspector.read(cx).dials.spectrum_hover
        });
        assert_eq!(hover.map(|(node, _)| node), Some(analyzer));
        finish_service(runtime);
    }
}
