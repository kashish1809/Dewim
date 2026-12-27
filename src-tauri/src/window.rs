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
    place.fit(&screens(app.handle()));
    let mut builder = WebviewWindowBuilder::from_config(app.handle(), config)?
        .inner_size(place.width, place.height)
        .maximized(place.maximized);
    // Wayland neither says where a window is nor lets it choose.
    if let (Some((x, y)), false) = (place.corner, graphics::on_wayland()) {
        builder = builder.position(x, y);
    }
    let window = builder.build()?;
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
            let corner = m.position().to_logical::<f64>(m.scale_factor());
            let size = m.size().to_logical::<f64>(m.scale_factor());
            Screen { x: corner.x, y: corner.y, width: size.width, height: size.height }
        })
        .collect()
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
    if window.is_fullscreen()? {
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
        let corner = window.outer_position()?.to_logical::<f64>(scale);
        place.corner = Some((corner.x, corner.y));
    }
    Ok(())
}

/// Brings the window to the front, after another start handed over its files.
pub fn raise(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else { return };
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
