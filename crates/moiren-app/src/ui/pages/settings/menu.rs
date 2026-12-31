use moiren_i18n::t;

use super::*;
use crate::ui::widgets::actions::ActionButton;
use crate::ui::widgets::anchored_popover::clamped_left;
use crate::ui::widgets::layout::PopoverSurface;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use moiren_engine::audio_config::{BUFFER_SIZES, SAMPLE_RATES, SampleFormat};

/// Which value a dropdown edits. Stream fields resolve through the draft via
/// [`StreamTarget`]; the processing block edits the draft's processing
/// section directly.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueField {
    ProcessingBlock,
    StreamRate,
    StreamFormat,
}

/// An open dropdown: anchored where the trigger was clicked (clamped into
/// the viewport on render), living at the shell root so it can cover the
/// settings page. The state lives outside `SettingsKey` on purpose — the
/// trigger shows no open state, so opening and closing the menu must not
/// rebuild the cached page.
#[derive(Clone)]
pub(crate) struct ValueMenu {
    pub editor: Editor,
    pub target: StreamTarget,
    pub field: ValueField,
    pub at: Point<Pixels>,
}

const MENU_WIDTH: f32 = 240.;
/// Gap between item rows; row height itself comes from the button metrics
/// so the menu box math always matches what the items actually paint. The
/// kit menu face's own gap, restated here for the height estimate.
const ITEM_GAP: f32 = 2.;
/// The kit menu face's padding, for the height and clamp estimates the
/// placement makes before the face renders.
const MENU_PADDING: f32 = theme::SPACE_1;

struct MenuItem {
    title: String,
    selected: bool,
    apply: std::rc::Rc<dyn Fn(&mut Draft)>,
}

fn menu_items(shell: &StudioShell, menu: &ValueMenu) -> Vec<MenuItem> {
    let draft = shell.settings.editor.draft(menu.editor);
    let mut items = Vec::new();
    match menu.field {
        ValueField::ProcessingBlock => {
            let rate = draft.audio.processing.sample_rate;
            for frames in BUFFER_SIZES {
                items.push(MenuItem {
                    title: fields::buffer_title(frames, rate),
                    selected: draft.audio.processing.block_frames == frames,
                    apply: std::rc::Rc::new(move |draft| {
                        draft.audio.processing.block_frames = frames
                    }),
                });
            }
        }
        ValueField::StreamRate => {
            let stream = menu.target.stream(&draft.audio);
            let target = menu.target.clone();
            items.push(MenuItem {
                title: t!("Follow processing").into_owned(),
                selected: stream.sample_rate.is_none(),
                apply: std::rc::Rc::new(move |draft| target.stream_mut(draft).sample_rate = None),
            });
            for rate in SAMPLE_RATES {
                let target = menu.target.clone();
                items.push(MenuItem {
                    title: fields::rate_title(rate),
                    selected: stream.sample_rate == Some(rate),
                    apply: std::rc::Rc::new(move |draft| {
                        target.stream_mut(draft).sample_rate = Some(rate)
                    }),
                });
            }
        }
        ValueField::StreamFormat => {
            let stream = menu.target.stream(&draft.audio);
            for format in SampleFormat::ALL {
                let target = menu.target.clone();
                items.push(MenuItem {
                    title: t!(format.title()).into_owned(),
                    selected: stream.format == format,
                    apply: std::rc::Rc::new(move |draft| target.stream_mut(draft).format = format),
                });
            }
        }
    }
    items
}

/// The shell-root overlay behind an open [`ValueMenu`]: an occluding page
/// that closes the menu on any press outside the menu subtree (the menu
/// claims its own presses) and swallows the rest so the cached settings
/// page and the workspace underneath never see the click. Escape closes
/// the menu here when hosted outside Settings (e.g. Devices override); on
/// Settings, the page's own Escape handler peels the menu first and stops
/// propagation before Settings itself closes.
pub(crate) fn menu_overlay(
    shell: &StudioShell,
    window: &Window,
    cx: &Context<StudioShell>,
) -> AnyElement {
    let Some(menu) = shell.settings.menu.clone() else {
        return div().into_any_element();
    };
    let items = menu_items(shell, &menu);
    let this = cx.entity();
    let viewport = window.viewport_size();
    let item = ControlSize::Small.metrics().height;
    let height = (items.len() as f32 * (item + ITEM_GAP) - ITEM_GAP + MENU_PADDING * 2.)
        .min(f32::from(viewport.height) - 48.)
        .max(item * 3. + MENU_PADDING * 2.);
    let width = MENU_WIDTH.min(f32::from(viewport.width) - 2. * theme::POPOVER_VIEWPORT_MARGIN);
    let left = clamped_left(f32::from(menu.at.x), width, viewport);
    let top = f32::from(menu.at.y)
        .min(f32::from(viewport.height) - height - theme::POPOVER_VIEWPORT_MARGIN)
        .max(theme::POPOVER_VIEWPORT_MARGIN);
    let dismiss = this.clone();
    // The face is the kit's menu popover (p4 gap2 r6, strong edge, native
    // vertical scroll under the max height); the positioned element around
    // it keeps the id tests address and the press claim.
    let mut surface = PopoverSurface::menu("settings-menu-surface")
        .width(width)
        .max_height(height)
        .scroll_y();
    for (index, item) in items.into_iter().enumerate() {
        let this = this.clone();
        let apply = item.apply;
        surface = surface.child(
            ActionButton::menu_item(
                SharedString::from(format!("settings-menu-item-{index}")),
                item.title,
                item.selected,
            )
            .on_click(move |_, _, cx| {
                this.update(cx, |shell, cx| {
                    let draft = shell.settings.editor.draft_mut(menu.editor);
                    if !item.selected && draft.pending.is_none() {
                        apply(draft);
                        draft.changed();
                    }
                    shell.settings.menu = None;
                    cx.notify();
                });
            }),
        );
    }
    let list = claim_presses(
        div()
            .id("settings-menu")
            .absolute()
            .left(px(left))
            .top(px(top))
            .child(surface)
            .gpui_test_observe(),
    );
    occluding_page(
        "settings-menu-page",
        true,
        move |cx| {
            dismiss.update(cx, |shell, cx| {
                shell.settings.menu = None;
                cx.notify();
            })
        },
        list,
    )
}
