//! The segmented control: one connected group of mutually exclusive
//! choices, Figma 111:6447. Selection stays caller-owned, like the rest of
//! the action family.

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::actions::{ActionButton, ButtonVariant, ControlSize};
use crate::theme;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A connected segmented group: the shell carries the inset well and its
/// border, the segments stay square so the selected fill reads as one
/// control rather than a row of separate buttons.
#[derive(IntoElement)]
pub struct SegmentedControl {
    id: SharedString,
    size: ControlSize,
    disabled: bool,
    segments: Vec<(SharedString, bool, ClickHandler)>,
}

impl SegmentedControl {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            size: ControlSize::Small,
            disabled: false,
            segments: Vec::new(),
        }
    }
    /// The segments' size: the shell's `button()` helper's `Small` unless a
    /// dense slot asks for `ControlSize::Xs`.
    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn segment(
        mut self,
        title: impl Into<SharedString>,
        selected: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.segments
            .push((title.into(), selected, Box::new(handler)));
        self
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut group = div()
            .flex()
            .items_stretch()
            .max_w_full()
            .self_start()
            .rounded(px(theme::RADIUS_SM))
            .border_1()
            .border_color(theme::border::DEFAULT)
            .bg(theme::surface::CANVAS)
            .overflow_hidden();
        for (index, (title, selected, handler)) in self.segments.into_iter().enumerate() {
            // The shell's `button()` helper is `ActionButton::new(..)
            // .size(ControlSize::Small)`; inlined so widgets stay independent
            // of the shell module. The builder order below is the segmented
            // group's visual contract — keep it in step with the helper.
            group = group.child(
                ActionButton::new(SharedString::from(format!("{}-{index}", self.id)), title)
                    .size(self.size)
                    .variant(ButtonVariant::Ghost)
                    .choice(selected)
                    .square()
                    .disabled(self.disabled)
                    .on_click(handler),
            );
        }
        group
    }
}
