//! Desktop projection and window builders on top of the shared service harness.
#[cfg(feature = "gpui-test")]
use crate::service::ServiceRuntime;
use crate::service::{AppHandle, AppSnapshot};
#[cfg(feature = "gpui-test")]
use crate::ui::state::UiState;
use crate::ui::state::initial_snapshot;
#[cfg(feature = "gpui-test")]
use gpui_kit::test::TestWindowExt;
pub use moiren_service::test_harness::{finish_service, spawn_service, wait_for, wait_until};
use std::sync::Arc;
#[cfg(feature = "gpui-test")]
use std::time::Duration;

/// Wall-clock quiesce budget for [`settle_panels`]: how long the panel width
/// springs need to land within a pixel of their target when animations run in
/// real time. Linked assumption, not a free parameter: it is sized against
/// `PANEL_SPRING` (`ui::shell::sidebar`, stiffness 320 / damping 30 / mass 1)
/// sweeping the inspector's 280pt width. If the spring constants or the
/// animated widths change, re-estimate this budget — all settle_panels call
/// sites (~87 across the page and shell test suites) inherit the new value.
#[cfg(feature = "gpui-test")]
const SETTLE_QUIESCE: Duration = Duration::from_millis(900);

/// Blocks for the service's first published snapshot (2s budget, as
/// `ui::state::initial_snapshot`).
pub fn initial_projection(handle: &AppHandle) -> Arc<AppSnapshot> {
    initial_snapshot(handle).unwrap()
}

/// Panel springs animate in real time; tests that toggle panels must let the
/// widths settle before clicking handles or measuring canvas geometry. Sleeps
/// [`SETTLE_QUIESCE`] first — see that constant for the spring linkage.
#[cfg(feature = "gpui-test")]
pub fn settle_panels(cx: &mut gpui_kit::VisualTestContext) {
    std::thread::sleep(SETTLE_QUIESCE);
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
    });
}

/// One cached-path frame: notified views re-render, unnotified cached
/// subtrees replay their paint. `render_frame` refreshes the whole window and
/// would rebuild every panel regardless of the caches.
#[cfg(all(test, feature = "gpui-test"))]
pub fn cached_frame(cx: &mut gpui_kit::VisualTestContext) {
    cx.update(|window, cx| {
        window.simulate_next_frame(cx);
        window.draw(cx).clear(cx);
    });
}

/// Polls the service state and renders frames until no request is pending.
#[cfg(all(test, feature = "gpui-test"))]
pub fn poll_until_idle(
    view: &gpui_kit::Entity<super::StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
) {
    wait_until(Duration::from_secs(2), || {
        let pending = view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            shell.state.read(cx).pending_request
        });
        cx.update(|window, cx| window.render_frame(cx));
        !pending
    });
}

/// Switches the shell to `page` and renders one frame.
#[cfg(all(test, feature = "gpui-test"))]
pub fn show_page(
    view: &gpui_kit::Entity<super::StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    page: crate::ui::pages::Page,
) {
    view.update(cx, |shell, cx| shell.set_page(page, cx));
    cx.update(|window, cx| window.render_frame(cx));
}

/// Polls the service until `predicate` holds for the published graph snapshot.
#[cfg(all(test, feature = "gpui-test"))]
pub fn wait_for_graph_state(
    view: &gpui_kit::Entity<super::StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    predicate: impl Fn(&crate::service::GraphSnapshot) -> bool,
) {
    wait_until(Duration::from_secs(3), || {
        view.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            predicate(&shell.state.read(cx).snapshot.graph)
        })
    });
}

/// Dispatches `GraphEdit::AddNode` and waits for the newly created node to
/// appear in the published snapshot, returning its id.
#[cfg(all(test, feature = "gpui-test"))]
pub fn add_node_of_kind(
    view: &gpui_kit::Entity<super::StudioShell>,
    cx: &mut gpui_kit::VisualTestContext,
    kind: moiren_core::graph::NodeKind,
    channels: usize,
) -> moiren_core::graph::NodeId {
    let existing: std::collections::BTreeSet<_> = view.update(cx, |shell, cx| {
        let ids = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .map(|node| node.id())
            .collect();
        shell.state.update(cx, |state, _| {
            state.dispatch(crate::service::AppRequest::EditGraph(
                crate::service::GraphEdit::AddNode { kind, channels },
            ));
        });
        ids
    });
    wait_for(Duration::from_secs(3), || {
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
                .find(|node| node.kind() == kind && !existing.contains(&node.id()))
                .map(|node| node.id())
        })
    })
}

/// Builds the production shell against a caller-owned service and state
/// (custom drivers, mutated snapshots): init, window, first frame.
#[cfg(feature = "gpui-test")]
pub fn shell_with_state(
    cx: &mut gpui_kit::TestAppContext,
    state: gpui_kit::Entity<UiState>,
) -> (
    gpui_kit::Entity<super::StudioShell>,
    &mut gpui_kit::VisualTestContext,
) {
    cx.update(gpui_kit::init);
    cx.add_window_view(|window, cx| test_shell_body(state, window, cx))
}

/// Standard headless shell: inits gpui, spawns the core-driver service,
/// waits for the initial snapshot and opens the real window view.
#[cfg(feature = "gpui-test")]
pub fn test_shell(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    gpui_kit::Entity<super::StudioShell>,
    &mut gpui_kit::VisualTestContext,
    ServiceRuntime,
) {
    test_shell_with(cx, crate::service::ServiceContext::default())
}

/// The same shell over a caller-built service context, so suites can seed
/// domains the default context starts empty (the plugin library, for one).
#[cfg(feature = "gpui-test")]
pub fn test_shell_with(
    cx: &mut gpui_kit::TestAppContext,
    context: crate::service::ServiceContext,
) -> (
    gpui_kit::Entity<super::StudioShell>,
    &mut gpui_kit::VisualTestContext,
    ServiceRuntime,
) {
    use gpui_kit::AppContext;
    cx.update(gpui_kit::init);
    let runtime = ServiceRuntime::spawn_with_context(crate::service::CoreDriver, context).unwrap();
    let handle = runtime.handle();
    let snapshot = initial_projection(&handle);
    let state = cx.new(|_| UiState::new(handle, snapshot));
    let (view, cx) = cx.add_window_view(|window, cx| test_shell_body(state, window, cx));
    (view, cx, runtime)
}

/// Builds the 4-node `Source -> Gain(0.0) -> Pan(0.0) -> Sink` chain for tests
/// that exercise DSP gain/pan controls or multi-hop wiring.
#[cfg(test)]
pub(crate) fn chain_with_gain_pan() -> crate::service::ServiceGraph {
    use crate::service::{
        BuiltinState, CompressorState, GraphNodeState, InputSelection, MixerState, ServiceGraph,
    };
    use moiren_core::graph::{LogicalGraph, NodeKind, SendParams};

    let mut graph = LogicalGraph::new();
    let chain = [
        NodeKind::Source,
        NodeKind::Gain,
        NodeKind::Pan,
        NodeKind::Sink,
    ];
    let mut ids = Vec::new();
    for kind in chain {
        ids.push(graph.create_node(kind, 2).expect("4-node test chain"));
    }
    for pair in ids.windows(2) {
        graph
            .connect(
                graph.get_node(pair[0]).unwrap().outputs()[0].id(),
                graph.get_node(pair[1]).unwrap().inputs()[0].id(),
                SendParams::default(),
            )
            .expect("4-node test chain");
    }
    let nodes = graph
        .nodes()
        .iter()
        .map(|node| GraphNodeState {
            id: node.id(),
            label: crate::service::default_label(node.kind()).into(),
            gain: if node.kind() == NodeKind::Gain {
                0.0
            } else {
                1.0
            },
            pan: 0.0,
            mono: false,
            swap: false,
            mixer: MixerState::default(),
            compressor: CompressorState::default(),
            builtin: BuiltinState::for_kind(node.kind()),
            source: (node.kind() == NodeKind::Source).then_some(InputSelection::Tone {
                frequency_hz: 440.0,
            }),
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: (node.kind() == NodeKind::MediaPlaylist)
                .then_some(crate::service::MediaState::empty()),
        })
        .collect();
    let mut service = ServiceGraph::default();
    service.replace(graph, nodes).expect("4-node test chain");
    service
}

/// Standard headless shell seeded with [`chain_with_gain_pan`].
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) fn test_shell_with_gain_pan(
    cx: &mut gpui_kit::TestAppContext,
) -> (
    gpui_kit::Entity<super::StudioShell>,
    &mut gpui_kit::VisualTestContext,
    ServiceRuntime,
) {
    let mut context = crate::service::ServiceContext::default();
    context.graph = chain_with_gain_pan();
    test_shell_with(cx, context)
}

/// The shell under test must never persist to the developer's real
/// configuration; `StudioShell::new` still reads it for density and language,
/// but preference writes are disabled.
#[cfg(feature = "gpui-test")]
fn test_shell_body(
    state: gpui_kit::Entity<UiState>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<super::StudioShell>,
) -> super::StudioShell {
    let mut shell = super::StudioShell::new(state, window, cx, None);
    shell.preferences.path = None;
    shell.autosave.path = None;
    shell
}
