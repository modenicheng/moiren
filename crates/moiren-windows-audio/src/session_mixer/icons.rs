use super::ApplicationIcon;
use std::{ffi::c_void, mem::size_of, os::windows::ffi::OsStrExt, path::Path, ptr::NonNull, slice};
use windows::{
    Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, GdiFlush, HDC, SelectObject,
        },
        UI::{
            Shell::ExtractIconExW,
            WindowsAndMessaging::{DI_NORMAL, DrawIconEx, HICON},
        },
    },
    core::{HSTRING, Owned, PCWSTR},
};

const SIZE: i32 = 32;
const BYTE_COUNT: usize = SIZE as usize * SIZE as usize * 4;

/// Reads the primary icon resource from the process's executable file on the mixer MTA.
pub(super) fn extract(executable_path: &Path) -> Option<ApplicationIcon> {
    let path: Vec<u16> = executable_path.as_os_str().encode_wide().collect();
    if path.is_empty() || path.contains(&0) {
        return None;
    }
    let path = HSTRING::from_wide(&path);
    let mut icon = HICON::default();
    // SAFETY: The path is NUL-terminated and ExtractIconExW writes at most one handle.
    // It extracts file resources without starting the executable or querying another process.
    let count = unsafe { ExtractIconExW(PCWSTR(path.as_ptr()), 0, Some(&mut icon), None, 1) };
    // SAFETY: Any extracted handle is caller-owned and released by Owned, even on failure.
    let icon = unsafe { Owned::new(icon) };
    if count != 1 || icon.is_invalid() {
        return None;
    }
    render(*icon)
}

struct MemoryDc(HDC);

impl Drop for MemoryDc {
    fn drop(&mut self) {
        // SAFETY: The valid, caller-owned memory DC was created on this thread.
        let _ = unsafe { DeleteDC(self.0) };
    }
}

fn render(icon: HICON) -> Option<ApplicationIcon> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = std::ptr::null_mut::<c_void>();
    // SAFETY: The header describes a top-down DIB with BYTE_COUNT bytes and no color table.
    // The memory DC is dropped first, which also deselects the bitmap if rendering unwinds.
    let bitmap = unsafe {
        Owned::new(CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0).ok()?)
    };
    let pixels = NonNull::new(pixels.cast::<u8>())?;
    // SAFETY: A null source requests a new memory DC compatible with the screen.
    let dc = unsafe { CreateCompatibleDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let dc = MemoryDc(dc);
    // SAFETY: This thread owns both the memory DC and its unselected DIB.
    let previous = unsafe { SelectObject(dc.0, (*bitmap).into()) };
    if previous.is_invalid() {
        return None;
    }
    let result = (|| {
        // SAFETY: The selected bitmap owns the pixel memory for the whole draw and copy.
        // Drawing over black and white recovers alpha for both alpha-blended and AND-mask icons.
        let mut bgra = unsafe { draw(dc.0, icon, pixels, 0)? }
            .to_vec()
            .into_boxed_slice();
        let white = unsafe { draw(dc.0, icon, pixels, 255)? };
        for (dark, light) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(white.as_chunks::<4>().0)
        {
            restore_alpha(dark, light);
        }
        Some(ApplicationIcon {
            width: SIZE as u32,
            height: SIZE as u32,
            bgra,
        })
    })();
    // SAFETY: Restore the original bitmap before dropping the memory DC and our DIB.
    let _ = unsafe { SelectObject(dc.0, previous) };
    result
}

// SAFETY: pixels must name the full DIB selected in dc and remain valid for the caller's read.
// The returned slice must not be used after drawing into the DIB again.
unsafe fn draw<'a>(dc: HDC, icon: HICON, pixels: NonNull<u8>, background: u8) -> Option<&'a [u8]> {
    unsafe {
        pixels.as_ptr().write_bytes(background, BYTE_COUNT);
        DrawIconEx(dc, 0, 0, icon, SIZE, SIZE, 0, None, DI_NORMAL).ok()?;
        // GDI can defer writes. Flush before Rust reads the DIB.
        GdiFlush()
            .as_bool()
            .then(|| slice::from_raw_parts(pixels.as_ptr(), BYTE_COUNT))
    }
}

fn restore_alpha(dark: &mut [u8], light: &[u8]) {
    let background = dark[..3]
        .iter()
        .zip(&light[..3])
        .map(|(&dark, &light)| light.saturating_sub(dark))
        .max()
        .unwrap_or_default();
    let alpha = u32::from(255 - background);
    if alpha == 0 {
        dark.fill(0);
        return;
    }
    for channel in &mut dark[..3] {
        *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
    }
    dark[3] = alpha as u8;
}

#[cfg(test)]
mod tests {
    use super::restore_alpha;

    #[test]
    fn recovers_straight_bgra_for_alpha_and_mask_icons() {
        let mut pixel = [0, 64, 128, 0];
        restore_alpha(&mut pixel, &[127, 191, 255, 255]);
        assert_eq!(pixel, [0, 128, 255, 128]);

        let mut pixel = [0, 0, 0, 0];
        restore_alpha(&mut pixel, &[255, 255, 255, 255]);
        assert_eq!(pixel, [0, 0, 0, 0]);

        let mut pixel = [0, 0, 0, 0];
        restore_alpha(&mut pixel, &[0, 0, 0, 0]);
        assert_eq!(pixel, [0, 0, 0, 255]);
    }
}
