//! Everything that doesn't talk to Windows: settings, the zone maths, remembered apps,
//! shortcuts. Kept separate so it can be tested anywhere.
use serde_json::{json, Map, Value};

pub type Rect = (i32, i32, i32, i32); // x, y, w, h

// ---------------------------------------------------------------- settings
pub fn default_config() -> Map<String, Value> {
    let v = json!({
        "monitor": "", "center_width": 0, "center_height": 0, "rules": [],
        "auto_apply": true, "drag_snap": true, "game_on_top": true, "fps_overlay": false,
        "auto_detect_games": true, "not_games": [], "games": [], "ignored": [], "tray_hint_shown": false,
        "game_ratio": 16.0 / 9.0, "game_height_pct": 100, "game_position": "center", "game_valign": "middle",
        "new_game_action": "game", "new_game_lock": true, "monitor_shape": "auto", "theme": "",
        "layouts": [], "active_layout": "", "hotkeys": {}, "dnd_while_gaming": true,
        "play_reminder_min": 0, "check_updates": true, "other_monitor": ""
    });
    v.as_object().unwrap().clone()
}

/// Settings file contents (anything unreadable falls back to the defaults).
pub fn parse_config(text: Option<&str>) -> Map<String, Value> {
    let mut cfg = default_config();
    if let Some(t) = text {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')) {
            for (k, v) in m {
                cfg.insert(k, v);
            }
        }
    }
    if !cfg.get("rules").map(|r| r.is_array()).unwrap_or(false) {
        cfg.insert("rules".into(), json!([]));
    }
    for k in ["not_games", "games", "ignored", "layouts"] {
        if !cfg.get(k).map(|r| r.is_array()).unwrap_or(false) {
            cfg.insert(k.into(), json!([]));
        }
    }
    if !cfg.get("hotkeys").map(|r| r.is_object()).unwrap_or(false) {
        cfg.insert("hotkeys".into(), json!({}));
    }
    if !THEMES.iter().any(|t| Some(t.name) == cfg.get("theme").and_then(|v| v.as_str())) {
        let dark = cfg.get("dark_mode").and_then(|v| v.as_bool()).unwrap_or(true);
        cfg.insert("theme".into(), json!(if dark { "Dark" } else { "Light" }));
    }
    cfg
}

pub fn get_bool(cfg: &Map<String, Value>, k: &str, default: bool) -> bool {
    match cfg.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(default),
        _ => default,
    }
}
pub fn get_f64(cfg: &Map<String, Value>, k: &str) -> f64 {
    match cfg.get(k) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        Some(Value::Bool(b)) => *b as i32 as f64,
        _ => 0.0,
    }
}
pub fn get_i64(cfg: &Map<String, Value>, k: &str) -> i64 {
    get_f64(cfg, k) as i64
}
pub fn get_str<'a>(cfg: &'a Map<String, Value>, k: &str) -> &'a str {
    cfg.get(k).and_then(|v| v.as_str()).unwrap_or("")
}
pub fn str_list(cfg: &Map<String, Value>, k: &str) -> Vec<String> {
    cfg.get(k).and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}
pub fn in_list_ci(cfg: &Map<String, Value>, k: &str, exe: &str) -> bool {
    !exe.is_empty() && str_list(cfg, k).iter().any(|e| e.eq_ignore_ascii_case(exe))
}

// ---------------------------------------------------------------- shapes and choices
pub const PRESETS: &[(&str, f64)] = &[
    ("16:9  (looks like a 27\" monitor)", 16.0 / 9.0),
    ("16:10", 16.0 / 10.0),
    ("3:2", 3.0 / 2.0),
    ("4:3  (classic)", 4.0 / 3.0),
    ("5:4", 5.0 / 4.0),
    ("1:1  (square)", 1.0),
    ("21:9  (looks like a 34\" ultrawide, 3440 x 1440)", 43.0 / 18.0),
    ("24:10  (looks like a 38\" ultrawide, 3840 x 1600)", 24.0 / 10.0),
    ("32:9  (super ultrawide)", 32.0 / 9.0),
    ("Custom", 0.0),
];
pub const HEIGHT_CHOICES: &[i64] = &[100, 95, 90, 85, 80, 75, 70, 65, 60, 50];
pub const POSITION_CHOICES: &[(&str, &str)] =
    &[("center", "In the middle"), ("left", "At the left edge"), ("right", "At the right edge")];
pub const VALIGN_CHOICES: &[(&str, &str)] = &[("middle", "Centred"), ("top", "At the top"), ("bottom", "At the bottom")];
pub const NEW_GAME_CHOICES: &[(&str, &str)] = &[
    ("game", "Put it in GAME (no border)"),
    ("middle", "Put it in Middle (keep border)"),
    ("ignore", "Leave it alone (ignore)"),
];
pub const ZONE_CHOICES: &[(&str, &str, bool)] = &[
    ("GAME", "center", true),
    ("Middle", "center", false),
    ("Left screen", "left", false),
    ("Right screen", "right", false),
    ("Other monitor", "other", false),
    ("Ignored (full screen)", "ignore", false),
];
pub const LAYOUT_KEYS: &[&str] = &["game_ratio", "game_height_pct", "center_width", "center_height", "game_position", "game_valign"];

pub fn zone_name(zone: &str) -> &'static str {
    match zone {
        "left" => "the left screen",
        "center" => "the middle",
        "right" => "the right screen",
        "other" => "your other monitor",
        _ => "there",
    }
}
pub fn zone_label(zone: &str) -> &'static str {
    match zone {
        "left" => "LEFT SCREEN",
        "center" => "GAME",
        "right" => "RIGHT SCREEN",
        _ => "OTHER MONITOR",
    }
}

pub fn preset_ratio(name: &str) -> Option<f64> {
    PRESETS.iter().find(|(n, r)| *n == name && *r > 0.0).map(|(_, r)| *r)
}

pub fn zone_choice_label(zone: &str, borderless: bool) -> String {
    ZONE_CHOICES.iter().find(|(_, z, b)| *z == zone && *b == borderless).map(|(l, _, _)| l.to_string())
        .unwrap_or_else(|| zone.to_string())
}

const KNOWN_ASPECTS: &[(&str, f64)] = &[
    ("32:9", 32.0 / 9.0), ("24:10", 2.4), ("21:9", 43.0 / 18.0), ("21:9", 64.0 / 27.0), ("16:9", 16.0 / 9.0),
    ("16:10", 1.6), ("3:2", 1.5), ("4:3", 4.0 / 3.0), ("5:4", 1.25), ("1:1", 1.0),
];

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

/// Friendly shape name: 5120x1440 -> 32:9, 3440x1440 -> 21:9.
pub fn aspect_name(w: i32, h: i32) -> String {
    if w <= 0 || h <= 0 {
        return String::new();
    }
    let r = w as f64 / h as f64;
    let (name, ratio) = KNOWN_ASPECTS.iter().min_by(|a, b| (a.1 - r).abs().partial_cmp(&(b.1 - r).abs()).unwrap()).unwrap();
    if (ratio - r).abs() / r < 0.03 {
        return name.to_string();
    }
    let g = gcd(w as i64, h as i64).max(1);
    format!("{}:{}", w as i64 / g, h as i64 / g)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GameArea {
    pub aspect: Option<f64>,
    pub height_pct: i64,
    pub position: String,
    pub valign: String,
}

pub fn game_area_options(cfg: &Map<String, Value>) -> GameArea {
    let ratio = get_f64(cfg, "game_ratio");
    let pct = get_i64(cfg, "game_height_pct");
    let pos = get_str(cfg, "game_position");
    let va = get_str(cfg, "game_valign");
    GameArea {
        aspect: if ratio > 0.0 { Some(ratio) } else { None },
        height_pct: if pct > 0 && pct <= 100 { pct } else { 0 },
        position: if POSITION_CHOICES.iter().any(|(k, _)| *k == pos) { pos.into() } else { "center".into() },
        valign: if VALIGN_CHOICES.iter().any(|(k, _)| *k == va) { va.into() } else { "middle".into() },
    }
}

pub fn preset_name_for(cfg: &Map<String, Value>, cw: i32, ch: i32) -> String {
    let ratio = get_f64(cfg, "game_ratio");
    for (name, r) in PRESETS {
        if *r > 0.0 && ratio > 0.0 && (r - ratio).abs() < 1e-3 {
            return name.to_string();
        }
    }
    for (name, r) in PRESETS {
        if *r > 0.0 && ((ch as f64 * r).round() as i32 - cw).abs() <= 2 {
            return name.to_string();
        }
    }
    "Custom".into()
}

pub fn intersect(a: Rect, b: Rect) -> Rect {
    let (x0, y0) = (a.0.max(b.0), a.1.max(b.1));
    let (x1, y1) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
}

/// Python's round(): halves go to the even number.
fn pyround(x: f64) -> i32 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        (r - x.signum()) as i32
    } else {
        r as i32
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zones {
    pub left: Rect,
    pub center: Rect,
    pub right: Rect,
}
impl Zones {
    pub fn get(&self, name: &str) -> Option<Rect> {
        match name {
            "left" => Some(self.left),
            "center" => Some(self.center),
            "right" => Some(self.right),
            _ => None,
        }
    }
    pub fn iter(&self) -> [(&'static str, Rect); 3] {
        [("left", self.left), ("center", self.center), ("right", self.right)]
    }
}

/// Left | Game | Right for a monitor (same maths as G9 Splitter 2). The side screens stop at
/// the taskbar (work area); the middle may sit over it.
pub fn compute_zones(mon: Rect, center_w: i32, center_h: i32, work: Option<Rect>, ga: &GameArea) -> Zones {
    let (x, y, w, h) = mon;
    let mut ch = if ga.height_pct > 0 && ga.height_pct <= 100 {
        pyround(h as f64 * ga.height_pct as f64 / 100.0)
    } else if center_h > 0 && center_h <= h {
        center_h
    } else {
        h
    };
    let mut cw = match ga.aspect {
        Some(a) => pyround(ch as f64 * a),
        None => if center_w > 0 { center_w } else { pyround(ch as f64 * 16.0 / 9.0) },
    };
    if cw > w {
        if let Some(a) = ga.aspect {
            ch = pyround(w as f64 / a);
        }
        cw = w;
    }
    cw = cw.min(w).max(200);
    ch = ch.min(h).max(200);
    let left_w = match ga.position.as_str() {
        "left" => 0,
        "right" => w - cw,
        _ => (w - cw).div_euclid(2),
    };
    let right_w = w - cw - left_w;
    let cy = match ga.valign.as_str() {
        "top" => y,
        "bottom" => y + h - ch,
        _ => y + (h - ch).div_euclid(2),
    };
    let mut left = (x, y, left_w, h);
    let mut right = (x + left_w + cw, y, right_w, h);
    if let Some(wk) = work {
        left = intersect(left, wk);
        right = intersect(right, wk);
    }
    Zones { left, center: (x + left_w, cy, cw, ch), right }
}

pub fn rule_matches(rule: &Value, exe: &str, title: &str) -> bool {
    let rexe = rule.get("exe").and_then(|v| v.as_str()).unwrap_or("");
    if !rexe.is_empty() {
        return exe.eq_ignore_ascii_case(rexe);
    }
    title == rule.get("title").and_then(|v| v.as_str()).unwrap_or("")
}

pub fn rule_ratio_name(rule: &Value) -> String {
    let ratio = rule.get("game_ratio").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if ratio <= 0.0 {
        return "Default".into();
    }
    PRESETS.iter().find(|(_, r)| *r > 0.0 && (r - ratio).abs() < 1e-3).map(|(n, _)| n.to_string())
        .unwrap_or_else(|| "Default".into())
}

pub fn close(a: Rect, b: Rect, tol: i32) -> bool {
    (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol && (a.2 - b.2).abs() <= tol && (a.3 - b.3).abs() <= tol
}

// ---------------------------------------------------------------- shortcuts
pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

pub fn hotkey_actions() -> Vec<(String, String, String)> {
    let mut v: Vec<(String, String, String)> = [
        ("center", "Put the window you're in in the middle", "Ctrl+Alt+Up"),
        ("left", "Put it on the left screen", "Ctrl+Alt+Left"),
        ("right", "Put it on the right screen", "Ctrl+Alt+Right"),
        ("restore", "Give it back its old size and place", "Ctrl+Alt+Down"),
        ("other", "Move it to your other monitor", "Ctrl+Alt+PageDown"),
        ("lock", "Lock / unlock the mouse to it", "Ctrl+Alt+L"),
        ("fps", "FPS counter on / off", "Ctrl+Alt+F"),
        ("open", "Open G9 Splitter", "Ctrl+Alt+G"),
    ]
    .iter()
    .map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string()))
    .collect();
    for i in 1..=9 {
        v.push((format!("layout:{i}"), format!("Switch to saved layout {i}"), format!("Ctrl+Alt+Shift+{i}")));
    }
    v
}

fn key_table() -> Vec<(String, u32)> {
    let mut v = vec![];
    for c in b'A'..=b'Z' {
        v.push(((c as char).to_string(), c as u32));
    }
    for d in 0..10u32 {
        v.push((d.to_string(), 0x30 + d));
    }
    for n in 1..=24u32 {
        v.push((format!("F{n}"), 0x6F + n));
    }
    for d in 0..10u32 {
        v.push((format!("Num{d}"), 0x60 + d));
    }
    for (k, c) in [("Left", 0x25), ("Up", 0x26), ("Right", 0x27), ("Down", 0x28), ("PageUp", 0x21), ("PageDown", 0x22),
        ("Home", 0x24), ("End", 0x23), ("Insert", 0x2D), ("Delete", 0x2E), ("Space", 0x20), ("Pause", 0x13),
        ("Enter", 0x0D), ("Tab", 0x09), ("Backspace", 0x08)]
    {
        v.push((k.to_string(), c));
    }
    v
}

/// "Ctrl+Alt+Up" -> (modifiers, virtual key); None if it isn't a usable shortcut.
pub fn parse_hotkey(text: &str) -> Option<(u32, u32)> {
    let keys = key_table();
    let (mut mods, mut key) = (0u32, None);
    for part in text.split('+').map(|p| p.trim()).filter(|p| !p.is_empty()) {
        match part.to_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            low => {
                let k = keys.iter().find(|(n, _)| n.to_lowercase() == low)?;
                if key.is_some() {
                    return None;
                }
                key = Some(k.1);
            }
        }
    }
    match key {
        Some(k) if mods != 0 => Some((mods, k)),
        _ => None,
    }
}

pub fn format_hotkey(text: &str) -> String {
    let Some((mods, vk)) = parse_hotkey(text) else { return String::new() };
    let mut parts: Vec<String> = [("Ctrl", MOD_CONTROL), ("Alt", MOD_ALT), ("Shift", MOD_SHIFT), ("Win", MOD_WIN)]
        .iter().filter(|(_, m)| mods & m != 0).map(|(n, _)| n.to_string()).collect();
    parts.push(key_table().into_iter().find(|(_, v)| *v == vk).map(|(n, _)| n).unwrap_or_default());
    parts.join("+")
}

pub fn hotkey_text(cfg: &Map<String, Value>, action: &str) -> String {
    if let Some(Value::String(s)) = cfg.get("hotkeys").and_then(|h| h.get(action)) {
        return format_hotkey(s);
    }
    hotkey_actions().into_iter().find(|(a, _, _)| a == action).map(|(_, _, d)| d).unwrap_or_default()
}

/// id -> (modifiers, key, action, text) for every shortcut that's on (each combo only once).
pub fn hotkey_bindings(cfg: &Map<String, Value>) -> Vec<(i32, u32, u32, String, String)> {
    let mut out = vec![];
    let mut used = vec![];
    for (i, (action, _, _)) in hotkey_actions().into_iter().enumerate() {
        let text = hotkey_text(cfg, &action);
        if let Some(p) = parse_hotkey(&text) {
            if !used.contains(&p) {
                used.push(p);
                out.push((i as i32 + 1, p.0, p.1, action, text));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- game detection (pure part)
pub const GAME_DIR_HINTS: &[&str] = &["\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\battle.net\\",
    "\\ea games\\", "\\origin games\\", "\\ubisoft game launcher\\games\\", "\\ubisoft\\",
    "\\gog galaxy\\games\\", "\\gog games\\", "\\xboxgames\\", "\\rockstar games\\",
    "\\blizzard entertainment\\", "\\wargaming.net\\", "\\bethesda.net launcher\\games\\",
    "\\itch\\apps\\", "\\amazon games\\library\\", "\\games\\"];
pub const GAME_WINDOW_CLASSES: &[&str] = &["unrealwindow", "unitywndclass", "sdl_app", "valve001", "cryengine", "glfw30",
    "riotwindowclass", "launchunrealuwindowsclient", "ogred3d11wnd", "frostbite"];
pub const NOT_GAME_EXES: &[&str] = &[
    "steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "epicwebhelper.exe", "unrealcefsubprocess.exe",
    "battle.net.exe", "agent.exe", "riotclientservices.exe", "riot client.exe", "riotclientux.exe",
    "riotclientuxrender.exe", "leagueclient.exe", "leagueclientux.exe", "leagueclientuxrender.exe",
    "eadesktop.exe", "eabackgroundservice.exe", "origin.exe", "ubisoftconnect.exe", "upc.exe",
    "ubisoftgamelauncher.exe", "galaxyclient.exe", "rockstarlauncher.exe", "socialclubhelper.exe",
    "playnite.desktopapp.exe", "xboxpcapp.exe", "gamebar.exe", "explorer.exe", "applicationframehost.exe",
    "chrome.exe", "msedge.exe", "firefox.exe", "opera.exe", "opera_gx.exe", "brave.exe", "discord.exe",
    "spotify.exe", "obs64.exe", "pythonw.exe", "python.exe", "presentmon.exe", "msedgewebview2.exe",
    "code.exe", "devenv.exe", "unrealeditor.exe", "unity.exe", "unity hub.exe", "blender.exe",
    "g9 splitter 3.exe", "g9-splitter-2.exe", "g9-splitter-classic.exe",
];
pub const NOT_GAME_WORDS: &[&str] = &["launcher", "crashreport", "crashhandler", "crashpad", "setup", "install", "updater",
    "easyanticheat", "beservice", "battleye", "redist", "uninst", "webhelper", "cefprocess",
    "overlay", "bootstrap", "patcher", "helper", "editor"];

/// Why a window looks like a game (None = it doesn't). `known` = Windows' own list of games.
pub fn why_game(exe: &str, w: i32, h: i32, class: &str, path: &str, known: &std::collections::HashSet<String>) -> Option<&'static str> {
    let exe = exe.to_lowercase();
    if exe.is_empty() || NOT_GAME_EXES.contains(&exe.as_str()) || NOT_GAME_WORDS.iter().any(|wd| exe.contains(wd)) {
        return None;
    }
    if w < 640 || h < 400 {
        return None;
    }
    if GAME_WINDOW_CLASSES.contains(&class.to_lowercase().as_str()) {
        return Some("game engine window");
    }
    let p = path.to_lowercase();
    if GAME_DIR_HINTS.iter().any(|d| p.contains(d)) {
        return Some("installed in a games folder");
    }
    if known.contains(&exe) {
        return Some("Windows lists it as a game");
    }
    None
}

// ---------------------------------------------------------------- themes (for the "show zones" boxes)
pub struct ThemeZones {
    pub name: &'static str,
    pub side: u32,
    pub center: u32,
    pub outline: u32,
    pub text: u32,
}
pub const THEMES: &[ThemeZones] = &[
    ThemeZones { name: "Light", side: 0x2c5282, center: 0x276749, outline: 0xe2e8f0, text: 0xffffff },
    ThemeZones { name: "Dark", side: 0x2c5282, center: 0x276749, outline: 0xe2e8f0, text: 0xffffff },
    ThemeZones { name: "Overwatch style", side: 0x1f4f8f, center: 0x2b6fd0, outline: 0xffffff, text: 0xffffff },
    ThemeZones { name: "Destiny 2 style", side: 0x2a2e35, center: 0x4a2f63, outline: 0x8c929b, text: 0xffffff },
    ThemeZones { name: "No Man's Sky style", side: 0x1b7f86, center: 0xa8361f, outline: 0xf3efe4, text: 0xffffff },
    ThemeZones { name: "Cyberpunk 2077 style", side: 0x0f3b44, center: 0x4a0f1a, outline: 0x00f0ff, text: 0xe6f7f7 },
];
pub fn theme_zones(name: &str) -> &'static ThemeZones {
    THEMES.iter().find(|t| t.name == name).unwrap_or(&THEMES[1])
}

pub fn monitor_label(device: &str, rect: Rect, primary: bool) -> String {
    let (_, _, w, h) = rect;
    let name = device.trim_start_matches("\\\\.\\");
    let mut tags = vec![];
    if primary {
        tags.push("main".to_string());
    }
    let shape = aspect_name(w, h);
    if !shape.is_empty() {
        let r = w as f64 / h.max(1) as f64;
        tags.push(shape + if r > 3.0 { " super-ultrawide" } else if r > 2.2 { " ultrawide" } else { "" });
    }
    format!("{name}  -  {w} x {h}") + &if tags.is_empty() { String::new() } else { format!("  ({})", tags.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Map<String, Value> {
        parse_config(None)
    }

    #[test]
    fn zones_g9_default() {
        let c = cfg();
        let z = compute_zones((0, 0, 5120, 1440), 0, 0, Some((0, 0, 5120, 1392)), &game_area_options(&c));
        assert_eq!(z.center, (1280, 0, 2560, 1440));
        assert_eq!(z.left, (0, 0, 1280, 1392));
        assert_eq!(z.right, (3840, 0, 1280, 1392));
    }

    #[test]
    fn zones_custom_width_and_shapes() {
        let mut c = cfg();
        c.insert("game_ratio".into(), json!(0));
        c.insert("game_height_pct".into(), json!(0));
        let z = compute_zones((0, 0, 5120, 1440), 3000, 0, None, &game_area_options(&c));
        assert_eq!(z.center, (1060, 0, 3000, 1440));
        c.insert("game_ratio".into(), json!(32.0 / 9.0));
        c.insert("game_height_pct".into(), json!(100));
        let z = compute_zones((0, 0, 3440, 1440), 0, 0, None, &game_area_options(&c));
        assert_eq!(z.center.2, 3440);
        assert_eq!(z.center.3, 968);
        assert_eq!(z.center.1, 236);
        c.insert("game_ratio".into(), json!(16.0 / 9.0));
        c.insert("game_height_pct".into(), json!(75));
        c.insert("game_position".into(), json!("right"));
        c.insert("game_valign".into(), json!("bottom"));
        let z = compute_zones((-5120, 0, 5120, 1440), 0, 0, None, &game_area_options(&c));
        assert_eq!(z.center, (-1920, 360, 1920, 1080));
        assert_eq!(z.left, (-5120, 0, 3200, 1440));
        assert_eq!(z.right.2, 0);
    }

    #[test]
    fn python_rounding() {
        assert_eq!(pyround(2.5), 2);
        assert_eq!(pyround(3.5), 4);
        assert_eq!(pyround(1079.5), 1080);
        assert_eq!(pyround(2.4), 2);
    }

    #[test]
    fn aspects_and_presets() {
        assert_eq!(aspect_name(5120, 1440), "32:9");
        assert_eq!(aspect_name(3440, 1440), "21:9");
        assert_eq!(aspect_name(2560, 1440), "16:9");
        assert_eq!(aspect_name(1000, 300), "10:3");
        let c = cfg();
        assert!(preset_name_for(&c, 2560, 1440).starts_with("16:9"));
        assert_eq!(preset_ratio("Custom"), None);
        assert_eq!(zone_choice_label("center", true), "GAME");
        assert_eq!(zone_choice_label("left", false), "Left screen");
    }

    #[test]
    fn config_reads_python_settings() {
        let c = parse_config(Some(r#"{"rules":[{"exe":"Discord.exe","zone":"left"}],"theme":"Destiny 2 style","center_width":2560,"extra":1}"#));
        assert_eq!(get_i64(&c, "center_width"), 2560);
        assert_eq!(get_str(&c, "theme"), "Destiny 2 style");
        assert!(c.contains_key("extra"));
        assert!(rule_matches(&c["rules"][0], "discord.EXE", "x"));
        let bad = parse_config(Some("not json"));
        assert_eq!(get_str(&bad, "theme"), "Dark");
        let bom = parse_config(Some("\u{feff}{\"theme\":\"Light\"}"));
        assert_eq!(get_str(&bom, "theme"), "Light");
    }

    #[test]
    fn shortcuts() {
        assert_eq!(parse_hotkey("Ctrl+Alt+Up"), Some((MOD_CONTROL | MOD_ALT, 0x26)));
        assert_eq!(parse_hotkey("alt+ctrl+pagedown"), Some((MOD_CONTROL | MOD_ALT, 0x22)));
        assert_eq!(parse_hotkey("Up"), None);
        assert_eq!(parse_hotkey("Ctrl+A+B"), None);
        assert_eq!(format_hotkey("shift+ctrl+f5"), "Ctrl+Shift+F5");
        let mut c = cfg();
        assert_eq!(hotkey_text(&c, "lock"), "Ctrl+Alt+L");
        c.insert("hotkeys".into(), json!({"lock": "", "open": "Ctrl+Alt+L"}));
        assert_eq!(hotkey_text(&c, "lock"), "");
        let b = hotkey_bindings(&c);
        assert!(b.iter().any(|x| x.3 == "open" && x.4 == "Ctrl+Alt+L"));
        assert!(!b.iter().any(|x| x.3 == "lock"));
        assert_eq!(b.iter().filter(|x| x.3.starts_with("layout:")).count(), 9);
    }

    #[test]
    fn games() {
        let mut known = std::collections::HashSet::new();
        known.insert("cool.exe".to_string());
        assert_eq!(why_game("x.exe", 1920, 1080, "UnrealWindow", "", &known), Some("game engine window"));
        assert_eq!(why_game("x.exe", 1920, 1080, "c", r"D:\SteamLibrary\steamapps\common\X\x.exe", &known),
                   Some("installed in a games folder"));
        assert_eq!(why_game("Cool.exe", 1920, 1080, "c", "", &known), Some("Windows lists it as a game"));
        assert_eq!(why_game("steam.exe", 1920, 1080, "UnrealWindow", "", &known), None);
        assert_eq!(why_game("gamelauncher.exe", 1920, 1080, "UnrealWindow", "", &known), None);
        assert_eq!(why_game("x.exe", 600, 1080, "UnrealWindow", "", &known), None);
    }

    #[test]
    fn labels() {
        assert_eq!(monitor_label("\\\\.\\DISPLAY1", (0, 0, 5120, 1440), true),
                   "DISPLAY1  -  5120 x 1440  (main, 32:9 super-ultrawide)");
        assert_eq!(rule_ratio_name(&json!({"game_ratio": 32.0 / 9.0})), "32:9  (super ultrawide)");
        assert_eq!(rule_ratio_name(&json!({})), "Default");
    }
}
