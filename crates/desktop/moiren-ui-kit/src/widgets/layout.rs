//! Pure-visual layout primitives (audit 2026-12-27 §1.4): the rails, reading
//! column, card shells, section titles, property rows, popover faces, fault
//! badges, routing tags, notice blocks and button-group frames the
//! workstation surfaces share. Every primitive is an `IntoElement` that
//! renders one event-free `div`: no callbacks, no `ScrollHandle`, no focus,
//! no application state, no cache root (never `flex_1` or a sized root on
//! the outside — the caller's shell owns the cache, the scroll and the
//! size).
//!
//! Each element primitive implements [`Styled`], so a caller refines it with
//! the usual style methods (`.gap(px(..))`, `.pb(px(..))`, `.mt(..)`) and the
//! refinement is applied last, over the role's defaults. The few inherent
//! builders carry meaning a style method cannot: the role's id, the mono
//! value voice, the static disclosure chevron, the native scroll.
//!
//! Events, the ids tests address, and the state machines behind an open or
//! filled look stay on the caller's element. Where wrapping would move the
//! hover geometry off the element that owns a state machine (the status bar
//! item's 150 / 220 / 140 ms), the primitive is a skin function instead —
//! [`status_item_skin`] — that styles the caller's own element in place.

use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Div, ElementId, Hsla, SharedString, Stateful, StyleRefinement, Styled, Window,
    div, px,
};

use super::ActionIcon;
use crate::theme::{self, RoleText, TextRole, chip::ChipTone};

/// Applies a caller's accumulated style refinement to the rendered root,
/// last, so it overrides the role's defaults.
fn refined<E: Styled>(mut el: E, style: &StyleRefinement) -> E {
    el.style().refine(style);
    el
}

// ─── Rail ───────────────────────────────────────────────────────────────────

/// A panel's inner column: the left rail's inset ([`theme::RAIL_PAD`]) on
/// both sides and one spacing step between the children. It paints nothing —
/// no background, border, width spring or height — so the panel around it
/// keeps its background, its border and its scroll ownership. Children that
/// sit one step deeper (section titles and section bodies) inset to
/// [`theme::RAIL_CONTENT`] themselves; the rail is the first step only.
#[derive(IntoElement)]
pub struct Rail {
    inset: f32,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl Rail {
    /// The panel rail: [`theme::RAIL_PAD`] inset, one spacing step between
    /// children.
    pub fn new() -> Self {
        Self {
            inset: theme::RAIL_PAD,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    /// Overrides the inset.
    pub fn inset(mut self, inset: f32) -> Self {
        self.inset = inset;
        self
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Default for Rail {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for Rail {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Rail {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let el = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .px(px(self.inset))
            .gap(px(theme::SPACE_3))
            .children(self.children);
        refined(el, &self.style)
    }
}

// ─── ReadingColumn ──────────────────────────────────────────────────────────

/// The reading measure: a centered column at most [`theme::READING_COLUMN`]
/// wide that narrows with its parent (`min_w_0`, `max_w_full`) instead of
/// scrolling sideways. Page margins, the scroll viewport and the window
/// width stay with the caller; the column is only the measure.
#[derive(IntoElement)]
pub struct ReadingColumn {
    max_width: f32,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl ReadingColumn {
    pub fn new() -> Self {
        Self {
            max_width: theme::READING_COLUMN,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    /// Narrows the measure (never widens it past the page).
    pub fn max_width(mut self, width: f32) -> Self {
        self.max_width = width;
        self
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Default for ReadingColumn {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for ReadingColumn {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ReadingColumn {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let column = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .max_w(px(self.max_width))
            .children(self.children);
        div()
            .flex()
            .justify_center()
            .w_full()
            .min_w_0()
            .child(refined(column, &self.style))
    }
}

// ─── CardShell ──────────────────────────────────────────────────────────────

/// A card's two paddings: the only thing its two roles differ in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardPad {
    /// Four sides at one spacing step: the stack of content a browsing card
    /// holds.
    Stack,
    /// The readout group: the title and its rows inset 16 from the sides,
    /// 12 above the title and 4 under the last row, so the row rules breathe.
    Group,
}

/// A card: the panel surface, one hairline edge and the medium radius around
/// either a stack of content or a titled group of rows. The shell carries no
/// events; a clickable card keeps its interactive wrapper outside and lays
/// the shell inside it at the same size. `stack()` starts without a gap, the
/// `group()` role with 10 px between its title and its rows; a caller's
/// `.gap(..)` replaces either.
#[derive(IntoElement)]
pub struct CardShell {
    id: Option<ElementId>,
    pad: CardPad,
    gap: f32,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl CardShell {
    /// A stack of content: `p16`, no gap until the caller sets one.
    pub fn stack() -> Self {
        Self {
            id: None,
            pad: CardPad::Stack,
            gap: 0.,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    /// A titled readout group: `px16 pt12 pb4`, 10 px between the title and
    /// the rows (the one off-grid value the group has always used).
    pub fn group() -> Self {
        Self {
            id: None,
            pad: CardPad::Group,
            gap: 10.,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Styled for CardShell {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for CardShell {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let base = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(self.gap))
            .rounded(px(theme::RADIUS_MD))
            .border_1()
            .border_color(theme::border::HAIRLINE)
            .bg(theme::surface::PANEL);
        let base = match self.pad {
            CardPad::Stack => base.p(px(theme::SPACE_4)),
            CardPad::Group => base
                .px(px(theme::SPACE_4))
                .pt(px(theme::SPACE_3))
                .pb(px(theme::SPACE_1)),
        };
        match self.id {
            // An id makes the card the element tests address and an
            // interactive wrapper's stateful peer; the face is the same.
            Some(id) => refined(base.id(id), &self.style)
                .children(self.children)
                .into_any_element(),
            None => refined(base, &self.style)
                .children(self.children)
                .into_any_element(),
        }
    }
}

// ─── SectionTitle ───────────────────────────────────────────────────────────

/// The three section-title levels, one per surface scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionLevel {
    /// A titled group inside a card (Settings, Devices): body size, bold.
    Group,
    /// A rail's group label or a collapsible trigger's title: label size,
    /// bold.
    Rail,
    /// A panel caption above a block (the Inspector's captions): label
    /// size, bold, muted.
    Caption,
}

/// A section title: an optional leading icon, the title, an optional
/// right-hand summary in the regular muted label voice, and an optional
/// static disclosure chevron. It is not a button: no click, focus, ARIA or
/// expanded state — a collapsible section keeps its `base::Button` and lays
/// the title inside it.
#[derive(IntoElement)]
pub struct SectionTitle {
    level: SectionLevel,
    text: SharedString,
    icon: Option<ActionIcon>,
    summary: Option<SharedString>,
    disclosure: Option<bool>,
    fill: bool,
    muted: bool,
    style: StyleRefinement,
}

impl SectionTitle {
    pub fn group(text: impl Into<SharedString>) -> Self {
        Self::at(SectionLevel::Group, text)
    }
    pub fn rail(text: impl Into<SharedString>) -> Self {
        Self::at(SectionLevel::Rail, text)
    }
    pub fn caption(text: impl Into<SharedString>) -> Self {
        Self::at(SectionLevel::Caption, text)
    }
    fn at(level: SectionLevel, text: impl Into<SharedString>) -> Self {
        Self {
            level,
            text: text.into(),
            icon: None,
            summary: None,
            disclosure: None,
            fill: false,
            muted: false,
            style: StyleRefinement::default(),
        }
    }
    pub fn icon(mut self, icon: ActionIcon) -> Self {
        self.icon = Some(icon);
        self
    }
    /// The right-hand summary: the regular label voice, muted, never the
    /// title's own weight.
    pub fn summary(mut self, text: impl Into<SharedString>) -> Self {
        self.summary = Some(text.into());
        self
    }
    /// Paints the chevron for `open`; the state itself stays with the caller.
    pub fn disclosure(mut self, open: bool) -> Self {
        self.disclosure = Some(open);
        self
    }
    /// Grows into the remaining width of a fixed-width parent (a trigger
    /// button's row). Off by default: the title is never a flex root.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }
    /// The title in the muted ink instead of the primary (a rail's group
    /// label keeps its quiet voice at the bold weight).
    pub fn muted(mut self) -> Self {
        self.muted = true;
        self
    }

    /// The role the level's title renders in; the group level carries the
    /// body size at the bold weight.
    fn role(&self) -> TextRole {
        match self.level {
            SectionLevel::Group => TextRole::Body,
            SectionLevel::Rail | SectionLevel::Caption => TextRole::LabelStrong,
        }
    }

    /// The group level is body text set bold: the role supplies family,
    /// size and line box, the weight comes from the title ladder.
    fn weight(&self) -> gpui_kit::FontWeight {
        match self.level {
            SectionLevel::Group => gpui_kit::FontWeight::BOLD,
            SectionLevel::Rail | SectionLevel::Caption => {
                theme::typography::style(TextRole::LabelStrong).weight
            }
        }
    }
}

impl Styled for SectionTitle {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for SectionTitle {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let muted = self.level == SectionLevel::Caption || self.muted;
        let title_color = if muted {
            theme::fg::SECONDARY
        } else {
            theme::fg::PRIMARY
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(theme::SPACE_2))
            .min_w_0()
            .when(self.fill, |row| row.flex_1())
            .when_some(self.icon, |row, icon| {
                row.child(
                    div()
                        .flex()
                        .flex_none()
                        .text_color(theme::fg::SECONDARY)
                        .child(icon.element()),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_role(self.role())
                    .font_weight(self.weight())
                    .text_color(title_color)
                    .child(self.text),
            )
            .when_some(self.summary, |row, summary| {
                row.child(
                    div()
                        .flex_none()
                        .min_w_0()
                        .truncate()
                        .text_role(TextRole::Label)
                        .text_color(theme::fg::SECONDARY)
                        .child(summary),
                )
            })
            .when_some(self.disclosure, |row, open| {
                row.child(
                    Icon::default()
                        .path(if open {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/chevron-right.svg"
                        })
                        .size(px(theme::ICON_SM))
                        .text_color(theme::fg::SECONDARY)
                        .flex_none(),
                )
            });
        refined(row, &self.style)
    }
}

// ─── PropertyRow ────────────────────────────────────────────────────────────

/// The two value voices of a read-only row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyValue {
    /// Static mixed text in the UI face, left-aligned in the value column.
    Text,
    /// A live readout in the mono face, right-aligned so the digits hold
    /// their column as they change.
    Mono,
}

/// One read-only property: a fixed-width label column
/// ([`theme::PROPERTY_LABEL_WIDTH`]) and the value column after it, both
/// voices sharing the same row minimum ([`theme::PROPERTY_ROW_MIN_HEIGHT`])
/// and the same value-column start, so a group of rows has one left edge for
/// its values instead of a ragged one. No editor, button or event lives
/// here — a row with an inline editor keeps its own element.
#[derive(IntoElement)]
pub struct PropertyRow {
    label: SharedString,
    value: SharedString,
    kind: PropertyValue,
    label_width: f32,
    style: StyleRefinement,
}

impl PropertyRow {
    pub fn new(label: impl Into<SharedString>, value: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            kind: PropertyValue::Text,
            label_width: theme::PROPERTY_LABEL_WIDTH,
            style: StyleRefinement::default(),
        }
    }
    /// The value in the mono readout face, right-aligned.
    pub fn mono(mut self) -> Self {
        self.kind = PropertyValue::Mono;
        self
    }
    /// Widens or narrows the label column (a wider panel may want more).
    pub fn label_width(mut self, width: f32) -> Self {
        self.label_width = width;
        self
    }
}

impl Styled for PropertyRow {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for PropertyRow {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mono = self.kind == PropertyValue::Mono;
        let row = div()
            .flex()
            .items_start()
            .w_full()
            .min_w_0()
            .gap(px(theme::SPACE_3))
            .min_h(px(theme::PROPERTY_ROW_MIN_HEIGHT))
            .py(px(theme::space::SPACE_1_5))
            .child(
                div()
                    .flex_none()
                    .w(px(self.label_width))
                    .text_role(TextRole::Label)
                    .text_color(theme::fg::SECONDARY)
                    .child(self.label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_role(if mono {
                        TextRole::MetricSm
                    } else {
                        TextRole::Label
                    })
                    .text_color(theme::fg::PRIMARY)
                    .when(mono, |value| value.text_right())
                    .child(self.value),
            );
        refined(row, &self.style)
    }
}

// ─── PopoverSurface ─────────────────────────────────────────────────────────

/// A popover's two faces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverKind {
    /// A panel: identity, status, diagnostics — `p12 gap8`.
    Panel,
    /// A menu: a list of choices — `p4 gap2`, clipped so its inner list
    /// scrolls under the rounded corners.
    Menu,
}

/// How the face treats content past its `max_height`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopoverOverflow {
    /// No clipping and no scrolling (a short panel).
    Visible,
    /// Clip to the box; an inner list owns its own scrolling.
    Clip,
    /// The native vertical scroll, for the faces that always scrolled
    /// themselves. A passthrough of the `overflow_y_scroll` attribute only:
    /// no handle, no offset, no scrollbar.
    NativeY,
}

/// A popover's or menu's face: the medium radius, the strong edge, the
/// overlay surface and one of two paddings. Placement is not here — neither
/// the five-layer positioning (`under_anchor`, the clamped cursor anchor,
/// the status item's relative anchor, the shell's fixed coordinates, the
/// tray window) nor `occluding_page`, Escape, or the close timers. The
/// caller's positioned element keeps all of those and lays this face inside
/// it. The face carries its own element id because a natively scrolling
/// face is a scroll container, which gpui keys by id; the id must differ
/// from the positioned element's, which is the one tests address.
#[derive(IntoElement)]
pub struct PopoverSurface {
    id: ElementId,
    kind: PopoverKind,
    overflow: PopoverOverflow,
    width: Option<f32>,
    max_height: Option<f32>,
    pad: Option<f32>,
    gap: Option<f32>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl PopoverSurface {
    pub fn panel(id: impl Into<ElementId>) -> Self {
        Self::new(id, PopoverKind::Panel)
    }
    pub fn menu(id: impl Into<ElementId>) -> Self {
        Self::new(id, PopoverKind::Menu)
    }
    fn new(id: impl Into<ElementId>, kind: PopoverKind) -> Self {
        Self {
            id: id.into(),
            kind,
            overflow: match kind {
                PopoverKind::Panel => PopoverOverflow::Visible,
                PopoverKind::Menu => PopoverOverflow::Clip,
            },
            width: None,
            max_height: None,
            pad: None,
            gap: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    /// The face's width in px.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    /// The face's maximum height in px, the bound a clipped or natively
    /// scrolling face scrolls within.
    pub fn max_height(mut self, height: f32) -> Self {
        self.max_height = Some(height);
        self
    }
    /// Overrides the kind's padding (a menu that keeps its padding on an
    /// inner list, a panel with its own header).
    pub fn pad(mut self, pad: f32) -> Self {
        self.pad = Some(pad);
        self
    }
    /// Overrides the kind's gap between children.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = Some(gap);
        self
    }
    /// The face scrolls itself natively ([`PopoverOverflow::NativeY`]).
    pub fn scroll_y(mut self) -> Self {
        self.overflow = PopoverOverflow::NativeY;
        self
    }
    /// The face clips to its box ([`PopoverOverflow::Clip`]).
    pub fn clip(mut self) -> Self {
        self.overflow = PopoverOverflow::Clip;
        self
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Styled for PopoverSurface {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for PopoverSurface {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (pad, gap) = match self.kind {
            PopoverKind::Panel => (theme::SPACE_3, theme::SPACE_2),
            PopoverKind::Menu => (theme::SPACE_1, theme::SPACE_0_5),
        };
        let face = div()
            .id(self.id)
            .flex()
            .flex_col()
            .min_w_0()
            .p(px(self.pad.unwrap_or(pad)))
            .gap(px(self.gap.unwrap_or(gap)))
            .rounded(px(theme::RADIUS_MD))
            .border_1()
            .border_color(theme::border::STRONG)
            .bg(theme::surface::OVERLAY)
            .when_some(self.width, |face, width| face.w(px(width)))
            .when_some(self.max_height, |face, height| face.max_h(px(height)))
            .when(self.overflow == PopoverOverflow::Clip, |face| {
                face.overflow_hidden()
            })
            .when(self.overflow == PopoverOverflow::NativeY, |face| {
                face.overflow_y_scroll()
            });
        refined(face, &self.style).children(self.children)
    }
}

// ─── FaultBadge ─────────────────────────────────────────────────────────────

/// A fault marker: the 14 px [`theme::status::DANGER`] disc with the dark
/// [`theme::fg::ON_DANGER`] `!` glyph, centered as `LabelStrong` (12 px,
/// 700) on the 14 px caption box. It is a visual slot only: a caller that
/// opens the fault detail on click keeps its button, stop-propagation,
/// tooltip and popover anchor outside this element.
#[derive(IntoElement)]
pub struct FaultBadge {
    style: StyleRefinement,
}

impl FaultBadge {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
        }
    }
}

impl Default for FaultBadge {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for FaultBadge {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for FaultBadge {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let badge = div()
            .flex_none()
            .size(px(theme::ICON_SM))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::status::DANGER)
            .text_color(theme::fg::ON_DANGER)
            .text_role(TextRole::LabelStrong)
            .line_height(px(theme::LINE_CAPTION))
            .child("!");
        refined(badge, &self.style)
    }
}

// ─── RoutingTag ─────────────────────────────────────────────────────────────

/// A read-only routing chip: 14 px tall, `px3`, [`theme::radius::XS`] corners
/// and one [`TextRole::MetricXs`] line on the 14 px caption box (10 px mono,
/// 400). The tone supplies its fill/ink pair ([`theme::chip::NEUTRAL`] by
/// default). The tag is text only — an interactive SC/AUX chip keeps its
/// button, `stop_propagation`, tooltip and state machine at the call site
/// and lays this tag inside.
#[derive(IntoElement)]
pub struct RoutingTag {
    text: SharedString,
    tone: ChipTone,
    inherit_colors: bool,
    style: StyleRefinement,
}

impl RoutingTag {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            tone: theme::chip::NEUTRAL,
            inherit_colors: false,
            style: StyleRefinement::default(),
        }
    }
    /// Sets the fill/ink pair (`theme::chip::SELECTED`, `chip::SIDECHAIN`, …).
    pub fn tone(mut self, tone: ChipTone) -> Self {
        self.tone = tone;
        self
    }
    /// Omits the tag's own fill and ink so an interactive wrapper can own
    /// resting and hover colors without being occluded.
    pub fn inherit_colors(mut self) -> Self {
        self.inherit_colors = true;
        self
    }
}

impl Styled for RoutingTag {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for RoutingTag {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut tag = div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(theme::ICON_SM))
            .px(px(3.))
            .rounded(px(theme::radius::XS))
            .text_role(TextRole::MetricXs)
            .line_height(px(theme::LINE_CAPTION))
            .child(self.text);
        if !self.inherit_colors {
            tag = tag.bg(self.tone.bg).text_color(self.tone.fg);
        }
        refined(tag, &self.style)
    }
}

// ─── NoticeBlock ────────────────────────────────────────────────────────────

/// The notice families a [`NoticeBlock`] can wear.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeTone {
    /// Warning amber: a soft amber wash with warning ink.
    Warning,
    /// Danger red: the danger wash with danger ink.
    Danger,
    /// Information blue: a soft blue wash with info ink.
    Info,
}

impl NoticeTone {
    /// The `(background, foreground)` pair for this family. Warning and Info
    /// use [`theme::soft`]; Danger keeps its documented
    /// [`theme::status::DANGER_WASH`].
    pub fn colors(self) -> (Hsla, Hsla) {
        match self {
            Self::Warning => (theme::soft(theme::status::WARNING), theme::status::WARNING),
            Self::Danger => (theme::status::DANGER_WASH, theme::status::DANGER),
            Self::Info => (theme::soft(theme::status::INFO), theme::status::INFO),
        }
    }
}

/// A warning / danger / info notice card: a rounded wash, an optional bold
/// title, an optional body line and any extra visual children. It owns no
/// timer, counter, button callback or state — a notice that counts down or
/// carries actions keeps those on its owning view. A caller may replace the
/// tone's pair with [`Self::colors`].
#[derive(IntoElement)]
pub struct NoticeBlock {
    tone: NoticeTone,
    colors: Option<(Hsla, Hsla)>,
    title: Option<SharedString>,
    body: Option<SharedString>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl NoticeBlock {
    pub fn new(tone: NoticeTone) -> Self {
        Self {
            tone,
            colors: None,
            title: None,
            body: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    pub fn warning() -> Self {
        Self::new(NoticeTone::Warning)
    }
    pub fn danger() -> Self {
        Self::new(NoticeTone::Danger)
    }
    pub fn info() -> Self {
        Self::new(NoticeTone::Info)
    }
    /// Switches the family; any earlier custom color pair is cleared.
    pub fn tone(mut self, tone: NoticeTone) -> Self {
        self.tone = tone;
        self.colors = None;
        self
    }
    /// Replaces the family's pair with caller-supplied background and ink.
    pub fn colors(mut self, bg: Hsla, fg: Hsla) -> Self {
        self.colors = Some((bg, fg));
        self
    }
    /// The bold heading line, above the body and children.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }
    /// The regular body line, beneath the title and before the children.
    pub fn body(mut self, body: impl Into<SharedString>) -> Self {
        self.body = Some(body.into());
        self
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Styled for NoticeBlock {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for NoticeBlock {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let (bg, fg) = self.colors.unwrap_or_else(|| self.tone.colors());
        let block = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(px(theme::SPACE_1))
            .rounded(px(theme::radius::SM))
            .bg(bg)
            .text_color(fg)
            .p(px(theme::SPACE_2))
            .when_some(self.title, |block, title| {
                block.child(
                    div()
                        .min_w_0()
                        .text_role(TextRole::LabelStrong)
                        .text_color(fg)
                        .child(title),
                )
            })
            .when_some(self.body, |block, body| {
                block.child(
                    div()
                        .min_w_0()
                        .text_role(TextRole::Label)
                        .text_color(fg)
                        .child(body),
                )
            })
            .children(self.children);
        refined(block, &self.style)
    }
}

// ─── ButtonGroupFrame ───────────────────────────────────────────────────────

/// The square outer frame around a connected button group: no corner radius,
/// one 1 px [`theme::border::DEFAULT`] edge and clipped corners. The frame
/// owns only that border and the column stack: the `ActionButton::group_cell`
/// cells, their row dividers and every click / focus stay with the caller.
/// Child slots are appended in order; a caller's style refinement applies
/// last.
#[derive(IntoElement)]
pub struct ButtonGroupFrame {
    children: Vec<AnyElement>,
    style: StyleRefinement,
}

impl ButtonGroupFrame {
    pub fn new() -> Self {
        Self {
            children: Vec::new(),
            style: StyleRefinement::default(),
        }
    }
    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: IntoElement,
    {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }
}

impl Default for ButtonGroupFrame {
    fn default() -> Self {
        Self::new()
    }
}

impl Styled for ButtonGroupFrame {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for ButtonGroupFrame {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let frame = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .rounded_none()
            .border_1()
            .border_color(theme::border::DEFAULT)
            .overflow_hidden()
            .children(self.children);
        refined(frame, &self.style)
    }
}

// ─── Status item skin ───────────────────────────────────────────────────────

/// The status bar item's skin, applied to the caller's own element so the
/// id, the hover and click handlers, the accessible label and the
/// 150 / 220 / 140 ms open state machine stay on the one element the pointer
/// enters. `open` and `fill` are the state machine's answers, passed in: a
/// filled item wears its fill at rest and lifts within the danger family on
/// hover; an unfilled one takes the interactive face on hover and while
/// open. The `hover` group here is paint only — it registers no event.
pub fn status_item_skin(el: Stateful<Div>, open: bool, fill: Option<Hsla>) -> Stateful<Div> {
    let el = el
        .flex()
        .items_center()
        .gap(px(theme::space::SPACE_1_5))
        .h(px(theme::STATUS_ITEM_HEIGHT))
        .px(px(theme::SPACE_2))
        .rounded(px(theme::RADIUS_SM))
        .text_role(TextRole::Label);
    match fill {
        Some(fill) => el
            .bg(fill)
            .hover(|style| style.bg(theme::status::DANGER_HOVER)),
        None => el
            .hover(|style| style.bg(theme::surface::INTERACTIVE))
            .when(open, |el| el.bg(theme::surface::INTERACTIVE)),
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;
