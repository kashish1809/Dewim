//! Opens documents in the ONLYOFFICE desktop app, when it is installed.

use crate::{files::base64, Json, Res};
use std::{
    env, fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

const NAMES: &[&str] = &["onlyoffice-desktopeditors", "desktopeditors", "org.onlyoffice.desktopeditors"];
const MISSING: &str = "ONLYOFFICE isn't installed. Install it with: paru -S onlyoffice-bin";

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "status" => Ok(obj! { "installed" => program(&search_path()).is_some(), "icon" => icon(&data_dirs()) }),
        "open" => {
            let program = program(&search_path()).ok_or(MISSING)?;
            launch(&program, a.get("path").as_str())
        }
        _ => Err(format!("unknown command onlyoffice.{cmd}")),
    }
}

fn data_dirs() -> Vec<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut dirs = vec![home.join(".local/share"), home.join(".local/share/flatpak/exports/share")];
    dirs.extend(["/usr/share", "/usr/local/share", "/var/lib/flatpak/exports/share"].map(PathBuf::from));
    dirs
}

fn search_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = env::var_os("PATH").map(|p| env::split_paths(&p).collect()).unwrap_or_default();
    // Flatpak's launchers are often missing from PATH.
    dirs.push("/var/lib/flatpak/exports/bin".into());
    if let Some(home) = env::var_os("HOME") {
        dirs.push(Path::new(&home).join(".local/share/flatpak/exports/bin"));
    }
    dirs
}

fn program(dirs: &[PathBuf]) -> Option<PathBuf> {
    NAMES.iter().flat_map(|n| dirs.iter().map(move |d| d.join(n))).find(|p| p.is_file())
}

/// The installed app's own icon as a data: URL, so Dewim ships no logo.
fn icon(dirs: &[PathBuf]) -> Option<String> {
    for dir in dirs {
        for size in ["48x48", "64x64", "128x128", "256x256", "32x32"] {
            for name in NAMES {
                let file = dir.join(format!("icons/hicolor/{size}/apps/{name}.png"));
                if let Ok(data) = fs::read(file) {
                    return Some(format!("data:image/png;base64,{}", base64(&data)));
                }
            }
        }
    }
    None
}

/// Start the app on its own, so it stays open when Dewim closes.
fn launch(program: &Path, path: Option<&str>) -> Res {
    let mut cmd = Command::new(program);
    if let Some(path) = path {
        // An absolute path can't be mistaken for an option.
        cmd.arg(fs::canonicalize(path).map_err(|e| e.to_string())?);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("Couldn't start ONLYOFFICE: {e}"))?;
    thread::spawn(move || child.wait());
    Ok(Json::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::unix::fs::PermissionsExt, time::Duration};

    #[test]
    fn finds_and_starts_the_app() {
        let dir = env::temp_dir().join(format!("dewim-oo-{}", std::process::id()));
        let icons = dir.join("icons/hicolor/64x64/apps");
        fs::create_dir_all(&icons).unwrap();
        assert!(program(&[dir.clone()]).is_none() && icon(&[dir.clone()]).is_none());

        fs::write(icons.join("onlyoffice-desktopeditors.png"), "foo").unwrap();
        assert_eq!(icon(&[dir.clone()]).unwrap(), "data:image/png;base64,Zm9v");

        let app = dir.join("desktopeditors");
        fs::write(&app, format!("#!/bin/sh\nprintf %s \"$1\" > '{}/got'\n", dir.display())).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        let doc = dir.join("-my file.docx");
        fs::write(&doc, "").unwrap();
        launch(&program(&[dir.clone()]).unwrap(), doc.to_str()).unwrap();
        for _ in 0..50 {
            if fs::read_to_string(dir.join("got")).is_ok_and(|s| !s.is_empty()) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(dir.join("got")).unwrap(), fs::canonicalize(&doc).unwrap().to_str().unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }
}
