//! A tiny local web server for the interface (the same page G9 Splitter 2 uses). Only listens
//! on 127.0.0.1 and every call needs a secret token.
use crate::applog::error_log;
use crate::engine::{Msg, Shared};
use crate::w32;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const INDEX: &str = include_str!("../../G9-Splitter-2/web/index.html");
const APP_JS: &str = include_str!("../../G9-Splitter-2/web/app.js");
const STYLE: &str = include_str!("../../G9-Splitter-2/web/style.css");
const LOGO: &[u8] = include_bytes!("../../G9-Splitter-2/g9_splitter.png");
const FAVICON: &[u8] = include_bytes!("../../G9-Splitter-2/g9_splitter.ico");

/// Hides the parts of the page that G9 Splitter 3 doesn't do yet.
const LATER_CSS: &str = "<style id=\"g9-3\">\
label:has(#opt-fps),label:has(#opt-dnd),label:has(#opt-remind),.update-row>label,#check-updates,\
.extra-settings>h3:nth-of-type(3),.extra-settings>div:has(#run-setup),.mute-btn,.vol-pop,#playtime,#update-pill,\
.hk-row:has([data-hk=\"fps\"]){display:none!important}</style>";

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap()
}

fn reply(req: Request, code: u16, body: Vec<u8>, ctype: &str, cache: &str) {
    let resp = Response::from_data(body).with_status_code(code)
        .with_header(header("Content-Type", ctype)).with_header(header("Cache-Control", cache));
    let _ = req.respond(resp);
}

fn query(url: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    if let Some(q) = url.split_once('?').map(|x| x.1) {
        for kv in q.split('&') {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            out.insert(k.to_string(), v.replace("%2D", "-").replace("%5F", "_"));
        }
    }
    out
}

struct Pictures {
    icons: HashMap<String, Option<Vec<u8>>>,
    thumbs: HashMap<w32::Hwnd, (Instant, Option<Vec<u8>>)>,
}

/// Start the server; returns the page address.
pub fn start(sh: Arc<Shared>, token: String) -> String {
    let server = Arc::new(Server::http("127.0.0.1:0").expect("local web server"));
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(0);
    let index = INDEX.replacen("</head>", &format!("{LATER_CSS}</head>"), 1);
    let pics = Arc::new(Mutex::new(Pictures { icons: HashMap::new(), thumbs: HashMap::new() }));
    for n in 0..3 {
        let (server, sh, token, index, pics) = (server.clone(), sh.clone(), token.clone(), index.clone(), pics.clone());
        std::thread::Builder::new().name(format!("g9-web-{n}")).spawn(move || {
            for req in server.incoming_requests() {
                if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(req, &sh, &token, &index, &pics))).is_err() {
                    error_log("problem answering the interface");
                }
            }
        }).ok();
    }
    format!("http://127.0.0.1:{port}/?t={token}")
}

fn authed(req: &Request, token: &str) -> bool {
    req.headers().iter().any(|h| h.field.equiv("X-Token") && h.value.as_str() == token)
}

fn handle(mut req: Request, sh: &Arc<Shared>, token: &str, index: &str, pics: &Arc<Mutex<Pictures>>) {
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("/").to_string();
    match (req.method(), path.as_str()) {
        (Method::Get, "/") | (Method::Get, "/index.html") => reply(req, 200, index.as_bytes().to_vec(), "text/html; charset=utf-8", "no-store"),
        (Method::Get, "/app.js") => reply(req, 200, APP_JS.as_bytes().to_vec(), "application/javascript; charset=utf-8", "no-store"),
        (Method::Get, "/style.css") => reply(req, 200, STYLE.as_bytes().to_vec(), "text/css; charset=utf-8", "no-store"),
        (Method::Get, "/logo.png") => reply(req, 200, LOGO.to_vec(), "image/png", "max-age=3600"),
        (Method::Get, "/favicon.ico") => reply(req, 200, FAVICON.to_vec(), "image/x-icon", "max-age=3600"),
        (Method::Get, "/api/icon") | (Method::Get, "/api/thumb") => {
            let q = query(&url);
            if q.get("t").map(|t| t.as_str()) != Some(token) {
                return reply(req, 403, b"token".to_vec(), "text/plain", "no-store");
            }
            let hwnd: w32::Hwnd = q.get("h").and_then(|h| h.parse().ok()).unwrap_or(0);
            if !w32::is_window(hwnd) {
                return reply(req, 404, b"gone".to_vec(), "text/plain", "no-store");
            }
            let png = if path == "/api/icon" { icon(hwnd, pics) } else { thumb(hwnd, sh, pics) };
            match png {
                Some(p) => reply(req, 200, p, "image/png", if path == "/api/icon" { "max-age=900" } else { "no-store" }),
                None => reply(req, 204, vec![], "image/png", "no-store"),
            }
        }
        (Method::Get, "/api/state") => {
            if !authed(&req, token) {
                return reply(req, 403, br#"{"error":"token"}"#.to_vec(), "application/json", "no-store");
            }
            let s = sh.get_snapshot();
            reply(req, 200, s.into_bytes(), "application/json", "no-store")
        }
        (Method::Post, p) => {
            if !authed(&req, token) {
                return reply(req, 403, br#"{"error":"token"}"#.to_vec(), "application/json", "no-store");
            }
            let mut body = String::new();
            let _ = req.as_reader().take(1 << 20).read_to_string(&mut body);
            if p == "/api/action" {
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                let action = v.get("action").and_then(|a| a.as_str()).unwrap_or("").to_string();
                let args = v.get("args").cloned().unwrap_or(Value::Object(Default::default()));
                let (tx, rx) = std::sync::mpsc::channel();
                let _ = sh.tx.send(Msg::Api { action, args, reply: tx });
                let out = rx.recv_timeout(Duration::from_secs(6)).unwrap_or_else(|_| r#"{"ok":false,"error":"busy"}"#.into());
                reply(req, 200, out.into_bytes(), "application/json", "no-store")
            } else {
                reply(req, 200, b"{}".to_vec(), "application/json", "no-store")
            }
        }
        _ => reply(req, 404, b"not found".to_vec(), "text/plain", "no-store"),
    }
}

fn icon(hwnd: w32::Hwnd, pics: &Arc<Mutex<Pictures>>) -> Option<Vec<u8>> {
    let path = w32::exe_path(w32::window_pid(hwnd));
    let low = path.to_lowercase();
    let key = if !path.is_empty() && !low.ends_with("applicationframehost.exe") && !low.ends_with("explorer.exe") {
        low
    } else {
        format!("hwnd:{hwnd}")
    };
    if let Some(p) = pics.lock().unwrap().icons.get(&key) {
        return p.clone();
    }
    let png = w32::window_icon_png(hwnd, &path);
    let mut g = pics.lock().unwrap();
    if g.icons.len() > 300 {
        g.icons.clear();
    }
    g.icons.insert(key, png.clone());
    png
}

/// A preview of a window (never of the game: asking it to draw itself could make it stutter).
fn thumb(hwnd: w32::Hwnd, sh: &Arc<Shared>, pics: &Arc<Mutex<Pictures>>) -> Option<Vec<u8>> {
    if sh.no_thumb.lock().unwrap().contains(&hwnd) {
        return None;
    }
    if let Some((t, p)) = pics.lock().unwrap().thumbs.get(&hwnd) {
        if t.elapsed() < Duration::from_millis(2500) {
            return p.clone();
        }
    }
    let png = w32::window_thumb_png(hwnd, 400);
    let mut g = pics.lock().unwrap();
    if g.thumbs.len() > 80 {
        g.thumbs.clear();
    }
    g.thumbs.insert(hwnd, (Instant::now(), png.clone()));
    png
}
