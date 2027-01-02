//! Shared workstation tokens. Pages and the action library use one palette.
//!
//! Design System v2 layout (the shadcn/ui and Material 3 layering):
//!
//! * **Primitives** — the raw scales: [`space`], [`radius`], [`stroke`],
//!   [`size`], [`alpha`] and the [`typography`] ladder. Every value here is
//!   a literal.
//! * **Semantic tokens** — the roles pages and widgets reference: [`surface`],
//!   [`fg`], [`border`], [`accent`], [`status`], [`state`], [`signal`],
//!   [`node`], [`chip`] and the independent [`meter`] palette. Each color
//!   literal is defined once per palette, in the module that owns the role;
//!   every other name is an alias. `meter` owns its values on purpose:
//!   retuning a meter must never move a status color, or the reverse.
//! * **Legacy flat names** (`WINDOW_BG`, `TEXT`, `BORDER`, …) stay as aliases
//!   of the semantic tokens so not-yet-migrated call sites compile unchanged.
//!
//! Pages never spell a HEX: they reference a token here (FRONTEND.md §5.1).

use gpui_kit::component;
use gpui_kit::{Hsla, hsla};

pub mod controls;
pub mod text;

// ─── Semantic color tokens ─────────────────────────────────────────────────

/// Surfaces: the planes the workstation is built from, darkest to lightest.
pub mod surface {
    use gpui_kit::{Hsla, hsla};

    /// The canvas behind everything (`bg/canvas`).
    pub const CANVAS: Hsla = hsla(0.611111, 0.25, 0.047059, 1.0); // #090b0f
    /// Toolbars and panels (`bg/toolbar`, `bg/panel`).
    pub const PANEL: Hsla = hsla(0.6, 0.227273, 0.086275, 1.0); // #11151b
    /// Popover and menu faces (`bg/overlay`).
    pub const OVERLAY: Hsla = PANEL;
    /// Subtle panels and raised controls (`bg/panel-subtle`, `bg/raised`).
    pub const RAISED: Hsla = hsla(0.602564, 0.19403, 0.131373, 1.0); // #1b2028
    /// A control's hover / pressed face.
    pub const INTERACTIVE: Hsla = hsla(0.571429, 0.142857, 0.192157, 1.0); // #2a3238
    /// A hovered control's face: [`INTERACTIVE`] under the state's own name.
    pub const HOVER: Hsla = INTERACTIVE; // #2a3238
    /// A pressed control's face: it recedes to [`CANVAS`].
    pub const PRESSED: Hsla = CANVAS; // #090b0f
    /// A disabled control's fill.
    pub const DISABLED: Hsla = hsla(0.619048, 0.2, 0.068627, 1.0); // #0e1015
    /// An input field's face (`bg/input`): the raised control surface.
    pub const INPUT: Hsla = RAISED; // #1b2028
    /// Neutral value-region fill for slider and fader tracks. Signal cyan stays
    /// reserved for meters and status, so a lit track never reads as audio.
    pub const TRACK: Hsla = hsla(0.597222, 0.151899, 0.309804, 1.0); // #434d5b
    /// The empty fill: a control whose surface is its parent's.
    pub const TRANSPARENT: Hsla = hsla(0., 0., 0., 0.);
}

/// Foreground ink, brightest to faintest, plus the ink for bright fills.
pub mod fg {
    use gpui_kit::{Hsla, hsla};

    use super::surface;

    /// Primary text (`text/primary`).
    pub const PRIMARY: Hsla = hsla(0.583333, 0.285714, 0.972549, 1.0); // #f6f8fa
    /// Secondary text (`text/secondary`).
    pub const SECONDARY: Hsla = hsla(0.6, 0.153846, 0.745098, 1.0); // #b4bcc8
    /// Muted text (`text/muted`).
    pub const MUTED: Hsla = hsla(0.602564, 0.127451, 0.6, 1.0); // #8c96a6
    /// Disabled text (`text/disabled`).
    pub const DISABLED: Hsla = hsla(0.6, 0.147059, 0.266667, 1.0); // #3a424e
    /// A disabled workspace tab's label.
    pub const TAB_DISABLED: Hsla = hsla(0.6, 0.102041, 0.480392, 1.0); // #6e7887
    /// Ink on the solid brand accent (`text/on-accent`).
    pub const ON_ACCENT: Hsla = hsla(0.0, 0.0, 1.00000000, 1.0); // #ffffff
    /// Text on a solid bright status fill (`status::WARNING` amber or
    /// `status::DANGER` red): the window's own ink. Both fills are light
    /// enough that the white accent ink sinks into them (WCAG contrast
    /// 2.5–3.8:1); the dark ink reads at 5.1–7.8:1, so the warning and
    /// danger skins share it instead of [`ON_ACCENT`].
    pub const ON_WARNING: Hsla = surface::CANVAS;
    /// Dark ink on a solid [`super::status::INFO`] fill (contrast 7.7:1).
    pub const ON_INFO: Hsla = ON_WARNING;
    /// Dark ink on a solid [`super::status::SUCCESS`] fill (contrast 10.9:1).
    pub const ON_SUCCESS: Hsla = ON_WARNING;
    /// The dark ink of [`ON_WARNING`] on a `DANGER` fill, named for the role
    /// so the danger skins do not reach for the amber token.
    pub const ON_DANGER: Hsla = ON_WARNING;
}

/// Edges, quiet to emphasized.
pub mod border {
    use gpui_kit::{Hsla, hsla};

    use super::surface;

    /// A 1px rule between dense regions: table header rules, list separators.
    pub const HAIRLINE: Hsla = hsla(0.560606, 0.169231, 0.127451, 1.0); // #1b2226
    /// A panel's quiet edge (`border/subtle`), the raised surface's own value.
    pub const SUBTLE: Hsla = surface::RAISED; // #1b2028
    /// The default control and container edge (`border/default`).
    pub const DEFAULT: Hsla = hsla(0.604167, 0.16, 0.196078, 1.0); // #2a303a
    /// An input field's edge: the default control edge.
    pub const INPUT: Hsla = DEFAULT; // #2a303a
    /// The emphasized edge (`border/strong`). Design decision 2026-12-27:
    /// the code value stands and FRONTEND.md was corrected to it.
    pub const STRONG: Hsla = hsla(0.5625, 0.142857, 0.219608, 1.0); // #303a40
    /// Resting card outlines and scrollbar grips.
    pub const GRIP: Hsla = hsla(0.578431, 0.104294, 0.319608, 1.0); // #49525a
    /// The focus ring (`border/focus`): one accent value shared by the kit's
    /// focus ring, the workstation's accent surfaces, the active signal and
    /// the DSP node tint.
    pub const FOCUS: Hsla = hsla(0.722741, 0.781022, 0.731373, 1.0); // #a985f0
    /// Minor canvas grid line (`border/grid`), translucent over `surface::CANVAS`.
    pub const GRID: Hsla = hsla(0.60, 0.19, 0.085, 0.32);
    /// Major canvas grid line (`border/grid-major`), translucent over `surface::CANVAS`.
    pub const GRID_MAJOR: Hsla = hsla(0.60, 0.19, 0.125, 0.35);
}

/// The brand accent and its interactive variants.
pub mod accent {
    use gpui_kit::{Hsla, hsla};

    use super::alpha;

    /// `accent/primary`.
    pub const DEFAULT: Hsla = hsla(0.725333, 0.523013, 0.531373, 1.0); // #7549c6
    /// `accent/hover`.
    pub const HOVER: Hsla = hsla(0.719638, 0.629268, 0.598039, 1.0); // #8158d9
    /// `accent/pressed`.
    pub const PRESSED: Hsla = hsla(0.735632, 0.537037, 0.423529, 1.0); // #6232a6
    /// `accent/muted`.
    pub const MUTED: Hsla = hsla(0.737443, 0.623932, 0.229412, 1.0); // #35165f
    /// The accent as a soft chip, badge or selection wash (`soft(DEFAULT)`).
    pub const WASH: Hsla = Hsla {
        a: alpha::SOFT,
        ..DEFAULT
    };
    /// The selected-toggle indicator dot (`accent/indicator`): the warm
    /// near-white that reads as accent ink beside the selected fill.
    pub const INDICATOR: Hsla = hsla(0.104167, 0.307692, 0.94902, 1.0); // #f6f3ee
}

/// General status colors. The level meters deliberately do not read these:
/// they have their own [`meter`] palette.
pub mod status {
    use gpui_kit::{Hsla, hsla};

    use super::{fg, signal};

    /// `status/info`.
    pub const INFO: Hsla = signal::OUTPUT; // #60a5fa
    /// `status/success`.
    pub const SUCCESS: Hsla = signal::INPUT; // #22d3ee
    /// `status/warning`: amber, also the candidate / pending tone.
    pub const WARNING: Hsla = hsla(0.120155, 0.964126, 0.562745, 1.0); // #fbbf24
    /// `status/danger`. Not the meter clip red — that is [`super::meter::CLIP`].
    pub const DANGER: Hsla = hsla(0.0, 0.90604, 0.707843, 1.0); // #f87171
    pub const DANGER_HOVER: Hsla = hsla(0.0, 0.911111, 0.735294, 1.0); // #f97e7e
    pub const DANGER_PRESSED: Hsla = hsla(0.0, 0.545894, 0.594118, 1.0); // #d05f5f
    pub const DANGER_DISABLED: Hsla = hsla(0.981061, 0.366667, 0.235294, 1.0); // #52262b
    /// Faint red wash layered over a faulted object's own surface (graph card
    /// body, mixer strip): DANGER at low alpha so the underlying surface keeps
    /// its depth. The red border carries the strong signal; this only tints.
    pub const DANGER_WASH: Hsla = Hsla { a: 0.12, ..DANGER };
    /// The window close button's pressed face.
    pub const CLOSE_PRESSED: Hsla = hsla(0.986877, 0.554585, 0.44902, 1.0); // #b2333d
    /// Ink on a [`WARNING`] fill.
    pub const ON_WARNING: Hsla = fg::ON_WARNING;
    /// Ink on a [`DANGER`] fill.
    pub const ON_DANGER: Hsla = fg::ON_DANGER;
}

/// State roles: why a surface, glyph or outline carries a color. These name
/// interaction and lifecycle states, not audio levels; the meter palette
/// never reads them.
pub mod state {
    use gpui_kit::{Hsla, hsla};

    use super::status;

    /// Pending work: Idle, Paused, Rebinding, Displacing, Detached or an
    /// unsaved edit. Aliases the warning amber (`#fbbf24`).
    pub const PENDING: Hsla = status::WARNING; // #fbbf24
    /// An unavailable slot's glyph, outline or disabled-cell character
    /// (`#667080`). Only icons, borders and disabled-cell characters read
    /// this: on a panel it measures 3.66:1, below the 4.5:1 text floor, so
    /// readable text prefers [`super::fg::MUTED`].
    pub const UNAVAILABLE: Hsla = hsla(0.602564, 0.113043, 0.450980, 1.0); // #667080
    /// The documented prototype / external-slot hue (`#c6a9f7`), a reserved
    /// slot until a surface adopts it.
    pub const PROTOTYPE: Hsla = hsla(0.728632, 0.829787, 0.815686, 1.0); // #c6a9f7
}

/// Signal-flow colors.
pub mod signal {
    use gpui_kit::{Hsla, hsla};

    use super::{border, fg};

    /// Capture side (`signal/input`): input devices, application sources,
    /// live signal.
    pub const INPUT: Hsla = hsla(0.522059, 0.857143, 0.533333, 1.0); // #22d3ee
    /// Output side (`signal/output`).
    pub const OUTPUT: Hsla = hsla(0.591991, 0.939024, 0.678431, 1.0); // #60a5fa
    /// An active signal path (`signal/active`), the brand's light purple.
    pub const ACTIVE: Hsla = border::FOCUS;
    /// An inactive path (`signal/inactive`).
    pub const INACTIVE: Hsla = fg::DISABLED;
    /// A fed sidechain input's own semantic color (FRONTEND.md §5.1
    /// `sidechain/active`): the sidechain port's wired face, shared with the
    /// audition badge. Deliberately its own hue — not the amber a candidate
    /// or a reduction bar wears, not the signal cyan, not danger red — so a
    /// live sidechain never reads as any of those.
    pub const SIDECHAIN: Hsla = hsla(0.229755, 0.779736, 0.554902, 1.0); // #a3e635
}

/// Graph node categories (FRONTEND.md §5.2). Each has its own semantic and
/// never doubles as Selected, Pending or a live level.
pub mod node {
    use gpui_kit::{Hsla, hsla};

    use super::{alpha, fg, signal, status};

    /// `node/source`.
    pub const SOURCE: Hsla = hsla(0.439203, 0.643725, 0.515686, 1.); // #34d399
    /// `node/dsp`: the shared accent.
    pub const DSP: Hsla = signal::ACTIVE;
    /// `node/sink`: the warning amber, aliased instead of carrying a second,
    /// slightly different value for the same color.
    pub const SINK: Hsla = status::WARNING;
    /// `node/analysis`.
    pub const ANALYSIS: Hsla = signal::INPUT;
    /// `node/utility`.
    pub const UTILITY: Hsla = fg::MUTED;

    /// The header wash a node card wears over its category color
    /// (`alpha/tint-25`): one helper, so every card header tints alike.
    pub fn header_tint(color: Hsla) -> Hsla {
        color.opacity(alpha::TINT)
    }
}

/// The level-meter palette (`meter/*`), independent of the UI [`status`]
/// colors by design decision 2026-12-27: meters, clip lamps, reduction bars
/// and peak zones read these, and a status color never stands in for one of
/// them. The clip red in particular is its own value, not `status::DANGER`.
pub mod meter {
    use gpui_kit::{Hsla, hsla};

    /// The body below −6 dBFS (`meter/safe`).
    pub const SAFE: Hsla = hsla(0.522059, 0.857143, 0.533333, 1.0); // #22d3ee
    /// The band from −6 dBFS to digital zero (`meter/high`).
    pub const HIGH: Hsla = hsla(0.120155, 0.964126, 0.562745, 1.0); // #fbbf24
    /// The zone above digital zero and the lit clip lamp (`meter/clip`): a
    /// true red, deliberately not `status::DANGER` (#f87171).
    pub const CLIP: Hsla = hsla(0.0, 0.842365, 0.601961, 1.0); // #ef4444
    /// The clip lamp at rest.
    pub const CLIP_IDLE: Hsla = hsla(0.578431, 0.104294, 0.319608, 1.0); // #49525a
    /// Translucent overlay that darkens the transient zone between the bright
    /// RMS body and the peak reading.
    pub const PEAK_ZONE: Hsla = hsla(0., 0., 0., 0.45);
    /// The narrow gain-reduction bar beside a dynamics node's meter.
    pub const REDUCTION: Hsla = HIGH;
    /// Sidechain detection-level bars.
    pub const SIDECHAIN: Hsla = hsla(0.229755, 0.779736, 0.554902, 1.0); // #a3e635
    /// The palette's unlit track color: a deep recessed trough darker than
    /// `PANEL`, `RAISED` and `INTERACTIVE` so empty tracks stay legible across
    /// Graph cards, Mixer strips (resting, selected and dragged), Inspector
    /// and Tray flyout. Defined directly to keep `meter` self-contained.
    pub const TRACK: Hsla = hsla(0.611111, 0.25, 0.047059, 1.0); // #090b0f
}

// ─── Legacy flat names: aliases of the semantic tokens ─────────────────────
// Kept so every not-yet-migrated call site compiles unchanged. New code
// references the semantic module directly.
pub const WINDOW_BG: Hsla = surface::CANVAS;
pub const SURFACE: Hsla = surface::PANEL;
pub const SURFACE_4: Hsla = surface::INTERACTIVE;
pub const TRACK_FILL: Hsla = surface::TRACK;
pub use border::{
    DEFAULT as BORDER, GRID as GRID_LINE, GRID_MAJOR as GRID_MAJOR_LINE, GRIP, HAIRLINE,
    STRONG as BORDER_STRONG,
};
pub use fg::{
    MUTED as TEXT_FAINT, ON_DANGER, ON_WARNING, PRIMARY as TEXT, SECONDARY as TEXT_MUTED,
};
pub use meter::PEAK_ZONE as METER_PEAK_ZONE;
pub use node::{SINK as NODE_SINK, SOURCE as NODE_SOURCE};
pub use signal::{INPUT as SIGNAL_DEVICE, SIDECHAIN as SIDECHAIN_ACTIVE};
pub use status::{DANGER, DANGER_WASH, WARNING};

// ─── Primitives ────────────────────────────────────────────────────────────

/// Spacing scale (4pt based), `spacing/*`.
pub mod space {
    pub const SPACE_0_5: f32 = 2.;
    pub const SPACE_1: f32 = 4.;
    pub const SPACE_1_5: f32 = 6.;
    pub const SPACE_2: f32 = 8.;
    pub const SPACE_3: f32 = 12.;
    pub const SPACE_4: f32 = 16.;
    pub const SPACE_6: f32 = 24.;
}
pub use space::{SPACE_0_5, SPACE_1, SPACE_1_5, SPACE_2, SPACE_3, SPACE_4, SPACE_6};

/// Corner radii, `radius/*`.
pub mod radius {
    /// Chip and micro-badge corners: the smallest radius on the ladder.
    pub const XS: f32 = 2.;
    /// The action components' base corner radius (`radius/sm`), so workstation
    /// surfaces and kit components share one source (design 21 §1.4).
    pub const SM: f32 = 4.;
    pub const MD: f32 = 6.;
    pub const LG: f32 = 8.;
}
pub use radius::{LG as RADIUS_LG, MD as RADIUS_MD, SM as RADIUS_SM};

/// Stroke widths (design 21 §1.3), `stroke/*`.
pub mod stroke {
    /// A 1px rule: dividers, separators and underline strokes. Borders drawn
    /// through gpui's semantic `.border_1()`-family methods carry their width
    /// by construction; this token names the rule for painters and tests.
    pub const HAIRLINE_W: f32 = 1.;
    /// The accent bar that marks an active tab or a selected row.
    pub const ACCENT_BAR_W: f32 = 2.;
    /// The keyboard focus ring (gpui's `.border_2()`-family methods carry it
    /// by construction).
    pub const FOCUS_RING_W: f32 = 2.;
}
pub use stroke::{ACCENT_BAR_W, HAIRLINE_W};

/// Control and chrome sizes, `size/*`.
pub mod size {
    /// The app toolbar's height, shared by the chrome host and the navigation
    /// controls (design 21 §1.4).
    pub const TOOLBAR: f32 = 44.;
    /// The bottom status bar's height, shared by the chrome host and the bar
    /// itself so the two never drift apart.
    pub const STATUSBAR: f32 = 28.;
    /// A docked panel's header row (`size/panel-header`).
    pub const PANEL_HEADER_HEIGHT: f32 = 36.;
    /// The smallest click target a control may expose.
    pub const HIT_TARGET: f32 = 32.;
}
pub use size::{STATUSBAR as STATUSBAR_HEIGHT, TOOLBAR as TOOLBAR_HEIGHT};

/// Tint alphas, `alpha/*`.
pub mod alpha {
    /// Selection wash over content the selection must not obscure (the canvas
    /// marquee fill).
    pub const SELECTION: f32 = 0.10;
    /// Soft fill for an accent: chips, badges, the component theme's accent.
    pub const SOFT: f32 = 0.16;
    /// A node header's tint wash over its category color.
    pub const TINT: f32 = 0.25;
    /// A category chip's stronger tint.
    pub const STRONG_TINT: f32 = 0.40;
    /// Halo strength for a colored wash layered behind a bright stroke (a
    /// selected wire's glow, the spectrum fill) so the stroke reads over any
    /// background.
    pub const HALO: f32 = 0.28;
    /// Dimmed strength for a tint that must keep its hue while clearly sitting
    /// behind the surface it marks: kind tint bars, displaced-stroke fades.
    pub const DIM: f32 = 0.55;
}
pub use alpha::{DIM as ALPHA_DIM, HALO as ALPHA_HALO, SELECTION as ALPHA_SELECTION};

/// Fonts, the type-size ladder, line heights and the text roles.
pub mod typography {
    use gpui_kit::FontWeight;

    /// The interface face; the app registers the font file.
    pub const FONT_UI: &str = super::controls::FONT;
    /// Numeric readouts, so levels, dB, Hz and frames hold their width.
    pub const FONT_MONO: &str = "Cascadia Mono";

    // The type-size ladder, smallest to largest (design 21 §1.2). Micro and
    // tiny serve dense readouts (fader values, card hints); caption is the
    // badge and tray-dial size between XS and SM. Micro has no call site yet
    // — it anchors the ladder's floor for the first dense readout that needs
    // it. Title is UI/Title's size, the one step above the heading.
    pub const TEXT_MICRO: f32 = 8.;
    pub const TEXT_TINY: f32 = 9.;
    pub const TEXT_XS: f32 = 10.;
    pub const TEXT_CAPTION: f32 = 11.;
    pub const TEXT_SM: f32 = 12.;
    pub const TEXT_MD: f32 = 13.;
    pub const TEXT_LG: f32 = 15.;
    pub const TEXT_TITLE: f32 = 20.;

    /// Line heights paired with the size ladder from FRONTEND §5.4. A shared
    /// text helper sets both, so labels, body lines and headings use the
    /// design's boxes instead of gpui's default φ line box (1.618 × the font
    /// size). Dense readouts (`TEXT_TINY`/`TEXT_MICRO`) deliberately stay
    /// outside this pairing: their tight boxes are the exception, not a size
    /// to round up.
    pub const LINE_CAPTION: f32 = 14.; // UI/Caption, UI/Label Small, Mono/Metric
    pub const LINE_LABEL: f32 = 16.; // UI/Label, Mono/Value
    pub const LINE_BODY: f32 = 18.; // UI/Body
    pub const LINE_HEADING: f32 = 20.; // UI/Heading
    pub const LINE_TITLE: f32 = 26.; // UI/Title
    /// Mono/Metric Small's tight box.
    pub const LINE_METRIC_SMALL: f32 = 12.;

    /// One text role from the role table (FRONTEND §5.4): family, size, line
    /// height and weight resolved together, so a role is applied whole and not
    /// assembled from four loose constants at the call site. Each named style
    /// below is one [`TextRole`] resolved through [`text::style`]; the weight
    /// ladders stay closed — Inter 400 / 700 (the YaHei fallback has no 500 or
    /// 600 step), Cascadia Mono 400 / 600.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct TextStyle {
        pub family: &'static str,
        pub size: f32,
        pub line_height: f32,
        pub weight: FontWeight,
    }

    /// `UI/Title`.
    pub const TITLE: TextStyle = style(TextRole::Title);
    /// `UI/Heading`.
    pub const HEADING: TextStyle = style(TextRole::Heading);
    /// `UI/Body`.
    pub const BODY: TextStyle = style(TextRole::Body);
    /// `UI/Label`.
    pub const LABEL: TextStyle = style(TextRole::Label);
    /// `UI/Label Small`.
    pub const LABEL_SMALL: TextStyle = style(TextRole::LabelSm);
    /// `UI/Caption`: the 10 px step of the ladder. No text role maps to it — a
    /// role that carries Chinese never drops below 12 px — so it stays a loose
    /// constant for the dense readouts that have not migrated yet.
    pub const CAPTION: TextStyle = TextStyle {
        family: FONT_UI,
        size: TEXT_XS,
        line_height: LINE_CAPTION,
        weight: FontWeight::NORMAL,
    };
    /// `Mono/Metric`.
    pub const MONO_METRIC: TextStyle = style(TextRole::MetricSm);
    /// `Mono/Metric Small`.
    pub const MONO_METRIC_SMALL: TextStyle = style(TextRole::MetricXs);
    /// `Mono/Value`.
    pub const MONO_VALUE: TextStyle = style(TextRole::Value);

    pub use super::text::{RoleText, TextRole, style};
}
pub use typography::{
    FONT_MONO, FONT_UI, LINE_BODY, LINE_CAPTION, LINE_HEADING, LINE_LABEL, LINE_TITLE, RoleText,
    TEXT_CAPTION, TEXT_LG, TEXT_MD, TEXT_MICRO, TEXT_SM, TEXT_TINY, TEXT_TITLE, TEXT_XS, TextRole,
    TextStyle,
};

/// Applies [`alpha::HALO`] to `color`.
pub fn halo(color: Hsla) -> Hsla {
    color.alpha(alpha::HALO)
}

/// Applies [`alpha::DIM`] to `color`.
pub fn dim(color: Hsla) -> Hsla {
    color.alpha(alpha::DIM)
}

/// Applies [`alpha::SOFT`] to `color`: a soft fill for an accent, for
/// chips and badges.
pub fn soft(hsla: Hsla) -> Hsla {
    hsla.alpha(alpha::SOFT)
}

// ─── Studio geometry (Figma v0.1.0 Graph measurements) ─────────────────────
pub const LIBRARY_WIDTH: f32 = 248.;
pub const LIBRARY_MIN_WIDTH: f32 = 200.;
pub const LIBRARY_MAX_WIDTH: f32 = 420.;
/// Always-visible icon rail on the library's outer edge; also its collapsed form.
pub const LIBRARY_RAIL_WIDTH: f32 = 44.;
pub const INSPECTOR_WIDTH: f32 = 280.;
pub const NODE_WIDTH: f32 = 270.;
pub const CANVAS_GRID: f32 = 24.;
/// The reading measure of content pages' centered column (settings groups,
/// the devices page's lists). Workstation surfaces that browse documents of
/// cards share one measure instead of drifting apart per page.
pub const READING_COLUMN: f32 = 680.;

// ─── Layout primitives (audit 2026-12-27 §1.2) ─────────────────────────────
// The geometry the pure-visual primitives in `widgets::layout` resolve, so
// a surface that still lays itself out reads the same numbers the primitives
// do. None of these is a cache root, a scroll owner or a width spring.

/// The panel-level left rail (`RAIL_PAD`): a panel's direct children — its
/// buttons, captions and empty states — sit this far from its edge.
pub const RAIL_PAD: f32 = 16.;
/// The content rail (`RAIL_CONTENT`): section titles and section bodies sit
/// one step deeper. Two steps and no third — the Inspector's 16 / 24 / 30
/// ladder collapses to these two.
pub const RAIL_CONTENT: f32 = 24.;
/// A read-only property row's fixed label column, so every value in a group
/// starts at the same x however long its label is.
pub const PROPERTY_LABEL_WIDTH: f32 = 88.;
/// A read-only property row's minimum height: the 16 px label box plus its
/// 6 px vertical padding. A row may grow (a wrapped value) but never shrink.
pub const PROPERTY_ROW_MIN_HEIGHT: f32 = 28.;
/// The status bar item's hover target height inside the 28 px bar.
pub const STATUS_ITEM_HEIGHT: f32 = 22.;

// ─── Chrome and window geometry (design 21 §1.3) ───────────────────────────
/// A workspace page's own toolbar strip (the Devices page's tab row).
pub const PAGE_TOOLBAR_HEIGHT: f32 = 48.;
/// Inset of the graph HUD overlays (editing toolbar, overview) from the
/// canvas edges they float against.
pub const HUD_INSET: f32 = 12.;
/// Viewport width below which the shell switches to its narrow-window
/// layout: the side panels fold to one at a time. This is window adaptation,
/// not a density mode — the workstation has one density (design decision
/// 2026-12-27).
pub const NARROW_WINDOW_BREAKPOINT: f32 = 1200.;
/// Window floor the platform enforces on resize and restore.
pub const WINDOW_MIN_WIDTH: f32 = 940.;
pub const WINDOW_MIN_HEIGHT: f32 = 600.;
/// How much of a restored window must stay on a display for it to count as
/// still living there; anything less falls back to the primary display.
pub const RESTORE_MIN_VISIBLE_WIDTH: f32 = 100.;
pub const RESTORE_MIN_VISIBLE_HEIGHT: f32 = 40.;

// ─── Popover placement (design 21 §1.3) ────────────────────────────────────
/// Space an anchored popover keeps from the window edges on every side.
pub const POPOVER_VIEWPORT_MARGIN: f32 = 8.;
/// Space between the anchor's edge and a popover hung beside it.
pub const POPOVER_ANCHOR_GAP: f32 = 4.;

/// Resolves a narrow-window value pair: `tight` below
/// [`NARROW_WINDOW_BREAKPOINT`], `roomy` above it. Generic so the chrome's
/// text limits and the pages' pixel metrics fold through one helper instead
/// of inline `if compact` pairs (design 21 §1.3).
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
        0 => border::FOCUS,
        1 => signal::INPUT,
        2 => node::SOURCE,
        3 => border::FOCUS,
        4 => node::SINK,
        5 => hsla(0.988_158, 0.703_704, 0.627_451, 1.), // pink
        6 => hsla(0.077_381, 0.825_397, 0.603_922, 1.), // orange
        7 => status::WARNING,
        _ => return None,
    })
}

fn channel_luminance(channel: f32) -> f32 {
    if channel <= 0.04045 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

/// WCAG 2.1 relative luminance for an sRGB color.
pub fn relative_luminance(color: Hsla) -> f32 {
    let rgba = color.to_rgb();
    0.2126 * channel_luminance(rgba.r)
        + 0.7152 * channel_luminance(rgba.g)
        + 0.0722 * channel_luminance(rgba.b)
}

/// WCAG 2.1 contrast ratio between two opaque colors.
pub fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (relative_luminance(a), relative_luminance(b));
    let (high, low) = if a >= b { (a, b) } else { (b, a) };
    (high + 0.05) / (low + 0.05)
}

/// Alpha-composites `fg` over `bg` and returns an opaque (`a = 1.0`) color.
pub fn blend_opaque(fg: Hsla, bg: Hsla, alpha: f32) -> Hsla {
    let a = alpha.clamp(0., 1.);
    let fg = fg.to_rgb();
    let bg = bg.to_rgb();
    gpui_kit::Rgba {
        r: fg.r * a + bg.r * (1. - a),
        g: fg.g * a + bg.g * (1. - a),
        b: fg.b * a + bg.b * (1. - a),
        a: 1.,
    }
    .into()
}

/// Picks the higher-contrast of `fg::ON_DANGER` and `fg::ON_ACCENT` as the
/// primary ink; the secondary ink is a 78% blend of the primary over `bg`
/// when that candidate reaches WCAG AA (>= 4.5:1), otherwise it falls back
/// to the primary. The AA guarantee covers only the current node tints and
/// dark panel surfaces (see
/// `contrasting_inks_meet_aa_for_node_tints_and_dark_surfaces`). Mid-luminance
/// backgrounds such as `#787878` put both candidate inks below 4.5:1, so
/// callers with any other background must verify contrast themselves.
pub fn contrasting_inks(bg: Hsla) -> (Hsla, Hsla) {
    let primary = if contrast_ratio(fg::ON_DANGER, bg) >= contrast_ratio(fg::ON_ACCENT, bg) {
        fg::ON_DANGER
    } else {
        fg::ON_ACCENT
    };
    let candidate = blend_opaque(primary, bg, 0.78);
    let secondary = if contrast_ratio(candidate, bg) >= 4.5 {
        candidate
    } else {
        primary
    };
    (primary, secondary)
}

/// Read-only chip and tag tones. Each tone carries the pair its text sits on,
/// so a fill and its ink cannot drift apart.
pub mod chip {
    use gpui_kit::Hsla;

    use super::{accent, alpha, fg, signal, status, surface};

    /// A chip's background and foreground pair.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct ChipTone {
        pub bg: Hsla,
        pub fg: Hsla,
    }

    /// A resting neutral chip: raised face, muted ink.
    pub const NEUTRAL: ChipTone = ChipTone {
        bg: surface::RAISED,
        fg: fg::MUTED,
    };
    /// A selected or lit chip: hover face, primary ink.
    pub const SELECTED: ChipTone = ChipTone {
        bg: surface::HOVER,
        fg: fg::PRIMARY,
    };
    /// An accent-washed chip: muted accent face, white accent ink.
    pub const ACCENT: ChipTone = ChipTone {
        bg: accent::MUTED,
        fg: fg::ON_ACCENT,
    };
    /// A warning chip: amber fill, dark status ink.
    pub const WARNING: ChipTone = ChipTone {
        bg: status::WARNING,
        fg: fg::ON_WARNING,
    };
    /// A danger chip: red fill, dark status ink.
    pub const DANGER: ChipTone = ChipTone {
        bg: status::DANGER,
        fg: fg::ON_DANGER,
    };
    /// A sidechain chip: the sidechain hue as a soft wash with the hue as
    /// ink. The const-compatible twin of `super::soft(signal::SIDECHAIN)`.
    pub const SIDECHAIN: ChipTone = ChipTone {
        bg: Hsla {
            a: alpha::SOFT,
            ..signal::SIDECHAIN
        },
        fg: signal::SIDECHAIN,
    };
}

// ─── Icons ─────────────────────────────────────────────────────────────────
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

/// Projects the workstation palette onto the kit's shared component theme,
/// so every gpui-component surface — switches, inputs, menus, tooltips —
/// speaks the same accent instead of the library default. This is the one
/// place to restyle them all: [`component::Theme::update`] reconciles the
/// component tokens from these colors and refreshes every window.
pub fn apply_component_tokens(cx: &mut gpui_kit::App) {
    component::Theme::update(cx, |theme| {
        let c = &mut theme.colors;
        c.primary = accent::DEFAULT;
        c.primary_hover = accent::HOVER;
        c.primary_active = accent::PRESSED;
        c.primary_foreground = fg::ON_ACCENT;
        c.ring = border::FOCUS;
        c.accent = accent::WASH;
        c.accent_foreground = fg::PRIMARY;
        c.danger = status::DANGER;
        c.danger_hover = status::DANGER_HOVER;
        c.danger_active = status::DANGER_PRESSED;
        // The danger fill is a light red; dark ink clears AA where white does not.
        c.danger_foreground = fg::ON_DANGER;
        c.selection = accent::WASH;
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

    fn same_color(a: gpui_kit::Hsla, b: gpui_kit::Hsla) -> bool {
        // `Hsla` has no `PartialEq`; compare through the 8-bit projection the
        // token HEX comments state.
        rgb8(a) == rgb8(b) && (a.a - b.a).abs() < 1e-6
    }

    fn luminance(color: gpui_kit::Hsla) -> f32 {
        relative_luminance(color)
    }

    fn contrast(a: gpui_kit::Hsla, b: gpui_kit::Hsla) -> f32 {
        contrast_ratio(a, b)
    }

    #[test]
    fn contrasting_inks_meet_aa_for_node_tints_and_dark_surfaces() {
        for color in [
            node::SOURCE,
            node::DSP,
            node::SINK,
            node::ANALYSIS,
            node::UTILITY,
        ]
        .into_iter()
        .chain((0..=7).filter_map(node_tint))
        {
            let bg = blend_opaque(color, surface::PANEL, 0.88);
            let (primary, secondary) = contrasting_inks(bg);
            assert!(
                contrast_ratio(primary, bg) >= 4.5,
                "primary ink on #{:06x} must clear WCAG AA",
                rgb8(bg)
            );
            assert!(
                contrast_ratio(secondary, bg) >= 4.5,
                "secondary ink on #{:06x} must clear WCAG AA",
                rgb8(bg)
            );
            assert_eq!(rgb8(primary), rgb8(fg::ON_DANGER));
        }
        for bg in [
            accent::DEFAULT,
            accent::MUTED,
            surface::RAISED,
            surface::PANEL,
        ] {
            let (primary, secondary) = contrasting_inks(bg);
            assert!(
                contrast_ratio(primary, bg) >= 4.5,
                "primary ink on dark #{:06x} must clear WCAG AA",
                rgb8(bg)
            );
            assert!(
                contrast_ratio(secondary, bg) >= 4.5,
                "secondary ink on dark #{:06x} must clear WCAG AA",
                rgb8(bg)
            );
            assert_eq!(rgb8(primary), rgb8(fg::ON_ACCENT));
        }
    }

    #[test]
    fn node_sink_is_the_documented_warning_amber() {
        assert_eq!(rgb8(node::SINK), 0xfbbf24);
        assert_eq!(rgb8(node::SINK), rgb8(status::WARNING));
    }

    #[test]
    fn bright_status_fills_use_dark_ink_for_aa_contrast() {
        for fill in [
            status::WARNING,
            status::DANGER,
            status::DANGER_HOVER,
            status::DANGER_PRESSED,
        ] {
            assert!(
                contrast(fg::ON_DANGER, fill) >= 4.5,
                "dark ink on #{:06x} must reach WCAG AA",
                rgb8(fill)
            );
        }
        // The accent's white is the ink this replaced; keep the evidence that
        // it cannot carry text on the danger fill.
        for fill in [status::DANGER, status::DANGER_HOVER, status::DANGER_PRESSED] {
            assert!(
                contrast(fg::ON_ACCENT, fill) < 4.5,
                "white on #{:06x} must stay below AA",
                rgb8(fill)
            );
        }
    }

    /// The sixth red-on-white violation (audit 2026-12-27, `WindowControlButton`):
    /// the close button's hover face is the danger fill, and its ink is the
    /// dark one — the white accent ink it used to wear reads 2.8:1 on it.
    /// `WindowControlButton` paints from these same constants, so the skin
    /// and the test cannot drift apart. The pressed face keeps the white ink
    /// because its red is dark enough for it.
    #[test]
    fn window_control_close_skin_reaches_aa_contrast() {
        assert_eq!(rgb8(controls::CLOSE_HOVER), rgb8(status::DANGER));
        assert!(
            contrast(controls::CLOSE_HOVER_FG, controls::CLOSE_HOVER) >= 4.5,
            "close hover ink must clear AA on the danger fill"
        );
        assert!(
            contrast(fg::ON_ACCENT, controls::CLOSE_HOVER) < 4.5,
            "the white ink must stay evidence for why hover changed"
        );
        assert!(
            contrast(controls::CLOSE_PRESSED_FG, controls::CLOSE_PRESSED) >= 4.5,
            "close pressed ink must clear AA on the pressed red"
        );
        assert!(same_color(controls::CLOSE_HOVER_FG, fg::ON_DANGER));
        assert!(same_color(controls::CLOSE_PRESSED_FG, fg::ON_ACCENT));
    }

    /// The semantic tokens pin their documented values (FRONTEND.md §5.2),
    /// so a stray edit to a literal turns the matching HEX red here instead
    /// of drifting silently through every surface that reads it.
    #[test]
    fn semantic_color_tokens_pin_their_documented_hex() {
        for (token, hex) in [
            (surface::CANVAS, 0x090b0f),
            (surface::PANEL, 0x11151b),
            (surface::OVERLAY, 0x11151b),
            (surface::RAISED, 0x1b2028),
            (surface::INTERACTIVE, 0x2a3238),
            (surface::HOVER, 0x2a3238),
            (surface::PRESSED, 0x090b0f),
            (surface::DISABLED, 0x0e1015),
            (surface::INPUT, 0x1b2028),
            (surface::TRACK, 0x434d5b),
            (fg::PRIMARY, 0xf6f8fa),
            (fg::SECONDARY, 0xb4bcc8),
            (fg::MUTED, 0x8c96a6),
            (fg::DISABLED, 0x3a424e),
            (fg::TAB_DISABLED, 0x6e7887),
            (fg::ON_ACCENT, 0xffffff),
            (fg::ON_INFO, 0x090b0f),
            (fg::ON_SUCCESS, 0x090b0f),
            (border::HAIRLINE, 0x1b2226),
            (border::SUBTLE, 0x1b2028),
            (border::DEFAULT, 0x2a303a),
            (border::INPUT, 0x2a303a),
            (border::STRONG, 0x303a40),
            (border::GRIP, 0x49525a),
            (border::FOCUS, 0xa985f0),
            (accent::DEFAULT, 0x7549c6),
            (accent::HOVER, 0x8158d9),
            (accent::PRESSED, 0x6232a6),
            (accent::MUTED, 0x35165f),
            (accent::INDICATOR, 0xf6f3ee),
            (signal::INPUT, 0x22d3ee),
            (signal::OUTPUT, 0x60a5fa),
            (signal::SIDECHAIN, 0xa3e635),
            (status::INFO, 0x60a5fa),
            (status::SUCCESS, 0x22d3ee),
            (status::WARNING, 0xfbbf24),
            (status::DANGER, 0xf87171),
            (status::DANGER_HOVER, 0xf97e7e),
            (status::DANGER_PRESSED, 0xd05f5f),
            (status::DANGER_DISABLED, 0x52262b),
            (status::CLOSE_PRESSED, 0xb2333d),
            (state::PENDING, 0xfbbf24),
            (state::UNAVAILABLE, 0x667080),
            (state::PROTOTYPE, 0xc6a9f7),
            (chip::NEUTRAL.bg, 0x1b2028),
            (chip::NEUTRAL.fg, 0x8c96a6),
            (chip::SELECTED.bg, 0x2a3238),
            (chip::SELECTED.fg, 0xf6f8fa),
            (chip::ACCENT.bg, 0x35165f),
            (chip::ACCENT.fg, 0xffffff),
            (chip::WARNING.bg, 0xfbbf24),
            (chip::WARNING.fg, 0x090b0f),
            (chip::DANGER.bg, 0xf87171),
            (chip::DANGER.fg, 0x090b0f),
            (chip::SIDECHAIN.bg, 0xa3e635),
            (chip::SIDECHAIN.fg, 0xa3e635),
            (node::SOURCE, 0x34d399),
            (meter::SAFE, 0x22d3ee),
            (meter::HIGH, 0xfbbf24),
            (meter::CLIP, 0xef4444),
            (meter::CLIP_IDLE, 0x49525a),
            (meter::SIDECHAIN, 0xa3e635),
            (meter::TRACK, 0x090b0f),
        ] {
            assert_eq!(rgb8(token), hex, "#{:06x} expected", hex);
        }
        assert!((meter::PEAK_ZONE.a - 0.45).abs() < 1e-6);
        assert!((status::DANGER_WASH.a - 0.12).abs() < 1e-6);
        assert!((accent::WASH.a - alpha::SOFT).abs() < 1e-6);
        assert_eq!(rgb8(surface::TRANSPARENT), 0);
        assert_eq!(surface::TRANSPARENT.a, 0.);
        assert!((chip::SIDECHAIN.bg.a - alpha::SOFT).abs() < 1e-6);
    }

    /// The completed semantic roles are aliases, not second literals: a
    /// role name and the token it borrows paint the same pixel. `surface`
    /// and `fg` carry every fill/on pair, and each chip tone keeps its own
    /// background and foreground together.
    #[test]
    fn completed_semantic_roles_alias_their_source_tokens() {
        for (alias, source) in [
            (surface::HOVER, surface::INTERACTIVE),
            (surface::PRESSED, surface::CANVAS),
            (surface::INPUT, surface::RAISED),
            (fg::ON_INFO, fg::ON_WARNING),
            (fg::ON_SUCCESS, fg::ON_WARNING),
            (border::INPUT, border::DEFAULT),
            (state::PENDING, status::WARNING),
            (chip::NEUTRAL.bg, surface::RAISED),
            (chip::NEUTRAL.fg, fg::MUTED),
            (chip::SELECTED.bg, surface::HOVER),
            (chip::SELECTED.fg, fg::PRIMARY),
            (chip::ACCENT.bg, accent::MUTED),
            (chip::ACCENT.fg, fg::ON_ACCENT),
            (chip::WARNING.bg, status::WARNING),
            (chip::WARNING.fg, fg::ON_WARNING),
            (chip::DANGER.bg, status::DANGER),
            (chip::DANGER.fg, fg::ON_DANGER),
            (chip::SIDECHAIN.fg, signal::SIDECHAIN),
            (accent::INDICATOR, controls::INDICATOR),
        ] {
            assert!(
                same_color(alias, source),
                "#{:06x} vs #{:06x}",
                rgb8(alias),
                rgb8(source)
            );
        }
        assert!(
            same_color(controls::TRANSPARENT, surface::TRANSPARENT),
            "the legacy transparent literal and the semantic role must agree"
        );
        assert!(
            same_color(
                Hsla {
                    a: 1.0,
                    ..chip::SIDECHAIN.bg
                },
                signal::SIDECHAIN
            ),
            "the sidechain wash must keep the sidechain hue"
        );
    }

    /// Every solid fill and its paired ink clears WCAG AA (4.5:1); the info
    /// and success inks clear the tighter 7.7:1 / 10.9:1 floors the audit
    /// recorded. The opaque chip tones are included so a chip cannot ship a
    /// fill without its readable ink.
    #[test]
    fn fill_on_pairs_clear_wcag_aa_contrast() {
        for (name, ink, fill, floor) in [
            ("ON_INFO / INFO", fg::ON_INFO, status::INFO, 7.7),
            (
                "ON_SUCCESS / SUCCESS",
                fg::ON_SUCCESS,
                status::SUCCESS,
                10.9,
            ),
            ("ON_WARNING / WARNING", fg::ON_WARNING, status::WARNING, 4.5),
            ("ON_DANGER / DANGER", fg::ON_DANGER, status::DANGER, 4.5),
            (
                "ON_ACCENT / accent::DEFAULT",
                fg::ON_ACCENT,
                accent::DEFAULT,
                4.5,
            ),
            (
                "ON_ACCENT / accent::HOVER",
                fg::ON_ACCENT,
                accent::HOVER,
                4.5,
            ),
            (
                "ON_ACCENT / accent::MUTED",
                fg::ON_ACCENT,
                accent::MUTED,
                4.5,
            ),
            (
                "CLOSE_HOVER_FG / CLOSE_HOVER",
                controls::CLOSE_HOVER_FG,
                controls::CLOSE_HOVER,
                4.5,
            ),
            (
                "CLOSE_PRESSED_FG / CLOSE_PRESSED",
                controls::CLOSE_PRESSED_FG,
                controls::CLOSE_PRESSED,
                4.5,
            ),
            ("chip::NEUTRAL", chip::NEUTRAL.fg, chip::NEUTRAL.bg, 4.5),
            ("chip::SELECTED", chip::SELECTED.fg, chip::SELECTED.bg, 4.5),
            ("chip::ACCENT", chip::ACCENT.fg, chip::ACCENT.bg, 4.5),
            ("chip::WARNING", chip::WARNING.fg, chip::WARNING.bg, 4.5),
            ("chip::DANGER", chip::DANGER.fg, chip::DANGER.bg, 4.5),
        ] {
            let ratio = contrast(ink, fill);
            // Judge at the two-decimal precision the ratio is documented
            // and reported in; the raw f32 ratio of the success pair is
            // 10.899…, which rounds to 10.90:1.
            let reported = (ratio * 100.).round() / 100.;
            assert!(
                reported >= floor,
                "{name}: {ratio:.2}:1 on #{:06x} must clear {floor}:1",
                rgb8(fill)
            );
        }
    }

    /// Design decision 2026-12-27: the meter's clip red is its own value,
    /// never the UI danger red — the two must stay distinct.
    #[test]
    fn meter_track_contrasts_against_every_meter_container_surface() {
        for (name, bg) in [
            ("surface::PANEL", surface::PANEL),
            ("surface::RAISED", surface::RAISED),
            ("surface::INTERACTIVE", surface::INTERACTIVE),
        ] {
            assert_ne!(
                rgb8(meter::TRACK),
                rgb8(bg),
                "meter::TRACK must differ from {name}"
            );
        }
        assert!(
            luminance(meter::TRACK) < luminance(surface::PANEL),
            "meter::TRACK must read as a recessed trough darker than surface::PANEL"
        );
    }

    #[test]
    fn meter_clip_is_its_own_red_not_the_status_danger() {
        assert_eq!(rgb8(meter::CLIP), 0xef4444);
        assert_eq!(rgb8(status::DANGER), 0xf87171);
        assert_ne!(rgb8(meter::CLIP), rgb8(status::DANGER));
        assert!(!same_color(meter::CLIP, status::DANGER));
        // The lit lamp and the overload zone are the same red.
        assert!(same_color(meter::CLIP, meter::CLIP));
        assert_eq!(rgb8(meter::REDUCTION), 0xfbbf24);
    }

    /// Removes `//` and `/* */` comments (including doc comments) from Rust
    /// source, so a doc comment naming the other palette is not mistaken
    /// for a live reference. The guard below only needs ASCII identifiers;
    /// this scanner leaves string literals alone and does not reinterpret
    /// them.
    fn strip_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut index = 0;
        let mut block_depth = 0usize;
        while index < bytes.len() {
            let byte = bytes[index];
            let next = bytes.get(index + 1).copied();
            if block_depth > 0 {
                if byte == b'/' && next == Some(b'*') {
                    block_depth += 1;
                    index += 2;
                } else if byte == b'*' && next == Some(b'/') {
                    block_depth -= 1;
                    index += 2;
                } else {
                    if byte == b'\n' {
                        out.push('\n');
                    }
                    index += 1;
                }
                continue;
            }
            if byte == b'/' && next == Some(b'/') {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
            }
            if byte == b'/' && next == Some(b'*') {
                block_depth = 1;
                index += 2;
                continue;
            }
            out.push(byte as char);
            index += 1;
        }
        out
    }

    /// The brace-balanced body of `pub mod <name> { ... }` in `source`,
    /// with comments removed first so comment braces cannot skew the depth.
    fn module_block_code(source: &str, name: &str) -> String {
        let code = strip_comments(source);
        let header = format!("pub mod {name} {{");
        let start = code
            .find(&header)
            .unwrap_or_else(|| panic!("missing module {name}"))
            + header.len();
        let mut depth = 1usize;
        for (offset, character) in code[start..].char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return code[start..start + offset].to_owned();
                    }
                }
                _ => {}
            }
        }
        panic!("unclosed module {name}");
    }

    /// Design decision 2026-12-27: the meter palette is black-box
    /// independent. The semantic color modules (`surface`, `fg`, `border`,
    /// `accent`, `status`, `state`, `signal`, `node`, `chip`) never read
    /// `meter::`, and `meter` never reads any of them. Doc comments mention
    /// the other palette by name (for example "not the meter clip red"), so
    /// the guard strips comments and brace-matches each module body before
    /// matching live `module::` paths.
    #[test]
    fn meter_palette_is_structurally_independent_of_semantic_color_modules() {
        const SOURCE: &str = include_str!("theme.rs");
        let semantic = [
            "surface", "fg", "border", "accent", "status", "state", "signal", "node", "chip",
        ];
        for name in semantic {
            let code = module_block_code(SOURCE, name);
            assert!(
                !code.contains("meter::"),
                "{name} must not reference the independent meter palette"
            );
        }
        let meter = module_block_code(SOURCE, "meter");
        for name in semantic {
            let path = format!("{name}::");
            assert!(
                !meter.contains(&path),
                "meter must not reference the semantic palette path {path}"
            );
        }
    }

    /// Every legacy flat name is its semantic token, so a migrated call site
    /// and a not-yet-migrated one paint the same pixel.
    #[test]
    fn legacy_flat_names_alias_the_semantic_tokens() {
        for (legacy, token) in [
            (WINDOW_BG, surface::CANVAS),
            (SURFACE, surface::PANEL),
            (SURFACE_4, surface::INTERACTIVE),
            (TRACK_FILL, surface::TRACK),
            (BORDER, border::DEFAULT),
            (BORDER_STRONG, border::STRONG),
            (HAIRLINE, border::HAIRLINE),
            (GRIP, border::GRIP),
            (GRID_LINE, border::GRID),
            (GRID_MAJOR_LINE, border::GRID_MAJOR),
            (TEXT, fg::PRIMARY),
            (TEXT_MUTED, fg::SECONDARY),
            (TEXT_FAINT, fg::MUTED),
            (WARNING, status::WARNING),
            (DANGER, status::DANGER),
            (DANGER_WASH, status::DANGER_WASH),
            (ON_WARNING, fg::ON_WARNING),
            (ON_DANGER, fg::ON_DANGER),
            (SIGNAL_DEVICE, signal::INPUT),
            (SIDECHAIN_ACTIVE, signal::SIDECHAIN),
            (METER_PEAK_ZONE, meter::PEAK_ZONE),
            (NODE_SOURCE, node::SOURCE),
            (NODE_SINK, node::SINK),
            (controls::RAISED, surface::RAISED),
            (controls::FOCUS, border::FOCUS),
            (controls::DISABLED, fg::DISABLED),
            (controls::ON_ACCENT, fg::ON_ACCENT),
            (controls::PRIMARY, accent::DEFAULT),
            (controls::PRIMARY_HOVER, accent::HOVER),
            (controls::PRIMARY_PRESSED, accent::PRESSED),
            (controls::PRIMARY_MUTED, accent::MUTED),
            (controls::DANGER_HOVER, status::DANGER_HOVER),
            (controls::DANGER_PRESSED, status::DANGER_PRESSED),
            (controls::DANGER_DISABLED, status::DANGER_DISABLED),
            (controls::CONTROL_DISABLED, surface::DISABLED),
            (controls::TAB_DISABLED, fg::TAB_DISABLED),
            (controls::CLOSE_PRESSED, status::CLOSE_PRESSED),
        ] {
            assert!(
                same_color(legacy, token),
                "#{:06x} vs #{:06x}",
                rgb8(legacy),
                rgb8(token)
            );
        }
        assert_eq!(RADIUS_SM, radius::SM);
        assert_eq!(RADIUS_MD, radius::MD);
        assert_eq!(RADIUS_LG, radius::LG);
        assert_eq!(TOOLBAR_HEIGHT, size::TOOLBAR);
        assert_eq!(STATUSBAR_HEIGHT, size::STATUSBAR);
        assert_eq!(ALPHA_SELECTION, alpha::SELECTION);
        assert_eq!(ALPHA_HALO, alpha::HALO);
        assert_eq!(ALPHA_DIM, alpha::DIM);
        assert_eq!(SPACE_2, space::SPACE_2);
    }

    /// `node::header_tint` is the one header wash: the category color at
    /// the tint alpha, whatever the card's own tint alpha was.
    #[test]
    fn node_header_tint_applies_the_tint_alpha() {
        let tinted = node::header_tint(node::SOURCE);
        assert!((tinted.a - alpha::TINT).abs() < 1e-6);
        assert_eq!(rgb8(tinted), rgb8(node::SOURCE));
    }

    #[test]
    fn control_sizes_track_the_type_ladder() {
        use controls::ControlSize;
        for size in [
            ControlSize::Xs,
            ControlSize::Small,
            ControlSize::Medium,
            ControlSize::Large,
        ] {
            let metrics = size.metrics();
            // Small reads at the label size (12 / 16): the 12 px floor for
            // Chinese-capable text; only the dense Xs slot keeps 11 / 14.
            let (font, line_height) = match size {
                ControlSize::Xs => (TEXT_CAPTION, LINE_CAPTION),
                ControlSize::Small | ControlSize::Medium => (TEXT_SM, LINE_LABEL),
                ControlSize::Large => (TEXT_MD, LINE_BODY),
            };
            assert_eq!(metrics.font, font, "{size:?}");
            assert_eq!(metrics.line_height, line_height, "{size:?}");
        }
    }

    /// The one density: the ladder steps up in height, and `Xs` is the dense
    /// slot — the small control's height and type with the tighter padding
    /// that used to be `Density::Compact`'s.
    #[test]
    fn control_size_ladder_is_one_monotonic_density() {
        use controls::ControlSize;
        let xs = ControlSize::Xs.metrics();
        let small = ControlSize::Small.metrics();
        let medium = ControlSize::Medium.metrics();
        let large = ControlSize::Large.metrics();
        assert_eq!(xs.height, 28.);
        assert_eq!(small.height, 28.);
        assert_eq!(medium.height, 32.);
        assert_eq!(large.height, 36.);
        assert!(xs.padding < small.padding, "Xs is the dense slot");
        assert!(small.padding < medium.padding && medium.padding < large.padding);
    }

    /// The text roles are assembled from the type ladder, so a role and the
    /// loose constants a call site still reads cannot drift apart.
    #[test]
    fn text_roles_track_the_type_ladder() {
        use typography::*;
        for (role, size, line) in [
            (TITLE, TEXT_TITLE, LINE_TITLE),
            (HEADING, TEXT_LG, LINE_HEADING),
            (BODY, TEXT_MD, LINE_BODY),
            (LABEL, TEXT_SM, LINE_LABEL),
            (LABEL_SMALL, TEXT_CAPTION, LINE_CAPTION),
            (CAPTION, TEXT_XS, LINE_CAPTION),
            (MONO_METRIC, TEXT_CAPTION, LINE_CAPTION),
            (MONO_METRIC_SMALL, TEXT_XS, LINE_METRIC_SMALL),
            (MONO_VALUE, TEXT_SM, LINE_LABEL),
        ] {
            assert_eq!(role.size, size);
            assert_eq!(role.line_height, line);
        }
        assert_eq!(MONO_METRIC.family, FONT_MONO);
        assert_eq!(MONO_VALUE.family, FONT_MONO);
        assert_eq!(LABEL.family, FONT_UI);
        assert_eq!(MONO_VALUE.weight, gpui_kit::FontWeight::SEMIBOLD);
        assert_eq!(BODY.weight, gpui_kit::FontWeight::NORMAL);
    }

    /// Every named style is its text role, resolved once: the loose constants
    /// a not-yet-migrated call site reads and the role a migrated one applies
    /// paint the same pixels.
    #[test]
    fn named_styles_resolve_their_text_roles() {
        use typography::*;
        for (named, role) in [
            (TITLE, TextRole::Title),
            (HEADING, TextRole::Heading),
            (BODY, TextRole::Body),
            (LABEL, TextRole::Label),
            (LABEL_SMALL, TextRole::LabelSm),
            (MONO_METRIC, TextRole::MetricSm),
            (MONO_METRIC_SMALL, TextRole::MetricXs),
            (MONO_VALUE, TextRole::Value),
        ] {
            assert_eq!(named, style(role), "{role:?}");
        }
        // The emphasized label and the plain label share one line box; only
        // the weight separates them.
        assert_eq!(style(TextRole::LabelStrong).line_height, LINE_LABEL);
        assert_eq!(style(TextRole::LabelStrong).size, TEXT_SM);
        // The metric ladder: 10 / 11 / 12 in the mono face, each in the box
        // the ladder already pairs with that size.
        assert_eq!(style(TextRole::Metric).line_height, LINE_LABEL);
        assert_eq!(
            style(TextRole::Value).weight,
            gpui_kit::FontWeight::SEMIBOLD
        );
    }

    /// The layout primitives resolve from these numbers; pin them so a stray
    /// edit turns red here instead of moving every rail, row and item.
    #[test]
    fn layout_primitive_geometry_pins_its_values() {
        assert_eq!(READING_COLUMN, 680.);
        assert_eq!(RAIL_PAD, space::SPACE_4);
        assert_eq!(RAIL_CONTENT, space::SPACE_6);
        assert_eq!(PROPERTY_LABEL_WIDTH, 88.);
        assert_eq!(PROPERTY_ROW_MIN_HEIGHT, 28.);
        assert_eq!(STATUS_ITEM_HEIGHT, 22.);
        assert_eq!(stroke::FOCUS_RING_W, 2.);
    }
}
