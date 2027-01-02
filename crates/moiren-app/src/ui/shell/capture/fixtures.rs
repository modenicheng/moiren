//! Developer-only fixtures for the native capture scenes.
use super::*;
use crate::service::test_backend as meter_backend;

#[cfg(windows)]
pub(super) fn audio_recovery_fixture(
    snapshot: &crate::service::AppSnapshot,
) -> crate::service::AppSnapshot {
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

pub(super) fn capture_eq() -> moiren_engine::processor::EqSettings {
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

pub(super) fn meter_service(graph_cards: bool) -> anyhow::Result<ServiceRuntime> {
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
    let base_nodes = graph.snapshot_ref().graph.nodes().len();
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
    for node in snapshot.graph.nodes().iter().skip(base_nodes) {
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
pub(super) struct CaptureCatalog;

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
pub(super) fn demo_spectrum_curve() -> Vec<f32> {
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
pub(super) fn media_fixture_analysis() -> std::sync::Arc<crate::service::TrackAnalysis> {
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
pub(super) async fn media_fixture(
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
pub(super) fn inject_media_card(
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
pub(super) fn inject_media_analysis(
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
pub(super) fn inject_media_import(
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
pub(super) fn clear_media_overlays(shell: &mut StudioShell, cx: &mut Context<StudioShell>) {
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
pub(super) fn park_pointer(
    window: AnyWindowHandle,
    parked: Option<Point<Pixels>>,
    cx: &mut AsyncApp,
) {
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
