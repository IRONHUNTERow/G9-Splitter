//! Thin, safe wrappers around the Windows calls G9 Splitter needs. Window handles are kept
//! as plain integers (isize) so they can travel between threads.
#![allow(clippy::missing_safety_doc)]
use crate::core::Rect;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub type Hwnd = isize;

#[inline]
pub fn h(x: Hwnd) -> HWND {
    x as HWND
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

// ---------------------------------------------------------------- styles / constants
pub const FRAME_STYLES: i32 = (WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX) as i32;
pub const FRAME_EXSTYLES: i32 = (WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE) as i32;
pub const MOVE_FLAGS: u32 = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
pub const SHELL_CLASSES: &[&str] = &["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Progman", "WorkerW",
    "Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow", "MultitaskingViewFrame", "TaskSwitcherWnd",
    "ForegroundStaging", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland"];

pub fn style(hwnd: Hwnd) -> i32 {
    unsafe { GetWindowLongPtrW(h(hwnd), GWL_STYLE) as i32 }
}
pub fn exstyle(hwnd: Hwnd) -> i32 {
    unsafe { GetWindowLongPtrW(h(hwnd), GWL_EXSTYLE) as i32 }
}
pub fn set_style(hwnd: Hwnd, v: i32) {
    unsafe { SetWindowLongPtrW(h(hwnd), GWL_STYLE, v as u32 as isize) };
}
pub fn set_exstyle(hwnd: Hwnd, v: i32) {
    unsafe { SetWindowLongPtrW(h(hwnd), GWL_EXSTYLE, v as u32 as isize) };
}
pub fn has_caption(hwnd: Hwnd) -> bool {
    style(hwnd) & WS_CAPTION as i32 == WS_CAPTION as i32
}
pub fn is_window(hwnd: Hwnd) -> bool {
    hwnd != 0 && unsafe { IsWindow(h(hwnd)) } != 0
}
pub fn is_iconic(hwnd: Hwnd) -> bool {
    unsafe { IsIconic(h(hwnd)) != 0 }
}
pub fn is_zoomed(hwnd: Hwnd) -> bool {
    unsafe { IsZoomed(h(hwnd)) != 0 }
}
pub fn is_visible(hwnd: Hwnd) -> bool {
    unsafe { IsWindowVisible(h(hwnd)) != 0 }
}
pub fn is_topmost(hwnd: Hwnd) -> bool {
    exstyle(hwnd) & WS_EX_TOPMOST as i32 != 0
}
pub fn foreground() -> Hwnd {
    unsafe { GetForegroundWindow() as Hwnd }
}
pub fn set_pos(hwnd: Hwnd, after: Hwnd, r: Rect, flags: u32) -> bool {
    unsafe { SetWindowPos(h(hwnd), h(after), r.0, r.1, r.2, r.3, flags) != 0 }
}
pub fn set_topmost(hwnd: Hwnd, on: bool) {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe {
        SetWindowPos(h(hwnd), after, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
    }
}
pub fn show_async(hwnd: Hwnd, cmd: i32) {
    unsafe { ShowWindowAsync(h(hwnd), cmd) };
}

pub fn window_title(hwnd: Hwnd) -> String {
    unsafe {
        let n = GetWindowTextLengthW(h(hwnd));
        if n <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize + 1];
        GetWindowTextW(h(hwnd), buf.as_mut_ptr(), n + 1);
        from_wide(&buf)
    }
}
pub fn class_name(hwnd: Hwnd) -> String {
    let mut buf = [0u16; 256];
    unsafe { GetClassNameW(h(hwnd), buf.as_mut_ptr(), 256) };
    from_wide(&buf)
}
pub fn window_pid(hwnd: Hwnd) -> u32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h(hwnd), &mut pid) };
    pid
}
pub fn window_rect(hwnd: Hwnd) -> Rect {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetWindowRect(h(hwnd), &mut r) };
    (r.left, r.top, r.right - r.left, r.bottom - r.top)
}
/// The rectangle you actually see (without Windows 10/11's invisible borders).
pub fn visible_rect(hwnd: Hwnd) -> Rect {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    let hr = unsafe {
        DwmGetWindowAttribute(h(hwnd), DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut _ as *mut c_void,
            std::mem::size_of::<RECT>() as u32)
    };
    if hr == 0 {
        (r.left, r.top, r.right - r.left, r.bottom - r.top)
    } else {
        window_rect(hwnd)
    }
}
pub fn is_cloaked(hwnd: Hwnd) -> bool {
    let mut v: i32 = 0;
    unsafe {
        DwmGetWindowAttribute(h(hwnd), DWMWA_CLOAKED as u32, &mut v as *mut _ as *mut c_void, 4);
    }
    v != 0
}

// ---------------------------------------------------------------- processes
pub fn exe_path(pid: u32) -> String {
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return String::new();
        }
        let mut buf = vec![0u16; 1024];
        let mut size = 1024u32;
        let ok = QueryFullProcessImageNameW(hp, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size);
        CloseHandle(hp);
        if ok != 0 { from_wide(&buf) } else { String::new() }
    }
}
pub fn exe_name(pid: u32) -> String {
    let p = exe_path(pid);
    p.rsplit('\\').next().unwrap_or("").to_string()
}

static EXE_CACHE: Mutex<Option<HashMap<u32, (String, Instant)>>> = Mutex::new(None);

/// exe name, remembered for 30 s (the window list is read every second or two). Falls back to
/// Windows' process list for helpers that can't be opened (browsers' sound processes etc.).
pub fn exe_name_cached(pid: u32) -> String {
    let mut g = EXE_CACHE.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    if let Some((e, t)) = map.get(&pid) {
        if t.elapsed() < Duration::from_secs(30) {
            return e.clone();
        }
    }
    let mut e = exe_name(pid);
    if e.is_empty() {
        e = process_list().get(&pid).map(|p| p.1.clone()).unwrap_or_default();
    }
    if map.len() > 400 {
        map.clear();
    }
    map.insert(pid, (e.clone(), Instant::now()));
    e
}

/// pid -> (parent pid, exe name) for every running process.
pub fn process_list() -> HashMap<u32, (u32, String)> {
    let mut out = HashMap::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            out.insert(e.th32ProcessID, (e.th32ParentProcessID, from_wide(&e.szExeFile)));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

pub fn process_elevated(pid: u32) -> Option<bool> {
    use windows_sys::Win32::Security::*;
    unsafe {
        let hp = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if hp.is_null() {
            return None;
        }
        let mut tok: HANDLE = std::ptr::null_mut();
        let mut res = None;
        if OpenProcessToken(hp, TOKEN_QUERY, &mut tok) != 0 {
            let mut val: u32 = 0;
            let mut ret = 0u32;
            if GetTokenInformation(tok, TokenElevation, &mut val as *mut _ as *mut c_void, 4, &mut ret) != 0 {
                res = Some(val != 0);
            }
            CloseHandle(tok);
        }
        CloseHandle(hp);
        res
    }
}

pub fn is_admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

pub fn terminate(pid: u32) -> bool {
    unsafe {
        let hp = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if hp.is_null() {
            return false;
        }
        let ok = TerminateProcess(hp, 1) != 0;
        CloseHandle(hp);
        ok
    }
}

/// CPU time this process has used so far (all threads), in seconds.
pub fn process_cpu_seconds() -> f64 {
    unsafe {
        let (mut a, mut b, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) =
            (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed());
        GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u);
        let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
        f(k) + f(u)
    }
}
pub fn uptime_minutes() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() / 60000 }
}

// ---------------------------------------------------------------- monitors
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub device: String,
    pub rect: Rect,
    pub work: Rect,
    pub primary: bool,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn cb(hm: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
        let out = &mut *(lp as *mut Vec<Monitor>);
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hm, &mut info as *mut _ as *mut MONITORINFO) != 0 {
            let r = info.monitorInfo.rcMonitor;
            let w = info.monitorInfo.rcWork;
            out.push(Monitor {
                device: from_wide(&info.szDevice),
                rect: (r.left, r.top, r.right - r.left, r.bottom - r.top),
                work: (w.left, w.top, w.right - w.left, w.bottom - w.top),
                primary: info.monitorInfo.dwFlags & 1 != 0,
            });
        }
        1
    }
    let mut out: Vec<Monitor> = vec![];
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(cb), &mut out as *mut _ as LPARAM) };
    out.sort_by_key(|m| (m.rect.0, m.rect.1));
    out
}

// ---------------------------------------------------------------- windows
#[derive(Clone, Debug)]
pub struct Win {
    pub hwnd: Hwnd,
    pub title: String,
    pub exe: String,
    pub pid: u32,
}

/// The program windows you'd see in Alt+Tab (cheap checks first, the compositor last).
pub fn list_windows(skip_pid: u32) -> Vec<Win> {
    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let out = &mut *(lp as *mut Vec<Hwnd>);
        out.push(hwnd as Hwnd);
        1
    }
    let mut all: Vec<Hwnd> = Vec::with_capacity(512);
    unsafe { EnumWindows(Some(cb), &mut all as *mut _ as LPARAM) };
    let mut out = vec![];
    for hwnd in all {
        unsafe {
            if IsWindowVisible(h(hwnd)) == 0 || !GetWindow(h(hwnd), GW_OWNER).is_null() {
                continue;
            }
        }
        if exstyle(hwnd) & WS_EX_TOOLWINDOW as i32 != 0 {
            continue;
        }
        let title = window_title(hwnd);
        if title.is_empty() {
            continue;
        }
        let pid = window_pid(hwnd);
        if pid == skip_pid || is_cloaked(hwnd) {
            continue;
        }
        let exe = exe_name_cached(pid);
        if title == "Program Manager" && exe.eq_ignore_ascii_case("explorer.exe") {
            continue;
        }
        out.push(Win { hwnd, title, exe, pid });
    }
    out
}

/// The taskbar(s), found by name.
pub fn taskbars() -> Vec<Hwnd> {
    let mut out = vec![];
    for cls in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        let w = wide(cls);
        let mut hw: HWND = std::ptr::null_mut();
        for _ in 0..16 {
            hw = unsafe { FindWindowExW(std::ptr::null_mut(), hw, w.as_ptr(), std::ptr::null()) };
            if hw.is_null() {
                break;
            }
            out.push(hw as Hwnd);
        }
    }
    out
}

/// True if window a is above window b in the Z-order.
pub fn is_above(a: Hwnd, b: Hwnd) -> bool {
    let mut cur = unsafe { GetWindow(h(b), GW_HWNDPREV) } as Hwnd;
    let mut n = 0;
    while cur != 0 && n < 5000 {
        if cur == a {
            return true;
        }
        cur = unsafe { GetWindow(h(cur), GW_HWNDPREV) } as Hwnd;
        n += 1;
    }
    false
}

static SLOW_UNTIL: Mutex<Option<HashMap<Hwnd, Instant>>> = Mutex::new(None);

/// True if the window's program answers within `ms` (a busy one is skipped for a few seconds).
pub fn window_responds(hwnd: Hwnd, ms: u32) -> bool {
    {
        let mut g = SLOW_UNTIL.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if let Some(t) = m.get(&hwnd) {
            if Instant::now() < *t {
                return false;
            }
        }
    }
    let mut res: usize = 0;
    let ok = unsafe { SendMessageTimeoutW(h(hwnd), WM_NULL, 0, 0, SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, ms, &mut res) } != 0;
    if !ok {
        let mut g = SLOW_UNTIL.lock().unwrap();
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() > 200 {
            m.clear();
        }
        m.insert(hwnd, Instant::now() + Duration::from_secs(3));
    }
    ok
}

/// Bring a window to the front even though the click happened in our own window.
pub fn focus_window(hwnd: Hwnd) {
    unsafe {
        if SetForegroundWindow(h(hwnd)) == 0 {
            keybd_event(VK_MENU as u8, 0, 0, 0);
            keybd_event(VK_MENU as u8, 0, KEYEVENTF_KEYUP, 0);
            SetForegroundWindow(h(hwnd));
        }
    }
}
pub fn allow_set_foreground_any() {
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Move a normal window so the part you SEE lines up exactly.
pub fn move_visible(hwnd: Hwnd, r: Rect, sync: bool) -> bool {
    let (wx, wy, ww, wh) = window_rect(hwnd);
    let (vx, vy, vw, vh) = visible_rect(hwnd);
    let (dl, dt) = (vx - wx, vy - wy);
    let (dr, db) = ((wx + ww) - (vx + vw), (wy + wh) - (vy + vh));
    let flags = if sync { MOVE_FLAGS & !SWP_ASYNCWINDOWPOS } else { MOVE_FLAGS };
    set_pos(hwnd, 0, (r.0 - dl, r.1 - dt, r.2 + dl + dr, r.3 + dt + db), flags)
}

pub fn clip_cursor(r: Option<Rect>) {
    unsafe {
        match r {
            Some((x, y, w, hh)) => {
                let rc = RECT { left: x, top: y, right: x + w, bottom: y + hh };
                ClipCursor(&rc);
            }
            None => {
                ClipCursor(std::ptr::null());
            }
        }
    }
}

pub fn message_box(text: &str, title: &str, flags: u32) -> i32 {
    let (t, c) = (wide(text), wide(title));
    unsafe { MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

// ---------------------------------------------------------------- registry
pub fn reg_get_str(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let (s, n) = (wide(sub), wide(name));
    let mut size: u32 = 0;
    unsafe {
        if RegGetValueW(root, s.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            std::ptr::null_mut(), std::ptr::null_mut(), &mut size) != 0
        {
            return None;
        }
        let mut buf = vec![0u16; size as usize / 2 + 1];
        if RegGetValueW(root, s.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut size) != 0
        {
            return None;
        }
        Some(from_wide(&buf))
    }
}
pub fn reg_set_str(root: HKEY, sub: &str, name: &str, value: &str) -> bool {
    let (s, n, v) = (wide(sub), wide(name), wide(value));
    unsafe { RegSetKeyValueW(root, s.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr() as *const c_void, (v.len() * 2) as u32) == 0 }
}
pub fn reg_delete_value(root: HKEY, sub: &str, name: &str) -> bool {
    let (s, n) = (wide(sub), wide(name));
    unsafe { RegDeleteKeyValueW(root, s.as_ptr(), n.as_ptr()) == 0 }
}
/// Windows' own list of games (Game Bar), as lower-case exe names, plus a stamp that changes
/// when Windows changes the list (so it's only read again then).
pub fn game_config_store(prev_stamp: Option<(u32, u64)>) -> Option<((u32, u64), std::collections::HashSet<String>)> {
    let sub = wide(r"System\GameConfigStore\Children");
    unsafe {
        let mut k: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut k) != 0 {
            return None;
        }
        let mut count = 0u32;
        let mut ft: FILETIME = std::mem::zeroed();
        RegQueryInfoKeyW(k, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), &mut count,
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            std::ptr::null_mut(), std::ptr::null_mut(), &mut ft);
        let stamp = (count, (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64);
        if Some(stamp) == prev_stamp {
            RegCloseKey(k);
            return None;
        }
        let mut found = std::collections::HashSet::new();
        let val = wide("MatchedExeFullPath");
        for i in 0..count + 100 {
            let mut name = vec![0u16; 256];
            let mut nlen = 256u32;
            if RegEnumKeyExW(k, i, name.as_mut_ptr(), &mut nlen, std::ptr::null(), std::ptr::null_mut(),
                std::ptr::null_mut(), std::ptr::null_mut()) != 0
            {
                break;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = 2048u32;
            if RegGetValueW(k, name.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void, &mut size) == 0
            {
                let p = from_wide(&buf);
                if let Some(b) = p.rsplit('\\').next() {
                    if !b.is_empty() {
                        found.insert(b.to_lowercase());
                    }
                }
            }
        }
        RegCloseKey(k);
        Some((stamp, found))
    }
}

// ---------------------------------------------------------------- pictures (icons, previews)
fn png_encode(w: u32, hgt: u32, data: &[u8], alpha: bool) -> Option<Vec<u8>> {
    let mut out = vec![];
    {
        let mut enc = png::Encoder::new(&mut out, w, hgt);
        enc.set_color(if alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(data).ok()?;
    }
    Some(out)
}

unsafe fn dib(dc: HDC, w: i32, hh: i32) -> (HBITMAP, *mut u8) {
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -hh;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = std::ptr::null_mut();
    let hb = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    (hb, bits as *mut u8)
}

/// Draw an icon on black and on white, work out the transparency, return PNG bytes.
pub fn icon_png(hicon: HICON, size: i32) -> Option<Vec<u8>> {
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let mem = CreateCompatibleDC(screen);
        let (hb, bits) = dib(screen, size, size);
        if hb.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            return None;
        }
        let old = SelectObject(mem, hb as HGDIOBJ);
        let n = (size * size * 4) as usize;
        let mut shots = vec![];
        for rop in [BLACKNESS, WHITENESS] {
            PatBlt(mem, 0, 0, size, size, rop);
            DrawIconEx(mem, 0, 0, hicon, size, size, 0, std::ptr::null_mut(), DI_NORMAL);
            GdiFlush();
            shots.push(std::slice::from_raw_parts(bits, n).to_vec());
        }
        SelectObject(mem, old);
        DeleteObject(hb as HGDIOBJ);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
        let (black, white) = (&shots[0], &shots[1]);
        let mut out = vec![0u8; n];
        for i in (0..n).step_by(4) {
            let a = (255 - (white[i + 1] as i32 - black[i + 1] as i32)).clamp(0, 255);
            if a > 0 {
                out[i] = (black[i + 2] as i32 * 255 / a).min(255) as u8;
                out[i + 1] = (black[i + 1] as i32 * 255 / a).min(255) as u8;
                out[i + 2] = (black[i] as i32 * 255 / a).min(255) as u8;
                out[i + 3] = a as u8;
            }
        }
        png_encode(size as u32, size as u32, &out, true)
    }
}

/// The program's icon: from its .exe (sharp, 64px), else from the window.
pub fn window_icon_png(hwnd: Hwnd, path: &str) -> Option<Vec<u8>> {
    unsafe {
        let mut hicon: HICON = std::ptr::null_mut();
        let mut owned = false;
        let base = path.rsplit('\\').next().unwrap_or("").to_lowercase();
        if !path.is_empty() && base != "applicationframehost.exe" && base != "explorer.exe" {
            let p = wide(path);
            let mut id = 0u32;
            let got = PrivateExtractIconsW(p.as_ptr(), 0, 64, 64, &mut hicon, &mut id, 1, 0);
            if got > 0 && got != u32::MAX && !hicon.is_null() {
                owned = true;
            } else {
                hicon = std::ptr::null_mut();
            }
        }
        if hicon.is_null() {
            for which in [1usize, 2, 0] {
                let mut res: usize = 0;
                if SendMessageTimeoutW(h(hwnd), WM_GETICON, which, 0, SMTO_ABORTIFHUNG, 150, &mut res) != 0 && res != 0 {
                    hicon = res as HICON;
                    break;
                }
            }
            if hicon.is_null() {
                let mut v = GetClassLongPtrW(h(hwnd), GCLP_HICON);
                if v == 0 {
                    v = GetClassLongPtrW(h(hwnd), GCLP_HICONSM);
                }
                hicon = v as HICON;
            }
        }
        if hicon.is_null() {
            return None;
        }
        let png = icon_png(hicon, 64);
        if owned {
            DestroyIcon(hicon);
        }
        png
    }
}

/// A small picture of a window (it asks the program to draw itself).
pub fn window_thumb_png(hwnd: Hwnd, max_w: i32) -> Option<Vec<u8>> {
    unsafe {
        if !is_window(hwnd) || is_iconic(hwnd) || IsHungAppWindow(h(hwnd)) != 0 {
            return None;
        }
        let (x, y, w, hh) = window_rect(hwnd);
        if w < 20 || hh < 20 {
            return None;
        }
        let tw = max_w.min(w);
        let th = ((hh as f64 * tw as f64 / w as f64).round() as i32).max(1);
        let screen = GetDC(std::ptr::null_mut());
        let big_dc = CreateCompatibleDC(screen);
        let big = CreateCompatibleBitmap(screen, w, hh);
        let old_big = SelectObject(big_dc, big as HGDIOBJ);
        let small_dc = CreateCompatibleDC(screen);
        let (small, bits) = dib(screen, tw, th);
        let old_small = SelectObject(small_dc, small as HGDIOBJ);
        let mut result = None;
        if !big.is_null() && !small.is_null() && !bits.is_null() && PrintWindow(h(hwnd), big_dc, 2) != 0 {
            SetStretchBltMode(small_dc, HALFTONE);
            SetBrushOrgEx(small_dc, 0, 0, std::ptr::null_mut());
            let (vx, vy, vw, vh) = visible_rect(hwnd);
            let (sx, sy) = ((vx - x).max(0), (vy - y).max(0));
            let (sw, sh) = (vw.min(w - sx), vh.min(hh - sy));
            StretchBlt(small_dc, 0, 0, tw, th, big_dc, sx, sy, sw, sh, SRCCOPY);
            GdiFlush();
            let n = (tw * th) as usize;
            let src = std::slice::from_raw_parts(bits, n * 4);
            let mut rgb = vec![0u8; n * 3];
            for i in 0..n {
                rgb[i * 3] = src[i * 4 + 2];
                rgb[i * 3 + 1] = src[i * 4 + 1];
                rgb[i * 3 + 2] = src[i * 4];
            }
            result = png_encode(tw as u32, th as u32, &rgb, false);
        }
        SelectObject(small_dc, old_small);
        SelectObject(big_dc, old_big);
        if !small.is_null() {
            DeleteObject(small as HGDIOBJ);
        }
        if !big.is_null() {
            DeleteObject(big as HGDIOBJ);
        }
        DeleteDC(small_dc);
        DeleteDC(big_dc);
        ReleaseDC(std::ptr::null_mut(), screen);
        result
    }
}
