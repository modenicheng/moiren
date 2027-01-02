//! Left-hand node-library sidebar and shared side-panel chrome (spring width
//! sleeve + protruding collapse handle). The right-hand inspector lives in its
//! own standalone GPUI view entity under [`crate::ui::inspector::InspectorView`].

use super::*;
use crate::ui::shell::panel::{CachedPanel, PanelHost, PublishRef};
use crate::ui::widgets::overlay_scrollbar::overlay_scrollbar;
use crate::ui::widgets::smooth_scroll::SmoothScroll;
use gpui_kit::base::ScrollbarAxis;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LibraryTab {
    #[default]
    Nodes,
    Plugins,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PluginGroupMode {
    #[default]
    Category,
    Vendor,
    Flat,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum LibraryPopover {
    Filter { anchor: Bounds<Pixels> },
    More { anchor: Bounds<Pixels> },
}

/// The node-library panel behind [`PanelHost`], rebuilt only when its inputs
/// changed.
pub(crate) struct LibraryPanel;

#[derive(PartialEq)]
pub(crate) struct LibraryKey {
    snapshot: PublishRef<crate::service::AppSnapshot>,
    pending_spawn: bool,
    compact: bool,
    width: f32,
    tab: LibraryTab,
    node_search: SharedString,
    plugin_search: SharedString,
    plugin_format: Option<moiren_plugins::spec::PluginFormat>,
    plugin_group: PluginGroupMode,
    collapsed_revision: u64,
    selected_plugin: Option<String>,
    show_unsupported: bool,
    replace_target: Option<moiren_core::graph::NodeId>,
    scroll: Pixels,
    plugin_scroll: Pixels,
}

fn library_key(shell: &StudioShell, cx: &App) -> LibraryKey {
    LibraryKey {
        snapshot: PublishRef::new(std::sync::Arc::clone(&shell.state.read(cx).snapshot)),
        pending_spawn: shell.graph_view.pending_node_spawn.is_some(),
        compact: shell.chrome.compact,
        width: shell.library.width,
        tab: shell.library.tab,
        node_search: shell.graph_view.node_search.read(cx).value(),
        plugin_search: shell.library.plugin_search.read(cx).value(),
        plugin_format: shell.library.plugin_format,
        plugin_group: shell.library.plugin_group,
        collapsed_revision: shell.library.collapsed_revision,
        selected_plugin: shell.library.selected_plugin.clone(),
        show_unsupported: shell.library.show_unsupported,
        replace_target: shell.library.replace_target,
        scroll: shell.library.scroll.offset().y,
        plugin_scroll: shell
            .library
            .plugin_scroll
            .0
            .borrow()
            .base_handle
            .offset()
            .y,
    }
}

pub(crate) type LibraryPanelHost = PanelHost<LibraryPanel>;

impl CachedPanel for LibraryPanel {
    type Owner = StudioShell;
    type Key = LibraryKey;

    fn key(&self, shell: &Self::Owner, cx: &App) -> Self::Key {
        library_key(shell, cx)
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        super::graph::library_body(shell, cx).into_any_element()
    }

    fn observe_nested(
        &self,
        owner: &Entity<Self::Owner>,
        cx: &mut Context<PanelHost<Self>>,
    ) -> Vec<Subscription> {
        let (node_search, plugin_search) = owner.read_with(cx, |shell, _| {
            (
                shell.graph_view.node_search.clone(),
                shell.library.plugin_search.clone(),
            )
        });
        vec![
            cx.observe(&node_search, |host, _, cx| host.notify_nested(cx)),
            cx.observe(&plugin_search, |host, _, cx| host.notify_nested(cx)),
        ]
    }
}

/// The library's icon rail: keeps its own minimal key so browser-only edits
/// don't rebuild the rail.
pub(crate) struct LibraryRailPanel;

#[derive(PartialEq)]
pub(crate) struct LibraryRailKey {
    pending_spawn: bool,
    compact: bool,
    rail_scroll: Pixels,
}

pub(crate) type LibraryRailPanelHost = PanelHost<LibraryRailPanel>;

impl CachedPanel for LibraryRailPanel {
    type Owner = StudioShell;
    type Key = LibraryRailKey;

    fn key(&self, shell: &Self::Owner, _cx: &App) -> Self::Key {
        LibraryRailKey {
            pending_spawn: shell.graph_view.pending_node_spawn.is_some(),
            compact: shell.chrome.compact,
            rail_scroll: shell.library.rail_scroll.offset().y,
        }
    }

    fn render(
        &self,
        shell: &mut Self::Owner,
        _window: &mut Window,
        cx: &mut Context<Self::Owner>,
    ) -> AnyElement {
        super::graph::library_rail(shell, cx).into_any_element()
    }
}

/// Panel motion: quick with a slight, damped overshoot and no wobble.
const PANEL_SPRING: SpringConfig = SpringConfig::new(320., 30., 1.);
const HANDLE_WIDTH: f32 = 18.;
const HANDLE_HEIGHT: f32 = 56.;

/// The node library's shell-owned state (design 20 §4): both hosts' scroll
/// containers, browser state, and their cached panel hosts.
pub(crate) struct LibraryState {
    pub(crate) scroll: ScrollHandle,
    pub(crate) rail_scroll: ScrollHandle,
    pub(crate) panel: Entity<LibraryPanelHost>,
    pub(crate) rail_panel: Entity<LibraryRailPanelHost>,
    pub(crate) width: f32,
    pub(crate) tab: LibraryTab,
    pub(crate) plugin_search: Entity<component::input::InputState>,
    pub(crate) plugin_format: Option<moiren_plugins::spec::PluginFormat>,
    pub(crate) plugin_group: PluginGroupMode,
    pub(crate) collapsed_groups: std::collections::BTreeSet<String>,
    pub(crate) collapsed_revision: u64,
    pub(crate) selected_plugin: Option<String>,
    pub(crate) show_unsupported: bool,
    pub(crate) replace_target: Option<moiren_core::graph::NodeId>,
    pub(crate) plugin_scroll: UniformListScrollHandle,
    pub(crate) popover: Option<LibraryPopover>,
}

struct LibraryResize;
impl gpui_kit::Render for LibraryResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::Empty
    }
}

const LIBRARY_RESIZE_REACH: f32 = 4.;

pub(crate) fn library_host(
    shell: &StudioShell,
    _window: &Window,
    cx: &Context<StudioShell>,
) -> Stateful<Div> {
    let this = cx.entity();
    let host_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure_host = host_bounds.clone();
    let resize_shell = this.clone();
    div()
        .id("library-host")
        .relative()
        .flex()
        .flex_none()
        .h_full()
        .child(
            canvas(
                move |bounds, _, _| measure_host.set(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(panel(
            "library-rail-width",
            !shell.chrome.sidebar_open,
            theme::LIBRARY_RAIL_WIDTH,
            div()
                .relative()
                .size_full()
                .child(SmoothScroll::new(
                    "smooth-scroll-library-rail",
                    &shell.library.rail_scroll,
                    shell
                        .library
                        .rail_panel
                        .clone()
                        .cached(StyleRefinement::default().size_full())
                        .into_any_element(),
                ))
                .child(overlay_scrollbar(
                    &shell.library.rail_scroll,
                    "scrollbar-library-rail",
                    ScrollbarAxis::Vertical,
                ))
                .into_any_element(),
        ))
        .child(panel(
            "library-panel-width",
            shell.chrome.sidebar_open,
            shell.library.width,
            div()
                .id("session-io-panel")
                .flex()
                .flex_col()
                .flex_none()
                .h_full()
                .w_full()
                .bg(theme::surface::PANEL)
                .border_r_1()
                .border_color(theme::border::DEFAULT)
                .child(super::graph::library_tabs(shell, cx))
                .child(super::graph::library_header(shell, cx))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(match shell.library.tab {
                            LibraryTab::Nodes => SmoothScroll::new(
                                "smooth-scroll-node-library",
                                &shell.library.scroll,
                                shell
                                    .library
                                    .panel
                                    .clone()
                                    .cached(StyleRefinement::default().size_full())
                                    .into_any_element(),
                            )
                            .into_any_element(),
                            LibraryTab::Plugins => SmoothScroll::new(
                                "smooth-scroll-plugin-browser",
                                &shell.library.plugin_scroll,
                                shell
                                    .library
                                    .panel
                                    .clone()
                                    .cached(StyleRefinement::default().size_full())
                                    .into_any_element(),
                            )
                            .into_any_element(),
                        })
                        .when(shell.library.tab == LibraryTab::Nodes, |d| {
                            d.child(overlay_scrollbar(
                                &shell.library.scroll,
                                "scrollbar-node-library",
                                ScrollbarAxis::Vertical,
                            ))
                        })
                        .when(
                            shell.library.tab == LibraryTab::Plugins
                                && super::graph::plugin_list_has_rows(shell, cx),
                            |d| {
                                let base =
                                    shell.library.plugin_scroll.0.borrow().base_handle.clone();
                                d.child(overlay_scrollbar(
                                    &base,
                                    "scrollbar-plugin-browser",
                                    ScrollbarAxis::Vertical,
                                ))
                            },
                        ),
                )
                .gpui_test_observe()
                .into_any_element(),
        ))
        .when(shell.chrome.sidebar_open, |host| {
            host.child(
                div()
                    .id("library-resize")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-LIBRARY_RESIZE_REACH))
                    .w(px(LIBRARY_RESIZE_REACH * 2. + 1.))
                    .cursor_ew_resize()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_drag(LibraryResize, |_, _, _, cx| cx.new(|_| LibraryResize))
                    .on_drag_move(move |event: &DragMoveEvent<LibraryResize>, _, cx| {
                        let host = host_bounds.get();
                        if host.size.width <= px(0.) {
                            return;
                        }
                        let width = f32::from(event.event.position.x - host.left())
                            .clamp(theme::LIBRARY_MIN_WIDTH, theme::LIBRARY_MAX_WIDTH);
                        resize_shell.update(cx, |shell, cx| {
                            shell.library.width = width;
                            cx.notify();
                        });
                    })
                    .gpui_test_observe(),
            )
        })
        .child(edge_handle(
            "library-toggle",
            shell.chrome.sidebar_open,
            Side::Left,
            this,
            Some(
                shell
                    .graph_view
                    .overlays
                    .probe("library-handle")
                    .into_any_element(),
            ),
        ))
}

pub(in crate::ui) enum Side {
    Left,
    Right,
}

/// The animated width sleeve. The inner content keeps its full fixed width so
/// text never reflows mid-animation; the sleeve clips it instead.
pub(in crate::ui) fn panel(
    spring_id: &'static str,
    open: bool,
    width: f32,
    content: AnyElement,
) -> SpringAnimationElement<Div> {
    div()
        .h_full()
        .overflow_hidden()
        .with_spring(
            spring_id,
            SpringAnimation::new(PANEL_SPRING).to(if open { width } else { 0. }),
            |el, width| el.w(px(width.max(0.))),
        )
        .child(div().w(px(width)).h_full().child(content))
}

/// The protruding tab attached to a panel edge. Collapsed it hugs the page
/// border and points toward the panel; expanded it rides the panel edge and
/// points the other way.
pub(in crate::ui) fn edge_handle(
    id: &'static str,
    open: bool,
    side: Side,
    this: Entity<StudioShell>,
    probe: Option<AnyElement>,
) -> impl IntoElement {
    let (pos, icon) = match side {
        Side::Left => (
            base::Button::new(id)
                .right(px(-(HANDLE_WIDTH + 2.)))
                .rounded_r(px(theme::RADIUS_MD)),
            if open {
                ActionIcon::ChevronLeft
            } else {
                ActionIcon::ChevronRight
            },
        ),
        Side::Right => (
            base::Button::new(id)
                .left(px(-(HANDLE_WIDTH + 2.)))
                .rounded_l(px(theme::RADIUS_MD)),
            if open {
                ActionIcon::ChevronRight
            } else {
                ActionIcon::ChevronLeft
            },
        ),
    };
    pos.aria_expanded(open)
        .absolute()
        .top(relative(0.5))
        .mt(px(-HANDLE_HEIGHT / 2.))
        .w(px(HANDLE_WIDTH))
        .h(px(HANDLE_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::surface::RAISED)
        .border_1()
        .border_color(theme::border::STRONG)
        .text_color(theme::border::FOCUS)
        .cursor_pointer()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .hover(|style| style.bg(theme::surface::HOVER))
        .focus_visible(|style| style.border_2().border_color(theme::border::FOCUS))
        .when_some(probe, |handle, probe| handle.child(probe))
        .child(
            component::Icon::default()
                .path(icon.path())
                .size(px(theme::ICON_SM))
                .text_color(theme::border::FOCUS),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            this.update(cx, |shell, cx| {
                match side {
                    Side::Left => {
                        shell.chrome.sidebar_open = !shell.chrome.sidebar_open;
                        if !shell.chrome.sidebar_open {
                            shell.library.popover = None;
                        }
                        if shell.chrome.compact && shell.chrome.sidebar_open {
                            shell.chrome.inspector_open = false;
                        }
                    }
                    Side::Right => {
                        shell.chrome.inspector_open = !shell.chrome.inspector_open;
                        if shell.chrome.compact && shell.chrome.inspector_open {
                            shell.chrome.sidebar_open = false;
                        }
                    }
                }
                cx.notify();
            });
        })
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;
