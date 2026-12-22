//! g9_splitter_run.log (start / stop / stalls, last 150 lines) and g9_splitter_error.log.
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

static DIR: OnceLock<PathBuf> = OnceLock::new();

pub fn init(dir: PathBuf) {
    let _ = DIR.set(dir);
}
pub fn app_dir() -> PathBuf {
    DIR.get().cloned().unwrap_or_else(|| PathBuf::from("."))
}

/// Local time as "YYYY-MM-DD HH:MM:SS".
pub fn stamp() -> String {
    #[cfg(windows)]
    unsafe {
        let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        return format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
    #[allow(unreachable_code)]
    {
        let s = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("@{s}")
    }
}

pub fn run_log(msg: &str) {
    let p = app_dir().join("g9_splitter_run.log");
    let mut lines: Vec<String> = std::fs::read_to_string(&p).unwrap_or_default().lines().map(String::from).collect();
    if lines.len() > 150 {
        lines.drain(..lines.len() - 150);
    }
    lines.push(format!("{}  [{}] {}", stamp(), std::process::id(), msg));
    let _ = std::fs::write(&p, lines.join("\n") + "\n");
}

pub fn error_log(msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(app_dir().join("g9_splitter_error.log")) {
        let _ = writeln!(f, "{} {}", stamp(), msg);
    }
}

/// Panics go to the error log instead of vanishing.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let msg = info.payload().downcast_ref::<&str>().map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
        error_log(&format!("[{}] problem at {loc}: {msg}",
            std::thread::current().name().unwrap_or("?")));
    }));
}
