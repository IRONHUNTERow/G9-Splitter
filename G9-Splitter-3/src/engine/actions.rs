//! What the interface (and the tray) can ask the engine to do, and the snapshot it shows.
use super::*;

impl Engine {
    // ---------------------------------------------------------------- the interface's actions
    pub(super) fn do_action(&mut self, action: &str, a: &Value) -> bool {
        let s = |k: &str| a.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let b = |k: &str| a.get(k).map(|v| v.as_bool().unwrap_or_else(|| v.as_i64().map(|n| n != 0).unwrap_or(false))).unwrap_or(false);
        let i = |k: &str| a.get(k).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)).or_else(|| v.as_str().and_then(|s| s.parse().ok())));
        let hwnd: Hwnd = a.get("hwnd").and_then(|v| v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_i64().map(|n| n as isize))).unwrap_or(0);
        match action {
            "place" => {
                let zone = s("zone");
                let borderless = match a.get("borderless") {
                    Some(Value::String(x)) if x == "auto" => {
                        zone == "center" && w32::is_window(hwnd) && { let w = self.win_info(hwnd); self.looks_like_game(&w) }
                    }
                    _ => {
                        let bl = b("borderless");
                        if zone == "center" && w32::is_window(hwnd) {
                            self.mark_game(hwnd, bl);
                        }
                        bl
                    }
                };
                w32::allow_set_foreground_any();
                let ok = self.place(hwnd, &zone, borderless, false, false);
                if ok {
                    self.pause_if_rule_differs(hwnd, &zone, borderless);
                    self.keep_ui_on_top(hwnd);
                    self.later(350, Deferred::AfterChange);
                }
                return ok;
            }
            "restore" => {
                self.restore(hwnd);
                self.keep_ui_on_top(hwnd);
                self.later(350, Deferred::AfterChange);
            }
            "ignore" => {
                let on = a.get("on").map(|v| v.as_bool().unwrap_or(true)).unwrap_or(true);
                let exe = self.win(hwnd).map(|w| w.exe.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| s("exe"));
                if exe.is_empty() {
                    self.set_status("That window can't be ignored (it's closed or protected).");
                    return false;
                }
                self.set_ignored(&exe, on);
                let name = exe.strip_suffix(".exe").or(exe.strip_suffix(".EXE")).unwrap_or(&exe).to_string();
                self.set_status(&if on { format!("Ignoring {name} - G9 Splitter leaves it alone now, so it can run full screen.") }
                    else { format!("Stopped ignoring {name}.") });
            }
            "set_monitor" => {
                let dev = s("device");
                if let Some(idx) = self.monitors.iter().position(|m| m.device == dev) {
                    self.mon_idx = idx;
                    self.cfg.insert("monitor".into(), json!(dev));
                    self.save_config();
                }
                self.last_apply.clear();
            }
            "set_preset" => {
                if let Some(r) = c::preset_ratio(&s("name")) {
                    self.set_game_shape(r);
                    let (_, _, cw, ch) = self.zones().center;
                    self.set_status(&format!("Game area is now {cw} x {ch} ({}).", c::aspect_name(cw, ch)));
                }
            }
            "set_size" => {
                self.set_game_size(i("width").unwrap_or(0), i("height").unwrap_or(0));
                let (_, _, cw, ch) = self.zones().center;
                self.set_status(&format!("Game area is now {cw} x {ch}."));
            }
            "set_layout" => {
                let key = s("key");
                if !self.set_layout_option(&key, a.get("value").unwrap_or(&Value::Null)) {
                    return false;
                }
                if ["game_height_pct", "game_position", "game_valign"].contains(&key.as_str()) {
                    self.area_status();
                }
            }
            "set_option" => {
                let key = s("key");
                let val = a.get("value").cloned().unwrap_or(Value::Null);
                match key.as_str() {
                    "game_on_top" | "auto_apply" | "auto_detect_games" | "dnd_while_gaming" | "check_updates" => {
                        self.cfg.insert(key.clone(), json!(val.as_bool().unwrap_or(false)));
                    }
                    "fps_overlay" => {
                        self.set_status(LATER);
                        return false;
                    }
                    "play_reminder_min" => {
                        self.cfg.insert(key.clone(), json!(val.as_i64().unwrap_or(0)));
                    }
                    "other_monitor" => {
                        self.cfg.insert(key.clone(), json!(val.as_str().unwrap_or("")));
                        self.last_apply.clear();
                    }
                    "theme" if c::THEMES.iter().any(|t| Some(t.name) == val.as_str()) => {
                        self.cfg.insert(key.clone(), val);
                    }
                    _ => return false,
                }
                self.save_config();
                if key == "game_on_top" {
                    self.update_ontop();
                }
            }
            "add_rule" => {
                let Some(w) = self.win(hwnd).cloned() else {
                    self.set_status("That window is closed.");
                    return false;
                };
                let label = a.get("where").and_then(|v| v.as_str()).unwrap_or("GAME").to_string();
                let (zone, borderless) = c::ZONE_CHOICES.iter().find(|(l, _, _)| *l == label)
                    .map(|(_, z, b)| (z.to_string(), *b)).unwrap_or(("center".into(), true));
                if zone == "ignore" {
                    if w.exe.is_empty() {
                        self.set_status("That window can't be ignored (it's protected).");
                        return false;
                    }
                    self.set_ignored(&w.exe, true);
                    self.set_status(&format!("Remembered {} as ignored - G9 Splitter leaves it alone every time it opens, \
                        so it can run full screen.", w.exe));
                    return true;
                }
                let lock = a.get("lock_mouse").map(|v| v.as_bool().unwrap_or(true)).unwrap_or(true);
                let rule = json!({"exe": w.exe, "title": if w.exe.is_empty() { w.title.clone() } else { String::new() },
                    "zone": zone, "borderless": borderless, "lock_mouse": lock});
                self.rules_mut().retain(|r| !c::rule_matches(r, &w.exe, &w.title));
                self.rules_mut().push(rule);
                self.save_config();
                self.place(hwnd, &zone, borderless, false, false);
                self.keep_ui_on_top(hwnd);
                let who = if w.exe.is_empty() { w.title.clone() } else { w.exe.clone() };
                self.set_status(&format!("Remembered {who} - it goes to {} every time it opens.", c::zone_name(&zone)));
            }
            "remove_rule" => {
                let idx = i("index").unwrap_or(-1);
                if idx >= 0 && (idx as usize) < self.rules().len() {
                    let r = self.rules_mut().remove(idx as usize);
                    let exe = r.get("exe").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    if r.get("auto").and_then(|v| v.as_bool()).unwrap_or(false) && !exe.is_empty() {
                        self.list_mut("games").retain(|g| !g.as_str().unwrap_or("").eq_ignore_ascii_case(&exe));
                        self.list_mut("not_games").push(json!(exe));
                    }
                    self.save_config();
                    let who = if exe.is_empty() { r.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string() } else { exe };
                    self.set_status(&format!("Forgot {who}."));
                }
            }
            "toggle_rule_lock" => {
                let idx = i("index").unwrap_or(-1);
                if idx >= 0 {
                    if let Some(r) = self.rules_mut().get_mut(idx as usize) {
                        let cur = r.get("lock_mouse").and_then(|v| v.as_bool()).unwrap_or(false);
                        r["lock_mouse"] = json!(!cur);
                    }
                    self.save_config();
                }
            }
            "show_zones" => self.show_overlay(),
            "refresh" => {
                self.refresh_monitor_info();
                self.refresh_windows();
                self.update_zone_contents();
            }
            "startup" => self.set_startup(b("on")),
            "desktop_shortcut" => {
                self.set_status("Creating desktop shortcut...");
                let tx = self.sh.tx.clone();
                std::thread::spawn(move || {
                    let ok = crate::startup::desktop_shortcut();
                    let _ = tx.send(Msg::Status(if ok { "Added 'G9 Splitter 3' to your desktop." } else { "Couldn't create the desktop shortcut." }.into()));
                });
            }
            "restart_admin" => self.restart_as_admin(),
            "save_layout" => return self.save_layout(&s("name")),
            "apply_layout" => return self.apply_layout(&s("name")),
            "delete_layout" => return self.delete_layout(&s("name")),
            "set_rule_ratio" => {
                let idx = i("index").unwrap_or(-1);
                return idx >= 0 && self.set_rule_ratio(idx as usize, &s("preset"));
            }
            "set_hotkey" => return self.set_hotkey(&s("action"), &s("keys")),
            "reset_hotkeys" => {
                self.cfg.insert("hotkeys".into(), json!({}));
                self.save_config();
                msgthread::set_hotkeys(c::hotkey_bindings(&self.cfg));
                self.set_status("Shortcuts are back to the defaults.");
            }
            "pause_hotkeys" => {
                self.deferred.retain(|d| !matches!(d.1, Deferred::ResumeHotkeys));
                if b("on") {
                    msgthread::pause_hotkeys();
                    self.later(30_000, Deferred::ResumeHotkeys);
                } else {
                    msgthread::set_hotkeys(c::hotkey_bindings(&self.cfg));
                }
            }
            "skip_setup" | "finish_setup" => {
                self.cfg.insert("setup_done".into(), json!(true));
                self.save_config();
            }
            "status" => {
                let t: String = s("text").chars().take(200).collect();
                self.set_status(&t);
            }
            "mute" | "set_volume" | "check_updates" | "install_update" | "run_setup" => {
                self.set_status(LATER);
                return false;
            }
            _ => return false,
        }
        true
    }

    // ---------------------------------------------------------------- tray
    pub(super) fn send_tray_menu(&mut self) {
        let names = self.layout_names();
        let active = c::get_str(&self.cfg, "active_layout").to_string();
        let mut lays: Vec<TrayItem> = names.iter().map(|n| TrayItem::Item {
            id: format!("layout:{n}"), label: n.clone(), checked: Some(*n == active), enabled: true,
        }).collect();
        if lays.is_empty() {
            lays.push(TrayItem::Item { id: "none".into(), label: "No saved layouts yet".into(), checked: None, enabled: false });
        }
        let menu = vec![
            TrayItem::Item { id: "open".into(), label: "Open G9 Splitter 3".into(), checked: None, enabled: true },
            TrayItem::Sep,
            TrayItem::Sub { label: "Layouts".into(), items: lays },
            TrayItem::Sep,
            TrayItem::Item { id: "opt:game_on_top".into(), label: "Keep the game above the taskbar".into(), checked: Some(self.ontop_on()), enabled: true },
            TrayItem::Item { id: "opt:auto_apply".into(), label: "Place remembered apps automatically".into(), checked: Some(self.auto_on()), enabled: true },
            TrayItem::Sep,
            TrayItem::Item { id: "quit".into(), label: "Quit G9 Splitter 3".into(), checked: None, enabled: true },
        ];
        if menu != self.last_tray {
            self.last_tray = menu.clone();
            self.sh.ui(UiEvent::TrayMenu(menu));
        }
    }
    pub(super) fn tray_command(&mut self, key: &str) {
        if let Some(n) = key.strip_prefix("layout:") {
            self.apply_layout(n);
        } else if let Some(opt) = key.strip_prefix("opt:") {
            let cur = c::get_bool(&self.cfg, opt, true);
            self.cfg.insert(opt.into(), json!(!cur));
            self.save_config();
            if opt == "game_on_top" {
                self.update_ontop();
            }
        } else if key == "open" {
            self.sh.ui(UiEvent::Open);
        } else if key == "quit" {
            self.closing = true;
        }
    }

    // ---------------------------------------------------------------- snapshot for the interface
    pub fn build_snapshot(&mut self) {
        let zones = self.zones();
        let mon = self.mon();
        let (cw, ch) = (zones.center.2, zones.center.3);
        let ga = c::game_area_options(&self.cfg);
        let mut wins = vec![];
        for w in self.windows.clone() {
            let zone = self.zone_of.get(&w.hwnd).cloned();
            let is_game = self.looks_like_game(&w);
            let borderless = zone.as_deref() == Some("center") && self.is_game_window(w.hwnd);
            let mut o = json!({"hwnd": w.hwnd.to_string(), "title": w.title, "exe": w.exe, "muted": null,
                "ignored": self.is_ignored(&w.exe), "volume": null, "is_game": is_game, "zone": zone, "borderless": borderless});
            if zone.as_deref() == Some("center") {
                o["game"] = json!(borderless || is_game);
            }
            wins.push(o);
        }
        let rules: Vec<Value> = self.rules().iter().enumerate().map(|(i, r)| {
            let zone = r.get("zone").and_then(|v| v.as_str()).unwrap_or("center");
            let bl = r.get("borderless").and_then(|v| v.as_bool()).unwrap_or(false);
            let exe = r.get("exe").and_then(|v| v.as_str()).unwrap_or("");
            let app = if exe.is_empty() { r.get("title").and_then(|v| v.as_str()).unwrap_or("") } else { exe };
            json!({"index": i, "app": app,
                "where": c::zone_choice_label(zone, bl) + if r.get("auto").and_then(|v| v.as_bool()).unwrap_or(false) { " · auto-detected game" } else { "" },
                "zone": zone, "lock_mouse": r.get("lock_mouse").and_then(|v| v.as_bool()).unwrap_or(false),
                "game": zone == "center", "ratio": c::rule_ratio_name(r)})
        }).collect();
        let other = self.other_monitor();
        let pairs = |l: &[(&str, &str)]| l.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>();
        let snap = json!({
            "status": self.status, "status_id": self.status_id,
            "theme": c::get_str(&self.cfg, "theme"), "is_admin": self.is_admin,
            "startup": self.startup_on,
            "monitors": self.monitors.iter().map(|m| json!({"device": m.device, "label": c::monitor_label(&m.device, m.rect, m.primary)})).collect::<Vec<_>>(),
            "monitor": mon.device,
            "mon": [mon.rect.0, mon.rect.1, mon.rect.2, mon.rect.3],
            "work": [mon.work.0, mon.work.1, mon.work.2, mon.work.3],
            "zones": {
                "left": [zones.left.0, zones.left.1, zones.left.2, zones.left.3],
                "center": [zones.center.0, zones.center.1, zones.center.2, zones.center.3],
                "right": [zones.right.0, zones.right.1, zones.right.2, zones.right.3]},
            "presets": c::PRESETS.iter().map(|p| p.0).collect::<Vec<_>>(),
            "preset": c::preset_name_for(&self.cfg, cw, ch),
            "layout": {"height_pct": ga.height_pct, "position": ga.position, "valign": ga.valign,
                "shape": c::get_str(&self.cfg, "monitor_shape"),
                "mon_aspect": c::aspect_name(mon.rect.2, mon.rect.3), "game_aspect": c::aspect_name(cw, ch),
                "new_game_action": c::get_str(&self.cfg, "new_game_action"),
                "new_game_lock": c::get_bool(&self.cfg, "new_game_lock", true)},
            "layout_choices": {"heights": c::HEIGHT_CHOICES, "positions": pairs(c::POSITION_CHOICES),
                "valigns": pairs(c::VALIGN_CHOICES), "new_game": pairs(c::NEW_GAME_CHOICES)},
            "windows": wins, "rules": rules, "ignored": c::str_list(&self.cfg, "ignored"),
            "zone_choices": c::ZONE_CHOICES.iter().filter(|z| z.1 != "other" || other.is_some()).map(|z| z.0).collect::<Vec<_>>(),
            "options": {"game_on_top": self.ontop_on(), "auto_apply": self.auto_on(), "fps_overlay": false,
                "auto_detect_games": c::get_bool(&self.cfg, "auto_detect_games", true),
                "dnd_while_gaming": false, "play_reminder_min": 0, "check_updates": false,
                "other_monitor": c::get_str(&self.cfg, "other_monitor")},
            "hotkeys_failed": self.hk_failed,
            "version": VERSION,
            "layouts": self.layout_names(), "active_layout": c::get_str(&self.cfg, "active_layout"),
            "hotkeys": self.hotkey_list(),
            "play": null,
            "update": {"current": VERSION, "available": "", "notes": "", "state": "", "check": false, "exe": true},
            "setup_needed": false,
            "other": other.as_ref().map(|m| json!({"device": m.device, "label": c::monitor_label(&m.device, m.rect, m.primary),
                "rect": [m.work.0, m.work.1, m.work.2, m.work.3]})),
            "game_shape_override": if self.game_override.is_some() { c::aspect_name(cw, ch) } else { String::new() },
            "reminder_choices": [[0, "Off"]],
        });
        *self.sh.snapshot.lock().unwrap() = (snap.to_string(), now());
    }
}
