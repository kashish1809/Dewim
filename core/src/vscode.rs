//! Finds the settings and snippets of VS Code and editors built from it (VSCodium, Code - OSS),
//! so Dewim can offer to import them. Only reads; the frontend decides what to keep.

use crate::{os, Json};
use std::{env, fs, path::{Path, PathBuf}};

/// Name shown to the user, folder under the config folder, extensions folder under home.
const EDITORS: [(&str, &str, &str); 5] = [
    ("VS Code", "Code", ".vscode"),
    ("VS Code Insiders", "Code - Insiders", ".vscode-insiders"),
    ("Code - OSS", "Code - OSS", ".vscode-oss"),
    ("VSCodium", "VSCodium", ".vscode-oss"),
    ("VSCodium Insiders", "VSCodium - Insiders", ".vscodium-insiders"),
];

/// Flatpak builds keep their files apart: app id, config folder, extensions folder.
const FLATPAKS: [(&str, &str, &str, &str); 2] = [
    ("VS Code (Flatpak)", "com.visualstudio.code", "config/Code", "data/vscode/extensions"),
    ("VSCodium (Flatpak)", "com.vscodium.codium", "config/VSCodium", "data/codium/extensions"),
];

/// Settings files are small; anything bigger is not one.
const MAX: u64 = 4 * 1024 * 1024;

/// One editor whose user folder holds settings, keybindings or snippets.
struct Found {
    name: String,
    user: PathBuf,
    extensions: PathBuf,
}

pub fn find() -> Json {
    let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let home = os::home();
    let config = if cfg!(windows) {
        absolute("APPDATA")
    } else if cfg!(target_os = "macos") {
        home.as_ref().map(|h| h.join("Library/Application Support"))
    } else {
        absolute("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")))
    };
    let mut found = Vec::new();
    // A portable VS Code keeps everything beside the program.
    if let Some(portable) = absolute("VSCODE_PORTABLE") {
        found.push(Found { name: "VS Code (portable)".into(), user: portable.join("user-data/User"), extensions: portable.join("extensions") });
    }
    if cfg!(windows) {
        found.extend(["code", "code-insiders", "codium"].iter().filter_map(|name| beside(&os::find(name)?)));
    }
    found.extend(candidates(config.as_deref(), home.as_deref()));
    Json::Arr(found.into_iter().filter_map(read).collect())
}

/// The folder "data" of an editor that was unpacked from a .zip or came from Scoop, which keeps
/// everything there when it is there. `command` is its bin\code.cmd.
fn beside(command: &Path) -> Option<Found> {
    let data = command.parent()?.parent()?.join("data");
    let name = match command.file_stem()?.to_str()? {
        "codium" => "VSCodium (portable)",
        "code-insiders" => "VS Code Insiders (portable)",
        _ => "VS Code (portable)",
    };
    data.is_dir().then(|| Found { name: name.into(), user: data.join("user-data/User"), extensions: data.join("extensions") })
}

fn candidates(config: Option<&Path>, home: Option<&Path>) -> Vec<Found> {
    let mut out = Vec::new();
    for (name, folder, ext) in EDITORS {
        if let (Some(config), Some(home)) = (config, home) {
            out.push(Found { name: name.into(), user: config.join(folder).join("User"), extensions: home.join(ext).join("extensions") });
        }
    }
    if let (false, Some(home)) = (cfg!(any(windows, target_os = "macos")), home) {
        for (name, id, folder, ext) in FLATPAKS {
            let app = home.join(".var/app").join(id);
            out.push(Found { name: name.into(), user: app.join(folder).join("User"), extensions: app.join(ext) });
        }
    }
    out
}

fn read(f: Found) -> Option<Json> {
    let text = |name: &str| -> Option<String> {
        let path = f.user.join(name);
        let meta = fs::metadata(&path).ok()?;
        (meta.is_file() && meta.len() <= MAX).then(|| fs::read_to_string(&path).ok()).flatten()
    };
    let settings = text("settings.json");
    let keybindings = text("keybindings.json");
    let snippets = crate::snippets::list(&f.user.join("snippets"), &["json", "code-snippets"], false);
    if settings.is_none() && keybindings.is_none() && snippets.is_empty() {
        return None;
    }
    Some(obj! {
        "name" => f.name,
        "folder" => os::path_text(&f.user),
        "settings" => settings,
        "keybindings" => keybindings,
        "snippets" => snippets,
        "neovim" => has_extension(&f.extensions, "asvetliukov.vscode-neovim-"),
    })
}

/// Whether an extension is installed. Uninstalled ones stay on disk until VS Code
/// next cleans up, listed in `.obsolete`.
fn has_extension(dir: &Path, prefix: &str) -> bool {
    let obsolete = fs::read_to_string(dir.join(".obsolete")).unwrap_or_default();
    let Ok(entries) = fs::read_dir(dir) else { return false };
    entries.flatten().any(|e| {
        let name = e.file_name().to_string_lossy().into_owned();
        name.to_lowercase().starts_with(prefix) && !obsolete.contains(&format!("\"{name}\""))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_editors_with_settings_or_keybindings() {
        let dir = env::temp_dir().join(format!("dewim-vscode-{}", std::process::id()));
        let (config, home) = (dir.join("config"), dir.join("home"));
        let user = |folder: &str| config.join(folder).join("User");
        fs::create_dir_all(user("Code")).unwrap();
        fs::write(user("Code").join("settings.json"), "{ // mine\n \"editor.fontSize\": 15, }").unwrap();
        fs::create_dir_all(user("VSCodium")).unwrap();
        fs::write(user("VSCodium").join("keybindings.json"), "[]").unwrap();
        fs::create_dir_all(user("Code - OSS")).unwrap(); // a folder with neither file is left out
        fs::create_dir_all(user("Code - Insiders").join("snippets")).unwrap();
        fs::write(user("Code - Insiders").join("snippets/python.json"), "{}").unwrap();
        let ext = home.join(".vscode/extensions");
        fs::create_dir_all(ext.join("asvetliukov.vscode-neovim-1.18.0")).unwrap();
        fs::create_dir_all(home.join(".vscode-oss/extensions/asvetliukov.vscode-neovim-1.0.0")).unwrap();
        fs::write(home.join(".vscode-oss/extensions/.obsolete"), "{\"asvetliukov.vscode-neovim-1.0.0\":true}").unwrap();

        let found: Vec<Json> = candidates(Some(&config), Some(&home)).into_iter().filter_map(read).collect();
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].get("name").as_str(), Some("VS Code"));
        assert!(found[0].get("settings").as_str().unwrap().contains("fontSize"));
        assert!(found[0].get("keybindings").is_null());
        assert_eq!(found[0].get("neovim").as_bool(), Some(true));
        assert_eq!(found[1].get("name").as_str(), Some("VS Code Insiders"));
        assert_eq!(found[1].get("snippets").as_arr().unwrap()[0].get("name").as_str(), Some("python.json"));
        assert_eq!(found[2].get("name").as_str(), Some("VSCodium"));
        assert_eq!(found[2].get("keybindings").as_str(), Some("[]"));
        assert_eq!(found[2].get("neovim").as_bool(), Some(false), "uninstalled extensions don't count");
        assert_eq!(found[2].get("folder").as_str(), Some(&*os::path_text(&user("VSCodium"))));

        // Unpacked from a .zip, with its settings beside it only when it has the folder for them
        let app = dir.join("VSCodium-win32-x64");
        assert!(beside(&app.join("bin/codium.cmd")).is_none());
        fs::create_dir_all(app.join("data/user-data/User/snippets")).unwrap();
        fs::write(app.join("data/user-data/User/snippets/c.json"), "{}").unwrap();
        fs::create_dir_all(app.join("data/extensions/asvetliukov.vscode-neovim-1.18.0")).unwrap();
        let portable = read(beside(&app.join("bin/codium.cmd")).unwrap()).unwrap();
        assert_eq!((portable.get("name").as_str(), portable.get("neovim").as_bool()), (Some("VSCodium (portable)"), Some(true)));
        assert_eq!(portable.get("snippets").as_arr().unwrap().len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
