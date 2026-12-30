//! Versioned document migration tests that need no service runtime.
//! Runtime-side migration coverage lives in the app crate's
//! `service::persist_tests`.

use moiren_app_model::{InputSelection, SessionSpec};

use super::tests::TestDirectory;
use super::*;

#[test]
fn v1_migration_preserves_physical_selectors_and_never_infers_exports() {
    let directory = TestDirectory::new();
    let path = directory.file("v1.moiren");
    let spec = SessionSpec {
        source: InputSelection::Physical {
            endpoint_id: "virtual-looking opaque capture".into(),
        },
        output_endpoint_id: "unchanged opaque output".into(),
        gain: 0.25,
        pan: 0.0,
        max_block_frames: 256,
    };
    let mut legacy = ProjectDocument::new("Legacy", &spec);
    legacy.version = 1;
    let mut json = serde_json::to_value(&legacy).unwrap();
    json.as_object_mut().unwrap().remove("exports");
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.version, PROJECT_VERSION);
    assert_eq!(restored.session_spec().unwrap(), Some(spec));
    assert!(restored.exports.is_empty());
    let prefs = directory.file("prefs.json");
    std::fs::write(&prefs, br#"{"version":1,"density":"compact"}"#).unwrap();
    let prefs = load_preferences_at(prefs).unwrap();
    assert_eq!(prefs.version, 2);
    assert!(prefs.export_authorizations.is_empty());
    // The legacy density still parses; a v2 write drops it for good.
    assert_eq!(prefs.density, UiDensity::Compact);
    assert!(
        serde_json::to_value(&prefs)
            .unwrap()
            .get("density")
            .is_none()
    );
}

#[test]
fn v2_documents_migrate_to_the_current_project_version() {
    let directory = TestDirectory::new();
    let path = directory.file("v2.moiren");
    let spec = SessionSpec {
        source: InputSelection::Physical {
            endpoint_id: "opaque capture".into(),
        },
        output_endpoint_id: "opaque output".into(),
        gain: 0.5,
        pan: 0.0,
        max_block_frames: 256,
    };
    let mut v2 = ProjectDocument::new("Legacy v2", &spec);
    v2.version = 2;
    std::fs::write(&path, serde_json::to_vec(&v2).unwrap()).unwrap();
    let restored = load_project(&path).unwrap();
    assert_eq!(restored.version, PROJECT_VERSION);
    assert_eq!(restored.session_spec().unwrap(), Some(spec));
}
