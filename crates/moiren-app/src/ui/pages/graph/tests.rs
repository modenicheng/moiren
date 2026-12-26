use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Bounds, Entity, Modifiers, MouseButton, PinchEvent, Pixels, Point, ScrollDelta,
    ScrollWheelEvent, TouchPhase, VisualTestContext, point, px, size,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ui::UiState;
use crate::ui::pages;
use crate::ui::pages::graph::graph_canvas::{CanvasFrame, CanvasWorld};
use crate::ui::shell::test_harness::{
    add_node_of_kind, cached_frame, finish_service, initial_projection, settle_panels,
    shell_with_state, spawn_service, test_shell, test_shell_with, wait_for, wait_for_graph_state,
    wait_until,
};
use crate::ui::shell::{Camera, StudioShell};

#[cfg(windows)]
mod application_fader;
mod camera_and_selection;
mod ducker;
mod expander;
mod inspector;
mod media_card;
mod media_clear;
mod media_cover;
mod media_drag;
mod media_drop;
mod media_fader;
mod media_harness;
mod media_import;
mod media_inspector;
mod media_live;
mod media_playlist_menu;
mod media_scrollbar;
mod media_seek;
mod media_tooltip;
mod menus;
mod meters_and_cache;
mod plugin_buses;
mod plugins;
mod sidechain_inspector;
mod virtual_inputs;
mod wiring;

use inspector::preset_library_fixture;
use meters_and_cache::{census_shapes, controls_rebuilds, publish_snapshot, world_projections};
#[cfg(windows)]
use virtual_inputs::virtual_input_shell;

fn render(cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.find("graph-canvas-input").bounds()
    })
}

fn canvas_frame(view: &Entity<StudioShell>, cx: &mut VisualTestContext) -> CanvasFrame {
    let bounds = render(cx);
    view.update(cx, |shell, cx| {
        let world = CanvasWorld::positioned(
            &shell.state.read(cx).snapshot,
            &shell.graph_view.node_positions,
            &shell.graph_view.source_classes,
        );
        CanvasFrame::new(std::sync::Arc::new(world), shell.graph_view.camera, bounds)
    })
}

fn node_position(frame: &CanvasFrame, index: usize) -> Point<Pixels> {
    let card = frame.nodes[index].card;
    frame.bounds.origin
        + point(
            px(card.origin.x + card.size.width / 2.),
            px(card.origin.y + 20. * frame.camera.zoom),
        )
}

/// Dispatch an `AddNode` edit and wait for the service to acknowledge it.
fn add_node(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    kind: moiren_core::graph::NodeKind,
) -> moiren_core::graph::NodeId {
    add_node_of_kind(view, cx, kind, 2)
}

fn wire_position(frame: &CanvasFrame, index: usize) -> Point<Pixels> {
    let geometry = &frame.wires[index];
    let middle = geometry.points.len() / 2;
    let midpoint = if geometry.points.len() == 2 {
        let [start, end] = geometry.points.as_slice() else {
            unreachable!()
        };
        ((start.0 + end.0) / 2., (start.1 + end.1) / 2.)
    } else {
        geometry.points[middle]
    };
    frame.bounds.origin + point(px(midpoint.0), px(midpoint.1))
}

fn assert_close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.01, "{actual} != {expected}");
}

fn wait_for_graph(
    view: &Entity<StudioShell>,
    cx: &mut VisualTestContext,
    predicate: impl Fn(&crate::service::GraphSnapshot) -> bool,
) {
    wait_for_graph_state(view, cx, predicate);
    render(cx);
}

/// Drives animation frames until the graph page's panel springs stop moving
/// the layout: the page bounds and the library handle hold still across a
/// short real-time window. The wait is deadline-bounded and returns as soon
/// as the springs rest instead of sleeping for a fixed duration.
fn wait_for_graph_panels_to_settle(cx: &mut VisualTestContext) {
    let mut last_geometry = None;
    let mut stable_since = None;
    wait_until(Duration::from_secs(3), || {
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        let geometry = cx.update(|window, _| {
            let page = window.find("graph-page").bounds();
            let library_toggle = window.find("library-toggle").bounds();
            [
                f32::from(page.origin.x),
                f32::from(page.origin.y),
                f32::from(page.size.width),
                f32::from(page.size.height),
                f32::from(library_toggle.origin.x),
                f32::from(library_toggle.size.width),
            ]
        });
        if last_geometry != Some(geometry) {
            last_geometry = Some(geometry);
            stable_since = Some(Instant::now());
            return false;
        }
        stable_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(50))
    });
}
