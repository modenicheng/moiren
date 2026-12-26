use super::{
    Density, PageCell, ServiceRuntime, StudioShell, UiState, actions, bind_graph_history_shortcuts,
    bind_shell_shortcuts, desktop, devices, pages, settings, theme,
};
use crate::ui::shell::test_harness::{
    finish_service, initial_projection, settle_panels, shell_with_state, spawn_service, test_shell,
    wait_for, wait_until,
};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, point, px, size};
use std::time::Duration;

mod chrome;
mod clip_latch;
mod graph_selection;
mod inspector;
mod poll_visibility;
mod preferences_quit;
mod settings_page;
mod shortcuts;
mod statusbar_library;
mod undo_editors;
