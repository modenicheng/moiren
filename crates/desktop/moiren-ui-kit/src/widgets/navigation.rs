//! Shared workspace and window actions, Figma 59:542 and 56:512.

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ActionIcon;
use super::action_style::{Paint, SampleState, Skin, styled_control};
use crate::theme;
use crate::theme::controls as t;
use moiren_i18n::t;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, Debug)]
pub enum WindowAction {
    Minimize,
    Maximize,
    Close,
}

impl WindowAction {
    fn icon(self) -> ActionIcon {
        match self {
            Self::Minimize => ActionIcon::Minimize,
            Self::Maximize => ActionIcon::Maximize,
            Self::Close => ActionIcon::Close,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize window",
            Self::Maximize => "Maximize window",
            Self::Close => "Close window",
        }
    }
}

/// Caller-owned window action, including the application's close/tray policy.
#[derive(IntoElement)]
pub struct WindowControlButton {
    id: ElementId,
    action: WindowAction,
    disabled: bool,
    on_click: Option<ClickHandler>,
    tooltip: Option<SharedString>,
    sample: Option<SampleState>,
}

impl WindowControlButton {
    pub fn new(id: impl Into<ElementId>, action: WindowAction) -> Self {
        Self {
            id: id.into(),
            action,
            disabled: false,
            on_click: None,
            tooltip: None,
            sample: None,
        }
    }
    /// Disables the control: it leaves the focus order, ignores presses and
    /// paints the skin's disabled slot.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Shows a hover tooltip alongside the control's accessible action name.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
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
        self.sample = Some(state);
        self
    }
}

impl RenderOnce for WindowControlButton {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let normal = Paint::new(
            theme::surface::TRANSPARENT,
            theme::fg::MUTED,
            theme::surface::TRANSPARENT,
        );
        let close = matches!(self.action, WindowAction::Close);
        let skin = Skin {
            normal,
            // The close face is a light danger red: the white accent ink
            // sinks into it (WCAG 2.8:1), so hover wears the dark ink like
            // every danger skin; the pressed red is dark enough for white.
            hover: Paint::new(
                if close {
                    theme::status::DANGER
                } else {
                    theme::surface::RAISED
                },
                if close {
                    theme::fg::ON_DANGER
                } else {
                    theme::fg::MUTED
                },
                theme::surface::TRANSPARENT,
            ),
            pressed: Paint::new(
                if close {
                    theme::status::CLOSE_PRESSED
                } else {
                    theme::surface::PRESSED
                },
                if close {
                    theme::fg::ON_ACCENT
                } else {
                    theme::fg::MUTED
                },
                theme::surface::TRANSPARENT,
            ),
            disabled: normal,
            focus: normal,
        };
        styled_control(
            base::Button::new(self.id)
                .disabled(self.disabled)
                .accessibility_label(t!(self.action.label())),
            skin,
            self.disabled,
            self.sample,
        )
        .rounded_none()
        .w(px(t::WINDOW_WIDTH))
        .h(px(t::HIT_TARGET))
        .child(self.action.icon().element())
        .when_some(self.tooltip, |s, text| {
            s.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            })
        })
        .when_some(self.on_click, |s, handler| {
            s.on_click(move |e, w, cx| handler(e, w, cx))
        })
    }
}

/// Workspace or page tab; the owner controls selection and navigation.
#[derive(IntoElement)]
pub struct WorkspaceTab {
    id: ElementId,
    label: SharedString,
    icon: Option<ActionIcon>,
    active: bool,
    enabled: bool,
    on_click: Option<ClickHandler>,
    tooltip: Option<SharedString>,
    sample: Option<SampleState>,
    page: bool,
}

impl WorkspaceTab {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            active: false,
            enabled: true,
            on_click: None,
            tooltip: None,
            sample: None,
            page: false,
        }
    }
    /// Lays the tab out for a page toolbar instead of the workspace strip:
    /// content width and the parent's full height, without the workspace
    /// tab's fixed basis and toolbar height. The text, hover fill, accent
    /// underline, selection semantics and keyboard behaviour stay one
    /// implementation — only the metrics differ.
    pub fn page(mut self) -> Self {
        self.page = true;
        self
    }
    pub fn icon(mut self, icon: ActionIcon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
    /// Selects the tab: the unified spelling of [`Self::active`].
    pub fn selected(mut self, selected: bool) -> Self {
        self.active = selected;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    /// Disables the tab: the positive-polarity spelling of [`Self::enabled`].
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.enabled = !disabled;
        self
    }
    /// Shows a hover tooltip beside the tab's accessible label.
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
    #[cfg(feature = "component-gallery")]
    pub fn sample(mut self, state: SampleState) -> Self {
        self.enabled &= !matches!(state, SampleState::Disabled);
        self.sample = Some(state);
        self
    }
}

impl RenderOnce for WorkspaceTab {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let normal = Paint::new(
            theme::surface::TRANSPARENT,
            if self.active {
                theme::fg::PRIMARY
            } else {
                theme::fg::SECONDARY
            },
            theme::surface::TRANSPARENT,
        );
        let skin = Skin {
            normal,
            hover: Paint {
                bg: theme::surface::RAISED,
                ..normal
            },
            pressed: Paint {
                bg: theme::surface::PRESSED,
                ..normal
            },
            disabled: Paint {
                fg: theme::fg::TAB_DISABLED,
                ..normal
            },
            focus: normal,
        };
        styled_control(
            base::Button::new(self.id)
                .selected(self.active)
                .disabled(!self.enabled)
                .accessibility_label(self.label.clone()),
            skin,
            !self.enabled,
            self.sample,
        )
        .role(Role::Tab)
        .aria_selected(self.active)
        .px(px(theme::SPACE_3))
        .gap(px(theme::SPACE_2))
        .font_family(t::FONT)
        .text_size(px(theme::TEXT_SM))
        .line_height(px(theme::LINE_LABEL))
        .font_weight(if self.active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .when_some(self.icon, |s, icon| s.child(icon.element()))
        .child(div().min_w_0().truncate().child(self.label))
        .when(self.active, |s| {
            s.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(theme::ACCENT_BAR_W))
                    .bg(theme::border::FOCUS),
            )
        })
        .when_some(self.tooltip, |s, text| {
            s.tooltip(move |window, cx| {
                component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            })
        })
        .when_some(self.on_click, |s, handler| {
            s.on_click(move |e, w, cx| handler(e, w, cx))
        })
        // Elasticity (design 21 §2): the workspace tab's width is a flex
        // basis with a shrink floor, not a fixed extent — `styled_control`'s
        // `flex_none` is overridden so the toolbar can reclaim space when the
        // window narrows, while the basis keeps the approved uniform width at
        // rest. The label wraps in a `min_w_0 + truncate` div so a squeezed
        // tab ellipsizes instead of painting past its bounds. The page layout
        // keeps the transmitted flex_none (content width) and fills its own
        // toolbar row; it is square, like the quiet page tabs it replaces.
        .when(self.page, |tab| tab.h_full().rounded_none())
        .when(!self.page, |tab| {
            tab.flex_initial()
                .flex_basis(px(t::TAB_WIDTH))
                .min_w(px(t::TAB_MIN_WIDTH))
                .h(px(t::TOOLBAR))
        })
    }
}
