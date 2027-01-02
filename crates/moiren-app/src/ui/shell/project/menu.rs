//! The session popover: the project identity, the save/open actions, and
//! the recent-projects quick switch.
use super::*;
use crate::ui::widgets::layout::NoticeBlock;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use controls::*;
use moiren_i18n::t;

/// The session popover: an occluding shell-root overlay (same dismissal
/// chrome as the settings menu and the fault popover) with the project
/// identity, the save/open actions, and the recent-projects quick switch.
/// The popover claims presses inside itself by stopping propagation, so
/// the overlay's outside handler closes it without any bounds math.
pub(in crate::ui::shell) fn menu(shell: &StudioShell, cx: &Context<StudioShell>) -> AnyElement {
    let this = cx.entity();
    let close = this.clone();
    let save_pending = shell.project_io.busy || shell.state.read(cx).pending_request;
    let current = shell.project_io.path.clone();
    let recents = shell.preferences.values.recent_projects.clone();
    // The face is the kit's panel popover (p12 gap8 r6, strong edge over the
    // overlay surface); the positioned element around it keeps the id tests
    // address, the occlusion and the press claim.
    let mut surface = PopoverSurface::panel("project-popover-surface")
        .width(280.)
        .child(heading(shell.project_io.name.clone()))
        .child(label(
            shell
                .project_io
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| t!("Not saved to disk").into()),
        ))
        .child(
            button("open-project", t!("Open project…"))
                .disabled(shell.project_io.busy)
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |s, cx| s.open_project(cx))
                }),
        )
        .child(
            button("save-project", t!("Save project"))
                .disabled(save_pending)
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |s, cx| s.save_project(false, cx))
                }),
        )
        .child(
            button("save-project-as", t!("Save project as…"))
                .disabled(save_pending)
                .on_click({
                    let this = this.clone();
                    move |_, _, cx| this.update(cx, |s, cx| s.save_project(true, cx))
                }),
        );
    if !recents.is_empty() {
        surface = surface.child(label(t!("Recent projects")));
        for (index, path) in recents.iter().enumerate() {
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let is_current = current.as_ref() == Some(path);
            surface = surface.child(
                ActionButton::menu_item(
                    SharedString::from(format!("recent-project-{index}")),
                    name,
                    Some(is_current),
                )
                .disabled(save_pending)
                .on_click({
                    let this = this.clone();
                    let path = path.clone();
                    move |_, _, cx| {
                        if !is_current {
                            this.update(cx, |s, cx| s.open_recent_project(path.clone(), cx));
                        }
                    }
                }),
            );
        }
    }
    let surface = surface
        .when_some(shell.project_io.message.clone(), |surface, message| {
            let text = message_text(&message);
            let notice = match message {
                ProjectMessage::Saved | ProjectMessage::Opened | ProjectMessage::LoadRequested => {
                    NoticeBlock::info().body(text.clone())
                }
                _ => NoticeBlock::danger().body(text.clone()),
            };
            surface.child(
                div()
                    .id("project-status-message")
                    .aria_label(text)
                    .child(notice)
                    .gpui_test_observe(),
            )
        })
        .child(label(t!("Opening a project keeps audio stopped.")));
    let popover = claim_presses(
        div()
            .id("project-popover")
            .absolute()
            .top(px(theme::TOOLBAR_HEIGHT))
            .left(px(32.))
            .occlude()
            .child(surface)
            .gpui_test_observe(),
    );
    occluding_page(
        "project-menu-page",
        true,
        move |cx| {
            close.update(cx, |shell, cx| {
                shell.chrome.project_menu = false;
                cx.notify();
            })
        },
        popover,
    )
}
