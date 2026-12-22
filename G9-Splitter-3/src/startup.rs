//! Start with Windows: a Task Scheduler "at sign-in" task (fast), or the Run list if Windows
//! won't allow the task. Turning it on also turns G9 Splitter 2's start-up off, so only one
//! of them starts.
use crate::applog::{error_log, run_log};
use crate::w32::{self, wide};
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

pub const TASK_NAME: &str = "G9 Splitter 3";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NO_WINDOW: u32 = 0x0800_0000;

fn exe() -> String {
    std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn schtasks(args: &[&str]) -> bool {
    Command::new("schtasks").args(args).creation_flags(NO_WINDOW).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Run a program with admin rights (Windows asks first). Its exit code, or None if declined.
pub fn run_elevated(exe: &str, params: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::*;
    let (verb, file, par) = (wide("runas"), wide(exe), wide(params));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NO_CONSOLE;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = par.as_ptr();
        info.nShow = 0;
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        WaitForSingleObject(info.hProcess, 60_000);
        let mut code = 0u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        Some(code)
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn task_xml() -> String {
    let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default());
    let user = xml_escape(user.trim_matches('\\'));
    let exe = exe();
    let dir = std::path::Path::new(&exe).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts G9 Splitter 3 in the tray when you sign in.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>--tray</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>
</Task>
"#, xml_escape(&exe), xml_escape(&dir))
}

/// "task", "run" or "" (off).
pub fn status() -> &'static str {
    if schtasks(&["/Query", "/TN", TASK_NAME]) {
        return "task";
    }
    if w32::reg_get_str(HKEY_CURRENT_USER, RUN_KEY, TASK_NAME).is_some() {
        return "run";
    }
    ""
}

/// G9 Splitter 2 (the Python version) no longer starts with Windows. Returns true if it did.
pub fn turn_off_v2() -> bool {
    let mut did = false;
    if schtasks(&["/Query", "/TN", "G9 Splitter 2"]) {
        did |= schtasks(&["/Delete", "/TN", "G9 Splitter 2", "/F"])
            || run_elevated("schtasks.exe", "/Delete /TN \"G9 Splitter 2\" /F") == Some(0);
    }
    if w32::reg_get_str(HKEY_CURRENT_USER, RUN_KEY, "G9 Splitter 2").is_some() {
        did |= w32::reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, "G9 Splitter 2");
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let f = std::path::Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs\Startup\G9 Splitter 2.cmd");
        if f.exists() && std::fs::remove_file(&f).is_ok() {
            did = true;
        }
    }
    if did {
        run_log("G9 Splitter 2 no longer starts with Windows (G9 Splitter 3 does now)");
    }
    did
}

/// Turn on start with Windows. "task", "run" or "" if both failed.
pub fn enable(allow_prompt: bool) -> &'static str {
    let path = std::env::temp_dir().join("g9splitter3_startup_task.xml");
    let xml = task_xml();
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    let mut how = "";
    if std::fs::write(&path, bytes).is_ok() {
        let p = path.to_string_lossy().into_owned();
        if schtasks(&["/Create", "/TN", TASK_NAME, "/XML", &p, "/F"])
            || (allow_prompt && run_elevated("schtasks.exe", &format!("/Create /TN \"{TASK_NAME}\" /XML \"{p}\" /F")) == Some(0))
        {
            w32::reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, TASK_NAME);
            how = "task";
        }
        let _ = std::fs::remove_file(&path);
    }
    if how.is_empty() {
        if w32::reg_set_str(HKEY_CURRENT_USER, RUN_KEY, TASK_NAME, &format!("\"{}\" --tray", exe())) {
            how = "run";
        } else {
            error_log("couldn't turn on start with Windows");
        }
    }
    how
}

/// Turn it off (every way it could be set up). True if it's off.
pub fn disable() -> bool {
    w32::reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, TASK_NAME);
    if schtasks(&["/Query", "/TN", TASK_NAME])
        && !schtasks(&["/Delete", "/TN", TASK_NAME, "/F"])
        && run_elevated("schtasks.exe", &format!("/Delete /TN \"{TASK_NAME}\" /F")) != Some(0)
    {
        return false;
    }
    true
}

pub const BACKGROUND_LAUNCHERS: &[&str] = &["svchost.exe", "taskhostw.exe", "taskeng.exe", "services.exe", "wininit.exe",
    "winlogon.exe", "userinit.exe", "sihost.exe", "runtimebroker.exe"];

/// The program that started this copy, e.g. "explorer.exe" or "svchost.exe" (Task Scheduler).
pub fn launched_by() -> String {
    let procs = w32::process_list();
    let parent = procs.get(&std::process::id()).map(|p| p.0).unwrap_or(0);
    let mut name = procs.get(&parent).map(|p| p.1.clone()).unwrap_or_else(|| "?".into());
    let low = name.to_lowercase();
    if ["cmd.exe", "conhost.exe", "wscript.exe", "cscript.exe"].contains(&low.as_str()) {
        let gp = procs.get(&parent).map(|p| p.0).unwrap_or(0);
        name += &format!(" < {}", procs.get(&gp).map(|p| p.1.clone()).unwrap_or_else(|| "?".into()));
    }
    name
}

/// A shortcut on the desktop (PowerShell does the .lnk work).
pub fn desktop_shortcut() -> bool {
    let q = |x: &str| format!("'{}'", x.replace('\'', "''"));
    let exe = exe();
    let ps = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath('Desktop')) 'G9 Splitter 3.lnk'));\
         $s.TargetPath={};$s.WorkingDirectory={};$s.IconLocation={};$s.Description='G9 Splitter 3 - Left | Game | Right';$s.Save()",
        q(&exe), q(&crate::applog::app_dir().to_string_lossy()), q(&format!("{exe},0")));
    Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &ps]).creation_flags(NO_WINDOW)
        .output().map(|o| o.status.success()).unwrap_or(false)
}
