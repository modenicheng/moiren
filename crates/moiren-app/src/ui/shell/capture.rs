//! Developer-only capture of the production shell through GPUI's native renderer.
use super::*;
use crate::service::test_backend as meter_backend;
mod mixer_states;
#[cfg(windows)]
pub(crate) mod virtual_inputs;

#[cfg(windows)]
fn audio_recovery_fixture(snapshot: &crate::service::AppSnapshot) -> crate::service::AppSnapshot {
    use moiren_core::graph::NodeKind;
    use moiren_engine::{
        host::{BackendError, StreamOpenFailure},
        node::{DeviceMode, DeviceOptions},
    };
    let mut snapshot = snapshot.clone();
    let failures = [true, false].map(|input| {
        let kind = if input {
            NodeKind::Source
        } else {
            NodeKind::Sink
        };
        let node = snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .find(|node| node.kind() == kind)
            .unwrap()
            .id();
        let endpoint = if input {
            &snapshot.catalog.inputs
        } else {
            &snapshot.catalog.outputs
        };
        let period = if input { 64 } else { 128 };
        StreamOpenFailure {
            node,
            endpoint: endpoint
                .first()
                .expect("capture catalog")
                .endpoint_id
                .clone(),
            input,
            requested: DeviceOptions {
                mode: DeviceMode::Exclusive,
                hardware_sample_rate: Some(96_000),
                period_frames: Some(period),
                ..Default::default()
            },
            reason: if input {
                BackendError::ExclusiveFormatUnsupported {
                    sample_rate: 96_000,
                }
            } else {
                BackendError::ExclusiveBufferBelowMinimum {
                    requested_frames: period,
                    minimum_frames: 288,
                    sample_rate: 96_000,
                    next_preset: Some(288),
                }
            },
        }
    });
    snapshot.phase = crate::service::SessionPhase::Running;
    snapshot.stream_open_failures = failures.into();
    snapshot
}

fn capture_eq() -> moiren_engine::processor::EqSettings {
    use moiren_engine::processor::{EqBand, EqSettings, EqShape, EqSlope};
    EqSettings {
        bands: vec![
            EqBand {
                shape: EqShape::LowCut,
                slope: EqSlope::Db24,
                frequency_hz: 70.,
                ..EqBand::default()
            },
            EqBand {
                id: 1,
                frequency_hz: 460.,
                gain_db: -7.,
                q: 2.,
                ..EqBand::default()
            },
            EqBand {
                id: 2,
                shape: EqShape::HighShelf,
                frequency_hz: 5_200.,
                gain_db: 9.,
                ..EqBand::default()
            },
        ],
    }
}

fn meter_service(graph_cards: bool) -> anyhow::Result<ServiceRuntime> {
    use crate::service::{GraphEdit, InputSelection, ManagedDriver, ServiceGraph, SessionSpec};
    use moiren_core::graph::NodeKind;
    let backend = meter_backend::FakeBackend::default();
    let textured = graph_cards && std::env::var_os("MOIREN_CAPTURE_GRAPH_BROADBAND").is_some();
    let tone_hz = if textured { 110 } else { 440 };
    if graph_cards {
        use std::sync::atomic::Ordering;
        backend.0.tone_hz.store(tone_hz, Ordering::Relaxed);
        backend.0.tone_texture.store(textured, Ordering::Relaxed);
    }
    backend
        .0
        .timed_meter_frames
        .store(96, std::sync::atomic::Ordering::Relaxed);
    let service = ServiceRuntime::spawn_with_driver(ManagedDriver::new(move |_| {
        Ok(Box::new(backend.clone()))
    }))?;
    let handle = service.handle();
    let mut graph = ServiceGraph::default();
    let processors: &[NodeKind] = if graph_cards {
        &[
            NodeKind::Compressor,
            NodeKind::Eq,
            NodeKind::SpectrumAnalyzer,
            NodeKind::Limiter,
            NodeKind::Gate,
            NodeKind::Gain,
            NodeKind::Ducker,
            NodeKind::Expander,
        ]
    } else {
        &[NodeKind::Gain; 4]
    };
    for &kind in processors {
        graph
            .edit(GraphEdit::AddNode { kind, channels: 2 })
            .map_err(anyhow::Error::msg)?;
    }
    let snapshot = graph.snapshot();
    let edge = snapshot
        .graph
        .edges()
        .iter()
        .find(|edge| snapshot.graph.get_node(edge.dst()).unwrap().kind() == NodeKind::Sink)
        .unwrap();
    let (mut source, destination) = (edge.src_port(), edge.dst_port());
    graph
        .edit(GraphEdit::Disconnect(edge.id()))
        .map_err(anyhow::Error::msg)?;
    for node in snapshot.graph.nodes().iter().skip(4) {
        graph
            .edit(GraphEdit::Connect {
                source,
                destination: node.inputs()[0].id(),
            })
            .map_err(anyhow::Error::msg)?;
        source = node.outputs()[0].id();
    }
    graph
        .edit(GraphEdit::Connect {
            source,
            destination,
        })
        .map_err(anyhow::Error::msg)?;
    if graph_cards {
        use crate::service::{BuiltinState, CompressorParameter};
        use moiren_engine::processor::{GateSettings, LimiterSettings};
        let snapshot = graph.snapshot();
        let dynamics = |kind| {
            snapshot
                .graph
                .nodes()
                .iter()
                .find(|node| node.kind() == kind)
                .unwrap()
                .id()
        };
        graph
            .edit(GraphEdit::SetBuiltin {
                node: dynamics(NodeKind::Eq),
                state: BuiltinState::Eq(capture_eq()),
            })
            .map_err(anyhow::Error::msg)?;
        // Key the ducker from the fixture before the attenuating chain.
        graph
            .edit(GraphEdit::Connect {
                source: edge.src_port(),
                destination: snapshot
                    .graph
                    .get_node(dynamics(NodeKind::Ducker))
                    .unwrap()
                    .inputs()[1]
                    .id(),
            })
            .map_err(anyhow::Error::msg)?;
        graph
            .edit(GraphEdit::SetCompressor {
                node: dynamics(NodeKind::Compressor),
                parameter: CompressorParameter::Threshold,
                value: -18.,
            })
            .map_err(anyhow::Error::msg)?;
        graph
            .edit(GraphEdit::SetBuiltin {
                node: dynamics(NodeKind::Limiter),
                state: BuiltinState::Limiter(LimiterSettings {
                    threshold_db: -24.,
                    ..LimiterSettings::default()
                }),
            })
            .map_err(anyhow::Error::msg)?;
        graph
            .edit(GraphEdit::SetBuiltin {
                node: dynamics(NodeKind::Gate),
                state: BuiltinState::Gate(GateSettings {
                    threshold_db: -18.,
                    range_db: -18.,
                    ..GateSettings::default()
                }),
            })
            .map_err(anyhow::Error::msg)?;
    }
    let snapshot = graph.snapshot();
    handle
        .try_request(AppRequest::ReplaceGraph {
            graph: snapshot.graph,
            nodes: snapshot.nodes,
        })
        .map_err(|error| anyhow::anyhow!("capture graph: {error:?}"))?;
    handle
        .try_request(AppRequest::Start(SessionSpec {
            source: InputSelection::Tone {
                frequency_hz: tone_hz as f64,
            },
            output_endpoint_id: "capture-output".into(),
            gain: if graph_cards && std::env::var_os("MOIREN_CAPTURE_GRAPH_QUIET").is_some() {
                0.06
            } else {
                0.75
            },
            pan: 0.,
            max_block_frames: 256,
        }))
        .map_err(|error| anyhow::anyhow!("capture start: {error:?}"))?;
    Ok(service)
}

/// The capture's desk. A shot reviews layout and states, not the machine it
/// was taken on: attached endpoints are live system state a same-commit
/// recapture cannot reproduce (#150). The rows are a fixed,
/// plainly generic set, and the capture never opens any of them.
#[cfg(windows)]
struct CaptureCatalog;

#[cfg(windows)]
impl crate::service::CatalogBackend for CaptureCatalog {
    fn catalog(&self) -> Result<crate::service::DeviceCatalog, crate::service::BackendError> {
        use crate::service::{DefaultEndpointRow, DeviceCatalog, DeviceRow};
        let row = |key: &str, name: &str| DeviceRow {
            endpoint_id: format!("capture-{key}"),
            name: name.to_owned(),
        };
        let inputs = [
            row("microphone", "Microphone Array (Built-in Audio)"),
            row("interface-mic", "Microphone (USB Audio Interface)"),
            row("interface-line", "Line In (USB Audio Interface)"),
        ];
        let outputs = [
            row("speakers", "Speakers (Built-in Audio)"),
            row("headphones", "Headphones (USB Audio Interface)"),
            row("cable", "Virtual Cable Input"),
            row("monitor", "Monitor (Display Audio)"),
        ];
        Ok(DeviceCatalog {
            default_input_endpoint_id: Some(inputs[0].endpoint_id.clone()),
            default_output_endpoint_id: Some(outputs[1].endpoint_id.clone()),
            default_roles: [
                ("capture", inputs[0].endpoint_id.as_str()),
                ("render", outputs[1].endpoint_id.as_str()),
            ]
            .into_iter()
            .flat_map(|(flow, default)| {
                ["console", "multimedia", "communications"].map(|role| DefaultEndpointRow {
                    flow,
                    role,
                    endpoint_id: Some(default.to_owned()),
                })
            })
            .collect(),
            inputs: inputs.into(),
            outputs: outputs.into(),
            asio_drivers: vec![DeviceRow {
                endpoint_id: "asio:capture-interface".into(),
                name: "USB Audio Interface ASIO".into(),
            }],
            ..Default::default()
        })
    }
}

/// A plausible program spectrum for the capture on the analyzer's 121-point
/// grid: a pink-ish slope with a low-end bump, a tone at 1 kHz and a
/// presence peak.
fn demo_spectrum_curve() -> Vec<f32> {
    let body = |index: f32| {
        let position = index / 120.;
        let peak = |center: f32, width: f32, height: f32| {
            height * (-((index - center) / width).powi(2)).exp()
        };
        -22. - 26. * position + peak(28., 6., 9.) + peak(68., 2.5, 16.) + peak(92., 8., 5.)
    };
    (0..121)
        .map(|index| body(index as f32).clamp(-96., 0.))
        .collect()
}

/// Where a drag of the first mixer strip's fader starts: the thumb's center
/// on the registered track. `None` before the strips laid out.
fn fader_press(shell: &StudioShell, cx: &App) -> Option<Point<Pixels>> {
    let node = shell.mixer.presentation.order.first()?;
    let slider = shell.mixer.presentation.faders.get(node)?.state.read(cx);
    let bounds = slider.bounds();
    (bounds.size.height > px(0.)).then(|| {
        // The fader's value space is inverted: 1 is the track top.
        point(
            bounds.center().x,
            bounds.top() + bounds.size.height * (1. - slider.value().end()),
        )
    })
}

/// The gesture `MOIREN_CAPTURE_DRAG` traces on the first strip's fader.
#[derive(Clone, Copy, PartialEq)]
enum Sweep {
    /// A held pointer drag: the kit slider's drag-and-drop path.
    Drag,
    /// A precision-touchpad pan: pixel wheel deltas through the fader's
    /// gesture surface, which reach the screen as nested-model rebuilds.
    Pan,
}

/// The `MOIREN_CAPTURE_DRAG` gesture: sweeps the fader at `press` along a
/// ±40 px, one-second sine until `until` passes. A drag presses, moves the
/// pointer twice per frame and releases at the end; a pan scrolls once per
/// frame by the sweep's travel since the previous frame. The events take the
/// real input path, so the trace prices a live gesture frame by frame.
fn sweep_fader(
    window: &mut Window,
    press: Point<Pixels>,
    sweep: Sweep,
    until: Instant,
    cx: &mut App,
) {
    if sweep == Sweep::Drag {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    }
    sweep_frame(window, press, sweep, Instant::now(), 0., until);
}

fn sweep_frame(
    window: &mut Window,
    press: Point<Pixels>,
    sweep: Sweep,
    started: Instant,
    last: f32,
    until: Instant,
) {
    window.on_next_frame(move |window, cx| {
        let now = Instant::now();
        let offset = |elapsed: f32| 40. * (std::f32::consts::TAU * elapsed).sin();
        let at = |elapsed: f32| press + point(px(0.), px(offset(elapsed)));
        let elapsed = now.duration_since(started).as_secs_f32();
        let done = now >= until;
        match sweep {
            Sweep::Drag if done => window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: at(elapsed),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            ),
            Sweep::Drag => {
                // Two moves per frame: real pointers report faster than the
                // display refreshes, so a frame folds several Changes into
                // one rebuild.
                for elapsed in [(elapsed - 0.0035).max(0.), elapsed] {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: at(elapsed),
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                DispatchEventResult::default()
            }
            Sweep::Pan if done => return,
            Sweep::Pan => window.dispatch_event(
                PlatformInput::ScrollWheel(ScrollWheelEvent {
                    position: press,
                    delta: ScrollDelta::Pixels(point(px(0.), px(offset(elapsed) - offset(last)))),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }),
                cx,
            ),
        };
        if !done {
            sweep_frame(window, press, sweep, started, elapsed, until);
        }
    });
}

/// `MOIREN_CAPTURE_ECHO`: how long an edit takes to come back to the UI.
/// Dispatches a no-op strip edit 40 times, 60 ms apart, and times each from
/// the dispatch to the shell notification that delivers the snapshot which
/// consumed it: the service round trip plus however long the control pump
/// takes to pick the publish up. Nothing here drains the state itself, so
/// the number is the production pump's.
async fn echo_probe(shell: &Entity<StudioShell>, cx: &mut AsyncApp) {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let in_flight: Rc<Cell<Option<(crate::service::RequestId, Instant)>>> = Rc::default();
    let samples: Rc<RefCell<Vec<f64>>> = Rc::default();
    let _delivery = cx.update(|cx| {
        let (in_flight, samples) = (in_flight.clone(), samples.clone());
        cx.observe(shell, move |shell, cx| {
            let Some((request, sent)) = in_flight.get() else {
                return;
            };
            if shell.read(cx).state.read(cx).snapshot.consumed_request_id >= request {
                samples
                    .borrow_mut()
                    .push(sent.elapsed().as_secs_f64() * 1000.);
                in_flight.set(None);
            }
        })
    });
    for _ in 0..40 {
        let request = shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                let node = state.snapshot.graph.nodes.first()?;
                let edit = crate::service::GraphEdit::SetMixer {
                    node: node.id,
                    state: node.mixer,
                };
                state.try_dispatch(AppRequest::EditGraph(edit)).ok()
            })
        });
        in_flight.set(request.map(|request| (request, Instant::now())));
        cx.background_executor()
            .timer(Duration::from_millis(60))
            .await;
    }
    in_flight.set(None);
    let mut samples = samples.take();
    samples.sort_by(f64::total_cmp);
    let at = |p: f64| samples[((samples.len() - 1) as f64 * p).round() as usize];
    if samples.is_empty() {
        eprintln!("Echo latency: no edit came back");
    } else {
        eprintln!(
            "Echo latency: p50={:.2}ms p95={:.2}ms max={:.2}ms (n={})",
            at(0.5),
            at(0.95),
            at(1.),
            samples.len()
        );
    }
}

/// Opens each status bar panel in turn and captures it at the comfortable
/// size. The panels open through the production path (`status_toggle`), so
/// a shot shows what a hover shows — the performance panel's sampler
/// included — without synthesizing a real pointer.
async fn status_panels(
    window: AnyWindowHandle,
    shell: &Entity<StudioShell>,
    directory: &std::path::Path,
    capture: &impl Fn(&mut AsyncApp, std::path::PathBuf),
    cx: &mut AsyncApp,
) {
    use crate::ui::shell::status::StatusItem;
    // Whatever size the preceding captures left behind, review these at
    // the comfortable one.
    let _ = window.update(cx, |_, window, _| window.resize(size(px(1440.), px(900.))));
    cx.background_executor()
        .timer(Duration::from_millis(200))
        .await;
    for (name, item) in [
        ("status-engine", StatusItem::Engine),
        ("status-clock", StatusItem::Clock),
        ("status-xrun", StatusItem::Xrun),
        ("status-perf", StatusItem::Perf),
        ("status-format", StatusItem::Format),
    ] {
        // Toggle through the production path: the performance sampler starts with
        // the open, exactly as a hover would produce it.
        shell.update(cx, |shell, cx| shell.status_toggle(item, cx));
        // The panel fades in; the performance panel also needs two process
        // tables a second apart before its CPU shares are rates.
        let settle = if item == StatusItem::Perf { 1400 } else { 250 };
        cx.background_executor()
            .timer(Duration::from_millis(settle))
            .await;
        capture(cx, directory.join(format!("{name}.png")));
    }
    shell.update(cx, |shell, cx| shell.status_close(cx));
}

/// One settle probe per control-pump tick (`StudioShell::spawn_poll`), so a
/// service publish, a structural edit's deferred apply or a delayed
/// animation frame lands between two probes rather than after the last one.
const PROBE_INTERVAL: Duration = Duration::from_millis(33);

/// How long the window must stay at rest before a shot believes it. That
/// spans the service's structural-edit debounce and the publish that
/// carries its outcome, so a shot never catches a graph between the edit
/// and the fault badges it brings back.
const REST_WINDOW: Duration = Duration::from_millis(400);

/// How long a capture wait may take — a page shot coming to rest, or the
/// first catalog landing — before the run is flagged failed. The panel
/// springs need about a second; anything longer is an animation that never
/// ends or a service that never answers.
const WAIT_DEADLINE: Duration = Duration::from_secs(5);

/// Whether the platform has applied a resize to `expected`; it rounds the
/// request to its own device-pixel grid.
fn fits(actual: Size<Pixels>, expected: Size<Pixels>) -> bool {
    (f32::from(actual.width) - f32::from(expected.width)).abs() < 0.5
        && (f32::from(actual.height) - f32::from(expected.height)).abs() < 0.5
}

/// Brings the capture window to rest — the state it reaches when left
/// alone — before a page shot, and proves it. Each probe polls the
/// service, draws a full frame so the panel springs and the timed
/// animations step, and reads that frame back the way a shot is taken. The
/// window is at rest once no request is pending, the frame asked for no
/// further animation frame, the platform has applied `viewport` where one
/// is expected, and the pixels repeat the previous probe's — kept up for
/// [`REST_WINDOW`]. A window not at rest by [`WAIT_DEADLINE`] flags the
/// run, and the shot is still taken so the log and the image show what
/// went wrong.
///
/// This replaces the 100–200 ms sleeps that stood before the page shots,
/// every one shorter than a panel spring's ~0.9 s (issue #150); the Mixer
/// page's former 1500 ms yielded the same pixels as the rest wait does. The
/// status-panel shots keep their fixed waits (`status_panels`): a fade-in
/// and the performance sampler's two process tables a second apart are
/// time-based inputs, not motion to drain.
async fn settle(
    window: AnyWindowHandle,
    shell: &Entity<StudioShell>,
    viewport: Option<Size<Pixels>>,
    failed: &std::sync::atomic::AtomicBool,
    cx: &mut AsyncApp,
) {
    let started = Instant::now();
    let mut rest_since: Option<Instant> = None;
    let mut previous: Option<Vec<u8>> = None;
    while rest_since.is_none_or(|since| since.elapsed() < REST_WINDOW) {
        if started.elapsed() >= WAIT_DEADLINE {
            failed.store(true, std::sync::atomic::Ordering::Relaxed);
            eprintln!("Capture: the window did not come to rest");
            return;
        }
        cx.background_executor().timer(PROBE_INTERVAL).await;
        let probe = window.update(cx, |_, window, cx| {
            shell.update(cx, |shell, cx| {
                shell.state.update(cx, |state, _| state.poll())
            });
            window.refresh();
            window.draw(cx).clear(cx);
            // The frames this draw asked for; a spring at rest asks for none.
            let wanted = window.simulate_next_frame(cx);
            let pending = shell.read(cx).state.read(cx).pending_request;
            anyhow::Ok((
                wanted,
                pending,
                window.viewport_size(),
                window.render_to_image()?.into_raw(),
            ))
        });
        let (wanted, pending, size, pixels) = match probe {
            Ok(Ok(probe)) => probe,
            Ok(Err(error)) | Err(error) => {
                failed.store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("Capture: {error:#}");
                return;
            }
        };
        let at_rest = viewport.is_none_or(|expected| fits(size, expected))
            && wanted == 0
            && !pending
            && previous.as_ref() == Some(&pixels);
        previous = Some(pixels);
        rest_since = match (at_rest, rest_since) {
            (true, since) => Some(since.unwrap_or_else(Instant::now)),
            (false, _) => None,
        };
    }
}

/// The first catalog lands from a worker job, and every Devices shot and the
/// Diagnostics counts read it: wait for it rather than a fixed second.
#[cfg(windows)]
async fn await_catalog(
    shell: &Entity<StudioShell>,
    failed: &std::sync::atomic::AtomicBool,
    cx: &mut AsyncApp,
) {
    let deadline = Instant::now() + WAIT_DEADLINE;
    loop {
        let arrived = shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| state.poll());
            !shell.state.read(cx).snapshot.catalog.outputs.is_empty()
        });
        if arrived {
            return;
        }
        if Instant::now() >= deadline {
            failed.store(true, std::sync::atomic::Ordering::Relaxed);
            eprintln!("Capture: the device catalog never arrived");
            return;
        }
        cx.background_executor().timer(PROBE_INTERVAL).await;
    }
}

/// One media fixture track: a neutral title over a file the repository
/// really carries, so a shot never shows the developer's own file layout.
/// The path has to exist — the service's missing-file probe re-checks one
/// row at a time and would otherwise flag the whole list two seconds into
/// the session — and no two may match, because adding tracks skips a path
/// the list already holds. A shot that wants a missing row injects that
/// reading directly. `duration_secs: None` renders the standard unknown
/// marker.
/// The engine's bundled media file backing fixture row `index`; the same
/// table `media_fixture_track` spells its rows from, exposed so the injected
/// analysis can name the very file the console highlights.
fn media_fixture_path(index: usize) -> std::path::PathBuf {
    const FIXTURES: [&str; 7] = [
        "tone-440-8k-2s.flac",
        "tone-440-8k-2s.m4a",
        "tone-440-8k-2s.mp3",
        "tone-440-8k-2s.ogg",
        "tone-440-8k-2s.wav",
        "truncated-440-8k.mp3",
        // Seven rows over six audio files: the first file again, under a
        // spelling the duplicate check tells apart.
        "./tone-440-8k-2s.flac",
    ];
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("audio/moiren-media/tests/fixtures/media")
        .join(FIXTURES[index])
}

fn media_fixture_track(
    index: usize,
    title: &str,
    duration_secs: Option<u64>,
) -> crate::service::Track {
    crate::service::Track {
        path: media_fixture_path(index),
        title: title.into(),
        duration_secs,
    }
}

/// The playing shots' track analysis: a deterministic stand-in for what the
/// service's background analysis would publish, built through the service's
/// public `insert` (the private `id` stays inside). The path names the
/// sounding row's own file, and the artist, the peaks and the cover are
/// neutral generated fixtures so recaptures are byte-stable and read no
/// external image.
fn media_fixture_analysis() -> std::sync::Arc<crate::service::TrackAnalysis> {
    crate::service::AnalysisCache::default().insert(
        media_fixture_path(1),
        Some("Quiet Harbor".into()),
        media_fixture_peaks(),
        Some(media_fixture_cover()),
    )
}

/// A hand-drawn peak arrangement for the fixture track: an intro crescendo,
/// two verse/chorus climbs around a breakdown, and an outro fade. The
/// per-column variation is a fixed sawtooth rather than noise, so the strip
/// reads like a song's dynamics yet recaptures byte-stable.
fn media_fixture_peaks() -> Vec<u8> {
    const COLUMNS: usize = crate::service::WAVE_COLUMNS;
    let mut peaks = Vec::with_capacity(COLUMNS);
    for column in 0..COLUMNS {
        let t = column as f32 / (COLUMNS - 1) as f32;
        let section = if t < 0.05 {
            // Intro crescendo.
            36. + (t / 0.05) * 48.
        } else if t < 0.30 {
            // First verse, gently rising.
            84. + ((t - 0.05) / 0.25) * 12.
        } else if t < 0.55 {
            // First chorus climb.
            96. + ((t - 0.30) / 0.25) * 66.
        } else if t < 0.60 {
            // Breakdown drop.
            162. - ((t - 0.55) / 0.05) * 92.
        } else if t < 0.85 {
            // Second climb, the loudest passage.
            70. + ((t - 0.60) / 0.25) * 110.
        } else {
            // Outro fade to near silence.
            180. * (1. - (t - 0.85) / 0.15)
        };
        // A quiet passage wobbles less than a loud one.
        let wobble = ((column * 37 + 11) % 17) as f32 - 8.;
        let peak = section + wobble * (0.4 + section / 255.);
        peaks.push(peak.round().clamp(6., 255.) as u8);
    }
    peaks
}

/// The fixture cover: a neutral diagonal gradient with a centered disc,
/// generated in code so the capture reads no external image. The desaturated
/// grays keep the tile readable against the card's category tint.
fn media_fixture_cover() -> crate::service::CoverPixels {
    const SIZE: u32 = crate::service::COVER_SIZE;
    const TOP_LEFT: [f32; 3] = [236., 233., 228.];
    const BOTTOM_RIGHT: [f32; 3] = [96., 99., 102.];
    const DISC: [f32; 3] = [40., 43., 47.];
    let center = (SIZE - 1) as f32 / 2.;
    let radius = SIZE as f32 * 0.28;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let t = (x + y) as f32 / (2. * (SIZE - 1) as f32);
            let mut pixel = [
                TOP_LEFT[0] + (BOTTOM_RIGHT[0] - TOP_LEFT[0]) * t,
                TOP_LEFT[1] + (BOTTOM_RIGHT[1] - TOP_LEFT[1]) * t,
                TOP_LEFT[2] + (BOTTOM_RIGHT[2] - TOP_LEFT[2]) * t,
            ];
            if (x as f32 - center).hypot(y as f32 - center) <= radius {
                pixel = DISC;
            }
            rgba.extend_from_slice(&[pixel[0] as u8, pixel[1] as u8, pixel[2] as u8, 255]);
        }
    }
    crate::service::CoverPixels {
        width: SIZE,
        height: SIZE,
        rgba,
    }
}

/// The media scenes' shared fixture: adds one media node through the real
/// request path, fills its first list with seven tracks when `with_tracks`
/// is on (one long title so a row shows the ellipsis, one unknown duration,
/// the list overflowing the five-row window) plus two named lists, and
/// parks the node at `position`. Returns the node id — the last media node
/// in the graph, so a second fixture call names the node it just added, not
/// an earlier one. A fixture that did not take flags the run.
async fn media_fixture(
    window: AnyWindowHandle,
    shell: &Entity<StudioShell>,
    position: (f32, f32),
    with_tracks: bool,
    failed: &std::sync::atomic::AtomicBool,
    cx: &mut AsyncApp,
) -> Option<moiren_core::graph::NodeId> {
    use moiren_core::graph::NodeKind;
    shell.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                kind: NodeKind::MediaPlaylist,
                channels: 2,
            }));
        });
    });
    settle(window, shell, None, failed, cx).await;
    let node = shell.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .graph
            .nodes()
            .iter()
            .rev()
            .find(|node| node.kind() == NodeKind::MediaPlaylist)
            .map(|node| node.id())
    });
    let Some(node) = node else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: the media fixture node did not appear");
        return None;
    };
    shell.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            if with_tracks {
                let tracks: Vec<crate::service::Track> = [
                    ("Ambient Sketch No 4 (Long Outro Version)", Some(254)),
                    ("Blue Hour", Some(187)),
                    ("Cassette Sunrise", None),
                    ("Deep Focus Loop", Some(301)),
                    ("Evening Rush", Some(224)),
                    ("Field Recording 12", Some(412)),
                    ("Golden Hour", Some(198)),
                ]
                .into_iter()
                .enumerate()
                .map(|(index, (title, secs))| media_fixture_track(index, title, secs))
                .collect();
                state.dispatch(AppRequest::EditGraph(
                    crate::service::GraphEdit::EditMedia {
                        node,
                        edit: crate::service::MediaEdit::AddTracks {
                            playlist: 0,
                            tracks,
                            at: None,
                        },
                    },
                ));
            }
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddPlaylist {
                        name: "Road trip".into(),
                    },
                },
            ));
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::AddPlaylist {
                        name: "Archive".into(),
                    },
                },
            ));
        });
    });
    settle(window, shell, None, failed, cx).await;
    let filled = shell.read_with(cx, |shell, cx| {
        shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .map(|list| list.tracks.len())
    });
    let expected = if with_tracks { Some(7) } else { Some(0) };
    if filled != expected {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: the media fixture holds {filled:?} tracks, expected {expected:?}");
    }
    shell.update(cx, |shell, cx| {
        shell.graph_view.node_positions.insert(node, position);
        cx.notify();
    });
    Some(node)
}

/// Seeds the readings one media card shot reviews, off a clone of the
/// current snapshot: the discrete card state and, while a track plays, the
/// slow runtime reading. The service publishes neither in this capture (no
/// session is started), so the injections are the only source — the
/// spectrum shot's rule: seed the state the interaction would produce, then
/// draw without waiting, because a poll would put the service's own
/// snapshot back. Shots that want the console's analysis dress add
/// [`inject_media_analysis`] on top.
fn inject_media_card(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
    node: moiren_core::graph::NodeId,
    phase: crate::service::MediaPhase,
    current: Option<usize>,
    missing: Vec<usize>,
    runtime: Option<(u32, Option<u32>)>,
) {
    use crate::service::{MediaCard, MediaSnapshot};
    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
    {
        let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
        graph.media.clear();
        graph.media.push(MediaCard {
            node,
            phase,
            current,
            missing,
            analysis: None,
        });
    }
    snapshot.media.clear();
    if let Some((position_ms, duration_ms)) = runtime {
        snapshot.media.push(MediaSnapshot {
            node,
            phase,
            current,
            position_ms,
            duration_ms,
            underruns: 0,
            error: None,
        });
    }
    snapshot.media_imports.clear();
    shell.state.update(cx, |state, _| {
        state.snapshot = std::sync::Arc::new(snapshot);
    });
    cx.notify();
}

/// Attaches the fixture analysis to the card's injected state, on top of
/// [`inject_media_card`]'s readings: the console reads its artist line, its
/// peak columns and its cover off `MediaCard.analysis`, so the playing
/// shots seed that too.
fn inject_media_analysis(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
    node: moiren_core::graph::NodeId,
    analysis: std::sync::Arc<crate::service::TrackAnalysis>,
) {
    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
    {
        let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
        if let Some(card) = graph.media.iter_mut().find(|card| card.node == node) {
            card.analysis = Some(analysis);
        }
    }
    shell.state.update(cx, |state, _| {
        state.snapshot = std::sync::Arc::new(snapshot);
    });
    cx.notify();
}

/// Seeds one running import scan onto the snapshot. The import list is a
/// graph-page cache key input (the canvas projects each media card's
/// `importing` flag from the node set), so seeding it re-projects the card
/// and the progress line paints from this same snapshot on every frame —
/// no fake graph-card entry is needed to force the rebuild.
fn inject_media_import(
    shell: &mut StudioShell,
    cx: &mut Context<StudioShell>,
    node: moiren_core::graph::NodeId,
    scanned: usize,
) {
    use crate::service::MediaImport;
    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
    // The shot's base: no playback reading behind the empty-list card.
    snapshot.media.clear();
    snapshot.media_imports.clear();
    snapshot.media_imports.push(MediaImport {
        node,
        playlist: 0,
        scanned,
        found: scanned - 4,
    });
    shell.state.update(cx, |state, _| {
        state.snapshot = std::sync::Arc::new(snapshot);
    });
    cx.notify();
}

/// Wipes every overlay one media shot may have left behind — the injected
/// readings, the playlist menu, the drop highlight and the drag gesture —
/// so the next shot starts from the same base state.
fn clear_media_overlays(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
    shell.graph_view.playlist_menu = None;
    shell.graph_view.media_drop = None;
    shell.graph_view.media_clear_confirm = None;
    if shell.graph_gestures.media.take().is_some() {
        shell.sync_drag_demand();
    }
    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
    let readings_dirty = !snapshot.graph.media.is_empty()
        || !snapshot.media.is_empty()
        || !snapshot.media_imports.is_empty();
    if readings_dirty {
        let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
        graph.media.clear();
        snapshot.media.clear();
        snapshot.media_imports.clear();
        shell.state.update(cx, |state, _| {
            state.snapshot = std::sync::Arc::new(snapshot);
        });
    }
    cx.notify();
}

/// Moves the capture session's pointer to a blank spot of canvas. A shot
/// that clicked or dragged leaves the pointer over a row title, and the
/// managed tooltip it raised hangs over every later shot; the move ends
/// the hover, and with it the bubble.
fn park_pointer(window: AnyWindowHandle, parked: Option<Point<Pixels>>, cx: &mut AsyncApp) {
    let Some(parked) = parked else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: parked,
                pressed_button: None,
                ..Default::default()
            }),
            cx,
        );
    });
}

/// `MOIREN_CAPTURE_MEDIA`: the media playlist card's interaction record,
/// one shot per state, the fixture node centered on the canvas. The card
/// states ride injected snapshot readings (see `inject_media_card`); the
/// reorder drag and the external file drag trace the real pointer paths so
/// the ghost row, the drop line and the vacated slot are the production
/// gestures' own geometry.
async fn media_scenes(
    window: AnyWindowHandle,
    shell: &Entity<StudioShell>,
    directory: &std::path::Path,
    failed: &std::sync::atomic::AtomicBool,
    capture: &impl Fn(&mut AsyncApp, std::path::PathBuf),
    cx: &mut AsyncApp,
) {
    use crate::service::MediaPhase;
    // The desk: Graph page, no sidebars, a fixed 1:1 camera.
    shell.update(cx, |shell, cx| {
        shell.set_page(Page::Graph, cx);
        shell.chrome.sidebar_open = false;
        shell.chrome.inspector_open = false;
        shell.selection.node = None;
        shell.selection.route = None;
        shell.selection.nodes.clear();
        shell.graph_view.camera = Camera {
            zoom: 1.,
            pan_x: 0.,
            pan_y: 0.,
            adjusted: true,
        };
        cx.notify();
    });
    let Some(node) = media_fixture(window, shell, (585., 300.), true, failed, cx).await else {
        return;
    };
    // 1. The resting card: seven tracks (five visible, overlay scrollbar),
    // the third file missing — a row inside the window, so the warning
    // reads without scrolling — and the first track selected.
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(shell, cx, node, MediaPhase::Stopped, Some(0), vec![2], None);
    });
    capture(cx, directory.join("card.png"));
    // 2. The playing card: the second track sounding — beat bars in its
    // vacated handle slot, its highlight, and the transport clock at 0:42
    // into a 3:05 track. The injected analysis dresses the console: the
    // generated cover in its tile, the artist line under the title and the
    // peak columns in the waveform, played back in the category tint.
    let analysis = media_fixture_analysis();
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Playing,
            Some(1),
            Vec::new(),
            Some((42_000, Some(185_000))),
        );
        inject_media_analysis(shell, cx, node, std::sync::Arc::clone(&analysis));
    });
    capture(cx, directory.join("card-playing.png"));
    // 2b. The seek preview: the same playing state with the pointer parked
    // over the waveform strip at ~70% — the hot layer's hover time cursor
    // and its bubble. Only a move is dispatched: with no audio session a
    // press would send a real seek request and fail the card.
    let seek_at = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            let wave = frame.window_rect(layout.wave);
            Some(point(
                px(f32::from(wave.origin.x) + f32::from(wave.size.width) * 0.7),
                px(f32::from(wave.center().y)),
            ))
        })
    });
    let Some(seek_at) = seek_at else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media seek shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: seek_at,
                pressed_button: None,
                ..Default::default()
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-seek.png"));
    // Park the pointer on blank canvas beside the card so the hover preview
    // leaks into no later shot.
    let parked = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let card = frame.window_rect(frame.nodes[index].card);
            Some(point(
                px(f32::from(card.origin.x) - 80.),
                px(f32::from(card.origin.y) - 80.),
            ))
        })
    });
    park_pointer(window, parked, cx);
    // 2c. The clear action's armed confirmation — the warning face that
    // asks before the list goes. Armed directly: a real press would also
    // select the card, and no second press follows to clear anything.
    shell.update(cx, |shell, cx| {
        let playlist = shell
            .state
            .read(cx)
            .snapshot
            .graph
            .node(node)
            .and_then(|entry| entry.media.as_ref())
            .and_then(|media| media.active())
            .map(|list| list.id);
        if let Some(playlist) = playlist {
            graph::arm_media_clear(shell, node, playlist, cx);
        }
    });
    capture(cx, directory.join("card-confirm.png"));
    // 3. An import scanning into an empty list: a second, track-less media
    // node takes the center while the filled one steps out of the shot.
    let Some(empty) = media_fixture(window, shell, (-1000., -1000.), false, failed, cx).await
    else {
        return;
    };
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_import(shell, cx, empty, 37);
        shell.graph_view.node_positions.insert(empty, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(node, (-1000., -1000.));
        cx.notify();
    });
    capture(cx, directory.join("card-importing.png"));
    // 4. A reorder drag in flight, traced through the production pointer
    // path — press the first row's handle, move to the boundary between the
    // third and fourth rows — so the vacated source slot, the ghost row and
    // the drop line are the gesture's own geometry and `insert_at` comes
    // from the same hit math a user's drag resolves.
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        shell.graph_view.node_positions.insert(node, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(empty, (-1000., -1000.));
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    let drag_points = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            let card = frame.world.nodes[index].media.as_ref()?;
            let press = frame
                .window_rect(layout.row(card.tracks.len(), 0, 0.).handle)
                .center();
            let list = frame.window_rect(layout.list);
            let boundary = list.top() + px(3. * crate::ui::theme::card::MEDIA_ROW_H * layout.scale);
            Some((press, point(list.center().x, boundary)))
        })
    });
    let Some((press_at, drop_at)) = drag_points else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media drag shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: press_at,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: drop_at,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-drag.png"));
    // The drag left the pointer over a row title: once the overlays reset,
    // park it — left there, its tooltip rides along into the menu shot.
    shell.update(cx, clear_media_overlays);
    park_pointer(window, parked, cx);
    // 5. An OS file drag hovering the card: the hot layer's drop ring. The
    // highlight cannot be seeded directly (`MediaDrop` is module-private),
    // so the shot dispatches the event the platform itself delivers on a
    // drag enter, with a neutral path that is never submitted.
    let hovered = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            Some(frame.window_rect(frame.nodes[index].card).center())
        })
    });
    let Some(hovered) = hovered else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no canvas frame for the media drop-target shot");
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::FileDrop(gpui_kit::FileDropEvent::Entered {
                position: hovered,
                paths: gpui_kit::ExternalPaths(
                    [std::path::PathBuf::from(
                        "C:/Music/Ambient Sketch No 4.flac",
                    )]
                    .into_iter()
                    .collect(),
                ),
            }),
            cx,
        );
    });
    capture(cx, directory.join("card-drop-target.png"));
    let _ = window.update(cx, |_, window, cx| {
        window.dispatch_event(PlatformInput::FileDrop(gpui_kit::FileDropEvent::Exited), cx);
    });
    // 6. The playlist chip's menu: three lists, the second active.
    shell.update(cx, |shell, cx| {
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::SetActivePlaylist { playlist: 1 },
                },
            ));
        });
    });
    settle(window, shell, None, failed, cx).await;
    let anchor = shell.read_with(cx, |shell, _| {
        shell.graph_view.canvas_frame.read().and_then(|frame| {
            let index = frame
                .world
                .nodes
                .iter()
                .position(|card| card.node_id == Some(node))?;
            let layout = frame.nodes[index].media.as_ref()?;
            Some(frame.window_rect(layout.playlist_chip))
        })
    });
    let Some(anchor) = anchor else {
        failed.store(true, std::sync::atomic::Ordering::Relaxed);
        eprintln!("Capture: no playlist chip in the canvas frame");
        return;
    };
    shell.update(cx, |shell, cx| {
        shell.graph_view.playlist_menu = Some(graph::PlaylistMenu { node, anchor });
        cx.notify();
    });
    capture(cx, directory.join("playlist-menu.png"));
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        shell.state.update(cx, |state, _| {
            state.dispatch(AppRequest::EditGraph(
                crate::service::GraphEdit::EditMedia {
                    node,
                    edit: crate::service::MediaEdit::SetActivePlaylist { playlist: 0 },
                },
            ));
        });
    });
    settle(window, shell, None, failed, cx).await;
    // 7. and 8. The inspector on the media node, sized so the media groups
    // and the playback buffer fit without scrolling; the second shot adds
    // the missing-files group.
    let inspector_viewport = cx.update(|cx| {
        let height = cx
            .displays()
            .iter()
            .map(|display| f32::from(display.bounds().size.height))
            .fold(900., f32::max)
            - 80.;
        size(px(1440.), px(height.clamp(900., 1180.)))
    });
    let _ = window.update(cx, |_, window, _| window.resize(inspector_viewport));
    shell.update(cx, |shell, cx| {
        // The filled node takes the center again, the empty import fixture
        // steps out: the shot reviews the inspector on a card the canvas
        // actually shows.
        shell.graph_view.node_positions.insert(node, (585., 300.));
        shell
            .graph_view
            .node_positions
            .insert(empty, (-1000., -1000.));
        shell.selection.nodes.insert(node);
        shell.selection.node = Some(node);
        shell.selection.route = None;
        shell.open_inspector();
        cx.notify();
    });
    settle(window, shell, None, failed, cx).await;
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Stopped,
            Some(0),
            Vec::new(),
            None,
        );
    });
    capture(cx, directory.join("inspector.png"));
    shell.update(cx, |shell, cx| {
        inject_media_card(
            shell,
            cx,
            node,
            MediaPhase::Stopped,
            Some(0),
            vec![2, 5],
            None,
        );
    });
    capture(cx, directory.join("inspector-missing.png"));
    shell.update(cx, |shell, cx| {
        clear_media_overlays(shell, cx);
    });
}

pub fn run_ui_capture() -> anyhow::Result<()> {
    let directory = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "docs/designs/screenshots/application".into());
    std::fs::create_dir_all(&directory)?;
    let meter_capture = std::env::var_os("MOIREN_CAPTURE_METERS").is_some();
    let live_cards = std::env::var_os("MOIREN_CAPTURE_GRAPH_LIVE").is_some();
    let media_capture = std::env::var_os("MOIREN_CAPTURE_MEDIA").is_some();
    let recovery_capture =
        cfg!(windows) && std::env::var_os("MOIREN_CAPTURE_AUDIO_RECOVERY").is_some();
    #[cfg(feature = "ui-profiler")]
    if meter_capture {
        profiler::set_trace_enabled(true);
    }
    // Capture presentation without starting hardware or changing its format,
    // and without the desk: the catalog is the fixture above.
    #[cfg(windows)]
    let service = if meter_capture || live_cards {
        meter_service(live_cards)?
    } else {
        ServiceRuntime::spawn_with_driver(
            crate::service::ManagedDriver::windows()
                .with_catalog(std::sync::Arc::new(CaptureCatalog)),
        )?
    };
    #[cfg(not(windows))]
    let service = if meter_capture || live_cards {
        meter_service(live_cards)?
    } else {
        ServiceRuntime::spawn()?
    };
    let handle = service.handle();
    let initial = crate::ui::state::initial_snapshot(&handle)?;
    let preferences = if recovery_capture {
        let mut preferences = crate::project::AppPreferences::default();
        for (stream, period) in [
            (&mut preferences.audio.input, 64),
            (&mut preferences.audio.output, 128),
        ] {
            stream.mode = moiren_engine::node::DeviceMode::Exclusive;
            stream.sample_rate = Some(96_000);
            stream.buffer_frames = Some(period);
        }
        preferences
    } else {
        crate::project::load_preferences().unwrap_or_default()
    };
    let mut owned = OwnedService(Some(service));
    let failed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let capture_failure = failed.clone();
    gpui_kit::application()
        .with_assets(ActionAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            register_fonts(cx).expect("embedded font");
            let state = cx.new(|_| UiState::new(handle.clone(), initial));
            // Match production startup so persisted intent and service state
            // agree in captures without writing the user's preferences.
            state.update(cx, |s, _| {
                if !meter_capture && !live_cards { s.restore_preferences(&preferences); }
            });
            let displays = cx.displays();
            for display in &displays {
                eprintln!("Capture display {:?}: {:?}", display.id(), display.bounds());
            }
            let primary = std::env::var_os("MOIREN_CAPTURE_PRIMARY").is_some();
            let display = meter_capture.then(|| displays.iter().find(|display| {
                (display.bounds().origin.x >= px(0.)) == primary
            }).cloned()).flatten();
            let bounds = display.as_ref().map(|display| {
                let bounds = display.bounds();
                WindowBounds::Windowed(Bounds::new(
                    bounds.origin + point((bounds.size.width - px(1440.)) / 2., (bounds.size.height - px(900.)) / 2.),
                    size(px(1440.), px(900.)),
                ))
            }).unwrap_or_else(|| WindowBounds::centered(size(px(1440.), px(900.)), cx));
            let (window, shell) = gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(bounds),
                    display_id: display.map(|display| display.id()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Moiren · UI capture".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                |window, cx| cx.new(|cx| {
                    let mut shell = StudioShell::new(state, window, cx, None);
                    // Capture runs must not touch the developer's real files.
                    shell.autosave.path = None;
                    shell.preferences.path = None;
                    shell
                }),
            )
            .expect("capture window");
            shell.update(cx, |s, cx| s.spawn_poll(cx));
            cx.spawn(async move |cx| {
                // Shared screenshot block: draw the current frame, save it, and
                // flag the run as failed without aborting the remaining pages.
                let capture = |cx: &mut AsyncApp, path: std::path::PathBuf| {
                    let result = window.update(cx, |_, window, cx| -> anyhow::Result<()> {
                        window.draw(cx).clear(cx);
                        window.render_to_image()?.save(&path)?;
                        Ok(())
                    });
                    if !matches!(result, Ok(Ok(()))) {
                        capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    eprintln!("Capture {}: {result:?}", path.display());
                };
                #[cfg(windows)]
                if std::env::var_os("MOIREN_CAPTURE_VIRTUAL_INPUTS").is_some() {
                    await_catalog(&shell, &capture_failure, cx).await;
                    shell.update(cx, |shell, cx| {
                        shell.chrome.inspector_open = false;
                        shell.chrome.sidebar_open = false;
                        shell.set_page(Page::Graph, cx);
                    });
                    for (name, width, height) in [("comfortable", 1440., 900.), ("compact", 1024., 720.)] {
                        let viewport = size(px(width), px(height));
                        let _ = window.update(cx, |_, window, _| window.resize(viewport));
                        settle(window, &shell, Some(viewport), &capture_failure, cx).await;
                        let fixture = shell.read_with(cx, |shell, cx| {
                            virtual_inputs::snapshot(shell.state.read(cx).snapshot.as_ref().clone(), true)
                        });
                        match fixture {
                            Ok(fixture) => {
                                shell.update(cx, |shell, cx| {
                                    shell.state.update(cx, |state, _| state.snapshot = std::sync::Arc::new(fixture));
                                    shell.graph_view.camera = crate::ui::pages::Camera::default();
                                    cx.notify();
                                });
                                capture(cx, directory.join(format!("graph-virtual-inputs-{name}.png")));
                            }
                            Err(error) => {
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("Capture: virtual inputs: {error:#}");
                            }
                        }
                    }
                    cx.update(|cx| cx.quit());
                    return;
                }
                if let Ok(cards) = std::env::var("MOIREN_CAPTURE_GRAPH_CARDS") {
                    use moiren_core::graph::NodeKind;

                    #[cfg(windows)]
                    if !live_cards { await_catalog(&shell, &capture_failure, cx).await; }
                    if live_cards {
                        let deadline = Instant::now() + WAIT_DEADLINE;
                        loop {
                            let running = shell.update(cx, |shell, cx| {
                                shell.state.read(cx).snapshot.phase == crate::service::SessionPhase::Running
                            });
                            if running { break; }
                            if Instant::now() >= deadline {
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("Capture: the graph fixture did not start");
                                cx.update(|cx| cx.quit());
                                return;
                            }
                            cx.background_executor().timer(PROBE_INTERVAL).await;
                        }
                    }
                    let zoom = std::env::var("MOIREN_CAPTURE_GRAPH_ZOOM").ok()
                        .and_then(|value| value.parse::<f32>().ok())
                        .filter(|zoom| zoom.is_finite() && (0.1..=2.).contains(zoom)).unwrap_or(1.);
                    let show_inspector = std::env::var_os("MOIREN_CAPTURE_GRAPH_INSPECTOR").is_some();
                    if std::env::var_os("MOIREN_CAPTURE_GRAPH_COMPACT").is_some() {
                        let viewport = size(px(1024.), px(720.));
                        let _ = window.update(cx, |_, window, _| window.resize(viewport));
                        // Entering compact mode collapses the inspector once. Wait
                        // for that render before explicitly reopening the fixture.
                        let deadline = Instant::now() + WAIT_DEADLINE;
                        while !window.update(cx, |_, window, cx| {
                            window.refresh();
                            window.draw(cx).clear(cx);
                            fits(window.viewport_size(), viewport) && shell.read(cx).chrome.compact
                        }).unwrap_or(false) {
                            if Instant::now() >= deadline {
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("Capture: compact graph viewport not applied");
                                break;
                            }
                            cx.background_executor().timer(PROBE_INTERVAL).await;
                        }
                    }
                    for requested in cards.split(',') {
                        let kind = match requested {
                            "Source" => NodeKind::Source,
                            "Sink" => NodeKind::Sink,
                            "Gain" => NodeKind::Gain,
                            "Pan" => NodeKind::Pan,
                            "Delay" => NodeKind::Delay,
                            "Bus" => NodeKind::Bus,
                            "Compressor" => NodeKind::Compressor,
                            "Gate" => NodeKind::Gate,
                            "Ducker" => NodeKind::Ducker,
                            "Expander" => NodeKind::Expander,
                            "Limiter" => NodeKind::Limiter,
                            "Eq" => NodeKind::Eq,
                            "ChannelMapper" => NodeKind::ChannelMapper,
                            "Recorder" => NodeKind::Recorder,
                            "Meter" => NodeKind::Meter,
                            "SpectrumAnalyzer" => NodeKind::SpectrumAnalyzer,
                            "ChannelSplitter" => NodeKind::ChannelSplitter,
                            "MediaPlaylist" => NodeKind::MediaPlaylist,
                            "Plugin" => NodeKind::Plugin,
                            _ => {
                                eprintln!("Unknown graph card: {requested}");
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                break;
                            }
                        };
                        if matches!(kind, NodeKind::Ducker | NodeKind::Expander | NodeKind::Eq | NodeKind::Compressor | NodeKind::Gate | NodeKind::Limiter) && show_inspector {
                            shell.update(cx, |shell, cx| {
                                use crate::ui::inspector::InspectorSection::ChannelStrip;
                                shell.inspector.update(cx, |inspector, _| {
                                    if inspector.section_open(ChannelStrip) {
                                        inspector.toggle_section(ChannelStrip);
                                    }
                                });
                            });
                        }
                        if !live_cards {
                        shell.update(cx, |shell, cx| {
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                                    kind,
                                    channels: 2,
                                }));
                            });
                        });
                        settle(window, &shell, None, &capture_failure, cx).await;
                            if kind == NodeKind::Eq {
                                shell.update(cx, |shell, cx| shell.state.update(cx, |state, _| {
                                    let Some(node) = state.snapshot.graph.graph.nodes().iter().rev().find(|node| node.kind() == kind).map(|node| node.id()) else { return; };
                                    state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::SetBuiltin {
                                        node,
                                        state: crate::service::BuiltinState::Eq(capture_eq()),
                                    }));
                                }));
                            }
                            if kind == NodeKind::Bus {
                                shell.update(cx, |shell, cx| shell.state.update(cx, |state, _| {
                                    if let Some(node) = state.snapshot.graph.graph.nodes().iter().rev().find(|node| node.kind() == kind) {
                                        let bus = node.id();
                                        let sources: Vec<_> = state.snapshot.graph.graph.nodes().iter()
                                            .filter(|node| node.id() != bus)
                                            .filter_map(|node| node.outputs().first().map(|port| port.id()))
                                            .take(3).collect();
                                        for source in sources {
                                            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::ConnectBusInput { source, bus }));
                                        }
                                    }
                                }));
                                settle(window, &shell, None, &capture_failure, cx).await;
                            }
                        }
                        shell.update(cx, |shell, cx| {
                            shell.set_page(Page::Graph, cx);
                            shell.chrome.sidebar_open = false;
                            shell.chrome.inspector_open = false;
                            shell.selection.node = None;
                            shell.selection.route = None;
                            shell.graph_view.camera = Camera {
                                zoom,
                                pan_x: 0.,
                                pan_y: 0.,
                                adjusted: true,
                            };
                            let expanded = std::env::var_os("MOIREN_CAPTURE_GRAPH_WIDE_EQ").is_some();
                            if expanded {
                                shell.state.update(cx, |state,_| state.node_spectra.set_options(crate::ui::monitoring::SpectrumViewOptions {
                                    smoothing:crate::ui::monitoring::SpectrumSmoothing::Light,
                                    peak_hold:crate::ui::monitoring::SpectrumPeakHold::On,
                                }));
                            }
                            let graph = &shell.state.read(cx).snapshot.graph.graph;
                            let comparison_gain = if kind == NodeKind::Bus {
                                graph.nodes().iter().find(|node| node.kind() == NodeKind::Gain)
                                    .map(|node| node.id())
                            } else {
                                None
                            };
                            let mut found = false;
                            let mut expand_eq = None;
                            for node in graph.nodes().iter().rev() {
                                let focused = !found && node.kind() == kind;
                                found |= focused;
                                if focused && show_inspector {
                                    shell.selection.node = Some(node.id());
                                    shell.chrome.inspector_open = true;
                                    if expanded && kind == NodeKind::Eq { expand_eq = Some(node.id()); }
                                }
                                let position = if focused {
                                    let x = if comparison_gain.is_some() { 540. } else { 160. };
                                    (x / zoom, 132. / zoom)
                                } else if Some(node.id()) == comparison_gain {
                                    (160. / zoom, 132. / zoom)
                                } else {
                                    (-1000. / zoom, -1000. / zoom)
                                };
                                shell.graph_view.node_positions.insert(node.id(), position);
                            }
                            if let Some(id) = expand_eq { shell.inspector.update(cx, |inspector, _| inspector.dials.eq_expanded = Some(id)); }
                            if !found {
                                eprintln!("Graph card did not appear: {requested}");
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                            cx.notify();
                        });
                        if live_cards {
                            // Audio never goes idle. Require stable panel geometry as well
                            // as the current observation, not identical meter pixels.
                            let deadline = Instant::now() + WAIT_DEADLINE;
                            let mut bounds = None;
                            let mut steady_since = Instant::now();
                            let quiet = std::env::var_os("MOIREN_CAPTURE_GRAPH_QUIET").is_some();
                            loop {
                                let confirmed = shell.update(cx, |shell, cx| {
                                    let current = shell.graph_view.canvas_frame.read().map(|frame| frame.bounds);
                                    if bounds != current {
                                        bounds = current;
                                        steady_since = Instant::now();
                                    }
                                    if bounds.is_none() || steady_since.elapsed() < REST_WINDOW { return false; }
                                    let state = shell.state.read(cx);
                                    state.snapshot.graph.graph.nodes().iter().filter(|node| node.kind() == kind).any(|node| {
                                        if matches!(kind, NodeKind::Compressor | NodeKind::Gate | NodeKind::Ducker | NodeKind::Expander | NodeKind::Limiter) {
                                            state.node_reductions.point(node.id()).is_some()
                                                && state.node_reductions.reading_db(node.id()).is_some_and(|db| db > 0. || quiet)
                                                && (kind != NodeKind::Ducker || !show_inspector || state.detector_levels.amplitude(node.id()).is_some())
                                        } else if kind == NodeKind::SpectrumAnalyzer || (kind == NodeKind::Eq && show_inspector) {
                                            state.node_spectra.curve(node.id()).is_some_and(|curve| curve.points.iter().any(|db| *db > crate::ui::monitoring::SPECTRUM_FLOOR_DB))
                                        } else { state.node_meters.levels(node.id()).is_some() }
                                    })
                                });
                                if confirmed { break; }
                                if Instant::now() >= deadline {
                                    capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                    eprintln!("Capture: no live observation for {requested}");
                                    break;
                                }
                                cx.background_executor().timer(PROBE_INTERVAL).await;
                            }
                        } else {
                            settle(window, &shell, None, &capture_failure, cx).await;
                        }

                        if live_cards && kind == NodeKind::Ducker && show_inspector {
                            // Live meters never settle. Wait for the cached inspector to
                            // sample after both readings arrived, not for an idle window.
                            let ready = Instant::now();
                            while !shell.update(cx, |shell, cx| shell.inspector.read(cx).observation_sampled
                                .is_some_and(|(id, at)| Some(id) == shell.selection.node && at >= ready)) {
                                if ready.elapsed() >= WAIT_DEADLINE {
                                    eprintln!("Capture: no fresh Ducker inspector sample");
                                    capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                    break;
                                }
                                cx.background_executor().timer(PROBE_INTERVAL).await;
                            }
                        }
                        capture(cx, directory.join(format!("card-{requested}.png")));
                    }
                    cx.update(|cx| cx.quit());
                    return;
                }
                if let Ok(mode) = std::env::var("MOIREN_CAPTURE_GRAPH_SIDECHAIN") {
                    use moiren_core::graph::NodeKind;

                    if mode != "free" && mode != "wired" {
                        eprintln!("Unknown sidechain capture mode: {mode}");
                        capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    // A static candidate-graph scene: the dynamics nodes'
                    // sidechain ports need no audio, and the live meter
                    // fixture's graph is no base for it (it carries its own
                    // processors, two of them under one slot below).
                    if live_cards {
                        eprintln!("The sidechain capture is a static scene; it takes no live fixture");
                        capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    #[cfg(windows)]
                    await_catalog(&shell, &capture_failure, cx).await;
                    let zoom = std::env::var("MOIREN_CAPTURE_GRAPH_ZOOM").ok()
                        .and_then(|value| value.parse::<f32>().ok())
                        .filter(|zoom| zoom.is_finite() && (0.1..=2.).contains(zoom)).unwrap_or(1.);
                    if std::env::var_os("MOIREN_CAPTURE_GRAPH_COMPACT").is_some() {
                        let _ = window.update(cx, |_, window, _| window.resize(size(px(1024.), px(720.))));
                    }
                    for kind in [NodeKind::Compressor, NodeKind::Gate, NodeKind::Limiter] {
                        shell.update(cx, |shell, cx| {
                            shell.state.update(cx, |state, _| {
                                state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                                    kind,
                                    channels: 2,
                                }));
                            });
                        });
                        settle(window, &shell, None, &capture_failure, cx).await;
                    }
                    if mode == "wired" {
                        // Fan the Source's output into the Compressor's main
                        // and sidechain inputs (outputs may fan out), and
                        // feed the Gate's sidechain from the Compressor: its
                        // Sends list is short enough to show the sidechain
                        // mark, and the Gate's Inputs row then stands on a
                        // sidechain edge alone. The port ids come out as
                        // values first so no graph borrow crosses the
                        // dispatch below.
                        let ports = shell.update(cx, |shell, cx| {
                            let state = shell.state.read(cx);
                            let graph = &state.snapshot.graph.graph;
                            let by_kind = |kind| {
                                graph.nodes().iter().find(|node| node.kind() == kind).map(|node| node.id())
                            };
                            by_kind(NodeKind::Source)
                                .zip(by_kind(NodeKind::Compressor))
                                .zip(by_kind(NodeKind::Gate))
                                .and_then(|((source, compressor), gate)| {
                                    let output = |node: moiren_core::graph::NodeId| {
                                        graph.get_node(node).ok().map(|node| node.outputs()[0].id())
                                    };
                                    let input = |node: moiren_core::graph::NodeId, index: usize| {
                                        graph.get_node(node).ok().map(|node| node.inputs()[index].id())
                                    };
                                    Some((
                                        output(source)?,
                                        input(compressor, 0)?,
                                        input(compressor, 1)?,
                                        output(compressor)?,
                                        input(gate, 1)?,
                                    ))
                                })
                        });
                        match ports {
                            Some((source_out, main, sidechain, compressor_out, gate_sidechain)) => {
                                shell.update(cx, |shell, cx| {
                                    shell.state.update(cx, |state, _| {
                                        for (source, destination) in [
                                            (source_out, main),
                                            (source_out, sidechain),
                                            (compressor_out, gate_sidechain),
                                        ] {
                                            state.dispatch(AppRequest::EditGraph(
                                                crate::service::GraphEdit::Connect {
                                                    source,
                                                    destination,
                                                },
                                            ));
                                        }
                                    });
                                })
                            }
                            None => {
                                capture_failure.store(true, std::sync::atomic::Ordering::Relaxed);
                                eprintln!("Capture: the sidechain fixture lacks its nodes");
                            }
                        }
                        settle(window, &shell, None, &capture_failure, cx).await;
                    }
                    shell.update(cx, |shell, cx| {
                        shell.set_page(Page::Graph, cx);
                        shell.chrome.sidebar_open = false;
                        shell.chrome.inspector_open = false;
                        shell.selection.node = None;
                        shell.selection.route = None;
                        shell.graph_view.camera = Camera {
                            zoom,
                            pan_x: 0.,
                            pan_y: 0.,
                            adjusted: true,
                        };
                        // The default session's row with the dynamics row
                        // below it; strays park off-canvas.
                        let slots = [
                            (NodeKind::Source, 150., 110.),
                            (NodeKind::Gain, 470., 110.),
                            (NodeKind::Pan, 790., 110.),
                            (NodeKind::Sink, 1110., 110.),
                            (NodeKind::Compressor, 150., 390.),
                            (NodeKind::Gate, 470., 390.),
                            (NodeKind::Limiter, 790., 390.),
                        ];
                        let graph = &shell.state.read(cx).snapshot.graph.graph;
                        for node in graph.nodes().iter() {
                            let position = slots
                                .iter()
                                .find(|&(kind, ..)| *kind == node.kind())
                                .map_or((-1000. / zoom, -1000. / zoom), |&(_, x, y)| (x / zoom, y / zoom));
                            shell.graph_view.node_positions.insert(node.id(), position);
                        }
                        cx.notify();
                    });
                    settle(window, &shell, None, &capture_failure, cx).await;
                    capture(cx, directory.join(format!("graph-sidechain-{mode}.png")));
                    // The same fixture through the other graph views, for
                    // the sidechain labels they already render.
                    shell.update(cx, |s, cx| s.set_page(Page::Matrix, cx));
                    settle(window, &shell, None, &capture_failure, cx).await;
                    capture(cx, directory.join(format!("matrix-sidechain-{mode}.png")));
                    shell.update(cx, |s, cx| s.set_page(Page::Mixer, cx));
                    settle(window, &shell, None, &capture_failure, cx).await;
                    capture(cx, directory.join(format!("mixer-sidechain-{mode}.png")));
                    cx.update(|cx| cx.quit());
                    return;
                }
                if media_capture {
                    media_scenes(window, &shell, &directory, &capture_failure, &capture, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                if meter_capture {
                    // Let startup settle before the steady-state cadence is measured.
                    cx.background_executor()
                        .timer(Duration::from_millis(1200))
                        .await;
                    // `MOIREN_CAPTURE_DRAG` traces a live fader gesture instead of
                    // the steady state: `pan` sweeps it with touchpad pixel scrolls,
                    // `inspector` drags with the inspector open on the dragged strip,
                    // any other value drags with the inspector closed.
                    let (sweep, inspector, label, suffix) =
                        match std::env::var("MOIREN_CAPTURE_DRAG").ok().as_deref() {
                            None => (None, false, "Steady", ""),
                            Some("pan") => (Some(Sweep::Pan), false, "Pan", "-pan"),
                            Some("inspector") => {
                                (Some(Sweep::Drag), true, "Drag", "-drag-inspector")
                            }
                            Some(_) => (Some(Sweep::Drag), false, "Drag", "-drag"),
                        };
                    for (name, width, height) in [("comfortable", 1440., 900.), ("compact", 1024., 720.)] {
                        window.update(cx, |_, window, _| window.resize(size(px(width), px(height)))).unwrap();
                        cx.background_executor().timer(Duration::from_millis(200)).await;
                        shell.update(cx, |shell, cx| {
                            shell.set_page(Page::Mixer, cx);
                            shell.chrome.inspector_open = false;
                            if inspector {
                                shell.selection.node = shell.mixer.presentation.order.first().copied();
                                shell.open_inspector();
                            }
                            cx.notify();
                        });
                        // Exclude resize and inspector spring settling from steady-state
                        // cadence. Keep the historical three-second default reproducible.
                        cx.background_executor().timer(Duration::from_secs(1)).await;
                        #[cfg(feature = "ui-profiler")]
                        let mut frames = cx.update(|cx| performance::PlatformTrace::new(cx, window.window_id()));
                        let before = shell.read_with(cx, |shell, cx| {
                            let mut trace = shell.trace.borrow_mut();
                            trace.start_sample();
                            (trace.strip_renders, trace.meter_paints, trace.inspector_renders,
                                shell.state.read(cx).snapshot.graph.candidate_revision)
                        });
                        let seconds = std::env::var("MOIREN_CAPTURE_SECONDS").ok()
                            .and_then(|value| value.parse::<u64>().ok()).unwrap_or(3).clamp(1, 60);
                        if let Some(sweep) = sweep {
                            let press = shell.read_with(cx, fader_press);
                            let until = std::time::Instant::now() + Duration::from_secs(seconds);
                            match press {
                                Some(press) => {
                                    // Inactive windows throttle frame callbacks to
                                    // ~30 fps; the sweep must run at display rate.
                                    let _ = cx.update_window(window, |_, window, cx| {
                                        window.activate_window();
                                        sweep_fader(window, press, sweep, until, cx)
                                    });
                                }
                                None => capture_failure.store(true, std::sync::atomic::Ordering::Relaxed),
                            }
                        }
                        for _ in 0..seconds * 4 {
                            cx.background_executor().timer(Duration::from_millis(250)).await;
                            // Drain the bounded journal regularly; serialize only after
                            // measurement so JSON work cannot masquerade as render cost.
                            #[cfg(feature = "ui-profiler")]
                            frames.collect();
                        }
                        #[cfg(feature = "ui-profiler")]
                        frames.write(&directory.join(format!("platform-{name}{suffix}.json"))).unwrap();
                        shell.read_with(cx, |shell, cx| {
                            let trace = shell.trace.borrow();
                            let revisions = shell.state.read(cx).snapshot.graph.candidate_revision - before.3;
                            eprintln!("{label} {name}: strip renders={}, inspector renders={}, meter paints={}, revisions={revisions}",
                                trace.strip_renders - before.0, trace.inspector_renders - before.2,
                                trace.meter_paints - before.1);
                            trace.write(&directory.join(format!("meter-{name}{suffix}.json"))).unwrap();
                        });
                        capture(cx, directory.join(format!("mixer-{name}{suffix}.png")));
                    }
                    shell.update(cx, |shell, cx| {
                        let state = shell.state.read(cx);
                        let snapshot = &state.snapshot;
                        eprintln!("Native capture: phase={:?}, live={}, visible={}, nodes={}", snapshot.phase,
                            snapshot.graph.nodes.iter().filter(|node| state.node_meters.channel_levels(node.id).is_some()).count(),
                            shell.metering.node_meter_points.borrow().len(), snapshot.graph.nodes.len());
                    });
                    if std::env::var_os("MOIREN_CAPTURE_STATES").is_some() {
                        mixer_states::capture(window, &shell, &directory, &capture, cx)
                            .await.expect("Mixer state captures");
                    }
                    if std::env::var_os("MOIREN_CAPTURE_ECHO").is_some() {
                        echo_probe(&shell, cx).await;
                    }
                    if std::env::var_os("MOIREN_CAPTURE_STATUS").is_some() {
                        status_panels(window, &shell, &directory, &capture, cx).await;
                    }
                    cx.update(|cx| cx.quit());
                    return;
                }
                // The core driver off Windows publishes no catalog to wait for.
                #[cfg(windows)]
                await_catalog(&shell, &capture_failure, cx).await;
                for (name, width, height) in
                    [("comfortable", 1440., 900.), ("compact", 1024., 720.)]
                {
                    let viewport = size(px(width), px(height));
                    let _ = window.update(cx, |_, window, _| window.resize(viewport));
                    settle(window, &shell, Some(viewport), &capture_failure, cx).await;
                    for page in [Page::Graph, Page::Mixer, Page::Matrix, Page::Devices] {
                        shell.update(cx, |s, cx| {
                            s.chrome.density = if name == "compact" {
                                Density::Compact
                            } else {
                                Density::Comfortable
                            };
                            s.set_page(page, cx);
                        });
                        settle(window, &shell, None, &capture_failure, cx).await;
                        if page == Page::Mixer {
                            shell.update(cx, |shell, cx| {
                                let state = shell.state.read(cx);
                                let snapshot = &state.snapshot;
                                let live = snapshot
                                    .graph
                                    .nodes
                                    .iter()
                                    .filter(|node| state.node_meters.levels(node.id).is_some())
                                    .count();
                                eprintln!(
                                    "Native mixer meters: {live}/{} live, {} visible, {} topics, phase {:?}",
                                    snapshot.graph.nodes.len(),
                                    shell.metering.node_meter_points.borrow().len(),
                                    snapshot.signal_topics.node_levels.len(),
                                    snapshot.phase,
                                );
                            });
                        }
                        capture(
                            cx,
                            directory.join(format!(
                                "{name}-{}.png",
                                page.title().to_lowercase()
                            )),
                        );
                    }
                    // Inspect a real catalog row without binding resources or
                    // submitting any audio request. The override stays a draft.
                    shell.update(cx, |s, cx| {
                        let id = s.state.read(cx).snapshot.catalog.outputs.first()
                            .map(|row| row.endpoint_id.clone());
                        if let Some(id) = id {
                            s.inspect_device(id.clone(), cx);
                            settings::device_stream_mut(&mut s.settings.editor.device.audio, settings::Direction::Output, &id);
                        }
                    });
                    settle(window, &shell, None, &capture_failure, cx).await;
                    capture(cx, directory.join(format!("{name}-device-override.png")));
                    // Each devices tab is its own surface — list composition,
                    // the virtual-device creation panel, the clock overview,
                    // and every empty state — so one shot per tab keeps a
                    // devices-page change reviewable without driving a real
                    // pointer. The Outputs tab is the `{name}-devices` shot.
                    for (tab_name, tab) in [
                        (
                            "devices-inputs",
                            crate::ui::pages::devices::DeviceTab::Inputs,
                        ),
                        (
                            "devices-exports",
                            crate::ui::pages::devices::DeviceTab::Exports,
                        ),
                        (
                            "devices-clock",
                            crate::ui::pages::devices::DeviceTab::Clock,
                        ),
                    ] {
                        shell.update(cx, |s, cx| {
                            s.devices.device_tab = tab;
                            s.devices.selected_device = None;
                            cx.notify();
                        });
                        settle(window, &shell, None, &capture_failure, cx).await;
                        capture(cx, directory.join(format!("{name}-{tab_name}.png")));
                    }
                    shell.update(cx, |s, cx| {
                        s.devices.device_tab =
                            crate::ui::pages::devices::DeviceTab::Outputs;
                        cx.notify();
                    });
                    let _ = window.update(cx, |_, window, cx| {
                        shell.update(cx, |s, cx| {
                            s.set_page(Page::Graph, cx);
                            s.open_settings(window, cx);
                        });
                    });
                    for (suffix, section) in [
                        ("settings", settings::Section::Audio),
                        ("settings-interface", settings::Section::Interface),
                        ("settings-plugins", settings::Section::Plugins),
                        ("settings-diagnostics", settings::Section::Diagnostics),
                    ] {
                        shell.update(cx, |s, cx| {
                            s.settings.editor.section = section;
                            cx.notify();
                        });
                        settle(window, &shell, None, &capture_failure, cx).await;
                        capture(cx, directory.join(format!("{name}-{suffix}.png")));
                    }
                    #[cfg(windows)]
                    if recovery_capture {
                        let previous = shell.update(cx, |s, cx| {
                            s.settings.editor.section = settings::Section::Audio;
                            let previous = s.state.read(cx).snapshot.clone();
                            let failed = audio_recovery_fixture(&previous);
                            s.state.update(cx, |state, _| state.snapshot = std::sync::Arc::new(failed));
                            cx.notify();
                            previous
                        });
                        capture(cx, directory.join(format!("{name}-audio-recovery.png")));
                        shell.update(cx, |s, cx| {
                            s.state.update(cx, |state, _| state.snapshot = previous);
                            cx.notify();
                        });
                    }
                }
                // `MOIREN_CAPTURE_STATUS` opens each status bar panel for a
                // dedicated shot, so the hover surfaces are reviewable
                // without driving a real pointer (the mixer state captures'
                // precedent: the harness seeds the same shell state the
                // interaction would produce).
                if std::env::var_os("MOIREN_CAPTURE_STATUS").is_some() {
                    status_panels(window, &shell, &directory, &capture, cx).await;
                }
                shell.update(cx, |shell, cx| {
                    shell.set_page(Page::Graph, cx);
                    shell.chrome.sidebar_open = false;
                    shell.chrome.inspector_open = false;
                    let order = shell
                        .state
                        .read(cx)
                        .snapshot
                        .graph
                        .graph
                        .topological_order()
                        .unwrap();
                    for (index, id) in order.iter().enumerate() {
                        let position = match index {
                            0 => (30., 175.),
                            1 => (290., 575.),
                            2 => (480., 35.),
                            _ => (810. + index.saturating_sub(3) as f32 * 250., 175.),
                        };
                        shell.graph_view.node_positions.insert(*id, position);
                    }
                    cx.notify();
                });
                for (name, zoom) in [
                    ("graph-fit", None),
                    ("graph-quarter", Some(0.25)),
                    ("graph-fractional", Some(0.89)),
                    ("graph-native-size", Some(1.)),
                    ("graph-double", Some(2.)),
                ] {
                    shell.update(cx, |shell, cx| {
                        shell.graph_view.camera = match zoom {
                            Some(zoom) => Camera {
                                pan_x: 24.,
                                pan_y: 64.,
                                zoom,
                                adjusted: true,
                            },
                            None => Camera::default(),
                        };
                        cx.notify();
                    });
                    settle(window, &shell, None, &capture_failure, cx).await;
                    capture(cx, directory.join(format!("{name}.png")));
                }
                // Card states speak through the outline alone, and the fault
                // tooltip follows the hovered card (design 18 B1): fault the
                // first card the way the service would and hover it. No
                // await before the capture — the control-side poll would
                // put the service's own snapshot back — and `capture`
                // draws synchronously, so the rebuilt panel shows the fault
                // outline and the meter frame the tooltip in that draw.
                shell.update(cx, |shell, cx| {
                    shell.graph_view.camera = Camera {
                        pan_x: 24.,
                        pan_y: 64.,
                        zoom: 1.,
                        adjusted: true,
                    };
                    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
                    let id = snapshot.graph.graph.topological_order().unwrap()[0];
                    std::sync::Arc::make_mut(&mut snapshot.graph).faults.push(
                        crate::service::GraphFault {
                            subject: crate::service::GraphSubject::Node(id),
                            cause: "Output endpoint unavailable".into(),
                            hint: Some("Choose another output".into()),
                        },
                    );
                    shell
                        .state
                        .update(cx, |state, _| state.snapshot = std::sync::Arc::new(snapshot));
                    shell.graph_view.hovered_node = Some(id);
                    cx.notify();
                });
                capture(cx, directory.join("graph-fault-tooltip.png"));
                shell.update(cx, |shell, cx| {
                    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
                    std::sync::Arc::make_mut(&mut snapshot.graph).faults.clear();
                    shell
                        .state
                        .update(cx, |state, _| state.snapshot = std::sync::Arc::new(snapshot));
                    shell.graph_view.hovered_node = None;
                    cx.notify();
                });
                // The output card's binding chip hangs its endpoint menu off
                // the chip rect the last canvas prepaint published.
                shell.update(cx, |shell, cx| {
                    let sink = shell
                        .state
                        .read(cx)
                        .snapshot
                        .graph
                        .graph
                        .nodes()
                        .iter()
                        .find(|node| node.kind() == moiren_core::graph::NodeKind::Sink)
                        .map(|node| node.id());
                    let anchor = shell.graph_view.canvas_frame.read().and_then(|frame| {
                        let index = frame
                            .world
                            .nodes
                            .iter()
                            .position(|node| node.node_id.is_some() && node.node_id == sink)?;
                        let chip = frame.nodes[index].chip.as_ref()?;
                        Some(frame.window_rect(chip.bounds))
                    });
                    if let (Some(node), Some(anchor)) = (sink, anchor) {
                        shell.graph_view.binding_menu = Some(graph::BindingMenu { node, anchor });
                        cx.notify();
                    }
                });
                capture(cx, directory.join("graph-binding-menu.png"));
                shell.update(cx, |shell, cx| {
                    shell.graph_view.binding_menu = None;
                    cx.notify();
                });
                // The spectrum analyzer's live body (design 18 B3): put an
                // analyzer on the canvas and hand it a curve the way a
                // relayed window would — synchronously, so the rebuilt
                // panel and the meter frame both paint it in this draw.
                let analyzer = shell.update(cx, |shell, cx| {
                    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
                    let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
                    let id = graph
                        .graph
                        .create_node(moiren_core::graph::NodeKind::SpectrumAnalyzer, 2)
                        .expect("analyzer card");
                    graph.nodes.push(crate::service::GraphNodeState {
                        id,
                        label: "Spectrum analyzer".into(),
                        gain: 1.,
                        pan: 0.,
                        mono: false,
                        swap: false,
                        mixer: Default::default(),
                        compressor: Default::default(),
                        builtin: crate::service::BuiltinState::SpectrumAnalyzer(
                            Default::default(),
                        ),
                        source: None,
                        output_endpoint_id: None,
                        plugin: None,
                        tint: None,
                        media: None,
                    });
                    shell.graph_view.node_positions.insert(id, (420., 230.));
                    let curve = demo_spectrum_curve();
                    shell.state.update(cx, |state, _| {
                        state.snapshot = std::sync::Arc::new(snapshot);
                        state.node_spectra.inject_curve(id, &curve);
                    });
                    cx.notify();
                    id
                });
                capture(cx, directory.join("graph-spectrum.png"));
                shell.update(cx, |shell, cx| {
                    let mut snapshot = (*shell.state.read(cx).snapshot).clone();
                    let graph = std::sync::Arc::make_mut(&mut snapshot.graph);
                    let _ = graph.graph.remove_node(analyzer);
                    graph.nodes.retain(|node| node.id != analyzer);
                    shell.graph_view.node_positions.remove(&analyzer);
                    shell
                        .state
                        .update(cx, |state, _| state.snapshot = std::sync::Arc::new(snapshot));
                    cx.notify();
                });
                let viewport = size(px(1440.), px(900.));
                let _ = window.update(cx, |_, window, _| window.resize(viewport));
                for (name, page) in [
                    ("node-inspector", Page::Graph),
                    ("mixer-inspector", Page::Mixer),
                    ("connection-inspector", Page::Graph),
                ] {
                    shell.update(cx, |shell, cx| {
                        shell.set_page(page, cx);
                        shell.graph_view.camera = crate::ui::pages::Camera::default();
                        shell.chrome.sidebar_open = page == Page::Graph;
                        shell.chrome.inspector_open = true;
                        let gain = shell
                            .state
                            .read(cx)
                            .snapshot
                            .graph
                            .graph
                            .nodes()
                            .iter()
                            .find(|node| node.kind() == moiren_core::graph::NodeKind::Gain)
                            .map(|node| node.id());
                        shell.selection.node = gain;
                        shell.selection.route = None;
                        if name == "connection-inspector" {
                            shell.selection.node = None;
                            let state = shell.state.read(cx);
                            shell.selection.route = state.snapshot.graph.graph.edges().first()
                                .map(|edge| (edge.src_port(), edge.dst_port()));
                        }
                        cx.notify();
                    });
                    settle(window, &shell, Some(viewport), &capture_failure, cx).await;
                    capture(cx, directory.join(format!("{name}.png")));
                    if name == "node-inspector" {
                        let compact = size(px(1024.), px(720.));
                        let _ = window.update(cx, |_, window, _| window.resize(compact));
                        // Entering compact mode closes the sidebars. Reopen after that transition.
                        settle(window, &shell, Some(compact), &capture_failure, cx).await;
                        shell.update(cx, |shell, cx| {
                            shell.open_inspector();
                            shell.inspector.update(cx, |inspector, _| inspector.toggle_section(crate::ui::inspector::InspectorSection::RuntimeObservation));
                            cx.notify();
                        });
                        settle(window, &shell, Some(compact), &capture_failure, cx).await;
                        capture(cx, directory.join("inspector-accordion.png"));
                        let _ = window.update(cx, |_, window, _| window.resize(viewport));
                        shell.update(cx, |shell, cx| {
                            shell.inspector.update(cx, |inspector, _| inspector.toggle_section(crate::ui::inspector::InspectorSection::RuntimeObservation));
                            cx.notify();
                        });
                    }
                }
                shell.update(cx, |shell, cx| {
                    shell.state.update(cx, |state, _| {
                        state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                            kind: moiren_core::graph::NodeKind::Compressor,
                            channels: 2,
                        }))
                    });
                });
                settle(window, &shell, None, &capture_failure, cx).await;
                shell.update(cx, |shell, cx| {
                    shell.set_page(Page::Graph, cx);
                    shell.chrome.inspector_open = true;
                    shell.chrome.sidebar_open = true;
                    shell.selection.node = shell
                        .state
                        .read(cx)
                        .snapshot
                        .graph
                        .graph
                        .nodes()
                        .iter()
                        .find(|node| node.kind() == moiren_core::graph::NodeKind::Compressor)
                        .map(|node| node.id());
                    if let Some(key) = shell.selection.node {
                        shell.graph_view.node_positions.insert(key, (480., 370.));
                    }
                    shell.graph_view.camera = crate::ui::pages::Camera::default();
                    cx.notify();
                });
                settle(window, &shell, None, &capture_failure, cx).await;
                capture(cx, directory.join("compressor-inspector.png"));
                for kind in [
                    moiren_core::graph::NodeKind::Source,
                    moiren_core::graph::NodeKind::Bus,
                ] {
                    shell.update(cx, |shell, cx| {
                        shell.state.update(cx, |state, _| {
                            state.dispatch(AppRequest::EditGraph(crate::service::GraphEdit::AddNode {
                                kind,
                                channels: 2,
                            }));
                        });
                    });
                    settle(window, &shell, None, &capture_failure, cx).await;
                }
                shell.update(cx, |shell, cx| {
                    shell.set_page(Page::Graph, cx);
                    shell.chrome.sidebar_open = false;
                    shell.chrome.inspector_open = false;
                    shell.selection.route = None;
                    shell.selection.node = None;
                    shell.graph_view.camera = Camera {
                        pan_x: 24.,
                        pan_y: 64.,
                        zoom: 1.,
                        adjusted: true,
                    };
                    let graph = &shell.state.read(cx).snapshot.graph.graph;
                    let ids = graph.nodes().iter().map(|node| node.id()).collect::<Vec<_>>();
                    for (index, id) in ids.iter().enumerate() {
                        shell.graph_view.node_positions.insert(
                            *id,
                            (40. + (index % 4) as f32 * 330., 120. + (index / 4) as f32 * 190.),
                        );
                    }
                    cx.notify();
                });
                settle(window, &shell, None, &capture_failure, cx).await;
                capture(cx, directory.join("node-families.png"));
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    owned.finish()?;
    anyhow::ensure!(
        !failed.load(std::sync::atomic::Ordering::Relaxed),
        "native UI capture failed"
    );
    Ok(())
}
