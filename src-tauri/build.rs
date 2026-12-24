fn main() {
    // Listing the command makes Tauri check capabilities/default.json before
    // running it, so only the main window's own pages may call the backend.
    let manifest = tauri_build::AppManifest::new().commands(&["core_call"]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to run tauri-build");
}
