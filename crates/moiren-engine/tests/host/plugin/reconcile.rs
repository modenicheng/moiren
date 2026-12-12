//! R-10 descriptor reconciliation at the host's plugin preparation: a live
//! instance whose buses disagree with the scanned settings takes the
//! existing silent-plugin presentation with a rescan hint, on both
//! construction paths — the `plugin_host` lifecycle path (in-process fake,
//! also runs under Miri) and the direct `PluginProcessor::new` path (real
//! dylib fixture, skipped under Miri like every native fixture test).

use std::sync::Arc;
// Only the dylib fixture path touches the filesystem; under Miri the whole
// native-fixture case is compiled out and the import must go with it.
#[cfg(not(miri))]
use std::path::PathBuf;

use moiren_core::graph::{NodeId, NodeKind, SendParams};
use moiren_engine::{
    host::{
        CancellationToken, EngineHost, EngineProject, HostConfig, NodeConfig, PluginLifecycleHost,
    },
    node::{DeviceOptions, InputConfig, InputSource, OutputConfig, OutputTarget},
    processor::{PluginSettings, PreparedPluginInstance},
};
use moiren_plugins::{
    PluginInstance, PluginParamEvent, PluginProcessAudio, PluginProcessError,
    spec::{
        PluginAudioBus, PluginBusLayout, PluginBusRole, PluginDescriptor, PluginFormat,
        PluginParameterSpec,
    },
};

use crate::host::support::*;

/// A stub whose whole bus story is the descriptor it was handed: rendering
/// writes a constant 1.0 into the main pair, so a live binding reaches the
/// sink as 1.0 while a silent binding reads 0.0.
struct StubInstance {
    descriptor: PluginDescriptor,
}

impl PluginInstance for StubInstance {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn parameters(&self) -> &[PluginParameterSpec] {
        &[]
    }
    fn process(
        &mut self,
        audio: PluginProcessAudio<'_, '_>,
        _: &[PluginParamEvent],
    ) -> Result<(), PluginProcessError> {
        for out in audio.main_outputs.iter_mut() {
            out.fill(1.0);
        }
        Ok(())
    }
}

/// Lifecycle host whose instances report every declared aux input bus at
/// `aux_channels` width, regardless of what the scanned settings claim.
struct ScriptedHost {
    aux_channels: u32,
}

impl PluginLifecycleHost for ScriptedHost {
    fn instantiate(
        &self,
        _: NodeId,
        settings: &PluginSettings,
        _: f64,
        _: usize,
        _: &CancellationToken,
    ) -> Result<PreparedPluginInstance, moiren_plugins::PluginError> {
        let mut descriptor = settings.descriptor.clone();
        for bus in &mut descriptor.buses.aux_inputs {
            bus.channels = self.aux_channels;
        }
        Ok(PreparedPluginInstance {
            instance: Box::new(StubInstance { descriptor }),
            parameters: Vec::new(),
            initial_values: Vec::new(),
            channels: settings.descriptor.channels() as usize,
        })
    }
}

/// Main 2-channel descriptor with one declared aux input bus of `aux`
/// channels. `path`/`id` only matter to the direct instantiation path, which
/// loads the fixture dylib by path and looks the id up in its factory.
fn scanned_settings(aux: u32) -> PluginSettings {
    scanned_settings_with(None, aux)
}

/// The scanned settings pointing at the gain fixture dylib. `claimed_aux`
/// decides whether the scan (wrongly) claims the fixture's 2-channel
/// sidechain bus; the real fixture never declares one.
#[cfg(not(miri))]
fn fixture_settings(path: PathBuf, claimed_aux: bool) -> PluginSettings {
    let mut settings = scanned_settings_with(
        Some(("org.moiren.test.gain".into(), "Moiren Test Gain".into())),
        2,
    );
    settings.descriptor.path = path;
    if !claimed_aux {
        settings.descriptor.buses.aux_inputs.clear();
    }
    settings
}

fn scanned_settings_with(id: Option<(String, String)>, aux: u32) -> PluginSettings {
    let (id, name) = id.unwrap_or(("org.moiren.test.reconcile".into(), "Reconcile".into()));
    PluginSettings {
        descriptor: PluginDescriptor {
            format: PluginFormat::Clap,
            path: "/test-reconcile.clap".into(),
            id,
            name,
            vendor: "Moiren".into(),
            version: "1".into(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout {
                aux_inputs: vec![PluginAudioBus {
                    index: 1,
                    name: "Sidechain".into(),
                    channels: aux,
                    role: PluginBusRole::Sidechain,
                    default_active: true,
                }],
                aux_outputs: Vec::new(),
            },
        },
        parameters: Vec::new(),
        preset: None,
        preset_program: None,
        state_revision: 0,
    }
}

/// Source → plugin → sink, the plugin configured with `settings`.
fn chain_project(settings: PluginSettings) -> (EngineProject, NodeId) {
    let mut project = EngineProject::default();
    let input = project.graph.create_node(NodeKind::Source, 2).unwrap();
    let plugin = project.graph.create_node(NodeKind::Plugin, 2).unwrap();
    let output = project.graph.create_node(NodeKind::Sink, 2).unwrap();
    project.nodes.insert(
        input,
        NodeConfig::Input(InputConfig {
            source: InputSource::Software {
                name: "constant".into(),
            },
            channels: 2,
            device: DeviceOptions::default(),
        }),
    );
    project.nodes.insert(plugin, NodeConfig::Plugin(settings));
    project.nodes.insert(
        output,
        NodeConfig::Output(OutputConfig {
            target: OutputTarget::Software {
                name: "probe".into(),
            },
            channels: 2,
            device: DeviceOptions::default(),
        }),
    );
    let out = |graph: &moiren_core::graph::LogicalGraph, node| {
        graph.get_node(node).unwrap().outputs()[0].id()
    };
    let into = |graph: &moiren_core::graph::LogicalGraph, node| {
        graph.get_node(node).unwrap().inputs()[0].id()
    };
    project
        .graph
        .connect(
            out(&project.graph, input),
            into(&project.graph, plugin),
            SendParams::default(),
        )
        .unwrap();
    project
        .graph
        .connect(
            out(&project.graph, plugin),
            into(&project.graph, output),
            SendParams::default(),
        )
        .unwrap();
    (project, plugin)
}

#[test]
fn matching_instance_binds_and_renders_through_the_lifecycle_host() {
    let (project, plugin) = chain_project(scanned_settings(2));
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f64>::open(
        HostConfig {
            plugin_host: Some(Arc::new(ScriptedHost { aux_channels: 2 })),
            ..HostConfig::default()
        },
        project,
        backend,
    )
    .unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    let snapshot = observer.read();
    assert!(
        snapshot.state.plugin_init_failures.is_empty(),
        "{snapshot:?}"
    );
    assert!(snapshot.state.plugin_faults.is_empty());
    assert!(
        snapshot.active.unwrap().nodes[&plugin]
            .same_structure(&NodeConfig::Plugin(scanned_settings(2)))
    );
    // The live stub reaches the sink: 1.0, not the silent branch's 0.0.
    wait_sample(&state, 1.0);
}

#[test]
fn mismatched_instance_takes_the_silent_plugin_with_a_rescan_message() {
    let (project, plugin) = chain_project(scanned_settings(2));
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f64>::open(
        HostConfig {
            plugin_host: Some(Arc::new(ScriptedHost { aux_channels: 1 })),
            ..HostConfig::default()
        },
        project,
        backend,
    )
    .unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    let snapshot = observer.read();
    let message = snapshot
        .state
        .plugin_init_failures
        .get(&plugin)
        .expect("the reconciled drift was not reported");
    assert!(message.contains("sidechain input 0"), "{message}");
    assert!(message.contains("declares 2 channels"), "{message}");
    assert!(message.contains("reports 1"), "{message}");
    assert!(message.contains("rescan"), "{message}");
    // A failed plugin has no fault counter — only the init failure.
    assert!(snapshot.state.plugin_faults.is_empty());
    // After activation the sink reads the muted branch (0.0): the node is
    // the silent stand-in, not a live instance writing 1.0.
    wait_sample(&state, 0.0);
}

/// No lifecycle host: `PluginProcessor::new` instantiates the real gain
/// fixture, whose own descriptor carries no aux buses. A scanned descriptor
/// that claims one must fail reconciliation into the silent plugin, while
/// the unedited scan of the same dylib loads and renders.
#[test]
#[cfg(not(miri))]
fn scanned_aux_drift_binds_the_real_instance_as_the_silent_plugin() {
    use std::process::Command;

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let path = dir.join(format!(
        "moiren_reconcile_{}.{}",
        std::process::id(),
        std::env::consts::DLL_EXTENSION,
    ));
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../moiren-plugins/tests/fixtures/gain_plugin.rs");
    let status = Command::new("rustc")
        .args(["--edition", "2024", "--crate-type", "cdylib", "-O"])
        .arg(&source)
        .arg("-o")
        .arg(&path)
        .status()
        .expect("rustc available to build the fixture");
    assert!(status.success(), "fixture compilation failed");

    let drifted = fixture_settings(path.clone(), true);
    let (project, plugin) = chain_project(drifted);
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f64>::open(HostConfig::default(), project, backend).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    let message = observer
        .read()
        .state
        .plugin_init_failures
        .get(&plugin)
        .expect("the aux drift was not reported")
        .clone();
    assert!(message.contains("aux input bus"), "{message}");
    assert!(message.contains("rescan"), "{message}");
    wait_sample(&state, 0.0);

    // Control: the unedited scan of the same dylib instantiates, reconciles,
    // and renders its unity gain through to the sink.
    let (project, _) = chain_project(fixture_settings(path, false));
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f64>::open(HostConfig::default(), project, backend).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    let honest_snapshot = observer.snapshot();
    assert!(
        honest_snapshot.plugin_init_failures.is_empty(),
        "honest fixture failed: {:?}",
        honest_snapshot.plugin_init_failures,
    );
    wait_sample(&state, 1.0);
}
