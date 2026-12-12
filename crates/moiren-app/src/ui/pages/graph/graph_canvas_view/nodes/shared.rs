use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, BorderStyle, Bounds, Font, FontWeight, Hsla, PaintQuad, Pixels, RenderImage, ShapedLine,
    TextRun, Window, font, point, px,
};

use crate::ui::pages::graph::graph_canvas::{CanvasFrame, TextLayout};
use crate::ui::theme;
use moiren_windows_audio::session_mixer::ApplicationIcon;

const TEXT_STEPS_PER_PIXEL: f32 = 4.;

/// The canvas painters' shaping style. Geometry follows the exact zoom, but
/// text uses quarter-pixel sizes so nearby gesture frames share both shaped
/// lines and GPUI's size-keyed raster bounds and glyph atlas entries.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub(super) struct ShapeStyle {
    size_bits: u32,
    family: &'static str,
    weight_bits: u32,
    color: [u32; 4],
}

impl ShapeStyle {
    pub(super) fn new(
        font_size: f32,
        family: &'static str,
        weight: FontWeight,
        color: Hsla,
    ) -> Self {
        Self {
            size_bits: ((font_size * TEXT_STEPS_PER_PIXEL).round().max(1.) / TEXT_STEPS_PER_PIXEL)
                .to_bits(),
            family,
            weight_bits: weight.0.to_bits(),
            color: [
                color.h.to_bits(),
                color.s.to_bits(),
                color.l.to_bits(),
                color.a.to_bits(),
            ],
        }
    }

    fn font(&self) -> Font {
        Font {
            weight: FontWeight(f32::from_bits(self.weight_bits)),
            ..font(self.family)
        }
    }

    fn color(&self) -> Hsla {
        let [h, s, l, a] = self.color.map(f32::from_bits);
        Hsla { h, s, l, a }
    }
}

/// One text's shaped variants: the full line plus, per available width that
/// actually forced a truncation, the fitted line. Most labels never
/// overflow, so the truncation list stays empty; an overflowing label
/// reflows only when its width really changed (audit A-1: "宽度没变就不重排").
struct ShapeVariants {
    full: ShapedLine,
    truncated: Vec<(u32, ShapedLine)>,
}

/// The canvas text shaping cache (audit A-1). Card paints shape 2-6 labels
/// each, and the cached canvas re-paints on every rebuild while the hot
/// layer paints every frame — without a cache the same (text, style) lines
/// re-shape, and overflowing titles re-run the truncation binary search, on
/// every display frame. Keyed by the exact text, then by the style it is
/// shaped at, so the same label at nearby zooms reuses its line as long as
/// the rounded font size is unchanged. Fit still uses the live canvas width.
#[derive(Default)]
pub(in crate::ui) struct CanvasShapes {
    lines: HashMap<Arc<str>, HashMap<ShapeStyle, ShapeVariants>>,
    entries: usize,
    /// Test census: real shaper runs (full lines and truncation probes).
    #[cfg(feature = "gpui-test")]
    pub(in crate::ui) shapes: usize,
    /// Test census: track rows the cached painter drew.
    #[cfg(feature = "gpui-test")]
    pub(in crate::ui) rows_painted: usize,
    pub(in crate::ui) preview_zoom: Option<f32>,
    application_icons: HashMap<usize, (std::sync::Weak<ApplicationIcon>, Arc<RenderImage>)>,
    /// Decoded covers, keyed by the pixels' pointer; the weak source lets a
    /// track change's next paint release the retired image (see
    /// [`Self::cover_image`]).
    covers: HashMap<
        usize,
        (
            std::sync::Weak<crate::service::CoverPixels>,
            Arc<RenderImage>,
        ),
    >,
}

impl CanvasShapes {
    pub(super) fn text_scale(&self, zoom: f32) -> f32 {
        self.preview_zoom.map_or(1., |base| zoom / base)
    }

    pub(super) fn application_icon(
        &mut self,
        icon: &Arc<ApplicationIcon>,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let key = Arc::as_ptr(icon) as usize;
        if let Some((_, image)) = self.application_icons.get(&key) {
            return Some(image.clone());
        }
        self.application_icons.retain(|_, (source, image)| {
            if source.strong_count() > 0 {
                true
            } else {
                let _ = window.drop_image(image.clone());
                false
            }
        });
        let pixels = image::RgbaImage::from_raw(icon.width, icon.height, icon.bgra.to_vec())?;
        let image = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
        self.application_icons
            .insert(key, (Arc::downgrade(icon), image.clone()));
        Some(image)
    }

    /// The GPU image for a decoded cover, built once per cover and kept while
    /// anything still holds the pixels. Entries whose source is gone are
    /// released with `Window::drop_image` and dropped, like the application
    /// icons above, so covers never accumulate across track changes.
    pub(super) fn cover_image(
        &mut self,
        cover: &Arc<crate::service::CoverPixels>,
        window: &mut Window,
    ) -> Option<Arc<RenderImage>> {
        let key = Arc::as_ptr(cover) as usize;
        // A hit only counts while its source is alive. An entry whose pixels
        // were freed waits for the next miss to be purged, and by then its
        // address may already belong to a different cover — serving it would
        // paint the retired cover under the new track. A dead entry at this
        // key falls through: the sweep below retires it before the insert.
        if let Some((source, image)) = self.covers.get(&key)
            && source.strong_count() > 0
        {
            return Some(image.clone());
        }
        self.covers.retain(|_, (source, image)| {
            if source.strong_count() > 0 {
                true
            } else {
                let _ = window.drop_image(image.clone());
                false
            }
        });
        let pixels = renderer_pixels(cover)?;
        let image = Arc::new(RenderImage::new([image::Frame::new(pixels)]));
        self.covers
            .insert(key, (Arc::downgrade(cover), image.clone()));
        Some(image)
    }

    /// Test census: how many cover images the cache currently holds.
    #[cfg(feature = "gpui-test")]
    #[cfg_attr(not(test), allow(dead_code))] // read by tests only
    pub(in crate::ui) fn cover_images(&self) -> usize {
        self.covers.len()
    }
}

/// A cover's pixels in the byte order the renderer takes. A `RenderImage`
/// frame is BGRA: the kit's own image decoding swaps the red and blue
/// channels before it builds one, and the application icons above arrive in
/// that order already. The service keeps covers as plain RGBA, so the swap
/// belongs here, at the renderer's door — fed straight through, every cover
/// paints with red and blue exchanged.
fn renderer_pixels(cover: &crate::service::CoverPixels) -> Option<image::RgbaImage> {
    let mut pixels = image::RgbaImage::from_raw(cover.width, cover.height, cover.rgba.clone())?;
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(pixels)
}

/// Far above the honest (text, style) population — every card's label at
/// every zoom the session actually visits; a pathological feed clears the
/// cache and pays reshapes again instead of growing without bound.
const CANVAS_SHAPE_CACHE_CAP: usize = 4096;

/// Shell-owned handle shared by the cached canvas paint and the hot layer's
/// paints, so a label shaped once is reused by both.
pub(in crate::ui) type CanvasShapesHandle = Rc<RefCell<CanvasShapes>>;

/// One paint session: the shaping cache shared with the sibling hot layer
/// plus the window the painter draws into. Painters take it as one bundle —
/// the argument set otherwise outgrows the lint budget — and destructure it
/// once; interior painters re-borrow per sub-paint.
pub(in crate::ui) struct Paint<'a> {
    pub(in crate::ui) shapes: &'a mut CanvasShapes,
    pub(in crate::ui) window: &'a mut Window,
}

/// Far above the honest truncation widths per text (zoom steps); same
/// cap-and-clear policy as the outer map.
const TRUNCATED_VARIANTS_CAP: usize = 32;

impl CanvasShapes {
    fn shape(&mut self, window: &Window, text: &str, style: ShapeStyle) -> ShapedLine {
        #[cfg(feature = "gpui-test")]
        {
            self.shapes += 1;
        }
        window.text_system().shape_line(
            text.to_owned().into(),
            px(f32::from_bits(style.size_bits)),
            &[TextRun {
                len: text.len(),
                font: style.font(),
                color: style.color(),
                ..TextRun::default()
            }],
            None,
        )
    }

    /// The shaped line for `text` at `style`, running the shaper only on a
    /// cache miss. The returned line borrows the cache; paint it before the
    /// next lookup.
    pub(super) fn full(&mut self, window: &Window, text: &str, style: ShapeStyle) -> &ShapedLine {
        if self.variants(text, style).is_none() {
            if self.entries >= CANVAS_SHAPE_CACHE_CAP {
                self.lines.clear();
                self.entries = 0;
            }
            let line = self.shape(window, text, style);
            self.lines
                .entry(Arc::from(text))
                .or_default()
                .entry(style)
                .or_insert_with(|| ShapeVariants {
                    full: line,
                    truncated: Vec::new(),
                });
            self.entries += 1;
        }
        &self.lines[text][&style].full
    }

    /// The cached variants for `text` at `style`, if a line was shaped for
    /// this exact pair before.
    fn variants(&self, text: &str, style: ShapeStyle) -> Option<&ShapeVariants> {
        self.lines.get(text).and_then(|styles| styles.get(&style))
    }

    /// Use the full line whenever it fits the live width. Otherwise cache a
    /// truncation at a width rounded down to a quarter pixel, so nearby
    /// gesture frames can share it without letting text overflow.
    pub(super) fn fitted(
        &mut self,
        window: &Window,
        text: &str,
        style: ShapeStyle,
        available: f32,
    ) -> &ShapedLine {
        // Sized first, without holding the cache borrow across the miss
        // path's mutations (a full-line lookup on the hit path is one map
        // probe, never a shaper run).
        let overflows = f32::from(self.full(window, text, style).width()) > available;
        if !overflows {
            return self.full(window, text, style);
        }
        let fit_width = (available * TEXT_STEPS_PER_PIXEL).floor() / TEXT_STEPS_PER_PIXEL;
        let key = fit_width.to_bits();
        let cached = self
            .variants_mut(text, style)
            .and_then(|variants| variants.truncated.iter().position(|(bits, _)| *bits == key));
        if let Some(position) = cached {
            return &self.lines[text][&style].truncated[position].1;
        }
        if let Some(variants) = self.variants_mut(text, style)
            && variants.truncated.len() >= TRUNCATED_VARIANTS_CAP
        {
            variants.truncated.clear();
        }
        let line = self.truncate(window, text, style, fit_width);
        let variants = self
            .variants_mut(text, style)
            .expect("full() inserted the text");
        variants.truncated.push((key, line));
        &variants.truncated.last().expect("just pushed").1
    }

    /// Whether the label a painter would truncate: `text` set like
    /// `paint_label` sets it (UI family, `weight`, `color`, at `line`'s
    /// unscaled size) is wider than `line`'s column. The very test
    /// [`Self::fitted`] applies, read off the shared cache — so a hover
    /// hint asked here can never disagree with the ellipsis on screen, and
    /// the asking pointer report adds no shaper run.
    pub(in crate::ui) fn label_overflows(
        &mut self,
        window: &Window,
        zoom: f32,
        text: &str,
        line: &TextLayout,
        weight: FontWeight,
        color: Hsla,
    ) -> bool {
        let scale = self.text_scale(zoom);
        let style = ShapeStyle::new(line.font_size / scale, theme::FONT_UI, weight, color);
        f32::from(self.full(window, text, style).width()) > line.bounds.size.width / scale
    }

    fn variants_mut(&mut self, text: &str, style: ShapeStyle) -> Option<&mut ShapeVariants> {
        self.lines
            .get_mut(text)
            .and_then(|styles| styles.get_mut(&style))
    }

    /// The widest prefix of `text` — through the ellipsis — that fits
    /// `available`, by binary search over character boundaries. One shaper
    /// run per candidate; the census counts each so tests can watch the
    /// cache absorb them.
    fn truncate(
        &mut self,
        window: &Window,
        text: &str,
        style: ShapeStyle,
        available: f32,
    ) -> ShapedLine {
        #[cfg_attr(not(feature = "gpui-test"), allow(unused_mut))]
        let mut shape = |probe: &str| {
            #[cfg(feature = "gpui-test")]
            {
                self.shapes += 1;
            }
            window.text_system().shape_line(
                probe.to_owned().into(),
                px(f32::from_bits(style.size_bits)),
                &run(probe, style.font(), style.color()),
                None,
            )
        };
        let boundaries = text
            .char_indices()
            .map(|(index, _)| index)
            .chain(std::iter::once(text.len()))
            .collect::<Vec<_>>();
        let mut lower = 0;
        let mut upper = boundaries.len();
        let mut best = shape("");
        while lower < upper {
            let middle = lower + (upper - lower) / 2;
            let candidate = shape(&format!("{}…", &text[..boundaries[middle]]));
            if f32::from(candidate.width()) <= available {
                best = candidate;
                lower = middle + 1;
            } else {
                upper = middle;
            }
        }
        best
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn nearby_widths_reuse_a_fitting_truncated_line(cx: &mut gpui_kit::TestAppContext) {
        cx.add_empty_window().update(|window, _| {
            let mut shapes = CanvasShapes::default();
            let text = "A long device name that cannot fit on the node card";
            let style = ShapeStyle::new(14., theme::FONT_UI, FontWeight::NORMAL, theme::DANGER);
            let width = (f32::from(shapes.full(window, text, style).width()) / 2.).floor() + 0.125;
            let first = shapes.fitted(window, text, style, width).text.clone();
            assert!(!first.is_empty() && first.as_ref() != text);
            let before = shapes.shapes;
            for step in 1..=64 {
                let width = width - step as f32 / 1024.;
                let line = shapes.fitted(window, text, style, width);
                assert!(f32::from(line.width()) <= width);
            }
            assert_eq!(
                shapes.shapes, before,
                "nearby widths re-shaped a truncated label"
            );
        });
    }
}

fn run(text: &str, font: Font, color: Hsla) -> [TextRun; 1] {
    [TextRun {
        len: text.len(),
        font,
        color,
        ..TextRun::default()
    }]
}

pub(super) struct Label<'a> {
    pub(super) text: &'a str,
    pub(super) family: &'static str,
    pub(super) color: Hsla,
    pub(super) right_aligned: bool,
    pub(super) weight: FontWeight,
}

pub(super) fn paint_canvas_line(
    line: &ShapedLine,
    origin: gpui_kit::Point<Pixels>,
    height: Pixels,
    scale: f32,
    color: Hsla,
    window: &mut Window,
) {
    let baseline = origin.y + (height + (line.ascent - line.descent) * scale) / 2.;
    let bounds = Bounds {
        origin,
        size: gpui_kit::size(line.width() * scale, height),
    };
    window.paint_layer(bounds, |window| {
        for run in &line.runs {
            for glyph in &run.glyphs {
                let at = point(
                    origin.x + glyph.position.x * scale,
                    baseline + glyph.position.y * scale,
                );
                let _ = window.paint_scaled_glyph(
                    at,
                    run.font_id,
                    glyph.id,
                    line.font_size,
                    color,
                    scale,
                    glyph.is_emoji,
                );
            }
        }
    });
}

pub(super) fn paint_label(
    frame: &CanvasFrame,
    layout: &TextLayout,
    label: Label<'_>,
    paint: Paint<'_>,
    _cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let rect = frame.window_rect(layout.bounds);
    let scale = shapes.text_scale(frame.camera.zoom);
    let line = shapes.fitted(
        window,
        label.text,
        ShapeStyle::new(
            layout.font_size / scale,
            label.family,
            label.weight,
            label.color,
        ),
        layout.bounds.size.width / scale,
    );
    let left = if label.right_aligned {
        rect.origin.x + rect.size.width - line.width() * scale
    } else {
        rect.origin.x
    };
    paint_canvas_line(
        line,
        point(left, rect.origin.y),
        px(layout.line_height),
        scale,
        label.color,
        window,
    );
}

pub(super) fn rounded(bounds: Bounds<Pixels>, color: Hsla, radius: f32, window: &mut Window) {
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: radius.into(),
        background: color.into(),
        border_widths: 0f32.into(),
        border_color: theme::controls::TRANSPARENT,
        border_style: BorderStyle::default(),
    });
}

/// A single unwrapped line of UI text, anchored at its center or its right
/// edge: the spectrum plot's tick labels sit on their grid lines.
pub(super) fn paint_anchored_text(
    text: &str,
    (font_size, glyph_scale): (f32, f32),
    color: Hsla,
    anchor: (f32, f32),
    right_aligned: bool,
    paint: Paint<'_>,
    _cx: &mut App,
) {
    let Paint { shapes, window } = paint;
    let line = shapes.full(
        window,
        text,
        ShapeStyle::new(
            font_size / glyph_scale,
            theme::FONT_UI,
            FontWeight::NORMAL,
            color,
        ),
    );
    let width = f32::from(line.width()) * glyph_scale;
    let left = if right_aligned {
        anchor.0 - width
    } else {
        anchor.0 - width / 2.
    };
    paint_canvas_line(
        line,
        point(px(left), px(anchor.1)),
        px(font_size + 2.),
        glyph_scale,
        color,
        window,
    );
}

/// One straight hairline between two window points.
pub(super) fn hairline(
    from: (f32, f32),
    to: (f32, f32),
    stroke: f32,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = gpui_kit::PathBuilder::stroke(px(stroke));
    builder.move_to(point(px(from.0), px(from.1)));
    builder.line_to(point(px(to.0), px(to.1)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[cfg(test)]
mod cover_pixels_tests {
    // Not `use super::*`: the glob chain would bind gpui_kit's `test`
    // module here, and a plain `#[test]` would resolve through it to the
    // gpui runner macro instead of the built-in.
    use super::renderer_pixels;
    use crate::service::CoverPixels;

    /// The renderer takes BGRA while the service keeps RGBA: red and blue
    /// trade places, green and alpha stay, and the service's own buffer is
    /// left as it was.
    #[test]
    fn the_renderer_gets_bgra_and_the_service_keeps_its_rgba() {
        let cover = CoverPixels {
            width: 2,
            height: 1,
            rgba: vec![10, 20, 30, 255, 200, 100, 50, 128],
        };
        let rendered = renderer_pixels(&cover).expect("the buffer matches the dimensions");
        assert_eq!(rendered.as_raw(), &[30, 20, 10, 255, 50, 100, 200, 128]);
        assert_eq!(cover.rgba, [10, 20, 30, 255, 200, 100, 50, 128]);
        // A buffer that does not fit the declared size builds no image.
        let torn = CoverPixels {
            width: 3,
            height: 3,
            rgba: vec![0; 8],
        };
        assert!(renderer_pixels(&torn).is_none());
    }
}
