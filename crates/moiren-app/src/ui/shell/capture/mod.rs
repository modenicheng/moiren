//! Developer-only capture of the production shell through GPUI's native renderer.
use super::*;

mod fixtures;
mod mixer_states;
mod probes;
mod scenes_media;
mod scenes_pages;
#[cfg(windows)]
pub(crate) mod virtual_inputs;

#[cfg(windows)]
use fixtures::CaptureCatalog;
use fixtures::meter_service;
use probes::status_panels;
use scenes_media::media_scenes;
#[cfg(windows)]
use scenes_pages::virtual_inputs_scenes;
use scenes_pages::{
    floor_scenes, graph_card_scenes, graph_scenes, mixer_capture_scenes, page_scenes,
    sidechain_scenes,
};

/// The screenshot block every scene saves through: draw the current frame,
/// write it to `path`, and flag the run failed without aborting the rest.
type CaptureShot<'a> = dyn Fn(&mut AsyncApp, std::path::PathBuf) + 'a;

/// The handles one scene shares: the capture window showing the shell, the
/// output directory, the run's failure flag and the screenshot block above.
#[derive(Clone, Copy)]
struct CaptureSession<'a> {
    window: AnyWindowHandle,
    shell: &'a Entity<StudioShell>,
    directory: &'a std::path::Path,
    failed: &'a std::sync::atomic::AtomicBool,
    capture: &'a CaptureShot<'a>,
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
                if !meter_capture && !live_cards {
                    s.restore_preferences(&preferences);
                }
            });
            let displays = cx.displays();
            for display in &displays {
                eprintln!("Capture display {:?}: {:?}", display.id(), display.bounds());
            }
            let primary = std::env::var_os("MOIREN_CAPTURE_PRIMARY").is_some();
            let display = meter_capture
                .then(|| {
                    displays
                        .iter()
                        .find(|display| (display.bounds().origin.x >= px(0.)) == primary)
                        .cloned()
                })
                .flatten();
            let bounds = display
                .as_ref()
                .map(|display| {
                    let bounds = display.bounds();
                    WindowBounds::Windowed(Bounds::new(
                        bounds.origin
                            + point(
                                (bounds.size.width - px(1440.)) / 2.,
                                (bounds.size.height - px(900.)) / 2.,
                            ),
                        size(px(1440.), px(900.)),
                    ))
                })
                .unwrap_or_else(|| WindowBounds::centered(size(px(1440.), px(900.)), cx));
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
                |window, cx| {
                    cx.new(|cx| {
                        let mut shell = StudioShell::new(state, window, cx, None);
                        // Capture runs must not touch the developer's real files.
                        shell.autosave.path = None;
                        shell.preferences.path = None;
                        shell
                    })
                },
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
                let session = CaptureSession {
                    window,
                    shell: &shell,
                    directory: &directory,
                    failed: &capture_failure,
                    capture: &capture,
                };
                #[cfg(windows)]
                if std::env::var_os("MOIREN_CAPTURE_VIRTUAL_INPUTS").is_some() {
                    virtual_inputs_scenes(&session, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                if let Ok(cards) = std::env::var("MOIREN_CAPTURE_GRAPH_CARDS") {
                    graph_card_scenes(&session, &cards, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                if let Ok(mode) = std::env::var("MOIREN_CAPTURE_GRAPH_SIDECHAIN") {
                    sidechain_scenes(&session, &mode, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                if media_capture {
                    media_scenes(&session, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                if meter_capture {
                    mixer_capture_scenes(&session, cx).await;
                    cx.update(|cx| cx.quit());
                    return;
                }
                // The core driver off Windows publishes no catalog to wait for.
                #[cfg(windows)]
                await_catalog(&shell, &capture_failure, cx).await;
                page_scenes(&session, cx).await;
                floor_scenes(&session, cx).await;
                if std::env::var_os("MOIREN_CAPTURE_STATUS").is_some() {
                    status_panels(&session, cx).await;
                }
                graph_scenes(&session, cx).await;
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
