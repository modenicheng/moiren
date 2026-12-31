//! Cross-page right-hand inspector modules: standalone `InspectorView` entity,
//! node inspector, rotary dials, EQ editor, headline plots, spectrum controls,
//! and live plot hot layer.

pub(crate) use std::rc::Rc;

pub(crate) use crate::service::AppRequest;
pub(crate) use gpui_kit::prelude::*;
pub(crate) use gpui_kit::*;
pub(crate) use moiren_i18n::t;

pub(crate) use super::observe::TestObserve;
pub(crate) use super::pages::Page;
pub(crate) use super::pages::graph::{binding_choices, graph_canvas, node_catalog};
pub(crate) use super::shell::{StudioShell, controls};
pub(crate) use super::theme;
pub(crate) use super::theme::RoleText;
pub(crate) use super::widgets::action_assets::ActionIcon;
pub(crate) use super::widgets::actions::{ActionButton, ButtonVariant};

pub(crate) mod dials;
mod eq_editor;
pub(in crate::ui) mod headline;
pub(in crate::ui) mod node_inspector;
pub(crate) mod plots;
mod spectrum_controls;
mod spectrum_view;
pub(crate) mod view;

pub(crate) use node_inspector::inspector;
pub(crate) use plots::{InspectorPlotFrame, InspectorPlotLayer, InspectorPlots};
#[cfg(test)]
pub(crate) use view::DANGER_DEAD_ZONE;
#[cfg(all(test, feature = "gpui-test"))]
pub(crate) use view::{ArmedDanger, danger_press};
pub(crate) use view::{DANGER_PATIENCE, DangerConfirm, DangerPress};
pub(crate) use view::{DangerTarget, InspectorSection, InspectorView};
