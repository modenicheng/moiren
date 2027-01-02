//! Shared workspace and window actions, Figma 59:542 and 56:512.

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::ActionIcon;
use super::action_style::{Paint, SampleState, Skin, styled_control};
use crate::theme;
use crate::theme::controls as t;
use crate::theme::text::RoleText;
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
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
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

/// Standard left navigation rail width for Settings and Devices pages.
pub const SIDE_RAIL_WIDTH: f32 = 228.;
/// Compact left navigation rail width when narrow window chrome is active.
pub const SIDE_RAIL_COMPACT_WIDTH: f32 = 188.;

/// Shared left navigation rail container matching Panel/Library/Inspector surfaces.
#[derive(IntoElement)]
pub struct SideRail {
    id: ElementId,
    title: SharedString,
    width: f32,
    header_action: Option<AnyElement>,
    nav: Option<AnyElement>,
}

impl SideRail {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: SIDE_RAIL_WIDTH,
            header_action: None,
            nav: None,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn header_action(mut self, action: impl IntoElement) -> Self {
        self.header_action = Some(action.into_any_element());
        self
    }

    pub fn nav(mut self, nav: impl IntoElement) -> Self {
        self.nav = Some(nav.into_any_element());
        self
    }
}

impl RenderOnce for SideRail {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        use crate::observe::TestObserve;

        div()
            .id(self.id)
            .flex_none()
            .w(px(self.width))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::surface::PANEL)
            .border_r_1()
            .border_color(theme::border::DEFAULT)
            .child(
                div()
                    .flex_none()
                    .h(px(48.))
                    .px(px(theme::SPACE_4))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(theme::SPACE_2))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_role(theme::TextRole::Heading)
                            .text_color(theme::fg::PRIMARY)
                            .child(self.title),
                    )
                    .when_some(self.header_action, |row, action| row.child(action)),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(theme::HAIRLINE_W))
                    .w_full()
                    .bg(theme::border::HAIRLINE),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(10.))
                    .py(px(theme::SPACE_3))
                    .when_some(self.nav, |body, nav| body.child(nav)),
            )
            .gpui_test_observe()
    }
}

/// Interactive row inside a [`SideRail`]: crisp active surface with accent
/// bar, leading 16px icon, standard 12px Inter label, and optional trailing
/// flex count pill (never an overlapping absolute overlay).
#[derive(IntoElement)]
pub struct RailNavItem {
    id: ElementId,
    label: SharedString,
    icon: Option<ActionIcon>,
    active: bool,
    is_tab: bool,
    count: Option<(usize, bool)>,
    on_click: Option<ClickHandler>,
    sample: Option<SampleState>,
}

impl RailNavItem {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            active: false,
            is_tab: false,
            count: None,
            on_click: None,
            sample: None,
        }
    }

    pub fn icon(mut self, icon: ActionIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn selected(self, selected: bool) -> Self {
        self.active(selected)
    }

    /// Marks the item with `Role::Tab` and `aria_selected`.
    pub fn tab(mut self) -> Self {
        self.is_tab = true;
        self
    }

    /// Renders a trailing count pill; `live` highlights the count in success cyan.
    pub fn count(mut self, count: usize, live: bool) -> Self {
        self.count = Some((count, live));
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
        self.sample = Some(state);
        self
    }
}

impl RenderOnce for RailNavItem {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let active = self.active;
        let skin = if active {
            let normal = Paint::new(
                theme::surface::RAISED,
                theme::fg::PRIMARY,
                theme::border::DEFAULT,
            );
            Skin {
                normal,
                hover: normal,
                pressed: Paint::new(
                    theme::surface::PRESSED,
                    theme::fg::PRIMARY,
                    theme::border::DEFAULT,
                ),
                disabled: normal,
                focus: normal,
            }
        } else {
            let normal = Paint::new(
                theme::surface::TRANSPARENT,
                theme::fg::SECONDARY,
                theme::surface::TRANSPARENT,
            );
            Skin {
                normal,
                hover: Paint::new(
                    theme::surface::RAISED,
                    theme::fg::PRIMARY,
                    theme::surface::TRANSPARENT,
                ),
                pressed: Paint::new(
                    theme::surface::PRESSED,
                    theme::fg::PRIMARY,
                    theme::surface::TRANSPARENT,
                ),
                disabled: normal,
                focus: normal,
            }
        };
        let button = base::Button::new(self.id)
            .selected(active)
            .accessibility_label(self.label.clone());
        styled_control(button, skin, false, self.sample)
            .when(self.is_tab, |s| s.role(Role::Tab).aria_selected(active))
            .relative()
            .w_full()
            .h(px(36.))
            .px(px(theme::SPACE_3))
            .gap(px(10.))
            .justify_start()
            .rounded(px(theme::RADIUS_MD))
            .font_family(t::FONT)
            .text_size(px(theme::TEXT_SM))
            .line_height(px(theme::LINE_LABEL))
            .font_weight(if active {
                FontWeight::BOLD
            } else {
                FontWeight::NORMAL
            })
            .when(active, |s| {
                s.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(theme::ACCENT_BAR_W))
                        .rounded(px(1.))
                        .bg(theme::border::FOCUS),
                )
            })
            .when_some(self.icon, |s, icon| {
                s.child(
                    component::Icon::default()
                        .path(icon.path())
                        .size(px(theme::ICON_MD))
                        .text_color(if active {
                            theme::border::FOCUS
                        } else {
                            theme::fg::MUTED
                        })
                        .flex_none(),
                )
            })
            .child(div().flex_1().min_w_0().truncate().child(self.label))
            .when_some(self.count, |s, (n, live)| {
                s.child(
                    div()
                        .flex_none()
                        .min_w(px(20.))
                        .h(px(18.))
                        .px(px(6.))
                        .rounded(px(theme::RADIUS_SM))
                        .bg(if active {
                            theme::surface::PANEL
                        } else {
                            theme::surface::CANVAS
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_role(theme::TextRole::MetricXs)
                        .text_color(if live {
                            theme::status::SUCCESS
                        } else if active {
                            theme::fg::SECONDARY
                        } else {
                            theme::fg::MUTED
                        })
                        .child(n.to_string()),
                )
            })
            .when_some(self.on_click, |s, handler| {
                s.on_click(move |e, w, cx| handler(e, w, cx))
            })
    }
}
