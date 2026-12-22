#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! G9 Splitter 3 - Left | Game | Right for ultrawide monitors, rebuilt in Rust.
mod core;

#[cfg(windows)]
mod applog;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod msgthread;
#[cfg(windows)]
mod server;
#[cfg(windows)]
mod startup;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod w32;

#[cfg(not(windows))]
fn main() {
    eprintln!("G9 Splitter only runs on Windows.");
}

#[cfg(windows)]
fn main() {
    use applog::run_log;
    use std::sync::Arc;

    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    applog::init(exe_dir.clone());
    applog::install_panic_hook();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let tray_start = args.iter().any(|a| a == "--tray");
    let restarted = args.iter().any(|a| a == "--restarted");
    let by = startup::launched_by();
    run_log(&format!("{} (started by {by}, version {})", ("start ".to_string() + &args.join(" ")).trim(), engine::VERSION));

    // ---- only one copy
    let Some(_mutex) = single_instance("Local\\G9Splitter3_Engine", restarted) else {
        run_log("not started: already running");
        let first = by.split(" < ").next().unwrap_or("").to_lowercase();
        if startup::BACKGROUND_LAUNCHERS.contains(&first.as_str()) {
            run_log("started again in the background (not by you) - leaving the window closed");
        } else if !msgthread::wake_running_copy() {
            w32::message_box("G9 Splitter 3 is already running.", "G9 Splitter 3", 0x40);
        }
        return;
    };

    // ---- G9 Splitter 2 running too? Both would move your windows around.
    if mutex_exists("Local\\G9Splitter2_Engine") {
        if tray_start {
            run_log("G9 Splitter 2 is running - G9 Splitter 3 stays off (turn on 'Start with Windows' in G9 Splitter 3 to switch)");
            return;
        }
        let r = w32::message_box(
            "G9 Splitter 2 is running too. Both would move your windows around.\n\n\
             Yes - quit G9 Splitter 2 and use G9 Splitter 3\nNo - run both anyway\nCancel - don't start G9 Splitter 3",
            "G9 Splitter 3", 0x23);
        match r {
            6 => close_v2(),
            7 => {}
            _ => return,
        }
    }

    unsafe {
        let id = w32::wide("OleJakob.G9Splitter3");
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr());
    }

    // ---- settings (first start: bring over G9 Splitter 2's)
    let cfg_path = exe_dir.join("g9_splitter_config.json");
    let mut text = std::fs::read_to_string(&cfg_path).ok();
    if text.is_none() {
        let mut cands = vec![exe_dir.join("..").join("G9Splitter 2").join("g9_splitter_config.json")];
        if let Ok(home) = std::env::var("USERPROFILE") {
            cands.push(std::path::Path::new(&home).join("Documents").join("G9Splitter 2").join("g9_splitter_config.json"));
        }
        for c in cands {
            if let Ok(t) = std::fs::read_to_string(&c) {
                run_log(&format!("brought over the settings from G9 Splitter 2 ({})", c.display()));
                text = Some(t);
                break;
            }
        }
    }
    let mut cfg = core::parse_config(text.as_deref());
    cfg.insert("setup_done".into(), serde_json::json!(true));

    // ---- start everything
    let (tx, rx) = std::sync::mpsc::channel();
    let sh = Arc::new(engine::Shared::new(tx.clone()));
    let event_loop = ui::new_event_loop();
    *sh.proxy.lock().unwrap() = Some(event_loop.create_proxy());
    msgthread::start(tx.clone());
    let url = server::start(sh.clone(), std::env::var("G9_TEST_TOKEN").unwrap_or_else(|_| token()));
    run_log(&format!("interface on {}", url.split("/?").next().unwrap_or("")));
    let sh2 = sh.clone();
    std::thread::Builder::new().name("g9-engine".into()).spawn(move || {
        let e = engine::Engine::new(cfg, cfg_path, sh2);
        log_ready();
        e.run(rx);
    }).expect("engine thread");
    watchdog(sh.clone());
    ui::run(event_loop, sh, url + "&host=webview", !tray_start);
}

#[cfg(windows)]
fn single_instance(name: &str, wait: bool) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let n = w32::wide(name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(if wait { 8 } else { 0 });
    loop {
        unsafe {
            let hm = CreateMutexW(std::ptr::null(), 0, n.as_ptr());
            if !hm.is_null() && GetLastError() != ERROR_ALREADY_EXISTS {
                return Some(hm);
            }
            if !hm.is_null() {
                CloseHandle(hm);
            }
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(windows)]
fn mutex_exists(name: &str) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let n = w32::wide(name);
    unsafe {
        let hm = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, n.as_ptr());
        if hm.is_null() {
            return false;
        }
        CloseHandle(hm);
        true
    }
}

/// Quit G9 Splitter 2: its window first (so it doesn't restart its engine), then the engine.
#[cfg(windows)]
fn close_v2() {
    let me = std::process::id();
    let mut ui_pids = vec![];
    let mut engine_pids = vec![];
    for w in w32::list_windows(me) {
        if w.title == "G9 Splitter" && ["pythonw.exe", "python.exe", "g9-splitter-2.exe"].contains(&w.exe.to_lowercase().as_str()) {
            ui_pids.push(w.pid);
        }
    }
    unsafe {
        use windows_sys::core::BOOL;
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            let out = &mut *(lp as *mut Vec<isize>);
            out.push(hwnd as isize);
            1
        }
        let mut all: Vec<isize> = vec![];
        windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(Some(cb), &mut all as *mut _ as LPARAM);
        for hwnd in all {
            if w32::class_name(hwnd).starts_with("G9SplitterTray_G9Splitter2_") {
                engine_pids.push(w32::window_pid(hwnd));
            }
        }
    }
    for (pid, (_, name)) in w32::process_list() {
        if name.eq_ignore_ascii_case("G9-Splitter-2.exe") && pid != me {
            engine_pids.push(pid);
        }
    }
    for p in ui_pids.iter().chain(engine_pids.iter()) {
        w32::terminate(*p);
    }
    w32::clip_cursor(None);
    applog::run_log(&format!("closed G9 Splitter 2 (window {:?}, engine {:?})", ui_pids, engine_pids));
    for _ in 0..10 {
        if !mutex_exists("Local\\G9Splitter2_Engine") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

/// A secret for the local web server (only our own window knows it).
#[cfg(windows)]
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut s = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i ^ std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0));
        h.write_u32(std::process::id());
        s += &format!("{:016x}", h.finish());
    }
    s
}

#[cfg(windows)]
fn log_ready() {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    unsafe {
        let (mut c, mut e, mut k, mut u): (FILETIME, FILETIME, FILETIME, FILETIME) =
            (std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed(), std::mem::zeroed());
        GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u);
        let mut now: FILETIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime(&mut now);
        let f = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        let secs = (f(now).saturating_sub(f(c))) as f64 / 1e7;
        applog::run_log(&format!("engine ready {secs:.1}s after it was started (Windows has been on for {} min)", w32::uptime_minutes()));
    }
}

/// Notes in the run log if the engine ever gets stuck, or uses a lot of CPU.
#[cfg(windows)]
fn watchdog(sh: std::sync::Arc<engine::Shared>) {
    use std::sync::atomic::Ordering;
    std::thread::Builder::new().name("g9-watchdog".into()).spawn(move || {
        let mut reported = std::time::Instant::now() - std::time::Duration::from_secs(60);
        let mut busy_logged = reported - std::time::Duration::from_secs(600);
        let (mut cpu0, mut t0, mut n) = (w32::process_cpu_seconds(), std::time::Instant::now(), 0u64);
        loop {
            std::thread::sleep(std::time::Duration::from_secs(2));
            let beat = sh.heartbeat.load(Ordering::Relaxed);
            let stuck = sh.started.elapsed().as_millis() as u64 - beat.min(sh.started.elapsed().as_millis() as u64);
            if beat > 0 && stuck > 6000 && reported.elapsed().as_secs() > 30 {
                reported = std::time::Instant::now();
                applog::run_log(&format!("not responding for {}s, busy with: {}", stuck / 1000, *sh.activity.lock().unwrap()));
            }
            n += 1;
            if n % 5 == 0 {
                let (cpu, now) = (w32::process_cpu_seconds(), std::time::Instant::now());
                let pct = (cpu - cpu0) / now.duration_since(t0).as_secs_f64().max(0.1) * 100.0;
                cpu0 = cpu;
                t0 = now;
                if pct > 30.0 && busy_logged.elapsed().as_secs() > 600 {
                    busy_logged = now;
                    applog::run_log(&format!("busy: used {pct:.0}% of one CPU core over the last 10s (engine: {})",
                        *sh.activity.lock().unwrap()));
                }
            }
        }
    }).ok();
}
