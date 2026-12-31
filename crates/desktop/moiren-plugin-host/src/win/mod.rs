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
use moiren_plugins::{
    EditorHostCallbacks, EditorSize, PluginController, PluginError, PluginInstanceId,
    RawWindowHandle, instantiate_split,
};
use moiren_threads::{ThreadClass, register_thread};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
            Gdi::{
                AC_SRC_ALPHA, AC_SRC_OVER, AlphaBlend, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
                BLENDFUNCTION, BeginPaint, CreateCompatibleDC, CreateDIBSection, CreatePen,
                CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint, FillRect, HDC,
                InvalidateRect, PAINTSTRUCT, PS_SOLID, RoundRect, ScreenToClient, SelectObject,
            },
        },
        System::{
            LibraryLoader::GetModuleHandleW,
            Ole::{OleInitialize, OleUninitialize},
        },
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
                DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW,
                GetWindowLongPtrW, HCURSOR, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION,
                HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_MESSAGE,
                HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IsZoomed, KillTimer,
                LoadCursorW, MINMAXINFO, MSG, NCCALCSIZE_PARAMS, PostMessageW, PostQuitMessage,
                RegisterClassExW, SIZE_MINIMIZED, SM_CXPADDEDBORDER, SM_CXSIZEFRAME,
                SM_CYSIZEFRAME, SW_MAXIMIZE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
                SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetForegroundWindow, SetTimer,
                SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CREATE, WM_DESTROY,
                WM_DPICHANGED, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCCALCSIZE,
                WM_NCDESTROY, WM_NCHITTEST, WM_NCMOUSEMOVE, WM_PAINT, WM_SETCURSOR, WM_SIZE,
                WM_TIMER, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_POPUP,
                WS_THICKFRAME, WS_VISIBLE,
            },
        },
    },
    core::{PCWSTR, w},
};

use super::{
    PluginLiveStatus, PreparedPayload, SharedHostState, UiCommand, icons::StripIcon,
    restore_controller_state,
};
use caption_strip::{BG_COLOR, StripButton, wrapper_wndproc};
use editor_window::{HostCallbacks, ResizeControl, WrapperWindow, container_wndproc};

pub(super) use caption_strip::STRIP_THEME_MIRRORS;

mod caption_strip;
mod editor_window;

const WM_APP_CMD: u32 = WM_APP + 1;
const TIMER_ID_PUMP: usize = 1;
const TIMER_PERIOD_MS: u32 = 16;
const STATE_SAVE_DEBOUNCE: Duration = Duration::from_millis(300);

const MIN_EDITOR_WIDTH: u32 = 160;
const MIN_EDITOR_HEIGHT: u32 = 100;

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
            // SAFETY: the usize is the command-window HWND captured after
            // CreateWindowExW succeeded (or 0, filtered above). USER32 validates
            // the handle, so a wake that races the window's destruction only
            // makes PostMessageW fail; the ignored result is expected.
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
        let thread_guard = register_thread("moiren-plugin-ui", ThreadClass::Plugin);
        let handle = thread::Builder::new()
            .name("moiren-plugin-ui".into())
            .spawn(move || {
                thread_guard.enter();
                run_sta_thread(rx, shared, ready_tx);
            })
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
        // SAFETY: OleGuard is only built after OleInitialize succeeded on this
        // thread, and run_sta_thread drops it on that same thread (including on
        // early return), so the per-thread OLE initialization is balanced.
        unsafe { OleUninitialize() };
    }
}

/// Per-wrapper-window state, owned by the wrapper HWND.
///
/// `create_wrapper_window` allocates it with `Box::into_raw` and passes the
/// pointer as `lpCreateParams`; `wrapper_wndproc` stores it in `GWLP_USERDATA`
/// on `WM_CREATE` and clears the slot and frees the `Box` exactly once in
/// `WM_NCDESTROY`. The pointer is valid only while the wrapper window lives.
pub(super) struct WindowUserData {
    node: NodeId,
    sta: Weak<StaState>,
    resize: Arc<ResizeControl>,
    hovered: Cell<Option<StripButton>>,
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

/// State shared by the command window and the wrapper windows on the STA thread.
///
/// `run_sta_thread` owns the single `Rc<StaState>` for the whole message loop;
/// the command window's `GWLP_USERDATA` only borrows its pointer (each message
/// takes a temporary strong reference and releases it), and `WM_NCDESTROY`
/// clears the slot before the thread drops the `Rc`. Wrapper windows hold only
/// a `Weak` back to it.
struct StaState {
    rx: mpsc::Receiver<UiCommand>,
    shared: Arc<SharedHostState>,
    next_instance_id: Cell<u64>,
    highest_req_id: Cell<Option<u64>>,
    cancelled_reqs: RefCell<HashSet<u64>>,
    deferred_cmds: RefCell<VecDeque<UiCommand>>,
    pending_user_resizes: RefCell<VecDeque<(NodeId, EditorSize)>>,
    pending_dpi_changes: RefCell<VecDeque<(NodeId, u32)>>,
    pending_closes: RefCell<VecDeque<NodeId>>,
    in_dispatch: Cell<bool>,
    in_timer: Cell<bool>,
    should_quit: Cell<bool>,
    cmd_hwnd: Cell<HWND>,
    timer_active: Cell<bool>,
    entries: RefCell<HashMap<PluginInstanceId, HostedEntry>>,
    active_by_node: RefCell<HashMap<NodeId, PluginInstanceId>>,
    windows: RefCell<HashMap<NodeId, WrapperWindow>>,
}

fn loword(val: usize) -> i32 {
    (val & 0xffff) as i16 as i32
}

fn hiword(val: usize) -> i32 {
    ((val >> 16) & 0xffff) as i16 as i32
}

fn ensure_window_classes(hinstance: windows::Win32::Foundation::HMODULE) -> Result<(), String> {
    let mut err = None;
    // SAFETY: run_sta_thread calls this on the new UI thread before any of
    // these classes is used; Once serialises registration. hinstance is the
    // executable's module handle, the class names are static NUL-terminated
    // wide strings, and the wndproc pointers are the valid extern functions
    // registered below. WNDCLASSEXW has cbSize set; the class owns the cursor
    // and brush for the process lifetime.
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
    // SAFETY: first OLE call on the dedicated plugin UI thread; None requests
    // the standard in-proc OLE initialization with no reserved pointer, and the
    // result is checked before the OleUninitialize guard is armed.
    let ole_res = unsafe { OleInitialize(None) };
    let _ole_guard = ole_res.is_ok().then_some(OleGuard);

    // SAFETY: None requests the handle of this process's executable module; the
    // call takes no pointers and the handle stays valid for the process.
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
        highest_req_id: Cell::new(None),
        cancelled_reqs: RefCell::new(HashSet::new()),
        deferred_cmds: RefCell::new(VecDeque::new()),
        pending_user_resizes: RefCell::new(VecDeque::new()),
        pending_dpi_changes: RefCell::new(VecDeque::new()),
        pending_closes: RefCell::new(VecDeque::new()),
        in_dispatch: Cell::new(false),
        in_timer: Cell::new(false),
        should_quit: Cell::new(false),
        cmd_hwnd: Cell::new(HWND(std::ptr::null_mut())),
        timer_active: Cell::new(false),
        entries: RefCell::new(HashMap::new()),
        active_by_node: RefCell::new(HashMap::new()),
        windows: RefCell::new(HashMap::new()),
    });

    let cmd_ptr = Rc::as_ptr(&sta) as *const c_void;
    // SAFETY: CMD_CLASS was registered by ensure_window_classes above on this
    // thread; hinstance is the module handle that registered it; cmd_ptr is
    // Rc::as_ptr(&sta), valid because `sta` keeps the Rc alive until after this
    // window is destroyed. USER32 passes cmd_ptr as WM_CREATE's lpCreateParams,
    // and cmd_wndproc only stores it (it never takes ownership). The class name
    // is a static NUL-terminated wide string.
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
        // SAFETY: called on the thread that created the message window; `msg`
        // is a writable stack MSG and the zero filters retrieve any message for
        // this thread's windows. A non-positive return is WM_QUIT or failure,
        // both handled by leaving the loop.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }
        sta.in_dispatch.set(true);
        // SAFETY: `msg` was filled by GetMessageW just above and is dispatched
        // on the thread that owns the target window, as DispatchMessageW
        // requires; TranslateMessage only reads it. The in_dispatch flag defers
        // re-entrant commands until this dispatch returns.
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
    // SAFETY: cmd_hwnd is the message-only window created on this thread above;
    // the loop has exited, the timer id is killed only when armed, and
    // DestroyWindow runs on the creating thread. The Rc `sta` (and its
    // GWLP_USERDATA pointer) is still alive until this function returns, after
    // WM_NCDESTROY has cleared the slot.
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
            // SAFETY: cmd_hwnd was checked non-null above and is the command
            // window created on this STA thread; SetTimer with a window handle
            // must run on that window's thread. timer_active guards that id 1 is
            // not already armed, and None installs no callback pointer.
            unsafe {
                SetTimer(Some(cmd_hwnd), TIMER_ID_PUMP, TIMER_PERIOD_MS, None);
            }
            self.timer_active.set(true);
        } else if !need_timer && active {
            // SAFETY: cmd_hwnd is the non-null command window on this thread and
            // timer_active says id 1 was armed by SetTimer for it, so killing it
            // here balances that call.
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
                self.refresh_node_status(node);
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
                // Only record cancellations for request IDs we have not yet
                // seen in Instantiate, so a late cancel arriving after
                // Instantiate already ran never leaks into cancelled_reqs.
                if self
                    .highest_req_id
                    .get()
                    .is_none_or(|highest| req_id > highest)
                {
                    self.cancelled_reqs.borrow_mut().insert(req_id);
                }
            }
            UiCommand::Instantiate {
                req_id,
                node,
                descriptor,
                sample_rate,
                max_block_frames,
                preset,
                preset_program,
                reply,
            } => {
                self.highest_req_id.set(Some(
                    self.highest_req_id
                        .get()
                        .map_or(req_id, |prev| prev.max(req_id)),
                ));
                // A cancel that arrived after this command was queued may sit
                // in the mailbox behind it. Settle it before opening the
                // plugin; later commands are deferred in their original order.
                let mut cancel_pending = false;
                loop {
                    match self.rx.try_recv() {
                        Ok(UiCommand::CancelInstantiate(id)) if id == req_id => {
                            cancel_pending = true;
                        }
                        Ok(other) => self.deferred_cmds.borrow_mut().push_back(other),
                        Err(_) => break,
                    }
                }
                if cancel_pending
                    || self.cancelled_reqs.borrow_mut().remove(&req_id)
                    || self.should_quit.get()
                {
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
                // Same restore order as the engine's single-owner plugin
                // construction: state chunk, then factory program. Both run
                // before the live values below are read, so a restored preset
                // seeds the automation bank rather than being overwritten by
                // the scan-time defaults.
                if let Err(err) =
                    restore_controller_state(controller.as_mut(), preset.as_deref(), preset_program)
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
                            {
                                let removed = self.entries.borrow_mut().remove(&prev_id);
                                if let Some(mut prev_entry) = removed {
                                    prev_entry.controller.close_editor();
                                    self.entries.borrow_mut().insert(prev_id, prev_entry);
                                }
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
                // SAFETY: handle_command runs on the STA thread that owns the
                // message loop, which is the thread PostQuitMessage posts WM_QUIT
                // to; it takes no pointers.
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
}

impl StaState {
    fn on_timer(self: &Rc<Self>) {
        // A plugin's idle() may pump a nested modal loop and deliver WM_TIMER
        // again. Re-entry must not touch entries: the outer call has removed
        // the entry it is idling and only reinserts it after idle() returns.
        // Commands that arrive meanwhile stay in deferred_cmds and are drained
        // once dispatch returns and every entry is back in the map.
        if self.should_quit.get() || self.in_timer.get() {
            return;
        }
        struct ResetFlag<'a>(&'a Cell<bool>);
        impl Drop for ResetFlag<'_> {
            fn drop(&mut self) {
                self.0.set(false);
            }
        }
        self.in_timer.set(true);
        let _reset_in_timer = ResetFlag(&self.in_timer);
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
                // Only the instance currently bound to a node may publish its
                // state: a superseded instance kept alive for the outgoing
                // engine plan must never overwrite the new document/owner's
                // checkpoint for the same (reused) node ID.
                let active = self.active_by_node.borrow().get(&entry.node) == Some(&id);
                if active && let Ok(Some(bytes)) = entry.controller.save_state() {
                    self.shared
                        .push_dirty_checkpoint(entry.node, Arc::<[u8]>::from(bytes));
                }
            }
            self.entries.borrow_mut().insert(id, entry);
        }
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

// SAFETY: registered as CMD_CLASS's window procedure and only called by USER32
// on the thread that created the window, with a valid HWND and the message's
// documented parameter layout. GWLP_USERDATA is 0 until WM_CREATE stores the
// borrowed pointer and is cleared in WM_NCDESTROY before the owning Rc is
// dropped.
unsafe extern "system" fn cmd_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CREATE {
        // SAFETY: for WM_CREATE USER32 passes a valid CREATESTRUCTW in lparam
        // for the duration of this call; the reference is only read in this arm
        // and does not escape.
        let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        // SAFETY: hwnd is the command window currently being created on this
        // thread; lpCreateParams is the borrowed Rc::as_ptr(&sta) passed by
        // run_sta_thread, which keeps the Rc alive for the whole message loop.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize) };
        return LRESULT(0);
    }
    // SAFETY: hwnd is the command window delivered to this wndproc by USER32 on
    // its owning thread; GWLP_USERDATA holds either 0 or the pointer stored at
    // WM_CREATE. It is only dereferenced after the null check below.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const StaState;
    if !ptr.is_null() {
        // SAFETY: ptr is the Rc::as_ptr(&sta) stored at WM_CREATE. run_sta_thread
        // owns that Rc for the entire message loop and WM_NCDESTROY clears the
        // slot, so a non-null ptr still points to a live Rc allocation. The
        // increment pays for the temporary from_raw handle, which is dropped at
        // the end of this function; the original strong count is restored.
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
                // SAFETY: hwnd is the command window being destroyed on its
                // owning thread; clearing GWLP_USERDATA stops later messages from
                // reconstructing an Rc from a pointer that run_sta_thread drops
                // when it returns.
                unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
                // SAFETY: forwards the original WM_NCDESTROY parameters for the
                // valid command window to the default handler.
                return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
            }
            _ => {}
        }
    }
    // SAFETY: every other message is forwarded unchanged for the valid command
    // window delivered by USER32 to this wndproc.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod status_and_thread_tests {
    use super::*;
    use moiren_plugins::{PluginDescriptor, PluginFormat, PluginParameterSpec};

    struct FakeController {
        open: bool,
        descriptor: PluginDescriptor,
    }

    impl PluginController for FakeController {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }
        fn parameters(&self) -> &[PluginParameterSpec] {
            &[]
        }
        fn has_editor(&self) -> bool {
            true
        }
        fn is_editor_open(&self) -> bool {
            self.open
        }
        fn open_editor(
            &mut self,
            _parent: RawWindowHandle,
            _scale: f32,
            _callbacks: Arc<dyn EditorHostCallbacks>,
        ) -> Result<EditorSize, PluginError> {
            self.open = true;
            Ok(EditorSize {
                width: 200,
                height: 150,
            })
        }
        fn close_editor(&mut self) {
            self.open = false;
        }
        fn set_editor_scale(&mut self, _scale: f32) -> Result<Option<EditorSize>, PluginError> {
            Ok(None)
        }
        fn resize_editor(&mut self, size: EditorSize) -> Result<EditorSize, PluginError> {
            Ok(size)
        }
        fn idle(&mut self) {}
        fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
            Ok(None)
        }
        fn load_state(&mut self, _state: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }
        fn preset_names(&self) -> Vec<String> {
            Vec::new()
        }
        fn select_preset(&mut self, _index: u32) -> Result<(), PluginError> {
            Ok(())
        }
        fn parameter_value(&self, _id: u32) -> Result<Option<f64>, PluginError> {
            Ok(None)
        }
        fn take_state_dirty(&mut self) -> bool {
            false
        }
        fn reclaim_audio(&mut self, _audio: Box<dyn moiren_plugins::PluginInstance>) {}
    }

    #[test]
    fn sta_thread_records_nonzero_tid() {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(SharedHostState::default());
        let (wake, backend) = WinBackend::spawn(rx, shared).expect("spawn plugin ui thread");
        let rows: Vec<_> = moiren_threads::snapshot()
            .into_iter()
            .filter(|info| {
                info.name == "moiren-plugin-ui" || info.name.starts_with("moiren-plugin-ui #")
            })
            .collect();
        assert!(
            !rows.is_empty(),
            "moiren-plugin-ui thread row must be registered"
        );
        assert!(
            rows.iter().any(|row| row.tid != 0),
            "ThreadGuard::enter must record a real OS TID on moiren-plugin-ui: {rows:?}"
        );
        let _ = tx.send(UiCommand::Shutdown);
        wake.wake();
        backend.join();
    }

    #[test]
    fn pending_close_refreshes_editor_open_status_immediately() {
        let (_tx, rx) = mpsc::channel();
        let shared = Arc::new(SharedHostState::default());
        let sta = Rc::new(StaState {
            rx,
            shared: Arc::clone(&shared),
            next_instance_id: Cell::new(2),
            highest_req_id: Cell::new(None),
            cancelled_reqs: RefCell::new(HashSet::new()),
            deferred_cmds: RefCell::new(VecDeque::new()),
            pending_user_resizes: RefCell::new(VecDeque::new()),
            pending_dpi_changes: RefCell::new(VecDeque::new()),
            pending_closes: RefCell::new(VecDeque::new()),
            in_dispatch: Cell::new(false),
            in_timer: Cell::new(false),
            should_quit: Cell::new(false),
            cmd_hwnd: Cell::new(HWND(std::ptr::null_mut())),
            timer_active: Cell::new(false),
            entries: RefCell::new(HashMap::new()),
            active_by_node: RefCell::new(HashMap::new()),
            windows: RefCell::new(HashMap::new()),
        });
        let node = moiren_core::graph::LogicalGraph::new()
            .create_node(moiren_core::graph::NodeKind::Plugin, 2)
            .unwrap();
        let id = PluginInstanceId(1);
        let dirty = Arc::new(AtomicBool::new(false));
        let entry = HostedEntry {
            node,
            controller: Box::new(FakeController {
                open: true,
                descriptor: PluginDescriptor {
                    format: PluginFormat::Clap,
                    path: std::path::PathBuf::from("fake.clap"),
                    id: "com.example.fake".into(),
                    name: "Fake".into(),
                    vendor: String::new(),
                    version: String::new(),
                    input_channels: 2,
                    output_channels: 2,
                    is_synth: false,
                    has_editor: true,
                    categories: Vec::new(),
                    buses: Default::default(),
                },
            }),
            callbacks: Arc::new(HostCallbacks {
                wake: WinWake(0),
                resize: Mutex::new(None),
                dirty: Arc::clone(&dirty),
            }),
            dirty,
            dirty_deadline: None,
            last_error: None,
        };
        sta.active_by_node.borrow_mut().insert(node, id);
        sta.entries.borrow_mut().insert(id, entry);
        sta.refresh_node_status(node);
        assert!(shared.statuses.lock().unwrap()[&node].editor_open);

        sta.pending_closes.borrow_mut().push_back(node);
        sta.drain_after_dispatch();
        assert!(
            !shared.statuses.lock().unwrap()[&node].editor_open,
            "WM_CLOSE via pending_closes must immediately clear editor_open"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moiren_core::graph::{LogicalGraph, NodeKind};
    use moiren_plugins::{
        PluginInstance, PluginParameterSpec,
        spec::{PluginBusLayout, PluginDescriptor, PluginFormat},
    };

    fn test_sta() -> (mpsc::Sender<UiCommand>, Rc<StaState>) {
        let (tx, rx) = mpsc::channel();
        let sta = Rc::new(StaState {
            rx,
            shared: Arc::new(SharedHostState::default()),
            next_instance_id: Cell::new(1),
            highest_req_id: Cell::new(None),
            cancelled_reqs: RefCell::new(HashSet::new()),
            deferred_cmds: RefCell::new(VecDeque::new()),
            pending_user_resizes: RefCell::new(VecDeque::new()),
            pending_dpi_changes: RefCell::new(VecDeque::new()),
            pending_closes: RefCell::new(VecDeque::new()),
            in_dispatch: Cell::new(false),
            in_timer: Cell::new(false),
            should_quit: Cell::new(false),
            cmd_hwnd: Cell::new(HWND(std::ptr::null_mut())),
            timer_active: Cell::new(false),
            entries: RefCell::new(HashMap::new()),
            active_by_node: RefCell::new(HashMap::new()),
            windows: RefCell::new(HashMap::new()),
        });
        (tx, sta)
    }

    fn dummy_descriptor() -> PluginDescriptor {
        PluginDescriptor {
            format: PluginFormat::Vst3,
            path: std::path::PathBuf::from("nonexistent.vst3"),
            id: "00000000000000000000000000000000".into(),
            name: "Dummy".into(),
            vendor: String::new(),
            version: String::new(),
            input_channels: 2,
            output_channels: 2,
            is_synth: false,
            has_editor: false,
            categories: Vec::new(),
            buses: PluginBusLayout::default(),
        }
    }

    #[test]
    fn late_cancel_after_instantiate_does_not_leak_cancelled_reqs() {
        let (_tx, sta) = test_sta();
        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");

        // Early cancel before any Instantiate is seen is recorded.
        sta.handle_command(UiCommand::CancelInstantiate(10));
        assert!(sta.cancelled_reqs.borrow().contains(&10));

        // Instantiate(10) consumes the early cancel and advances highest_req_id to 10.
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        sta.handle_command(UiCommand::Instantiate {
            req_id: 10,
            node,
            descriptor: Box::new(dummy_descriptor()),
            sample_rate: 48_000.0,
            max_block_frames: 256,
            preset: None,
            preset_program: None,
            reply: reply_tx,
        });
        assert!(reply_rx.try_recv().expect("reply").is_err());
        assert_eq!(sta.highest_req_id.get(), Some(10));
        assert!(sta.cancelled_reqs.borrow().is_empty());

        // Late cancels with req_id <= highest_req_id are ignored so they never leak.
        sta.handle_command(UiCommand::CancelInstantiate(10));
        sta.handle_command(UiCommand::CancelInstantiate(9));
        assert!(sta.cancelled_reqs.borrow().is_empty());

        // A future cancel with req_id > highest_req_id is still recorded.
        sta.handle_command(UiCommand::CancelInstantiate(11));
        assert!(sta.cancelled_reqs.borrow().contains(&11));
    }

    struct ReenteringController {
        descriptor: PluginDescriptor,
        sta: Weak<StaState>,
        idle_calls: Rc<Cell<usize>>,
        panic_in_idle: bool,
        state: Option<Vec<u8>>,
    }

    impl PluginController for ReenteringController {
        fn descriptor(&self) -> &PluginDescriptor {
            &self.descriptor
        }

        fn parameters(&self) -> &[PluginParameterSpec] {
            &[]
        }

        fn has_editor(&self) -> bool {
            false
        }

        fn is_editor_open(&self) -> bool {
            false
        }

        fn open_editor(
            &mut self,
            _parent: RawWindowHandle,
            _scale: f32,
            _callbacks: Arc<dyn EditorHostCallbacks>,
        ) -> Result<EditorSize, PluginError> {
            Err(PluginError::Init("no editor".into()))
        }

        fn close_editor(&mut self) {}

        fn set_editor_scale(&mut self, _scale: f32) -> Result<Option<EditorSize>, PluginError> {
            Ok(None)
        }

        fn resize_editor(&mut self, _size: EditorSize) -> Result<EditorSize, PluginError> {
            Err(PluginError::Init("no editor".into()))
        }

        fn idle(&mut self) {
            self.idle_calls.set(self.idle_calls.get() + 1);
            if let Some(sta) = self.sta.upgrade() {
                // Simulate a nested modal message loop re-entering on_timer.
                sta.on_timer();
            }
            if self.panic_in_idle {
                panic!("simulated panic in plugin idle");
            }
        }

        fn load_state(&mut self, _data: &[u8]) -> Result<(), PluginError> {
            Ok(())
        }

        fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
            Ok(self.state.clone())
        }

        fn preset_names(&self) -> Vec<String> {
            Vec::new()
        }

        fn select_preset(&mut self, _index: u32) -> Result<(), PluginError> {
            Ok(())
        }

        fn parameter_value(&self, _id: u32) -> Result<Option<f64>, PluginError> {
            Ok(None)
        }

        fn take_state_dirty(&mut self) -> bool {
            false
        }

        fn reclaim_audio(&mut self, audio: Box<dyn PluginInstance>) {
            drop(audio);
        }
    }

    #[test]
    fn on_timer_blocks_reentrant_calls_and_resets_flag_on_unwind() {
        let (_tx, sta) = test_sta();
        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");
        let idle_calls = Rc::new(Cell::new(0));
        let dirty = Arc::new(AtomicBool::new(false));
        let id = PluginInstanceId(1);
        sta.entries.borrow_mut().insert(
            id,
            HostedEntry {
                node,
                controller: Box::new(ReenteringController {
                    descriptor: dummy_descriptor(),
                    sta: Rc::downgrade(&sta),
                    idle_calls: Rc::clone(&idle_calls),
                    panic_in_idle: false,
                    state: None,
                }),
                callbacks: Arc::new(HostCallbacks {
                    wake: WinWake(0),
                    resize: Mutex::new(None),
                    dirty,
                }),
                dirty: Arc::new(AtomicBool::new(false)),
                dirty_deadline: None,
                last_error: None,
            },
        );
        let node2 = graph.create_node(NodeKind::Plugin, 2).expect("second node");
        let second_idle = Rc::new(Cell::new(0));
        sta.entries.borrow_mut().insert(
            PluginInstanceId(2),
            HostedEntry {
                node: node2,
                controller: Box::new(ReenteringController {
                    descriptor: dummy_descriptor(),
                    sta: Rc::downgrade(&sta),
                    idle_calls: Rc::clone(&second_idle),
                    panic_in_idle: false,
                    state: None,
                }),
                callbacks: Arc::new(HostCallbacks {
                    wake: WinWake(0),
                    resize: Mutex::new(None),
                    dirty: Arc::new(AtomicBool::new(false)),
                }),
                dirty: Arc::new(AtomicBool::new(false)),
                dirty_deadline: None,
                last_error: None,
            },
        );

        sta.on_timer();
        assert_eq!(idle_calls.get(), 1);
        assert_eq!(
            second_idle.get(),
            1,
            "a re-entrant on_timer must not idle any entry twice"
        );
        assert!(!sta.in_timer.get());

        // Even if plugin idle() panics, the RAII guard resets in_timer.
        let panic_calls = Rc::new(Cell::new(0));
        sta.entries.borrow_mut().insert(
            id,
            HostedEntry {
                node,
                controller: Box::new(ReenteringController {
                    descriptor: dummy_descriptor(),
                    sta: Rc::downgrade(&sta),
                    idle_calls: Rc::clone(&panic_calls),
                    panic_in_idle: true,
                    state: None,
                }),
                callbacks: Arc::new(HostCallbacks {
                    wake: WinWake(0),
                    resize: Mutex::new(None),
                    dirty: Arc::new(AtomicBool::new(false)),
                }),
                dirty: Arc::new(AtomicBool::new(false)),
                dirty_deadline: None,
                last_error: None,
            },
        );
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sta.on_timer();
        }));
        assert!(panicked.is_err());
        assert_eq!(panic_calls.get(), 1);
        assert!(!sta.in_timer.get());
    }

    #[test]
    fn queued_cancel_preempts_instantiate() {
        let (tx, sta) = test_sta();
        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");
        tx.send(UiCommand::CancelInstantiate(21))
            .expect("queue the cancel behind the instantiate");
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        sta.handle_command(UiCommand::Instantiate {
            req_id: 21,
            node,
            descriptor: Box::new(dummy_descriptor()),
            sample_rate: 48_000.0,
            max_block_frames: 256,
            preset: None,
            preset_program: None,
            reply: reply_tx,
        });
        let reply = reply_rx.try_recv().expect("the instantiate must answer");
        assert!(
            matches!(&reply, Err(PluginError::Init(message)) if message == "cancelled"),
            "the queued cancel must skip opening the plugin"
        );
        assert!(sta.entries.borrow().is_empty());
        assert!(sta.cancelled_reqs.borrow().is_empty());
        assert_eq!(sta.highest_req_id.get(), Some(21));
    }

    #[test]
    fn on_timer_checkpoints_only_the_active_instance_for_a_node() {
        let (_tx, sta) = test_sta();
        let mut graph = LogicalGraph::new();
        let node = graph.create_node(NodeKind::Plugin, 2).expect("node");
        let idle_calls = Rc::new(Cell::new(0));
        for (id, bytes) in [(1u64, b"stale".to_vec()), (2u64, b"active".to_vec())] {
            sta.entries.borrow_mut().insert(
                PluginInstanceId(id),
                HostedEntry {
                    node,
                    controller: Box::new(ReenteringController {
                        descriptor: dummy_descriptor(),
                        sta: Weak::new(),
                        idle_calls: Rc::clone(&idle_calls),
                        panic_in_idle: false,
                        state: Some(bytes),
                    }),
                    callbacks: Arc::new(HostCallbacks {
                        wake: WinWake(0),
                        resize: Mutex::new(None),
                        dirty: Arc::new(AtomicBool::new(false)),
                    }),
                    dirty: Arc::new(AtomicBool::new(false)),
                    dirty_deadline: Some(Instant::now() - Duration::from_millis(1)),
                    last_error: None,
                },
            );
        }
        sta.active_by_node
            .borrow_mut()
            .insert(node, PluginInstanceId(2));
        sta.on_timer();
        let checkpoints = sta
            .shared
            .dirty_checkpoints
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        assert_eq!(checkpoints.len(), 1, "only the active instance may publish");
        assert_eq!(
            checkpoints.get(&node).map(|bytes| bytes.as_ref()),
            Some(&b"active"[..])
        );
    }
}
