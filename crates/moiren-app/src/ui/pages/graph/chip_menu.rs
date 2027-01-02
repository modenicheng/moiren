//! The shared chrome of the canvas chip dropdowns (design 18 B3): the
//! anchored, window-clamped menu box, its scrolling list, and the
//! press-consuming layer that closes it. The binding and playlist menus each
//! own their rows, ids, content height and close state; only the outer shape
//! lives here so the two cannot drift apart in placement or dismissal.

use super::*;
use crate::ui::theme;
use crate::ui::widgets::anchored_popover;
use crate::ui::widgets::layout::PopoverSurface;
use crate::ui::widgets::occluding_page::{claim_presses, occluding_page};
use crate::ui::widgets::overlay_scrollbar::scroll_region;
use gpui_kit::base::ScrollbarAxis;
use gpui_kit::{AnyElement, Bounds, Pixels, Window, px};

/// The menu box's width before it widens to its anchor chip.
const MENU_WIDTH: f32 = 260.;
const MENU_PAD: f32 = 4.;
/// A small-size action button's row height (`ControlSize::Small.metrics().height`),
/// for placing and clamping.
pub(super) const ROW_H: f32 = 28.;
const MAX_HEIGHT: f32 = 340.;

/// One chip menu's element ids. They stay byte-stable: the tests and the
/// capture harness address the box, its scroll container and its scrollbar
/// by them.
pub(super) struct Ids {
    pub(super) page: &'static str,
    pub(super) menu: &'static str,
    pub(super) scrollbar: &'static str,
    pub(super) scroll: &'static str,
}

/// The shared menu box: placed under `anchor`, clamped into the window,
/// scrolled when its rows overflow, and dismissed by Escape or a press
/// outside its own subtree. `content_height` is the rows' own height; the
/// box adds the list padding and clamps to the window's usable height.
pub(super) fn menu(
    ids: Ids,
    anchor: Bounds<Pixels>,
    window: &Window,
    content_height: f32,
    scroll: &ScrollHandle,
    dismiss: impl Fn(&mut App) + Clone + 'static,
    rows: impl IntoIterator<Item = AnyElement>,
) -> AnyElement {
    let width = MENU_WIDTH.max(f32::from(anchor.size.width));
    let height = (content_height.max(ROW_H) + 2. * MENU_PAD).min(MAX_HEIGHT);
    // Hang the menu under the chip, flipping above it when the window
    // bottom is too close, and keep it inside the window sideways.
    let placed = anchored_popover::under_anchor(anchor, width, height, window.viewport_size());
    occluding_page(
        ids.page,
        true,
        dismiss,
        claim_presses(
            // The positioned box keeps the id tests address and the press
            // claim; the kit's menu face inside it clips to the rounded
            // corners. The scrolling happens on an inner container so the
            // bar overlay can pin beside it as a sibling, and that container
            // carries the padding — the face's own padding is zero so the
            // bar stays on the box edge.
            div()
                .id(ids.menu)
                .absolute()
                .left(px(placed.left))
                .top(px(placed.top))
                .child(
                    PopoverSurface::menu(SharedString::from(format!("{}-surface", ids.menu)))
                        .width(width)
                        .max_height(height)
                        .pad(0.)
                        .child(
                            scroll_region(
                                ids.scrollbar,
                                scroll,
                                ScrollbarAxis::Vertical,
                                div()
                                    .id(ids.scroll)
                                    .max_h(px(height))
                                    .flex()
                                    .flex_col()
                                    .gap(px(theme::SPACE_0_5))
                                    .p(px(MENU_PAD))
                                    .track_scroll(scroll)
                                    .restrict_scroll_to_axis()
                                    .overflow_y_scroll()
                                    .children(rows),
                            )
                            .max_h(px(height)),
                        ),
                )
                .gpui_test_observe(),
        ),
    )
}
