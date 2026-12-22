//! One background thread with a Windows message loop. It owns:
//! - the global shortcuts (RegisterHotKey),
//! - the "which window is in front" hook (so the game-on-top logic reacts instantly),
//! - the coloured "show zones" boxes,
//! - a hidden window a second copy of the app can poke to open this one.
use crate::engine::Msg;
use crate::w32::{h, wide, Hwnd};
use std::collections::HashMap;
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const IPC_CLASS: &str = "G9Splitter3Ipc";
pub const WM_G9_OPEN: u32 = WM_APP + 10;
const WM_G9_HOTKEYS: u32 = WM_APP + 11;
const WM_G9_PAUSE: u32 = WM_APP + 12;
const WM_G9_OVERLAY: u32 = WM_APP + 13;
const WM_G9_OVERLAY_HIDE: u32 = WM_APP + 14;

static TX: OnceLock<Sender<Msg>> = OnceLock::new();
static IPC: AtomicIsize = AtomicIsize::new(0);
static THREAD: AtomicU32 = AtomicU32::new(0);
/// (id, modifiers, key, action, text)
static BINDINGS: Mutex<Vec<(i32, u32, u32, String, String)>> = Mutex::new(vec![]);
static REGISTERED: Mutex<Vec<i32>> = Mutex::new(vec![]);

pub struct Overlay {
    pub rect: crate::core::Rect,
    pub color: u32,
    pub outline: u32,
    pub text_color: u32,
    pub label: String,
}
static OVERLAYS_WANTED: Mutex<Vec<Overlay>> = Mutex::new(vec![]);
static OVERLAY_DATA: Mutex<Option<HashMap<Hwnd, (u32, u32, u32, String)>>> = Mutex::new(None);
static OVERLAY_WINS: Mutex<Vec<Hwnd>> = Mutex::new(vec![]);

fn send(m: Msg) {
    if let Some(tx) = TX.get() {
        let _ = tx.send(m);
    }
}

fn post(msg: u32) {
    let w = IPC.load(Ordering::SeqCst);
    if w != 0 {
        unsafe { PostMessageW(h(w), msg, 0, 0) };
    }
}

/// New shortcuts (the thread registers them and reports the ones another program has).
pub fn set_hotkeys(b: Vec<(i32, u32, u32, String, String)>) {
    *BINDINGS.lock().unwrap() = b;
    post(WM_G9_HOTKEYS);
}
/// While you press new keys for a shortcut, the old ones mustn't fire.
pub fn pause_hotkeys() {
    post(WM_G9_PAUSE);
}
pub fn show_overlays(list: Vec<Overlay>) {
    *OVERLAYS_WANTED.lock().unwrap() = list;
    post(WM_G9_OVERLAY);
}
pub fn hide_overlays() {
    post(WM_G9_OVERLAY_HIDE);
}
pub fn stop() {
    let t = THREAD.load(Ordering::SeqCst);
    if t != 0 {
        unsafe { PostThreadMessageW(t, WM_QUIT, 0, 0) };
    }
}

fn register_all(hwnd: HWND) {
    let mut reg = REGISTERED.lock().unwrap();
    for id in reg.drain(..) {
        unsafe { UnregisterHotKey(hwnd, id) };
    }
    let mut failed = vec![];
    for (id, mods, vk, _action, text) in BINDINGS.lock().unwrap().iter() {
        if unsafe { RegisterHotKey(hwnd, *id, *mods | MOD_NOREPEAT, *vk) } != 0 {
            reg.push(*id);
        } else {
            failed.push(text.clone());
        }
    }
    send(Msg::HotkeysFailed(failed));
}

unsafe extern "system" fn ipc_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            let id = wp as i32;
            let action = BINDINGS.lock().unwrap().iter().find(|b| b.0 == id).map(|b| b.3.clone());
            if let Some(a) = action {
                send(Msg::Hotkey(a));
            }
            0
        }
        WM_G9_OPEN => {
            send(Msg::Open);
            0
        }
        WM_G9_HOTKEYS => {
            register_all(hwnd);
            0
        }
        WM_G9_PAUSE => {
            let mut reg = REGISTERED.lock().unwrap();
            for id in reg.drain(..) {
                UnregisterHotKey(hwnd, id);
            }
            0
        }
        WM_G9_OVERLAY => {
            show_overlays_now();
            0
        }
        WM_G9_OVERLAY_HIDE => {
            for w in OVERLAY_WINS.lock().unwrap().iter() {
                ShowWindow(h(*w), SW_HIDE);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn rgb(c: u32) -> COLORREF {
    // 0xRRGGBB -> COLORREF (0x00BBGGRR)
    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        let data = OVERLAY_DATA.lock().unwrap().as_ref().and_then(|m| m.get(&(hwnd as Hwnd)).cloned());
        if let Some((color, outline, text, label)) = data {
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let ob = CreateSolidBrush(rgb(outline));
            FillRect(dc, &rc, ob);
            DeleteObject(ob as HGDIOBJ);
            let inner = RECT { left: rc.left + 6, top: rc.top + 6, right: rc.right - 6, bottom: rc.bottom - 6 };
            let fb = CreateSolidBrush(rgb(color));
            FillRect(dc, &inner, fb);
            DeleteObject(fb as HGDIOBJ);
            let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as i32;
            let face = wide("Segoe UI");
            let font = CreateFontW(-(26 * dpi / 72), 0, 0, 0, FW_BOLD as i32, 0, 0, 0, DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32, face.as_ptr());
            let old = SelectObject(dc, font as HGDIOBJ);
            SetBkMode(dc, TRANSPARENT as i32);
            SetTextColor(dc, rgb(text));
            let mut t: Vec<u16> = label.encode_utf16().collect();
            let mut measure = inner;
            DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut measure, DT_CENTER | DT_CALCRECT | DT_WORDBREAK);
            let th = measure.bottom - measure.top;
            let mut place = inner;
            place.top = inner.top + ((inner.bottom - inner.top) - th) / 2;
            DrawTextW(dc, t.as_mut_ptr(), t.len() as i32, &mut place, DT_CENTER | DT_WORDBREAK);
            SelectObject(dc, old);
            DeleteObject(font as HGDIOBJ);
        }
        EndPaint(hwnd, &ps);
        return 0;
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn show_overlays_now() {
    let wanted = std::mem::take(&mut *OVERLAYS_WANTED.lock().unwrap());
    let wins = OVERLAY_WINS.lock().unwrap().clone();
    let mut data = OVERLAY_DATA.lock().unwrap();
    let map = data.get_or_insert_with(HashMap::new);
    for (i, w) in wins.iter().enumerate() {
        unsafe {
            match wanted.get(i) {
                Some(o) if o.rect.2 > 0 && o.rect.3 > 0 => {
                    map.insert(*w, (o.color, o.outline, o.text_color, o.label.clone()));
                    SetWindowPos(h(*w), HWND_TOPMOST, o.rect.0, o.rect.1, o.rect.2, o.rect.3, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    InvalidateRect(h(*w), std::ptr::null(), 1);
                }
                _ => {
                    ShowWindow(h(*w), SW_HIDE);
                }
            }
        }
    }
}

unsafe extern "system" fn on_win_event(_hook: HWINEVENTHOOK, event: u32, hwnd: HWND, id_object: i32, id_child: i32, _t: u32, _ms: u32) {
    if !hwnd.is_null() && id_object == OBJID_WINDOW && id_child == 0 && event == EVENT_SYSTEM_FOREGROUND {
        send(Msg::Foreground);
    }
}

/// Start the thread. Returns once its windows exist.
pub fn start(tx: Sender<Msg>) {
    let _ = TX.set(tx);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::Builder::new().name("g9-messages".into()).spawn(move || unsafe {
        THREAD.store(windows_sys::Win32::System::Threading::GetCurrentThreadId(), Ordering::SeqCst);
        let inst = GetModuleHandleW(std::ptr::null());
        let cls = wide(IPC_CLASS);
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(ipc_proc);
        wc.hInstance = inst;
        wc.lpszClassName = cls.as_ptr();
        RegisterClassW(&wc);
        let title = wide("G9 Splitter 3");
        let ipc = CreateWindowExW(WS_EX_TOOLWINDOW, cls.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 0, 0,
            std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        IPC.store(ipc as Hwnd, Ordering::SeqCst);

        let ocls = wide("G9Splitter3Zone");
        let mut oc: WNDCLASSW = std::mem::zeroed();
        oc.lpfnWndProc = Some(overlay_proc);
        oc.hInstance = inst;
        oc.lpszClassName = ocls.as_ptr();
        oc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        RegisterClassW(&oc);
        let mut wins = vec![];
        for _ in 0..4 {
            let w = CreateWindowExW(WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                ocls.as_ptr(), title.as_ptr(), WS_POPUP, -32000, -32000, 1, 1,
                std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
            SetLayeredWindowAttributes(w, 0, 140, LWA_ALPHA);
            wins.push(w as Hwnd);
        }
        *OVERLAY_WINS.lock().unwrap() = wins;

        let hook = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, std::ptr::null_mut(),
            Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
        let _ = ready_tx.send(());
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !hook.is_null() {
            UnhookWinEvent(hook);
        }
        for id in REGISTERED.lock().unwrap().drain(..) {
            UnregisterHotKey(ipc, id);
        }
    }).expect("message thread");
    let _ = ready_rx.recv_timeout(std::time::Duration::from_secs(3));
}

/// Another copy is running: ask it to open its window. True if it was found.
pub fn wake_running_copy() -> bool {
    unsafe {
        let cls = wide(IPC_CLASS);
        let w = FindWindowW(cls.as_ptr(), std::ptr::null());
        if w.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        AllowSetForegroundWindow(pid);
        PostMessageW(w, WM_G9_OPEN, 0, 0) != 0
    }
}
