# GPUI patches

The root [`Cargo.toml`](../../Cargo.toml) patches two separate crates at
version 0.3.9. `gpui-pre` is [vendored in Moiren](#canvas-glyphs) for the
Graph canvas; `gpui-pre-windows` uses the public Windows fork for frame
pacing, text locale fallback, same-monitor move wake suppression and
precision touchpad input.
A clean checkout uses both with ordinary `cargo build --locked --workspace`:
no local Cargo override, patch script or separate core fork is needed.

## Windows frame pacing

The `gpui-pre-windows` fork starts from the pristine 0.3.9 sources as
published on crates.io and carries one commit per patch, so each can be
reviewed and upstreamed on its own. The mechanism behind the first patch is
tracked upstream as zed#66221. The fork's `main` is the patch line;
`Cargo.lock` pins the exact revision
`89bd32d5c78c05f6a7ccd80d4e93435faae951f9`, so `--locked` builds do not float.

1. `fix(vsync): skip invalidation of hidden and minimized windows` — the
   vsync thread called `RedrawWindow` on iconic windows every tick
   (~12% of one core while minimized). Invalidation now happens only for
   windows that can present; re-show and restore already redraw through
   `WM_SHOWWINDOW` and the `WM_SIZE` swap-chain recreation path.
2. `feat(vsync): pace each window on its output's vblank` — one waiter
   thread per distinct output refresh rate (`IDXGIOutput::WaitForVBlank`
   on a representative output) invalidates the windows on that output's
   group, instead of one `DwmFlush` thread pacing every window at the
   composition clock. Monitors with unknown rate or no DXGI output stay
   on a `DwmFlush`-paced fallback group. The former thread remains as a
   controller that owns GPU device-loss recovery and pauses the waiters
   during it.
3. `feat(vsync): follow display and refresh-rate changes` — the
   controller recomputes the rate groups on `WM_DISPLAYCHANGE` (and
   every 500 ms as a safety net), respawning waiters as rates appear or
   disappear. `PlatformDisplay::refresh_interval` already re-queries the
   current mode, so per-window frame budgets follow without more work.
4. `fix(text): fall back to the first locale when no localized name matches` —
   in `direct_write.rs`, a font family that ships localized names in neither
   the user locale nor en-US no longer errors out of enumeration and loses its
   name; `get_name` falls back to the first available entry, following
   DirectWrite guidance.
5. `fix(window): stop waking the app on every same-monitor WM_MOVE` —
   `events.rs` fires the `moved` callback (which refreshes the window through
   `bounds_changed`) only when the move changes the monitor, scale or bounds.
   Same-monitor title-bar drags no longer invalidate and repaint the whole
   tree at mouse-event rate. Size changes keep their own `WM_SIZE` path, and
   the resting position still reaches persistence through the size-change and
   close paths.
6. Precision touchpad pans — see
   [Precision touchpad input](#precision-touchpad-input): in
   `direct_manipulation.rs` the viewport keeps both translation axes, inertia
   and scaling but activates neither Direct Manipulation rail, so a pan can
   turn mid-gesture.
7. Inactive-window ~30 fps throttle: no platform patch needed —
   `WindowOptions::inactive_frame_interval` is public and passed through
   by gpui-kit; the app sets it to `None` for the main window and the
   tray flyout (a mixer's meters must run while unfocused).

### Upgrading the Windows fork

Branch from the new pristine import, rebase the frame-pacing commits
(`platform.rs`, `vsync.rs`, and `display.rs`), the locale fallback
(`direct_write.rs`), the same-monitor move fix (`events.rs`) and the
[touchpad patch](#precision-touchpad-input) (`direct_manipulation.rs`), then
push the fork and
run `cargo update -p gpui-pre-windows` here to pin the new revision.
If upstream already contains all the fork's fixes, remove just the
`gpui-pre-windows` patch entry and update that package's lockfile entry.

### Frame-pacing validation

- The fork's standalone test suite needs `--features test-support`
  (without it, `render_to_image` is not on the `PlatformWindow` trait —
  a packaging quirk of the published crate, pre-existing), and
  `platform::tests::test_clipboard` requires an interactive session.
- Frame pacing itself is only observable on hardware with real displays;
  see [design 16 — render architecture](../designs/16-render-architecture.md)
  (P1 acceptance) for the measurement plan.

## Precision touchpad input

In `direct_manipulation.rs` the window's touchpad viewport enables both
translation axes, inertia and scaling, but neither [Direct Manipulation
rail](https://learn.microsoft.com/en-us/windows/win32/api/directmanipulation/ne-directmanipulation-directmanipulation_configuration).
Rails can discard the second leg of an L-shaped pan before GPUI receives
any delta on that axis. Single-axis scrolling remains a control policy,
not a window-wide constraint. This does not change mouse wheel messages.
This is fork commit `89bd32d5` (`fix(input): allow precision touchpad pans to
turn mid-gesture`), the revision pinned by `Cargo.lock`.

Headless Graph tests start at GPUI pixel events, after native recognition.
On a precision touchpad, pan over blank canvas, turn slowly without lifting
in both axis orders, then check pinch, inertia and single-axis controls.

## Canvas glyphs

[`vendor/gpui-pre`](../../vendor/gpui-pre) is the library portion of the
published `gpui-pre` 0.3.9 archive (SHA-256
`34f61c1cfd36fc9c436af09308c963822ae27a45a84feb21a77ba5c9e051f1c0`,
Zed revision `93d745668805029476e6d7fbb19652116fed51de`). It retains the
upstream Apache-2.0 license, README, and build resources. The manifest
keeps the published dependency and feature declarations, disables
publishing and omits standalone examples and integration tests. The
archive's standalone lockfile, examples and metadata are not vendored.
Moiren's workspace lockfile still pins the remaining dependencies,
including the same `gpui-pre-windows` commit.

The source changes are confined to `src/platform.rs` (a separate atlas key),
`src/text_system.rs` (rasterization without entering the shared bounds
cache), and `src/window.rs` (drawing, physical-pixel alignment at the final
size, and frame-safe reclamation). On an upgrade, replace the import from
the verified new release and port these changes from the old archive diff;
do not reformat the upstream files. If the replacement provides equivalent
canvas rasterization and eviction, remove the vendored crate and only its
root patch entry, then update the lockfile and run the graph zoom tests.

A started pinch reuses fixed-size glyph tiles even through pauses, while
canvas geometry keeps moving around its anchor. End or cancel settles the
text at the final size, even outside the canvas; wheel zoom without an end
event settles after 150 ms without input. The window-local cache begins
trimming after a completed frame once it exceeds 512 entries or 524,288
glyph pixels, and keeps the tiles referenced by that frame, including
cached-view replay. These thresholds are not limits on process commit or
GPU allocations.

### Evidence and remaining checks

- The prototype's hidden DirectX/DirectWrite fixture with mixed Chinese and
  Latin text added no shared raster keys across 64 moving frames and 120
  settled paints at 60 sizes. It peaked at 44 local entries with a 64-entry
  test threshold and returned to identical pixels after eviction and a
  return to the initial size.
- A device-free hidden native window with a 1440×900 logical viewport and
  12 fixture nodes replayed eight 64-frame pinches per process, comparing
  quarter-pixel keys with the standard painter against the budgeted path.
  Two fresh processes per mode ran ordinary → budgeted → budgeted → ordinary.
  At the last stop, private commit rose 39.06–47.47 MiB with ordinary
  painting and 26.93–27.32 MiB with the budgeted path; shared raster keys
  increased by 9,581 versus 30. Input dispatch plus scene construction p95
  was 3.930–3.968 ms versus 2.750–3.136 ms, excluding presentation and readback.
- A later manual pinch on the user's graph did not show the previous large
  sustained jump during that pass. This was one observation, not matched
  fullscreen testing or a long-running leak check. The budgeted fixture's
  private commit still grew; its remaining growth was not attributed to text.

The headless graph tests exercise pause/end and wheel settle, anchored
geometry, repeated final sizes and replay. Fullscreen touchpad smoothness,
small-label clarity during motion, multiple display scales and long
idle/zoom soak remain user acceptance. For a matched comparison, use the
same saved graph, display scale, window size and routing, one fresh process
per build, and three 15-second pinch passes separated by 15-second rests.
Compare settled private commit after identical zoom ranges, not just
instantaneous peaks; note any visible jumping, blur or lag separately.
