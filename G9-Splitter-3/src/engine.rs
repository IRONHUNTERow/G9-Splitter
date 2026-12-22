//! The engine: keeps track of your windows and puts them where they belong. Runs on its own
//! thread; everything else (shortcuts, tray, the interface) talks to it through messages.
use crate::applog::{error_log, run_log};
use crate::core::{self as c, Rect, Zones};
use crate::msgthread;
use crate::w32::{self, Hwnd, Monitor, Win};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

mod actions;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATER: &str = "That part isn't in G9 Splitter 3 yet - it's coming in a later update (G9 Splitter 2 still has it).";

pub enum Msg {
    Api { action: String, args: Value, reply: Sender<String> },
    Hotkey(String),
    HotkeysFailed(Vec<String>),
    Foreground,
    Tray(String),
    Open,
    UiOpened,
    UiClosed,
    Snapshot,
    Status(String),
    Startup(bool),
}

#[derive(Clone, PartialEq, Debug)]
pub enum TrayItem {
    Item { id: String, label: String, checked: Option<bool>, enabled: bool },
    Sep,
    Sub { label: String, items: Vec<TrayItem> },
}

pub enum UiEvent {
    Open,
    TrayMenu(Vec<TrayItem>),
    Exit,
    TrayIcon(tray_icon::TrayIconEvent),
    Menu(tray_icon::menu::MenuEvent),
    Ipc(crate::ui::Ipc),
}

/// What the interface, the web server and the watchdog share with the engine.
pub struct Shared {
    pub snapshot: Mutex<(String, Instant)>,
    pub last_poll: Mutex<Option<Instant>>,
    pub snap_asked: Mutex<Option<Instant>>,
    pub no_thumb: Mutex<HashSet<Hwnd>>,
    pub ui_hwnd: AtomicIsize,
    pub tx: Sender<Msg>,
    pub proxy: Mutex<Option<tao::event_loop::EventLoopProxy<UiEvent>>>,
    pub heartbeat: AtomicU64,
    pub activity: Mutex<&'static str>,
    pub started: Instant,
}

impl Shared {
    pub fn new(tx: Sender<Msg>) -> Self {
        Shared {
            snapshot: Mutex::new(("{}".into(), Instant::now())),
            last_poll: Mutex::new(None),
            snap_asked: Mutex::new(None),
            no_thumb: Mutex::new(HashSet::new()),
            ui_hwnd: AtomicIsize::new(0),
            tx,
            proxy: Mutex::new(None),
            heartbeat: AtomicU64::new(0),
            activity: Mutex::new("starting"),
            started: Instant::now(),
        }
    }
    pub fn ui(&self, ev: UiEvent) {
        if let Some(p) = self.proxy.lock().unwrap().as_ref() {
            let _ = p.send_event(ev);
        }
    }
    pub fn beat(&self, what: &'static str) {
        self.heartbeat.store(self.started.elapsed().as_millis() as u64, Ordering::Relaxed);
        *self.activity.lock().unwrap() = what;
    }
    /// The page asks for news; if what we have is old (the window just opened), catch up.
    pub fn get_snapshot(&self) -> String {
        *self.last_poll.lock().unwrap() = Some(Instant::now());
        let (s, at) = self.snapshot.lock().unwrap().clone();
        if at.elapsed() > Duration::from_millis(1500) {
            let mut asked = self.snap_asked.lock().unwrap();
            if asked.map(|t| t.elapsed() > Duration::from_secs(1)).unwrap_or(true) {
                *asked = Some(Instant::now());
                let _ = self.tx.send(Msg::Snapshot);
            }
        }
        s
    }
}

enum Deferred {
    Verify { hwnd: Hwnd, target: Rect, borderless: bool, tries: u32, quiet: bool },
    AfterChange,
    Reassert { ui: Hwnd, moved: Hwnd },
    ResumeHotkeys,
    HideOverlays,
}

struct Known {
    stamp: Option<(u32, u64)>,
    games: HashSet<String>,
}

pub struct Engine {
    pub cfg: Map<String, Value>,
    cfg_path: PathBuf,
    sh: Arc<Shared>,
    pid: u32,
    is_admin: bool,
    monitors: Vec<Monitor>,
    mon_idx: usize,
    saved_styles: HashMap<Hwnd, (i32, i32, Rect)>,
    paused: HashSet<Hwnd>,
    last_apply: HashMap<Hwnd, Instant>,
    apply_hist: HashMap<Hwnd, Vec<Instant>>,
    rule_lock: HashSet<Hwnd>,
    lock_hwnd: Hwnd,
    clipping: bool,
    ontop: HashSet<Hwnd>,
    windows: Vec<Win>,
    zone_of: HashMap<Hwnd, String>,
    status: String,
    status_id: u64,
    game_override: Option<f64>,
    game_seen: HashMap<Hwnd, Instant>,
    why_cache: HashMap<Hwnd, (Instant, String, Option<&'static str>)>,
    known: Arc<Mutex<Known>>,
    known_at: Option<Instant>,
    known_busy: Arc<AtomicBool>,
    hk_failed: Vec<String>,
    startup_on: bool,
    deferred: Vec<(Instant, Deferred)>,
    bars: Option<(Instant, Vec<Hwnd>)>,
    ui_open: bool,
    closing: bool,
    wt_n: u64,
    last_tray: Vec<TrayItem>,
}

fn now() -> Instant {
    Instant::now()
}

impl Engine {
    pub fn new(cfg: Map<String, Value>, cfg_path: PathBuf, sh: Arc<Shared>) -> Self {
        let mut e = Engine {
            cfg,
            cfg_path,
            sh,
            pid: std::process::id(),
            is_admin: w32::is_admin(),
            monitors: w32::monitors(),
            mon_idx: 0,
            saved_styles: HashMap::new(),
            paused: HashSet::new(),
            last_apply: HashMap::new(),
            apply_hist: HashMap::new(),
            rule_lock: HashSet::new(),
            lock_hwnd: 0,
            clipping: false,
            ontop: HashSet::new(),
            windows: vec![],
            zone_of: HashMap::new(),
            status: "Ready. Drag a program from the list onto a box.".into(),
            status_id: 0,
            game_override: None,
            game_seen: HashMap::new(),
            why_cache: HashMap::new(),
            known: Arc::new(Mutex::new(Known { stamp: None, games: HashSet::new() })),
            known_at: None,
            known_busy: Arc::new(AtomicBool::new(false)),
            hk_failed: vec![],
            startup_on: false,
            deferred: vec![],
            bars: None,
            ui_open: false,
            closing: false,
            wt_n: 0,
            last_tray: vec![],
        };
        e.pick_monitor();
        e.refresh_windows();
        e.update_zone_contents();
        e.save_config();
        msgthread::set_hotkeys(c::hotkey_bindings(&e.cfg));
        let tx = e.sh.tx.clone();
        std::thread::spawn(move || {
            let st = crate::startup::status();
            let _ = tx.send(Msg::Startup(!st.is_empty()));
        });
        e.build_snapshot();
        e.send_tray_menu();
        e
    }

    // ---------------------------------------------------------------- loop
    pub fn run(mut self, rx: Receiver<Msg>) {
        let t0 = now();
        let (mut t_windows, mut t_rules, mut t_mouse, mut t_ontop, mut t_gaming) =
            (t0, t0 + Duration::from_millis(1000), t0, t0, t0 + Duration::from_millis(1500));
        loop {
            self.sh.beat("waiting");
            let mut due = [t_windows, t_rules, t_mouse, t_ontop, t_gaming].into_iter().min().unwrap();
            if let Some(d) = self.deferred.iter().map(|d| d.0).min() {
                due = due.min(d);
            }
            let wait = due.saturating_duration_since(now()).min(Duration::from_secs(1));
            match rx.recv_timeout(wait) {
                Ok(m) => {
                    self.guard("message", |e| e.handle(m));
                    if self.closing {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            let n = now();
            if n >= t_windows {
                self.guard("window list", |e| e.windows_tick());
                t_windows = now() + Duration::from_millis(if self.ui_active() { 1000 } else { 2000 });
            }
            if n >= t_rules {
                self.guard("remembered apps", |e| e.rules_tick());
                t_rules = now() + Duration::from_millis(1500);
            }
            if n >= t_mouse {
                self.guard("mouse lock", |e| e.mouse_tick());
                let busy = self.lock_hwnd != 0 || !self.rule_lock.is_empty() || self.clipping;
                t_mouse = now() + Duration::from_millis(if busy { 200 } else { 1000 });
            }
            if n >= t_ontop {
                self.guard("game on top", |e| e.update_ontop());
                t_ontop = now() + Duration::from_millis(if self.ontop.is_empty() { 1000 } else { 250 });
            }
            if n >= t_gaming {
                self.guard("game area", |e| e.gaming_tick());
                self.guard("update check", |e| e.self_update());
                t_gaming = now() + Duration::from_secs(2);
            }
            let ready: Vec<Deferred> = {
                let n = now();
                let (r, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.deferred).into_iter().partition(|d| d.0 <= n);
                self.deferred = keep;
                r.into_iter().map(|d| d.1).collect()
            };
            for d in ready {
                self.guard("follow-up", |e| e.run_deferred(d));
            }
        }
        self.shutdown();
    }

    /// Run a step; if it goes wrong, log it and carry on.
    fn guard(&mut self, what: &'static str, f: impl FnOnce(&mut Self)) {
        self.sh.beat(what);
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_err() {
            error_log(&format!("problem in: {what}"));
        }
    }

    fn later(&mut self, ms: u64, d: Deferred) {
        self.deferred.push((now() + Duration::from_millis(ms), d));
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Api { action, args, reply } => {
                let ok = self.do_action(&action, &args);
                self.build_snapshot();
                self.send_tray_menu();
                let snap = self.sh.snapshot.lock().unwrap().0.clone();
                let _ = reply.send(format!("{{\"ok\":{},\"state\":{}}}", ok, snap));
            }
            Msg::Hotkey(a) => {
                self.handle_hotkey(&a);
                self.build_snapshot();
            }
            Msg::HotkeysFailed(f) => {
                if !f.is_empty() {
                    self.set_status(&format!("These shortcuts are used by another program: {}", f.join(", ")));
                }
                self.hk_failed = f;
                self.build_snapshot();
            }
            Msg::Foreground => self.update_ontop(),
            Msg::Tray(k) => {
                self.tray_command(&k);
                self.build_snapshot();
                self.send_tray_menu();
            }
            Msg::Open => self.sh.ui(UiEvent::Open),
            Msg::UiOpened => {
                self.ui_open = true;
                self.build_snapshot();
            }
            Msg::UiClosed => {
                self.ui_open = false;
                *self.sh.last_poll.lock().unwrap() = None;
                if !c::get_bool(&self.cfg, "tray_hint_shown", false) {
                    self.cfg.insert("tray_hint_shown".into(), json!(true));
                    self.save_config();
                }
            }
            Msg::Snapshot => self.build_snapshot(),
            Msg::Status(s) => {
                self.set_status(&s);
                self.build_snapshot();
            }
            Msg::Startup(on) => {
                self.startup_on = on;
                self.build_snapshot();
            }
        }
    }

    fn shutdown(&mut self) {
        run_log("closing");
        if self.clipping {
            w32::clip_cursor(None);
        }
        for hwnd in self.ontop.clone() {
            if w32::is_window(hwnd) && w32::is_topmost(hwnd) {
                w32::set_topmost(hwnd, false);
            }
        }
        msgthread::stop();
        self.sh.ui(UiEvent::Exit);
    }

    // ---------------------------------------------------------------- settings / status
    pub fn save_config(&self) {
        if let Ok(t) = serde_json::to_string_pretty(&Value::Object(self.cfg.clone())) {
            let tmp = self.cfg_path.with_extension("json.tmp");
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(&tmp, &self.cfg_path);
            }
        }
    }
    fn set_status(&mut self, s: &str) {
        self.status = s.to_string();
        self.status_id += 1;
    }
    fn ontop_on(&self) -> bool {
        c::get_bool(&self.cfg, "game_on_top", true)
    }
    fn auto_on(&self) -> bool {
        c::get_bool(&self.cfg, "auto_apply", true)
    }
    fn ui_active(&self) -> bool {
        self.sh.last_poll.lock().unwrap().map(|t| t.elapsed() < Duration::from_secs(5)).unwrap_or(false)
    }
    fn rules(&self) -> Vec<Value> {
        self.cfg.get("rules").and_then(|v| v.as_array()).cloned().unwrap_or_default()
    }
    fn rules_mut(&mut self) -> &mut Vec<Value> {
        if !self.cfg.get("rules").map(|v| v.is_array()).unwrap_or(false) {
            self.cfg.insert("rules".into(), json!([]));
        }
        self.cfg.get_mut("rules").unwrap().as_array_mut().unwrap()
    }
    fn list_mut(&mut self, k: &str) -> &mut Vec<Value> {
        if !self.cfg.get(k).map(|v| v.is_array()).unwrap_or(false) {
            self.cfg.insert(k.into(), json!([]));
        }
        self.cfg.get_mut(k).unwrap().as_array_mut().unwrap()
    }

    // ---------------------------------------------------------------- monitors / zones
    fn pick_monitor(&mut self) {
        let want = c::get_str(&self.cfg, "monitor").to_string();
        let mut idx = self.monitors.iter().position(|m| m.device == want);
        if idx.is_none() && !self.monitors.is_empty() {
            idx = (0..self.monitors.len()).max_by(|&a, &b| {
                let ka = (self.monitors[a].rect.2 as f64 / self.monitors[a].rect.3.max(1) as f64, self.monitors[a].rect.2);
                let kb = (self.monitors[b].rect.2 as f64 / self.monitors[b].rect.3.max(1) as f64, self.monitors[b].rect.2);
                ka.partial_cmp(&kb).unwrap()
            });
        }
        self.mon_idx = idx.unwrap_or(0);
    }
    fn refresh_monitor_info(&mut self) {
        let mons = w32::monitors();
        if mons.is_empty() {
            return;
        }
        let changed = mons.iter().map(|m| &m.device).ne(self.monitors.iter().map(|m| &m.device));
        self.monitors = mons;
        if changed {
            self.pick_monitor();
        }
        if self.mon_idx >= self.monitors.len() {
            self.mon_idx = 0;
        }
    }
    fn mon(&self) -> Monitor {
        self.monitors.get(self.mon_idx).cloned().unwrap_or(Monitor {
            device: String::new(), rect: (0, 0, 1920, 1080), work: (0, 0, 1920, 1080), primary: true,
        })
    }
    fn effective_game_options(&self) -> c::GameArea {
        let mut o = c::game_area_options(&self.cfg);
        if let Some(r) = self.game_override {
            o.aspect = Some(r);
            if o.height_pct == 0 {
                o.height_pct = 100;
            }
        }
        o
    }
    fn zones(&self) -> Zones {
        let m = self.mon();
        c::compute_zones(m.rect, c::get_i64(&self.cfg, "center_width") as i32, c::get_i64(&self.cfg, "center_height") as i32,
            if self.monitors.is_empty() { None } else { Some(m.work) }, &self.effective_game_options())
    }
    fn other_monitor(&self) -> Option<Monitor> {
        if self.monitors.len() < 2 {
            return None;
        }
        let main = self.mon().device;
        let others: Vec<&Monitor> = self.monitors.iter().filter(|m| m.device != main).collect();
        let want = c::get_str(&self.cfg, "other_monitor");
        others.iter().find(|m| m.device == want).or_else(|| others.iter().find(|m| m.primary)).or(others.first())
            .map(|m| (*m).clone())
    }
    fn other_rect(&self) -> Rect {
        self.other_monitor().map(|m| m.work).unwrap_or((0, 0, 0, 0))
    }
    /// Where a window really goes: a borderless game covers the taskbar; a normal window in
    /// the middle stops above it, like the sides.
    fn target_rect(&self, zone: &str, borderless: bool) -> Rect {
        if zone == "other" {
            return self.other_rect();
        }
        let z = self.zones().get(zone).unwrap_or((0, 0, 0, 0));
        if zone == "center" && !borderless && !self.monitors.is_empty() {
            return c::intersect(z, self.mon().work);
        }
        z
    }

    // ---------------------------------------------------------------- windows
    fn win(&self, hwnd: Hwnd) -> Option<&Win> {
        self.windows.iter().find(|w| w.hwnd == hwnd)
    }
    fn win_info(&self, hwnd: Hwnd) -> Win {
        if let Some(w) = self.win(hwnd) {
            return w.clone();
        }
        let pid = w32::window_pid(hwnd);
        Win { hwnd, title: w32::window_title(hwnd), exe: w32::exe_name_cached(pid), pid }
    }
    fn refresh_windows(&mut self) {
        self.windows = w32::list_windows(self.pid);
    }
    fn update_zone_contents(&mut self) {
        let zones = self.zones();
        let other = self.other_rect();
        let mut zone_of = HashMap::new();
        let wins = self.windows.clone();
        for w in &wins {
            if !w32::is_window(w.hwnd) || w32::is_iconic(w.hwnd) {
                continue;
            }
            let r = w32::visible_rect(w.hwnd);
            let mut found = false;
            for (name, z) in zones.iter() {
                let fits = if name == "center" { vec![z, self.target_rect("center", false)] } else { vec![z] };
                if z.2 > 0 && fits.iter().any(|f| c::close(r, *f, 6)) {
                    zone_of.insert(w.hwnd, name.to_string());
                    if name == "center" && self.is_game_window(w.hwnd) {
                        self.ontop.insert(w.hwnd);
                    }
                    found = true;
                    break;
                }
            }
            if !found && other.2 > 0 && c::close(r, other, 6) {
                zone_of.insert(w.hwnd, "other".into());
            }
        }
        self.zone_of = zone_of;
    }
    fn windows_tick(&mut self) {
        let active = self.ui_active();
        self.wt_n += 1;
        self.refresh_windows();
        if active || self.wt_n % 3 == 0 {
            self.update_zone_contents();
        }
        let live: HashSet<Hwnd> = self.windows.iter().map(|w| w.hwnd).collect();
        self.why_cache.retain(|h, _| live.contains(h));
        self.game_seen.retain(|h, _| live.contains(h));
        self.paused.retain(|h| w32::is_window(*h));
        self.last_apply.retain(|h, _| live.contains(h));
        self.apply_hist.retain(|h, _| live.contains(h));
        self.saved_styles.retain(|h, _| w32::is_window(*h));
        {
            let mut nt = self.sh.no_thumb.lock().unwrap();
            nt.clear();
            nt.extend(self.ontop.iter().copied());
            nt.extend(self.saved_styles.keys().copied());
        }
        if active {
            self.build_snapshot();
        }
    }
    fn after_change(&mut self) {
        self.refresh_windows();
        self.update_zone_contents();
        self.build_snapshot();
    }

    // ---------------------------------------------------------------- games
    fn known_games(&mut self) -> HashSet<String> {
        if self.known_at.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true)
            && !self.known_busy.load(Ordering::SeqCst)
        {
            self.known_at = Some(now());
            self.known_busy.store(true, Ordering::SeqCst);
            let (k, busy) = (self.known.clone(), self.known_busy.clone());
            std::thread::Builder::new().name("g9-gamelist".into()).spawn(move || {
                let prev = k.lock().unwrap().stamp;
                if let Some((stamp, set)) = w32::game_config_store(prev) {
                    let mut g = k.lock().unwrap();
                    g.stamp = Some(stamp);
                    g.games = set;
                }
                busy.store(false, Ordering::SeqCst);
            }).ok();
        }
        self.known.lock().unwrap().games.clone()
    }
    fn why_game(&mut self, w: &Win) -> Option<&'static str> {
        if let Some((t, exe, why)) = self.why_cache.get(&w.hwnd) {
            if t.elapsed() < Duration::from_secs(2) && *exe == w.exe {
                return *why;
            }
        }
        let (_, _, ww, wh) = w32::window_rect(w.hwnd);
        let exe = w.exe.to_lowercase();
        let quick_no = exe.is_empty() || c::NOT_GAME_EXES.contains(&exe.as_str())
            || c::NOT_GAME_WORDS.iter().any(|x| exe.contains(x)) || ww < 640 || wh < 400;
        let why = if quick_no {
            None
        } else {
            let known = self.known_games();
            c::why_game(&w.exe, ww, wh, &w32::class_name(w.hwnd), &w32::exe_path(w.pid), &known)
        };
        if self.why_cache.len() > 400 {
            self.why_cache.clear();
        }
        self.why_cache.insert(w.hwnd, (now(), w.exe.clone(), why));
        why
    }
    fn is_ignored(&self, exe: &str) -> bool {
        c::in_list_ci(&self.cfg, "ignored", exe)
    }
    fn looks_like_game(&mut self, w: &Win) -> bool {
        if self.is_ignored(&w.exe) || c::in_list_ci(&self.cfg, "not_games", &w.exe) {
            return false;
        }
        if c::in_list_ci(&self.cfg, "games", &w.exe) {
            return true;
        }
        if self.rules().iter().any(|r| c::rule_matches(r, &w.exe, &w.title)
            && r.get("zone").and_then(|v| v.as_str()) == Some("center")
            && r.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false))
        {
            return true;
        }
        self.why_game(w).is_some()
    }
    /// A window without a title bar only counts as GAME if we made it borderless or it's a game.
    fn is_game_window(&mut self, hwnd: Hwnd) -> bool {
        if w32::has_caption(hwnd) {
            return false;
        }
        if self.saved_styles.contains_key(&hwnd) {
            return true;
        }
        let w = self.win_info(hwnd);
        self.looks_like_game(&w)
    }
    fn mark_game(&mut self, hwnd: Hwnd, is_game: bool) {
        let exe = self.win_info(hwnd).exe;
        if exe.is_empty() {
            return;
        }
        let in_games = c::in_list_ci(&self.cfg, "games", &exe);
        let mut changed = false;
        if is_game {
            if !in_games {
                self.list_mut("games").push(json!(exe));
                changed = true;
            }
            if c::in_list_ci(&self.cfg, "not_games", &exe) {
                self.list_mut("not_games").retain(|g| !g.as_str().unwrap_or("").eq_ignore_ascii_case(&exe));
                changed = true;
            }
        } else if in_games {
            self.list_mut("games").retain(|g| !g.as_str().unwrap_or("").eq_ignore_ascii_case(&exe));
            changed = true;
        }
        if changed {
            self.save_config();
        }
    }
    fn set_ignored(&mut self, exe: &str, on: bool) {
        if exe.is_empty() {
            return;
        }
        self.list_mut("ignored").retain(|e| !e.as_str().unwrap_or("").eq_ignore_ascii_case(exe));
        if on {
            self.list_mut("ignored").push(json!(exe));
            self.rules_mut().retain(|r| !r.get("exe").and_then(|v| v.as_str()).unwrap_or("").eq_ignore_ascii_case(exe));
            self.list_mut("games").retain(|g| !g.as_str().unwrap_or("").eq_ignore_ascii_case(exe));
            for w in self.windows.clone() {
                if w.exe.eq_ignore_ascii_case(exe) {
                    if self.saved_styles.contains_key(&w.hwnd) {
                        self.restore(w.hwnd);
                    }
                    self.ontop.remove(&w.hwnd);
                    if self.lock_hwnd == w.hwnd {
                        self.lock_hwnd = 0;
                    }
                }
            }
        }
        self.save_config();
    }
    fn detect_games(&mut self) {
        if !c::get_bool(&self.cfg, "auto_detect_games", true) {
            return;
        }
        let mut known: HashSet<String> = self.rules().iter()
            .map(|r| r.get("exe").and_then(|v| v.as_str()).unwrap_or("").to_lowercase()).collect();
        let ignored: HashSet<String> = c::str_list(&self.cfg, "not_games").into_iter()
            .chain(c::str_list(&self.cfg, "ignored")).map(|e| e.to_lowercase()).collect();
        let yours: HashSet<String> = c::str_list(&self.cfg, "games").into_iter().map(|e| e.to_lowercase()).collect();
        for w in self.windows.clone() {
            let exe = w.exe.to_lowercase();
            if exe.is_empty() || known.contains(&exe) || ignored.contains(&exe) || self.paused.contains(&w.hwnd) {
                continue;
            }
            let why = self.why_game(&w).or(if yours.contains(&exe) { Some("you put it in GAME") } else { None });
            let Some(why) = why else {
                self.game_seen.remove(&w.hwnd);
                continue;
            };
            let first = *self.game_seen.entry(w.hwnd).or_insert_with(now);
            if first.elapsed() < Duration::from_secs(3) {
                continue; // wait out splash screens / launch windows
            }
            let action = c::get_str(&self.cfg, "new_game_action").to_string();
            known.insert(exe);
            let title: String = w.title.chars().take(40).collect();
            if action == "ignore" {
                self.set_ignored(&w.exe, true);
                self.set_status(&format!("Game detected: {title} ({why}) - left alone (ignored) as set in Settings. \
                    Remove it from the ignored list to place it."));
                continue;
            }
            let lock = c::get_bool(&self.cfg, "new_game_lock", true);
            self.rules_mut().push(json!({"exe": w.exe, "title": "", "zone": "center", "borderless": action != "middle",
                "lock_mouse": lock, "auto": true}));
            self.save_config();
            self.set_status(&format!("Game detected: {title} ({why}) - put in {} and remembered. \
                Not a game? Remove it from Remembered apps.", if action == "middle" { "Middle" } else { "GAME" }));
        }
    }

    // ---------------------------------------------------------------- remembered apps
    fn needs_apply(&self, hwnd: Hwnd, target: Rect, borderless: bool) -> bool {
        if borderless && w32::style(hwnd) & (WS_CAPTION | WS_THICKFRAME) as i32 != 0 {
            return true;
        }
        !c::close(w32::visible_rect(hwnd), target, 2)
    }
    fn rules_tick(&mut self) {
        self.refresh_monitor_info();
        self.detect_games();
        let mut lock_set = HashSet::new();
        let rules = self.rules();
        if !rules.is_empty() {
            let zones = self.zones();
            for rule in &rules {
                let exe = rule.get("exe").and_then(|v| v.as_str()).unwrap_or("");
                if self.is_ignored(exe) {
                    continue;
                }
                let zone = rule.get("zone").and_then(|v| v.as_str()).unwrap_or("center").to_string();
                let room = if zone == "other" { self.other_rect() } else { zones.get(&zone).unwrap_or((0, 0, 1, 1)) };
                if room.2 <= 0 || room.3 <= 0 {
                    continue; // that screen has no room with the current layout (or isn't connected) - wait
                }
                let cands: Vec<Win> = self.windows.iter()
                    .filter(|w| c::rule_matches(rule, &w.exe, &w.title) && !self.paused.contains(&w.hwnd) && w32::is_window(w.hwnd))
                    .cloned().collect();
                let Some(w) = cands.into_iter().max_by_key(|w| {
                    let r = w32::window_rect(w.hwnd);
                    r.2 as i64 * r.3 as i64
                }) else { continue };
                if rule.get("lock_mouse").and_then(|v| v.as_bool()).unwrap_or(false) {
                    lock_set.insert(w.hwnd);
                }
                if !self.auto_on() || w32::is_iconic(w.hwnd) {
                    continue;
                }
                let borderless = rule.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false);
                if zone == "center" && borderless && self.ontop_on() {
                    self.ontop.insert(w.hwnd);
                }
                let recent = self.last_apply.get(&w.hwnd).map(|t| t.elapsed() < Duration::from_secs(3)).unwrap_or(false);
                if self.needs_apply(w.hwnd, self.target_rect(&zone, borderless), borderless) && !recent {
                    self.last_apply.insert(w.hwnd, now());
                    self.auto_place(w.hwnd, &zone, borderless);
                }
            }
        }
        self.rule_lock = lock_set;
    }
    /// Place a remembered app, but stop if the program keeps resizing itself.
    fn auto_place(&mut self, hwnd: Hwnd, zone: &str, borderless: bool) {
        let hist = self.apply_hist.entry(hwnd).or_default();
        hist.retain(|t| t.elapsed() < Duration::from_secs(45));
        hist.push(now());
        if hist.len() > 4 {
            self.paused.insert(hwnd);
            let (_, _, cw, ch) = self.zones().center;
            let t: String = w32::window_title(hwnd).chars().take(40).collect();
            self.set_status(&format!("\"{t}\" keeps resizing itself. In its video settings choose Windowed at {cw} x {ch}, \
                then drag it onto GAME again."));
            return;
        }
        self.place(hwnd, zone, borderless, true, true);
    }
    fn find_override(&self) -> Option<f64> {
        let fg = w32::foreground();
        let mut best = None;
        for r in self.rules() {
            let ratio = r.get("game_ratio").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if r.get("zone").and_then(|v| v.as_str()) != Some("center") || ratio <= 0.0 {
                continue;
            }
            for w in &self.windows {
                if c::rule_matches(&r, &w.exe, &w.title) && w32::is_window(w.hwnd) && !w32::is_iconic(w.hwnd)
                    && (w.hwnd == fg || best.is_none())
                {
                    best = Some(ratio);
                }
            }
        }
        best
    }
    fn gaming_tick(&mut self) {
        let ov = self.find_override();
        if ov != self.game_override {
            self.game_override = ov;
            self.last_apply.clear();
            self.apply_hist.clear();
        }
    }

    /// A new version dropped next to the app as "G9 Splitter 3.exe.new" takes over: the running
    /// file is renamed out of the way (Windows allows that), the new one starts, this one quits.
    fn self_update(&mut self) {
        let Ok(exe) = std::env::current_exe() else { return };
        let mut new = exe.clone().into_os_string();
        new.push(".new");
        let new = PathBuf::from(new);
        let Ok(meta) = std::fs::metadata(&new) else { return };
        if meta.modified().map(|m| m.elapsed().unwrap_or_default() < Duration::from_secs(3)).unwrap_or(true) {
            return; // still being copied in
        }
        let mut old = exe.clone().into_os_string();
        old.push(".old");
        let old = PathBuf::from(old);
        let _ = std::fs::remove_file(&old);
        if std::fs::rename(&exe, &old).is_err() {
            return;
        }
        if std::fs::rename(&new, &exe).is_err() {
            let _ = std::fs::rename(&old, &exe);
            return;
        }
        let mut cmd = std::process::Command::new(&exe);
        cmd.arg("--restarted");
        if !self.ui_open {
            cmd.arg("--tray");
        }
        run_log("updated - restarting with the new version");
        if cmd.spawn().is_ok() {
            self.closing = true;
        } else {
            let _ = std::fs::rename(&exe, &new);
            let _ = std::fs::rename(&old, &exe);
        }
    }

    // ---------------------------------------------------------------- placing windows
    pub fn place(&mut self, hwnd: Hwnd, zone: &str, borderless: bool, quiet: bool, focus: bool) -> bool {
        if !w32::is_window(hwnd) {
            if !quiet {
                self.set_status("That window is closed.");
            }
            return false;
        }
        let pid = w32::window_pid(hwnd);
        let exe_now = self.win(hwnd).map(|w| w.exe.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| w32::exe_name(pid));
        let mut unignored = None;
        if self.is_ignored(&exe_now) {
            if quiet {
                return false;
            }
            self.set_ignored(&exe_now, false);
            unignored = Some(exe_now.clone());
        }
        if !self.is_admin && w32::process_elevated(pid) == Some(true) {
            self.set_status("That program runs as administrator. Click 'Restart as admin' so G9 Splitter is allowed to move it.");
            return false;
        }
        let (x, y, w, hh) = self.target_rect(zone, borderless);
        if w <= 0 || hh <= 0 {
            if !quiet {
                self.set_status(if zone == "other" { "There's no other monitor connected." }
                    else { "That zone has no space - make the game area narrower." });
            }
            return false;
        }
        if !w32::window_responds(hwnd, 250) {
            if !quiet {
                self.set_status("That window isn't responding right now - try again in a moment.");
            }
            return false;
        }
        if w32::is_zoomed(hwnd) || w32::is_iconic(hwnd) {
            w32::show_async(hwnd, SW_RESTORE);
        }
        let style = w32::style(hwnd);
        let ex = w32::exstyle(hwnd);
        let mut ok = true;
        let target = (x, y, w, hh);
        if borderless {
            self.saved_styles.entry(hwnd).or_insert((style, ex, w32::window_rect(hwnd)));
            let (ns, ne) = (style & !w32::FRAME_STYLES, ex & !w32::FRAME_EXSTYLES);
            if ns != style {
                w32::set_style(hwnd, ns);
            }
            if ne != ex {
                w32::set_exstyle(hwnd, ne);
            }
            if zone == "center" && self.ontop_on() {
                self.ontop.insert(hwnd);
                if (!quiet && focus) || w32::foreground() == hwnd {
                    ok = w32::set_pos(hwnd, HWND_TOPMOST as Hwnd, target, (w32::MOVE_FLAGS & !SWP_NOZORDER) | SWP_FRAMECHANGED);
                    if !quiet && focus {
                        w32::focus_window(hwnd);
                    }
                } else {
                    ok = w32::set_pos(hwnd, 0, target, w32::MOVE_FLAGS | SWP_FRAMECHANGED);
                }
            } else {
                ok = w32::set_pos(hwnd, 0, target, w32::MOVE_FLAGS | SWP_FRAMECHANGED);
            }
        }
        if !(borderless && zone == "center" && self.ontop_on()) && self.ontop.remove(&hwnd) {
            w32::set_topmost(hwnd, false);
        }
        if !borderless {
            if self.saved_styles.contains_key(&hwnd) && !w32::has_caption(hwnd) {
                let (st, sx, _) = self.saved_styles.remove(&hwnd).unwrap();
                w32::set_style(hwnd, st);
                w32::set_exstyle(hwnd, sx);
                w32::set_pos(hwnd, 0, (0, 0, 0, 0), SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
            ok = w32::move_visible(hwnd, target, false);
            if !quiet && focus {
                w32::focus_window(hwnd);
            }
        }
        self.paused.remove(&hwnd);
        self.later(300, Deferred::Verify { hwnd, target, borderless, tries: 2, quiet });
        if !quiet {
            let title: String = w32::window_title(hwnd).chars().take(50).collect();
            if ok {
                let extra = unignored.map(|u| format!(" {u} is no longer ignored.")).unwrap_or_default();
                self.set_status(&format!("Moved \"{title}\" to {} ({w} x {hh}).{extra}", c::zone_name(zone)));
            } else {
                self.set_status(&format!("Windows refused to move \"{title}\". Try 'Restart as admin'."));
            }
        }
        ok
    }

    /// Check the window really landed; nudge it again if not.
    fn verify(&mut self, hwnd: Hwnd, target: Rect, borderless: bool, tries: u32, quiet: bool) {
        if !w32::is_window(hwnd) || w32::is_iconic(hwnd) {
            return;
        }
        if !c::close(w32::visible_rect(hwnd), target, 3) {
            if tries > 0 {
                if !w32::window_responds(hwnd, 250) {
                    self.later(1000, Deferred::Verify { hwnd, target, borderless, tries: tries - 1, quiet });
                    return;
                }
                if w32::is_zoomed(hwnd) {
                    w32::show_async(hwnd, SW_RESTORE);
                }
                if borderless {
                    w32::set_pos(hwnd, 0, target, w32::MOVE_FLAGS | SWP_FRAMECHANGED);
                } else {
                    w32::move_visible(hwnd, target, false);
                }
                self.later(300, Deferred::Verify { hwnd, target, borderless, tries: tries - 1, quiet });
                return;
            }
            if !quiet {
                let t: String = w32::window_title(hwnd).chars().take(40).collect();
                self.set_status(&format!("\"{t}\" won't go to exactly {} x {} - the program limits its own size.", target.2, target.3));
            }
        }
        self.after_change();
    }

    fn restore(&mut self, hwnd: Hwnd) {
        if !w32::is_window(hwnd) {
            self.set_status("That window is closed.");
            return;
        }
        if !w32::window_responds(hwnd, 1000) {
            self.set_status("That window isn't responding right now - try again in a moment.");
            return;
        }
        self.paused.insert(hwnd);
        if self.lock_hwnd == hwnd {
            self.lock_hwnd = 0;
        }
        if self.ontop.remove(&hwnd) {
            w32::set_topmost(hwnd, false);
        }
        if let Some((st, ex, r)) = self.saved_styles.remove(&hwnd) {
            w32::set_style(hwnd, st);
            w32::set_exstyle(hwnd, ex);
            w32::set_pos(hwnd, 0, r, w32::MOVE_FLAGS | SWP_FRAMECHANGED);
        } else {
            let st = w32::style(hwnd);
            if st & WS_CAPTION as i32 == 0 {
                w32::set_style(hwnd, st | w32::FRAME_STYLES | WS_SYSMENU as i32);
            }
            let (x, y, w, hh) = self.zones().center;
            w32::set_pos(hwnd, 0, (x + w / 8, y + hh / 8, w * 3 / 4, hh * 3 / 4), w32::MOVE_FLAGS | SWP_FRAMECHANGED);
        }
        let t: String = w32::window_title(hwnd).chars().take(50).collect();
        self.set_status(&format!("Restored \"{t}\" to a normal window."));
    }

    fn pause_if_rule_differs(&mut self, hwnd: Hwnd, zone: &str, borderless: bool) {
        let (exe, title) = (w32::exe_name(w32::window_pid(hwnd)), w32::window_title(hwnd));
        for r in self.rules() {
            if c::rule_matches(&r, &exe, &title)
                && (r.get("zone").and_then(|v| v.as_str()).unwrap_or(""), r.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false))
                    != (zone, borderless)
            {
                self.paused.insert(hwnd);
            }
        }
    }

    /// After you change something in the app, the app stays in front; the window you moved
    /// goes right behind it.
    fn keep_ui_on_top(&mut self, moved: Hwnd) {
        let ui = self.sh.ui_hwnd.load(Ordering::SeqCst);
        if ui == 0 || !w32::is_window(ui) {
            return;
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS;
        w32::set_pos(ui, HWND_TOP as Hwnd, (0, 0, 0, 0), flags);
        if moved != 0 && moved != ui && w32::is_window(moved) && !w32::is_topmost(moved) {
            w32::set_pos(moved, ui, (0, 0, 0, 0), flags);
        }
        self.later(150, Deferred::Reassert { ui, moved });
        self.later(450, Deferred::Reassert { ui, moved });
    }

    fn run_deferred(&mut self, d: Deferred) {
        match d {
            Deferred::Verify { hwnd, target, borderless, tries, quiet } => self.verify(hwnd, target, borderless, tries, quiet),
            Deferred::AfterChange => self.after_change(),
            Deferred::Reassert { ui, moved } => {
                let fg = w32::foreground();
                if !w32::is_window(ui) || (fg != ui && fg != 0) {
                    return;
                }
                if moved != 0 && w32::is_window(moved) && w32::is_above(moved, ui) && !w32::is_topmost(moved) {
                    w32::set_pos(moved, ui, (0, 0, 0, 0),
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
                }
            }
            Deferred::ResumeHotkeys => msgthread::set_hotkeys(c::hotkey_bindings(&self.cfg)),
            Deferred::HideOverlays => msgthread::hide_overlays(),
        }
    }

    // ---------------------------------------------------------------- mouse lock / game on top
    fn mouse_tick(&mut self) {
        let mut targets: HashSet<Hwnd> = self.rule_lock.clone();
        if self.lock_hwnd != 0 {
            if w32::is_window(self.lock_hwnd) {
                targets.insert(self.lock_hwnd);
            } else {
                self.lock_hwnd = 0;
            }
        }
        let fg = w32::foreground();
        if fg != 0 && targets.contains(&fg) && !w32::is_iconic(fg) {
            w32::clip_cursor(Some(w32::visible_rect(fg)));
            self.clipping = true;
        } else if self.clipping {
            w32::clip_cursor(None);
            self.clipping = false;
        }
    }
    fn my_taskbars(&mut self) -> Vec<Hwnd> {
        if self.bars.as_ref().map(|b| b.0.elapsed() > Duration::from_secs(30)).unwrap_or(true) {
            let mr = self.mon().rect;
            let bars = w32::taskbars().into_iter().filter(|t| c::intersect(w32::window_rect(*t), mr).2 > 0).collect();
            self.bars = Some((now(), bars));
        }
        self.bars.as_ref().unwrap().1.clone()
    }
    fn update_ontop(&mut self) {
        if self.ontop.is_empty() {
            return;
        }
        let fg = w32::foreground();
        let fg_pid = if fg != 0 { w32::window_pid(fg) } else { 0 };
        let fg_normal = fg != 0 && w32::is_visible(fg) && !w32::SHELL_CLASSES.contains(&w32::class_name(fg).as_str())
            && !w32::is_topmost(fg);
        for hwnd in self.ontop.clone() {
            if !w32::is_window(hwnd) {
                self.ontop.remove(&hwnd);
                continue;
            }
            let game_active = fg != 0 && (hwnd == fg || fg_pid == w32::window_pid(hwnd));
            let is_top = w32::is_topmost(hwnd);
            if game_active {
                if self.ontop_on() && !w32::is_iconic(hwnd) {
                    if !is_top || self.my_taskbars().iter().any(|t| w32::is_above(*t, hwnd)) {
                        w32::set_topmost(hwnd, true);
                    }
                } else if !self.ontop_on() && is_top {
                    w32::set_topmost(hwnd, false);
                }
                continue;
            }
            if is_top {
                w32::set_topmost(hwnd, false);
            }
            if fg_normal && (is_top || !w32::is_above(fg, hwnd)) {
                w32::set_pos(hwnd, fg, (0, 0, 0, 0),
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_ASYNCWINDOWPOS);
            }
        }
    }

    // ---------------------------------------------------------------- shortcuts
    fn handle_hotkey(&mut self, action: &str) {
        if let Some(n) = action.strip_prefix("layout:") {
            let n: usize = n.parse().unwrap_or(0);
            let names = self.layout_names();
            if n >= 1 && n <= names.len() {
                self.apply_layout(&names[n - 1].clone());
            } else {
                self.set_status(&format!("There's no layout {n} yet - save one first."));
            }
            return;
        }
        match action {
            "open" => return self.sh.ui(UiEvent::Open),
            "fps" => return self.set_status(LATER),
            _ => {}
        }
        let hwnd = w32::foreground();
        if hwnd == 0 || w32::window_pid(hwnd) == self.pid {
            self.set_status("Shortcuts work on the window you're in - click your game or app first.");
            return;
        }
        match action {
            "center" => {
                let w = self.win_info(hwnd);
                let g = self.looks_like_game(&w);
                self.place(hwnd, "center", g, false, true);
            }
            "left" | "right" => {
                self.place(hwnd, action, false, false, true);
            }
            "other" => {
                if self.other_monitor().is_some() {
                    self.place(hwnd, "other", false, false, true);
                } else {
                    self.set_status("There's no other monitor connected.");
                }
            }
            "restore" => self.restore(hwnd),
            "lock" => {
                if self.lock_hwnd == hwnd {
                    self.lock_hwnd = 0;
                    self.set_status("Mouse unlocked.");
                } else {
                    self.lock_hwnd = hwnd;
                    let keys = c::hotkey_text(&self.cfg, "lock");
                    let t: String = w32::window_title(hwnd).chars().take(50).collect();
                    self.set_status(&format!("Mouse locked to \"{t}\"{}",
                        if keys.is_empty() { ".".into() } else { format!(" ({keys} to unlock).") }));
                }
            }
            _ => {}
        }
    }
    fn hotkey_list(&self) -> Vec<Value> {
        let names = self.layout_names();
        c::hotkey_actions().into_iter().map(|(action, mut label, _)| {
            if let Some(n) = action.strip_prefix("layout:") {
                let n: usize = n.parse().unwrap_or(0);
                label = format!("Switch to layout {n}") + &if n <= names.len() { format!(" ({})", names[n - 1]) }
                    else { " (not saved yet)".into() };
            }
            let keys = c::hotkey_text(&self.cfg, &action);
            let failed = !keys.is_empty() && self.hk_failed.contains(&keys);
            json!({"action": action, "label": label, "keys": keys, "failed": failed})
        }).collect()
    }
    fn hotkeys_obj(&mut self) -> &mut Map<String, Value> {
        if !self.cfg.get("hotkeys").map(|v| v.is_object()).unwrap_or(false) {
            self.cfg.insert("hotkeys".into(), json!({}));
        }
        self.cfg.get_mut("hotkeys").unwrap().as_object_mut().unwrap()
    }
    fn set_hotkey(&mut self, action: &str, text: &str) -> bool {
        let actions = c::hotkey_actions();
        let Some(label) = actions.iter().find(|a| a.0 == action).map(|a| a.1.clone()) else { return false };
        let keys = if text.is_empty() { String::new() } else { c::format_hotkey(text) };
        if !text.is_empty() && keys.is_empty() {
            self.set_status("Use at least one of Ctrl / Alt / Shift / Win together with a key.");
            return false;
        }
        if !keys.is_empty() {
            let clash: Vec<String> = actions.iter().filter(|a| a.0 != action && c::hotkey_text(&self.cfg, &a.0) == keys)
                .map(|a| a.0.clone()).collect();
            for o in clash {
                self.hotkeys_obj().insert(o, json!(""));
            }
        }
        self.hotkeys_obj().insert(action.into(), json!(keys));
        self.save_config();
        msgthread::set_hotkeys(c::hotkey_bindings(&self.cfg));
        if keys.is_empty() {
            self.set_status("Shortcut turned off.");
        } else {
            let mut l = label.clone();
            l.replace_range(..1, &l[..1].to_lowercase());
            self.set_status(&format!("{keys} now does: {l}."));
        }
        true
    }

    // ---------------------------------------------------------------- layouts
    fn layout_names(&self) -> Vec<String> {
        self.cfg.get("layouts").and_then(|v| v.as_array()).map(|a| a.iter()
            .map(|l| l.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string()).collect()).unwrap_or_default()
    }
    fn save_layout(&mut self, name: &str) -> bool {
        let name: String = name.trim().chars().take(40).collect();
        if name.is_empty() {
            self.set_status("Give the layout a name first.");
            return false;
        }
        let mut lay = Map::new();
        lay.insert("name".into(), json!(name));
        for k in c::LAYOUT_KEYS {
            lay.insert(k.to_string(), self.cfg.get(*k).cloned().unwrap_or(Value::Null));
        }
        let apps: Vec<Value> = self.rules().iter().filter(|r| !r.get("auto").and_then(|v| v.as_bool()).unwrap_or(false))
            .map(|r| json!({"exe": r.get("exe").cloned().unwrap_or(json!("")), "title": r.get("title").cloned().unwrap_or(json!("")),
                "zone": r.get("zone").cloned().unwrap_or(json!("center")),
                "borderless": r.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false)})).collect();
        lay.insert("apps".into(), json!(apps));
        let lays = self.list_mut("layouts");
        let pos = lays.iter().position(|x| x.get("name").and_then(|n| n.as_str()).unwrap_or("").eq_ignore_ascii_case(&name));
        match pos {
            Some(i) => lays[i] = Value::Object(lay),
            None => lays.push(Value::Object(lay)),
        }
        self.cfg.insert("active_layout".into(), json!(name));
        self.save_config();
        let n = self.layout_names().iter().position(|x| *x == name).unwrap_or(0) + 1;
        let keys = if n <= 9 { c::hotkey_text(&self.cfg, &format!("layout:{n}")) } else { String::new() };
        self.set_status(&format!("Saved layout \"{name}\"{}", if keys.is_empty() { ".".into() } else { format!(" - {keys} switches to it.") }));
        true
    }
    fn apply_layout(&mut self, name: &str) -> bool {
        let lay = self.cfg.get("layouts").and_then(|v| v.as_array())
            .and_then(|a| a.iter().find(|l| l.get("name").and_then(|n| n.as_str()) == Some(name)).cloned());
        let Some(lay) = lay else {
            self.set_status("That layout doesn't exist any more.");
            return false;
        };
        for k in c::LAYOUT_KEYS {
            if let Some(v) = lay.get(*k) {
                if !v.is_null() {
                    self.cfg.insert(k.to_string(), v.clone());
                }
            }
        }
        let apps = lay.get("apps").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        for app in apps {
            let (exe, title) = (app.get("exe").and_then(|v| v.as_str()).unwrap_or(""), app.get("title").and_then(|v| v.as_str()).unwrap_or(""));
            let zone = app.get("zone").cloned().unwrap_or(json!("center"));
            let bl = app.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false);
            let rules = self.rules_mut();
            if let Some(r) = rules.iter_mut().find(|r| c::rule_matches(r, exe, title)) {
                r["zone"] = zone;
                r["borderless"] = json!(bl);
            } else {
                rules.push(json!({"exe": exe, "title": title, "zone": zone, "borderless": bl, "lock_mouse": false}));
            }
        }
        self.cfg.insert("active_layout".into(), json!(name));
        self.save_config();
        self.last_apply.clear();
        self.paused.clear();
        self.apply_hist.clear();
        self.set_status(&format!("Switched to layout \"{name}\"."));
        true
    }
    fn delete_layout(&mut self, name: &str) -> bool {
        let before = self.layout_names().len();
        self.list_mut("layouts").retain(|l| l.get("name").and_then(|n| n.as_str()) != Some(name));
        if c::get_str(&self.cfg, "active_layout") == name {
            self.cfg.insert("active_layout".into(), json!(""));
        }
        self.save_config();
        if self.layout_names().len() < before {
            self.set_status(&format!("Deleted layout \"{name}\"."));
        }
        true
    }

    // ---------------------------------------------------------------- game area
    fn set_game_shape(&mut self, ratio: f64) {
        self.cfg.insert("game_ratio".into(), json!(ratio));
        self.cfg.insert("center_width".into(), json!(0));
        if c::get_i64(&self.cfg, "game_height_pct") == 0 && c::get_i64(&self.cfg, "center_height") == 0 {
            self.cfg.insert("game_height_pct".into(), json!(100));
        }
        self.save_config();
        self.last_apply.clear();
    }
    fn set_game_size(&mut self, cw: i64, ch: i64) {
        self.cfg.insert("game_ratio".into(), json!(0));
        self.cfg.insert("game_height_pct".into(), json!(0));
        self.cfg.insert("center_width".into(), json!(cw));
        self.cfg.insert("center_height".into(), json!(if ch >= self.mon().rect.3 as i64 { 0 } else { ch }));
        self.save_config();
        self.last_apply.clear();
    }
    fn set_layout_option(&mut self, key: &str, value: &Value) -> bool {
        let sv = value.as_str().unwrap_or("");
        let v = match key {
            "game_height_pct" => {
                let n = value.as_i64().or_else(|| value.as_f64().map(|f| f as i64)).or_else(|| sv.parse().ok()).unwrap_or(-1);
                if !c::HEIGHT_CHOICES.contains(&n) {
                    return false;
                }
                if c::get_f64(&self.cfg, "game_ratio") <= 0.0 {
                    let (_, _, cw, ch) = self.zones().center;
                    self.cfg.insert("game_ratio".into(), json!(((cw as f64 / ch.max(1) as f64) * 10000.0).round() / 10000.0));
                    self.cfg.insert("center_width".into(), json!(0));
                }
                self.cfg.insert("center_height".into(), json!(0));
                json!(n)
            }
            "game_position" if c::POSITION_CHOICES.iter().any(|(k, _)| *k == sv) => json!(sv),
            "game_valign" if c::VALIGN_CHOICES.iter().any(|(k, _)| *k == sv) => json!(sv),
            "new_game_action" if c::NEW_GAME_CHOICES.iter().any(|(k, _)| *k == sv) => json!(sv),
            "new_game_lock" => json!(value.as_bool().unwrap_or(false)),
            "monitor_shape" if ["auto", "curved", "flat"].contains(&sv) => json!(sv),
            _ => return false,
        };
        self.cfg.insert(key.into(), v);
        self.save_config();
        self.last_apply.clear();
        true
    }
    fn set_rule_ratio(&mut self, index: usize, preset: &str) -> bool {
        let ratio = c::preset_ratio(preset);
        let Some(r) = self.rules_mut().get_mut(index) else { return false };
        let obj = r.as_object_mut().unwrap();
        match ratio {
            Some(x) => {
                obj.insert("game_ratio".into(), json!(x));
            }
            None => {
                obj.remove("game_ratio");
            }
        }
        let app = obj.get("exe").and_then(|v| v.as_str()).filter(|s| !s.is_empty())
            .or(obj.get("title").and_then(|v| v.as_str())).unwrap_or("").to_string();
        self.save_config();
        self.game_override = None;
        self.last_apply.clear();
        self.apply_hist.clear();
        let short = preset.split("  ").next().unwrap_or(preset);
        self.set_status(&format!("{app} now uses {}", if ratio.is_some() { format!("its own game area ({short}).") }
            else { "the normal game area.".into() }));
        true
    }
    fn area_status(&mut self) {
        let (_, _, cw, ch) = self.zones().center;
        self.set_status(&format!("Game area is now {cw} x {ch} ({}).", c::aspect_name(cw, ch)));
    }

    fn show_overlay(&mut self) {
        let t = c::theme_zones(c::get_str(&self.cfg, "theme"));
        let list = self.zones().iter().iter().map(|(name, r)| msgthread::Overlay {
            rect: *r,
            color: if *name == "center" { t.center } else { t.side },
            outline: t.outline,
            text_color: t.text,
            label: format!("{}\n{} x {}", c::zone_label(name), r.2, r.3),
        }).collect();
        msgthread::show_overlays(list);
        self.deferred.retain(|d| !matches!(d.1, Deferred::HideOverlays));
        self.later(2500, Deferred::HideOverlays);
    }

    fn set_startup(&mut self, on: bool) {
        self.set_status(if on { "Setting up start with Windows..." } else { "Turning off start with Windows..." });
        let tx = self.sh.tx.clone();
        std::thread::spawn(move || {
            if on {
                let how = crate::startup::enable(true);
                let v2 = if how.is_empty() { false } else { crate::startup::turn_off_v2() };
                let _ = tx.send(Msg::Startup(!how.is_empty()));
                let msg = match how {
                    "task" => "G9 Splitter 3 will start in the tray as soon as you sign in.",
                    "run" => "G9 Splitter 3 will start in the tray when Windows starts (Windows didn't allow the fastest way).",
                    _ => "Couldn't turn on start with Windows - see g9_splitter_error.log.",
                };
                let _ = tx.send(Msg::Status(msg.to_string() + if v2 { " G9 Splitter 2 no longer starts with Windows." } else { "" }));
            } else {
                let off = crate::startup::disable();
                let _ = tx.send(Msg::Startup(!off));
                let _ = tx.send(Msg::Status(if off { "G9 Splitter 3 will no longer start with Windows." }
                    else { "Couldn't turn off start with Windows (the admin question was declined)." }.into()));
            }
        });
    }

    fn restart_as_admin(&mut self) {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let (verb, file, args) = (w32::wide("runas"), w32::wide(&exe), w32::wide("--restarted"));
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), 1) };
        if r as isize > 32 {
            self.closing = true;
        } else {
            self.set_status("Admin restart was cancelled.");
        }
    }
}
