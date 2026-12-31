//! Inspector headline spectrum plot for `SpectrumAnalyzer` nodes with a
//! hover frequency / pitch / dBFS probe. Live traces paint on the inspector's
//! hot plot layer so cached panels never rebuild at frame rate.

use super::eq_editor::{
    MAX_HZ, MIN_HZ, format_freq_with_note, frequency, paint_frequency_axis_ticks, plot_area,
    plot_height, spectrum_status_text,
};
use super::*;
use crate::ui::monitoring::{SPECTRUM_FLOOR_DB, SpectrumCurve};
use crate::ui::state::UiState;
use crate::ui::widgets::actions::ControlSize;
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
        .size(ControlSize::Xs)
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
        .bg(theme::surface::CANVAS)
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
            .text_role(theme::TextRole::Label)
            .text_color(theme::fg::SECONDARY)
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
                    let selected = settings.fft_size == size;
                    let this = this.clone();
                    Some(
                        controls::button(format!("spectrum-size-{size}"), size.to_string())
                            .size(ControlSize::Xs)
                            .choice(selected)
                            .on_click(move |_, _, cx| {
                                if selected {
                                    return;
                                }
                                this.update(cx, |shell, cx| {
                                    shell.state.update(cx, |state, _| {
                                        state.dispatch(AppRequest::EditGraph(
                                            crate::service::GraphEdit::SetBuiltin {
                                                node,
                                                state:
                                                    crate::service::BuiltinState::SpectrumAnalyzer(
                                                        choice,
                                                    ),
                                            },
                                        ));
                                    });
                                    cx.notify();
                                });
                            }),
                    )
                }),
        );
        section = section.child(footer).child(fft_buttons);
    } else {
        section = section.child(super::spectrum_controls::peak_hold_button(shell, cx));
    }

    section.into_any_element()
}

/// What the probe found at a frequency, keeping the three truthful outcomes
/// apart: a measured level, a measured band that is silent (at or below the
/// shared floor, so no finite dBFS to report), and a frequency no live
/// curve covered. Never collapses silence into a fabricated level, nor an
/// unmeasured band into silence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum SpectrumSample {
    Measured(f32),
    AtFloor,
    OutOfRange,
}

/// Interpolate the measured spectrum curve at `hz` in the log-frequency
/// domain. Returns [`SpectrumSample::OutOfRange`] when there is no usable
/// curve or `hz` lies outside its span (above the Nyquist-limited end at
/// low sample rates, for instance), [`SpectrumSample::AtFloor`] when the
/// band is measured but silent — both surrounding bins missing or at or
/// below the floor, or the interpolation landing there — and the clamped
/// level otherwise.
pub(super) fn sample_spectrum_db(curve: SpectrumCurve<'_>, hz: f64) -> SpectrumSample {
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
        return SpectrumSample::OutOfRange;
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
        return SpectrumSample::AtFloor;
    }
    let a = if a_valid { a } else { SPECTRUM_FLOOR_DB };
    let b = if b_valid { b } else { SPECTRUM_FLOOR_DB };
    let db = a + (b - a) * frac;
    if db <= SPECTRUM_FLOOR_DB {
        SpectrumSample::AtFloor
    } else {
        SpectrumSample::Measured(db.clamp(SPECTRUM_FLOOR_DB, 0.))
    }
}

/// The probe's text: frequency with pitch, then the truthful dBFS state.
/// Measured silence reads `−∞ dBFS` with the U+2212 minus the whole library
/// uses (`presentation.rs`, FRONTEND.md); an unmeasured band or no live
/// curve reads `— dBFS`, the shared unknown marker.
fn probe_readout(hz: f64, sample: Option<SpectrumSample>) -> String {
    let freq_note = format_freq_with_note(hz);
    match sample {
        Some(SpectrumSample::Measured(db)) => format!("{freq_note} · {db:.1} dBFS"),
        Some(SpectrumSample::AtFloor) => format!("{freq_note} · \u{2212}\u{221e} dBFS"),
        Some(SpectrumSample::OutOfRange) | None => format!("{freq_note} · \u{2014} dBFS"),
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
        let sample = spectrum.map(|curve| sample_spectrum_db(curve, hz));
        (at, hz, sample)
    });
    let readout = probe.map(|(_, hz, sample)| probe_readout(hz, sample));
    let stroke = 1.0_f32;
    plot::clip(&plot, window, |window| {
        plot::frequency_grid(&plot, (MIN_HZ, MAX_HZ), stroke, window);
        for db in DBFS_GRID_LINES {
            plot::hline(
                &plot,
                plot.y_of(db, floor, 0.),
                theme::border::HAIRLINE,
                stroke,
                window,
            );
        }
        if let Some(curve) = spectrum {
            plot::spectrum(
                &plot,
                (MIN_HZ, MAX_HZ),
                curve,
                theme::signal::INPUT,
                1.,
                window,
            );
        }
        if let Some((at, _, sample)) = probe {
            let guide = theme::border::STRONG.opacity(0.45);
            plot::vline(&plot, f32::from(at.x), guide, stroke, window);
            // Only a measured level pins the tracking dot and its level
            // line to the curve; silence and unmeasured bands keep the
            // crosshair at the pointer, where the readout alone speaks.
            if let Some(SpectrumSample::Measured(db)) = sample {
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
                        theme::halo(theme::signal::INPUT),
                    )
                    .corner_radii(px(halo_r)),
                );
                window.paint_quad(
                    fill(
                        Bounds {
                            origin: center - point(px(PROBE_DOT_RADIUS), px(PROBE_DOT_RADIUS)),
                            size: size(px(PROBE_DOT_RADIUS * 2.), px(PROBE_DOT_RADIUS * 2.)),
                        },
                        theme::signal::INPUT,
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
                        theme::surface::CANVAS,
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
    paint_frequency_axis_ticks(area, labels, window, cx);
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
    use super::{SpectrumSample, probe_readout, sample_spectrum_db};
    use crate::ui::monitoring::{SPECTRUM_FLOOR_DB, SpectrumCurve};

    fn curve(points: &[f32], lo_hz: f64, hi_hz: f64) -> SpectrumCurve<'_> {
        SpectrumCurve {
            points,
            peaks: None,
            lo_hz,
            hi_hz,
        }
    }

    fn measured(sample: SpectrumSample) -> f32 {
        match sample {
            SpectrumSample::Measured(db) => db,
            other => panic!("expected a measured level, got {other:?}"),
        }
    }

    #[test]
    fn sample_spectrum_db_interpolates_log_frequency_and_separates_the_truthful_states() {
        let points = [-40.0_f32, -20.0, -60.0];
        let live = curve(&points, 100., 400.);
        // Midpoint in log frequency between 100 Hz and 400 Hz is 200 Hz -> index 1 (-20 dBFS).
        assert!((measured(sample_spectrum_db(live, 200.)) - (-20.0)).abs() < 1e-4);
        // The span edges are measured; beyond them — a Nyquist-limited end
        // at a low sample rate, for one — the band was never measured.
        assert_eq!(measured(sample_spectrum_db(live, 100.)), -40.0);
        assert_eq!(measured(sample_spectrum_db(live, 400.)), -60.0);
        assert_eq!(sample_spectrum_db(live, 50.), SpectrumSample::OutOfRange);
        assert_eq!(sample_spectrum_db(live, 800.), SpectrumSample::OutOfRange);
        // Degenerate curves and probes are unmeasured, not silent.
        assert_eq!(
            sample_spectrum_db(live, f64::NAN),
            SpectrumSample::OutOfRange
        );
        assert_eq!(
            sample_spectrum_db(curve(&points, 400., 100.), 200.),
            SpectrumSample::OutOfRange
        );
        assert_eq!(
            sample_spectrum_db(curve(&[-40.], 100., 400.), 200.),
            SpectrumSample::OutOfRange
        );

        // A silent curve is measured but at the floor: never a fabricated level.
        let silent = [SPECTRUM_FLOOR_DB; 3];
        assert_eq!(
            sample_spectrum_db(curve(&silent, 100., 400.), 200.),
            SpectrumSample::AtFloor
        );
        let missing = [f32::NAN; 3];
        assert_eq!(
            sample_spectrum_db(curve(&missing, 100., 400.), 200.),
            SpectrumSample::AtFloor
        );
        // One valid bin lifts its floor-level neighbour by interpolation...
        let half = [-30.0_f32, SPECTRUM_FLOOR_DB];
        assert_eq!(
            measured(sample_spectrum_db(curve(&half, 100., 400.), 100.)),
            -30.0
        );
        // ...but a probe that interpolates to the floor itself reads as floor.
        let rising = [SPECTRUM_FLOOR_DB, -40.0];
        assert_eq!(
            sample_spectrum_db(curve(&rising, 100., 400.), 100.),
            SpectrumSample::AtFloor
        );
        // Readings above full scale clamp to 0 dBFS instead of leaving the plot.
        let hot = [3.0_f32, 6.0];
        assert_eq!(
            measured(sample_spectrum_db(curve(&hot, 100., 400.), 200.)),
            0.0
        );
    }

    #[test]
    fn probe_readout_shows_note_and_truthful_dbfs_state() {
        use SpectrumSample::{AtFloor, Measured, OutOfRange};
        assert_eq!(
            probe_readout(440., Some(Measured(-18.2))),
            "440 Hz (A4) · -18.2 dBFS"
        );
        // Measured silence: the U+2212 minus before ∞, the library-wide
        // spelling — never an ASCII hyphen.
        let floor = probe_readout(440., Some(AtFloor));
        assert_eq!(floor, "440 Hz (A4) · \u{2212}\u{221e} dBFS");
        assert!(floor.contains('\u{2212}') && !floor.contains('-'));
        // An unmeasured band and no live curve both read as unknown.
        assert_eq!(
            probe_readout(440., Some(OutOfRange)),
            "440 Hz (A4) · \u{2014} dBFS"
        );
        assert_eq!(probe_readout(440., None), "440 Hz (A4) · \u{2014} dBFS");
    }

    #[test]
    fn probe_readout_follows_the_sample_across_the_curve_span() {
        let points = [-40.0_f32, -20.0, -60.0];
        let live = curve(&points, 100., 400.);
        let probe = |hz: f64| probe_readout(hz, Some(sample_spectrum_db(live, hz)));
        assert_eq!(probe(200.), "200 Hz (G3) · -20.0 dBFS");
        // Below the measured span and above it (the Nyquist-limited end at a
        // low sample rate) both read as unknown rather than silent.
        assert!(probe(50.).ends_with("· \u{2014} dBFS"));
        assert!(probe(800.).ends_with("· \u{2014} dBFS"));
        // A silent band reads as minus infinity with the U+2212 minus.
        let silent = [SPECTRUM_FLOOR_DB; 3];
        let muted = curve(&silent, 100., 400.);
        let readout = probe_readout(200., Some(sample_spectrum_db(muted, 200.)));
        assert_eq!(readout, "200 Hz (G3) · \u{2212}\u{221e} dBFS");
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

    /// The widened spectrum plot is temporary inspector state behind the
    /// same `eq_expanded` the EQ uses, so the shell's auto-collapse guard
    /// must recognise a SpectrumAnalyzer: once widened, frames keep it
    /// widened until the toggle restores the resting view.
    #[gpui_kit::test]
    fn spectrum_expand_holds_across_frames_until_toggled_back(cx: &mut gpui_kit::TestAppContext) {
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
        let expanded = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |shell, cx| shell.inspector.read(cx).dials.eq_expanded)
        };
        view.update(cx, |shell, cx| {
            shell.presentation.workspace = WorkspaceView::Page(Page::Graph);
            shell.chrome.inspector_open = true;
            shell.selection.node = Some(analyzer);
            cx.notify();
        });
        settle_panels(cx);
        assert_eq!(expanded(cx), None, "the resting view starts collapsed");
        cx.update(|window, cx| window.click("spectrum-expand", cx));
        // The inspector width springs open: let it land, then keep drawing.
        settle_panels(cx);
        for _ in 0..4 {
            cx.update(|window, cx| window.render_frame(cx));
            assert_eq!(
                expanded(cx),
                Some(analyzer),
                "a frame must not fold the widened spectrum view"
            );
        }
        cx.update(|window, cx| window.click("spectrum-expand", cx));
        settle_panels(cx);
        cx.update(|window, cx| window.render_frame(cx));
        assert_eq!(
            expanded(cx),
            None,
            "the restore toggle must fold the view again"
        );
        finish_service(runtime);
    }
}
