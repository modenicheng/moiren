use super::caption_strip::strip_height_px;
use super::*;

pub(super) struct ResizeControl {
    wrapper_hwnd: AtomicUsize,
    pub(super) container_hwnd: AtomicUsize,
    pub(super) in_host_resize: AtomicBool,
    pub(super) dpi: AtomicU32,
}

impl ResizeControl {
    fn new(wrapper: HWND, container: HWND, dpi: u32) -> Arc<Self> {
        Arc::new(Self {
            wrapper_hwnd: AtomicUsize::new(wrapper.0 as usize),
            container_hwnd: AtomicUsize::new(container.0 as usize),
            in_host_resize: AtomicBool::new(false),
            dpi: AtomicU32::new(dpi.max(96)),
        })
    }

    fn apply_plugin_size(&self, size: EditorSize) -> bool {
        let wrapper_raw = self.wrapper_hwnd.load(Ordering::Acquire);
        let container_raw = self.container_hwnd.load(Ordering::Acquire);
        if wrapper_raw == 0 || container_raw == 0 {
            return false;
        }
        let wrapper = HWND(wrapper_raw as *mut c_void);
        let container = HWND(container_raw as *mut c_void);
        let dpi = self.dpi.load(Ordering::Acquire).max(96);
        let strip = strip_height_px(dpi);
        let content_w = size.width.max(MIN_EDITOR_WIDTH) as i32;
        let content_h = size.height.max(MIN_EDITOR_HEIGHT) as i32;
        // Frameless wrapper: the client area is the whole window, so the outer
        // size is the plugin content plus the caption strip.
        self.in_host_resize.store(true, Ordering::Release);
        // SAFETY: the raw values were loaded from the atomics after the zero
        // check; they were stored from HWNDs returned by CreateWindowExW for
        // this host's wrapper and container. close_editor_window zeroes both
        // before DestroyWindow, and the open-failure path clears
        // callbacks.resize before destroying the wrapper. USER32 validates
        // handles, so a late call fails rather than dereferencing freed memory.
        unsafe {
            let _ = SetWindowPos(
                wrapper,
                None,
                0,
                0,
                content_w,
                content_h + strip,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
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
        self.in_host_resize.store(false, Ordering::Release);
        true
    }
}

pub(super) struct HostCallbacks {
    pub(super) wake: WinWake,
    pub(super) resize: Mutex<Option<Arc<ResizeControl>>>,
    pub(super) dirty: Arc<AtomicBool>,
}

impl EditorHostCallbacks for HostCallbacks {
    fn request_resize(&self, size: EditorSize) -> bool {
        let ctrl = self
            .resize
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        ctrl.is_some_and(|c| c.apply_plugin_size(size))
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    fn request_callback(&self) {
        self.wake.wake();
    }
}

pub(super) struct WrapperWindow {
    wrapper: HWND,
    container: HWND,
    resize: Arc<ResizeControl>,
}

/// Frameless wrapper style: no native title bar; the strip drawn in
/// `wrapper_wndproc` acts as the caption and resize borders are manual.
fn wrapper_style() -> WINDOW_STYLE {
    WS_POPUP | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_CLIPCHILDREN
}

fn to_wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

impl StaState {
    pub(super) fn attach_into_existing_window(
        &self,
        node: NodeId,
        id: PluginInstanceId,
    ) -> Result<(), String> {
        let Some((container, wrapper_dpi, resize_ctrl, callbacks)) = ({
            let windows = self.windows.borrow();
            let entries = self.entries.borrow();
            let win = windows.get(&node);
            let entry = entries.get(&id);
            win.zip(entry).map(|(w, e)| {
                (
                    w.container,
                    w.resize.dpi.load(Ordering::Acquire).max(96),
                    Arc::clone(&w.resize),
                    Arc::clone(&e.callbacks),
                )
            })
        }) else {
            return Ok(());
        };

        *callbacks.resize.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Arc::clone(&resize_ctrl));
        let scale = wrapper_dpi as f32 / 96.0;
        let mut controller = match self.entries.borrow_mut().remove(&id) {
            Some(entry) => entry,
            None => return Ok(()),
        };
        let open_res = controller.controller.open_editor(
            RawWindowHandle(container.0),
            scale,
            Arc::clone(&callbacks) as Arc<_>,
        );
        match open_res {
            Ok(size) => {
                controller.last_error = None;
                self.entries.borrow_mut().insert(id, controller);
                resize_ctrl.apply_plugin_size(size);
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                controller.last_error = Some(msg.clone());
                self.entries.borrow_mut().insert(id, controller);
                self.close_editor_window(node);
                Err(msg)
            }
        }
    }

    pub(super) fn open_or_focus_editor(
        self: &Rc<Self>,
        node: NodeId,
        title: &str,
    ) -> Result<(), String> {
        let Some(id) = self.active_by_node.borrow().get(&node).copied() else {
            return Err("plugin is not currently running".to_owned());
        };
        if let Some(win) = self.windows.borrow().get(&node) {
            let wrapper = win.wrapper;
            let wide = to_wide_nul(title);
            // SAFETY: `wrapper` is the live wrapper HWND from this host's
            // windows map, created on this STA thread, and `wide` is a
            // NUL-terminated UTF-16 buffer alive for the whole block. These
            // calls run on the owning thread while dispatching the open command.
            unsafe {
                let _ = SetWindowTextW(wrapper, PCWSTR(wide.as_ptr()));
                let _ = ShowWindow(wrapper, SW_RESTORE);
                let _ = ShowWindow(wrapper, SW_SHOW);
                let _ = SetForegroundWindow(wrapper);
            }
            return Ok(());
        }

        let mut entry = match self.entries.borrow_mut().remove(&id) {
            Some(entry) => entry,
            None => return Err("plugin instance unavailable".to_owned()),
        };
        if !entry.controller.has_editor() {
            entry.last_error = None;
            self.entries.borrow_mut().insert(id, entry);
            return Err("plugin has no native editor".to_owned());
        }

        let created = self.create_wrapper_window(node, title);
        let win = match created {
            Ok(win) => win,
            Err(err) => {
                entry.last_error = Some(err.clone());
                self.entries.borrow_mut().insert(id, entry);
                return Err(err);
            }
        };

        let wrapper_hwnd = win.wrapper;
        let container_hwnd = win.container;
        let resize_ctrl = Arc::clone(&win.resize);
        self.windows.borrow_mut().insert(node, win);

        *entry
            .callbacks
            .resize
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::clone(&resize_ctrl));
        let dpi = resize_ctrl.dpi.load(Ordering::Acquire).max(96);
        let scale = dpi as f32 / 96.0;
        let res = entry.controller.open_editor(
            RawWindowHandle(container_hwnd.0),
            scale,
            Arc::clone(&entry.callbacks) as Arc<_>,
        );
        match res {
            Ok(size) => {
                entry.last_error = None;
                self.entries.borrow_mut().insert(id, entry);
                resize_ctrl.apply_plugin_size(size);
                // SAFETY: wrapper_hwnd is the wrapper created above on this
                // thread and inserted into the windows map; open_editor succeeded,
                // so the window has not been destroyed on any error path.
                unsafe {
                    let _ = ShowWindow(wrapper_hwnd, SW_SHOW);
                }
                Ok(())
            }
            Err(err) => {
                let msg = err.to_string();
                *entry
                    .callbacks
                    .resize
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
                entry.last_error = Some(msg.clone());
                self.entries.borrow_mut().insert(id, entry);
                self.windows.borrow_mut().remove(&node);
                // SAFETY: wrapper_hwnd is the wrapper created above on this
                // thread and just removed from the windows map; its container is
                // a child window destroyed with it. WM_NCDESTROY frees the
                // WindowUserData Box stored in GWLP_USERDATA exactly once.
                unsafe {
                    let _ = DestroyWindow(wrapper_hwnd);
                }
                Err(msg)
            }
        }
    }

    fn create_wrapper_window(
        self: &Rc<Self>,
        node: NodeId,
        title: &str,
    ) -> Result<WrapperWindow, String> {
        let hinstance =
            // SAFETY: None requests this executable's module handle; no pointers
            // are passed and the handle is valid for the process lifetime.
            unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let wide_title = to_wide_nul(title);
        let style = wrapper_style();
        let initial_resize =
            ResizeControl::new(HWND(std::ptr::null_mut()), HWND(std::ptr::null_mut()), 96);
        let user_data = Box::into_raw(Box::new(WindowUserData {
            node,
            sta: Rc::downgrade(self),
            resize: Arc::clone(&initial_resize),
            hovered: Cell::new(None),
            pinned: Cell::new(false),
        }));
        // SAFETY: WRAPPER_CLASS was registered by ensure_window_classes on this
        // thread; wide_title is a NUL-terminated buffer alive for the call;
        // user_data is a Box::into_raw allocation whose ownership is transferred
        // to the window: wrapper_wndproc's WM_CREATE stores it in GWLP_USERDATA
        // and its WM_NCDESTROY reclaims it with Box::from_raw. If creation fails
        // before WM_CREATE runs, the error arm below reclaims it instead.
        let wrapper = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                WRAPPER_CLASS,
                PCWSTR(wide_title.as_ptr()),
                style,
                100,
                100,
                640,
                506,
                None,
                None,
                Some(hinstance.into()),
                Some(user_data.cast()),
            )
        };
        let wrapper = match wrapper {
            Ok(hwnd) => hwnd,
            Err(e) => {
                // SAFETY: our WM_CREATE returns 0, so the only documented
                // post-WM_CREATE creation failure cannot occur here; CreateWindowExW
                // returning Err means no window took the pointer, so this frame
                // still exclusively owns the Box from Box::into_raw above.
                unsafe { drop(Box::from_raw(user_data)) };
                return Err(format!("CreateWindowExW wrapper failed: {e}"));
            }
        };

        // SAFETY: `wrapper` is the HWND just created successfully on this thread;
        // GetDpiForWindow reads its DPI and needs no out-pointers.
        let dpi = unsafe { GetDpiForWindow(wrapper) }.max(96);
        initial_resize.dpi.store(dpi, Ordering::Release);
        initial_resize
            .wrapper_hwnd
            .store(wrapper.0 as usize, Ordering::Release);

        let dark: i32 = 1;
        // SAFETY: wrapper is the live HWND created above; the attribute expects
        // a pointer to a 4-byte i32, which is exactly `dark` paired with
        // size_of::<i32>(), and the call only reads it for its duration.
        unsafe {
            let _ = DwmSetWindowAttribute(
                wrapper,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                size_of::<i32>() as u32,
            );
        }

        let strip = strip_height_px(dpi);
        // SAFETY: CONTAINER_CLASS was registered on this thread; `wrapper` is the
        // live parent window created above; the child style/geometry values are
        // plain integers; lpParam is None so container_wndproc never dereferences
        // it. Creation happens on the owning STA thread.
        let container = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CONTAINER_CLASS,
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
                0,
                strip,
                640,
                480,
                Some(wrapper),
                None,
                Some(hinstance.into()),
                None,
            )
        };
        let container = match container {
            Ok(hwnd) => hwnd,
            Err(e) => {
                // SAFETY: `wrapper` is the live wrapper window created above on
                // this thread; destroying it also destroys any children and
                // delivers WM_NCDESTROY, which frees the WindowUserData Box.
                unsafe {
                    let _ = DestroyWindow(wrapper);
                }
                return Err(format!("CreateWindowExW container failed: {e}"));
            }
        };

        initial_resize
            .container_hwnd
            .store(container.0 as usize, Ordering::Release);
        Ok(WrapperWindow {
            wrapper,
            container,
            resize: initial_resize,
        })
    }

    pub(super) fn close_editor_window(&self, node: NodeId) {
        let active = self.active_by_node.borrow().get(&node).copied();
        if let Some(id) = active {
            let removed = self.entries.borrow_mut().remove(&id);
            if let Some(mut entry) = removed {
                *entry
                    .callbacks
                    .resize
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
                entry.controller.close_editor();
                self.entries.borrow_mut().insert(id, entry);
            }
        }
        if let Some(win) = self.windows.borrow_mut().remove(&node) {
            win.resize.wrapper_hwnd.store(0, Ordering::Release);
            win.resize.container_hwnd.store(0, Ordering::Release);
            // SAFETY: `win` was removed from the windows map, so this is the
            // single owner of the live wrapper HWND created on this STA thread;
            // any active controller was detached above. DestroyWindow runs on
            // the owning thread and its WM_NCDESTROY reclaims the
            // WindowUserData Box.
            unsafe {
                let _ = DestroyWindow(win.wrapper);
            }
        }
    }

    pub(super) fn handle_user_resize(&self, node: NodeId, size: EditorSize) {
        let Some(id) = self.active_by_node.borrow().get(&node).copied() else {
            return;
        };
        let Some(mut entry) = self.entries.borrow_mut().remove(&id) else {
            return;
        };
        let accepted = entry.controller.resize_editor(size);
        self.entries.borrow_mut().insert(id, entry);
        if let Ok(applied) = accepted
            && let Some(win) = self.windows.borrow().get(&node)
        {
            let dpi = win.resize.dpi.load(Ordering::Acquire).max(96);
            let strip = strip_height_px(dpi);
            let mut client = RECT::default();
            // SAFETY: win is the live map entry on this thread; `client` is a
            // writable stack RECT used only as the out-parameter.
            unsafe {
                let _ = GetClientRect(win.wrapper, &mut client);
            }
            let cur_w = client.right - client.left;
            let cur_h = (client.bottom - client.top - strip).max(0);
            if (cur_w - applied.width as i32).abs() > 1 || (cur_h - applied.height as i32).abs() > 1
            {
                win.resize.apply_plugin_size(applied);
            }
        }
    }

    pub(super) fn handle_dpi_change(&self, node: NodeId, new_dpi: u32) {
        let Some(id) = self.active_by_node.borrow().get(&node).copied() else {
            return;
        };
        let Some(mut entry) = self.entries.borrow_mut().remove(&id) else {
            return;
        };
        let scaled = entry.controller.set_editor_scale(new_dpi as f32 / 96.0);
        self.entries.borrow_mut().insert(id, entry);
        if let Ok(Some(size)) = scaled
            && let Some(win) = self.windows.borrow().get(&node)
        {
            win.resize.apply_plugin_size(size);
        }
    }
}

// SAFETY: registered as CONTAINER_CLASS's window procedure and only called by
// USER32 on the thread that created the container window, with a valid HWND and
// the message's documented parameters. The body only forwards them unchanged to
// DefWindowProcW and never unwinds across the ABI boundary.
pub(super) unsafe extern "system" fn container_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: hwnd is the container window delivered by USER32 to this wndproc;
    // msg/wparam/lparam are its original parameters, which DefWindowProcW accepts.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
