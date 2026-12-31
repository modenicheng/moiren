//! Pure-document tests for the persisted project/preferences formats:
//! everything here runs without a service runtime. Tests that need the
//! live `ServiceGraph`/`ServiceContext` machinery live in the app
//! crate's `service::persist_tests` until the service becomes its own
//! crate.

use moiren_app_model::{BuiltinState, InputSelection, SessionSpec};
use moiren_core::graph::{ChannelConstraint, NodeKind, PortKind};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use super::*;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

/// The byte-exact project document the application wrote before the builtin
/// dynamics nodes gained their sidechain input (design 27): the three
/// dynamics kinds declare `input_count: 1` and every route onto them lands
/// on input 0, the main input.
const LEGACY_DYNAMICS_SINGLE_INPUT: &str =
    include_str!("../tests/fixtures/legacy-dynamics-single-input.json");

#[test]
fn audio_defaults_and_directional_overrides_round_trip_without_active_state() {
    use moiren_engine::{
        audio_config::{AudioBackend, ProcessingPrecision, SampleFormat},
        node::DeviceMode,
    };
    let directory = TestDirectory::new();
    let path = directory.file("audio-preferences.json");
    let mut preferences = AppPreferences::default();
    preferences.audio.backend = AudioBackend::Asio;
    preferences.audio.processing.sample_rate = 96_000;
    preferences.audio.processing.precision = ProcessingPrecision::F64;
    preferences.audio.input.buffer_frames = Some(128);
    let mut output = preferences.audio.output;
    output.sample_rate = Some(88_200);
    output.format = SampleFormat::Pcm24;
    output.mode = DeviceMode::Exclusive;
    output.buffer_frames = Some(512);
    preferences
        .audio
        .output_overrides
        .insert("{stable-endpoint}".into(), output);
    save_preferences_at(&path, &preferences).unwrap();
    let restored = load_preferences_at(&path).unwrap();
    assert_eq!(restored, preferences);
    assert_eq!(
        restored.audio.effective_input("{stable-endpoint}"),
        restored.audio.input
    );
    assert_eq!(restored.audio.effective_output("{stable-endpoint}"), output);
    let document: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(document.get("active_audio_settings").is_none());
}

#[test]
fn invalid_audio_preferences_do_not_replace_a_valid_file() {
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    save_preferences_at(&path, &AppPreferences::default()).unwrap();
    let original = fs::read(&path).unwrap();
    let mut preferences = AppPreferences::default();
    preferences.audio.output.buffer_frames = Some(481);
    assert!(save_preferences_at(&path, &preferences).is_err());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn project_processing_block_takes_precedence_over_legacy_session_block() {
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    let mut document = ProjectDocument::new("Processing settings", &spec);
    assert_eq!(
        document.session_spec().unwrap().unwrap().max_block_frames,
        512
    );
    document.processing = Some(moiren_engine::audio_config::ProcessingSettings {
        block_frames: 1024,
        ..Default::default()
    });
    assert_eq!(
        document.session_spec().unwrap().unwrap().max_block_frames,
        1024
    );
    assert_eq!(document.session.as_ref().unwrap().max_block_frames, 512);
}

pub(super) struct TestDirectory(PathBuf);
impl TestDirectory {
    pub(super) fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "moiren-project-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    pub(super) fn file(&self, filename: &str) -> PathBuf {
        self.0.join(filename)
    }
}
impl Drop for TestDirectory {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn session(source: InputSelection) -> SessionSpec {
    SessionSpec {
        source,
        output_endpoint_id: "{stable-output-identity}".into(),
        gain: 0.35,
        pan: -0.25,
        max_block_frames: 512,
    }
}

#[test]
fn legacy_run_limit_field_loads_and_is_dropped_on_resave() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-limit.moiren");
    let spec = session(InputSelection::Physical {
        endpoint_id: "{input-device}".into(),
    });
    let document = ProjectDocument::new("Legacy limit", &spec);
    // Hand-write the retired run-limit field the way pre-always-on
    // documents stored it; loading must tolerate and drop it.
    let mut json = serde_json::to_value(&document).unwrap();
    json["session"]
        .as_object_mut()
        .unwrap()
        .insert("limit".into(), serde_json::json!({"until_stopped": null}));
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.session_spec().unwrap(), Some(spec));
    save_project(&path, &restored).unwrap();
    let resaved = serde_json::to_value(&restored).unwrap();
    assert!(
        resaved["session"].get("limit").is_none(),
        "the retired field never serializes back"
    );
}

#[test]
fn every_session_source_round_trips_with_presentation_state() {
    let directory = TestDirectory::new();
    let path = directory.file("session.moiren");
    for source in [
        InputSelection::Physical {
            endpoint_id: "{input-device}".into(),
        },
        InputSelection::Tone {
            frequency_hz: 997.0,
        },
    ] {
        let spec = session(source);
        let mut document = ProjectDocument::new("监听工程", &spec);
        document.layout.workspace = WorkspaceDocument::Matrix;
        document.layout.camera_x = 150.5;
        document.layout.camera_y = -70.0;
        document.layout.zoom = 0.75;
        document.layout.nodes.push(NodeLayout {
            node_id: 0,
            x: -30.0,
            y: 55.0,
            source_class: None,
        });
        save_project(&path, &document).unwrap();
        let restored = load_project(&path).unwrap();
        assert_eq!(restored, document);
        assert_eq!(restored.session_spec().unwrap(), Some(spec));
    }
}

/// The presentation-tier source class (OBS-style split) survives a save and
/// an open unchanged, and older documents without the field still parse.

#[test]
fn layout_source_class_round_trips_and_stays_optional() {
    let directory = TestDirectory::new();
    let path = directory.file("classes.moiren");
    let mut document = ProjectDocument::new(
        "Classes",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    document.layout.nodes.push(NodeLayout {
        node_id: 0,
        x: 0.0,
        y: 0.0,
        source_class: Some(SourceClassDocument::Virtual),
    });
    save_project(&path, &document).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored, document);
    assert_eq!(
        restored.layout.nodes[0].source_class,
        Some(SourceClassDocument::Virtual)
    );
    // A pre-split document carries no field and reads as unclassified.
    let mut legacy = serde_json::to_value(&document).unwrap();
    legacy["layout"]["nodes"][0]
        .as_object_mut()
        .unwrap()
        .remove("source_class");
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.layout.nodes[0].source_class, None);
}

#[test]
fn invalid_save_does_not_change_previously_saved_file() {
    let directory = TestDirectory::new();
    let path = directory.file("session.moiren");
    let mut document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    save_project(&path, &document).unwrap();
    let original = fs::read(&path).unwrap();
    document.session.as_mut().unwrap().pan = f64::NAN;
    assert!(
        save_project(&path, &document)
            .unwrap_err()
            .to_string()
            .contains("session")
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn failed_replacement_keeps_destination_and_cleans_temporary_file() {
    let directory = TestDirectory::new();
    let path = directory.file("not-a-file.moiren");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("sentinel"), b"preserved").unwrap();
    let document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    assert!(matches!(
        save_project(&path, &document),
        Err(PersistenceError::Io {
            operation: "replace saved file",
            ..
        })
    ));
    assert_eq!(fs::read(path.join("sentinel")).unwrap(), b"preserved");
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
}

#[test]
fn load_rejects_corrupt_future_invalid_and_oversized_documents() {
    let directory = TestDirectory::new();
    let path = directory.file("bad.moiren");
    fs::write(&path, "{broken").unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::Json { .. })
    ));
    let mut document = ProjectDocument::new(
        "Monitor",
        &session(InputSelection::Tone {
            frequency_hz: 440.0,
        }),
    );
    document.version = 99;
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::UnsupportedVersion { version: 99, .. })
    ));
    document.version = PROJECT_VERSION;
    document.session.as_mut().unwrap().max_block_frames = 0;
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert!(
        load_project(&path)
            .unwrap_err()
            .to_string()
            .contains("max_block_frames")
    );
    let file = fs::File::create(&path).unwrap();
    file.set_len(MAX_DOCUMENT_BYTES + 1).unwrap();
    assert!(matches!(
        load_project(&path),
        Err(PersistenceError::TooLarge { .. })
    ));
}

#[test]
fn remember_recent_project_front_inserts_deduplicates_and_caps() {
    let mut preferences = AppPreferences::default();
    assert!(preferences.recent_projects.is_empty());
    assert!(preferences.remember_recent_project(PathBuf::from("a.moiren")));
    assert!(preferences.remember_recent_project(PathBuf::from("b.moiren")));
    assert_eq!(
        preferences.recent_projects,
        [PathBuf::from("b.moiren"), PathBuf::from("a.moiren"),]
    );
    // Reopening pulls the file back to the front, and a repeat of the most
    // recent entry changes nothing (no idle preference writes).
    assert!(preferences.remember_recent_project(PathBuf::from("a.moiren")));
    assert_eq!(
        preferences.recent_projects,
        [PathBuf::from("a.moiren"), PathBuf::from("b.moiren"),]
    );
    assert!(!preferences.remember_recent_project(PathBuf::from("a.moiren")));
    // The list caps so the quick-switch menu stays a menu.
    for index in 0..(RECENT_PROJECT_LIMIT as u32 + 2) {
        preferences.remember_recent_project(PathBuf::from(format!("{index}.moiren")));
    }
    assert_eq!(preferences.recent_projects.len(), RECENT_PROJECT_LIMIT);
    assert_eq!(
        preferences.recent_projects[0],
        PathBuf::from(format!("{}.moiren", RECENT_PROJECT_LIMIT as u32 + 1))
    );
}

#[test]
fn preferences_parse_legacy_density_and_never_write_it_back() {
    let directory = TestDirectory::new();
    let path = directory.file("settings/preferences.json");
    assert_eq!(
        load_preferences_at(&path).unwrap(),
        AppPreferences::default()
    );
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(directory.file("session.moiren")),
        ..AppPreferences::default()
    };
    save_preferences_at(&path, &preferences).unwrap();
    let on_disk = fs::read_to_string(&path).unwrap();
    assert!(
        !on_disk.contains("\"density\""),
        "the legacy density must not be written back: {on_disk}"
    );
    // An older file still names its density: it parses (deny_unknown_fields
    // does not reject it) ...
    let legacy = on_disk.replacen('{', "{\"density\":\"compact\",", 1);
    fs::write(&path, &legacy).unwrap();
    let parsed = load_preferences_at(&path).unwrap();
    assert_eq!(parsed.density, UiDensity::Compact);
    // ... and the next save drops it, so the round trip reads as the one
    // density the workstation has.
    save_preferences_at(&path, &parsed).unwrap();
    assert_eq!(load_preferences_at(&path).unwrap(), preferences);
    fs::write(&path, b"invalid preferences").unwrap();
    assert!(matches!(
        load_preferences_at(&path),
        Err(PersistenceError::Json { .. })
    ));
}

#[test]
fn plugin_scan_preferences_reject_empty_and_nul_paths() {
    for invalid in [PathBuf::new(), PathBuf::from("path\0plugin")] {
        for field in ["plugin_folders", "plugin_files"] {
            let mut preferences = AppPreferences::default();
            if field == "plugin_folders" {
                preferences.plugin_folders.push(invalid.clone());
            } else {
                preferences.plugin_files.push(invalid.clone());
            }
            assert!(
                matches!(preferences.validate(), Err(PersistenceError::Invalid { field: rejected, .. }) if rejected == field)
            );
        }
    }
}

#[test]
fn preferences_restore_every_latency_profile_and_default_older_documents() {
    use moiren_app_model::AudioLatencyProfile;
    let directory = TestDirectory::new();
    let path = directory.file("preferences.json");
    for profile in AudioLatencyProfile::ALL {
        let preferences = AppPreferences {
            latency_profile: profile,
            ..AppPreferences::default()
        };
        save_preferences_at(&path, &preferences).unwrap();
        assert_eq!(load_preferences_at(&path).unwrap(), preferences);
    }
    fs::write(&path, br#"{"version":1,"density":"compact","appearance":"dark","restore_last_project":false,"last_project_path":null}"#).unwrap();
    let restored = load_preferences_at(&path).unwrap();
    assert_eq!(restored.latency_profile, AudioLatencyProfile::Compatible);
    // Legacy fields parse and are dropped on resave.
    assert_eq!(restored.density, UiDensity::Compact);
    let resaved = serde_json::to_value(&restored).unwrap();
    assert!(resaved.get("density").is_none());
    assert!(resaved.get("appearance").is_none());
    fs::write(&path, br#"{"version":1,"latency_profile":"turbo"}"#).unwrap();
    assert!(matches!(
        load_preferences_at(&path),
        Err(PersistenceError::Json { .. })
    ));
}

#[test]
fn startup_restores_the_autosave_over_the_last_saved_project() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    let last_project = directory.file("session.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last_project.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&preferences_path, &preferences).unwrap();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    save_project(&last_project, &ProjectDocument::new("Saved project", &spec)).unwrap();
    let mut autosaved = ProjectDocument::new("Recovered edits", &spec);
    autosaved.layout.workspace = WorkspaceDocument::Mixer;
    save_autosave_at(directory.file("autosave.moiren.json"), &autosaved).unwrap();

    let startup = StartupDocuments::load_at(&preferences_path).unwrap();

    let project = startup.project.expect("the autosave must be restored");
    assert_eq!(project.name, "Recovered edits");
    assert_eq!(project.layout.workspace, WorkspaceDocument::Mixer);
}

#[test]
fn startup_falls_back_to_the_last_project_without_a_usable_autosave() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    let last_project = directory.file("session.moiren.json");
    let preferences = AppPreferences {
        restore_last_project: true,
        last_project_path: Some(last_project.clone()),
        ..AppPreferences::default()
    };
    save_preferences_at(&preferences_path, &preferences).unwrap();
    let spec = session(InputSelection::Tone {
        frequency_hz: 440.0,
    });
    save_project(&last_project, &ProjectDocument::new("Saved project", &spec)).unwrap();

    let without_autosave = StartupDocuments::load_at(&preferences_path).unwrap();
    assert_eq!(
        without_autosave.project.unwrap().name,
        "Saved project",
        "no autosave on disk means the last project restores"
    );

    // A damaged recovery file must not block startup or shadow the fallback.
    fs::write(directory.file("autosave.moiren.json"), "{ not json").unwrap();
    let with_damaged_autosave = StartupDocuments::load_at(&preferences_path).unwrap();
    assert_eq!(with_damaged_autosave.project.unwrap().name, "Saved project");
}

#[test]
fn a_missing_autosave_leaves_startup_fresh_when_restore_is_disabled() {
    let directory = TestDirectory::new();
    let preferences_path = directory.file("preferences.json");
    save_preferences_at(&preferences_path, &AppPreferences::default()).unwrap();
    let startup = StartupDocuments::load_at(&preferences_path).unwrap();
    assert!(startup.project.is_none());
    assert!(load_autosave_at(directory.file("autosave.moiren.json")).is_none());
}

#[test]
fn eq_requires_the_multiband_document_shape() {
    assert!(
        serde_json::from_str::<BuiltinState>(
            r#"{"kind":"eq","frequency_hz":2300.5,"gain_db":-7.25,"q":1.5}"#
        )
        .is_err()
    );
}

/// A two-node document: a stereo Source feeding a Plugin node whose two
/// sidechain inputs (nominal widths 2 and 1) carry one route each. The
/// assignment names a plugin no library contains, so every load below also
/// pins the library-blind restore: ports and routes come back exactly as
/// documented, without anything to resolve the assignment against.
fn sidechain_document() -> serde_json::Value {
    serde_json::json!({
        "version": PROJECT_VERSION,
        "name": "Sidechain",
        "graph": {
            "nodes": [
                {
                    "id": 0,
                    "kind": "source",
                    "channels": 2,
                    "input_count": 0,
                    "label": "In",
                    "gain": 1.0,
                    "pan": 0.0,
                    "source": null,
                    "output_endpoint_id": null
                },
                {
                    "id": 1,
                    "kind": "plugin",
                    "channels": 2,
                    "input_count": 3,
                    "sidechain_inputs": [2, 1],
                    "label": "FX",
                    "gain": 1.0,
                    "pan": 0.0,
                    "source": null,
                    "output_endpoint_id": null,
                    "plugin": {"id": "CLAP|org.example.gain|/plugins/gain.clap"}
                }
            ],
            "edges": [
                {
                    "source_node": 0,
                    "source_output": 0,
                    "destination_node": 1,
                    "destination_input": 1,
                    "gain": 1.0,
                    "pan": 0.0,
                    "mute": false,
                    "tap": "pre_fader"
                },
                {
                    "source_node": 0,
                    "source_output": 0,
                    "destination_node": 1,
                    "destination_input": 2,
                    "gain": 0.5,
                    "pan": 0.0,
                    "mute": false,
                    "tap": "post_fader"
                }
            ]
        }
    })
}

/// The plugin node's input-port layout (kind and width, in order) and the
/// input-port slot each route lands on, in document edge order.
fn sidechain_route_slots(
    graph: &moiren_core::graph::LogicalGraph,
) -> (Vec<(moiren_core::graph::PortKind, usize)>, Vec<usize>) {
    let plugin = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap();
    let inputs: Vec<_> = plugin
        .inputs()
        .iter()
        .map(|port| (port.kind(), port.channels()))
        .collect();
    let routes: Vec<_> = graph
        .edges()
        .iter()
        .map(|edge| {
            plugin
                .inputs()
                .iter()
                .position(|port| port.id() == edge.dst_port())
                .unwrap()
        })
        .collect();
    (inputs, routes)
}

#[test]
fn older_documents_without_sidechain_inputs_restore_the_main_input_only() {
    let mut json = sidechain_document();
    let plugin = json["graph"]["nodes"][1].as_object_mut().unwrap();
    plugin.remove("sidechain_inputs");
    plugin.insert("input_count".into(), 1.into());
    json["graph"]["edges"] = serde_json::Value::Array(Vec::new());
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    document.validate().unwrap();
    let (graph, _) = document.graph.as_ref().unwrap().restore().unwrap();
    let plugin = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == NodeKind::Plugin)
        .unwrap();
    assert_eq!(plugin.inputs().len(), 1, "the main input only");
    assert_eq!(
        plugin.inputs()[0].kind(),
        moiren_core::graph::PortKind::Main
    );
    assert!(graph.edges().is_empty());
}

#[test]
fn malformed_sidechain_inputs_are_rejected_with_precise_field_paths() {
    // Only a plugin node may declare sidechain inputs.
    let mut json = sidechain_document();
    json["graph"]["nodes"][0]["sidechain_inputs"] = serde_json::json!([1]);
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    assert!(matches!(
        document.validate(),
        Err(PersistenceError::Invalid { field, .. }) if field == "graph.nodes[0].sidechain_inputs"
    ));
    // The input count must stay one main input plus the sidechains.
    let mut json = sidechain_document();
    json["graph"]["nodes"][1]["input_count"] = 4.into();
    let document: ProjectDocument = serde_json::from_value(json).unwrap();
    assert!(matches!(
        document.validate(),
        Err(PersistenceError::Invalid { field, .. }) if field == "graph.nodes[1]"
    ));
    // Every sidechain width must be within 1..=256.
    for (slot, width) in [(0usize, 0u32), (1, 257)] {
        let mut json = sidechain_document();
        json["graph"]["nodes"][1]["sidechain_inputs"][slot] = width.into();
        let document: ProjectDocument = serde_json::from_value(json).unwrap();
        assert!(
            matches!(
                document.validate(),
                Err(PersistenceError::Invalid { field, .. }) if field == format!("graph.nodes[1].sidechain_inputs[{slot}]")
            ),
            "sidechain width {width} at slot {slot} must be rejected with its own path"
        );
    }
}

/// Loading never consults a plugin library — there is none on the restore
/// path at all — so a document whose assignment resolves nowhere still
/// comes back with its sidechain ports, its routes and its assignment.

#[test]
fn sidechain_ports_survive_the_autosave_path() {
    let directory = TestDirectory::new();
    let path = directory.file("autosave.moiren.json");
    let document: ProjectDocument = serde_json::from_value(sidechain_document()).unwrap();
    save_autosave_at(&path, &document).unwrap();
    // A rejected autosave used to be dropped wholesale; the sidechain
    // document must survive it intact instead.
    let restored = load_autosave_at(&path).expect("the autosave restores");
    assert_eq!(restored, document);
    let (graph, _) = restored.graph.as_ref().unwrap().restore().unwrap();
    assert_eq!(
        sidechain_route_slots(&graph),
        (
            vec![
                (moiren_core::graph::PortKind::Main, 2),
                (moiren_core::graph::PortKind::Sidechain, 2),
                (moiren_core::graph::PortKind::Sidechain, 1),
            ],
            vec![1, 2],
        )
    );
}

#[test]
fn input_count_compat_accepts_the_legacy_dynamics_counts_and_keeps_the_exact_match() {
    use super::graph::input_count_matches;
    // The legacy dynamics kinds accept both the pre-sidechain single-input
    // documents and their own exact count; nothing else passes.
    for kind in [
        GraphNodeKind::Compressor,
        GraphNodeKind::Gate,
        GraphNodeKind::Limiter,
    ] {
        assert!(input_count_matches(kind, 1, 1));
        assert!(input_count_matches(kind, 1, 2));
        assert!(input_count_matches(kind, 2, 2));
        assert!(!input_count_matches(kind, 0, 2));
        assert!(!input_count_matches(kind, 3, 2));
    }
    // Bus never reaches this rule in `to_graph` (its ports come from
    // `add_input_port`), so its row pins the pure function only.
    for kind in [
        GraphNodeKind::Gain,
        GraphNodeKind::Eq,
        // Both introduced with two ports, never legacy kinds.
        GraphNodeKind::Ducker,
        GraphNodeKind::Expander,
        GraphNodeKind::Plugin,
        GraphNodeKind::Bus,
    ] {
        assert!(input_count_matches(kind, 2, 2));
        assert!(!input_count_matches(kind, 1, 2));
    }
}

/// The byte-exact pre-sidechain document still loads: the three dynamics
/// nodes come back and every documented route lands on the main input.

#[test]
fn legacy_dynamics_documents_load_and_route_through_the_main_input() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).expect("the legacy document must still load");
    document.validate().unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
        assert!(
            restored
                .graph
                .nodes()
                .iter()
                .any(|node| node.kind() == kind)
        );
    }
    // Every route the legacy document recorded targets input 0 — the main
    // input, where all of them were when it was written.
    for edge in restored.graph.edges() {
        let destination = restored.graph.get_node(edge.dst()).unwrap();
        let slot = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge.dst_port())
            .unwrap();
        assert_eq!(slot, 0, "documented routes land on the main input");
    }
}

/// The legacy document must survive the autosave path too, which drops a
/// rejected document wholesale — losing it would lose the whole session.

#[test]
fn legacy_dynamics_documents_survive_the_autosave_path() {
    let directory = TestDirectory::new();
    let project_path = directory.file("legacy-dynamics.moiren");
    let autosave_path = directory.file("autosave.moiren.json");
    fs::write(&project_path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    fs::write(&autosave_path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let restored = load_autosave_at(&autosave_path).expect("the legacy autosave restores");
    assert_eq!(restored, load_project(&project_path).unwrap());
}

/// The relaxation covers only the three dynamics kinds: any other declared
/// count and any other kind is still rejected with the unchanged field path.

#[test]
fn legacy_dynamics_input_counts_still_reject_with_the_unchanged_field_paths() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    let mut json: serde_json::Value = serde_json::from_str(LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    for count in [0, 3] {
        json["graph"]["nodes"][4]["input_count"] = count.into();
        fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
        let error = load_project(&path).unwrap_err();
        assert!(
            matches!(
                &error,
                PersistenceError::Invalid { field, reason }
                    if field == "graph.nodes[4]"
                        && reason == "input count does not match the node kind"
            ),
            "a compressor count of {count} must stay rejected: {error}"
        );
    }
    // Other kinds keep the exact match even at a dynamics-style count.
    json["graph"]["nodes"][4]["input_count"] = 1.into();
    json["graph"]["nodes"][1]["input_count"] = 2.into();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let error = load_project(&path).unwrap_err();
    assert!(
        matches!(
            &error,
            PersistenceError::Invalid { field, reason }
                if field == "graph.nodes[1]"
                    && reason == "input count does not match the node kind"
        ),
        "a gain count of 2 must stay rejected: {error}"
    );
}

/// The legacy fixture with one extra route documented onto the Gate's
/// sidechain input (slot 1) — the shape only writable after the flip.
fn legacy_document_with_sidechain_route() -> serde_json::Value {
    let mut json: serde_json::Value = serde_json::from_str(LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    json["graph"]["edges"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "source_node": 1,
            "source_output": 0,
            "destination_node": 5,
            "destination_input": 1,
            "gain": 1.0,
            "pan": 0.0,
            "mute": false,
            "tap": "post_fader"
        }));
    json
}

/// The 29a compat rule now shows its purpose: the legacy document's declared
/// single input still restores, but the nodes come back with their new
/// declared shape — main input first, sidechain input second, and no route
/// on the sidechain port.

#[test]
fn legacy_dynamics_restore_with_their_new_sidechain_input_layout() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    fs::write(&path, LEGACY_DYNAMICS_SINGLE_INPUT).unwrap();
    let document = load_project(&path).expect("the legacy document must still load");
    document.validate().unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
        let node = restored
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap();
        let inputs = node.inputs();
        assert_eq!(inputs.len(), 2, "{kind:?}");
        assert_eq!(inputs[0].kind(), PortKind::Main);
        assert_eq!(inputs[0].constraint(), ChannelConstraint::Exact(2));
        assert_eq!(inputs[1].kind(), PortKind::Sidechain);
        assert_eq!(
            inputs[1].constraint(),
            ChannelConstraint::Any { nominal: 2 }
        );
    }
    let mut dynamics_edges = 0usize;
    for edge in restored.graph.edges() {
        let destination = restored.graph.get_node(edge.dst()).unwrap();
        let slot = destination
            .inputs()
            .iter()
            .position(|port| port.id() == edge.dst_port())
            .unwrap();
        if matches!(
            destination.kind(),
            NodeKind::Compressor | NodeKind::Gate | NodeKind::Limiter
        ) {
            dynamics_edges += 1;
        }
        assert_eq!(slot, 0, "no route lands on the sidechain input");
    }
    assert_eq!(
        dynamics_edges, 3,
        "the fixture routes once onto each dynamics node"
    );
}

/// The flipped shape round-trips: a resave records `input_count: 2` for the
/// dynamics nodes (and no `sidechain_inputs`, R-bb), and reloading the
/// resaved document reproduces the first restored graph.

#[test]
fn legacy_document_sidechain_route_lands_on_the_sidechain_port() {
    let directory = TestDirectory::new();
    let path = directory.file("legacy-dynamics.moiren");
    let json = legacy_document_with_sidechain_route();
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let document = load_project(&path).unwrap();
    let restored = document.graph.as_ref().unwrap().to_graph().unwrap();
    let gate = restored.node_ids[&5];
    let sidechain = restored.graph.get_node(gate).unwrap().inputs()[1].id();
    let edge = restored.graph.edges().last().unwrap();
    assert_eq!(edge.dst(), gate);
    assert_eq!(
        edge.dst_port(),
        sidechain,
        "the route lands on the sidechain port, not the main input"
    );
}

/// The sidechain route also survives the autosave path, whose loader drops
/// a rejected document wholesale — losing it would lose the session.

#[test]
fn sidechain_route_document_survives_the_autosave_path() {
    let directory = TestDirectory::new();
    let autosave = directory.file("autosave.moiren.json");
    fs::write(
        &autosave,
        serde_json::to_vec(&legacy_document_with_sidechain_route()).unwrap(),
    )
    .unwrap();
    let restored = load_autosave_at(&autosave).expect("the autosave restores");
    let graph = restored.graph.as_ref().unwrap().to_graph().unwrap();
    let gate = graph.node_ids[&5];
    let sidechain = graph.graph.get_node(gate).unwrap().inputs()[1].id();
    let edge = graph.graph.edges().last().unwrap();
    assert_eq!(
        edge.dst_port(),
        sidechain,
        "the autosaved route lands on the sidechain port"
    );
}

/// R-bb regression: builtin dynamics sidechain ports are never documented.
/// `from_parts` records no `sidechain_inputs` for them — without that
/// filter a flipped document would save but fail to reload (`to_graph`
/// rejects a non-plugin node declaring sidechain inputs). The document it
/// produces restores to the very graph it came from.

#[test]
fn media_playlist_builtin_settings_round_trip_through_json() {
    use moiren_engine::media::MediaSettings;

    let state = BuiltinState::MediaPlaylist(MediaSettings {
        buffer_frames: 96_000,
    });
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"kind": "media_playlist", "buffer_frames": 96_000})
    );
    assert_eq!(serde_json::from_value::<BuiltinState>(json).unwrap(), state);
}

#[test]
fn cleanup_orphan_temp_files_removes_only_other_pid_atomic_temps() {
    let directory = TestDirectory::new();
    let current_pid = std::process::id();
    let dead_pid = current_pid.wrapping_add(1).max(1);
    let live_pid = current_pid.wrapping_add(2).max(1);
    let orphan = directory.file(&format!("autosave.moiren.json.{dead_pid}.0.tmp"));
    let live_other = directory.file(&format!("preferences.json.{live_pid}.0.tmp"));
    let own_temp = directory.file(&format!("autosave.moiren.json.{current_pid}.1.tmp"));
    let unrelated = directory.file("notes.tmp");
    let live = directory.file("preferences.json");
    let malformed = directory.file(&format!("autosave.moiren.json.{dead_pid}.tmp"));
    for path in [
        &orphan,
        &live_other,
        &own_temp,
        &unrelated,
        &live,
        &malformed,
    ] {
        fs::write(path, b"payload").unwrap();
    }

    let removed =
        cleanup_orphan_temp_files_older_than(&directory.0, std::time::Duration::ZERO, |pid| {
            pid == live_pid
        });
    assert_eq!(removed, 1);
    assert!(
        !orphan.exists(),
        "a dead process's atomic temp file must be removed"
    );
    assert!(
        live_other.exists(),
        "a running process's atomic temp file must stay, however old"
    );
    assert!(own_temp.exists(), "current process temp file must stay");
    assert!(unrelated.exists(), "non-atomic .tmp files must stay");
    assert!(live.exists(), "live config files must stay");
    assert!(malformed.exists(), "names without a counter must stay");
}

#[test]
fn cleanup_orphan_temp_files_keeps_fresh_dead_pid_temps_within_the_age_guard() {
    let directory = TestDirectory::new();
    let dead_pid = std::process::id().wrapping_add(1).max(1);
    let fresh = directory.file(&format!("autosave.moiren.json.{dead_pid}.0.tmp"));
    fs::write(&fresh, b"in-flight concurrent save").unwrap();

    let removed = cleanup_orphan_temp_files_older_than(
        &directory.0,
        std::time::Duration::from_secs(3600),
        |_| false,
    );
    assert_eq!(removed, 0);
    assert!(
        fresh.exists(),
        "a fresh temp file is never swept even when its PID looks dead"
    );
}

#[test]
fn quarantine_corrupt_file_preserves_contents_and_frees_slot() {
    let directory = TestDirectory::new();
    let autosave = directory.file("autosave.moiren.json");
    fs::write(&autosave, b"{corrupt json").unwrap();

    let quarantined = quarantine_corrupt_file(&autosave)
        .unwrap()
        .expect("existing corrupt file should be quarantined");
    assert!(!autosave.exists(), "original slot must be freed");
    assert!(quarantined.exists(), "quarantined copy must exist");
    let name = quarantined.file_name().unwrap().to_str().unwrap();
    assert!(
        name.starts_with("autosave.corrupt-") && name.ends_with(".moiren.json"),
        "unexpected quarantine name: {name}"
    );
    assert_eq!(fs::read(&quarantined).unwrap(), b"{corrupt json".to_vec());
    assert_eq!(quarantine_corrupt_file(&autosave).unwrap(), None);
}

#[test]
fn project_round_trips_a_one_mib_plugin_preset() {
    let directory = TestDirectory::new();
    let path = directory.file("large-preset.moiren.json");
    let mut graph = moiren_core::graph::LogicalGraph::new();
    let node = graph.create_node(NodeKind::Plugin, 2).unwrap();
    let preset: Vec<u8> = (0..(1024 * 1024)).map(|i| (i * 31 % 256) as u8).collect();
    let node_state = moiren_app_model::GraphNodeState {
        id: node,
        label: "Big Plugin".into(),
        gain: 1.0,
        pan: 0.0,
        mono: false,
        swap: false,
        mixer: Default::default(),
        compressor: Default::default(),
        builtin: BuiltinState::None,
        source: None,
        output_endpoint_id: None,
        plugin: Some(moiren_app_model::PluginAssignment {
            id: "com.example.big".into(),
            preset: Some(preset.clone()),
            preset_program: None,
        }),
        tint: None,
        media: None,
    };
    let document = ProjectDocument::from_parts("Large Preset", &[], &graph, &[node_state]).unwrap();
    save_project(&path, &document).unwrap();
    let loaded = load_project(&path).unwrap();
    let (_, nodes, _) = loaded.restore_graph().unwrap();
    assert_eq!(
        nodes[0].plugin.as_ref().and_then(|p| p.preset.as_deref()),
        Some(preset.as_slice())
    );
}

#[test]
fn from_parts_and_restore_graph_each_validate_graph_once() {
    use moiren_app_model::{CompressorState, GraphNodeState, MixerState};
    let mut graph = moiren_core::graph::LogicalGraph::new();
    let src = graph.create_node(NodeKind::Source, 2).unwrap();
    let sink = graph.create_node(NodeKind::Sink, 2).unwrap();
    let states = vec![
        GraphNodeState {
            id: src,
            label: "Input".into(),
            gain: 1.0,
            pan: 0.0,
            mono: false,
            swap: false,
            mixer: MixerState::default(),
            compressor: CompressorState::default(),
            builtin: BuiltinState::None,
            source: Some(InputSelection::Tone {
                frequency_hz: 440.0,
            }),
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        },
        GraphNodeState {
            id: sink,
            label: "Output".into(),
            gain: 1.0,
            pan: 0.0,
            mono: false,
            swap: false,
            mixer: MixerState::default(),
            compressor: CompressorState::default(),
            builtin: BuiltinState::None,
            source: None,
            output_endpoint_id: None,
            plugin: None,
            tint: None,
            media: None,
        },
    ];
    reset_to_graph_calls();
    let document = ProjectDocument::from_parts("Single pass", &[], &graph, &states).unwrap();
    assert_eq!(
        to_graph_calls(),
        1,
        "ProjectDocument::from_parts must call to_graph once"
    );

    reset_to_graph_calls();
    let (restored, restored_nodes, _) = document.restore_graph().unwrap();
    assert_eq!(
        to_graph_calls(),
        1,
        "ProjectDocument::restore_graph must call to_graph once"
    );
    assert_eq!(restored.nodes().len(), 2);
    assert_eq!(restored_nodes.len(), 2);
}
