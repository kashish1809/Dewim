mod nvim;

use serde::Serialize;
use std::fs;

/// Folders hidden from the file tree.
const HIDDEN: &[&str] = &[".git", "node_modules", "target", "__pycache__"];

#[derive(Serialize)]
pub struct Entry {
    name: String,
    path: String,
    is_dir: bool,
}

/// List one directory level: folders first, then files, alphabetically.
#[tauri::command]
fn read_dir(path: String) -> Result<Vec<Entry>, String> {
    let mut entries: Vec<Entry> = fs::read_dir(&path)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if HIDDEN.contains(&name.as_str()) {
                return None;
            }
            let is_dir = e.file_type().ok()?.is_dir();
            Some(Entry {
                name,
                path: e.path().to_string_lossy().into_owned(),
                is_dir,
            })
        })
        .collect();

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

/// Read a text file. Binary files (docx, pdf, images) are refused for now;
/// they get their own viewers in later milestones.
#[tauri::command]
fn read_file(path: String) -> Result<String, String> {
    let bytes = fs::read(&path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes)
        .map_err(|_| "This is a binary file; it can't be opened as text yet.".into())
}

#[tauri::command]
fn write_file(path: String, contents: String) -> Result<(), String> {
    fs::write(&path, contents).map_err(|e| e.to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(nvim::NvimState::default())
        .invoke_handler(tauri::generate_handler![
            read_dir,
            read_file,
            write_file,
            nvim::nvim_start,
            nvim::nvim_input,
            nvim::nvim_resize,
            nvim::nvim_command,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Dewim");
}
