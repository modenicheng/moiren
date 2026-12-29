# Application screenshots and mixer cadence captures

The default page screenshots (`comfortable-*.png`, `compact-*.png` and
`floor-*.png` — 1440×900, 1024×720 and the 940×600 minimum window floor,
logical) come from the `ui_capture` example:

```powershell
cargo run --locked -p moiren-app --features gpui-test --example ui_capture
```

It runs the real shell with the native renderer and writes into this directory
by default (pass another directory as the first argument to keep a run out of
the tracked tree); physical pixels scale with the display factor. The default
run captures the Graph, Mixer, Matrix and Devices pages at both review sizes
plus the 940×600 floor (along with `floor-settings.png`), the Devices tabs and
the device-override draft, the Settings sections, and the Graph camera and
inspector scenes. The page shots here are byte-identical
across same-commit recaptures as long as the pointer stays off the capture
window: each one waits for the window to come to rest, and the device catalog
is a fixed fixture. The wait, its exceptions and the fixture are documented in
the [crate guide's Verification section](../../../development/crates/moiren-app.md#verification).

Set `MOIREN_CAPTURE_AUDIO_RECOVERY=1` on Windows to capture
`{comfortable,compact}-audio-recovery.png` with simulated input format and
output buffer rejections. The capture uses the native UI and fixture devices.

Set `MOIREN_CAPTURE_VIRTUAL_INPUTS=1` on Windows for
`graph-virtual-inputs-{comfortable,compact}.png`. The native Graph renderer
shows fixture applications, stereo level samples, a latched clip, a muted row
and the waiting and failed output-switch states.

For live graph captures set `MOIREN_CAPTURE_GRAPH_LIVE=1` (and
`MOIREN_CAPTURE_GRAPH_INSPECTOR=1` to include the inspector). With
`MOIREN_CAPTURE_GRAPH_CARDS=<comma-separated NodeKinds>` the current scene
writes one `card-<NodeKind>.png` per requested card. These use the running
engine with a fixture audio backend, not injected plot points or physical
devices. The retained `dynamics-workpoints.png`, `eq-expanded.png` and
`spectrum-peak-hold.png` are earlier captures from the same live fixture:
`dynamics-workpoints.png` juxtaposes unscaled card and inspector crops from two
`MOIREN_CAPTURE_GRAPH_CARDS=Compressor` runs at 440 Hz (left:
`MOIREN_CAPTURE_GRAPH_QUIET=1`, gain 0.06; right: unset, gain 0.75; both use the
same −18 dB threshold and 4:1 ratio), and `eq-expanded.png` and
`spectrum-peak-hold.png` use
`MOIREN_CAPTURE_GRAPH_CARDS=Eq,SpectrumAnalyzer`,
`MOIREN_CAPTURE_GRAPH_BROADBAND=1` and `MOIREN_CAPTURE_GRAPH_WIDE_EQ=1`
(100 ms averaging, peak hold); the analyzer shot additionally sets
`MOIREN_CAPTURE_GRAPH_COMPACT=1`. Live captures wait for settled panel
bounds and an actual reading, not pixel-identical audio frames.

Set `MOIREN_CAPTURE_MEDIA=1` for the media playlist card's interaction
record — `card.png`, `card-playing.png`, `card-seek.png`,
`card-confirm.png`, `card-importing.png`, `card-drag.png`,
`card-drop-target.png`, `playlist-menu.png`, `inspector.png` and
`inspector-missing.png` — into
the directory given as the first argument (the dated capture directories
follow this pattern, e.g.
`docs/designs/screenshots/2026-12-11-media-playlist`). The fixture node
carries a neutral seven-track list whose paths name the bundled media fixtures
under `crates/audio/moiren-media/tests/fixtures/media`, so the service's
missing-file probe leaves the rows alone;
five rows fit the window and the sixth peeks in as its upper half;
the playback readings and the missing-file rows are injected the same way
the spectrum shot seeds its curve, and the playing and seek shots ride an
injected analysis (a neutral artist, deterministic peaks and a cover drawn
in code) so the console shows its full dress; the seek shot parks the
pointer over the waveform strip with a dispatched move only — with no
audio session a press would send a real seek request — while the reorder
drag and the external file drag trace the real pointer paths.

Set `MOIREN_CAPTURE_METERS=1` for the Mixer display-cadence capture, writing
into the directory passed as the first argument:

```powershell
$env:MOIREN_CAPTURE_METERS = '1'
cargo run --locked --release -p moiren-app --features ui-profiler --example ui_capture -- <output-directory>
```

Per layout (`comfortable`, `compact`) it writes `mixer-{name}.png`,
`meter-{name}.json` and, with the `ui-profiler` feature, `platform-{name}.json`
(schema v2: elapsed time, draw/present counts and frame arrays, the foreground
journal and DWM timing). `MOIREN_CAPTURE_SECONDS` bounds the steady-state
window (default 3 s, clamped to 1..60). `MOIREN_CAPTURE_DRAG` adds a `-drag`,
`-drag-inspector` or `-pan` suffix; `MOIREN_CAPTURE_STATES=1` adds
`mixer-muted-controls.png` and `mixer-routing-overflow.png`;
`MOIREN_CAPTURE_ECHO` and `MOIREN_CAPTURE_STATUS` add the echo probe and status
panels. The former 2026-10-28 measurement artifacts in this directory
(`mixer-{comfortable,compact}.png`, `platform-*.json`, `meter-frames.json`)
and the `application-release/` sibling were removed; the retained measurement
record and its JSON evidence live in
[mixer-render-isolation](../mixer-render-isolation/README.md).
