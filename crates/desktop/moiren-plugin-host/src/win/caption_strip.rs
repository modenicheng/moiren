use super::*;

const HOST_STRIP_LOGICAL_HEIGHT: i32 = 26;
const BTN_LOGICAL_W: i32 = 24;
const BTN_LOGICAL_H: i32 = 20;
const BTN_LOGICAL_GAP: i32 = 2;
const BTN_LOGICAL_RIGHT_PAD: i32 = 6;

pub(super) const BG_COLOR: COLORREF = COLORREF(0x001B_1511); // #11151B, theme SURFACE
const DIVIDER_COLOR: COLORREF = COLORREF(0x003A_302A); // #2A303A, theme BORDER
const BTN_HOVER_BG: COLORREF = COLORREF(0x0038_2D28); // #282D38
const BTN_PINNED_BG: COLORREF = COLORREF(0x0054_3A24); // #243A54
const BTN_PINNED_BORDER: COLORREF = COLORREF(0x00F5_9F5B); // #5B9FF5
const ICON_IDLE_COLOR: COLORREF = COLORREF(0x00B2_A39A); // #9AA3B2
const ICON_PINNED_COLOR: COLORREF = COLORREF(0x00FF_B974); // #74B9FF
const ICON_HOVER_COLOR: COLORREF = COLORREF(0x00FA_F8F6); // #F6F8FA, theme TEXT
const ICON_CLOSE_HOVER_COLOR: COLORREF = COLORREF(0x005A_6BE7); // #E76B5A, close hover

// The first, second and last of the three theme mirrors above (SURFACE,
// BORDER, TEXT), published raw so the desktop crate can compare them with
// the tokens they copy.
pub(crate) const STRIP_THEME_MIRRORS: crate::StripThemeMirrors = crate::StripThemeMirrors {
    surface: BG_COLOR.0,
    border: DIVIDER_COLOR.0,
    text: ICON_HOVER_COLOR.0,
};

fn mul_div(value: i32, num: u32, den: u32) -> i32 {
    ((i64::from(value) * i64::from(num) + i64::from(den / 2)) / i64::from(den)) as i32
}

pub(super) fn strip_height_px(dpi: u32) -> i32 {
    mul_div(HOST_STRIP_LOGICAL_HEIGHT, dpi.max(96), 96).max(20)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StripButton {
    Pin,
    Maximize,
    Close,
}

/// Right-to-left: Close, Maximize, Pin; every button the same size.
fn strip_button_rects(client_w: i32, dpi: u32) -> [(StripButton, RECT); 3] {
    let dpi = dpi.max(96);
    let strip = strip_height_px(dpi);
    let btn_w = mul_div(BTN_LOGICAL_W, dpi, 96);
    let btn_h = mul_div(BTN_LOGICAL_H, dpi, 96);
    let gap = mul_div(BTN_LOGICAL_GAP, dpi, 96);
    let pad_r = mul_div(BTN_LOGICAL_RIGHT_PAD, dpi, 96);
    let top = (strip - btn_h) / 2;
    let mut right = (client_w - pad_r).max(btn_w);
    let mut rects = [
        (StripButton::Close, RECT::default()),
        (StripButton::Maximize, RECT::default()),
        (StripButton::Pin, RECT::default()),
    ];
    for (_, rect) in &mut rects {
        let left = (right - btn_w).max(0);
        *rect = RECT {
            left,
            top,
            right,
            bottom: top + btn_h,
        };
        right = left - gap;
    }
    rects
}

fn strip_button_at(client_w: i32, dpi: u32, x: i32, y: i32) -> Option<StripButton> {
    strip_button_rects(client_w, dpi)
        .into_iter()
        .find(|(_, rect)| point_in_rect(*rect, x, y))
        .map(|(btn, _)| btn)
}

/// `COLORREF` stores `0x00BBGGRR`; the icon rasterizer tints from `0xRRGGBB`.
fn colorref_to_rgb(color: COLORREF) -> u32 {
    let r = color.0 & 0xff;
    let g = (color.0 >> 8) & 0xff;
    let b = (color.0 >> 16) & 0xff;
    (r << 16) | (g << 8) | b
}

/// Blits one rasterized strip icon centred inside `rect` with per-pixel
/// alpha. GDI failures are ignored: the glyph is simply skipped.
fn blit_icon(hdc: HDC, rect: RECT, icon: StripIcon, rgb: u32, dpi: u32) {
    let icon_px = mul_div(14, dpi, 96).max(12) as u32;
    let Some((w, h, bgra)) = crate::icons::premultiplied_bgra(icon, icon_px, rgb) else {
        return;
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w as i32,
            biHeight: -(h as i32), // negative height: top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    // SAFETY: hdc is the paint DC for the wrapper window on this UI thread;
    // `info` is a fully initialized BITMAPINFO (biSize set, 32bpp top-down
    // BI_RGB) and `bits` is a valid out-pointer for the DIB base address.
    let bitmap = unsafe { CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) };
    let Ok(bitmap) = bitmap else {
        return;
    };
    if bits.is_null() {
        // SAFETY: bitmap is the HBITMAP just returned by CreateDIBSection; it is
        // still owned by this frame and not selected into any DC, so deleting it
        // once releases it.
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        return;
    }
    // SAFETY: `bits` is the DIB section's pixel memory just allocated with
    // `info` (w * h, 32bpp, top-down), so it is writable for w * h * 4 bytes.
    // The rasterizer returns exactly w * h * 4 premultiplied BGRA bytes in
    // `bgra` (icons.rs pushes four bytes per source pixel), a separate Vec, so
    // the ranges do not overlap.
    unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits.cast::<u8>(), bgra.len()) };
    // SAFETY: hdc is the valid BeginPaint DC passed in by WM_PAINT on the UI
    // thread; CreateCompatibleDC only reads its format.
    let mem = unsafe { CreateCompatibleDC(Some(hdc)) };
    if mem.is_invalid() {
        // SAFETY: bitmap is still the live, unselected HBITMAP created above;
        // this frame owns it and this is its only deletion on this path.
        unsafe {
            let _ = DeleteObject(bitmap.into());
        }
        return;
    }
    // SAFETY: mem is a valid memory DC from CreateCompatibleDC above and bitmap
    // is the live DIB-section HBITMAP; the returned previous selection is
    // restored before the DC is deleted below.
    let old = unsafe { SelectObject(mem, bitmap.into()) };
    let x = rect.left + ((rect.right - rect.left - w as i32) / 2).max(0);
    let y = rect.top + ((rect.bottom - rect.top - h as i32) / 2).max(0);
    // SAFETY: hdc is the live paint DC; mem is the compatible memory DC with
    // bitmap selected; the source rectangle (0,0,w,h) matches the DIB we just
    // filled, so AlphaBlend reads only initialized pixels. `old` is the object
    // SelectObject returned and is restored before DeleteDC/DeleteObject, so
    // both handles are released once on this UI thread.
    unsafe {
        let _ = AlphaBlend(
            hdc,
            x,
            y,
            w as i32,
            h as i32,
            mem,
            0,
            0,
            w as i32,
            h as i32,
            BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            },
        );
        SelectObject(mem, old);
        let _ = DeleteDC(mem);
        let _ = DeleteObject(bitmap.into());
    }
}

fn point_in_rect(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

// SAFETY: registered as WRAPPER_CLASS's window procedure and only called by
// USER32 on the STA thread that created the wrapper, with a valid HWND and the
// message's documented payload (CREATESTRUCTW for WM_CREATE, RECT for
// WM_DPICHANGED, NCCALCSIZE_PARAMS for WM_NCCALCSIZE, MINMAXINFO for
// WM_GETMINMAXINFO). WindowUserData is only dereferenced after the null check
// and is freed exactly once in WM_NCDESTROY.
pub(super) unsafe extern "system" fn wrapper_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: for WM_CREATE USER32 passes a valid CREATESTRUCTW in lparam for
        // the duration of this call; the reference is only read in this arm.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: hwnd is the wrapper window being created on this thread;
        // cs.lpCreateParams is the Box::into_raw(WindowUserData) pointer from
        // create_wrapper_window. Storing it transfers ownership to this window:
        // WM_NCDESTROY below clears the slot and frees the Box exactly once.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return LRESULT(0);
    }
    // SAFETY: hwnd is the wrapper window delivered to this wndproc by USER32 on
    // its owning thread; GWLP_USERDATA holds 0 or the Box<WindowUserData>
    // pointer stored at WM_CREATE, and is dereferenced only after the null check.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowUserData;
    if ptr.is_null() {
        // SAFETY: the wrapper window has no user data for this message (e.g. it
        // arrived before WM_CREATE stored it); forward the original parameters
        // for the valid hwnd to the default handler.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: ptr is non-null and points to the Box<WindowUserData> installed in
    // WM_CREATE; the Box stays alive until this window's WM_NCDESTROY arm below,
    // and `ud` is not used after that arm frees it (its last use precedes the
    // drop), so the reference never dangles into an access.
    let ud = unsafe { &*ptr };
    match msg {
        WM_SIZE => {
            let client_w = loword(lparam.0 as usize).max(0);
            let client_h = hiword(lparam.0 as usize).max(0);
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let strip = strip_height_px(dpi);
            let content_w = client_w.max(1);
            let content_h = (client_h - strip).max(1);
            let container_raw = ud.resize.container_hwnd.load(Ordering::Acquire);
            if container_raw != 0 {
                let container = HWND(container_raw as *mut c_void);
                // SAFETY: container_raw was loaded from the window's own
                // ResizeControl and checked non-zero; it is the child container
                // HWND created by create_wrapper_window on this thread, valid for
                // as long as the wrapper window lives; close_editor_window zeroes
                // it before destroying the wrapper. Called from the wrapper's
                // WM_SIZE on its owning thread.
                unsafe {
                    let _ = SetWindowPos(
                        container,
                        None,
                        0,
                        strip,
                        content_w,
                        content_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let strip_rect = RECT {
                left: 0,
                top: 0,
                right: client_w,
                bottom: strip,
            };
            // SAFETY: hwnd is the wrapper window receiving WM_SIZE on its owning
            // thread; strip_rect is a stack RECT that only needs to live for this
            // call.
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
            }
            if wparam.0 != SIZE_MINIMIZED as usize
                && !ud.resize.in_host_resize.load(Ordering::Acquire)
                && let Some(sta) = ud.sta.upgrade()
            {
                sta.pending_user_resizes.borrow_mut().push_back((
                    ud.node,
                    EditorSize {
                        width: content_w as u32,
                        height: content_h as u32,
                    },
                ));
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = hiword(wparam.0).max(96) as u32;
            ud.resize.dpi.store(new_dpi, Ordering::Release);
            // SAFETY: for WM_DPICHANGED USER32 supplies a valid pointer to the
            // suggested window RECT in lparam for the duration of the message;
            // the reference is read immediately and does not escape.
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            ud.resize.in_host_resize.store(true, Ordering::Release);
            // SAFETY: hwnd is the wrapper window receiving WM_DPICHANGED on its
            // owning thread; suggested was just validated as the message's RECT
            // and the dimensions are copied into the call before it can re-enter.
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            ud.resize.in_host_resize.store(false, Ordering::Release);
            if let Some(sta) = ud.sta.upgrade() {
                sta.pending_dpi_changes
                    .borrow_mut()
                    .push_back((ud.node, new_dpi));
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut client = RECT::default();
            // SAFETY: hwnd is the wrapper window receiving the mouse message on
            // its owning thread; `client` is a writable stack RECT.
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let client_w = client.right - client.left;
            let x = loword(lparam.0 as usize);
            let y = hiword(lparam.0 as usize);
            let hovered = strip_button_at(client_w, dpi, x, y);
            if hovered != ud.hovered.replace(hovered) {
                let strip_rect = RECT {
                    left: 0,
                    top: 0,
                    right: client.right - client.left,
                    bottom: strip_height_px(dpi),
                };
                // SAFETY: hwnd is the valid wrapper window and strip_rect is a
                // stack RECT alive for the call.
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                }
            }
            LRESULT(0)
        }
        WM_NCMOUSEMOVE => {
            if ud.hovered.replace(None).is_some() {
                let mut client = RECT::default();
                let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
                // SAFETY: hwnd is the wrapper window receiving WM_NCMOUSEMOVE on
                // its owning thread; `client` is a writable stack RECT and
                // strip_rect stays alive for the InvalidateRect call.
                unsafe {
                    let _ = GetClientRect(hwnd, &mut client);
                    let strip_rect = RECT {
                        left: 0,
                        top: 0,
                        right: client.right - client.left,
                        bottom: strip_height_px(dpi),
                    };
                    let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                }
            }
            // SAFETY: forwards the original message parameters for the valid
            // wrapper window to the default handler.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR => {
            if loword(lparam.0 as usize) == 1
                && ud.hovered.get().is_some()
                // SAFETY: IDC_HAND is a predefined system cursor id and None
                // means the application instance; the result is checked by
                // `if let Ok` before SetCursor uses it.
                && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) }
            {
                // SAFETY: `hand` is the non-null HCURSOR just returned by
                // LoadCursorW, and WM_SETCURSOR is handled on the window's
                // owning thread, where SetCursor must be called.
                unsafe {
                    SetCursor(Some(hand));
                }
                return LRESULT(1);
            }
            // SAFETY: forwards the original WM_SETCURSOR parameters for the valid
            // wrapper window to the default handler.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let mut client = RECT::default();
            // SAFETY: hwnd is the wrapper window receiving WM_LBUTTONDOWN on its
            // owning thread; `client` is a writable stack RECT.
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let client_w = client.right - client.left;
            let x = loword(lparam.0 as usize);
            let y = hiword(lparam.0 as usize);
            let strip_rect = RECT {
                left: 0,
                top: 0,
                right: client_w,
                bottom: strip_height_px(dpi),
            };
            match strip_button_at(client_w, dpi, x, y) {
                Some(StripButton::Pin) => {
                    let next_pinned = !ud.pinned.get();
                    ud.pinned.set(next_pinned);
                    let z = if next_pinned {
                        HWND_TOPMOST
                    } else {
                        HWND_NOTOPMOST
                    };
                    // SAFETY: hwnd is the live wrapper window receiving the click
                    // on its owning thread; z is one of the special
                    // HWND_TOPMOST/HWND_NOTOPMOST values SetWindowPos accepts as
                    // hWndInsertAfter, and strip_rect is a valid stack RECT.
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(z),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                        let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                    }
                    LRESULT(0)
                }
                Some(StripButton::Maximize) => {
                    // SAFETY: hwnd is the live wrapper window receiving the click
                    // on its owning thread; IsZoomed/ShowWindow operate on it and
                    // strip_rect is valid for the InvalidateRect call.
                    unsafe {
                        let sw = if IsZoomed(hwnd).as_bool() {
                            SW_RESTORE
                        } else {
                            SW_MAXIMIZE
                        };
                        let _ = ShowWindow(hwnd, sw);
                        let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                    }
                    LRESULT(0)
                }
                Some(StripButton::Close) => {
                    // Deferred WM_CLOSE path detaches the plugin child HWND
                    // before DestroyWindow; never destroy directly here.
                    // SAFETY: hwnd is the live wrapper window on this thread;
                    // posting WM_CLOSE queues the deferred close on this thread's
                    // queue instead of destroying the window inside its own
                    // wndproc, and no pointer arguments are passed.
                    unsafe {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    LRESULT(0)
                }
                // SAFETY: a click outside the strip buttons falls through to the
                // default handler with the original parameters for the valid
                // wrapper window.
                None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            }
        }
        WM_NCCALCSIZE if wparam.0 != 0 => {
            // Frameless: the whole window is client area; caption and resize
            // borders are implemented via WM_NCHITTEST below. wparam == 0 (a
            // plain rect query) still goes to the default handler.
            // SAFETY: this arm only runs for WM_NCCALCSIZE with wparam != 0, where
            // USER32 passes a valid writable NCCALCSIZE_PARAMS pointer in lparam
            // for the duration of the message; only rgrc[0] is read and modified.
            let params = unsafe { &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS) };
            // SAFETY: hwnd is the wrapper window receiving WM_NCCALCSIZE on its
            // owning thread; IsZoomed only inspects its state.
            if unsafe { IsZoomed(hwnd).as_bool() } {
                // Compensate the maximized overhang so the client rect stays
                // inside the visible monitor area.
                // SAFETY: hwnd is the valid wrapper window receiving the message;
                // GetDpiForWindow only reads its DPI.
                let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
                // SAFETY: pure metric query; SM_CXSIZEFRAME is a valid system
                // metric id and dpi is this window's DPI from above.
                let frame_x = unsafe { GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) }
                    // SAFETY: pure metric query; SM_CXPADDEDBORDER is a valid
                    // system metric id and dpi is the same valid DPI value.
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
                // SAFETY: pure metric query; SM_CYSIZEFRAME is a valid system
                // metric id and dpi is the same valid DPI value.
                let frame_y = unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) }
                    // SAFETY: pure metric query; SM_CXPADDEDBORDER is a valid
                    // system metric id and dpi is the same valid DPI value.
                    + unsafe { GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) };
                params.rgrc[0].left += frame_x;
                params.rgrc[0].right -= frame_x;
                params.rgrc[0].top += frame_y;
                params.rgrc[0].bottom -= frame_y;
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let mut client = RECT::default();
            let mut point = POINT {
                x: loword(lparam.0 as usize),
                y: hiword(lparam.0 as usize),
            };
            // SAFETY: hwnd is the wrapper window receiving WM_NCHITTEST on its
            // owning thread; client and point are writable stack values and point
            // holds the screen coordinates decoded from lparam for ScreenToClient.
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
                let _ = ScreenToClient(hwnd, &mut point);
            }
            let client_w = client.right - client.left;
            let client_h = client.bottom - client.top;
            let x = point.x;
            let y = point.y;
            // Manual resize borders along every edge (corners win over edges);
            // a maximized window does not resize.
            // SAFETY: hwnd is the valid wrapper window receiving WM_NCHITTEST.
            let zoomed = unsafe { IsZoomed(hwnd).as_bool() };
            let band = if zoomed {
                0
            } else {
                let band = mul_div(6, dpi, 96).max(4);
                let (top, bottom, left, right) = (
                    y < band,
                    y >= client_h - band,
                    x < band,
                    x >= client_w - band,
                );
                match (top, bottom, left, right) {
                    (true, _, true, _) => HTTOPLEFT,
                    (true, _, _, true) => HTTOPRIGHT,
                    (_, true, true, _) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, _, _, _) => HTTOP,
                    (_, true, _, _) => HTBOTTOM,
                    (_, _, true, _) => HTLEFT,
                    (_, _, _, true) => HTRIGHT,
                    _ => 0,
                }
            };
            if band != 0 {
                LRESULT(band as isize)
            } else if strip_button_at(client_w, dpi, x, y).is_some() {
                LRESULT(HTCLIENT as isize)
            } else if y < strip_height_px(dpi) {
                LRESULT(HTCAPTION as isize)
            } else {
                LRESULT(HTCLIENT as isize)
            }
        }
        WM_GETMINMAXINFO => {
            // SAFETY: for WM_GETMINMAXINFO USER32 passes a valid writable
            // MINMAXINFO pointer in lparam for the duration of the message; only
            // ptMinTrackSize is written.
            let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            info.ptMinTrackSize.x = MIN_EDITOR_WIDTH as i32;
            info.ptMinTrackSize.y = MIN_EDITOR_HEIGHT as i32 + strip_height_px(dpi);
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: hwnd is the wrapper window in its WM_PAINT handler on the
            // owning thread; `ps` is a writable stack PAINTSTRUCT and the
            // matching EndPaint runs at the end of this arm with the same hwnd.
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut client = RECT::default();
            // SAFETY: hwnd is the valid wrapper window in WM_PAINT; `client` is a
            // writable stack RECT.
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let client_w = client.right - client.left;
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let strip_h = strip_height_px(dpi);
            let strip_rect = RECT {
                left: 0,
                top: 0,
                right: client_w,
                bottom: strip_h,
            };
            // SAFETY: hdc is the live BeginPaint DC for hwnd on this thread and
            // strip_rect/client_w are the stack geometry derived above. Brushes
            // and pens are created and selected only into hdc, then restored and
            // deleted once; icon DIBs are created and freed inside blit_icon. The
            // block is closed by the matching EndPaint(hwnd, &ps).
            unsafe {
                let bg = CreateSolidBrush(BG_COLOR);
                FillRect(hdc, &strip_rect, bg);
                let _ = DeleteObject(bg.into());

                let div = CreateSolidBrush(DIVIDER_COLOR);
                let div_rect = RECT {
                    left: 0,
                    top: (strip_h - 1).max(0),
                    right: client_w,
                    bottom: strip_h,
                };
                FillRect(hdc, &div_rect, div);
                let _ = DeleteObject(div.into());

                // Strip buttons: hover/pinned rounded backgrounds, then the
                // rasterized icons blitted with per-pixel alpha.
                let pinned = ud.pinned.get();
                let hovered = ud.hovered.get();
                let zoomed = IsZoomed(hwnd).as_bool();
                for (button, rect) in strip_button_rects(client_w, dpi) {
                    let is_pinned = button == StripButton::Pin && pinned;
                    let is_hovered = hovered == Some(button);
                    if is_pinned || is_hovered {
                        let fill = if is_pinned {
                            BTN_PINNED_BG
                        } else {
                            BTN_HOVER_BG
                        };
                        let pen_col = if is_pinned { BTN_PINNED_BORDER } else { fill };
                        let brush = CreateSolidBrush(fill);
                        let pen = CreatePen(PS_SOLID, 1, pen_col);
                        let old_b = SelectObject(hdc, brush.into());
                        let old_p = SelectObject(hdc, pen.into());
                        let r = mul_div(4, dpi, 96);
                        let _ = RoundRect(hdc, rect.left, rect.top, rect.right, rect.bottom, r, r);
                        SelectObject(hdc, old_b);
                        SelectObject(hdc, old_p);
                        let _ = DeleteObject(brush.into());
                        let _ = DeleteObject(pen.into());
                    }
                    let icon = match button {
                        StripButton::Pin => StripIcon::Pin,
                        StripButton::Maximize if zoomed => StripIcon::Restore,
                        StripButton::Maximize => StripIcon::Maximize,
                        StripButton::Close => StripIcon::Close,
                    };
                    let icon_color = match button {
                        StripButton::Pin if pinned => ICON_PINNED_COLOR,
                        StripButton::Maximize if is_hovered => ICON_HOVER_COLOR,
                        StripButton::Close if is_hovered => ICON_CLOSE_HOVER_COLOR,
                        _ => ICON_IDLE_COLOR,
                    };
                    blit_icon(hdc, rect, icon, colorref_to_rgb(icon_color), dpi);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Defer DestroyWindow until after plugin controller detaches its child HWND.
            if let Some(sta) = ud.sta.upgrade() {
                sta.pending_closes.borrow_mut().push_back(ud.node);
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        WM_NCDESTROY => {
            // SAFETY: `ptr` is the Box<WindowUserData> pointer read from this
            // window's GWLP_USERDATA at the top of this call and stored by
            // WM_CREATE from Box::into_raw; WM_NCDESTROY is delivered once, so
            // clearing the slot first and then dropping the Box reclaims it
            // exactly once. `ud` is not used after this point.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            // SAFETY: forwards the original WM_NCDESTROY parameters for the
            // wrapper window to the default handler after the user data is gone.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: all unhandled messages are forwarded unchanged for the valid
        // wrapper window delivered by USER32 to this wndproc.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Pins the hand-mirrored theme colors to their documented `0xRRGGBB`
/// values. The live cross-check against the desktop theme tokens lives in
/// the desktop crate (`ui::theme`), the only place that sees both sides;
/// these assertions only keep the comments above honest.
#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn strip_colors_hold_their_documented_rgb_values() {
        assert_eq!(
            colorref_to_rgb(BG_COLOR),
            0x11151B,
            "BG_COLOR documents #11151B (theme SURFACE)"
        );
        assert_eq!(
            colorref_to_rgb(DIVIDER_COLOR),
            0x2A303A,
            "DIVIDER_COLOR documents #2A303A (theme BORDER)"
        );
        assert_eq!(
            colorref_to_rgb(ICON_HOVER_COLOR),
            0xF6F8FA,
            "ICON_HOVER_COLOR documents #F6F8FA (theme TEXT)"
        );
    }
}
