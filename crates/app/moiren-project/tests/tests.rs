//! Public preference migration contracts.
#![forbid(unsafe_code)]

use moiren_project::{MeterDisplayPreferences, MeterFalloff, PeakHold};

#[test]
fn a_partial_meter_preference_defaults_only_the_missing_field() {
    let saved: MeterDisplayPreferences = serde_json::from_str(r#"{"peak_hold":"off"}"#).unwrap();
    assert_eq!(saved.peak_hold, PeakHold::Off);
    assert_eq!(saved.falloff, MeterFalloff::default());
}
