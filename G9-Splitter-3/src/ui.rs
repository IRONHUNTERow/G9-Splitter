//! The tray icon and the interface window. The window (Edge WebView2) only exists while it's
//! open: closing it frees its memory, the app keeps running in the tray.
use crate::applog::error_log;
use crate::engine::{Msg, Shared, TrayItem, UiEvent};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::platform::windows::{IconExtWindows, WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebView, WebViewBuilder};

pub enum Ipc {
    Minimize,
    ToggleMax,
    Close,
    Drag,
}

/// The page runs in our own window: these stand in for the window buttons it expects.
const INIT_JS: &str = r#"
(function () {
  const send = (m) => { try { window.ipc.postMessage(m); } catch (e) {} return Promise.resolve(true); };
  window.pywebview = { api: {
    minimize: () => send("min"), toggle_max: () => send("max"), close: () => send("close"),
    restart_engine: () => Promise.resolve(true), allow_fg: () => Promise.resolve(true),
  } };
  document.addEventListener("mousedown", (e) => {
    if (e.button === 0 && e.detail < 2 && e.target.closest && e.target.closest(".pywebview-drag-region")) send("drag");
  }, true);
})();
"#;

pub fn new_event_loop() -> EventLoop<UiEvent> {
    EventLoopBuilder::<UiEvent>::with_user_event().build()
}

fn make_item(it: &TrayItem) -> Box<dyn IsMenuItem> {
    match it {
        TrayItem::Item { id, label, checked: Some(c), enabled } => {
            Box::new(CheckMenuItem::with_id(id.as_str(), label, *enabled, *c, None))
        }
        TrayItem::Item { id, label, checked: None, enabled } => Box::new(MenuItem::with_id(id.as_str(), label, *enabled, None)),
        TrayItem::Sep => Box::new(PredefinedMenuItem::separator()),
        TrayItem::Sub { label, items } => {
            let s = Submenu::new(label, true);
            for i in items {
                let _ = s.append(make_item(i).as_ref());
            }
            Box::new(s)
        }
    }
}

fn build_menu(items: &[TrayItem]) -> Menu {
    let m = Menu::new();
    for i in items {
        let _ = m.append(make_item(i).as_ref());
    }
    m
}

struct Ui {
    sh: Arc<Shared>,
    url: String,
    tray: Option<TrayIcon>,
    pending_menu: Option<Vec<TrayItem>>,
    win: Option<(Window, WebView)>,
    ctx: WebContext,
}

impl Ui {
    fn open(&mut self, target: &tao::event_loop::EventLoopWindowTarget<UiEvent>) {
        if let Some((w, _)) = &self.win {
            w.set_visible(true);
            w.set_minimized(false);
            w.set_focus();
            return;
        }
        let icon = tao::window::Icon::from_resource(1, None).ok();
        let window = match WindowBuilder::new()
            .with_title("G9 Splitter")
            .with_inner_size(LogicalSize::new(1300.0, 940.0))
            .with_min_inner_size(LogicalSize::new(1080.0, 760.0))
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_drag_and_drop(false)
            .with_window_icon(icon)
            .with_background_color((11, 12, 16, 255))
            .build(target)
        {
            Ok(w) => w,
            Err(e) => return error_log(&format!("couldn't open the window: {e}")),
        };
        let proxy = self.sh.proxy.lock().unwrap().clone();
        let built = WebViewBuilder::new_with_web_context(&mut self.ctx)
            .with_url(&self.url)
            .with_initialization_script(INIT_JS)
            .with_background_color((11, 12, 16, 255))
            .with_devtools(false)
            .with_ipc_handler(move |req| {
                let ipc = match req.body().as_str() {
                    "min" => Ipc::Minimize,
                    "max" => Ipc::ToggleMax,
                    "close" => Ipc::Close,
                    "drag" => Ipc::Drag,
                    _ => return,
                };
                if let Some(p) = &proxy {
                    let _ = p.send_event(UiEvent::Ipc(ipc));
                }
            })
            .build(&window);
        match built {
            Ok(wv) => {
                self.sh.ui_hwnd.store(window.hwnd(), Ordering::SeqCst);
                window.set_focus();
                self.win = Some((window, wv));
                let _ = self.sh.tx.send(Msg::UiOpened);
            }
            Err(e) => {
                error_log(&format!("couldn't start Edge WebView2: {e}"));
                crate::w32::message_box(
                    "G9 Splitter 3 needs Microsoft Edge WebView2 for its window (it comes with Windows 11).\n\n\
                     Get it from https://go.microsoft.com/fwlink/p/?LinkId=2124703 - the app keeps working in the tray meanwhile.",
                    "G9 Splitter 3", 0x30);
            }
        }
    }

    fn close(&mut self) {
        if self.win.take().is_some() {
            self.sh.ui_hwnd.store(0, Ordering::SeqCst);
            let _ = self.sh.tx.send(Msg::UiClosed);
        }
    }

    fn set_menu(&mut self, items: Vec<TrayItem>) {
        match &self.tray {
            Some(t) => t.set_menu(Some(Box::new(build_menu(&items)))),
            None => self.pending_menu = Some(items),
        }
    }

    fn make_tray(&mut self) {
        let icon = tray_icon::Icon::from_resource(1, None).ok();
        let mut b = TrayIconBuilder::new().with_tooltip("G9 Splitter 3").with_menu_on_left_click(false);
        if let Some(i) = icon {
            b = b.with_icon(i);
        }
        if let Some(items) = self.pending_menu.take() {
            b = b.with_menu(Box::new(build_menu(&items)));
        }
        match b.build() {
            Ok(t) => self.tray = Some(t),
            Err(e) => error_log(&format!("couldn't add the tray icon: {e}")),
        }
    }
}

pub fn run(event_loop: EventLoop<UiEvent>, sh: Arc<Shared>, url: String, open_now: bool) -> ! {
    let p = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UiEvent::TrayIcon(e));
    }));
    let p = std::sync::Mutex::new(event_loop.create_proxy());
    MenuEvent::set_event_handler(Some(Arc::new(move |e| {
        let _ = p.lock().unwrap().send_event(UiEvent::Menu(e));
    })));
    let data = std::env::var("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("G9Splitter3").join("webview")).ok();
    let mut ui = Ui { sh, url, tray: None, pending_menu: None, win: None, ctx: WebContext::new(data) };
    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                ui.make_tray();
                if open_now || ui.tray.is_none() {
                    ui.open(target);
                }
            }
            Event::UserEvent(UiEvent::Open) => ui.open(target),
            Event::UserEvent(UiEvent::TrayMenu(items)) => ui.set_menu(items),
            Event::UserEvent(UiEvent::TrayIcon(TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. })) => {
                ui.open(target)
            }
            Event::UserEvent(UiEvent::TrayIcon(_)) => {}
            Event::UserEvent(UiEvent::Menu(e)) => {
                let id = e.id().0.clone();
                if id == "open" {
                    ui.open(target);
                } else if id != "none" {
                    let _ = ui.sh.tx.send(Msg::Tray(id));
                }
            }
            Event::UserEvent(UiEvent::Ipc(i)) => {
                if let Some((w, _)) = &ui.win {
                    match i {
                        Ipc::Minimize => w.set_minimized(true),
                        Ipc::ToggleMax => w.set_maximized(!w.is_maximized()),
                        Ipc::Drag => {
                            let _ = w.drag_window();
                        }
                        Ipc::Close => ui.close(),
                    }
                }
            }
            Event::UserEvent(UiEvent::Exit) => {
                ui.close();
                ui.tray = None;
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => ui.close(),
            _ => {}
        }
    })
}
