//! Shared display-only spectrum controls. No project edits or FFT restart.
use super::*;
use crate::ui::monitoring::{SpectrumPeakHold, SpectrumSmoothing, SpectrumViewOptions};
use crate::ui::theme;
use crate::ui::widgets::actions::ControlSize;
use crate::ui::widgets::segmented::SegmentedControl;

fn change(
    cx: &Context<StudioShell>,
    edit: impl Fn(&mut SpectrumViewOptions) + 'static,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static {
    let this = cx.entity();
    move |_, _, cx| {
        this.update(cx, |shell, cx| {
            let before = shell.state.read(cx).node_spectra.options();
            let mut options = before;
            edit(&mut options);
            if options != before {
                shell
                    .state
                    .update(cx, |state, _| state.node_spectra.set_options(options));
                cx.notify();
            }
        });
    }
}

pub(super) fn smoothing_control(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let options = shell.state.read(cx).node_spectra.options();
    let mut average = SegmentedControl::new("spectrum-average").size(ControlSize::Xs);
    for mode in SpectrumSmoothing::ALL {
        let label = match mode {
            SpectrumSmoothing::Instant => t!("Fast"),
            SpectrumSmoothing::Light => t!("100 ms"),
            SpectrumSmoothing::Steady => t!("300 ms"),
        };
        average = average.segment(
            label,
            options.smoothing == mode,
            change(cx, move |view| view.smoothing = mode),
        );
    }
    div()
        .id("spectrum-average-help")
        .child(average)
        .tooltip(|window, cx| {
            component::tooltip::Tooltip::new(
                t!("Spectrum averaging for EQ and analyzers").into_owned(),
            )
            .build(window, cx)
        })
        .into_any_element()
}

pub(super) fn peak_hold_button(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let options = shell.state.read(cx).node_spectra.options();
    controls::button("spectrum-peak-hold", t!("Peak hold"))
        .size(ControlSize::Xs)
        .tooltip(t!("Hold spectrum peaks for 500 ms in EQ and analyzers"))
        .choice(options.peak_hold == SpectrumPeakHold::On)
        .on_click(change(cx, |view| {
            view.peak_hold = match view.peak_hold {
                SpectrumPeakHold::On => SpectrumPeakHold::Off,
                SpectrumPeakHold::Off => SpectrumPeakHold::On,
            }
        }))
        .into_any_element()
}

pub(super) fn view(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    div()
        .flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(theme::SPACE_1))
        .child(smoothing_control(shell, cx))
        .child(peak_hold_button(shell, cx))
        .into_any_element()
}
