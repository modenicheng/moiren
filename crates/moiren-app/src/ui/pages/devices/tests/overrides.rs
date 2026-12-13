//! Device-override draft semantics: the row and inspector markers compare the
//! draft with the saved request, so a draft edit never reads as a saved fact.

/// The unsaved marker compares the draft with the saved request, never the
/// draft's own presence: creating an override, editing an inherited global
/// default, and removing a saved override all count as unsaved; an identical
/// draft does not, and the other direction's overrides never leak in.
#[test]
fn the_unsaved_marker_compares_the_draft_with_the_saved_request() {
    use super::super::overrides::draft_changes_device;
    use crate::service::AudioSettings;

    let id = "probe-speakers";
    let saved = AudioSettings::default();
    assert!(
        !draft_changes_device(&saved, &saved, id, false),
        "an untouched draft is saved"
    );

    let mut created = saved.clone();
    created
        .output_overrides
        .insert(id.into(), Default::default());
    assert!(
        draft_changes_device(&created, &saved, id, false),
        "creating an override is an unsaved change"
    );

    let mut changed_default = saved.clone();
    changed_default.output.sample_rate = Some(44_100);
    assert!(
        draft_changes_device(&changed_default, &saved, id, false),
        "an inherited global edit reaches this device"
    );

    let mut saved_override = saved.clone();
    saved_override
        .output_overrides
        .insert(id.into(), Default::default());
    assert!(
        !draft_changes_device(&saved_override, &saved_override, id, false),
        "a draft identical to the saved override is not unsaved"
    );

    let mut removed = saved_override.clone();
    removed.output_overrides.remove(id);
    assert!(
        draft_changes_device(&removed, &saved_override, id, false),
        "removing a saved override is an unsaved change"
    );

    let mut other_direction = saved.clone();
    other_direction
        .input_overrides
        .insert(id.into(), Default::default());
    assert!(
        !draft_changes_device(&other_direction, &saved, id, false),
        "the input override must not mark the output row"
    );
}
