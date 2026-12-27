//! Settings → Diagnostics: the open-source licenses card. Both documents
//! are embedded at compile time ([`crate::licenses`]) and stay collapsed
//! until the user opens one, so the Diagnostics page's cached rebuilds never
//! lay out license text by default. An open document renders through a
//! virtualized list inside a fixed-height scroll region: only the visible
//! lines are laid out, however long the notice is.

use gpui_kit::base::ScrollbarAxis;
use moiren_i18n::t;

use super::*;
use crate::licenses::{self, LicenseDocument};
use crate::ui::widgets::overlay_scrollbar::{notify_owner, scroll_region};

/// The viewer's fixed row height; the list measures the first row.
const LINE_HEIGHT: f32 = 16.;
/// The viewer's viewport. The page scroll continues around it.
const VIEWER_HEIGHT: f32 = 320.;

pub(crate) struct LicenseSettingsState {
    open: Option<LicenseDocument>,
    list_scroll: UniformListScrollHandle,
}

impl LicenseSettingsState {
    pub(crate) fn new() -> Self {
        Self {
            open: None,
            list_scroll: UniformListScrollHandle::new(),
        }
    }

    /// Opens `document`, or closes the viewer when it already shows it.
    pub(super) fn toggle(&mut self, document: LicenseDocument) {
        self.open = if self.open == Some(document) {
            None
        } else {
            Some(document)
        };
        self.scroll().set_offset(point(px(0.), px(0.)));
    }

    /// The list's base scroll handle, shared with the overlay scrollbar.
    fn scroll(&self) -> ScrollHandle {
        self.list_scroll.0.borrow().base_handle.clone()
    }
}

/// The card's inputs to the page cache key: the open document and the
/// viewer's scroll offset (the cached splice bakes paint coordinates).
#[derive(PartialEq)]
pub(super) struct LicenseSettingsKey {
    open: Option<LicenseDocument>,
    scroll: Pixels,
}

pub(super) fn key(shell: &StudioShell) -> LicenseSettingsKey {
    let state = &shell.settings.licenses;
    LicenseSettingsKey {
        open: state.open,
        scroll: state.scroll().offset().y,
    }
}

pub(super) fn card(shell: &StudioShell, cx: &Context<StudioShell>) -> impl IntoElement {
    let summary = licenses::third_party_summary();
    let body = div()
        .flex()
        .flex_col()
        .child(rows([
            row(
                &t!("This application"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(badge(t!("MIT License"), theme::status::SUCCESS))
                    .child(toggle_button(shell, LicenseDocument::Moiren, cx)),
            ),
            row_with_note(
                &t!("Third-party components"),
                t!(
                    "%{copyleft} of them under weak-copyleft or copyleft terms (LGPL, MPL). Every license text, copyright notice and source link is embedded in this build.",
                    copyleft = summary.copyleft_packages
                )
                .into_owned(),
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::SPACE_2))
                    .child(label(t!(
                        "%{packages} packages · %{expressions} license expressions",
                        packages = summary.packages,
                        expressions = summary.expressions
                    )))
                    .child(toggle_button(shell, LicenseDocument::ThirdParty, cx)),
            ),
        ]))
        .when_some(shell.settings.licenses.open, |body, document| {
            body.child(viewer(shell, document, cx))
        });
    group(t!("Licenses"), body)
}

/// A toggle button: `View license` while collapsed, `Hide license` (and
/// selected) while the document is showing.
fn toggle_button(
    shell: &StudioShell,
    document: LicenseDocument,
    cx: &Context<StudioShell>,
) -> ActionButton {
    let this = cx.entity();
    let open = shell.settings.licenses.open == Some(document);
    let id = match document {
        LicenseDocument::Moiren => "licenses-moiren-toggle",
        LicenseDocument::ThirdParty => "licenses-third-party-toggle",
    };
    button(
        id,
        if open {
            t!("Hide license")
        } else {
            t!("View license")
        },
    )
    .trailing_icon(ActionIcon::ChevronDown)
    .choice(open)
    .on_click(move |_, _, cx| {
        this.update(cx, |shell, cx| {
            shell.settings.licenses.toggle(document);
            cx.notify();
        })
    })
}

/// The open document: a fixed-height, virtualized line viewer.
fn viewer(
    shell: &StudioShell,
    document: LicenseDocument,
    cx: &Context<StudioShell>,
) -> impl IntoElement {
    let lines = document.lines();
    let scroll = shell.settings.licenses.scroll();
    let rows = match document {
        LicenseDocument::Moiren => "licenses-moiren-rows",
        LicenseDocument::ThirdParty => "licenses-third-party-rows",
    };
    let list = uniform_list(rows, lines.len(), move |range, _, _| {
        range.map(|index| line(index, lines[index])).collect()
    })
    .track_scroll(&shell.settings.licenses.list_scroll)
    .on_scroll_wheel(notify_owner(cx.entity()))
    .h(px(VIEWER_HEIGHT))
    .w_full();
    div()
        .id("licenses-viewer")
        .aria_label(t!("License text"))
        .mt(px(theme::SPACE_3))
        .mb(px(theme::SPACE_2))
        .rounded(px(theme::RADIUS_SM))
        .border_1()
        .border_color(theme::border::HAIRLINE)
        .bg(theme::surface::CANVAS)
        .overflow_hidden()
        .child(scroll_region(
            "scrollbar-settings-licenses",
            &scroll,
            ScrollbarAxis::Vertical,
            list,
        ))
        .gpui_test_observe()
}

/// One line of the document: fixed height so the list stays uniform, no
/// wrapping so a long line clips inside the viewport instead of reflowing.
fn line(index: usize, text: &'static str) -> impl IntoElement {
    div()
        .id(SharedString::from(format!("licenses-line-{index}")))
        .h(px(LINE_HEIGHT))
        .w_full()
        .px(px(theme::SPACE_2))
        .font_family(theme::FONT_MONO)
        .text_size(px(theme::TEXT_XS))
        .line_height(px(LINE_HEIGHT))
        .text_color(theme::fg::PRIMARY)
        .whitespace_nowrap()
        .overflow_hidden()
        .when(!text.is_empty(), |row| {
            row.aria_label(text.to_owned()).child(text)
        })
        .gpui_test_observe()
}
