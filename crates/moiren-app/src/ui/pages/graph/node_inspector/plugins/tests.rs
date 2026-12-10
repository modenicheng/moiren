// Avoid importing the GPUI test attribute into the portable test module.
use super::plugin_bind_edit;
use crate::service::{GraphEdit, PluginLibrary, ServiceContext, ServiceGraph};
use moiren_core::graph::{NodeId, NodeKind};
use moiren_plugins::{
    sandbox::{SandboxDescriptor, SandboxReport},
    spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
};
use std::sync::Arc;

#[test]
fn plugin_picker_adapts_unwired_nodes_and_spares_wired_routes() {
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        path: "fixtures/adapt.clap".into(),
        id: "org.moiren.adapt".into(),
        name: "Adapt Fixture".into(),
        vendor: "Moiren".into(),
        version: "1.0".into(),
        input_channels: 6,
        output_channels: 6,
        is_synth: false,
        has_editor: false,
        categories: Vec::new(),
        buses: PluginBusLayout::default(),
    };
    let key = descriptor.stable_id();
    let mut context = ServiceContext::default();
    context.plugins = Arc::new(PluginLibrary::from_sandbox_report(SandboxReport {
        descriptors: vec![SandboxDescriptor {
            descriptor,
            parameters: Vec::new(),
            latency_frames: 0,
            presets: Vec::new(),
        }],
        failures: Vec::new(),
    }));
    let add_plugin = |graph: &mut ServiceGraph| -> NodeId {
        graph
            .edit(GraphEdit::AddNode {
                kind: NodeKind::Plugin,
                channels: 2,
            })
            .unwrap();
        graph
            .snapshot_ref()
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == NodeKind::Plugin)
            .unwrap()
            .id()
    };
    let node = add_plugin(&mut context.graph);
    let unwired = crate::service::snapshot(&context);
    assert!(
        matches!(plugin_bind_edit(&unwired, node, &key), Some(GraphEdit::BindPlugin { node: target, adapt_channels: Some(6), .. }) if target == node)
    );
    assert_eq!(
        plugin_bind_edit(&unwired, node, "CLAP|absent|/gone.clap"),
        None
    );

    let graph = &context.graph.snapshot_ref().graph;
    let source = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Source)
        .unwrap();
    let source = source.outputs()[0].id();
    let destination = graph.get_node(node).unwrap().inputs()[0].id();
    context
        .graph
        .edit(GraphEdit::Connect {
            source,
            destination,
        })
        .unwrap();
    let wired = crate::service::snapshot(&context);
    assert!(
        matches!(plugin_bind_edit(&wired, node, &key), Some(GraphEdit::BindPlugin { node: target, adapt_channels: None, .. }) if target == node)
    );
}
