//! Public contracts shared by desktop popover consumers.
#![forbid(unsafe_code)]

use gpui_kit::{Bounds, point, px, size};
use moiren_ui_kit::{theme, widgets::anchored_popover::under_anchor};

#[test]
fn popover_at_bottom_right_flips_and_keeps_the_viewport_margin() {
    let viewport = size(px(400.), px(300.));
    let anchor = Bounds::new(point(px(360.), px(260.)), size(px(24.), px(24.)));
    let position = under_anchor(anchor, 160., 100., viewport);
    assert_eq!(position.left, 240. - theme::POPOVER_VIEWPORT_MARGIN);
    assert_eq!(position.top, 160. - theme::POPOVER_ANCHOR_GAP);
}

#[test]
fn reset_keeps_the_previous_paint_snapshot_alive_for_existing_readers() {
    use moiren_ui_kit::shared_frame::SharedFrame;

    let frame = SharedFrame::<Vec<u32>>::default();
    let reader = frame.clone();
    frame.reset();
    frame.update(|tracks| tracks.push(1));
    let previous = reader.read().unwrap();
    frame.reset();
    frame.update(|tracks| tracks.push(2));
    assert_eq!(previous.as_slice(), &[1]);
    assert_eq!(reader.read().unwrap().as_slice(), &[2]);
}
