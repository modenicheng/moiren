//! Figma Navigation & Actions translated into native, reusable gpui components.
//!
//! Base Button/Toggle own focus, Enter/Space activation and accessibility.
//! These components own the visual contract; callbacks request changes and
//! never infer that the audio engine has accepted or applied them.

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ActionIcon;
use super::action_style::{Paint, SampleState, Skin, styled_control};
use crate::theme;
use crate::theme::controls as t;
pub use t::{ControlSize, Density};

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type ToggleHandler = Box<dyn Fn(bool, &ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug, Default)]
pub enum ButtonVariant {
    Primary,
    Danger,
    #[default]
    Secondary,
    Ghost,
}

impl ButtonVariant {
    fn skin(self) -> Skin {
        let (normal, hover, pressed, disabled) = match self {
            Self::Primary => (
                Paint::new(t::PRIMARY, t::ON_ACCENT, theme::BORDER),
                Paint::new(t::PRIMARY_HOVER, t::ON_ACCENT, theme::BORDER),
                Paint::new(t::PRIMARY_PRESSED, t::ON_ACCENT, theme::BORDER),
                Paint::new(t::PRIMARY_MUTED, theme::TEXT_MUTED, theme::BORDER),
            ),
            Self::Danger => (
                Paint::new(theme::DANGER, theme::ON_DANGER, theme::DANGER),
                Paint::new(t::DANGER_HOVER, theme::ON_DANGER, theme::DANGER),
                Paint::new(t::DANGER_PRESSED, theme::ON_DANGER, theme::DANGER),
                Paint::new(t::DANGER_DISABLED, theme::TEXT_MUTED, theme::DANGER),
            ),
            Self::Secondary => (
                Paint::new(t::RAISED, theme::TEXT, theme::BORDER),
                Paint::new(t::RAISED, theme::TEXT, theme::BORDER),
                Paint::new(theme::WINDOW_BG, theme::TEXT, theme::BORDER),
                Paint::new(t::RAISED, theme::TEXT_FAINT, theme::BORDER),
            ),
            Self::Ghost => (
                Paint::new(t::TRANSPARENT, theme::TEXT_MUTED, t::TRANSPARENT),
                Paint::new(t::RAISED, theme::TEXT_MUTED, t::TRANSPARENT),
                Paint::new(theme::WINDOW_BG, theme::TEXT_MUTED, t::TRANSPARENT),
                Paint::new(t::TRANSPARENT, theme::TEXT_FAINT, t::TRANSPARENT),
            ),
        };
        Skin {
            normal,
            hover,
            pressed,
            disabled,
            focus: normal,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ButtonShape {
    Standard,
    Square,
    GroupCell,
}

/// Filled (Primary/Danger) or Quiet (Secondary/Ghost) button, Figma 49:238/51:358.
#[derive(IntoElement)]
pub struct ActionButton {
    id: ElementId,
    label: SharedString,
    variant: ButtonVariant,
    size: ControlSize,
    density: Density,
    icon: Option<ActionIcon>,
    icon_only: bool,
    selected: Option<bool>,
    disabled: bool,
    on_click: Option<ClickHandler>,
    tooltip: Option<SharedString>,
    full_width: bool,
    justify_start: bool,
    trailing: Option<SharedString>,
    trailing_icon: Option<ActionIcon>,
    shape: ButtonShape,
    sample: Option<SampleState>,
    focus: Option<FocusHandle>,
}

impl ActionButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            variant: ButtonVariant::default(),
            size: ControlSize::default(),
            density: Density::default(),
            icon: None,
            icon_only: false,
            selected: None,
            disabled: false,
            on_click: None,
            tooltip: None,
            full_width: false,
            justify_start: false,
            trailing: None,
            trailing_icon: None,
            shape: ButtonShape::Standard,
            sample: None,
            focus: None,
        }
    }
    /// A caller-owned choice, not a momentary primary action. Keep the
    /// pressed state exposed to assistive technology in sync with its fill.
    pub fn choice(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        if selected {
            self.variant = ButtonVariant::Primary;
        }
        self
    }

    /// A low-emphasis navigation or filter choice, not a primary action.
    pub fn quiet_choice(mut self, selected: bool) -> Self {
        self.selected = Some(selected);
        self.variant(if selected {
            ButtonVariant::Secondary
        } else {
            ButtonVariant::Ghost
        })
    }

    /// Full-width option in a dropdown, including the current selection.
    pub fn menu_item(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<Option<bool>>,
    ) -> Self {
        Self::new(id, label)
            .size(ControlSize::Small)
            .variant(ButtonVariant::Ghost)
            .when_some(selected.into(), Self::choice)
            .full_width()
            .justify_start()
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.focus = Some(focus.clone());
        self
    }
    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }
    pub fn justify_start(mut self) -> Self {
        self.justify_start = true;
        self
    }
    pub fn trailing(mut self, text: impl Into<SharedString>) -> Self {
        self.trailing = Some(text.into());
        self
    }
    /// An icon painted after the label, before any trailing text — the
    /// dropdown chevron on a select-style trigger.
    pub fn trailing_icon(mut self, icon: ActionIcon) -> Self {
        self.trailing_icon = Some(icon);
        self
    }
    pub fn square(mut self) -> Self {
        self.shape = ButtonShape::Square;
        self
    }
    /// Flat cell in a connected grid. Its parent owns the outline and dividers.
    pub fn group_cell(mut self) -> Self {
        self.shape = ButtonShape::GroupCell;
        self.full_width()
    }
    pub fn size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }
    pub fn density(mut self, density: Density) -> Self {
        self.density = density;
        self
    }
    pub fn icon(mut self, icon: ActionIcon) -> Self {
        self.icon = Some(icon);
        self
    }
    /// Paint only the icon in a square hit target; the label stays available
    /// to accessibility and tooltips. Requires `icon`.
    pub fn icon_only(mut self) -> Self {
        self.icon_only = true;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
    // Preview-only state injection; the component gallery is the only user.
    #[cfg(feature = "component-gallery")]
    pub fn sample(mut self, state: SampleState) -> Self {
        self.disabled |= matches!(state, SampleState::Disabled);
        self.sample = Some(state);
        self
    }
}

impl RenderOnce for ActionButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let m = self.size.metrics(self.density);
        let icon_only = self.icon_only && self.icon.is_some();
        let tooltip = self
            .tooltip
            .or_else(|| icon_only.then(|| self.label.clone()));
        styled_control(
            base::Button::new(self.id)
                .disabled(self.disabled)
                .accessibility_label(self.label.clone())
                .when_some(self.selected, |button, selected| {
                    button.selected(selected).aria_toggled(selected.into())
                })
                .when_some(self.focus, |button, focus| button.track_focus(&focus)),
            self.variant.skin(),
            self.disabled,
            self.sample,
        )
        .h(px(m.height))
        .px(px(m.padding))
        .gap(px(m.gap))
        .font_family(t::FONT)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(m.font))
        .line_height(px(m.line_height))
        .when(self.full_width, |s| s.w_full().justify_center())
        .when(self.justify_start, |s| s.justify_start())
        .when(self.shape != ButtonShape::Standard, |s| s.rounded_none())
        .when(self.shape == ButtonShape::GroupCell, |s| {
            s.border_0().h_full()
        })
        .when(icon_only, |s| {
            s.w(px(m.height)).justify_center().px(px(theme::SPACE_1_5))
        })
        .when_some(self.icon, |s, icon| s.child(icon.element()))
        .when(!icon_only, |s| s.child(self.label))
        .when_some(self.trailing_icon, |s, icon| s.child(icon.element()))
        .when_some(self.trailing, |s, text| s.child(div().flex_1()).child(text))
        .when_some(tooltip, |s, text| {
            s.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            })
        })
        .when_some(self.on_click, |s, handler| {
            s.on_click(move |e, w, cx| handler(e, w, cx))
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub enum IconIntent {
    #[default]
    Neutral,
    Accent,
    Danger,
}

impl IconIntent {
    fn skin(self) -> Skin {
        let normal = match self {
            Self::Neutral => Paint::new(t::TRANSPARENT, theme::TEXT_MUTED, theme::BORDER),
            Self::Accent => Paint::new(t::PRIMARY_MUTED, t::PRIMARY, theme::BORDER),
            Self::Danger => Paint::new(t::TRANSPARENT, theme::DANGER, theme::BORDER),
        };
        let (hover, pressed) = match self {
            Self::Neutral => (
                Paint::new(t::RAISED, theme::TEXT_MUTED, theme::BORDER),
                Paint::new(theme::WINDOW_BG, theme::TEXT_MUTED, theme::BORDER),
            ),
            Self::Accent => (
                Paint::new(t::PRIMARY_HOVER, t::ON_ACCENT, theme::BORDER),
                Paint::new(t::PRIMARY_PRESSED, t::ON_ACCENT, theme::BORDER),
            ),
            Self::Danger => (
                Paint::new(theme::DANGER, theme::ON_DANGER, theme::BORDER),
                Paint::new(theme::DANGER, theme::ON_DANGER, theme::BORDER),
            ),
        };
        Skin {
            normal,
            hover,
            pressed,
            disabled: Paint::new(
                if matches!(self, Self::Accent) {
                    t::PRIMARY_MUTED
                } else {
                    t::CONTROL_DISABLED
                },
                t::DISABLED,
                theme::BORDER,
            ),
            focus: if matches!(self, Self::Accent) {
                Paint::new(t::PRIMARY, t::ON_ACCENT, theme::BORDER)
            } else {
                normal
            },
        }
    }
}

/// Standard icon button, Figma 52:448. An accessible action name is required.
#[derive(IntoElement)]
pub struct IconButton {
    button: ActionButton,
    icon: ActionIcon,
    intent: IconIntent,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: ActionIcon) -> Self {
        Self {
            button: ActionButton::new(id, label),
            icon,
            intent: IconIntent::Neutral,
        }
    }
    pub fn intent(mut self, intent: IconIntent) -> Self {
        self.intent = intent;
        self
    }
    pub fn size(mut self, size: ControlSize) -> Self {
        self.button.size = size;
        self
    }
    pub fn density(mut self, density: Density) -> Self {
        self.button.density = density;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.button.disabled = disabled;
        self
    }
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.button.on_click = Some(Box::new(handler));
        self
    }
    #[cfg(feature = "component-gallery")]
    pub fn sample(mut self, state: SampleState) -> Self {
        self.button = self.button.sample(state);
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let b = self.button;
        styled_control(
            base::Button::new(b.id)
                .disabled(b.disabled)
                .accessibility_label(b.label),
            self.intent.skin(),
            b.disabled,
            b.sample,
        )
        .size(px(b.size.metrics(b.density).height))
        .child(self.icon.element())
        .when_some(b.on_click, |s, handler| {
            s.on_click(move |e, w, cx| handler(e, w, cx))
        })
    }
}

/// Controlled icon toggle, Figma 54:488. The owner must confirm selection.
#[derive(IntoElement)]
pub struct ToggleIconButton {
    id: ElementId,
    label: SharedString,
    icon: ActionIcon,
    selected: bool,
    disabled: bool,
    on_change: Option<ToggleHandler>,
    sample: Option<SampleState>,
}

impl ToggleIconButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>, icon: ActionIcon) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon,
            selected: false,
            disabled: false,
            on_change: None,
            sample: None,
        }
    }
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn on_change(
        mut self,
        handler: impl Fn(bool, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
    #[cfg(feature = "component-gallery")]
    pub fn sample(mut self, state: SampleState) -> Self {
        self.disabled |= matches!(state, SampleState::Disabled);
        self.sample = Some(state);
        self
    }
}

impl RenderOnce for ToggleIconButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let normal = if self.selected {
            Paint::new(t::PRIMARY_MUTED, t::ON_ACCENT, t::PRIMARY)
        } else {
            Paint::new(t::TRANSPARENT, theme::TEXT_MUTED, theme::BORDER)
        };
        let skin = Skin {
            normal,
            hover: if self.selected {
                Paint::new(t::PRIMARY_HOVER, t::ON_ACCENT, t::PRIMARY)
            } else {
                Paint::new(t::RAISED, theme::TEXT_MUTED, theme::BORDER)
            },
            pressed: if self.selected {
                Paint::new(t::PRIMARY_PRESSED, t::ON_ACCENT, t::PRIMARY)
            } else {
                Paint::new(theme::WINDOW_BG, theme::TEXT_MUTED, theme::BORDER)
            },
            disabled: Paint::new(normal.bg, t::DISABLED, normal.border),
            focus: normal,
        };
        styled_control(
            base::Toggle::new(self.id)
                .pressed(self.selected)
                .disabled(self.disabled)
                .accessibility_label(self.label),
            skin,
            self.disabled,
            self.sample,
        )
        .size(px(t::HIT_TARGET))
        .child(self.icon.element())
        .when(self.selected, |s| {
            s.child(
                div()
                    .absolute()
                    .top(px(t::INDICATOR_INSET))
                    .right(px(t::INDICATOR_INSET))
                    .size(px(t::INDICATOR_SIZE))
                    .rounded_full()
                    .bg(if self.disabled {
                        theme::TEXT_FAINT
                    } else {
                        t::INDICATOR
                    }),
            )
        })
        .when_some(self.on_change, |s, handler| {
            s.on_change(move |value, e, w, cx| handler(value, e, w, cx))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ButtonVariant, IconIntent, theme};

    /// `0xRRGGBB`, because `Hsla` has no `PartialEq`.
    fn rgb8(color: gpui_kit::Hsla) -> u32 {
        let rgba = color.to_rgb();
        ((rgba.r * 255.0).round() as u32) << 16
            | ((rgba.g * 255.0).round() as u32) << 8
            | (rgba.b * 255.0).round() as u32
    }

    #[test]
    fn danger_skins_use_the_dark_status_ink() {
        let skin = ButtonVariant::Danger.skin();
        for paint in [skin.normal, skin.hover, skin.pressed, skin.focus] {
            assert_eq!(
                rgb8(paint.fg),
                rgb8(theme::ON_DANGER),
                "a danger fill must use the dark ink, not the accent white"
            );
        }

        let intent = IconIntent::Danger.skin();
        for paint in [intent.normal, intent.hover, intent.pressed] {
            if rgb8(paint.bg) != 0 {
                assert_eq!(rgb8(paint.fg), rgb8(theme::ON_DANGER));
            }
        }
    }
}
