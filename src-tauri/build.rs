fn main() {
    // Listing the commands makes Tauri check capabilities/default.json before
    // running them, so only the main window's own pages may call the backend.
    let manifest = tauri_build::AppManifest::new().commands(&["core_call", "open_t3code"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to run tauri-build");
}
