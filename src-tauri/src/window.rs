//! Opens the window where it was last time, and brings it to the front.

use crate::{graphics, placement::{title_bar, Placement, Screen}};
use dewim_core::Json;
use std::{path::PathBuf, sync::mpsc, thread, time::Duration};
use tauri::{App, AppHandle, Manager, WebviewWindow, WebviewWindowBuilder, WindowEvent};

/// How long the window must stay still before its place is saved.
const SETTLED: Duration = Duration::from_millis(300);

pub fn open(app: &App) -> tauri::Result<()> {
    let config = &app.config().app.windows[0];
    let file = file();
    let mut place = file.as_deref().and_then(Placement::load).unwrap_or(Placement {
        width: config.width,
        height: config.height,
        corner: None,
        maximized: false,
    });
    let screens = screens(app.handle());
    place.fit(&screens);
    let mut builder = WebviewWindowBuilder::from_config(app.handle(), config)?
        .inner_size(place.width, place.height)
        .maximized(place.maximized);
    // Wayland neither says where a window is nor lets it choose.
    if let (Some((x, y)), false) = (place.corner, graphics::on_wayland()) {
        let scale = place.screen(&screens).map_or(1.0, |s| s.scale);
        builder = builder.position(x / scale, y / scale);
    }
    #[cfg(windows)]
    {
        // Reading the clipboard, as Paste in a menu does, would ask for permission first.
        builder = like_a_program(builder).enable_clipboard_access();
        // Without a place of its own, all of it between the top and the taskbar: Windows doesn't see to that.
        if place.corner.is_none() {
            builder = builder.prevent_overflow().center();
        }
    }
    let window = builder.build()?;
    #[cfg(windows)]
    let _ = put_back(&window, &place, &screens);
    // One page that never navigates: WebKit needn't keep pages or files cached for going back.
    #[cfg(target_os = "linux")]
    let _ = window.with_webview(|view| {
        use webkit2gtk::{CacheModel, WebContextExt, WebViewExt};
        if let Some(context) = view.inner().context() {
            context.set_cache_model(CacheModel::DocumentViewer);
        }
    });
    if let Some(file) = file {
        remember(window, place, file);
    }
    Ok(())
}

/// Takes from WebView2 what makes it a browser. Without this, F5 and Ctrl+R load the page again,
/// which loses unsaved text, and pages get no drag and drop, because Tauri keeps it for itself.
#[cfg(windows)]
pub fn like_a_program<'a, M: Manager<tauri::Wry>>(builder: WebviewWindowBuilder<'a, tauri::Wry, M>) -> WebviewWindowBuilder<'a, tauri::Wry, M> {
    let builder = builder.browser_accelerator_keys(false).disable_drag_drop_handler();
    // Only in debug builds, for tests/window.mjs: a port at which a driver reaches the pages. Every
    // window needs the same arguments, and these take the place of Tauri's own, the first two.
    #[cfg(debug_assertions)]
    if let Some(port) = std::env::var("DEWIM_TEST_PORT").ok().and_then(|p| p.parse::<u16>().ok()) {
        return builder.additional_browser_args(&format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --autoplay-policy=no-user-gesture-required --remote-debugging-port={port}"
        ));
    }
    builder
}

/// Moves the window to the very pixel where it was. Its builder only takes logical pixels, in
/// which screens of different scales can both have one place, and nothing left of a screen.
#[cfg(windows)]
fn put_back(window: &WebviewWindow, place: &Placement, screens: &[Screen]) -> tauri::Result<()> {
    let (Some((x, y)), Some(screen)) = (place.corner, place.screen(screens)) else { return Ok(()) };
    let corner = tauri::PhysicalPosition::new(x as i32, y as i32);
    if !place.maximized {
        return if window.outer_position()? == corner { Ok(()) } else { window.set_position(corner) };
    }
    let there = window.current_monitor()?.is_some_and(|m| {
        let area = m.work_area().position;
        (f64::from(area.x), f64::from(area.y)) == (screen.x, screen.y)
    });
    if !there {
        window.set_position(corner)?; // this also ends its being maximised
        window.maximize()?;
    }
    Ok(())
}

/// window.json beside settings.json.
fn file() -> Option<PathBuf> {
    let settings = dewim_core::dispatch("settings.path", &Json::Null).ok()?;
    Some(PathBuf::from(settings.as_str()?).with_file_name("window.json"))
}

fn screens(app: &AppHandle) -> Vec<Screen> {
    let monitors = app.available_monitors().unwrap_or_default();
    monitors
        .iter()
        .map(|m| {
            let unit = unit(m.scale_factor());
            let scale = m.scale_factor() / unit;
            // On Windows without the taskbar, and with room for the title bar, which isn't in the window's size.
            let (corner, size, title) = if cfg!(windows) { (m.work_area().position, m.work_area().size, TITLE_BAR * scale) } else { (*m.position(), *m.size(), 0.0) };
            let corner = corner.to_logical::<f64>(unit);
            let size = size.to_logical::<f64>(unit);
            Screen { x: corner.x, y: corner.y, width: size.width, height: size.height - title, scale }
        })
        .collect()
}

/// The height of a title bar on Windows, in logical pixels.
const TITLE_BAR: f64 = 31.0;

/// How many real pixels places are counted in (see placement.rs).
fn unit(scale: f64) -> f64 {
    if cfg!(windows) { 1.0 } else { scale }
}

/// Saves the window's place whenever it has changed.
fn remember(window: WebviewWindow, mut place: Placement, file: PathBuf) {
    let (changed, changes) = mpsc::channel();
    window.on_window_event(move |event| {
        if let WindowEvent::Resized(_) | WindowEvent::Moved(_) = event {
            let _ = changed.send(());
        }
    });
    // Not in the handler: while a window is being maximised, its new size arrives
    // before its new state, and the size to go back to would be lost.
    thread::spawn(move || {
        let asked = (place.width, place.height);
        let mut extra = None;
        let mut quiet = Duration::from_secs(1); // for the window to appear
        loop {
            while changes.recv_timeout(quiet).is_ok() {}
            let before = place.clone();
            if update(&window, &mut place, asked, &mut extra).is_ok() && place != before {
                let _ = place.save(&file); // only a convenience
            }
            quiet = SETTLED;
            if changes.recv().is_err() {
                return; // the window is gone
            }
        }
    });
}

fn update(window: &WebviewWindow, place: &mut Placement, asked: (f64, f64), extra: &mut Option<(f64, f64)>) -> tauri::Result<()> {
    // Windows moves a minimised window far off the screens and makes it tiny.
    if window.is_fullscreen()? || cfg!(windows) && window.is_minimized()? {
        return Ok(());
    }
    place.maximized = window.is_maximized()?;
    if place.maximized {
        return Ok(()); // keep the size to go back to
    }
    let scale = window.scale_factor()?;
    let size = window.inner_size()?.to_logical::<f64>(scale);
    let (width, height) = *extra.get_or_insert_with(|| title_bar(asked, (size.width, size.height)));
    (place.width, place.height) = (size.width - width, size.height - height);
    if !graphics::on_wayland() {
        let corner = window.outer_position()?.to_logical::<f64>(unit(scale));
        place.corner = Some((corner.x, corner.y));
    }
    Ok(())
}

/// Brings the window to the front, after another start handed over its files.
pub fn raise(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
    #[cfg(target_os = "linux")]
    let token = dewim_core::cli::take_token();
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "linux")]
        if let Some(token) = token {
            use_token(&token);
        }
        let _ = window.unminimize();
        let _ = window.set_focus();
    });
}

/// Wayland only lets a window come to the front with a token from the program the
/// user clicked in. Tauri has no way to pass it on, so this gives it to GDK, which
/// uses it for the next request for focus. Call it on the main thread.
#[cfg(target_os = "linux")]
fn use_token(token: &str) {
    use std::ffi::{c_char, c_int, c_void, CString};
    #[link(name = "gdk-3")]
    extern "C" {
        fn gdk_display_get_default() -> *mut c_void;
        fn gdk_wayland_display_get_type() -> usize;
        fn gdk_wayland_display_set_startup_notification_id(display: *mut c_void, id: *const c_char);
    }
    #[link(name = "gobject-2.0")]
    extern "C" {
        fn g_type_check_instance_is_a(instance: *mut c_void, kind: usize) -> c_int;
    }
    let Ok(token) = CString::new(token) else { return };
    // SAFETY: GTK runs on this thread, the display is checked to be a Wayland one,
    // and GDK copies the text.
    unsafe {
        let display = gdk_display_get_default();
        if !display.is_null() && g_type_check_instance_is_a(display, gdk_wayland_display_get_type()) != 0 {
            gdk_wayland_display_set_startup_notification_id(display, token.as_ptr());
        }
    }
}
