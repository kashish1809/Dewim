//! The window that shows T3 Code. Its label is in no capability, so its page
//! can't call Dewim's backend.

use tauri::{webview::NewWindowResponse, AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder};

const LABEL: &str = "t3code";

#[tauri::command]
pub async fn open_t3code(app: AppHandle, url: Url) -> Result<(), String> {
    if !is_local(&url) {
        return Err("T3 Code's address must be on this computer.".into());
    }
    // It stays signed in and lists every project, so an open window only needs to come forward.
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.unminimize();
        return window.set_focus().map_err(|e| e.to_string());
    }
    let port = url.port();
    let builder = WebviewWindowBuilder::new(&app, LABEL, WebviewUrl::External(url));
    #[cfg(windows)]
    let builder = crate::window::like_a_program(builder);
    builder
        .title("T3 Code")
        .inner_size(1100.0, 800.0)
        // Its own pages stay here; everything else opens in the browser.
        .on_navigation(move |to| {
            let stays = is_local(to) && to.port() == port || matches!(to.scheme(), "about" | "blob" | "data");
            if !stays {
                open_in_browser(to);
            }
            stays
        })
        .on_new_window(|to, _| {
            open_in_browser(&to);
            NewWindowResponse::Deny
        })
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn is_local(url: &Url) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
}

fn open_in_browser(url: &Url) {
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }
    #[cfg(windows)]
    let _ = tauri_plugin_opener::open_url(url.as_str(), None::<&str>);
    #[cfg(not(windows))]
    {
        use std::process::{Command, Stdio};
        let mut cmd = Command::new("xdg-open");
        cmd.arg(url.as_str()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            std::thread::spawn(move || child.wait());
        }
    }
}
