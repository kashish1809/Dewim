//! The desktop window. All real work happens in `dewim-core`; this only
//! carries commands in and events out.

mod graphics;
mod placement;
mod window;

use dewim_core::Json;
use tauri::Emitter;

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
    if let Some(code) = dewim_core::cli::start() {
        std::process::exit(code);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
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
        .invoke_handler(tauri::generate_handler![core_call])
        .build(tauri::generate_context!())
        .expect("error while starting Dewim")
        .run(|_app, event| {
            if let tauri::RunEvent::Exit = event {
                dewim_core::shutdown();
            }
        });
}
