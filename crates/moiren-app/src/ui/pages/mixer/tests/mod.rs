// Shared imports and module declarations for the mixer page tests.
use super::super::{Page, WorkspaceView};
use super::model::reorder;
use crate::service::test_support::plugin_with_roles;
use crate::ui::editors::{PAN_STEP, fader_readout_gain};
use crate::ui::shell::StudioShell;
use crate::ui::shell::test_harness::{
    finish_service, settle_panels, shell_with_state, test_shell, test_shell_with, wait_until,
};
use crate::ui::widgets::fader::{FaderScale, send_gain};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext, Entity, Modifiers, MouseButton, MouseMoveEvent, Pixels, PlatformInput, ScrollDelta,
    ScrollWheelEvent, SharedString, TestAppContext, VisualTestContext, point, px, size,
};
use moiren_core::graph::{EdgeId, NodeId, NodeKind, PortId};
use moiren_plugins::spec::PluginBusRole;
use std::time::Duration;

use super::routing;

mod balance;
mod fader_edit;
mod input_dropdown;
mod layout;
mod meter_cache;
mod routing_rows;
mod sidechain;
mod support;
