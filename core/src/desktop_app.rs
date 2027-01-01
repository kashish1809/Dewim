//! Finds other desktop programs and their icons, and starts them.

use crate::os::{self, Start};
use crate::files::base64;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::Duration,
};

/// Where icons live below a data directory, best size for a button first.
const ICONS: &[(&str, &str)] = &[
    ("icons/hicolor/48x48/apps", "png"),
    ("icons/hicolor/64x64/apps", "png"),
    ("icons/hicolor/128x128/apps", "png"),
    ("icons/hicolor/256x256/apps", "png"),
    ("icons/hicolor/scalable/apps", "svg"),
    ("icons/hicolor/512x512/apps", "png"),
    ("icons/hicolor/32x32/apps", "png"),
    ("pixmaps", "png"),
    ("pixmaps", "svg"),
];

fn home(path: &str) -> Option<PathBuf> {
    os::home().map(|h| h.join(path))
}

fn data_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        return vec![]; // there a program's icon is inside it
    }
    let mut dirs: Vec<_> = [".local/share", ".local/share/flatpak/exports/share"].iter().filter_map(|p| home(p)).collect();
    dirs.extend(env::var_os("XDG_DATA_DIRS").iter().flat_map(env::split_paths));
    dirs.extend(["/usr/share", "/usr/local/share", "/var/lib/flatpak/exports/share"].map(PathBuf::from));
    dirs
}

/// PATH, and places that are often missing from it when Dewim is started from the desktop.
fn search_path() -> Vec<PathBuf> {
    let mut dirs = os::search_path();
    if cfg!(windows) {
        return dirs;
    }
    dirs.push("/var/lib/flatpak/exports/bin".into());
    dirs.extend(home(".local/share/flatpak/exports/bin"));
    dirs
}

/// The first of these programs that is installed.
pub fn find(names: &[&str]) -> Option<PathBuf> {
    let found = find_in(names, &search_path());
    #[cfg(windows)]
    let found = found.or_else(|| names.iter().find_map(|n| installed(n)));
    found
}

/// Programs that aren't in PATH on Windows: their name on Linux, and where their installer puts
/// them. The last part may be only the start of a name, as T3 Code has its version's kind in it.
#[cfg(windows)]
const PLACES: &[(&str, &str, &str, &str)] = &[
    ("desktopeditors", "ProgramFiles", "ONLYOFFICE/DesktopEditors", "DesktopEditors.exe"),
    // The one that ends in .com waits for its work to be done, and says what went wrong.
    ("soffice", "ProgramFiles", "LibreOffice/program", "soffice.com"),
    ("t3code", "LOCALAPPDATA", "Programs/t3code", "T3 Code"),
    ("nvim", "ProgramFiles", "Neovim/bin", "nvim.exe"),
    ("pandoc", "LOCALAPPDATA", "Pandoc", "pandoc.exe"),
    ("pandoc", "ProgramFiles", "Pandoc", "pandoc.exe"),
];

#[cfg(windows)]
fn installed(name: &str) -> Option<PathBuf> {
    PLACES.iter().filter(|p| p.0 == name).find_map(|(_, variable, folder, start)| {
        let base = env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute())?;
        let mut files: Vec<PathBuf> = fs::read_dir(base.join(folder)).ok()?.flatten().map(|e| e.path()).collect();
        files.sort();
        files.into_iter().find(|f| {
            let name = f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            name.starts_with(&start.to_lowercase()) && (name.ends_with(".exe") || name.ends_with(".com")) && os::is_program(f)
        })
    })
}

/// The installed app's own icon as a data: URL, so Dewim ships no logos.
pub fn icon(names: &[&str]) -> Option<String> {
    icon_in(names, &data_dirs())
}

/// A PNG or SVG file as a data: URL.
pub fn image(path: &Path) -> Option<String> {
    let kind = if path.extension()? == "svg" { "svg+xml" } else { "png" };
    Some(format!("data:image/{kind};base64,{}", base64(&fs::read(path).ok()?)))
}

fn find_in(names: &[&str], dirs: &[PathBuf]) -> Option<PathBuf> {
    names.iter().find_map(|n| os::find_in(n, dirs))
}

fn icon_in(names: &[&str], dirs: &[PathBuf]) -> Option<String> {
    for dir in dirs {
        for (place, kind) in ICONS {
            for name in names {
                if let Some(url) = image(&dir.join(format!("{place}/{name}.{kind}"))) {
                    return Some(url);
                }
            }
        }
    }
    None
}

/// A path as other programs write it. Some on Windows, such as its Explorer, take a / for an option.
pub(crate) fn native(path: &Path) -> PathBuf {
    if cfg!(windows) { path.to_string_lossy().replace('/', r"\").into() } else { path.to_owned() }
}

/// Show a folder in the system's file manager.
pub fn open_folder(path: &Path) -> Result<(), String> {
    if !cfg!(windows) {
        let open = find(&["xdg-open"]).ok_or("xdg-open isn't installed. Install it with: sudo pacman -S --needed xdg-utils")?;
        return launch(&open, "xdg-open", path.to_str());
    }
    let path = os::canonicalize(path).map_err(|e| e.to_string())?;
    // Not `launch`: Explorer hands over to the one that runs, and ends with code 1 when all went well.
    let system = env::var_os("SystemRoot").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| r"C:\Windows".into());
    let mut child = os::command(system.join("explorer.exe")).arg(native(&path)).spawn().map_err(|e| format!("Couldn't open the folder: {e}"))?;
    thread::spawn(move || child.wait());
    Ok(())
}

/// Start a program on its own, so it stays open when Dewim closes.
pub fn launch(program: &Path, name: &str, path: Option<&str>) -> Result<(), String> {
    let mut cmd = os::command(program);
    if let Some(path) = path {
        // An absolute path can't be mistaken for an option.
        cmd.arg(native(&os::canonicalize(path).map_err(|e| e.to_string())?));
    }
    // Its messages go to a file: a pipe would break, and could end it, when Dewim closes.
    let cache = if cfg!(windows) { os::own_folder("XDG_CACHE_HOME", ".cache") } else { home(".cache/dewim") };
    let log = cache.filter(|d| fs::create_dir_all(d).is_ok()).map(|d| d.join(format!("{name}.log")));
    let messages = log.as_ref().and_then(|l| fs::File::create(l).ok()).map_or(Stdio::null(), Stdio::from);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(messages)
        .own_group()
        .spawn()
        .map_err(|e| format!("Couldn't start {name}: {e}"))?;
    // A missing library, for one, ends it straight away.
    for _ in 0..15 {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()), // handed over to a running one
            Ok(Some(status)) => {
                let text = log.and_then(|l| fs::read(l).ok()).unwrap_or_default();
                let text = String::from_utf8_lossy(&text);
                let last = text.lines().rev().find(|l| !l.trim().is_empty()).map_or(status.to_string(), str::to_owned);
                return Err(format!("{name} closed right after it started: {last}"));
            }
            _ => thread::sleep(Duration::from_millis(100)),
        }
    }
    thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAMES: &[&str] = &["onlyoffice-desktopeditors", "desktopeditors"];

    /// A stand-in for the app: a script of the system's own shell.
    fn write_app(dir: &Path, unix: &str, windows: &str) -> PathBuf {
        let app = dir.join(if cfg!(windows) { "desktopeditors.cmd" } else { "desktopeditors" });
        fs::write(&app, if cfg!(windows) { format!("@echo off\r\n{windows}\r\n") } else { format!("#!/bin/sh\n{unix}\n") }).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&app, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        app
    }

    #[test]
    fn finds_and_starts_the_app() {
        let dir = env::temp_dir().join(format!("dewim-app-{}", std::process::id()));
        let icons = dir.join("icons/hicolor/64x64/apps");
        fs::create_dir_all(&icons).unwrap();
        assert!(find_in(NAMES, &[dir.clone()]).is_none() && icon_in(NAMES, &[dir.clone()]).is_none());

        fs::create_dir_all(dir.join("pixmaps")).unwrap();
        fs::write(dir.join("pixmaps/desktopeditors.svg"), "foo").unwrap();
        assert_eq!(icon_in(NAMES, &[dir.clone()]).unwrap(), "data:image/svg+xml;base64,Zm9v");
        fs::write(icons.join("onlyoffice-desktopeditors.png"), "foo").unwrap();
        assert_eq!(icon_in(NAMES, &[dir.clone()]).unwrap(), "data:image/png;base64,Zm9v");

        write_app(&dir, &format!("printf %s \"$1\" > '{}/got'", dir.display()), r#">"%~dp0got" echo %~1"#);
        let doc = dir.join("-my file.docx");
        fs::write(&doc, "").unwrap();
        launch(&find_in(NAMES, &[dir.clone()]).unwrap(), "App", doc.to_str()).unwrap();
        for _ in 0..50 {
            if fs::read_to_string(dir.join("got")).is_ok_and(|s| !s.is_empty()) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(dir.join("got")).unwrap().trim_end(), native(&os::canonicalize(&doc).unwrap()).to_str().unwrap());

        let app = write_app(&dir, "echo 'libfoo.so: not found' >&2; exit 127", "echo libfoo.so: not found>&2\r\nexit /b 127");
        assert_eq!(launch(&app, "App", None).unwrap_err(), "App closed right after it started: libfoo.so: not found");
        fs::remove_dir_all(&dir).unwrap();
    }
}
