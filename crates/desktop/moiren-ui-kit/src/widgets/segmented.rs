//! The segmented control: one connected group of mutually exclusive
//! choices, Figma 111:6447. Selection stays caller-owned, like the rest of
//! the action family.

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ActionIcon;
use super::actions::{ActionButton, ButtonVariant, ControlSize};
use crate::observe::TestObserve;
use crate::theme;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One option inside a [`SegmentedControl`].
pub struct Segment {
    id: Option<ElementId>,
    title: SharedString,
    icon: Option<ActionIcon>,
    tooltip: Option<SharedString>,
    selected: bool,
    handler: ClickHandler,
}

impl Segment {
    pub fn new(
        title: impl Into<SharedString>,
        selected: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: None,
            title: title.into(),
            icon: None,
            tooltip: None,
            selected,
            handler: Box::new(handler),
        }
    }

    /// Overrides the auto-generated `{group-id}-{index}` element ID.
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Leads the segment label with an icon.
    pub fn icon(mut self, icon: ActionIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Shows a hover tooltip on this segment.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }
}

/// A connected segmented group: the shell carries the inset well and its
/// border, the segments stay square so the selected fill reads as one
/// control rather than a row of separate buttons.
#[derive(IntoElement)]
pub struct SegmentedControl {
    id: SharedString,
    size: ControlSize,
    disabled: bool,
    fill: bool,
    wrap: bool,
    columns: Option<usize>,
    quiet: bool,
    segments: Vec<Segment>,
}

impl SegmentedControl {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            size: ControlSize::Small,
            disabled: false,
            fill: false,
            wrap: false,
            columns: None,
            quiet: false,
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
    /// Stretches the group to fill its parent width with equal-width segments.
    pub fn fill(mut self, fill: bool) -> Self {
        self.fill = fill;
        self
    }
    /// Allows segments to wrap across multiple rows inside the single recessed
    /// well when narrow inspector widths cannot fit every item on one line.
    pub fn wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }
    /// Splits segments into equal-width rows of `columns` cells inside one
    /// recessed well, separated by hairline dividers.
    pub fn columns(mut self, columns: usize) -> Self {
        self.columns = (columns > 0).then_some(columns);
        self
    }
    /// Uses quiet (`Secondary` vs `Ghost`) selection paint instead of the
    /// default primary accent fill.
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }
    pub fn item(mut self, segment: Segment) -> Self {
        self.segments.push(segment);
        self
    }
    pub fn segment(
        mut self,
        title: impl Into<SharedString>,
        selected: bool,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.segments.push(Segment::new(title, selected, handler));
        self
    }
}

impl SegmentedControl {
    fn render_segment(
        group_id: &SharedString,
        size: ControlSize,
        disabled: bool,
        quiet: bool,
        stretch: bool,
        index: usize,
        segment: Segment,
    ) -> AnyElement {
        let id = segment
            .id
            .unwrap_or_else(|| SharedString::from(format!("{group_id}-{index}")).into());
        // The shell's `button()` helper is `ActionButton::new(..)
        // .size(ControlSize::Small)`; inlined so widgets stay independent
        // of the shell module. The builder order below is the segmented
        // group's visual contract — keep it in step with the helper.
        let mut button = ActionButton::new(id, segment.title)
            .size(size)
            .variant(ButtonVariant::Ghost);
        button = if quiet {
            button.quiet_choice(segment.selected)
        } else {
            button.choice(segment.selected)
        };
        button = button.square().disabled(disabled);
        if let Some(icon) = segment.icon {
            button = button.icon(icon);
        }
        if let Some(tooltip) = segment.tooltip {
            button = button.tooltip(tooltip);
        }
        if stretch {
            button = button.full_width();
        }
        let button = button.on_click(segment.handler);
        if stretch {
            div().flex_1().min_w_0().child(button).into_any_element()
        } else {
            button.into_any_element()
        }
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let group_id = self.id;
        let size = self.size;
        let disabled = self.disabled;
        let quiet = self.quiet;
        let stretch = self.fill || self.columns.is_some();
        let full_container = stretch || self.wrap;
        let mut shell = div()
            .id(group_id.clone())
            .max_w_full()
            .rounded(px(theme::RADIUS_SM))
            .border_1()
            .border_color(theme::border::DEFAULT)
            .bg(theme::surface::CANVAS)
            .overflow_hidden()
            .gpui_test_observe();
        if full_container {
            shell = shell.w_full();
        } else {
            shell = shell.self_start();
        }
        if let Some(cols) = self.columns {
            let mut rows = div().flex().flex_col().w_full();
            let mut index = 0;
            let mut iter = self.segments.into_iter().peekable();
            let mut row_index = 0;
            while iter.peek().is_some() {
                let mut row = div().flex().items_stretch().w_full();
                if row_index > 0 {
                    row = row.border_t_1().border_color(theme::border::HAIRLINE);
                }
                for _ in 0..cols {
                    if let Some(segment) = iter.next() {
                        row = row.child(Self::render_segment(
                            &group_id, size, disabled, quiet, true, index, segment,
                        ));
                        index += 1;
                    }
                }
                rows = rows.child(row);
                row_index += 1;
            }
            shell.child(rows)
        } else {
            let mut row = div()
                .flex()
                .items_stretch()
                .when(self.wrap, |d| d.flex_wrap())
                .when(full_container, |d| d.w_full());
            for (index, segment) in self.segments.into_iter().enumerate() {
                row = row.child(Self::render_segment(
                    &group_id, size, disabled, quiet, stretch, index, segment,
                ));
            }
            shell.child(row)
        }
    }
}
