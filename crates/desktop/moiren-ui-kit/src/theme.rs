//! Shared workstation tokens. Pages and the action library use one palette.

use gpui_kit::component;
use gpui_kit::{Hsla, hsla};

pub mod controls;

// --- Accents ---------------------------------------------------------------
// Capture side: input devices, application sources, live signal.
pub const SIGNAL_DEVICE: Hsla = hsla(0.522059, 0.857143, 0.533333, 1.0);

// --- Surfaces --------------------------------------------------------------
pub const WINDOW_BG: Hsla = hsla(0.611111, 0.25, 0.047059, 1.0); // #090b0f
pub const SURFACE: Hsla = hsla(0.6, 0.227273, 0.086275, 1.0); // #11151b
pub const SURFACE_4: Hsla = hsla(0.571429, 0.142857, 0.192157, 1.0); // hover / pressed control
/// Neutral value-region fill for slider and fader tracks. Signal cyan stays
/// reserved for meters and status, so a lit track never reads as audio.
pub const TRACK_FILL: Hsla = hsla(0.597222, 0.151899, 0.309804, 1.0);

// --- Lines -----------------------------------------------------------------
pub const BORDER: Hsla = hsla(0.604167, 0.16, 0.196078, 1.0); // #2a303a
pub const BORDER_STRONG: Hsla = hsla(0.562500, 0.142857, 0.219608, 1.0);
pub const HAIRLINE: Hsla = hsla(0.560606, 0.169231, 0.127451, 1.0);
pub const GRIP: Hsla = hsla(0.578431, 0.104294, 0.319608, 1.0);
pub const GRID_LINE: Hsla = hsla(0.60, 0.19, 0.085, 0.32);
pub const GRID_MAJOR_LINE: Hsla = hsla(0.60, 0.19, 0.125, 0.35);

// --- Stroke widths (design 21 §1.3) -----------------------------------------
/// A 1px rule: dividers, separators and underline strokes. (Borders drawn
/// through gpui's semantic `.border_1()`-family methods already carry this
/// width by construction and stay on that API — as do the 2px focus rings,
/// which is why no FOCUS_RING_W token exists yet.)
pub const HAIRLINE_W: f32 = 1.;
/// The accent bar that marks an active tab or a selected row.
pub const ACCENT_BAR_W: f32 = 2.;

// --- Text ------------------------------------------------------------------
pub const TEXT: Hsla = hsla(0.583333, 0.285714, 0.972549, 1.0); // #f6f8fa
pub const TEXT_MUTED: Hsla = hsla(0.6, 0.153846, 0.745098, 1.0); // #b4bcc8
pub const TEXT_FAINT: Hsla = hsla(0.602564, 0.127451, 0.6, 1.0); // #8c96a6

// --- Semantic status -------------------------------------------------------
pub const WARNING: Hsla = hsla(0.120155, 0.964126, 0.562745, 1.0);
/// Text on a solid bright status fill (`WARNING` amber or `DANGER` red): the
/// window's own ink. Both fills are light enough that the white accent ink
/// sinks into them (WCAG contrast 2.5–3.8:1); the dark ink reads at 5.1–7.8:1,
/// so the warning and danger skins share it instead of `ON_ACCENT`.
pub const ON_WARNING: Hsla = WINDOW_BG;
/// The dark ink of [`ON_WARNING`] on a `DANGER` fill, named for the role so
/// the danger skins do not reach for the amber token.
pub const ON_DANGER: Hsla = ON_WARNING;
pub const DANGER: Hsla = hsla(0.0, 0.90604, 0.707843, 1.0); // #f87171
/// Faint red wash layered over a faulted object's own surface (graph card
/// body, mixer strip): DANGER at low alpha so the underlying surface keeps
/// its depth. The red border carries the strong signal; this only tints.
pub const DANGER_WASH: Hsla = Hsla { a: 0.12, ..DANGER };

// --- Sidechain ---------------------------------------------------------------
/// A fed sidechain input's own semantic color (FRONTEND.md §5.1
/// `sidechain/active`): the sidechain port's wired face, shared with the
/// coming audition badge. Deliberately its own hue — not the amber a
/// candidate or a reduction bar wears, not the signal cyan, not danger red —
/// so a live sidechain never reads as any of those.
pub const SIDECHAIN_ACTIVE: Hsla = hsla(0.229755, 0.779736, 0.554902, 1.0); // #a3e635

// --- Level meters ----------------------------------------------------------
/// Translucent overlay that darkens the transient zone between the bright
/// RMS body and the peak reading.
pub const METER_PEAK_ZONE: Hsla = hsla(0., 0., 0., 0.45);

// --- Spacing scale (4pt based) ---------------------------------------------
pub const SPACE_0_5: f32 = 2.;
pub const SPACE_1: f32 = 4.;
pub const SPACE_1_5: f32 = 6.;
pub const SPACE_2: f32 = 8.;
pub const SPACE_3: f32 = 12.;
pub const SPACE_4: f32 = 16.;
pub const SPACE_6: f32 = 24.;

// --- Studio geometry (Figma v0.1.0 Graph measurements) --------------------
/// The shell toolbar's height, aliased from the action-component tokens so
/// the chrome and the navigation controls share one source (design 21 §1.4).
pub use controls::TOOLBAR as TOOLBAR_HEIGHT;
pub const LIBRARY_WIDTH: f32 = 248.;
pub const LIBRARY_MIN_WIDTH: f32 = 200.;
pub const LIBRARY_MAX_WIDTH: f32 = 420.;
/// Always-visible icon rail on the library's outer edge; also its collapsed form.
pub const LIBRARY_RAIL_WIDTH: f32 = 44.;
pub const INSPECTOR_WIDTH: f32 = 280.;
pub const NODE_WIDTH: f32 = 270.;
pub const NODE_SOURCE: Hsla = hsla(0.439203, 0.643725, 0.515686, 1.);
/// FRONTEND §5.2 `node/sink` is the warning amber; alias the token instead
/// of carrying a second, slightly different value for the same color.
pub const NODE_SINK: Hsla = WARNING;
pub const CANVAS_GRID: f32 = 24.;
/// The reading measure of content pages' centered column (settings groups,
/// the devices page's lists). Workstation surfaces that browse documents of
/// cards share one measure instead of drifting apart per page.
pub const READING_COLUMN: f32 = 680.;

// --- Chrome and window geometry (design 21 §1.3) ---------------------------
/// The bottom status bar's height, shared by the chrome host and the bar
/// itself so the two never drift apart.
pub const STATUSBAR_HEIGHT: f32 = 28.;
/// A workspace page's own toolbar strip (the Devices page's tab row).
pub const PAGE_TOOLBAR_HEIGHT: f32 = 48.;
/// Inset of the graph HUD overlays (editing toolbar, overview) from the
/// canvas edges they float against.
pub const HUD_INSET: f32 = 12.;
/// Viewport width below which the shell switches to its compact layout.
pub const COMPACT_BREAKPOINT: f32 = 1200.;
/// Window floor the platform enforces on resize and restore.
pub const WINDOW_MIN_WIDTH: f32 = 940.;
pub const WINDOW_MIN_HEIGHT: f32 = 600.;
/// How much of a restored window must stay on a display for it to count as
/// still living there; anything less falls back to the primary display.
pub const RESTORE_MIN_VISIBLE_WIDTH: f32 = 100.;
pub const RESTORE_MIN_VISIBLE_HEIGHT: f32 = 40.;

// --- Popover placement (design 21 §1.3) -------------------------------------
/// Space an anchored popover keeps from the window edges on every side.
pub const POPOVER_VIEWPORT_MARGIN: f32 = 8.;
/// Space between the anchor's edge and a popover hung beside it.
pub const POPOVER_ANCHOR_GAP: f32 = 4.;

/// Resolves a compact-width value pair: `tight` below [`COMPACT_BREAKPOINT`],
/// `roomy` above it. Generic so the chrome's text limits and the pages'
/// pixel metrics fold through one helper instead of inline `if compact`
/// pairs (design 21 §1.3).
pub fn compact<T>(is_compact: bool, tight: T, roomy: T) -> T {
    if is_compact { tight } else { roomy }
}

// Graph card metrics in world units.
pub mod card {
    pub const PADDING: f32 = 10.;
    pub const HEADER_H: f32 = 32.;
    pub const HEADER_GAP: f32 = 6.;
    pub const RADIUS: f32 = 6.;
    /// Card outline in window pixels, unscaled so stacked cards keep a
    /// crisp edge at every zoom. A card at rest or re-preparing wears the
    /// thin outline; selection and faults draw the heavier one so they
    /// stand out from the graph without any other change to the card.
    pub const OUTLINE_W: f32 = 1.5;
    pub const OUTLINE_REST_W: f32 = 1.;
    pub const ICON_SIZE: f32 = super::ICON_MD;
    /// Aliases of the theme type ladder (design 21 §1.2): the card header's
    /// title is a body-size label and its hint is the tiny readout size, so
    /// the canvas and the chrome track one source.
    pub use super::{TEXT_MD as TITLE_SIZE, TEXT_XS as HINT_SIZE};
    /// Status glyph slots at the header's right edge; the badge is the
    /// error/loading marker, the expander opens the detail window.
    pub const BADGE_SIZE: f32 = 14.;
    pub const BODY_TOP: f32 = HEADER_H + 9.;
    /// Shell body: one detail line. Kinds with richer bodies extend the
    /// node's `body_height` and the ports follow.
    pub const BODY_H: f32 = 34.;
    /// Knob bodies: one dial row with label and value beside it.
    pub const KNOB_BODY_H: f32 = 44.;
    pub const FADER_CAP_W: f32 = 10.;
    pub const FADER_CAP_H: f32 = 18.;
    pub const FADER_CAP_RADIUS: f32 = 3.;
    pub const FADER_GRAB_W: f32 = 16.;
    pub const FADER_TRACK_H: f32 = 10.;
    pub const DIAL_SIZE: f32 = 40.;
    /// Binding-chip bodies for node cards.
    pub const CHIP_BODY_H: f32 = 34.;
    pub const CHIP_H: f32 = 24.;
    pub const CHIP_ICON: f32 = 14.;
    pub const APPLICATION_ROW_H: f32 = 46.;
    pub const APPLICATION_HANDLE_W: f32 = 16.;
    pub const APPLICATION_ICON_W: f32 = 26.;
    pub const APPLICATION_CLIP_W: f32 = 4.;
    pub const APPLICATION_VALUE_W: f32 = 64.;
    pub const VIRTUAL_INPUT_FADER_W: f32 = 18.;
    pub const VIRTUAL_INPUT_RAIL_W: f32 = 3.;
    pub const VIRTUAL_INPUT_THUMB_W: f32 = 11.;
    pub const VIRTUAL_INPUT_THUMB_H: f32 = 19.;
    pub const VIRTUAL_INPUT_FADER_GRAB: f32 = 22.;
    pub const VIRTUAL_INPUT_STRIP_W: f32 = VIRTUAL_INPUT_FADER_W + METER_SPAN + super::SPACE_1;
    pub const VIRTUAL_INPUT_ROWS: usize = 4;
    /// Curve-thumbnail bodies (EQ response, dynamics transfer).
    pub const CURVE_BODY_H: f32 = 64.;
    /// The spectrum analyzer is the one card wider than the strips: a 4:3
    /// plot gives its 20 Hz .. 20 kHz axis room to breathe.
    pub const SPECTRUM_W: f32 = 360.;
    /// Its plot height, sized so the card stands as tall as a strip is wide
    /// (header, body, meter reserve and port margins add up to the strip
    /// width), which with `SPECTRUM_W` makes the card 4:3.
    pub const SPECTRUM_BODY_H: f32 = super::NODE_WIDTH - BODY_TOP - PORT_GAP - PORT_BOTTOM;
    /// Matrix-preview cells.
    pub const MATRIX_CELL: f32 = 18.;
    pub const MATRIX_GAP: f32 = 2.;
    pub const MATRIX_STRIDE: f32 = MATRIX_CELL + MATRIX_GAP;
    pub const MATRIX_LIMIT: usize = 8;
    pub const MATRIX_LABEL_H: f32 = 24.;
    pub const MATRIX_LABEL_W: f32 = 42.;
    pub const METER_W: f32 = 5.;
    pub const METER_CHANNEL_GAP: f32 = 3.;
    pub const METER_CHANNELS: usize = 2;
    pub const METER_STRIDE: f32 = METER_W + METER_CHANNEL_GAP;
    pub const METER_SPAN: f32 = METER_W + (METER_CHANNELS - 1) as f32 * METER_STRIDE;
    pub const METER_GUTTER: f32 = METER_SPAN + 10.;
    /// How far above the meter column the clip lamp paints. The lamp is part
    /// of the meter's click target — a press on the lamp resets the latch,
    /// exactly like a press on a strip's meter track — so the hit rect
    /// reaches up to cover it.
    pub const METER_LAMP_REACH: f32 = 5.;
    pub const REDUCTION_W: f32 = 2.;
    pub const REDUCTION_GUTTER: f32 = REDUCTION_W + 1.;
    pub const REDUCTION_RANGE_DB: f32 = 24.;
    /// Recorder strip: phase and elapsed, estimated time left, then transport.
    pub const RECORD_BODY_H: f32 = 64.;
    /// One transport glyph slot on the recording strip.
    pub const REC_BTN: f32 = 22.;
    /// Gap between the transport slots.
    pub const REC_BTN_GAP: f32 = 6.;
    /// The status dot beside the phase word.
    pub const REC_DOT: f32 = 9.;
    /// The strip's phase word, one step above the generic card hint so the
    /// session state reads at a glance.
    pub const REC_STATUS_SIZE: f32 = super::TEXT_CAPTION;
    /// The strip's live clock: the type ladder's large step, mono digits so
    /// the ticking seconds hold their width. Alias tracks the ladder.
    pub const REC_CLOCK_SIZE: f32 = super::TEXT_LG;
    pub const REC_REMAINING_SIZE: f32 = super::TEXT_CAPTION;
    pub const REC_ROW_REMAINING: f32 = 20.;
    /// The transport bar row's offset from the body top (recorder strip redesign).
    pub const REC_ROW_TRANSPORT: f32 = 36.;
    /// The transport bar's height: its slots plus the hairline rim.
    pub const REC_TRANSPORT_H: f32 = REC_BTN + 2. * REC_BAR_INSET;
    /// The transport bar's width, derived so the slots' stride can drift
    /// without the container silently growing stale.
    pub const REC_TRANSPORT_W: f32 = 2. * REC_BAR_INSET + 3. * REC_BTN + 2. * REC_BTN_GAP;
    /// The transport bar's face-to-slot inset (recorder strip redesign).
    pub const REC_BAR_INSET: f32 = 1.;
    /// The media card's console: a square cover tile at the body's top-left,
    /// the now-playing text beside it, the transport row bottom-aligned with
    /// the tile, and the waveform strip under one gap.
    pub const MEDIA_COVER: f32 = 54.;
    /// The waveform strip's height.
    pub const MEDIA_WAVE_H: f32 = 26.;
    /// The console block: cover row, one gap, the waveform strip.
    pub const MEDIA_CONSOLE_H: f32 = MEDIA_COVER + super::SPACE_2 + MEDIA_WAVE_H;
    /// One transport/mode button slot.
    pub const MEDIA_BTN: f32 = 20.;
    pub const MEDIA_BTN_GAP: f32 = 4.;
    /// Track rows visible without scrolling.
    pub const MEDIA_ROWS: usize = 5;
    pub const MEDIA_ROW_H: f32 = 24.;
    /// The fraction of one more row the window shows past its whole rows: an
    /// overflowing list peeks the next row's upper half, so the card itself
    /// says "there is more below — scroll" without a scrollbar.
    pub const MEDIA_PEEK_ROWS: f32 = 0.5;
    /// The track window's height in rows: the whole visible rows plus the
    /// peek.
    pub const MEDIA_WINDOW_ROWS: f32 = MEDIA_ROWS as f32 + MEDIA_PEEK_ROWS;
    /// The track list window's height, in unscaled (world) pixels — the same
    /// unit `MEDIA_BODY_H` is built from.
    pub const MEDIA_LIST_H: f32 = MEDIA_WINDOW_ROWS * MEDIA_ROW_H;
    /// The six-dot drag handle column of a track row. Only
    /// `MediaLayout::row` reads it; the painters read the row rects.
    pub const MEDIA_HANDLE_W: f32 = 16.;
    /// The per-row remove button column (hover affordance). Only
    /// `MediaLayout::row` reads it; the painters read the row rects.
    pub const MEDIA_REMOVE_W: f32 = 20.;
    /// Right-aligned duration column. Only `MediaLayout::row` reads it; the
    /// painters read the row rects.
    pub const MEDIA_DURATION_W: f32 = 44.;
    pub const MEDIA_FOOTER_H: f32 = 24.;
    /// Footer chip: text button height.
    pub const MEDIA_CHIP_H: f32 = 20.;
    /// The footer's active-playlist chip (name + chevron; opens the playlist menu).
    pub const MEDIA_PLAYLIST_CHIP_W: f32 = 96.;
    /// The footer's clear button column (icon + label), right-aligned.
    pub const MEDIA_CLEAR_W: f32 = 72.;
    pub const MEDIA_ROW_GAP: f32 = 4.;
    /// The media card's minimum body height: the console (cover row, one
    /// gap, the waveform strip), one gap, the track window (whole rows plus
    /// the peek half-row), the row gap and the footer — derived so the
    /// regions cannot drift apart.
    pub const MEDIA_BODY_H: f32 =
        MEDIA_CONSOLE_H + super::SPACE_2 + MEDIA_LIST_H + MEDIA_ROW_GAP + MEDIA_FOOTER_H;
    /// The media card is wider than the base card: its console (cover, title,
    /// transport, waveform) and the right strip (meters + fader) share one
    /// row without squeezing the footer.
    pub const MEDIA_CARD_W: f32 = 320.;
    /// The media card's right strip (fader + meters) starts this far below
    /// the body top: the fader's value readout owns the line above it, clear
    /// of the meter's lamp reach so a click on the readout never lands on
    /// the meter.
    pub const MEDIA_STRIP_TOP: f32 = 18.;
    /// Base distance from the card top to the first port anchor; taller
    /// bodies push the port rail down instead of overlapping the meter.
    pub const PORT_GAP: f32 = 14.;
    pub const PORT_SPACING: f32 = 18.;
    pub const PORT_SOCKET: f32 = 9.;
    pub const PORT_OUTLINE: f32 = 0.85;
    pub const PORT_CONTACT: f32 = 2.5;
    /// The sidechain port triangle's bulk as a multiple of the socket
    /// diameter, bounding box both ways, so the triangle reads at the main
    /// ring's mass (design 27): the base sits 0.45 diameters behind the
    /// anchor and the apex reaches 0.70 into the card.
    pub const SIDECHAIN_BULK: f32 = 1.15;
    pub const PORT_HINT_INSET: f32 = 6.;
    /// A port hint's box, in card pixels. Wide enough for the longest text
    /// a sidechain-kind port reads as — `AUX · 16ch`, ten cells of the mono
    /// hint face at the hint size — so a truncation never drops the term or
    /// the width; the port rail is laid out for the sockets and the hints
    /// alone.
    pub const PORT_HINT_W: f32 = 64.;
    pub const PORT_BOTTOM: f32 = 14.;
}

/// The user-selectable node tint palette (`GraphNodeState::tint` indexes
/// this). Deliberately drawn from the working palette so a user override
/// can never land off-theme; category tints remain the default.
pub fn node_tint(index: u8) -> Option<Hsla> {
    Some(match index {
        0 => controls::FOCUS,
        1 => SIGNAL_DEVICE,
        2 => NODE_SOURCE,
        3 => controls::FOCUS,
        4 => NODE_SINK,
        5 => hsla(0.988_158, 0.703_704, 0.627_451, 1.), // pink
        6 => hsla(0.077_381, 0.825_397, 0.603_922, 1.), // orange
        7 => WARNING,
        _ => return None,
    })
}

// --- Radii -----------------------------------------------------------------
/// The action components' base corner radius, aliased so workstation
/// surfaces and kit components share one source (design 21 §1.4).
pub use controls::RADIUS as RADIUS_SM;
pub const RADIUS_MD: f32 = 6.;
pub const RADIUS_LG: f32 = 8.;

// --- Typography ------------------------------------------------------------
pub const FONT_UI: &str = controls::FONT;
pub const FONT_MONO: &str = "Cascadia Mono";
/// The type-size ladder, smallest to largest (design 21 §1.2). Micro and tiny
/// serve dense readouts (fader values, card hints); caption is the badge and
/// tray-dial size between XS and SM. Micro has no call site yet — it anchors
/// the ladder's floor for the first dense readout that needs it.
pub const TEXT_MICRO: f32 = 8.;
pub const TEXT_TINY: f32 = 9.;
pub const TEXT_XS: f32 = 10.;
pub const TEXT_CAPTION: f32 = 11.;
pub const TEXT_SM: f32 = 12.;
pub const TEXT_MD: f32 = 13.;
pub const TEXT_LG: f32 = 15.;

/// Line heights paired with the size ladder from FRONTEND §5.4. A shared text
/// helper sets both, so labels, body lines and headings use the design's
/// boxes instead of gpui's default φ line box (1.618 × the font size). Dense
/// readouts (`TEXT_TINY`/`TEXT_MICRO`) deliberately stay outside this pairing:
/// their tight boxes are the exception, not a size to round up.
pub const LINE_CAPTION: f32 = 14.; // UI/Caption, UI/Label Small, Mono/Metric
pub const LINE_LABEL: f32 = 16.; // UI/Label, Mono/Value
pub const LINE_BODY: f32 = 18.; // UI/Body
pub const LINE_HEADING: f32 = 20.; // UI/Heading

// --- Alpha system (design 21 §1.3) ------------------------------------------
/// Selection wash over content the selection must not obscure (the canvas
/// marquee fill).
pub const ALPHA_SELECTION: f32 = 0.10;
/// Halo strength for a colored wash layered behind a bright stroke (a
/// selected wire's glow, the spectrum fill) so the stroke reads over any
/// background.
pub const ALPHA_HALO: f32 = 0.28;
/// Dimmed strength for a tint that must keep its hue while clearly sitting
/// behind the surface it marks: kind tint bars, displaced-stroke fades.
pub const ALPHA_DIM: f32 = 0.55;

/// Applies [`ALPHA_HALO`] to `color`.
pub fn halo(color: Hsla) -> Hsla {
    color.alpha(ALPHA_HALO)
}

/// Applies [`ALPHA_DIM`] to `color`.
pub fn dim(color: Hsla) -> Hsla {
    color.alpha(ALPHA_DIM)
}

// --- Icons -----------------------------------------------------------------
/// The icon-size ladder (design 21 §1.3): small glyphs beside labels, the
/// medium action-component default, larger rail glyphs, and the rare
/// display-size icon. `controls::ICON` aliases [`ICON_MD`] so the kit action
/// pipeline and workstation glyphs share one source.
pub const ICON_SM: f32 = 14.;
pub const ICON_MD: f32 = 16.;
pub const ICON_LG: f32 = 18.;
/// XL has no call site yet — the title-bar mark is a brand logo, not a UI
/// icon, so it keeps its literal.
pub const ICON_XL: f32 = 24.;

/// Soft fill for an accent (16% alpha over transparent), for chips/badges.
pub fn soft(hsla: Hsla) -> Hsla {
    Hsla { a: 0.16, ..hsla }
}

/// Projects the workstation palette onto the kit's shared component theme,
/// so every gpui-component surface — switches, inputs, menus, tooltips —
/// speaks the same accent instead of the library default. This is the one
/// place to restyle them all: [`component::Theme::update`] reconciles the
/// component tokens from these colors and refreshes every window.
pub fn apply_component_tokens(cx: &mut gpui_kit::App) {
    component::Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.primary = controls::PRIMARY;
        c.primary_hover = controls::PRIMARY_HOVER;
        c.primary_active = controls::PRIMARY_PRESSED;
        c.primary_foreground = controls::ON_ACCENT;
        c.ring = controls::PRIMARY;
        c.accent = soft(controls::PRIMARY);
        c.accent_foreground = TEXT;
        c.danger = DANGER;
        c.danger_hover = controls::DANGER_HOVER;
        c.danger_active = controls::DANGER_PRESSED;
        // The danger fill is a light red; dark ink clears AA where white does not.
        c.danger_foreground = ON_DANGER;
        c.selection = soft(controls::PRIMARY);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0xRRGGBB`, rounding channels the way the app's plugin-strip guard does.
    fn rgb8(color: gpui_kit::Hsla) -> u32 {
        let rgba = color.to_rgb();
        ((rgba.r * 255.0).round() as u32) << 16
            | ((rgba.g * 255.0).round() as u32) << 8
            | (rgba.b * 255.0).round() as u32
    }

    fn channel_luminance(channel: f32) -> f32 {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: gpui_kit::Hsla) -> f32 {
        let rgba = color.to_rgb();
        0.2126 * channel_luminance(rgba.r)
            + 0.7152 * channel_luminance(rgba.g)
            + 0.0722 * channel_luminance(rgba.b)
    }

    fn contrast(a: gpui_kit::Hsla, b: gpui_kit::Hsla) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        let (high, low) = if a >= b { (a, b) } else { (b, a) };
        (high + 0.05) / (low + 0.05)
    }

    #[test]
    fn node_sink_is_the_documented_warning_amber() {
        assert_eq!(rgb8(NODE_SINK), 0xfbbf24);
        assert_eq!(rgb8(NODE_SINK), rgb8(WARNING));
    }

    #[test]
    fn bright_status_fills_use_dark_ink_for_aa_contrast() {
        for fill in [
            WARNING,
            DANGER,
            controls::DANGER_HOVER,
            controls::DANGER_PRESSED,
        ] {
            assert!(
                contrast(ON_DANGER, fill) >= 4.5,
                "dark ink on #{:06x} must reach WCAG AA",
                rgb8(fill)
            );
        }
        // The accent's white is the ink this replaced; keep the evidence that
        // it cannot carry text on the danger fill.
        for fill in [DANGER, controls::DANGER_HOVER, controls::DANGER_PRESSED] {
            assert!(
                contrast(controls::ON_ACCENT, fill) < 4.5,
                "white on #{:06x} must stay below AA",
                rgb8(fill)
            );
        }
    }

    #[test]
    fn control_sizes_track_the_type_ladder() {
        use controls::{ControlSize, Density};
        for density in [Density::Comfortable, Density::Compact] {
            let small = ControlSize::Small.metrics(density);
            assert_eq!(small.font, TEXT_CAPTION);
            assert_eq!(small.line_height, LINE_CAPTION);
            let medium = ControlSize::Medium.metrics(density);
            assert_eq!(medium.font, TEXT_SM);
            assert_eq!(medium.line_height, LINE_LABEL);
            let large = ControlSize::Large.metrics(density);
            assert_eq!(large.font, TEXT_MD);
            assert_eq!(large.line_height, LINE_BODY);
        }
    }
}
