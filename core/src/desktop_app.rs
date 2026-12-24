//! Finds other desktop programs and their icons, and starts them.

use crate::files::base64;
use std::{
    env, fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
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
    env::var_os("HOME").map(|h| Path::new(&h).join(path))
}

fn data_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<_> = [".local/share", ".local/share/flatpak/exports/share"].iter().filter_map(|p| home(p)).collect();
    dirs.extend(env::var_os("XDG_DATA_DIRS").iter().flat_map(env::split_paths));
    dirs.extend(["/usr/share", "/usr/local/share", "/var/lib/flatpak/exports/share"].map(PathBuf::from));
    dirs
}

/// PATH, and places that are often missing from it when Dewim is started from the desktop.
fn search_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = env::var_os("PATH").map(|p| env::split_paths(&p).collect()).unwrap_or_default();
    dirs.push("/var/lib/flatpak/exports/bin".into());
    dirs.extend([".local/bin", ".npm-global/bin", ".local/share/flatpak/exports/bin"].iter().filter_map(|p| home(p)));
    dirs
}

/// The first of these programs that is installed.
pub fn find(names: &[&str]) -> Option<PathBuf> {
    find_in(names, &search_path())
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
    names.iter().flat_map(|n| dirs.iter().map(move |d| d.join(n))).find(|p| p.is_file())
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

/// Start a program on its own, so it stays open when Dewim closes.
pub fn launch(program: &Path, name: &str, path: Option<&str>) -> Result<(), String> {
    let mut cmd = Command::new(program);
    if let Some(path) = path {
        // An absolute path can't be mistaken for an option.
        cmd.arg(fs::canonicalize(path).map_err(|e| e.to_string())?);
    }
    // Its messages go to a file: a pipe would break, and could end it, when Dewim closes.
    let log = home(".cache/dewim").filter(|d| fs::create_dir_all(d).is_ok()).map(|d| d.join(format!("{name}.log")));
    let messages = log.as_ref().and_then(|l| fs::File::create(l).ok()).map_or(Stdio::null(), Stdio::from);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(messages)
        .process_group(0)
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
    use std::os::unix::fs::PermissionsExt;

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

        let app = dir.join("desktopeditors");
        fs::write(&app, format!("#!/bin/sh\nprintf %s \"$1\" > '{}/got'\n", dir.display())).unwrap();
        fs::set_permissions(&app, fs::Permissions::from_mode(0o755)).unwrap();
        let doc = dir.join("-my file.docx");
        fs::write(&doc, "").unwrap();
        launch(&find_in(NAMES, &[dir.clone()]).unwrap(), "App", doc.to_str()).unwrap();
        for _ in 0..50 {
            if fs::read_to_string(dir.join("got")).is_ok_and(|s| !s.is_empty()) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read_to_string(dir.join("got")).unwrap(), fs::canonicalize(&doc).unwrap().to_str().unwrap());

        fs::write(&app, "#!/bin/sh\necho 'libfoo.so: not found' >&2; exit 127\n").unwrap();
        assert_eq!(launch(&app, "App", None).unwrap_err(), "App closed right after it started: libfoo.so: not found");
        fs::remove_dir_all(&dir).unwrap();
    }
}
