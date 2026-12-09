use moiren_plugins::{sandbox::PluginClassIdentity, spec::PluginFormat};

use super::*;
use crate::service::{PluginLibrary, PluginProbeFailureKind};
use crate::ui::presentation::plugins::{
    channel_summary, class_matches, descriptor_matches, failure_kind, format_name, sandbox_error,
    unsupported_reason,
};

// The three-line rows keep the same height so a large catalog only renders
// the visible entries. Names and paths retain their full text in tooltips.
const ROW_HEIGHT: f32 = 68.;
const VISIBLE_ROWS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Filter {
    All,
    Format(PluginFormat),
    Problems,
}

impl Filter {
    fn includes(self, format: Option<PluginFormat>, problem: bool) -> bool {
        match self {
            Self::All => true,
            Self::Format(selected) => format == Some(selected),
            Self::Problems => problem,
        }
    }
}

/// Keys into the published library, so scrolling doesn't copy descriptors or
/// prebuild the rows outside the viewport.
enum Item {
    Usable(String),
    Unsupported(usize),
    Failed(usize),
    Quarantined(usize),
}

pub(super) fn card(
    shell: &StudioShell,
    library: Arc<PluginLibrary>,
    cx: &Context<StudioShell>,
) -> Div {
    let state = &shell.settings.plugins;
    let search = state.search.read(cx).value();
    let query = search.trim().to_lowercase();
    let items = matching_items(&library, state.filter, &query);
    let body = stack()
        .child(
            Input::new(&state.search)
                .id("settings-plugins-search")
                .bg(theme::controls::RAISED)
                .text_color(theme::TEXT)
                .border_color(theme::BORDER),
        )
        .child(filters(shell, cx));
    let body = if items.is_empty() {
        body.child(feedback(
            "settings-plugins-library-empty",
            if state.filter == Filter::All && query.is_empty() {
                t!("No plugins have been found")
            } else {
                t!("No plugins match the search and filter")
            },
            theme::TEXT_MUTED,
        ))
    } else {
        let scroll = state.library_scroll();
        let density = shell.chrome.density;
        let retry_disabled = shell.state.read(cx).snapshot.plugin_scan.phase
            != PluginScanPhase::Idle
            || shell.plugin_import_pending(cx);
        let this = cx.entity();
        let height = ROW_HEIGHT * items.len().min(VISIBLE_ROWS) as f32;
        let list = uniform_list(
            "settings-plugins-library-rows",
            items.len(),
            move |range, _, _| {
                range
                    .filter_map(|index| {
                        render_item(&items[index], &library, density, retry_disabled, &this)
                    })
                    .collect()
            },
        )
        .track_scroll(&state.library_scroll)
        .on_scroll_wheel(notify_owner(cx.entity()))
        .h(px(height))
        .w_full();
        body.child(scroll_region(
            "scrollbar-settings-plugins-library",
            &scroll,
            ScrollbarAxis::Vertical,
            list,
        ))
    };
    group(t!("Plugin library"), body).pb(px(theme::SPACE_3))
}

fn filters(shell: &StudioShell, cx: &Context<StudioShell>) -> Div {
    button_row().children(
        [
            ("all", t!("All plugins").into_owned(), Filter::All),
            (
                "vst3",
                format_name(PluginFormat::Vst3).into_owned(),
                Filter::Format(PluginFormat::Vst3),
            ),
            (
                "clap",
                format_name(PluginFormat::Clap).into_owned(),
                Filter::Format(PluginFormat::Clap),
            ),
            (
                "vst2",
                format_name(PluginFormat::Vst2).into_owned(),
                Filter::Format(PluginFormat::Vst2),
            ),
            ("problems", t!("Problems").into_owned(), Filter::Problems),
        ]
        .map(|(id, title, filter)| {
            let this = cx.entity();
            button(
                SharedString::from(format!("settings-plugins-filter-{id}")),
                title,
            )
            .size(ControlSize::Small)
            .density(shell.chrome.density)
            .variant(if filter == shell.settings.plugins.filter {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            })
            .on_click(move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    let plugins = &mut shell.settings.plugins;
                    if plugins.filter != filter {
                        plugins.filter = filter;
                        plugins.library_scroll().set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    }
                });
            })
        }),
    )
}

fn matching_items(library: &PluginLibrary, filter: Filter, query: &str) -> Vec<Item> {
    let available = library
        .entries()
        .filter(|(_, entry)| {
            filter.includes(Some(entry.descriptor.format), false)
                && descriptor_matches(&entry.descriptor, query)
        })
        .map(|(id, _)| Item::Usable(id.to_owned()));
    let unsupported = library
        .unsupported()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            (filter.includes(Some(entry.identity.format), true)
                && class_matches(&entry.identity, query))
            .then_some(Item::Unsupported(index))
        });
    let failed = library
        .probe_failures()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            let matches = match &entry.kind {
                PluginProbeFailureKind::Class { identity, .. } => {
                    filter.includes(Some(identity.format), true) && class_matches(identity, query)
                }
                _ => filter.includes(None, true) && path_matches(&entry.module, query),
            };
            matches.then_some(Item::Failed(index))
        });
    let quarantined = library
        .quarantined()
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            (filter.includes(None, true) && path_matches(&entry.module, query))
                .then_some(Item::Quarantined(index))
        });
    available
        .chain(unsupported)
        .chain(failed)
        .chain(quarantined)
        .collect()
}

fn path_matches(path: &Path, query: &str) -> bool {
    query.is_empty() || path.to_string_lossy().to_lowercase().contains(query)
}

fn render_item(
    item: &Item,
    library: &PluginLibrary,
    density: Density,
    busy: bool,
    this: &Entity<StudioShell>,
) -> Option<impl IntoElement + use<>> {
    let row = match *item {
        Item::Usable(ref id) => {
            let descriptor = &library.get(id)?.descriptor;
            LibraryRow {
                id: format!("settings-plugin-usable-{id}"),
                name: &descriptor.name,
                module: &descriptor.path,
                format: Some(descriptor.format),
                synth: descriptor.is_synth,
                description: [
                    &descriptor.vendor,
                    &descriptor.version,
                    &channel_summary(descriptor),
                ]
                .into_iter()
                .filter(|part| !part.is_empty())
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" · "),
                problem: None,
                retry: false,
            }
        }
        Item::Unsupported(index) => {
            let entry = &library.unsupported()[index];
            LibraryRow {
                id: format!("settings-plugin-unsupported-{index}"),
                description: unsupported_reason(&entry.reason),
                problem: Some((t!("Unsupported plugin").into(), theme::WARNING)),
                ..LibraryRow::for_class(&entry.identity)
            }
        }
        Item::Failed(index) => {
            let entry = &library.probe_failures()[index];
            let identity = match &entry.kind {
                PluginProbeFailureKind::Class { identity, .. } => Some(identity),
                _ => None,
            };
            LibraryRow {
                id: format!("settings-plugin-failed-{index}"),
                description: failure_kind(&entry.kind),
                problem: Some((t!("Plugin probe failed").into(), theme::DANGER)),
                retry: true,
                ..identity.map_or_else(
                    || LibraryRow::for_module(&entry.module),
                    LibraryRow::for_class,
                )
            }
        }
        Item::Quarantined(index) => {
            let entry = &library.quarantined()[index];
            LibraryRow {
                id: format!("settings-plugin-quarantined-{index}"),
                description: sandbox_error(&entry.error),
                problem: Some((t!("Quarantined plugin module").into(), theme::DANGER)),
                retry: true,
                ..LibraryRow::for_module(&entry.module)
            }
        }
    };
    Some(row.render(density, busy, this))
}

struct LibraryRow<'a> {
    id: String,
    name: &'a str,
    module: &'a Path,
    format: Option<PluginFormat>,
    synth: bool,
    description: String,
    problem: Option<(SharedString, Hsla)>,
    retry: bool,
}

impl<'a> LibraryRow<'a> {
    fn for_module(module: &'a Path) -> Self {
        Self {
            id: String::new(),
            name: "",
            module,
            format: None,
            synth: false,
            description: String::new(),
            problem: None,
            retry: false,
        }
    }

    fn for_class(identity: &'a PluginClassIdentity) -> Self {
        Self {
            name: &identity.name,
            format: Some(identity.format),
            synth: identity.is_synth,
            ..Self::for_module(&identity.module)
        }
    }

    fn render(
        self,
        density: Density,
        busy: bool,
        this: &Entity<StudioShell>,
    ) -> impl IntoElement + use<> {
        let module = self.module;
        let name = if self.name.is_empty() {
            module
                .file_name()
                .unwrap_or(module.as_os_str())
                .to_string_lossy()
                .into_owned()
        } else {
            self.name.to_owned()
        };
        let id = self.id;
        let name = SharedString::from(name);
        div()
            .id(SharedString::from(id.clone()))
            .aria_label(name.clone())
            .min_w_0()
            .h(px(ROW_HEIGHT))
            .pr(px(theme::SPACE_3))
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .border_t_1()
            .border_color(theme::HAIRLINE)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(theme::SPACE_1_5))
                            .child(
                                text_with_tooltip(SharedString::from(format!("{id}-name")), name)
                                    .text_color(theme::TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .children(
                                self.format
                                    .map(|format| badge(format_name(format), theme::TEXT_MUTED)),
                            )
                            .children(self.synth.then(|| badge(t!("Synth"), theme::TEXT_MUTED)))
                            .children(self.problem.map(|(text, color)| badge(text, color))),
                    )
                    .child(text_with_tooltip(
                        SharedString::from(format!("{id}-detail")),
                        self.description,
                    ))
                    .child(path_text(SharedString::from(format!("{id}-path")), module)),
            )
            .when(self.retry, |row| {
                row.child(request_button(
                    density,
                    SharedString::from(format!("{id}-retry")),
                    t!("Retry"),
                    AppRequest::RetryPluginModule {
                        module: module.to_path_buf(),
                    },
                    busy,
                    this.clone(),
                ))
            })
            .gpui_test_observe()
    }
}
