use super::super::{Page, WorkspaceView};
use super::model::reorder;
use super::routing::{IO_COLLAPSED_H, IO_EXPANDED_H};
use crate::service::test_support::plugin_with_roles;
use crate::ui::editors::{PAN_STEP, fader_readout_gain};
use crate::ui::shell::StudioShell;
use crate::ui::shell::test_harness::{
    add_node_of_kind, finish_service, poll_until_idle, settle_panels, shell_with_state, show_page,
    test_shell, test_shell_with, wait_until,
};
use crate::ui::widgets::fader::{FaderScale, send_gain};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Entity, Modifiers, MouseButton, MouseMoveEvent, Pixels, PlatformInput, ScrollDelta,
    ScrollWheelEvent, SharedString, TestAppContext, VisualTestContext, point, px, size,
};
use moiren_core::graph::{EdgeId, NodeId, NodeKind, PortId};
use moiren_plugins::spec::PluginBusRole;
use std::time::Duration;

mod faders_and_editors;
mod layout_and_controls;
mod meters;
mod routing;
mod sidechain;

fn poll(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    poll_until_idle(view, cx);
}

fn show_mixer(view: &Entity<StudioShell>, cx: &mut VisualTestContext) {
    view.update(cx, |shell, _| {
        shell.chrome.inspector_open = false;
    });
    show_page(view, cx, Page::Mixer);
}

fn add_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    kind: NodeKind,
    channels: usize,
) -> NodeId {
    let id = add_node_of_kind(view, cx, kind, channels);
    cx.update(|window, cx| window.render_frame(cx));
    id
}
