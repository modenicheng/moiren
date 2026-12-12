use std::path::PathBuf;

use moiren_core::graph::{NodeId, NodeKind, SendParams};
use moiren_engine::{host::*, processor::PluginSettings};
use moiren_plugins::spec::{PluginBusLayout, PluginDescriptor, PluginFormat};

use super::support::*;

mod reconcile;

fn settings(path: PathBuf, channels: u32) -> PluginSettings {
    PluginSettings {
        descriptor: PluginDescriptor {
            format: PluginFormat::Clap,
            path,
            id: "org.moiren.test.gain".into(),
            name: "Moiren Test Gain".into(),
            vendor: "Moiren".into(),
            version: "1.0.0".into(),
            input_channels: channels,
            output_channels: channels,
            is_synth: true,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout::default(),
        },
        parameters: Vec::new(),
        preset: None,
        preset_program: None,
        state_revision: 0,
    }
}

fn plugin_project(channels: usize, config: NodeConfig) -> (EngineProject, NodeId) {
    let (mut project, source, _, sink) = project_with_channels(channels);
    let dry = project.graph.edges()[1].id();
    let bus = project.graph.create_node(NodeKind::Bus, channels).unwrap();
    let plugin = project
        .graph
        .create_node(NodeKind::Plugin, channels)
        .unwrap();
    project.nodes.insert(plugin, config);
    project.nodes.insert(bus, NodeConfig::Bus);
    let output = |node| project.graph.get_node(node).unwrap().outputs()[0].id();
    let (source_out, bus_out, plugin_out) = (output(source), output(bus), output(plugin));
    let plugin_in = project.graph.get_node(plugin).unwrap().inputs()[0].id();
    let sink_in = project.graph.get_node(sink).unwrap().inputs()[0].id();
    let dry_out = project.graph.disconnect(dry).unwrap().src_port();
    let dry_in = project.graph.add_input_port(bus, channels).unwrap();
    let wet_in = project.graph.add_input_port(bus, channels).unwrap();
    for (from, to) in [
        (source_out, plugin_in),
        (dry_out, dry_in),
        (plugin_out, wet_in),
        (bus_out, sink_in),
    ] {
        project
            .graph
            .connect(from, to, SendParams::default())
            .unwrap();
    }
    (project, plugin)
}

#[test]
fn plugin_settings_require_a_nonzero_equal_main_bus_width() {
    let mut settings = settings(PathBuf::new(), 2);
    assert!(settings.valid_for_channels(2));
    assert!(!settings.valid_for_channels(1));
    settings.descriptor.input_channels = 1;
    assert!(!settings.valid_for_channels(2));
    settings.descriptor.input_channels = 0;
    assert!(!settings.valid_for_channels(2));
    settings.descriptor.output_channels = 0;
    assert!(!settings.valid_for_channels(0));
}

#[test]
fn silent_plugin_keeps_its_route_and_mutes_only_its_branch() {
    let (project, plugin) = plugin_project(1, NodeConfig::SilentPlugin);
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    let host = EngineHost::<f32>::open(HostConfig::default(), project, backend).unwrap();
    let observer = host.observer();
    wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    let snapshot = observer.read();
    assert!(snapshot.state.plugin_init_failures.is_empty());
    assert!(snapshot.state.plugin_faults.is_empty());
    let active = snapshot.active.unwrap();
    assert_eq!(active.nodes[&plugin], NodeConfig::SilentPlugin);
    assert_eq!(
        active.graph.get_node(plugin).unwrap().kind(),
        NodeKind::Plugin
    );
    wait_sample(&state, 1.0);
}

#[test]
#[cfg_attr(miri, ignore = "loads a fixture dynamic library outside Miri")]
fn plugin_init_failures_follow_applied_plans_and_clear_on_recovery() {
    use moiren_core::protocol::{ParamValue, ParameterId};
    use moiren_plugins::spec::PluginParameterSpec;
    use std::{process::Command, sync::atomic::Ordering};

    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    // The shared runner may have cleaned the tmpdir since this process
    // started; recreate it before the fixture lands.
    std::fs::create_dir_all(&dir).expect("tmpdir must be creatable");
    let path = dir.join(format!(
        "moiren_host_retry_{}.{}",
        std::process::id(),
        std::env::consts::DLL_EXTENSION,
    ));
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../moiren-plugins/tests/fixtures/gain_plugin.rs");
    let mut settings = settings(path.clone(), 2);
    settings.parameters.push(PluginParameterSpec {
        id: 0,
        name: "Gain".into(),
        min: 0.0,
        max: 4.0,
        default: 1.0,
        automatable: true,
        stepped: false,
    });
    let (mut project, plugin) = plugin_project(2, NodeConfig::Plugin(settings.clone()));
    project.parameters.push(DesiredParameter {
        target: ParameterTarget::Node {
            node: plugin,
            parameter: ParameterId(0),
        },
        value: ParamValue::Float(2.0),
    });
    let backend = FakeBackend::default();
    let state = backend.0.clone();
    state.hold_attach.store(true, Ordering::SeqCst);
    let host = EngineHost::<f64>::open(HostConfig::default(), project, backend).unwrap();
    let observer = host.observer();
    let control = host.control();
    wait_count(&state.attaches, 1);
    let starting = observer.snapshot();
    state.hold_attach.store(false, Ordering::SeqCst);
    assert!(starting.active_revision.is_none());
    assert!(starting.plugin_init_failures.is_empty());
    let initial = wait(&observer, |snapshot| snapshot.active_revision == Some(1));
    assert_eq!(initial.plugin_init_failures.len(), 1);
    assert!(initial.plugin_init_failures[&plugin].contains("failed to load"));
    assert!(initial.plugin_faults.is_empty());
    assert_eq!(initial.update, UpdateState::Idle);
    assert_eq!(
        observer.read().active.unwrap().nodes[&plugin],
        NodeConfig::Plugin(settings.clone())
    );
    wait_sample(&state, 1.0);

    let retry = control.edit(|_| Ok(())).unwrap();
    assert!(matches!(
        retry.wait(TIMEOUT),
        EditOutcome::Activated {
            graph_revision: 2,
            ..
        }
    ));
    let repeated = observer.snapshot();
    assert_eq!(repeated.plugin_init_failures, initial.plugin_init_failures);
    assert_eq!(repeated.owner_generation, initial.owner_generation);
    wait_sample(&state, 1.0);

    let status = Command::new("rustc")
        .args(["--edition", "2024", "--crate-type", "cdylib", "-O"])
        .arg(source)
        .arg("-o")
        .arg(&path)
        .status()
        .expect("rustc available to build plugin fixture");
    assert!(status.success());
    state.pause_audio.store(true, Ordering::SeqCst);
    let recover = control.edit(|_| Ok(())).unwrap();
    let pending = wait(&observer, |snapshot| {
        snapshot.update == UpdateState::Pending(3)
    });
    assert_eq!(pending.active_revision, Some(2));
    assert_eq!(pending.plugin_init_failures, initial.plugin_init_failures);
    state.pause_audio.store(false, Ordering::SeqCst);
    assert!(matches!(
        recover.wait(TIMEOUT),
        EditOutcome::Activated {
            graph_revision: 3,
            ..
        }
    ));
    let recovered = observer.snapshot();
    assert!(recovered.plugin_init_failures.is_empty());
    assert!(recovered.plugin_faults.is_empty());
    assert_eq!(recovered.owner_generation, initial.owner_generation);
    wait_sample(&state, 3.0);

    let recompile = control
        .edit(|project| {
            project.processing.audio_byte_budget += 1024;
            project.parameters[0].value = ParamValue::Float(0.5);
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        recompile.wait(TIMEOUT),
        EditOutcome::Activated {
            graph_revision: 4,
            ..
        }
    ));
    wait_sample(&state, 1.5);
    assert!(observer.snapshot().plugin_init_failures.is_empty());

    // A candidate can already contain a load failure while the old plugin
    // is still live. Cancelling it must leave the old snapshot untouched.
    state.pause_audio.store(true, Ordering::SeqCst);
    let mut bad = settings.clone();
    bad.descriptor.id.push_str(".missing");
    let cancelled = control
        .edit(move |project| {
            project.nodes.insert(plugin, NodeConfig::Plugin(bad));
            Ok(())
        })
        .unwrap();
    let pending = wait(&observer, |snapshot| {
        snapshot.update == UpdateState::Pending(5)
    });
    assert!(pending.plugin_init_failures.is_empty());
    let replacement = control
        .edit(move |project| {
            project.nodes.insert(plugin, NodeConfig::Plugin(settings));
            project.processing.engine.processing_sr = 44_100.0;
            Ok(())
        })
        .unwrap();
    wait(&observer, |snapshot| snapshot.active_revision.is_none());
    assert!(observer.snapshot().plugin_init_failures.is_empty());
    state.pause_audio.store(false, Ordering::SeqCst);
    assert!(matches!(
        cancelled.wait(TIMEOUT),
        EditOutcome::Superseded { .. }
    ));
    assert!(matches!(
        replacement.wait(TIMEOUT),
        EditOutcome::Activated {
            graph_revision: 6,
            ..
        }
    ));
    let restarted = observer.snapshot();
    assert!(restarted.owner_generation > initial.owner_generation);
    assert!(restarted.plugin_init_failures.is_empty());
    assert!(restarted.plugin_faults.is_empty());
    wait_sample(&state, 1.5);
    drop(host);
    assert!(observer.snapshot().plugin_init_failures.is_empty());
}
