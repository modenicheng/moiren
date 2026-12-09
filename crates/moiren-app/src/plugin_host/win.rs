use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    ffi::c_void,
    mem::size_of,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use moiren_core::graph::NodeId;
use moiren_engine::threads::{ThreadClass, register_thread};
use moiren_plugins::{
    EditorHostCallbacks, EditorSize, PluginController, PluginError, PluginInstanceId,
    RawWindowHandle, instantiate_split,
};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{
                BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
                InvalidateRect, LineTo, MoveToEx, PAINTSTRUCT, PS_SOLID, RoundRect, SelectObject,
            },
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleUninitialize},
        },
        UI::{
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
            WindowsAndMessaging::{
                CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
                DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW,
                GetWindowLongPtrW, HCURSOR, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
                IDC_HAND, KillTimer, LoadCursorW, MSG, PostMessageW, PostQuitMessage,
                RegisterClassExW, SIZE_MINIMIZED, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetForegroundWindow, SetTimer,
                SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CREATE, WM_DESTROY,
                WM_DPICHANGED, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCMOUSEMOVE,
                WM_PAINT, WM_SETCURSOR, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN,
                WS_OVERLAPPEDWINDOW, WS_VISIBLE,
            },
        },
    },
    core::{PCWSTR, w},
};

use super::{PluginLiveStatus, PreparedPayload, SharedHostState, UiCommand};

const WM_APP_CMD: u32 = WM_APP + 1;
const TIMER_ID_PUMP: usize = 1;
const TIMER_PERIOD_MS: u32 = 16;
const STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

const HOST_STRIP_LOGICAL_HEIGHT: i32 = 26;
const PIN_BTN_LOGICAL_W: i32 = 24;
const PIN_BTN_LOGICAL_H: i32 = 20;
const PIN_BTN_LOGICAL_RIGHT_PAD: i32 = 6;
const MIN_EDITOR_WIDTH: u32 = 160;
const MIN_EDITOR_HEIGHT: u32 = 100;

const BG_COLOR: COLORREF = COLORREF(0x001D_1816); // #16181D
const DIVIDER_COLOR: COLORREF = COLORREF(0x0036_2C28); // #282C36
const BTN_HOVER_BG: COLORREF = COLORREF(0x0038_2D28); // #282D38
const BTN_PINNED_BG: COLORREF = COLORREF(0x0054_3A24); // #243A54
const BTN_PINNED_BORDER: COLORREF = COLORREF(0x00F5_9F5B); // #5B9FF5
const ICON_IDLE_COLOR: COLORREF = COLORREF(0x00B2_A39A); // #9AA3B2
const ICON_PINNED_COLOR: COLORREF = COLORREF(0x00FF_B974); // #74B9FF

const CMD_CLASS: PCWSTR = w!("MoirenPluginCmdWindow");
const WRAPPER_CLASS: PCWSTR = w!("MoirenPluginWrapperWindow");
const CONTAINER_CLASS: PCWSTR = w!("MoirenPluginContainerWindow");

static CLASSES_ONCE: Once = Once::new();

#[derive(Clone)]
pub(crate) struct WinWake(usize);

impl WinWake {
    pub(crate) fn wake(&self) {
        if self.0 != 0 {
            let hwnd = HWND(self.0 as *mut c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_CMD, WPARAM(0), LPARAM(0));
            }
        }
    }
}

pub(crate) struct WinBackend {
    handle: Option<JoinHandle<()>>,
}

impl WinBackend {
    pub(crate) fn spawn(
        rx: mpsc::Receiver<UiCommand>,
        shared: Arc<SharedHostState>,
    ) -> Result<(WinWake, Self), String> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<WinWake, String>>(1);
        let handle = thread::Builder::new()
            .name("moiren-plugin-ui".into())
            .spawn(move || run_sta_thread(rx, shared, ready_tx))
            .map_err(|e| format!("failed to spawn moiren-plugin-ui thread: {e}"))?;
        let wake = ready_rx
            .recv()
            .map_err(|_| "moiren-plugin-ui thread exited during startup".to_owned())??;
        Ok((
            wake,
            Self {
                handle: Some(handle),
            },
        ))
    }

    pub(crate) fn join(mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct OleGuard;
impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct ResizeControl {
    wrapper_hwnd: AtomicUsize,
    container_hwnd: AtomicUsize,
    in_host_resize: AtomicBool,
    dpi: AtomicU32,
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
        let client_h = content_h + strip;
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: content_w,
            bottom: client_h,
        };
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE(0), dpi);
        }
        self.in_host_resize.store(true, Ordering::Release);
        unsafe {
            let _ = SetWindowPos(
                wrapper,
                None,
                0,
                0,
                rect.right - rect.left,
                rect.bottom - rect.top,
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

struct HostCallbacks {
    wake: WinWake,
    resize: Mutex<Option<Arc<ResizeControl>>>,
    dirty: Arc<AtomicBool>,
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

struct WrapperWindow {
    wrapper: HWND,
    container: HWND,
    resize: Arc<ResizeControl>,
}

struct WindowUserData {
    node: NodeId,
    sta: Weak<StaState>,
    resize: Arc<ResizeControl>,
    pin_hovered: Cell<bool>,
    pinned: Cell<bool>,
}

struct HostedEntry {
    node: NodeId,
    controller: Box<dyn PluginController>,
    callbacks: Arc<HostCallbacks>,
    dirty: Arc<AtomicBool>,
    dirty_deadline: Option<Instant>,
    last_error: Option<String>,
}

struct StaState {
    rx: mpsc::Receiver<UiCommand>,
    shared: Arc<SharedHostState>,
    next_instance_id: Cell<u64>,
    cancelled_reqs: RefCell<HashSet<u64>>,
    deferred_cmds: RefCell<VecDeque<UiCommand>>,
    pending_user_resizes: RefCell<VecDeque<(NodeId, EditorSize)>>,
    pending_dpi_changes: RefCell<VecDeque<(NodeId, u32)>>,
    pending_closes: RefCell<VecDeque<NodeId>>,
    in_dispatch: Cell<bool>,
    should_quit: Cell<bool>,
    cmd_hwnd: Cell<HWND>,
    timer_active: Cell<bool>,
    entries: RefCell<HashMap<PluginInstanceId, HostedEntry>>,
    active_by_node: RefCell<HashMap<NodeId, PluginInstanceId>>,
    windows: RefCell<HashMap<NodeId, WrapperWindow>>,
}

fn mul_div(value: i32, num: u32, den: u32) -> i32 {
    ((i64::from(value) * i64::from(num) + i64::from(den / 2)) / i64::from(den)) as i32
}

fn strip_height_px(dpi: u32) -> i32 {
    mul_div(HOST_STRIP_LOGICAL_HEIGHT, dpi.max(96), 96).max(20)
}

fn pin_button_rect(client_w: i32, dpi: u32) -> RECT {
    let dpi = dpi.max(96);
    let strip = strip_height_px(dpi);
    let btn_w = mul_div(PIN_BTN_LOGICAL_W, dpi, 96);
    let btn_h = mul_div(PIN_BTN_LOGICAL_H, dpi, 96);
    let pad_r = mul_div(PIN_BTN_LOGICAL_RIGHT_PAD, dpi, 96);
    let right = (client_w - pad_r).max(btn_w);
    let left = right - btn_w;
    let top = (strip - btn_h) / 2;
    RECT {
        left,
        top,
        right,
        bottom: top + btn_h,
    }
}

fn point_in_rect(rect: RECT, x: i32, y: i32) -> bool {
    x >= rect.left && x < rect.right && y >= rect.top && y < rect.bottom
}

fn loword(val: usize) -> i32 {
    (val & 0xffff) as i16 as i32
}

fn hiword(val: usize) -> i32 {
    ((val >> 16) & 0xffff) as i16 as i32
}

fn to_wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ensure_window_classes(hinstance: windows::Win32::Foundation::HMODULE) -> Result<(), String> {
    let mut err = None;
    CLASSES_ONCE.call_once(|| unsafe {
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap_or(HCURSOR(std::ptr::null_mut()));
        let bg_brush = CreateSolidBrush(BG_COLOR);

        let cmd_wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(cmd_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: CMD_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&cmd_wc) == 0 {
            err = Some("RegisterClassExW failed for command window".to_owned());
            return;
        }

        let wrapper_wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wrapper_wndproc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            hbrBackground: bg_brush,
            lpszClassName: WRAPPER_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&wrapper_wc) == 0 {
            err = Some("RegisterClassExW failed for plugin wrapper window".to_owned());
            return;
        }

        let container_wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(container_wndproc),
            hInstance: hinstance.into(),
            hCursor: arrow,
            hbrBackground: bg_brush,
            lpszClassName: CONTAINER_CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&container_wc) == 0 {
            err = Some("RegisterClassExW failed for plugin container window".to_owned());
        }
    });
    if let Some(err) = err {
        Err(err)
    } else {
        Ok(())
    }
}

fn run_sta_thread(
    rx: mpsc::Receiver<UiCommand>,
    shared: Arc<SharedHostState>,
    ready: mpsc::SyncSender<Result<WinWake, String>>,
) {
    let _thread_guard = register_thread("moiren-plugin-ui", ThreadClass::Plugin);
    let ole_res = unsafe { OleInitialize(None) };
    let _ole_guard = ole_res.is_ok().then_some(OleGuard);

    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(e) => {
            let _ = ready.send(Err(format!("GetModuleHandleW failed: {e}")));
            return;
        }
    };
    if let Err(e) = ensure_window_classes(hinstance) {
        let _ = ready.send(Err(e));
        return;
    }

    let sta = Rc::new(StaState {
        rx,
        shared,
        next_instance_id: Cell::new(1),
        cancelled_reqs: RefCell::new(HashSet::new()),
        deferred_cmds: RefCell::new(VecDeque::new()),
        pending_user_resizes: RefCell::new(VecDeque::new()),
        pending_dpi_changes: RefCell::new(VecDeque::new()),
        pending_closes: RefCell::new(VecDeque::new()),
        in_dispatch: Cell::new(false),
        should_quit: Cell::new(false),
        cmd_hwnd: Cell::new(HWND(std::ptr::null_mut())),
        timer_active: Cell::new(false),
        entries: RefCell::new(HashMap::new()),
        active_by_node: RefCell::new(HashMap::new()),
        windows: RefCell::new(HashMap::new()),
    });

    let cmd_ptr = Rc::as_ptr(&sta) as *const c_void;
    let cmd_hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CMD_CLASS,
            w!("MoirenPluginCmd"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance.into()),
            Some(cmd_ptr),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(e) => {
            let _ = ready.send(Err(format!("CreateWindowExW message window failed: {e}")));
            return;
        }
    };

    sta.cmd_hwnd.set(cmd_hwnd);
    let _ = ready.send(Ok(WinWake(cmd_hwnd.0 as usize)));

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        sta.in_dispatch.set(true);
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        sta.in_dispatch.set(false);
        sta.drain_after_dispatch();
        if sta.should_quit.get() {
            break;
        }
    }

    sta.shutdown_all();
    unsafe {
        if sta.timer_active.get() {
            let _ = KillTimer(Some(cmd_hwnd), TIMER_ID_PUMP);
        }
        let _ = DestroyWindow(cmd_hwnd);
    }
}

impl StaState {
    fn sync_timer(&self) {
        let cmd_hwnd = self.cmd_hwnd.get();
        if cmd_hwnd.0.is_null() {
            return;
        }
        let need_timer = !self.entries.borrow().is_empty() && !self.should_quit.get();
        let active = self.timer_active.get();
        if need_timer && !active {
            unsafe {
                SetTimer(Some(cmd_hwnd), TIMER_ID_PUMP, TIMER_PERIOD_MS, None);
            }
            self.timer_active.set(true);
        } else if !need_timer && active {
            unsafe {
                let _ = KillTimer(Some(cmd_hwnd), TIMER_ID_PUMP);
            }
            self.timer_active.set(false);
        }
    }

    fn drain_incoming_commands(self: &Rc<Self>) {
        while let Ok(cmd) = self.rx.try_recv() {
            if self.in_dispatch.get() {
                self.deferred_cmds.borrow_mut().push_back(cmd);
            } else {
                self.handle_command(cmd);
            }
        }
        self.sync_timer();
    }

    fn drain_after_dispatch(self: &Rc<Self>) {
        loop {
            let deferred = self.deferred_cmds.borrow_mut().pop_front();
            if let Some(cmd) = deferred {
                self.handle_command(cmd);
                continue;
            }
            let resize = self.pending_user_resizes.borrow_mut().pop_front();
            if let Some((node, size)) = resize {
                self.handle_user_resize(node, size);
                continue;
            }
            let dpi = self.pending_dpi_changes.borrow_mut().pop_front();
            if let Some((node, new_dpi)) = dpi {
                self.handle_dpi_change(node, new_dpi);
                continue;
            }
            let close_node = self.pending_closes.borrow_mut().pop_front();
            if let Some(node) = close_node {
                self.close_editor_window(node);
                continue;
            }
            if let Ok(cmd) = self.rx.try_recv() {
                self.handle_command(cmd);
                continue;
            }
            break;
        }
        self.sync_timer();
    }

    fn refresh_node_status(&self, node: NodeId) {
        let active_id = self.active_by_node.borrow().get(&node).copied();
        let status = active_id.and_then(|id| {
            self.entries
                .borrow()
                .get(&id)
                .map(|entry| PluginLiveStatus {
                    live: true,
                    has_editor: entry.controller.has_editor(),
                    editor_open: entry.controller.is_editor_open(),
                    last_error: entry.last_error.clone(),
                })
        });
        self.shared.update_status(node, status);
    }

    fn handle_command(self: &Rc<Self>, cmd: UiCommand) {
        match cmd {
            UiCommand::CancelInstantiate(req_id) => {
                self.cancelled_reqs.borrow_mut().insert(req_id);
            }
            UiCommand::Instantiate {
                req_id,
                node,
                descriptor,
                sample_rate,
                max_block_frames,
                preset,
                reply,
            } => {
                if self.cancelled_reqs.borrow_mut().remove(&req_id) || self.should_quit.get() {
                    let _ = reply.send(Err(PluginError::Init("cancelled".into())));
                    return;
                }
                let result = instantiate_split(&descriptor, sample_rate, max_block_frames as u32);
                let (audio, mut controller) = match result {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = reply.send(Err(err));
                        return;
                    }
                };
                if let Some(bytes) = preset.as_deref()
                    && let Err(err) = controller.load_state(bytes)
                {
                    controller.reclaim_audio(audio);
                    let _ = reply.send(Err(err));
                    return;
                }
                let parameters = controller.parameters().to_vec();
                let mut initial_values = Vec::with_capacity(parameters.len());
                for param in &parameters {
                    let val = controller
                        .parameter_value(param.id)
                        .ok()
                        .flatten()
                        .unwrap_or(param.default);
                    initial_values.push(val);
                }
                let channels = controller.descriptor().output_channels as usize;
                let id = PluginInstanceId(self.next_instance_id.get());
                self.next_instance_id.set(id.0 + 1);

                let payload = PreparedPayload {
                    id,
                    audio,
                    parameters,
                    initial_values,
                    channels,
                };
                match reply.send(Ok(payload)) {
                    Ok(()) => {
                        let dirty = Arc::new(AtomicBool::new(false));
                        let callbacks = Arc::new(HostCallbacks {
                            wake: WinWake(self.cmd_hwnd.get().0 as usize),
                            resize: Mutex::new(None),
                            dirty: Arc::clone(&dirty),
                        });
                        let entry = HostedEntry {
                            node,
                            controller,
                            callbacks,
                            dirty,
                            dirty_deadline: None,
                            last_error: None,
                        };
                        let prev_active = self.active_by_node.borrow_mut().insert(node, id);
                        self.entries.borrow_mut().insert(id, entry);

                        // Transport rebuild while an editor window is open for this node:
                        // detach old controller from container HWND and attach the new one.
                        if self.windows.borrow().contains_key(&node) {
                            if let Some(prev_id) = prev_active
                                && prev_id != id
                                && let Some(mut prev_entry) =
                                    self.entries.borrow_mut().remove(&prev_id)
                            {
                                prev_entry.controller.close_editor();
                                self.entries.borrow_mut().insert(prev_id, prev_entry);
                            }
                            let _ = self.attach_into_existing_window(node, id);
                        }
                        self.refresh_node_status(node);
                    }
                    Err(mpsc::SendError(Ok(returned_payload))) => {
                        controller.reclaim_audio(returned_payload.audio);
                    }
                    Err(mpsc::SendError(Err(_))) => {}
                }
            }
            UiCommand::ReleaseAudio { id, audio } => {
                let Some(mut entry) = self.entries.borrow_mut().remove(&id) else {
                    drop(audio);
                    return;
                };
                let is_active = self
                    .active_by_node
                    .borrow()
                    .get(&entry.node)
                    .is_some_and(|&active_id| active_id == id);
                if is_active {
                    self.active_by_node.borrow_mut().remove(&entry.node);
                    self.close_editor_window(entry.node);
                }
                entry.controller.close_editor();
                entry.controller.reclaim_audio(audio);
                drop(entry.controller);
                if is_active {
                    self.shared.update_status(entry.node, None);
                }
            }
            UiCommand::OpenEditor { node, title, reply } => {
                let res = self.open_or_focus_editor(node, &title);
                self.refresh_node_status(node);
                let _ = reply.send(res);
            }
            UiCommand::CloseEditor(node) => {
                self.close_editor_window(node);
                self.refresh_node_status(node);
            }
            UiCommand::CloseAllEditors => {
                let nodes: Vec<NodeId> = self.windows.borrow().keys().copied().collect();
                for node in nodes {
                    self.close_editor_window(node);
                    self.refresh_node_status(node);
                }
            }
            UiCommand::FlushAllStates { reply } => {
                let states = self.collect_all_states();
                let _ = reply.send(states);
            }
            UiCommand::Shutdown => {
                self.should_quit.set(true);
                unsafe { PostQuitMessage(0) };
            }
        }
    }

    fn collect_all_states(&self) -> Vec<(NodeId, Arc<[u8]>)> {
        let active: Vec<(NodeId, PluginInstanceId)> = self
            .active_by_node
            .borrow()
            .iter()
            .map(|(&n, &id)| (n, id))
            .collect();
        let mut flushed = Vec::new();
        for (node, id) in active {
            let mut entries = self.entries.borrow_mut();
            if let Some(entry) = entries.get_mut(&id) {
                entry.dirty_deadline = None;
                entry.dirty.store(false, Ordering::Release);
                let _ = entry.controller.take_state_dirty();
                if let Ok(Some(bytes)) = entry.controller.save_state() {
                    flushed.push((node, Arc::<[u8]>::from(bytes)));
                }
            }
        }
        flushed
    }

    fn attach_into_existing_window(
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

    fn open_or_focus_editor(self: &Rc<Self>, node: NodeId, title: &str) -> Result<(), String> {
        let Some(id) = self.active_by_node.borrow().get(&node).copied() else {
            return Err("plugin is not currently running".to_owned());
        };
        if let Some(win) = self.windows.borrow().get(&node) {
            let wrapper = win.wrapper;
            let wide = to_wide_nul(title);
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
            unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let wide_title = to_wide_nul(title);
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let initial_resize =
            ResizeControl::new(HWND(std::ptr::null_mut()), HWND(std::ptr::null_mut()), 96);
        let user_data = Box::into_raw(Box::new(WindowUserData {
            node,
            sta: Rc::downgrade(self),
            resize: Arc::clone(&initial_resize),
            pin_hovered: Cell::new(false),
            pinned: Cell::new(false),
        }));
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
                unsafe { drop(Box::from_raw(user_data)) };
                return Err(format!("CreateWindowExW wrapper failed: {e}"));
            }
        };

        let dpi = unsafe { GetDpiForWindow(wrapper) }.max(96);
        initial_resize.dpi.store(dpi, Ordering::Release);
        initial_resize
            .wrapper_hwnd
            .store(wrapper.0 as usize, Ordering::Release);

        let dark: i32 = 1;
        unsafe {
            let _ = DwmSetWindowAttribute(
                wrapper,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                size_of::<i32>() as u32,
            );
        }

        let strip = strip_height_px(dpi);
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

    fn close_editor_window(&self, node: NodeId) {
        if let Some(id) = self.active_by_node.borrow().get(&node).copied()
            && let Some(mut entry) = self.entries.borrow_mut().remove(&id)
        {
            *entry
                .callbacks
                .resize
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
            entry.controller.close_editor();
            self.entries.borrow_mut().insert(id, entry);
        }
        if let Some(win) = self.windows.borrow_mut().remove(&node) {
            win.resize.wrapper_hwnd.store(0, Ordering::Release);
            win.resize.container_hwnd.store(0, Ordering::Release);
            unsafe {
                let _ = DestroyWindow(win.wrapper);
            }
        }
    }

    fn handle_user_resize(&self, node: NodeId, size: EditorSize) {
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

    fn handle_dpi_change(&self, node: NodeId, new_dpi: u32) {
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

    fn on_timer(self: &Rc<Self>) {
        if self.should_quit.get() {
            return;
        }
        let now = Instant::now();
        let ids: Vec<PluginInstanceId> = self.entries.borrow().keys().copied().collect();
        for id in ids {
            let Some(mut entry) = self.entries.borrow_mut().remove(&id) else {
                continue;
            };
            entry.controller.idle();
            let cb_dirty = entry.dirty.swap(false, Ordering::AcqRel);
            let ctl_dirty = entry.controller.take_state_dirty();
            if cb_dirty || ctl_dirty {
                entry.dirty_deadline = Some(now + STATE_SAVE_DEBOUNCE);
            }
            if entry.dirty_deadline.is_some_and(|dl| now >= dl) {
                entry.dirty_deadline = None;
                if let Ok(Some(bytes)) = entry.controller.save_state() {
                    self.shared
                        .push_dirty_checkpoint(entry.node, Arc::<[u8]>::from(bytes));
                }
            }
            self.entries.borrow_mut().insert(id, entry);
        }
        self.drain_after_dispatch();
    }

    fn shutdown_all(&self) {
        let nodes: Vec<NodeId> = self.windows.borrow().keys().copied().collect();
        for node in nodes {
            self.close_editor_window(node);
        }
        let ids: Vec<PluginInstanceId> = self.entries.borrow().keys().copied().collect();
        for id in ids {
            if let Some(mut entry) = self.entries.borrow_mut().remove(&id) {
                entry.controller.close_editor();
                self.shared.update_status(entry.node, None);
                drop(entry.controller);
            }
        }
        self.active_by_node.borrow_mut().clear();
    }
}

unsafe extern "system" fn container_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn cmd_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return LRESULT(0);
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const StaState;
    if !ptr.is_null() {
        let sta = unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        };
        match msg {
            WM_APP_CMD => {
                sta.drain_incoming_commands();
                return LRESULT(0);
            }
            WM_TIMER if wparam.0 == TIMER_ID_PUMP => {
                sta.on_timer();
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            _ => {}
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn wrapper_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return LRESULT(0);
    }
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowUserData;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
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
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            ud.resize.in_host_resize.store(true, Ordering::Release);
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
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let btn = pin_button_rect(client.right - client.left, dpi);
            let x = loword(lparam.0 as usize);
            let y = hiword(lparam.0 as usize);
            let hovered = point_in_rect(btn, x, y);
            if hovered != ud.pin_hovered.replace(hovered) {
                let strip_rect = RECT {
                    left: 0,
                    top: 0,
                    right: client.right - client.left,
                    bottom: strip_height_px(dpi),
                };
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                }
            }
            LRESULT(0)
        }
        WM_NCMOUSEMOVE => {
            if ud.pin_hovered.replace(false) {
                let mut client = RECT::default();
                let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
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
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SETCURSOR => {
            if loword(lparam.0 as usize) == 1
                && ud.pin_hovered.get()
                && let Ok(hand) = unsafe { LoadCursorW(None, IDC_HAND) }
            {
                unsafe {
                    SetCursor(Some(hand));
                }
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let mut client = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut client);
            }
            let dpi = ud.resize.dpi.load(Ordering::Acquire).max(96);
            let btn = pin_button_rect(client.right - client.left, dpi);
            let x = loword(lparam.0 as usize);
            let y = hiword(lparam.0 as usize);
            if point_in_rect(btn, x, y) {
                let next_pinned = !ud.pinned.get();
                ud.pinned.set(next_pinned);
                let z = if next_pinned {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                };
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
                    let strip_rect = RECT {
                        left: 0,
                        top: 0,
                        right: client.right - client.left,
                        bottom: strip_height_px(dpi),
                    };
                    let _ = InvalidateRect(Some(hwnd), Some(&strip_rect), false);
                }
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut client = RECT::default();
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

                let btn = pin_button_rect(client_w, dpi);
                let pinned = ud.pinned.get();
                let hovered = ud.pin_hovered.get();
                if pinned || hovered {
                    let fill_col = if pinned { BTN_PINNED_BG } else { BTN_HOVER_BG };
                    let pen_col = if pinned { BTN_PINNED_BORDER } else { fill_col };
                    let brush = CreateSolidBrush(fill_col);
                    let pen = CreatePen(PS_SOLID, 1, pen_col);
                    let old_b = SelectObject(hdc, brush.into());
                    let old_p = SelectObject(hdc, pen.into());
                    let r = mul_div(4, dpi, 96);
                    let _ = RoundRect(hdc, btn.left, btn.top, btn.right, btn.bottom, r, r);
                    SelectObject(hdc, old_b);
                    SelectObject(hdc, old_p);
                    let _ = DeleteObject(brush.into());
                    let _ = DeleteObject(pen.into());
                }

                // Draw crisp push-pin icon only (no text labels).
                let icon_col = if pinned {
                    ICON_PINNED_COLOR
                } else {
                    ICON_IDLE_COLOR
                };
                let stroke = mul_div(1, dpi, 96).max(1);
                let icon_pen = CreatePen(PS_SOLID, stroke, icon_col);
                let old_p = SelectObject(hdc, icon_pen.into());
                let cx = (btn.left + btn.right) / 2;
                let cy = (btn.top + btn.bottom) / 2;
                let u = mul_div(1, dpi, 96).max(1);
                if pinned {
                    // Upright engaged pin
                    let _ = MoveToEx(hdc, cx - 3 * u, cy - 4 * u, None);
                    let _ = LineTo(hdc, cx + 4 * u, cy - 4 * u);
                    let _ = MoveToEx(hdc, cx - 2 * u, cy - 4 * u, None);
                    let _ = LineTo(hdc, cx - 2 * u, cy);
                    let _ = MoveToEx(hdc, cx + 2 * u, cy - 4 * u, None);
                    let _ = LineTo(hdc, cx + 2 * u, cy);
                    let _ = MoveToEx(hdc, cx - 4 * u, cy, None);
                    let _ = LineTo(hdc, cx + 5 * u, cy);
                    let _ = MoveToEx(hdc, cx, cy, None);
                    let _ = LineTo(hdc, cx, cy + 6 * u);
                } else {
                    // Angled idle pin
                    let _ = MoveToEx(hdc, cx - u, cy - 4 * u, None);
                    let _ = LineTo(hdc, cx + 4 * u, cy + u);
                    let _ = MoveToEx(hdc, cx, cy - 3 * u, None);
                    let _ = LineTo(hdc, cx - 2 * u, cy - u);
                    let _ = MoveToEx(hdc, cx + 3 * u, cy, None);
                    let _ = LineTo(hdc, cx + u, cy + 2 * u);
                    let _ = MoveToEx(hdc, cx - 3 * u, cy - u, None);
                    let _ = LineTo(hdc, cx + u, cy + 3 * u);
                    let _ = MoveToEx(hdc, cx - u, cy + u, None);
                    let _ = LineTo(hdc, cx - 4 * u, cy + 5 * u);
                }
                SelectObject(hdc, old_p);
                let _ = DeleteObject(icon_pen.into());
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
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
