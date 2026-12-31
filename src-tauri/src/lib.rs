//! The desktop window. All real work happens in `dewim-core`; this only
//! carries commands in and events out.

mod graphics;
mod memory;
mod placement;
mod t3code;
mod updates;
mod window;

use dewim_core::Json;
use tauri::{Emitter, RunEvent, WindowEvent};

/// Runs a core command on a worker thread. Arguments and results are JSON text.
#[tauri::command]
async fn core_call(cmd: String, args: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        dewim_core::dispatch(&cmd, &Json::parse(&args)?).map(|v| v.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn run() {
    graphics::work_around_nvidia(); // before any thread starts
    memory::collect_garbage_sooner(); // before any thread starts
    if let Some(code) = dewim_core::cli::start() {
        std::process::exit(code);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        // GitPilot's tab: its backend, and what its page uses besides dialogs.
        .plugin(gitpilot_lib::embed::plugin())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(updates::Updates::default())
        .setup(|app| {
            let handle = app.handle().clone();
            dewim_core::set_emitter(move |name, payload| {
                if name == "cli-open" {
                    window::raise(&handle);
                }
                let _ = handle.emit(name, payload.to_string());
            });
            window::open(app)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            core_call,
            t3code::open_t3code,
            updates::update_support,
            updates::update_fetch,
            updates::update_install,
            updates::update_restart,
            updates::update_restart_cancelled,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting Dewim")
        .run(|app, event| match event {
            // The T3 Code window doesn't keep Dewim open on its own.
            RunEvent::WindowEvent { label, event: WindowEvent::Destroyed, .. } if label == "main" => {
                // After an update, "Restart" closes the window the way quitting does.
                if updates::restart_asked(app) {
                    app.restart()
                }
                app.exit(0)
            }
            RunEvent::Exit => dewim_core::shutdown(),
            _ => {}
        });
}
