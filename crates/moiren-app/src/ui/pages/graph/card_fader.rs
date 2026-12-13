//! The slim canvas faders use the strip slider's edit kernel. Only the hit
//! geometry and paint are canvas-specific; never borrow another view's bounds.
use super::{StudioShell, graph_canvas::KnobControl};
use crate::service::{AppRequest, ExportDirection, GraphEdit, GraphSnapshot};
use crate::ui::editors::{SliderEdit, SliderSlot, sync_faders};
use crate::ui::widgets::fader::{send_gain, send_value};
use gpui_kit::{App, Context, Window, base::slider::SliderEvent};
use moiren_core::graph::NodeId;
use std::collections::BTreeMap;

pub(super) type Values = BTreeMap<NodeId, f32>;

pub(super) fn leading(shell: &StudioShell, cx: &App) -> Values {
    shell
        .graph_gestures
        .faders
        .iter()
        .filter_map(|(&id, slot)| Some((id, slot.leading_value(cx)?)))
        .collect()
}

pub(in crate::ui) fn sync(
    shell: &mut StudioShell,
    graph: &GraphSnapshot,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    let rows = graph
        .nodes
        .iter()
        .filter(|node| {
            node.media.is_some()
                || graph.exports.iter().any(|export| {
                    export.binding == Some(node.id) && export.direction == ExportDirection::Playback
                })
        })
        .map(|node| {
            let id = node.id;
            // A canvas edit must never overwrite a concurrent mute or balance change.
            let edit: SliderEdit = Box::new(move |value, graph| {
                graph.node(id)?;
                Some(AppRequest::EditGraph(GraphEdit::SetStripGain {
                    node: id,
                    gain: send_gain(value),
                }))
            });
            (id, send_value(node.mixer.gain), edit)
        })
        .collect::<Vec<_>>();
    let slots = &mut shell.graph_gestures.faders;
    slots.retain(|id, _| rows.iter().any(|(node, ..)| id == node));
    sync_faders(window, cx, &shell.state, slots, rows);
}

pub(super) fn change(
    shell: &StudioShell,
    node: NodeId,
    value: f32,
    window: &mut Window,
    cx: &mut Context<StudioShell>,
) {
    if let Some(slot) = shell.graph_gestures.faders.get(&node) {
        slot.state.update(cx, |state, cx| {
            if state.value().end() != value {
                state.set_value(value, window, cx);
                cx.emit(SliderEvent::Change(state.value()));
            }
        });
    }
}

fn active(shell: &StudioShell) -> Option<&SliderSlot> {
    let drag = shell.graph_gestures.knob_drag?;
    let slot = shell.graph_gestures.faders.get(&drag.node)?;
    (drag.control == KnobControl::VirtualInputGain && slot.dragging.get()).then_some(slot)
}

pub(super) fn release(shell: &StudioShell, cx: &mut Context<StudioShell>) {
    if let Some(slot) = active(shell) {
        slot.state
            .update(cx, |state, cx| cx.emit(SliderEvent::Release(state.value())));
    }
}

pub(super) fn cancel(shell: &StudioShell) {
    if let Some(slot) = active(shell) {
        slot.cancel_drag();
    }
}
