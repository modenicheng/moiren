//! App volume is hosted outside the cached canvas so live session updates
//! repaint the popup without rebuilding the graph.

use std::rc::Rc;

use gpui_kit::base::ScrollbarAxis;
use gpui_kit::prelude::*;
use gpui_kit::*;
use moiren_core::graph::NodeId;
use moiren_engine::node::VirtualEndpointId;
use rust_i18n::t;

use super::super::{binding_choices, vad_sessions};
use super::{CanvasFrame, WindowAppCallback};
use crate::service::{AppSnapshot, ExportDirection};
use crate::ui::observe::TestObserve;
use crate::ui::pages::{ActionIcon, ButtonVariant, Page, WorkspaceView};
use crate::ui::shell::{StudioShell, controls};
use crate::ui::theme;
use crate::ui::widgets::anchored_popover;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use crate::ui::widgets::overlay_scrollbar::scroll_region;

const WIDTH: f32 = 340.;
const MAX_HEIGHT: f32 = 340.;

pub(in crate::ui) struct Popover {
    trigger: Trigger,
    focus: FocusHandle,
    scroll: ScrollHandle,
    viewport: Size<Pixels>,
}

#[derive(Clone, Copy)]
pub(in crate::ui::pages::graph) struct Trigger {
    node: NodeId,
    device: VirtualEndpointId,
}

impl Trigger {
    pub(super) fn from_frame(frame: &CanvasFrame, node: &str) -> Option<Self> {
        let card = frame.world.nodes.iter().find(|card| card.id == node)?;
        Some(Self {
            node: card.node_id?,
            device: card.vad_playback?,
        })
    }

    fn anchor(self, frame: &CanvasFrame) -> Option<Bounds<Pixels>> {
        let (_, layout) = frame
            .world
            .nodes
            .iter()
            .zip(&frame.nodes)
            .find(|(card, _)| {
                card.node_id == Some(self.node) && card.vad_playback == Some(self.device)
            })?;
        let button = layout.chip.as_ref()?.app_volume?;
        button
            .intersects(&frame.viewport())
            .then(|| frame.window_rect(button))
    }

    fn still_bound(self, snapshot: &AppSnapshot) -> bool {
        binding_choices::bound_export(snapshot, self.node).is_some_and(|export| {
            export.direction == ExportDirection::Playback && export.endpoint_id == self.device
        })
    }
}

pub(in crate::ui::pages::graph) fn open(
    this: &Entity<StudioShell>,
) -> Rc<WindowAppCallback<Trigger>> {
    let this = this.clone();
    Rc::new(move |trigger, window, cx| {
        this.update(cx, |shell, cx| {
            if shell.begin_pointer_session(window)
                || !trigger.still_bound(&shell.state.read(cx).snapshot)
            {
                return;
            }
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            shell.graph_view.app_volume = Some(Popover {
                trigger,
                focus,
                scroll: ScrollHandle::new(),
                viewport: window.viewport_size(),
            });
            cx.notify();
        });
    })
}

pub(in crate::ui) fn sync(shell: &mut StudioShell, window: &Window, cx: &Context<StudioShell>) {
    if let Some(popup) = &shell.graph_view.app_volume
        && (!shell.presentation.visible
            || shell.presentation.workspace != WorkspaceView::Page(Page::Graph)
            || popup.viewport != window.viewport_size()
            || !popup.trigger.still_bound(&shell.state.read(cx).snapshot)
            || shell
                .graph_view
                .canvas_frame
                .read()
                .and_then(|frame| popup.trigger.anchor(&frame))
                .is_none())
    {
        shell.graph_view.app_volume = None;
    }
}

pub(in crate::ui) fn overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> Option<AnyElement> {
    let popup = shell.graph_view.app_volume.as_ref()?;
    let snapshot = &shell.state.read(cx).snapshot;
    let frame = shell.graph_view.canvas_frame.read()?;
    let anchor = popup.trigger.anchor(&frame)?;
    let panel = vad_sessions::panel(popup.trigger.node, snapshot, cx)
        .unwrap_or_else(|| div().child(controls::label(t!("Unavailable"))));

    let viewport = window.viewport_size();
    let margin = theme::POPOVER_VIEWPORT_MARGIN;
    let gap = px(theme::POPOVER_ANCHOR_GAP);
    let width = WIDTH.min((f32::from(viewport.width) - 2. * margin).max(0.));
    let below = anchor.bottom() + gap;
    let above = anchor.top() - gap;
    let room_below = f32::from(viewport.height - below) - margin;
    let room_above = f32::from(above) - margin;
    let flip = room_below < MAX_HEIGHT && room_above > room_below;
    let height = MAX_HEIGHT.min(if flip { room_above } else { room_below });
    let left = anchored_popover::clamped_left(f32::from(anchor.left()), width, viewport);
    let this = cx.entity();
    let dismiss = move |cx: &mut App| {
        this.update(cx, |shell, cx| {
            shell.graph_view.app_volume = None;
            cx.notify();
        });
    };
    Some(occluding_page(
        "app-volume-page",
        true,
        dismiss.clone(),
        claim_presses(
            div()
                .id("app-volume-popover")
                .absolute()
                .left(px(left))
                .map(|popup| {
                    if flip {
                        popup.bottom(viewport.height - above)
                    } else {
                        popup.top(below)
                    }
                })
                .w(px(width))
                .max_h(px(height))
                .flex()
                .flex_col()
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::SURFACE)
                .border_1()
                .border_color(theme::BORDER_STRONG)
                .overflow_hidden()
                .child(scroll_region(
                    "app-volume-scrollbar",
                    &popup.scroll,
                    ScrollbarAxis::Vertical,
                    div()
                        .id("app-volume-scroll")
                        .min_h(px(theme::SPACE_6 + 2. * theme::SPACE_2))
                        .max_h(px((height - 2. * theme::HAIRLINE_W).max(0.)))
                        .p(px(theme::SPACE_3))
                        .pr(px(theme::SPACE_6 + theme::SPACE_4))
                        .track_scroll(&popup.scroll)
                        .restrict_scroll_to_axis()
                        .overflow_y_scroll()
                        .child(panel),
                ))
                .child(
                    div()
                        .absolute()
                        .top(px(theme::SPACE_1))
                        .right(px(theme::SPACE_2))
                        .child(
                            controls::button("app-volume-close", t!("Close"))
                                .icon(ActionIcon::Cancel)
                                .icon_only()
                                .tooltip(t!("Close"))
                                .variant(ButtonVariant::Ghost)
                                .track_focus(&popup.focus)
                                .on_click(move |_, _, cx| dismiss(cx)),
                        ),
                )
                .gpui_test_observe(),
        ),
    ))
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;
