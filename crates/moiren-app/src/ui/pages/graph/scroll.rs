//! A camera pan moves the hit regions under a stationary pointer. Only the
//! start of a precision scroll can give a card ownership, never its tail.
use super::graph_canvas::{CanvasFrame, HitTarget, KnobControl, MediaLayout};
use super::graph_canvas_view::ZoomInput;
use super::virtual_apps::RowControl;
use super::{StudioShell, interactions, media_card, virtual_apps};
use crate::service::AppRequest;
use crate::ui::scroll_policy::{ScrollAction, scroll_action};
use crate::ui::widgets::scroll_step::{line_notches, scroll_gesture};
use gpui_kit::{
    App, Axis, Context, Entity, Pixels, Point, ScrollDelta, ScrollWheelEvent, TouchPhase, Window,
};
use moiren_core::graph::NodeId;

#[derive(Clone, Copy)]
pub(super) struct Target {
    node: NodeId,
    control: Control,
}

#[derive(Clone, Copy)]
enum Control {
    Knob(KnobControl),
    Media,
    Applications,
    /// An application row's volume fader: the wheel steps that one Windows
    /// session instead of scrolling the list under it.
    ApplicationGain {
        row: usize,
    },
}

impl Target {
    fn at(frame: &CanvasFrame, position: Point<Pixels>) -> Option<Self> {
        let (node, control) = match frame.hit_test((position.x.into(), position.y.into())) {
            Some(HitTarget::Knob { node, control }) => {
                (frame.world.node_id(node)?, Control::Knob(control))
            }
            Some(HitTarget::Application {
                node,
                index,
                control: RowControl::Gain,
                ..
            }) => (
                frame.world.node_id(node)?,
                Control::ApplicationGain { row: index },
            ),
            _ => {
                if let Some((node, ..)) = frame.scrollable_media_list(position) {
                    (node, Control::Media)
                } else {
                    (
                        frame.scrollable_application_list(position)?.0,
                        Control::Applications,
                    )
                }
            }
        };
        Some(Self { node, control })
    }

    fn apply(
        self,
        shell: &mut StudioShell,
        frame: &CanvasFrame,
        event: &ScrollWheelEvent,
        dy: f32,
        window: &mut Window,
        cx: &mut Context<StudioShell>,
    ) {
        let id = self.node;
        // Re-read geometry and limits, not the hit target: a list can shrink
        // or a card disappear while the touchpad is still sending inertia.
        let Some((card, layout)) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(card, _)| card.node_id == Some(id))
        else {
            return;
        };
        match self.control {
            Control::Media => {
                if let Some(media) = &card.media {
                    media_card::scroll(
                        shell,
                        id,
                        dy / layout.scale,
                        MediaLayout::scroll_limit(media.tracks.len()),
                        window,
                        cx,
                    );
                }
            }
            Control::Applications if layout.virtual_fader => {
                virtual_apps::scroll(
                    shell,
                    id,
                    dy / layout.scale,
                    layout.application_scroll_limit(card.application_rows.len()),
                    cx,
                );
            }
            Control::ApplicationGain { row } if layout.virtual_fader => {
                let Some(device) = card.vad_playback else {
                    return;
                };
                // The same permission gate as the press and the inspector
                // slider, re-read now: a mixed or unreadable row has no
                // single scalar to step. Muting is orthogonal, so a muted
                // row with a known volume still steps.
                let (endpoint, generation, instances, current) = {
                    let snapshot = &shell.state.read(cx).snapshot;
                    let Some((endpoint, sessions)) = virtual_apps::sessions(snapshot, device)
                    else {
                        return;
                    };
                    if card.application_generation != Some(sessions.generation)
                        || !card.application_rows.contains(&row)
                        || sessions.error.is_some()
                    {
                        return;
                    }
                    let Some(session) = sessions.rows.get(row) else {
                        return;
                    };
                    if session.mixed {
                        return;
                    }
                    let Some(current) = session.volume else {
                        return;
                    };
                    (
                        endpoint.to_owned(),
                        sessions.generation,
                        session.instances.clone(),
                        current,
                    )
                };
                // The same notch math as a card knob: a whole OS line event
                // is one notch, a fine wheel keeps its fraction, and a
                // precision pan keeps its existing travel.
                let notches = match event.delta {
                    ScrollDelta::Pixels(_) => dy / 60.,
                    ScrollDelta::Lines(lines) => {
                        let Some(notches) = line_notches(&lines, Axis::Vertical) else {
                            return;
                        };
                        notches
                    }
                };
                let gain = virtual_apps::wheel_volume(current, notches);
                if gain != current {
                    virtual_apps::write_gain(
                        shell, cx, device, &endpoint, generation, &instances, gain,
                    );
                    cx.notify();
                }
            }
            Control::Knob(KnobControl::VirtualInputGain) if layout.output_fader => {
                // The rail (not the extra cap hit padding) spans the meter.
                if let Some(slot) = shell.graph_gestures.faders.get(&id)
                    && let Some(gesture) = scroll_gesture(
                        &event.delta,
                        Axis::Vertical,
                        layout.meter.size.height,
                        &event.modifiers,
                    )
                {
                    slot.behavior.scroll(&slot.state, gesture, window, cx);
                    cx.notify();
                }
            }
            Control::Knob(control) if card.knobs.iter().any(|knob| knob.control == control) => {
                // Precision pans keep the canvas's existing travel and direction.
                // A wheel event carries OS scroll lines, not a count of detents.
                let steps = match event.delta {
                    ScrollDelta::Pixels(_) => dy / 60.,
                    ScrollDelta::Lines(lines) => {
                        let Some(steps) = line_notches(&lines, Axis::Vertical) else {
                            return;
                        };
                        steps
                    }
                };
                let state = shell.state.read(cx);
                if let Some(entry) = state.snapshot.graph.node(id)
                    && let Some(edit) = control.edit(
                        id,
                        entry,
                        control.wheel(control.current(entry), f64::from(steps)),
                    )
                {
                    shell
                        .state
                        .update(cx, |state, _| state.dispatch(AppRequest::EditGraph(edit)));
                    cx.notify();
                }
            }
            _ => {}
        }
    }
}

pub(super) type Handler = Box<dyn Fn(&ScrollWheelEvent, &mut Window, &mut App)>;

pub(super) fn handler(this: &Entity<StudioShell>) -> Handler {
    let pan = interactions::scroll_pan(this);
    let zoom = interactions::zoom(this);
    let this = this.clone();
    Box::new(move |event, window, cx| {
        let (dx, dy, continuous) = match event.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y), true),
            ScrollDelta::Lines(lines) => (lines.x * 60., lines.y * 60., false),
        };
        #[cfg(windows)]
        let ctrl = event.modifiers.control || crate::ui::touchpad::wheel_control();
        #[cfg(not(windows))]
        let ctrl = event.modifiers.control;
        let anchor = this.update(cx, |shell, cx| {
            if matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                shell.graph_gestures.scroll_target = None;
                return None;
            }
            let frame = shell.graph_view.canvas_frame.read()?;
            // Windows sends independent line events (Moved). Pixel gestures
            // have a Started; a Moved that entered from outside stays a pan.
            let target = if ctrl
                || event.modifiers.shift
                || shell.graph_gestures.hand_tool
                || shell.drag_active()
            {
                None
            } else if continuous && event.touch_phase != TouchPhase::Started {
                shell.graph_gestures.scroll_target
            } else if dy != 0.
                && dy.abs() >= dx.abs()
                && !shell
                    .graph_view
                    .overlays
                    .rects()
                    .iter()
                    .any(|rect| rect.contains(&event.position))
            {
                Target::at(&frame, event.position)
            } else {
                None
            };
            shell.graph_gestures.scroll_target = if continuous { target } else { None };
            if let Some(target) = target {
                cx.stop_propagation();
                if dy != 0. {
                    target.apply(shell, &frame, event, dy, window, cx);
                }
                return None;
            }
            (dx != 0. || dy != 0.).then_some(event.position - frame.bounds.origin)
        });
        if let Some(anchor) = anchor {
            match scroll_action(dx, dy, continuous, ctrl) {
                ScrollAction::Pan(x, y) => pan((x, y), window, cx),
                ScrollAction::Zoom(factor) => zoom((factor, anchor, ZoomInput::Wheel), window, cx),
            }
        }
    })
}
