use std::collections::BTreeMap;

use moiren_i18n::t;

use super::*;
use crate::service::{GraphEdit, InputSelection, PluginAssignment, RequestId};
use crate::ui::pages::graph::node_catalog::NodeTemplate;
use crate::ui::presentation::failure_text;
use crate::ui::presentation::plugins::{
    PluginCategory, channel_summary, class_matches, descriptor_matches, format_name,
    normalize_category, scan_error, scan_phase_text, unsupported_reason,
};
use crate::ui::shell::sidebar::{LibraryPopover, LibraryTab, PluginGroupMode};
use crate::ui::state::UiFailure;
use crate::ui::widgets::anchored_popover;
use crate::ui::widgets::layout::{NoticeBlock, PopoverSurface, RoutingTag, SectionTitle};
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use crate::ui::widgets::overlay_scrollbar::notify_owner;
use moiren_core::graph::{NodeId, NodeKind};
use moiren_plugins::spec::{PluginBusLayout, PluginFormat};
use moiren_ui_kit::widgets::segmented::{Segment, SegmentedControl};

const PLUGIN_ROW_HEIGHT: f32 = 26.;

#[derive(Clone)]
pub(crate) struct PendingNodeSpawn {
    request: RequestId,
    previous: Vec<NodeId>,
    position: (f32, f32),
    kind: PendingSpawnKind,
}

#[derive(Clone)]
enum PendingSpawnKind {
    Template(NodeTemplate),
    Plugin,
}

#[derive(Clone)]
pub(crate) struct PluginDragItem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) format: PluginFormat,
    pub(crate) channels: usize,
    /// Extra inputs the descriptor declares — every bus in its
    /// `aux_inputs` table, sidechain-kind on the card whichever term each
    /// later reads; the drag ghost carries the input count the drop's port
    /// sync will create (design 27).
    pub(crate) sidechain_inputs: usize,
}

/// Extra inputs a plugin drag ghost advertises: every bus the descriptor's
/// `aux_inputs` table declares — the same table the drop's port sync reads
/// — so the ghost carries the input count the created card will have
/// (design 27). The ghost draws shapes and a count only; which of these
/// inputs the dropped card names `SC` and which `AUX` is
/// `ui::ports::input_mark`'s call.
pub(super) fn ghost_sidechain_inputs(buses: &PluginBusLayout) -> usize {
    buses.aux_inputs.len()
}

struct TemplateDragGhost(NodeTemplate, f32);

impl Render for TemplateDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::ui::pages::graph::graph_canvas_view::node_drag_preview(self.0, self.1)
    }
}

struct PluginDragGhost(PluginDragItem, f32);

impl Render for PluginDragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::ui::pages::graph::graph_canvas_view::plugin_drag_preview(
            self.0.name.clone(),
            format_name(self.0.format).into_owned(),
            self.0.channels,
            self.0.sidechain_inputs,
            self.1,
        )
    }
}

pub(crate) fn library_tabs(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let tab = shell.library.tab;
    let state = shell.state.read(cx);
    let plugin_count = state.snapshot.plugins.entries().count();
    let this = cx.entity();

    div()
        .id("library-tabs")
        .flex_none()
        .w_full()
        .px(px(theme::RAIL_PAD))
        .pt(px(theme::SPACE_3))
        .pb(px(theme::SPACE_2))
        .child(
            SegmentedControl::new("library-tabs-group")
                .size(ControlSize::Xs)
                .fill(true)
                .quiet(true)
                .item(
                    Segment::new(t!("Nodes"), tab == LibraryTab::Nodes, {
                        let this = this.clone();
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                shell.library.tab = LibraryTab::Nodes;
                                shell.library.replace_target = None;
                                shell.library.popover = None;
                                cx.notify();
                            });
                        }
                    })
                    .id("library-tab-nodes"),
                )
                .item(
                    Segment::new(
                        if plugin_count > 0 {
                            format!("{} ({plugin_count})", t!("Plugins")).into()
                        } else {
                            t!("Plugins")
                        },
                        tab == LibraryTab::Plugins,
                        move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                shell.library.tab = LibraryTab::Plugins;
                                shell.library.popover = None;
                                cx.notify();
                            });
                        },
                    )
                    .id("library-tab-plugins"),
                ),
        )
        .gpui_test_observe()
}

pub(crate) fn library_header(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    match shell.library.tab {
        LibraryTab::Nodes => div()
            .px(px(theme::RAIL_PAD))
            .pt(px(0.))
            .pb(px(theme::SPACE_2))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(crate::ui::widgets::text_input(&shell.graph_view.node_search).id("node-search"))
            .into_any_element(),
        LibraryTab::Plugins => plugins_header(shell, cx).into_any_element(),
    }
}

pub(crate) fn library_body(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    match shell.library.tab {
        LibraryTab::Nodes => nodes_list_content(shell, cx).into_any_element(),
        LibraryTab::Plugins => plugins_list_content(shell, cx).into_any_element(),
    }
}

fn nodes_list_content(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    use controls::*;
    let query = shell.graph_view.node_search.read(cx).value();
    let mut items = div()
        .id("node-library-items")
        .flex()
        .flex_col()
        .gap(px(theme::SPACE_1))
        .pb(px(theme::SPACE_3));
    let mut group = "";
    let mut count = 0;
    for template in NodeTemplate::ALL
        .into_iter()
        .filter(|template| template.matches(&query))
    {
        count += 1;
        if group != template.group() {
            group = template.group();
            items = items.child(
                div()
                    // 14 px: template-group label's separation from the
                    // group above it, off the spacing grid.
                    .mt(px(14.))
                    .mb(px(theme::SPACE_0_5))
                    // The rail-level title in its muted voice: the 16 px
                    // scroll inset puts the label on the panel's 16 px rail,
                    // and a template card's own 8 px puts its text on 24.
                    .child(SectionTitle::rail(t!(group)).muted()),
            );
        }
        let enabled = template.kind().is_some() && shell.graph_view.pending_node_spawn.is_none();
        let this = cx.entity();
        let tint = template.tint();
        // One card per template: the tinted icon tile, title and description
        // share a single surface that is itself the click and drag target, so
        // hover, pointer and drop geometry all agree on the same bounds.
        let card = div()
            .id(SharedString::from(format!("add-{}", template.title())))
            .w_full()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .px(px(theme::SPACE_2))
            .py(px(theme::SPACE_1_5))
            .rounded(px(theme::RADIUS_SM))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.))
                    .rounded(px(theme::RADIUS_SM))
                    .bg(if enabled {
                        theme::soft(tint)
                    } else {
                        theme::soft(theme::fg::MUTED)
                    })
                    .child(
                        component::Icon::default()
                            .path(format!("icons/{}.svg", template.icon()))
                            .size(px(15.))
                            .text_color(if enabled { tint } else { theme::fg::MUTED }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(theme::SPACE_0_5))
                    .child(
                        div()
                            .text_role(theme::TextRole::LabelStrong)
                            .text_color(if enabled {
                                theme::fg::PRIMARY
                            } else {
                                theme::fg::MUTED
                            })
                            .child(t!(template.title())),
                    )
                    .child(
                        div()
                            .text_role(theme::TextRole::Label)
                            .text_color(theme::fg::MUTED)
                            .child(t!(template.description())),
                    ),
            )
            .when(enabled, |card| {
                let drag_shell = this.clone();
                card.cursor_pointer()
                    .hover(|style| style.bg(theme::surface::RAISED))
                    .on_click(move |_, _, cx| {
                        this.update(cx, |shell, cx| {
                            shell.spawn_template_at_center(template, cx);
                        });
                    })
                    .on_drag(template, move |template, _, _, cx| {
                        let zoom = drag_shell.read(cx).graph_view.camera.zoom;
                        cx.new(|_| TemplateDragGhost(*template, zoom))
                    })
            })
            .gpui_test_observe();
        // The harness addresses drop origins by `library-{template:?}` while
        // the card answers to `add-{title}`; the wrapper carries the former
        // at exactly the card's bounds.
        items = items.child(
            div()
                .id(SharedString::from(format!("library-{template:?}")))
                .w_full()
                .child(card)
                .gpui_test_observe(),
        );
    }
    if count == 0 {
        items = items.child(label(t!("No matching nodes")));
    }
    // The container scrolls inside the cached panel, so its offset rides
    // LibraryKey; the overlay scrollbar sits beside the cached panel under
    // the shared `flex_1 min_h_0` viewport wrapper in `library_host`.
    div()
        .id("node-library-scroll")
        .flex()
        .flex_col()
        .size_full()
        .px(px(theme::RAIL_PAD))
        .track_scroll(&shell.library.scroll)
        .restrict_scroll_to_axis()
        .overflow_y_scroll()
        .on_scroll_wheel(notify_owner(cx.entity()))
        .child(items)
        .gpui_test_observe()
}

enum BrowserRow {
    GroupHeader {
        key: String,
        title: SharedString,
        count: usize,
        collapsed: bool,
    },
    Usable {
        id: String,
        grouped: bool,
    },
    Unsupported {
        index: usize,
    },
}

/// Emits one collapsible group header per map entry — the map's key order is
/// the browser's group order — followed by the group's plugin rows unless
/// the group is collapsed. `key_prefix` namespaces the collapse key so the
/// Category and Vendor groupings never share collapse state.
fn push_group_rows<S: std::fmt::Display, T>(
    rows: &mut Vec<BrowserRow>,
    groups: BTreeMap<S, (T, Vec<String>)>,
    key_prefix: &str,
    searching: bool,
    collapsed_groups: &std::collections::BTreeSet<String>,
    title: impl Fn(&T) -> SharedString,
) {
    for (sort_key, (group_title, ids)) in groups {
        let key = format!("{key_prefix}{sort_key}");
        let collapsed = !searching && collapsed_groups.contains(&key);
        let count = ids.len();
        rows.push(BrowserRow::GroupHeader {
            key: key.clone(),
            title: title(&group_title),
            count,
            collapsed,
        });
        if !collapsed {
            for id in ids {
                rows.push(BrowserRow::Usable { id, grouped: true });
            }
        }
    }
}

/// The plugin browser's row model: one group header plus its plugin rows per
/// Category (catalog sort key) or Vendor (name) group, the flat list without
/// headers, then the trailing unsupported group when it is shown. A collapsed
/// group emits its header alone — except while searching, which always
/// expands every group so matches stay visible.
fn plugin_browser_rows(
    shell: &StudioShell,
    usable: &[(&str, &crate::service::PluginEntry)],
    unsupported: &[usize],
    group_mode: PluginGroupMode,
    searching: bool,
) -> Vec<BrowserRow> {
    let mut rows: Vec<BrowserRow> = Vec::new();
    match group_mode {
        PluginGroupMode::Category => {
            let mut groups: BTreeMap<usize, (PluginCategory, Vec<String>)> = BTreeMap::new();
            for (id, plugin) in usable {
                let category = normalize_category(&plugin.descriptor);
                groups
                    .entry(category.sort_key())
                    .or_insert_with(|| (category, Vec::new()))
                    .1
                    .push((*id).to_owned());
            }
            push_group_rows(
                &mut rows,
                groups,
                "cat:",
                searching,
                &shell.library.collapsed_groups,
                |category| category.label().into_owned().into(),
            );
        }
        PluginGroupMode::Vendor => {
            let unknown = t!("Unknown vendor").into_owned();
            let mut groups: BTreeMap<String, (String, Vec<String>)> = BTreeMap::new();
            for (id, plugin) in usable {
                let vendor = plugin.descriptor.vendor.trim();
                let label_text = if vendor.is_empty() {
                    unknown.clone()
                } else {
                    vendor.to_owned()
                };
                let sort_key = label_text.to_lowercase();
                groups
                    .entry(sort_key)
                    .or_insert_with(|| (label_text, Vec::new()))
                    .1
                    .push((*id).to_owned());
            }
            push_group_rows(
                &mut rows,
                groups,
                "vnd:",
                searching,
                &shell.library.collapsed_groups,
                |vendor| vendor.as_str().into(),
            );
        }
        PluginGroupMode::Flat => {
            for (id, _) in usable {
                rows.push(BrowserRow::Usable {
                    id: (*id).to_owned(),
                    grouped: false,
                });
            }
        }
    }
    if shell.library.show_unsupported && !unsupported.is_empty() {
        let key = "unsupported".to_owned();
        let collapsed = !searching && shell.library.collapsed_groups.contains(&key);
        rows.push(BrowserRow::GroupHeader {
            key,
            title: t!("Unsupported plugins").into_owned().into(),
            count: unsupported.len(),
            collapsed,
        });
        if !collapsed {
            for index in unsupported {
                rows.push(BrowserRow::Unsupported { index: *index });
            }
        }
    }
    rows
}

fn filtered_plugins<'a>(
    snapshot: &'a crate::service::AppSnapshot,
    filter: Option<PluginFormat>,
    query: &str,
) -> (Vec<(&'a str, &'a crate::service::PluginEntry)>, Vec<usize>) {
    let matches_format = |format| filter.is_none_or(|selected| selected == format);
    let mut usable: Vec<(&str, &crate::service::PluginEntry)> = snapshot
        .plugins
        .entries()
        .filter(|(_, plugin)| {
            matches_format(plugin.descriptor.format)
                && descriptor_matches(&plugin.descriptor, query)
        })
        .collect();
    usable.sort_by(|(id_a, a), (id_b, b)| {
        a.descriptor
            .name
            .to_lowercase()
            .cmp(&b.descriptor.name.to_lowercase())
            .then_with(|| id_a.cmp(id_b))
    });

    let unsupported: Vec<usize> = snapshot
        .plugins
        .unsupported()
        .iter()
        .enumerate()
        .filter_map(|(index, plugin)| {
            (matches_format(plugin.identity.format) && class_matches(&plugin.identity, query))
                .then_some(index)
        })
        .collect();
    (usable, unsupported)
}

pub(crate) fn plugin_list_has_rows(shell: &StudioShell, cx: &App) -> bool {
    let snapshot = &shell.state.read(cx).snapshot;
    if scan_phase_text(snapshot.plugin_scan.phase).is_some() {
        return false;
    }
    let filter = shell.library.plugin_format;
    let query_raw = shell.library.plugin_search.read(cx).value();
    let query = query_raw.trim().to_lowercase();
    let matches_format = |format| filter.is_none_or(|selected| selected == format);
    let has_usable = snapshot.plugins.entries().any(|(_, plugin)| {
        matches_format(plugin.descriptor.format) && descriptor_matches(&plugin.descriptor, &query)
    });
    has_usable
        || (shell.library.show_unsupported
            && snapshot.plugins.unsupported().iter().any(|plugin| {
                matches_format(plugin.identity.format) && class_matches(&plugin.identity, &query)
            }))
}

fn anchor_or_fallback(
    bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    position: Point<Pixels>,
) -> Bounds<Pixels> {
    let rect = bounds.get();
    if rect.size.height > px(0.) {
        rect
    } else {
        Bounds::new(position, size(px(28.), px(28.)))
    }
}

fn plugins_header(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    use controls::*;
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let this = cx.entity();

    let active_replace = shell.library.replace_target.and_then(|node_id| {
        snapshot
            .graph
            .graph
            .get_node(node_id)
            .ok()
            .filter(|n| n.kind() == NodeKind::Plugin)
            .and_then(|_| snapshot.graph.node(node_id))
            .map(|entry| (node_id, crate::ui::presentation::display_label(entry)))
    });

    let mut header = div()
        .px(px(theme::RAIL_PAD))
        .pt(px(0.))
        .pb(px(theme::SPACE_2))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.))
        .border_b_1()
        .border_color(theme::border::HAIRLINE);

    if let Some((_, target_label)) = active_replace {
        let cancel_this = this.clone();
        header = header.child(
            div()
                .id("plugin-replace-banner")
                .w_full()
                .px(px(theme::SPACE_2))
                .py(px(4.))
                .rounded(px(theme::RADIUS_SM))
                .bg(theme::soft(theme::border::FOCUS))
                .border_1()
                .border_color(theme::border::FOCUS)
                .flex()
                .items_center()
                .gap(px(theme::SPACE_1))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_role(theme::TextRole::LabelStrong)
                        .text_color(theme::fg::PRIMARY)
                        .child(t!("Replacing: %{name}", name = target_label)),
                )
                .child(
                    button("plugin-replace-cancel", t!("Cancel replacement"))
                        .icon(ActionIcon::Cancel)
                        .icon_only()
                        .size(ControlSize::Xs)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            cancel_this.update(cx, |shell, cx| {
                                shell.library.replace_target = None;
                                cx.notify();
                            });
                        }),
                )
                .gpui_test_observe(),
        );
    }

    let filter_active = shell.library.plugin_format.is_some()
        || shell.library.plugin_group != PluginGroupMode::Category
        || shell.library.show_unsupported;
    let filter_open = matches!(shell.library.popover, Some(LibraryPopover::Filter { .. }));
    let more_open = matches!(shell.library.popover, Some(LibraryPopover::More { .. }));

    let filter_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure_filter = filter_bounds.clone();
    let filter_this = this.clone();
    let filter_button = button("plugin-filter-toggle", t!("Filter plugins"))
        .icon(ActionIcon::Filter)
        .icon_only()
        .size(ControlSize::Xs);
    let filter_button = if filter_active {
        filter_button.choice(true)
    } else {
        filter_button.quiet_choice(filter_open)
    }
    .on_click(move |event, _, cx| {
        let anchor = anchor_or_fallback(filter_bounds.clone(), event.position());
        filter_this.update(cx, |shell, cx| {
            shell.library.popover =
                if matches!(shell.library.popover, Some(LibraryPopover::Filter { .. })) {
                    None
                } else {
                    Some(LibraryPopover::Filter { anchor })
                };
            cx.notify();
        });
    });

    let more_bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let measure_more = more_bounds.clone();
    let more_this = this.clone();
    let more_button = button("plugin-more-menu-toggle", t!("Plugin options"))
        .icon(ActionIcon::DotsVertical)
        .icon_only()
        .size(ControlSize::Xs)
        .quiet_choice(more_open)
        .on_click(move |event, _, cx| {
            let anchor = anchor_or_fallback(more_bounds.clone(), event.position());
            more_this.update(cx, |shell, cx| {
                shell.library.popover =
                    if matches!(shell.library.popover, Some(LibraryPopover::More { .. })) {
                        None
                    } else {
                        Some(LibraryPopover::More { anchor })
                    };
                cx.notify();
            });
        });

    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(theme::SPACE_1))
        .child(
            div()
                .relative()
                .flex_none()
                .child(
                    canvas(
                        move |bounds, _, _| measure_filter.set(bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(filter_button),
        )
        .child(div().flex_1().min_w_0().child(
            crate::ui::widgets::text_input(&shell.library.plugin_search).id("plugin-search"),
        ))
        .child(
            div()
                .relative()
                .flex_none()
                .child(
                    canvas(
                        move |bounds, _, _| measure_more.set(bounds),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(more_button),
        );

    let plugin_settings = &shell.settings.plugins;
    header
        .child(toolbar)
        .when_some(plugin_settings.dispatch_error.as_ref(), |hdr, error| {
            hdr.child(browser_error(
                "plugin-picker-dispatch-error",
                t!(
                    "Could not submit the plugin request: %{error}",
                    error = failure_text(&UiFailure::Dispatch(error.clone()))
                ),
            ))
        })
        .when_some(plugin_settings.dialog_error.as_deref(), |hdr, error| {
            hdr.child(browser_error(
                "plugin-picker-dialog-error",
                t!("Could not open the plugin picker: %{error}", error = error),
            ))
        })
        .when_some(snapshot.plugin_scan.result.as_ref(), |hdr, result| {
            hdr.when_some(
                match result {
                    crate::service::PluginScanSummary::Error { cause } => Some(t!(
                        "Plugin scan failed: %{error}",
                        error = scan_error(cause)
                    )),
                    _ => None,
                },
                |hdr, error| hdr.child(browser_error("plugin-picker-scan-error", error)),
            )
        })
}

fn plugins_list_content(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let state = shell.state.read(cx);
    let snapshot = &state.snapshot;
    let this = cx.entity();
    let filter = shell.library.plugin_format;
    let group_mode = shell.library.plugin_group;
    let query_raw = shell.library.plugin_search.read(cx).value();
    let query = query_raw.trim().to_lowercase();
    let searching = !query.is_empty();
    let scan_message = scan_phase_text(snapshot.plugin_scan.phase);

    let (usable, unsupported) = filtered_plugins(snapshot, filter, &query);
    let rows = plugin_browser_rows(shell, &usable, &unsupported, group_mode, searching);

    if let Some(message) = &scan_message {
        div()
            .size_full()
            .px(px(theme::RAIL_PAD))
            .py(px(theme::SPACE_3))
            .child(browser_message("plugin-picker-scanning", message.clone()))
            .into_any_element()
    } else if snapshot.plugins.is_empty() && snapshot.plugins.unsupported().is_empty() {
        div()
            .size_full()
            .px(px(theme::RAIL_PAD))
            .py(px(theme::SPACE_3))
            .child(browser_message(
                "plugin-picker-empty",
                t!("No plugins found"),
            ))
            .into_any_element()
    } else if rows.is_empty() {
        div()
            .size_full()
            .px(px(theme::RAIL_PAD))
            .py(px(theme::SPACE_3))
            .child(browser_message(
                "plugin-picker-no-matches",
                t!("No matching plugins"),
            ))
            .into_any_element()
    } else {
        let library = snapshot.plugins.clone();
        let selected_plugin = shell.library.selected_plugin.clone();
        let scroll = &shell.library.plugin_scroll;
        let list_this = this.clone();
        let list = uniform_list("plugin-browser-results", rows.len(), move |range, _, _| {
            range
                .map(|row_index| match &rows[row_index] {
                    BrowserRow::GroupHeader {
                        key,
                        title,
                        count,
                        collapsed,
                    } => {
                        let key = key.clone();
                        let this = list_this.clone();
                        let icon = if *collapsed {
                            ActionIcon::ChevronRight.path()
                        } else {
                            ActionIcon::ChevronDown.path()
                        };
                        div()
                            .id(SharedString::from(format!("plugin-group-{row_index}")))
                            .w_full()
                            .h(px(PLUGIN_ROW_HEIGHT))
                            .px(px(theme::SPACE_2))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(theme::RADIUS_SM))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::surface::RAISED))
                            .on_click(move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    if !shell.library.collapsed_groups.remove(&key) {
                                        shell.library.collapsed_groups.insert(key.clone());
                                    }
                                    shell.library.collapsed_revision =
                                        shell.library.collapsed_revision.wrapping_add(1);
                                    cx.notify();
                                });
                            })
                            .child(
                                component::Icon::default()
                                    .path(icon)
                                    .size(px(12.))
                                    .text_color(theme::fg::SECONDARY),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    // The group title reads as `LabelStrong`
                                    // (audit 03 §3.3: 10 → 12 / 16 / 700).
                                    .text_role(theme::TextRole::LabelStrong)
                                    .text_color(theme::fg::SECONDARY)
                                    .child(title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_role(theme::TextRole::MetricXs)
                                    .text_color(theme::fg::MUTED)
                                    .child(count.to_string()),
                            )
                            .gpui_test_observe()
                            .into_any_element()
                    }
                    BrowserRow::Usable { id, grouped } => {
                        let plugin = library
                            .get(id)
                            .expect("row id belongs to captured plugin library");
                        let descriptor = &plugin.descriptor;
                        let selected = selected_plugin.as_deref() == Some(id.as_str());
                        let name: SharedString = descriptor.name.clone().into();
                        let format_badge = format_name(descriptor.format);
                        let channels = channel_summary(descriptor);
                        let category_label = normalize_category(descriptor).label();
                        let vendor = if descriptor.vendor.trim().is_empty() {
                            t!("Unknown vendor").into_owned()
                        } else {
                            descriptor.vendor.clone()
                        };
                        let tooltip = format!(
                            "{}\n{} · {} · {} · {}\n{}\n{}",
                            descriptor.name,
                            vendor,
                            descriptor.version,
                            format_badge,
                            channels,
                            category_label,
                            descriptor.path.to_string_lossy()
                        );
                        let drag_item = PluginDragItem {
                            id: id.clone(),
                            name: descriptor.name.clone(),
                            format: descriptor.format,
                            channels: descriptor.channels().clamp(1, 256) as usize,
                            sidechain_inputs: ghost_sidechain_inputs(&descriptor.buses),
                        };
                        let click_id = id.clone();
                        let this = list_this.clone();
                        div()
                            .id(SharedString::from(format!("plugin-row-{row_index}")))
                            .aria_label(name.clone())
                            .aria_selected(selected)
                            .w_full()
                            .h(px(PLUGIN_ROW_HEIGHT))
                            .pl(px(if *grouped { 20. } else { 8. }))
                            .pr(px(8.))
                            .rounded(px(theme::RADIUS_SM))
                            .border_1()
                            .border_color(if selected {
                                theme::border::FOCUS
                            } else {
                                theme::surface::TRANSPARENT
                            })
                            .when(selected, |row| row.bg(theme::surface::RAISED))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .hover(|row| row.bg(theme::surface::RAISED))
                            .tooltip(move |window, cx| {
                                component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .on_drag(drag_item, {
                                let drag_shell = this.clone();
                                move |item, _, _, cx| {
                                    let zoom = drag_shell.read(cx).graph_view.camera.zoom;
                                    cx.new(|_| PluginDragGhost(item.clone(), zoom))
                                }
                            })
                            .on_click(move |_, _, cx| {
                                this.update(cx, |shell, cx| {
                                    shell.library.selected_plugin = Some(click_id.clone());
                                    if shell.element_double_clicked(StudioShell::element_key(
                                        "plugin-row",
                                        &click_id,
                                    )) {
                                        shell.activate_plugin_browser_item(&click_id, cx);
                                    }
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_role(theme::TextRole::Label)
                                    .text_color(theme::fg::PRIMARY)
                                    .child(name),
                            )
                            .child(RoutingTag::new(format_badge))
                            .gpui_test_observe()
                            .into_any_element()
                    }
                    BrowserRow::Unsupported { index } => {
                        let plugin = &library.unsupported()[*index];
                        let identity = &plugin.identity;
                        let name: SharedString = if identity.name.is_empty() {
                            identity.module.file_name().map_or_else(
                                || t!("Unknown").into(),
                                |n| n.to_string_lossy().into_owned().into(),
                            )
                        } else {
                            identity.name.clone().into()
                        };
                        let format_badge = format_name(identity.format);
                        let reason = unsupported_reason(&plugin.reason);
                        let tooltip = format!("{name}\n{format_badge}\n{reason}");
                        div()
                            .id(SharedString::from(format!("unsupported-plugin-{index}")))
                            .w_full()
                            .h(px(PLUGIN_ROW_HEIGHT))
                            .pl(px(20.))
                            .pr(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_color(theme::fg::MUTED)
                            .tooltip(move |window, cx| {
                                component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_role(theme::TextRole::Label)
                                    .text_color(theme::fg::MUTED)
                                    .child(name),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_role(theme::TextRole::MetricXs)
                                    .text_color(theme::status::WARNING)
                                    .child(format_badge),
                            )
                            .gpui_test_observe()
                            .into_any_element()
                    }
                })
                .collect()
        })
        .track_scroll(scroll)
        .on_scroll_wheel(notify_owner(this.clone()))
        .size_full();

        // The overlay scrollbar is mounted as a direct sibling under the
        // `flex_1 min_h_0` viewport wrapper in `library_host`.
        div()
            .id("plugin-library-scroll")
            .size_full()
            .px(px(theme::RAIL_PAD))
            .child(list)
            .gpui_test_observe()
            .into_any_element()
    }
}

pub(crate) fn library_popover_overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let Some(popover) = shell.library.popover else {
        return div().into_any_element();
    };
    let this = cx.entity();
    let dismiss = this.clone();
    let dismiss_fn = move |cx: &mut App| {
        dismiss.update(cx, |shell, cx| {
            shell.library.popover = None;
            cx.notify();
        });
    };
    match popover {
        LibraryPopover::Filter { anchor } => {
            let unsupported_total = shell.state.read(cx).snapshot.plugins.unsupported().len();
            let width = 248.;
            let estimated_height = if unsupported_total > 0 { 190. } else { 148. };
            let placed = anchored_popover::under_anchor(
                anchor,
                width,
                estimated_height,
                window.viewport_size(),
            );
            let filter = shell.library.plugin_format;
            let group_mode = shell.library.plugin_group;
            let show_unsupported = shell.library.show_unsupported;
            let toggle_unsup_this = this.clone();
            let surface = PopoverSurface::panel("plugin-filter-surface")
                .width(width)
                .child(SectionTitle::caption(t!("Format")))
                .child(plugin_browser_format_filters(filter, cx))
                .child(SectionTitle::caption(t!("Group by")))
                .child(plugin_browser_group_filters(group_mode, cx))
                .when(unsupported_total > 0, |panel| {
                    panel
                        .child(div().w_full().h(px(1.)).bg(theme::border::HAIRLINE))
                        .child(
                            ActionButton::menu_item(
                                "plugin-browser-toggle-unsupported",
                                if show_unsupported {
                                    t!("Hide unsupported (%{count})", count = unsupported_total)
                                } else {
                                    t!("Show unsupported (%{count})", count = unsupported_total)
                                },
                                Some(show_unsupported),
                            )
                            .on_click(move |_, _, cx| {
                                toggle_unsup_this.update(cx, |shell, cx| {
                                    shell.library.show_unsupported =
                                        !shell.library.show_unsupported;
                                    cx.notify();
                                });
                            }),
                        )
                });
            let box_el = claim_presses(
                div()
                    .id("plugin-filter-popover")
                    .absolute()
                    .left(px(placed.left))
                    .top(px(placed.top))
                    .occlude()
                    .child(surface)
                    .gpui_test_observe(),
            );
            occluding_page("plugin-filter-page", true, dismiss_fn, box_el)
        }
        LibraryPopover::More { anchor } => {
            let snapshot = &shell.state.read(cx).snapshot;
            let scanning = scan_phase_text(snapshot.plugin_scan.phase).is_some();
            let importing = scanning || shell.plugin_import_pending(cx);
            let width = 180.;
            let (pad, gap) = PopoverSurface::menu_metrics();
            let row_h = ControlSize::Small.metrics().height;
            let height = 2. * row_h + gap + 2. * pad;
            let placed =
                anchored_popover::under_anchor(anchor, width, height, window.viewport_size());
            let scan_this = this.clone();
            let loc_this = this.clone();
            let surface = PopoverSurface::menu("plugin-more-surface")
                .width(width)
                .child(
                    ActionButton::menu_item("plugin-scan-now", t!("Scan now"), None)
                        .disabled(importing)
                        .on_click(move |_, _, cx| {
                            scan_this.update(cx, |shell, cx| {
                                shell.library.popover = None;
                                shell.request_plugin_action(
                                    AppRequest::ScanPlugins { force: false },
                                    cx,
                                );
                            });
                        }),
                )
                .child(
                    ActionButton::menu_item("plugin-manage-locations", t!("Locations"), None)
                        .on_click(move |_, window, cx| {
                            loc_this.update(cx, |shell, cx| {
                                shell.library.popover = None;
                                shell.open_plugin_settings(window, cx);
                            });
                        }),
                );
            let box_el = claim_presses(
                div()
                    .id("plugin-more-menu")
                    .absolute()
                    .left(px(placed.left))
                    .top(px(placed.top))
                    .occlude()
                    .child(surface)
                    .gpui_test_observe(),
            );
            occluding_page("plugin-more-page", true, dismiss_fn, box_el)
        }
    }
}

fn plugin_browser_format_filters(filter: Option<PluginFormat>, cx: &Context<StudioShell>) -> Div {
    let this = cx.entity();
    let mut group = SegmentedControl::new("plugin-format-filters")
        .size(ControlSize::Xs)
        .fill(true)
        .quiet(true);
    for (id, format) in [
        ("plugin-format-all", None),
        ("plugin-format-vst3", Some(PluginFormat::Vst3)),
        ("plugin-format-clap", Some(PluginFormat::Clap)),
        ("plugin-format-vst2", Some(PluginFormat::Vst2)),
    ] {
        let this = this.clone();
        let text: SharedString =
            format.map_or_else(|| t!("All").into(), |format| format_name(format).into());
        group = group.item(
            Segment::new(text, filter == format, move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    if shell.library.plugin_format != format {
                        shell.library.plugin_format = format;
                        shell
                            .library
                            .plugin_scroll
                            .0
                            .borrow()
                            .base_handle
                            .set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                });
            })
            .id(id),
        );
    }
    div().w_full().min_w_0().child(group)
}

fn plugin_browser_group_filters(mode: PluginGroupMode, cx: &Context<StudioShell>) -> Div {
    let this = cx.entity();
    let mut group = SegmentedControl::new("plugin-group-filters")
        .size(ControlSize::Xs)
        .fill(true)
        .quiet(true);
    for (id, target, text) in [
        (
            "plugin-group-category",
            PluginGroupMode::Category,
            t!("Category"),
        ),
        ("plugin-group-vendor", PluginGroupMode::Vendor, t!("Vendor")),
        ("plugin-group-flat", PluginGroupMode::Flat, t!("Flat")),
    ] {
        let this = this.clone();
        group = group.item(
            Segment::new(text, mode == target, move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    if shell.library.plugin_group != target {
                        shell.library.plugin_group = target;
                        shell
                            .library
                            .plugin_scroll
                            .0
                            .borrow()
                            .base_handle
                            .set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                });
            })
            .id(id),
        );
    }
    div().w_full().min_w_0().child(group)
}

fn browser_message(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    controls::label(text.clone())
        .id(id)
        .aria_label(text)
        .gpui_test_observe()
}

fn browser_error(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id)
        .aria_label(text.clone())
        .child(NoticeBlock::danger().body(text))
        .gpui_test_observe()
}

/// Collapsed library form: one icon per template in a constant rail beside
/// the detail sleeve. Clicking spawns at the canvas center and dragging pulls
/// the template onto the canvas, exactly like a full row.
pub(crate) fn library_rail(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let this = cx.entity();
    // Place the vertical inset on an inner non-scrolling column so Taffy
    // keeps the full bottom padding inside the scrollable height at the
    // 600 px window floor instead of clipping the last icon flush to the edge.
    let mut content = div()
        .flex()
        .flex_col()
        .items_center()
        .flex_none()
        .w_full()
        .gap(px(theme::SPACE_0_5))
        .py(px(10.));
    for template in NodeTemplate::ALL {
        let enabled = shell.graph_view.pending_node_spawn.is_none();
        let this = this.clone();
        content = content.child(
            div()
                .id(SharedString::from(format!("rail-{template:?}")))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(32.))
                .h(px(32.))
                .rounded(px(theme::RADIUS_SM))
                .child(
                    component::Icon::default()
                        .path(format!("icons/{}.svg", template.icon()))
                        .size(px(theme::ICON_LG))
                        .text_color(if enabled {
                            template.tint().opacity(0.7)
                        } else {
                            theme::fg::MUTED
                        }),
                )
                .when(enabled, |icon| {
                    let drag_shell = this.clone();
                    icon.cursor_pointer()
                        .hover(|style| style.bg(theme::surface::HOVER))
                        .on_click(move |_, _, cx| {
                            this.update(cx, |shell, cx| {
                                shell.spawn_template_at_center(template, cx);
                            });
                        })
                        .on_drag(template, move |template, _, _, cx| {
                            let zoom = drag_shell.read(cx).graph_view.camera.zoom;
                            cx.new(|_| TemplateDragGhost(*template, zoom))
                        })
                })
                .gpui_test_observe(),
        );
    }
    // The rail's outer chrome (width, right border) lives on the rail itself;
    // the single overlay scrollbar is mounted on the outer `library_host`.
    div()
        .id("library-rail")
        .flex_none()
        .w(px(theme::LIBRARY_RAIL_WIDTH))
        .h_full()
        .bg(theme::surface::PANEL)
        .border_r_1()
        .border_color(theme::border::HAIRLINE)
        .track_scroll(&shell.library.rail_scroll)
        .restrict_scroll_to_axis()
        .overflow_y_scroll()
        .on_scroll_wheel(notify_owner(this.clone()))
        .child(content)
        .gpui_test_observe()
}

impl StudioShell {
    fn spawn_template_at_center(&mut self, template: NodeTemplate, cx: &mut Context<Self>) {
        let center = self
            .graph_view
            .canvas_size
            .map(|(width, height)| (width / 2., height / 2.))
            .unwrap_or((320., 220.));
        self.spawn_node(template, self.graph_view.camera.canvas_to_world(center), cx);
    }

    pub(super) fn spawn_node(
        &mut self,
        template: NodeTemplate,
        position: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = template.kind() else {
            return;
        };
        if self.graph_view.pending_node_spawn.is_some()
            || !position.0.is_finite()
            || !position.1.is_finite()
        {
            return;
        }
        let previous = self
            .state
            .read(cx)
            .snapshot
            .graph
            .nodes
            .iter()
            .map(|entry| entry.id)
            .collect();
        if let Ok(request) = self.state.update(cx, |state, _| {
            state.try_dispatch(AppRequest::EditGraph(GraphEdit::AddNode {
                kind,
                channels: 2,
            }))
        }) {
            self.graph_view.camera.adjusted = true;
            self.graph_view.pending_node_spawn = Some(PendingNodeSpawn {
                request,
                previous,
                position,
                kind: PendingSpawnKind::Template(template),
            });
        }
        cx.notify();
    }

    pub(super) fn activate_plugin_browser_item(&mut self, id: &str, cx: &mut Context<Self>) {
        let replace_target = self.library.replace_target;
        if let Some(target) = replace_target {
            let valid_target = {
                let snapshot = &self.state.read(cx).snapshot;
                snapshot
                    .graph
                    .graph
                    .get_node(target)
                    .is_ok_and(|node| node.kind() == NodeKind::Plugin)
            };
            if valid_target {
                self.state.update(cx, |state, _| {
                    if let Some(edit) =
                        crate::ui::inspector::node_inspector::plugins::plugin_bind_edit(
                            &state.snapshot,
                            target,
                            id,
                        )
                    {
                        state.dispatch(AppRequest::EditGraph(edit));
                    }
                });
                self.select_single_node(target);
                self.library.replace_target = None;
                cx.notify();
                return;
            }
            self.library.replace_target = None;
        }
        let center = self
            .graph_view
            .canvas_size
            .map(|(width, height)| (width / 2., height / 2.))
            .unwrap_or((320., 220.));
        let world_pos = self.graph_view.camera.canvas_to_world(center);
        self.spawn_plugin_node(id, world_pos, None, cx);
    }

    pub(super) fn spawn_plugin_node(
        &mut self,
        plugin_id: &str,
        position: (f32, f32),
        target_node: Option<NodeId>,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = target_node {
            self.state.update(cx, |state, _| {
                if let Some(edit) = crate::ui::inspector::node_inspector::plugins::plugin_bind_edit(
                    &state.snapshot,
                    target,
                    plugin_id,
                ) {
                    state.dispatch(AppRequest::EditGraph(edit));
                }
            });
            self.select_single_node(target);
            self.library.replace_target = None;
            cx.notify();
            return;
        }
        if self.graph_view.pending_node_spawn.is_some()
            || !position.0.is_finite()
            || !position.1.is_finite()
        {
            return;
        }
        let (label, channels, previous) = {
            let snapshot = &self.state.read(cx).snapshot;
            let Some(plugin) = snapshot.plugins.get(plugin_id) else {
                return;
            };
            let channels = usize::try_from(plugin.descriptor.channels())
                .unwrap_or(2)
                .clamp(1, 256);
            let previous = snapshot.graph.nodes.iter().map(|entry| entry.id).collect();
            (plugin.descriptor.name.clone(), channels, previous)
        };
        if let Ok(request) = self.state.update(cx, |state, _| {
            state.try_dispatch(AppRequest::EditGraph(GraphEdit::AddPluginNode {
                label,
                channels,
                assignment: PluginAssignment {
                    id: plugin_id.to_owned(),
                    preset: None,
                    preset_program: None,
                },
            }))
        }) {
            self.graph_view.camera.adjusted = true;
            self.graph_view.pending_node_spawn = Some(PendingNodeSpawn {
                request,
                previous,
                position,
                kind: PendingSpawnKind::Plugin,
            });
        }
        cx.notify();
    }

    pub(crate) fn finish_node_spawn(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.graph_view.pending_node_spawn else {
            return;
        };
        let snapshot = self.state.read(cx).snapshot.clone();
        if snapshot.consumed_request_id < pending.request {
            return;
        }
        let pending = self
            .graph_view
            .pending_node_spawn
            .take()
            .expect("checked pending creation");
        if snapshot.graph.last_error.is_some() {
            return;
        }
        let created: Vec<_> = snapshot
            .graph
            .nodes
            .iter()
            .filter(|entry| !pending.previous.contains(&entry.id))
            .collect();
        let [entry] = created.as_slice() else {
            return;
        };
        let id = entry.id;
        self.graph_view.node_positions.insert(id, pending.position);
        // The spawned node is the whole selection: anything selected before
        // must not ride along with the drag that usually follows a spawn.
        self.selection.nodes.clear();
        self.selection.nodes.insert(id);
        self.selection.node = Some(id);
        self.selection.route = None;
        self.open_inspector();
        if let PendingSpawnKind::Template(template) = pending.kind {
            // The template's class rides the node (OBS-style split): tone and
            // unbound nodes need it to know which resources to offer; bound
            // nodes re-derive theirs from the live binding.
            if let Some(class) = template.source_class() {
                self.graph_view.source_classes.insert(id, class);
            }
            let source = match template {
                NodeTemplate::Tone => Some(InputSelection::Tone { frequency_hz: 440. }),
                _ => None,
            };
            // Input/Output templates keep the default label so their card name
            // follows the bound device; other kinds pin the template title.
            let follows_binding = matches!(
                template,
                NodeTemplate::Input
                    | NodeTemplate::VirtualDevice
                    | NodeTemplate::Tone
                    | NodeTemplate::Output
            );
            self.state.update(cx, |state, _| {
                if !follows_binding {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::SetLabel {
                        node: id,
                        label: template.title().into(),
                    }));
                }
                if let Some(source) = source {
                    state.dispatch(AppRequest::EditGraph(GraphEdit::BindSource {
                        node: id,
                        source,
                    }));
                }
            });
        }
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod rail_tests {
    use crate::ui::shell::test_harness::{finish_service, settle_panels, test_shell};
    use crate::ui::theme;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{ScrollDelta, TestAppContext, point, px, size};

    #[gpui_kit::test]
    fn library_rail_keeps_bottom_inset_at_min_window_height(cx: &mut TestAppContext) {
        let (view, cx, runtime) = test_shell(cx);
        cx.simulate_resize(size(
            px(theme::WINDOW_MIN_WIDTH),
            px(theme::WINDOW_MIN_HEIGHT),
        ));
        view.update(cx, |shell, cx| {
            shell.chrome.sidebar_open = false;
            shell.chrome.inspector_open = false;
            cx.notify();
        });
        cx.update(|window, cx| window.render_frame(cx));
        settle_panels(cx);

        cx.update(|window, cx| {
            window.scroll(
                "library-rail",
                ScrollDelta::Pixels(point(px(0.), px(-4000.))),
                cx,
            );
            window.render_frame(cx);
        });
        let (rail, last_icon) = cx.update(|window, _| {
            (
                window.find("library-rail").bounds(),
                window.find("rail-Output").bounds(),
            )
        });
        assert!(
            last_icon.bottom() <= rail.bottom() - px(9.),
            "the last rail icon ({last_icon:?}) must retain its bottom inset inside the 600 px rail ({rail:?})"
        );

        finish_service(runtime);
    }
}
