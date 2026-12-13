//! Rasterized Tabler icons for the plugin editor strip.
//!
//! `tools/gen-icons` rasterizes each strip SVG into straight-alpha RGBA
//! buffers at the sizes in [`SIZES`] and commits them under
//! `assets/generated/plugin-host/`; [`embedded`] picks the matching file
//! baked in via `include_bytes!`, and [`premultiplied_bgra`] tints the white
//! strokes into premultiplied BGRA ready for a Win32 `AlphaBlend` blit.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripIcon {
    Pin,
    Maximize,
    Restore,
    Close,
}

const SIZES: [u32; 3] = [16, 24, 32];

pub(super) struct IconPixels {
    pub width: u32,
    pub height: u32,
    pub pixels: &'static [u8],
}

fn embedded(icon: StripIcon, size: u32) -> &'static [u8] {
    // Paths resolve relative to this file's directory; four `..` steps
    // reach the workspace root (src -> crate -> desktop -> crates) where
    // tools/gen-icons commits the artifacts.
    match (icon, size) {
        (StripIcon::Pin, 16) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-pin-16.rgba")
        }
        (StripIcon::Pin, 24) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-pin-24.rgba")
        }
        (StripIcon::Pin, 32) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-pin-32.rgba")
        }
        (StripIcon::Maximize, 16) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-maximize-16.rgba")
        }
        (StripIcon::Maximize, 24) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-maximize-24.rgba")
        }
        (StripIcon::Maximize, 32) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-maximize-32.rgba")
        }
        (StripIcon::Restore, 16) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-minimize-16.rgba")
        }
        (StripIcon::Restore, 24) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-minimize-24.rgba")
        }
        (StripIcon::Restore, 32) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-minimize-32.rgba")
        }
        (StripIcon::Close, 16) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-close-16.rgba")
        }
        (StripIcon::Close, 24) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-close-24.rgba")
        }
        (StripIcon::Close, 32) => {
            include_bytes!("../../../../assets/generated/plugin-host/plugin-close-32.rgba")
        }
        _ => unreachable!("size is one of SIZES"),
    }
}

pub(super) fn pixels(icon: StripIcon, target_px: u32) -> Option<IconPixels> {
    // Smallest built size >= target_px, else the largest built size.
    let mut chosen = SIZES[SIZES.len() - 1];
    for &size in &SIZES {
        if size >= target_px {
            chosen = size;
            break;
        }
    }
    Some(IconPixels {
        width: chosen,
        height: chosen,
        pixels: embedded(icon, chosen),
    })
}

/// Tints the white-stroke RGBA icon and returns premultiplied BGRA pixels
/// (byte order B,G,R,A) ready for AlphaBlend.
pub(super) fn premultiplied_bgra(
    icon: StripIcon,
    target_px: u32,
    rgb: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let image = pixels(icon, target_px)?;
    let r = (rgb >> 16) & 0xff;
    let g = (rgb >> 8) & 0xff;
    let b = rgb & 0xff;
    let mut out = Vec::with_capacity(image.pixels.len());
    for pixel in image.pixels.as_chunks::<4>().0 {
        let alpha = u32::from(pixel[3]);
        out.push((b * alpha / 255) as u8);
        out.push((g * alpha / 255) as u8);
        out.push((r * alpha / 255) as u8);
        out.push(alpha as u8);
    }
    Some((image.width, image.height, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_at_exact_size_is_built() {
        let image = pixels(StripIcon::Pin, 24).expect("pin icon at 24px");
        assert_eq!(image.width, 24);
        assert_eq!(image.height, 24);
        assert_eq!(image.pixels.len(), 24 * 24 * 4);
    }

    #[test]
    fn pin_snaps_to_nearest_built_size() {
        let image = pixels(StripIcon::Pin, 20).expect("pin icon snapped to built size");
        assert!(
            SIZES.contains(&image.width),
            "width {} not a built size",
            image.width
        );
    }

    #[test]
    fn premultiplied_tint_keeps_channels_under_alpha() {
        let (width, height, bgra) =
            premultiplied_bgra(StripIcon::Pin, 24, 0xB4BCC8).expect("tinted pin icon");
        assert_eq!((width, height), (24, 24));
        assert_eq!(bgra.len(), 24 * 24 * 4);
        let mut has_visible = false;
        let mut has_transparent = false;
        for pixel in bgra.as_chunks::<4>().0 {
            let alpha = pixel[3];
            for channel in &pixel[..3] {
                assert!(
                    *channel <= alpha,
                    "channel byte {channel} exceeds alpha byte {alpha}"
                );
            }
            if alpha > 0 {
                has_visible = true;
            }
            if alpha == 0 {
                has_transparent = true;
            }
        }
        assert!(has_visible, "icon must contain at least one visible pixel");
        assert!(
            has_transparent,
            "icon must contain at least one fully transparent pixel"
        );
    }
}
