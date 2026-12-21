use super::display::CLIP_RESET_HOLD;
use super::*;

const WINDOW: Duration = Duration::from_millis(4);

#[test]
fn meter_fault_text_translates_at_paint_per_locale() {
    // The stored fault is data, so the sentence is chosen at paint time:
    // pin both locale renderings explicitly, ending on the default
    // locale so the process-global state is left as the test found it.
    let subscribe_failed = MeterStatus::Error(MeterFault::SubscribeFailed);
    let take_failed = MeterStatus::Error(MeterFault::TakeFailed("topic closed".into()));
    rust_i18n::set_locale(crate::i18n::SIMPLIFIED_CHINESE);
    assert_eq!(subscribe_failed.text(), "电平表订阅失败");
    assert_eq!(take_failed.text(), "电平表订阅：topic closed");
    rust_i18n::set_locale(crate::i18n::ENGLISH);
    assert_eq!(subscribe_failed.text(), "Meter subscription failed");
    assert_eq!(take_failed.text(), "Meter subscription: topic closed");
}

#[test]
fn ballistics_reach_rest_only_after_every_layer_decays_under_the_scale_bottom() {
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    assert!(channel.at_rest(), "fresh silence starts at rest");
    channel.ingest(ChannelLevel { peak: 1., rms: 0.5 }, WINDOW, start);
    channel.advance(start);
    assert!(!channel.at_rest(), "a loud window breaks rest");
    // Digital silence at the real publication cadence: windows keep
    // arriving every 4 ms, the bar falls at the default Fast 40 dB/s,
    // the marker holds 0 dBFS for the default half second, and the RMS
    // body glides down with its integrator.
    for tick in 1..=1100u32 {
        let now = start + WINDOW * tick;
        channel.ingest(ChannelLevel { peak: 0., rms: 0. }, WINDOW, now);
        channel.advance(now);
        if matches!(tick * 4, 100 | 200 | 400 | 800 | 3200) {
            assert!(!channel.at_rest(), "still decaying at {} ms", tick * 4);
        }
    }
    assert!(
        channel.at_rest(),
        "every layer parks at the scale bottom eventually"
    );
}

#[test]
fn sub_visible_readings_keep_the_display_at_rest() {
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    channel.ingest(
        ChannelLevel {
            peak: 10f32.powf(METER_FLOOR_DB / 20.),
            rms: 0.,
        },
        WINDOW,
        start,
    );
    channel.advance(start);
    assert!(
        channel.at_rest(),
        "a reading already under the visible bottom cannot move a pixel"
    );
}

#[test]
fn rest_threshold_tracks_the_shared_fader_scale_floor() {
    use crate::ui::widgets::fader::FaderScale;
    let &(tick, _) = FaderScale::ANCHORS.last().expect("non-empty");
    assert_eq!(
        tick as f32, SCALE_TICK_DB,
        "the rest threshold must follow the painted scale's last tick"
    );
    const {
        assert!(METER_FLOOR_DB < SCALE_TICK_DB);
    }
}

#[test]
fn clip_latch_retains_each_channel_until_explicit_reset() {
    let now = Instant::now();
    let mut latch = ClipLatch::default();
    latch.observe_slice(&[1., 0.9][..], now);
    latch.observe_slice(&[0., 0.][..], now);
    assert_eq!(latch.clips(), &[true, false]);
    latch.observe_slice(&[0., 1.1][..], now);
    assert_eq!(latch.clips(), &[true, true]);
    latch = ClipLatch::default();
    assert!(latch.clips().is_empty());
}

#[test]
fn clip_latch_observes_but_does_not_latch_while_a_manual_reset_holds() {
    let start = Instant::now();
    let mut latch = ClipLatch::default();
    // The manual reset starts the hold: overloads are observed but the
    // latch stays off while it lasts.
    latch.reset(start);
    // A fresh latch widens to the first window's channel count, which is
    // reported as a layout change, but nothing lights.
    assert!(latch.observe_slice(&[1.2, 1.2][..], start));
    assert_eq!(latch.clips(), &[false, false], "a held latch stays dark");
    // The hold expiring is what lets the same still-overloading window
    // latch again: the latch itself remembers nothing about the hold.
    assert!(latch.observe_slice(&[1.2, 1.2][..], start + CLIP_RESET_HOLD));
    assert_eq!(latch.clips(), &[true, true]);
}

/// The manual reset's hold is time, not a latch: inside
/// [`CLIP_RESET_HOLD`] a still-overloading window leaves the lamp out,
/// and the first overloading window after it latches again — so the
/// click visibly works while a signal that keeps clipping still warns.
/// Driven through `NodeMeters` with an injected clock, as `update_at`
/// already takes one.
#[test]
fn manual_clip_reset_holds_until_the_window_expires_then_latches_again() {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    use std::sync::atomic::Ordering;

    let backend = FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    let mut meters = NodeMeters::new(handle.clone());
    // The subscription is built on its first pass; after that every pass
    // drains a fresh full-scale window (the fake backend keeps rendering
    // 96-frame blocks), so each `update_at` below observes an overload.
    crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
        let now = Instant::now();
        meters.update_at(&snapshot, [node], now);
        std::thread::sleep(Duration::from_millis(5));
        meters.clips(node) == [true, true]
    });
    let reset = Instant::now();
    meters.reset_clip_at(node, reset);
    assert_eq!(meters.clips(node), [false, false]);

    // Inside the hold, freshly published overloading windows arrive and
    // the latch stays out.
    for step in 1..=4u32 {
        let now = reset + Duration::from_millis(20) * step;
        crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
            let mut published = false;
            while !published {
                meters.update_at(&snapshot, [node], Instant::now());
                published = meters
                    .raw_levels(node)
                    .is_some_and(|levels| levels.iter().all(|level| level.peak >= 1.));
                if !published {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            true
        });
        assert!(
            now.saturating_duration_since(reset) < CLIP_RESET_HOLD,
            "the injected clock must stay inside the hold"
        );
        assert_eq!(
            meters.clips(node),
            [false, false],
            "a held latch must survive published overload windows at {:?}",
            now.saturating_duration_since(reset)
        );
    }
    assert!(
        meters.clip_reset_held(node, reset + Duration::from_millis(299)),
        "the hold covers the whole three tenths"
    );
    assert!(
        !meters.clip_reset_held(node, reset + CLIP_RESET_HOLD),
        "the hold ends after three tenths of a second"
    );

    // Past the hold, a new overloading window latches again.
    crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
        std::thread::sleep(Duration::from_millis(5));
        meters.update_at(&snapshot, [node], reset + CLIP_RESET_HOLD);
        std::thread::sleep(Duration::from_millis(5));
        meters.update_at(&snapshot, [node], reset + CLIP_RESET_HOLD);
        meters.clips(node) == [true, true]
    });
    assert_eq!(
        meters.clips(node),
        [true, true],
        "a continuing overload latches again once the hold expires"
    );
    crate::ui::shell::test_harness::finish_service(runtime);
}

/// A clip latch belongs to the node, not to its meter subscription:
/// dropping the subscription (an empty visible set pushed past the
/// shared grace window) must leave a lit latch lit, because the lamp's
/// truth outlives the meter that fed it.
#[test]
fn clip_latch_survives_a_dropped_subscription() {
    use crate::service::{
        AppRequest, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase, SessionSpec,
        test_backend::FakeBackend,
    };
    use std::sync::atomic::Ordering;

    let backend = FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = crate::ui::shell::test_harness::wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });
    let node = snapshot.graph.graph.nodes()[0].id();
    let mut meters = NodeMeters::new(handle.clone());
    // The subscription is built on its first pass; after that every pass
    // drains a fresh full-scale window (the fake backend keeps rendering
    // 96-frame blocks), so each `update_at` below observes an overload.
    crate::ui::shell::test_harness::wait_until(Duration::from_secs(3), || {
        let now = Instant::now();
        meters.update_at(&snapshot, [node], now);
        std::thread::sleep(Duration::from_millis(5));
        meters.clips(node) == [true, true]
    });
    assert!(
        meters.levels(node).is_some(),
        "the fixture must hold a live, reading subscription"
    );
    // An empty visible set pushed past SUBSCRIPTION_GRACE drops the
    // node's subscription…
    meters.update_at(
        &snapshot,
        [],
        Instant::now() + SUBSCRIPTION_GRACE + Duration::from_millis(50),
    );
    assert!(
        meters.levels(node).is_none(),
        "the subscription must be dropped past the grace window"
    );
    // …while the node's clip latch survives it.
    assert_eq!(
        meters.clips(node),
        [true, true],
        "the latch must outlive the dropped subscription"
    );
    crate::ui::shell::test_harness::finish_service(runtime);
}

/// The display owns a sequence fence of its own: a window whose
/// sequence does not advance past the last accepted one is a replay,
/// not fresh audio, and must leave the stored reading untouched.
#[test]
fn display_rejects_a_replayed_sequence() {
    let start = Instant::now();
    let mut display = MeterDisplay::new(STALE_AFTER);
    let levels = [ChannelLevel {
        peak: 0.5,
        rms: 0.3,
    }; 2];
    assert!(display.observe(1, true, &levels, WINDOW, start));
    let accepted = display
        .raw_levels()
        .expect("the first window is stored")
        .to_vec();
    assert!(
        !display.observe(1, true, &levels, WINDOW, start + WINDOW),
        "a replayed sequence must be refused"
    );
    assert_eq!(
        display.raw_levels(),
        Some(accepted.as_slice()),
        "the refused window must not touch the stored reading"
    );
}

/// Dropping the source clears the sequence fence with the readings, so
/// a re-subscribed topic that restarts its numbering at low sequences
/// is accepted again instead of being fenced out forever.
#[test]
fn drop_source_resets_the_fence() {
    let start = Instant::now();
    let mut display = MeterDisplay::new(STALE_AFTER);
    let levels = [ChannelLevel {
        peak: 0.5,
        rms: 0.3,
    }; 2];
    assert!(display.observe(5, true, &levels, WINDOW, start));
    display.drop_source();
    assert_eq!(display.status(), MeterStatus::NoPublisher);
    assert_eq!(display.raw_levels(), None);
    assert_eq!(display.levels(), None);
    assert!(
        display.observe(1, true, &levels, WINDOW, start + WINDOW),
        "a restarted numbering below the old fence must be accepted"
    );
}

/// The clip judges one window's own peak, and a re-read of that same
/// window keeps what it reported. A peak from an earlier window must
/// never linger: carried over, it latched the lamp again long after the
/// signal had settled below 0 dBFS.
#[test]
fn clip_latch_judges_the_reread_window_and_keeps_its_latch() {
    let now = Instant::now();
    let mut latch = ClipLatch::default();
    // A full-scale window latches.
    assert!(latch.observe_slice(&[1.4][..], now));
    assert_eq!(latch.clips(), &[true]);
    // Re-reading that same window again keeps the latch (nothing to do).
    assert!(!latch.observe_slice(&[1.4][..], now));
    assert_eq!(latch.clips(), &[true]);
}

/// After a manual reset, a settled window must leave the lamp out at any
/// point past the hold: what latches afterwards is the current reading,
/// which for a settled signal is below full scale. A carried-over peak
/// from before the reset is exactly what used to relight it.
#[test]
fn a_settled_window_after_a_clip_latch_reset_keeps_the_lamp_out() {
    let start = Instant::now();
    let mut latch = ClipLatch::default();
    latch.observe_slice(&[1.4][..], start);
    assert_eq!(latch.clips(), &[true]);
    // The press clears the latch; the hold keeps it clear.
    latch.reset(start);
    let settled = [0.25_f32];
    // Every observe below sits past the hold, so what keeps the lamp
    // out is the settled reading itself, not the hold.
    for step in 1..=100 {
        let now = start + CLIP_RESET_HOLD + WINDOW * step;
        latch.observe_slice(&settled[..], now);
    }
    assert_eq!(latch.clips(), &[false]);
    // A genuine overload latches again.
    assert!(latch.observe_slice(&[1.01][..], start + CLIP_RESET_HOLD + WINDOW * 101));
    assert_eq!(latch.clips(), &[true]);
}

#[test]
fn clip_latch_retains_overloads_beyond_the_stereo_pair() {
    let now = Instant::now();
    let mut latch = ClipLatch::default();
    let mut peaks = [0f32; 6];
    peaks[5] = 1.2;
    latch.observe_slice(&peaks[..], now);
    peaks[5] = 0.;
    latch.observe_slice(&peaks[..], now);
    assert_eq!(latch.clips(), &[false, false, false, false, false, true]);
}

#[test]
fn node_level_windows_accept_the_graph_channel_width() {
    let header = AudioWindow {
        timeline_epoch: 7,
        frame_start: 128,
        frame_end: 256,
        sample_rate: 48_000.0,
    };
    let mono = [ChannelLevel {
        peak: 0.5,
        rms: 0.25,
    }];
    let surround = [ChannelLevel {
        peak: 0.5,
        rms: 0.25,
    }; 6];

    assert!(valid_level_window(1, 2, 1, header, &mono, None));
    assert!(valid_level_window(6, 2, 1, header, &surround, None));
    assert!(!valid_level_window(2, 2, 1, header, &mono, None));
    assert!(!valid_level_window(6, 2, 1, header, &surround[..2], None));
}

#[test]
fn node_meter_stereo_projection_requires_exactly_two_channels() {
    let levels = [ChannelLevel {
        peak: 0.5,
        rms: 0.25,
    }; 2];
    let projected: &[ChannelLevel; 2] = levels.as_slice().try_into().unwrap();
    assert_eq!(*projected, levels);
    assert!(<[ChannelLevel; 2]>::try_from(&levels[..1]).is_err());
    assert!(<[ChannelLevel; 2]>::try_from(&levels[..]).is_ok());
}

#[test]
fn falling_peak_never_undershoots_the_current_received_target() {
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    channel.ingest(ChannelLevel { peak: 1., rms: 0. }, WINDOW, start);
    channel.advance(start);
    channel.ingest(
        ChannelLevel { peak: 0.1, rms: 0. },
        WINDOW,
        start + Duration::from_secs(10),
    );
    channel.advance(start + Duration::from_secs(10));
    assert!(channel.level().bar >= 0.1);
    assert!(channel.level().marker >= channel.level().bar);
}

#[test]
fn ballistics_snap_the_peak_to_the_first_window_and_integrate_rms() {
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    channel.ingest(
        ChannelLevel {
            peak: 0.5,
            rms: 0.3,
        },
        WINDOW,
        start,
    );
    channel.advance(start);
    let level = channel.level();
    assert!((level.bar - 0.5).abs() < 0.000001, "the peak snaps");
    assert!((level.marker - 0.5).abs() < 0.000001, "the marker snaps");

    // The body integrates from silence, so one integration constant of a
    // constant 0.4 RMS reading moves it toward the target without
    // overshooting it.
    channel.ingest(
        ChannelLevel {
            peak: 0.5,
            rms: 0.4,
        },
        RMS_INTEGRATION,
        start + WINDOW,
    );
    channel.advance(start + WINDOW + RMS_INTEGRATION);
    let risen = channel.level().rms;
    assert!(
        risen > level.rms && risen < 0.4,
        "body {risen} rises toward the raw window without reaching it"
    );
}

#[test]
fn ballistics_marker_holds_then_falls_at_the_preference_rate() {
    let start = Instant::now();
    let rate = crate::project::MeterFalloff::Fast.db_per_second();
    let mut channel = ChannelBallistics::new();
    channel.ingest(ChannelLevel { peak: 0.5, rms: 0. }, WINDOW, start);
    channel.advance(start);
    // Quieter windows never lower the marker while the hold lasts.
    channel.ingest(
        ChannelLevel { peak: 0.1, rms: 0. },
        WINDOW,
        start + Duration::from_millis(100),
    );
    channel.advance(start + Duration::from_millis(100));
    channel.ingest(
        ChannelLevel { peak: 0.1, rms: 0. },
        WINDOW,
        start + PEAK_HOLD,
    );
    channel.advance(start + PEAK_HOLD);
    assert!((channel.level().marker - 0.5).abs() < 0.000001);

    // 100 ms into the fall: −6.02 dB less the fall at the preference rate.
    channel.ingest(
        ChannelLevel { peak: 0., rms: 0. },
        WINDOW,
        start + PEAK_HOLD + Duration::from_millis(100),
    );
    channel.advance(start + PEAK_HOLD + Duration::from_millis(100));
    let db = 20. * channel.level().marker.max(f32::MIN_POSITIVE).log10();
    assert!((db - (-6.0206 - rate * 0.1)).abs() < 0.01);

    // A later, louder window raises the marker instantly and re-holds.
    channel.ingest(
        ChannelLevel { peak: 0.8, rms: 0. },
        WINDOW,
        start + PEAK_HOLD + Duration::from_millis(200),
    );
    channel.advance(start + PEAK_HOLD + Duration::from_millis(200));
    assert!((channel.level().marker - 0.8).abs() < 0.000001);
}

#[test]
fn ballistics_peak_bar_moves_immediately_without_hold() {
    let start = Instant::now();
    let rate = crate::project::MeterFalloff::Fast.db_per_second();
    let mut channel = ChannelBallistics::new();
    channel.ingest(ChannelLevel { peak: 0.5, rms: 0. }, WINDOW, start);
    channel.advance(start);
    // A quieter window starts the fallback at once — the bar never pins
    // at the recent maximum the way the marker does.
    channel.ingest(
        ChannelLevel { peak: 0.1, rms: 0. },
        WINDOW,
        start + Duration::from_millis(100),
    );
    channel.advance(start + Duration::from_millis(100));
    let level = channel.level();
    assert!((level.marker - 0.5).abs() < 0.000001, "marker still holds");
    // 100 ms of fall below −6.02 dB, floored by the quieter target.
    let db = 20. * level.bar.max(f32::MIN_POSITIVE).log10();
    let expected = (-6.0206 - rate * 0.1).max(20. * 0.1f32.log10());
    assert!((db - expected).abs() < 0.01, "bar fell to {db} dB");

    // A louder window raises the bar instantly.
    channel.ingest(
        ChannelLevel { peak: 0.8, rms: 0. },
        WINDOW,
        start + Duration::from_millis(200),
    );
    channel.advance(start + Duration::from_millis(200));
    assert!((channel.level().bar - 0.8).abs() < 0.000001);
}

#[test]
fn rms_body_glides_through_sustained_silence_instead_of_dropping_to_zero() {
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    for _ in 0..1_500 {
        channel.ingest(ChannelLevel { peak: 0., rms: 0.5 }, WINDOW, start);
    }
    channel.advance(start);
    let settled_db = 20. * channel.level().rms.max(f32::MIN_POSITIVE).log10();
    // One real second of digital silence keeps publishing windows; the
    // integrator decays exponentially (~29 dB per second at 150 ms) and
    // the display follows it downward instead of stepping to zero.
    for step in 0..250 {
        channel.ingest(
            ChannelLevel { peak: 0., rms: 0. },
            WINDOW,
            start + Duration::from_millis(step * 4),
        );
    }
    channel.advance(start + Duration::from_secs(1));
    let display_db = 20. * channel.level().rms.max(f32::MIN_POSITIVE).log10();
    assert!(
        display_db < settled_db - 20.,
        "body {display_db} dB did not glide down from {settled_db} dB"
    );
    assert!(
        display_db > settled_db - 60.,
        "body {display_db} dB snapped to silence from {settled_db} dB"
    );
}

#[test]
fn rms_integration_flattens_window_envelope_ripple() {
    // A short RMS window swings with the bass envelope; feed that swing
    // (±6 dB at 5 Hz) and require the integrated body to keep the
    // displayed swing to a fraction of the input swing.
    let start = Instant::now();
    let mut channel = ChannelBallistics::new();
    let mut high: f32 = 0.;
    let mut low: f32 = 1.;
    for step in 0..40 {
        let rms = if step % 2 == 0 { 1. } else { 0.25 };
        channel.ingest(
            ChannelLevel { peak: 0., rms },
            Duration::from_millis(100),
            start + Duration::from_millis(100 * (step + 1)),
        );
        channel.advance(start + Duration::from_millis(100 * (step + 1)));
        // Skip the settling transient.
        if step >= 20 {
            high = high.max(channel.level().rms);
            low = low.min(channel.level().rms);
        }
    }
    let swing_db = 20. * (high / low).log10();
    assert!(
        swing_db < 3.,
        "displayed swing {swing_db} dB is not smoothed against the 12 dB input swing"
    );
}

/// The legacy source/output probe must follow the NodeMeters wake policy:
/// a running stream publishes windows at its own cadence whether or not
/// the readings move, so only a reading or status change may wake the
/// interface (SD-8). Driven by the fake engine's constant source, whose
/// windows stand in for silence: arriving, valid, and bit-identical.
#[test]
fn legacy_meter_wakes_on_changes_only_not_on_publications() {
    use std::sync::atomic::Ordering;

    use crate::service::{
        AppRequest, GraphEdit, InputSelection, ManagedDriver, ServiceRuntime, SessionPhase,
        SessionSpec, test_backend::FakeBackend,
    };
    use crate::ui::{finish_service, wait_for, wait_until};

    let backend = FakeBackend::default();
    backend.0.timed_meter_frames.store(96, Ordering::Relaxed);
    let backend_state = backend.0.clone();
    let runtime = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))
    .unwrap();
    let handle = runtime.handle();
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Physical {
                endpoint_id: "input".into(),
            },
            output_endpoint_id: "output".into(),
            gain: 1.,
            pan: 0.,
            max_block_frames: 256,
        }))
        .unwrap();
    let snapshot = wait_for(Duration::from_secs(3), || {
        handle
            .try_snapshot()
            .filter(|snapshot| snapshot.phase == SessionPhase::Running)
    });

    let mut meters = MeterSubscriptions::new();
    // Fresh demand must wake once the first windows land (Waiting → Live,
    // no reading → first window): the new-subscription path stays loud.
    wait_until(Duration::from_secs(3), || {
        meters.update_points(&snapshot, true, true)
    });
    // Let the relayed readings converge on the constant source, then
    // require the stream to fall asleep: windows keep arriving, the
    // readings never move, so no poll may return true again.
    std::thread::sleep(Duration::from_secs(1));
    wait_until(Duration::from_secs(3), || {
        !meters.update_points(&snapshot, true, true) && !meters.update_points(&snapshot, true, true)
    });
    assert!(
        !meters.update_points(&snapshot, true, true),
        "a publication whose readings did not change must not wake"
    );

    // A raw reading change must wake even though the stream keeps
    // publishing: silencing the sink's feed drops its tap from full
    // scale to zero.
    let graph = &snapshot.graph.graph;
    let sink = graph
        .nodes()
        .iter()
        .find(|node| node.kind() == moiren_core::graph::NodeKind::Sink)
        .expect("the template graph carries a sink");
    let feed = graph
        .edges()
        .iter()
        .find(|edge| {
            sink.inputs()
                .iter()
                .any(|port| port.id() == edge.dst_port())
        })
        .expect("the template graph wires the sink");
    handle
        .try_request(AppRequest::EditGraph(GraphEdit::Disconnect(feed.id())))
        .unwrap();
    wait_until(Duration::from_secs(3), || {
        handle.try_snapshot().is_some_and(|snapshot| {
            !snapshot
                .graph
                .graph
                .edges()
                .iter()
                .any(|edge| edge.id() == feed.id())
        })
    });
    wait_until(Duration::from_secs(3), || {
        meters.update_points(&snapshot, true, true)
    });

    // A delivery stall is a status change: it must wake exactly once,
    // then stay quiet while the stall persists.
    backend_state.pause_audio.store(true, Ordering::Relaxed);
    // The stall clock starts at the feed's last delivery, not at this
    // store: on a loaded runner a publication can still land just after
    // the pause, so a fixed sleep underestimates the wait. Bound it.
    wait_until(STALE_AFTER + Duration::from_secs(3), || {
        meters.update_points(&snapshot, true, true)
    });
    assert!(
        !meters.update_points(&snapshot, true, true),
        "a persisted stall without new publications must not keep waking"
    );

    // Recovery is a status change too: Stale → Live with fresh readings.
    backend_state.pause_audio.store(false, Ordering::Relaxed);
    wait_until(Duration::from_secs(3), || {
        meters.update_points(&snapshot, true, true)
    });

    finish_service(runtime);
}
