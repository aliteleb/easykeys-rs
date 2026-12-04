//! The window and the tray icon. EasyKeys lives in the tray; the window (and
//! its WebView2) exists only while it's open, so idle memory stays small.
//!
//! Opening is fast the same way MDViewerByAli is: the native window appears at
//! once with a plain dark background, the page is built just after, and it is
//! revealed when it says it's ready.

use crate::app::app;
use crate::engine::engine;
use crate::events::Event as EngineEvent;
use serde_json::{Value, json};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowBuilder};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebView, WebViewBuilder};

const PAGE: &str = include_str!("../assets/ui/index.html");
const BG: (u8, u8, u8) = (0x12, 0x12, 0x12);

#[derive(Debug)]
pub enum UserEvent {
    Show,
    BuildPage,
    RevealPage,
    Ipc(String),
    Engine(EngineEvent),
    Menu(String),
    TrayClick,
}

struct Ui {
    proxy: EventLoopProxy<UserEvent>,
    window: Option<Window>,
    webview: Option<WebView>,
    web_context: WebContext,
    revealed: bool,
    tray: Option<TrayIcon>,
    pause_item: Option<CheckMenuItem>,
}

pub fn run(start_hidden: bool) -> ! {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    {
        let p = proxy.clone();
        crate::events::set_sink(move |e| {
            let _ = p.send_event(UserEvent::Engine(e));
        });
        let p = proxy.clone();
        crate::single_instance::listen(move || {
            let _ = p.send_event(UserEvent::Show);
        });
        let p = proxy.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            let _ = p.send_event(UserEvent::Menu(e.id.0.clone()));
        })));
        let p = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                let _ = p.send_event(UserEvent::TrayClick);
            }
        }));
    }

    let data_dir = crate::data::data_path().with_file_name("WebView2");
    let mut ui = Ui {
        proxy,
        window: None,
        webview: None,
        web_context: WebContext::new(Some(data_dir)),
        revealed: false,
        tray: None,
        pause_item: None,
    };

    event_loop.run(move |event, target, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                ui.build_tray();
                if !start_hidden {
                    ui.show(target);
                }
            }
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => ui.close(),
                WindowEvent::Resized(_) => ui.fit(),
                _ => {}
            },
            Event::RedrawRequested(_) if !ui.revealed => ui.paint_splash(),
            Event::UserEvent(e) => match e {
                UserEvent::Show | UserEvent::TrayClick => ui.show(target),
                UserEvent::BuildPage => ui.build_page(),
                UserEvent::RevealPage => ui.reveal(),
                UserEvent::Ipc(raw) => ui.on_ipc(&raw),
                UserEvent::Engine(ev) => ui.on_engine(ev),
                UserEvent::Menu(id) => match id.as_str() {
                    "open" => ui.show(target),
                    "pause" => engine().set_paused(!engine().is_paused()),
                    "quit" => {
                        ui.close();
                        ui.tray = None;
                        engine().set_paused(true);
                        *flow = ControlFlow::Exit;
                    }
                    _ => {}
                },
            },
            _ => {}
        }
    })
}

impl Ui {
    fn build_tray(&mut self) {
        let menu = Menu::new();
        let open = MenuItem::with_id("open", "Open Easy Keys", true, None);
        let pause = CheckMenuItem::with_id("pause", "Pause (Insert)", true, engine().is_paused(), None);
        let quit = MenuItem::with_id("quit", "Exit", true, None);
        let _ = menu.append_items(&[&open, &pause, &PredefinedMenuItem::separator(), &quit]);
        let icon = tray_icon::Icon::from_resource(1, None).ok();
        let mut b = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip(self.tooltip());
        if let Some(icon) = icon {
            b = b.with_icon(icon);
        }
        match b.build() {
            Ok(t) => self.tray = Some(t),
            Err(e) => crate::log::warn(&format!("tray icon failed: {e}")),
        }
        self.pause_item = Some(pause);
    }

    fn tooltip(&self) -> String {
        let state = if engine().is_paused() { " (paused)" } else { "" };
        format!("Easy Keys - [{}]{state}", engine().active_profile())
    }

    fn show(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        if let Some(w) = &self.window {
            w.set_visible(true);
            w.set_minimized(false);
            w.set_focus();
            return;
        }
        let window = WindowBuilder::new()
            .with_title("Easy Keys")
            .with_inner_size(LogicalSize::new(1040.0, 680.0))
            .with_min_inner_size(LogicalSize::new(760.0, 520.0))
            .with_visible(false)
            .build(target)
            .expect("window");
        set_dark_titlebar(&window);
        window.set_visible(true);
        self.window = Some(window);
        self.revealed = false;
        self.paint_splash();
        // Build the page on the next turn of the loop, so the window paints first.
        let p = self.proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(15));
            let _ = p.send_event(UserEvent::BuildPage);
            std::thread::sleep(std::time::Duration::from_millis(3000));
            let _ = p.send_event(UserEvent::RevealPage); // safety net
        });
    }

    fn build_page(&mut self) {
        let Some(window) = &self.window else { return };
        if self.webview.is_some() {
            return;
        }
        let p = self.proxy.clone();
        let built = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                size: wry::dpi::PhysicalSize::new(1, 1).into(),
            })
            .with_background_color((BG.0, BG.1, BG.2, 255))
            .with_html(PAGE)
            .with_devtools(cfg!(debug_assertions))
            .with_ipc_handler(move |req| {
                let _ = p.send_event(UserEvent::Ipc(req.body().to_string()));
            })
            .build_as_child(window);
        match built {
            Ok(wv) => self.webview = Some(wv),
            Err(e) => crate::log::warn(&format!("WebView2 failed: {e}")),
        }
    }

    fn reveal(&mut self) {
        if self.revealed || self.webview.is_none() {
            return;
        }
        self.revealed = true;
        self.fit();
        if let Some(wv) = &self.webview {
            let _ = wv.focus();
        }
    }

    fn fit(&self) {
        if !self.revealed {
            self.paint_splash();
            return;
        }
        if let (Some(w), Some(wv)) = (&self.window, &self.webview) {
            let size = w.inner_size();
            let _ = wv.set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(0, 0).into(),
                size: wry::dpi::PhysicalSize::new(size.width, size.height).into(),
            });
        }
    }

    /// Closing the window frees it and its WebView2; EasyKeys stays in the tray.
    fn close(&mut self) {
        self.webview = None;
        self.window = None;
        self.revealed = false;
    }

    fn paint_splash(&self) {
        if let Some(w) = &self.window {
            paint_background(w.hwnd() as isize);
        }
    }

    fn push_state(&self) {
        if let Some(wv) = &self.webview {
            let status = app().status();
            let _ = wv.evaluate_script(&format!("window.ek && ek.update({status})"));
        }
    }

    fn on_ipc(&mut self, raw: &str) {
        let Ok(msg) = serde_json::from_str::<Value>(raw) else { return };
        match msg["cmd"].as_str() {
            Some("ready") => {
                self.push_state();
                self.reveal();
            }
            Some("pause") => engine().set_paused(msg["value"].as_bool().unwrap_or(false)),
            Some("pin") => {
                let name = msg["name"].as_str().map(str::to_string);
                app().pin(name);
                self.push_state();
            }
            _ => {}
        }
    }

    fn on_engine(&mut self, ev: EngineEvent) {
        if let EngineEvent::Paused(p) = ev
            && let Some(item) = &self.pause_item
        {
            item.set_checked(p);
        }
        if let EngineEvent::MicMuted(m) = &ev
            && let Some(wv) = &self.webview
        {
            let _ = wv.evaluate_script(&format!("window.ek && ek.toast({})", json!(if *m { "Microphone muted" } else { "Microphone on" })));
        }
        if let Some(t) = &self.tray {
            let _ = t.set_tooltip(Some(self.tooltip()));
        }
        self.push_state();
    }
}

fn set_dark_titlebar(window: &Window) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let dark: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(window.hwnd() as _),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const i32 as _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

fn paint_background(hwnd: isize) {
    use windows::Win32::Foundation::{COLORREF, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC, ValidateRect};
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    let hwnd = HWND(hwnd as _);
    unsafe {
        let mut rect = RECT::default();
        if GetClientRect(hwnd, &mut rect).is_err() {
            return;
        }
        let hdc = GetDC(Some(hwnd));
        let brush = CreateSolidBrush(COLORREF((BG.2 as u32) << 16 | (BG.1 as u32) << 8 | BG.0 as u32));
        FillRect(hdc, &rect, brush);
        let _ = DeleteObject(brush.into());
        ReleaseDC(Some(hwnd), hdc);
        let _ = ValidateRect(Some(hwnd), None);
    }
}
