//! The inspector's per-`NodeKind` sections: the source/sink binding pickers
//! over the shared [`binding_choices`] list (issue #119) and the
//! gain/pan/compressor parameter sections. Each function appends its section
//! to the inspector column and hands it back, so [`super::inspector`] stays
//! a linear assembly dispatching by kind.

use moiren_i18n::t;

use super::*;
use crate::service::InputSelection;
use crate::ui::pages::graph::{binding_choices, binding_menu};
use crate::ui::pages::inspector_dials::{Dial, dial_bank, dial_control};

pub(super) fn source_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    stored: Option<super::node_catalog::SourceClass>,
    id: moiren_core::graph::NodeId,
    shell: &StudioShell,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view = view.child(inspector_caption(t!("Source"))).child(label(
        crate::ui::presentation::io_binding_name(snapshot, entry, NodeKind::Source)
            .unwrap_or_else(|| t!("Not bound · choose a resource").into()),
    ));
    // The one shared choice list (issue #119): the same ordered entries
    // the chip menu offers, rendered as this panel's pick buttons. The
    // class filter (2026-11-13 split) narrows it to this node's class.
    let class = binding_choices::effective_source_class(snapshot, entry, stored);
    let choices = binding_choices::source_choices(snapshot, entry, class);
    let has_resources = choices.iter().any(|choice| {
        matches!(
            choice.target,
            binding_choices::BindingTarget::Input { .. }
                | binding_choices::BindingTarget::PlaybackExport { .. }
                | binding_choices::BindingTarget::CreateVirtualPlayback
                | binding_choices::BindingTarget::Tone { .. }
        )
    });
    if !has_resources {
        // Literal `t!` keys per class keep the i18n ledger's two-way check
        // working (a runtime-key lookup would need a dynamic exception).
        let empty_copy = match class {
            super::node_catalog::SourceClass::Physical => {
                t!("No physical input is available. Connect or enable a device.").to_string()
            }
            super::node_catalog::SourceClass::Virtual => {
                t!("No compatible virtual playback device is available.").to_string()
            }
            // The tone generator is itself the class's resource, so this
            // arm is unreachable; it exists to keep the match exhaustive.
            super::node_catalog::SourceClass::Tone => String::new(),
        };
        if !empty_copy.is_empty() {
            view = view.child(label(empty_copy));
        }
    }
    for choice in choices {
        let is_tone = matches!(choice.target, binding_choices::BindingTarget::Tone { .. });
        view = view.child(binding_choice_button(cx.entity(), choice));
        // The bound tone's frequency editor rides directly under the
        // tone choice that selected it.
        if is_tone && matches!(entry.source, Some(InputSelection::Tone { .. })) {
            view = view.child(dial_control(Dial::Tone(id), shell, cx));
        }
    }
    if let Some(panel) = crate::ui::pages::graph::vad_sessions::panel(id, snapshot, cx) {
        view = view.child(panel);
    }
    view
}

pub(super) fn sink_section(
    mut view: Stateful<Div>,
    snapshot: &crate::service::AppSnapshot,
    entry: &crate::service::GraphNodeState,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view = view
        .child(inspector_caption(t!("Output device")))
        .child(label(
            crate::ui::presentation::io_binding_name(snapshot, entry, NodeKind::Sink)
                .unwrap_or_else(|| t!("Not bound · choose an output").into()),
        ));
    for row in binding_choices::sink_rows(snapshot, entry) {
        view = match row {
            binding_choices::BindingRow::Choice(choice) => {
                view.child(binding_choice_button(cx.entity(), choice))
            }
            binding_choices::BindingRow::SinkGroup { group, empty } => {
                view.child(binding_menu::sink_group_heading(group, empty))
            }
        };
    }
    view
}

pub(super) fn gain_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view.child(dial_control(Dial::Gain(id), shell, cx))
}

pub(super) fn pan_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    entry: &crate::service::GraphNodeState,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    view.child(inspector_caption(t!("Stereo controls")))
        .child(dial_control(Dial::Pan(id), shell, cx))
        .child(stereo_controls(entry, cx))
}

pub(super) fn compressor_section(
    view: Stateful<Div>,
    shell: &StudioShell,
    id: moiren_core::graph::NodeId,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    use crate::service::CompressorParameter::*;
    view.child(inspector_caption(t!("Compressor")))
        .child(dial_bank(
            shell,
            &[
                Threshold, Ratio, Knee, Attack, Release, Hold, InputGain, MakeupGain, OutputGain,
                Mix,
            ]
            .map(|p| Dial::Compressor(id, p)),
            cx,
        ))
}

/// One shared-list choice rendered as the inspector's pick button
/// (issue #119): the same entry the chip menu offers, under this panel's
/// element-id namespace.
fn binding_choice_button(
    this: Entity<StudioShell>,
    choice: binding_choices::BindingChoice,
) -> impl IntoElement {
    button(choice.target.key(), choice.label)
        .variant(ButtonVariant::Ghost)
        .on_click(move |_, _, cx| {
            this.update(cx, |shell, cx| {
                match choice.action.clone() {
                    binding_choices::BindingAction::Edit(edit) => {
                        shell
                            .state
                            .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
                    }
                    binding_choices::BindingAction::CreateVirtualPlayback(node) => {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::EditGraph(
                                binding_choices::create_virtual_playback(&state.snapshot, node),
                            ));
                        });
                    }
                }
                cx.notify();
            })
        })
}
