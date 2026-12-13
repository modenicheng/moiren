# Application screenshots and mixer cadence measurements

The five-page screenshots (`comfortable-*.png` / `compact-*.png`, 1440×900 and
1024×720 logical) come from the `ui_capture` example:

```powershell
cargo run --locked -p moiren-app --features gpui-test --example ui_capture
```

It runs the real shell with the native renderer and writes into this
directory by default (pass another directory as the first argument to keep a
run out of the tracked tree); physical pixels scale with the display factor.
The page shots here are byte-identical across same-commit recaptures as long
as the pointer stays off the capture window: each one waits for the window to
come to rest, and the device catalog is a fixed fixture. The wait, its
exceptions and the fixture are documented in the
[crate guide's Verification section](../../../development/crates/moiren-app.md#verification).

Set `MOIREN_CAPTURE_AUDIO_RECOVERY=1` on Windows to capture
`{comfortable,compact}-audio-recovery.png` with simulated input format and
output buffer rejections. The capture uses the native UI and fixture devices.

Set `MOIREN_CAPTURE_VIRTUAL_INPUTS=1` on Windows for
`graph-virtual-inputs-{comfortable,compact}.png`. The native Graph renderer
shows fixture applications, stereo level samples, a latched clip and the
waiting and failed output-switch states.

For live graph captures set `MOIREN_CAPTURE_GRAPH_LIVE=1` and
`MOIREN_CAPTURE_GRAPH_INSPECTOR=1`. These use the running engine with a
fixture audio backend, not injected plot points or physical devices:

- `dynamics-workpoints.png` juxtaposes unscaled card and inspector crops
  from two `MOIREN_CAPTURE_GRAPH_CARDS=Compressor` runs at 440 Hz. Left:
  `MOIREN_CAPTURE_GRAPH_QUIET=1` (gain 0.06); right: unset (gain 0.75).
  Both use the same −18 dB threshold and 4:1 ratio.
- `eq-expanded.png` and `spectrum-peak-hold.png` use
  `MOIREN_CAPTURE_GRAPH_CARDS=Eq,SpectrumAnalyzer`,
  `MOIREN_CAPTURE_GRAPH_BROADBAND=1` and `MOIREN_CAPTURE_GRAPH_WIDE_EQ=1`
  (100 ms averaging, peak hold). The analyzer shot additionally sets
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
carries a neutral seven-track list whose paths name the engine's bundled
media fixtures, so the service's missing-file probe leaves the rows alone;
five rows fit the window and the sixth peeks in as its upper half;
the playback readings and the missing-file rows are injected the same way
the spectrum shot seeds its curve, and the playing and seek shots ride an
injected analysis (a neutral artist, deterministic peaks and a cover drawn
in code) so the console shows its full dress; the seek shot parks the
pointer over the waveform strip with a dispatched move only — with no
audio session a press would send a real seek request — while the reorder
drag and the external file drag trace the real pointer paths.

The `mixer-*.png`, `platform-*.json` and `meter-frames.json` files are the
2026-10-28 mixer display-cadence measurements. Regenerate with:

```powershell
cargo run --locked --release -p moiren-app --features gpui-test,ui-profiler --example ui_capture -- docs/designs/screenshots/application-release
```

with `MOIREN_CAPTURE_METERS=1` set (see `crates/moiren-app/src/ui/shell/capture.rs`).
`MOIREN_CAPTURE_SECONDS` bounds the steady-state window (default 3 s). The
current code writes `platform-{name}.json` and `meter-{name}.json` per layout
plus a `mixer-{name}.png` capture; `meter-frames.json` is the combined naming
used by the revision that produced the committed evidence.

The `application-release/` sibling holds the release-build run of the same
measurement; its PNGs are byte-identical to the debug-run captures here and
are not duplicated.
