//! The host and its portable stub share one shutdown contract.
#![forbid(unsafe_code)]

use moiren_plugin_host::PluginUiHost;

#[test]
fn repeated_shutdown_of_an_empty_host_leaves_no_live_editors() {
    let host = PluginUiHost::new().expect("start empty host");
    host.shutdown();
    host.shutdown();
    assert!(host.live_statuses().is_empty());
    assert!(host.drain_dirty_checkpoints().is_empty());
}
