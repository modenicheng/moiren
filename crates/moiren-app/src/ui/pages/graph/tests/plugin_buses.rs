//! The plugin inspector's bus summary (design 27 §3.2, S4c/S3c-3): a bound
//! plugin that declares sidechain or aux input buses lists each one by name,
//! reported role (`SC` / `AUX`) and native width under its main-pair summary;
//! a plugin without extra inputs shows no bus block at all, so the inspector
//! never invents a sidechain the descriptor does not declare.

use super::*;
use crate::service::{AppRequest, GraphEdit, PluginAssignment, PluginLibrary, ServiceContext};
use moiren_core::graph::NodeKind;
use moiren_plugins::{
    sandbox::{SandboxDescriptor, SandboxReport},
    spec::{PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat},
};

fn descriptor(id: &str, name: &str, buses: PluginBusLayout) -> PluginDescriptor {
    PluginDescriptor {
        format: PluginFormat::Vst3,
        path: format!("/plugins/{id}.vst3").into(),
        id: id.into(),
        name: name.into(),
        vendor: "Moiren".into(),
        version: "1.0".into(),
        input_channels: 2,
        output_channels: 2,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses,
    }
}

fn bus(index: u32, name: &str, channels: u32, role: PluginBusRole) -> PluginAudioBus {
    PluginAudioBus {
        index,
        name: name.into(),
        channels,
        role,
        default_active: false,
    }
}

fn line(role: &str, channels: u32) -> String {
    moiren_i18n::t!("%{role} · %{channels} ch", role = role, channels = channels).into_owned()
}

#[gpui_kit::test]
fn plugin_inspector_lists_declared_sidechain_and_aux_inputs_by_role_and_width(
    cx: &mut gpui_kit::TestAppContext,
) {
    let sidechained = descriptor(
        "org.moiren.sidechained",
        "Sidechained",
        PluginBusLayout {
            aux_inputs: vec![
                bus(1, "Sidechain In", 2, PluginBusRole::Sidechain),
                bus(3, "Aux", 1, PluginBusRole::Aux),
            ],
            aux_outputs: Vec::new(),
        },
    );
    let plain = descriptor("org.moiren.plain", "Plain", PluginBusLayout::default());
    let keys = [sidechained.stable_id(), plain.stable_id()];
    let library = PluginLibrary::from_sandbox_report(SandboxReport {
        descriptors: [sidechained, plain]
            .into_iter()
            .map(|descriptor| SandboxDescriptor {
                descriptor,
                parameters: Vec::new(),
                latency_frames: 0,
                presets: Vec::new(),
            })
            .collect(),
        failures: Vec::new(),
    });
    let mut context = ServiceContext::default();
    context.replace_plugins(library);
    let (view, cx, runtime) = test_shell_with(cx, context);
    cx.update(|window, _| window.resize(size(px(1600.), px(1000.))));

    // One Plugin node per descriptor, each assigned in its creating edit.
    let mut nodes = Vec::new();
    for (label, key) in ["A", "B"].into_iter().zip(keys) {
        let existing = view.update(cx, |shell, cx| {
            let ids = shell
                .state
                .read(cx)
                .snapshot
                .graph
                .graph
                .nodes()
                .iter()
                .filter(|node| node.kind() == NodeKind::Plugin)
                .map(|node| node.id())
                .collect::<std::collections::BTreeSet<_>>();
            shell.state.update(cx, |state, _| {
                state.dispatch(AppRequest::EditGraph(GraphEdit::AddPluginNode {
                    label: label.into(),
                    channels: 2,
                    assignment: PluginAssignment {
                        id: key.clone(),
                        preset: None,
                        preset_program: None,
                    },
                }))
            });
            ids
        });
        nodes.push(wait_for(Duration::from_secs(3), || {
            view.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| state.poll());
                shell
                    .state
                    .read(cx)
                    .snapshot
                    .graph
                    .graph
                    .nodes()
                    .iter()
                    .find(|node| node.kind() == NodeKind::Plugin && !existing.contains(&node.id()))
                    .map(|node| node.id())
            })
        }));
    }

    // The sidechained plugin: the main-pair summary, then one row per
    // declared bus with the role the format reported and its own width.
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(nodes[0]);
        shell.chrome.inspector_open = true;
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("plugin-bus-0").label(),
            Some(format!("Sidechain In: {}", line("SC", 2)).as_str())
        );
        assert_eq!(
            window.find("plugin-bus-1").label(),
            Some(format!("Aux: {}", line("AUX", 1)).as_str())
        );
        assert!(window.try_find("plugin-bus-2").is_none());
    });

    // The plain plugin: no extra inputs, no bus block.
    view.update(cx, |shell, cx| {
        shell.selection.node = Some(nodes[1]);
        cx.notify();
    });
    render(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("plugin-bus-0").is_none());
    });
    finish_service(runtime);
}
