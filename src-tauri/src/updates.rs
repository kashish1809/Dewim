//! Updates from Dewim's GitHub releases. Tauri's updater reads `latest.json` from the newest
//! release and checks what it downloads against the public key in `tauri.conf.json`, which
//! also binds the signature to the version, so an old release can't be passed off as new.
//! The Arch package is installed with pacman; the AppImage and the .deb by the updater.

use serde::Serialize;
use std::{
    env, fs,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
use tauri::{utils::config::BundleType, AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

/// Written by the Arch package (packaging/PKGBUILD). pacman owns such a copy, so its updates
/// go through pacman, and the release has a signed package for it in `latest.json`.
const PACKAGE_MANAGER: &str = "/usr/share/dewim/package-manager";

/// A window closed this long after "Restart" is a restart. Quitting may wait for Neovim to
/// exit, or for an answer about unsaved files; a later quit is an ordinary one.
const RESTART_WITHIN: Duration = Duration::from_secs(120);

/// How this copy was installed, which decides how an update is installed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pacman,
    Deb,
    AppImage,
    /// Built by hand, or installed some other way: it can only say that there is a new version.
    Other,
}

impl Kind {
    pub fn current() -> Kind {
        Kind::detect(fs::read_to_string(PACKAGE_MANAGER).ok().as_deref(), tauri::utils::platform::bundle_type(), env::var_os("APPIMAGE").is_some())
    }

    fn detect(marker: Option<&str>, bundle: Option<BundleType>, in_appimage: bool) -> Kind {
        match (marker.map(str::trim), bundle) {
            (Some("pacman"), _) => Kind::Pacman,
            (Some(_), _) => Kind::Other,
            (None, Some(BundleType::Deb)) => Kind::Deb,
            (None, Some(BundleType::AppImage)) => Kind::AppImage,
            // The AppImage's own runtime sets $APPIMAGE.
            (None, _) if in_appimage => Kind::AppImage,
            _ => Kind::Other,
        }
    }

    /// The entry of `latest.json` for this kind, such as "linux-x86_64-pacman".
    fn target(self) -> Option<String> {
        let name = match self {
            Kind::Pacman => "pacman",
            Kind::Deb => "deb",
            Kind::AppImage => "appimage",
            Kind::Other => return None,
        };
        Some(format!("linux-{}-{name}", env::consts::ARCH))
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Support {
    kind: Kind,
    /// Dewim can download and install updates itself.
    can_install: bool,
    /// Installing asks for the user's password: system packages need administrator rights.
    asks_password: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    version: String,
    notes: Option<String>,
    /// Downloaded and checked, ready to install.
    ready: bool,
}

/// The update that was downloaded, and when a restart was asked for.
#[derive(Default)]
pub struct Updates {
    ready: Mutex<Option<(Update, Vec<u8>)>>,
    restart: Mutex<Option<Instant>>,
}

#[tauri::command]
pub fn update_support() -> Support {
    let kind = Kind::current();
    Support { kind, can_install: kind != Kind::Other, asks_password: matches!(kind, Kind::Pacman | Kind::Deb) }
}

/// Looks for a newer version and, when this copy can install it, downloads it. `None` when
/// this is the newest. Progress goes out as "update-progress" events.
#[tauri::command]
pub async fn update_fetch(app: AppHandle, state: State<'_, Updates>) -> Result<Option<Found>, String> {
    let kind = Kind::current();
    let mut builder = app.updater_builder().timeout(Duration::from_secs(30));
    if let Some(target) = kind.target() {
        builder = builder.target(target);
    }
    let Some(update) = builder.build().map_err(explain)?.check().await.map_err(explain)? else {
        *state.ready.lock().unwrap() = None;
        return Ok(None);
    };
    let found = |ready| Found { version: update.version.clone(), notes: update.body.clone(), ready };
    if kind == Kind::Other {
        return Ok(Some(found(false)));
    }
    if state.ready.lock().unwrap().as_ref().is_some_and(|(u, _)| u.version == update.version) {
        return Ok(Some(found(true)));
    }
    let mut done = 0u64;
    // The download fails unless its signature is good.
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let _ = app.emit("update-progress", format!(r#"{{"done":{done},"total":{}}}"#, total.unwrap_or(0)));
            },
            || {},
        )
        .await
        .map_err(explain)?;
    let answer = found(true);
    *state.ready.lock().unwrap() = Some((update, bytes));
    Ok(Some(answer))
}

/// Installs the downloaded update. It takes effect when Dewim starts again.
#[tauri::command]
pub async fn update_install(state: State<'_, Updates>) -> Result<String, String> {
    let Some((update, bytes)) = state.ready.lock().unwrap().take() else {
        return Err("There's no downloaded update to install. Check for updates first.".into());
    };
    let version = update.version.clone();
    let kind = Kind::current();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let done = match kind {
            Kind::Pacman => install_pacman(&update.version, &bytes),
            _ => update.install(&bytes).map_err(explain),
        };
        (done, update, bytes)
    })
    .await
    .map_err(|e| e.to_string())?;
    match result {
        (Ok(()), ..) => Ok(version),
        // Kept, so that "Install" can be pressed again.
        (Err(e), update, bytes) => {
            *state.ready.lock().unwrap() = Some((update, bytes));
            Err(e)
        }
    }
}

/// Closes the window as quitting does, which asks about unsaved files first, then starts
/// Dewim again once it has closed (see `restart_asked`).
#[tauri::command]
pub fn update_restart(app: AppHandle, state: State<'_, Updates>) -> Result<(), String> {
    *state.restart.lock().unwrap() = Some(Instant::now());
    let window = app.get_webview_window("main").ok_or("The window is gone.")?;
    window.close().map_err(|e| e.to_string())
}

/// Whether the main window closed because of "Restart".
pub fn restart_asked<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Updates>()
        .and_then(|s| *s.restart.lock().unwrap())
        .is_some_and(|at| at.elapsed() < RESTART_WITHIN)
}

/// Writes the package where pacman can read it and installs it with `pkexec pacman -U`,
/// which asks for the password.
fn install_pacman(version: &str, bytes: &[u8]) -> Result<(), String> {
    // A new folder that only this user can open, removed when this returns.
    let dir = tempfile::Builder::new().prefix("dewim-update").tempdir().map_err(|e| format!("Couldn't save the update: {e}"))?;
    let package = dir.path().join(package_name(version));
    fs::write(&package, bytes).map_err(|e| format!("Couldn't save the update: {e}"))?;
    run_pkexec(&package)
}

fn run_pkexec(package: &Path) -> Result<(), String> {
    let out = std::process::Command::new("pkexec")
        .args(["pacman", "-U", "--noconfirm"])
        .arg(package)
        .stdin(std::process::Stdio::null())
        .output();
    let out = match out {
        Ok(out) => out,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("pkexec isn't installed, so Dewim can't ask for your password. Install polkit, or install the package from the release page with sudo pacman -U.".into())
        }
        Err(e) => return Err(format!("Couldn't start pkexec: {e}")),
    };
    match out.status.code() {
        Some(0) => Ok(()),
        // 126: the password prompt was dismissed. 127: not allowed.
        Some(126 | 127) => Err("The update wasn't installed: the password prompt was cancelled or refused.".into()),
        _ => Err(format!("pacman couldn't install the update: {}", String::from_utf8_lossy(&out.stderr).trim())),
    }
}

/// pacman reads the compression from the file name, so it keeps the package's own form.
fn package_name(version: &str) -> String {
    let safe: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+')).collect();
    format!("dewim-{safe}-1-x86_64.pkg.tar.zst")
}

/// What went wrong, in words for the settings page.
fn explain(e: Error) -> String {
    match e {
        // No latest.json in the newest public release, or no public release at all.
        Error::ReleaseNotFound => "Found no update information on GitHub.".into(),
        Error::Reqwest(e) => format!("Couldn't reach GitHub: {e}"),
        Error::Network(e) => format!("Couldn't reach GitHub: {e}"),
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => "The newest release has no package for this kind of install.".into(),
        Error::Minisign(_) | Error::Base64(_) | Error::SignatureUtf8(_) | Error::SignedVersionMismatch { .. } | Error::MissingSignedVersion => {
            "The download's signature doesn't match Dewim's key, so it wasn't used.".into()
        }
        Error::AuthenticationFailed => "The update wasn't installed: the password prompt was cancelled or refused.".into(),
        e => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_decides_how_to_update() {
        assert_eq!(Kind::detect(Some("pacman\n"), None, false), Kind::Pacman);
        assert_eq!(Kind::detect(Some("pacman"), Some(BundleType::Deb), false), Kind::Pacman);
        assert_eq!(Kind::detect(Some("flatpak"), None, false), Kind::Other);
        assert_eq!(Kind::detect(None, Some(BundleType::Deb), false), Kind::Deb);
        assert_eq!(Kind::detect(None, Some(BundleType::AppImage), false), Kind::AppImage);
        assert_eq!(Kind::detect(None, None, true), Kind::AppImage);
        assert_eq!(Kind::detect(None, None, false), Kind::Other);
        assert_eq!(Kind::Pacman.target().as_deref(), Some(&*format!("linux-{}-pacman", env::consts::ARCH)));
        assert_eq!(Kind::Other.target(), None);
    }

    #[test]
    fn the_package_name_keeps_only_safe_characters() {
        assert_eq!(package_name("0.4.0"), "dewim-0.4.0-1-x86_64.pkg.tar.zst");
        assert_eq!(package_name("0.4.0/../x"), "dewim-0.4.0..x-1-x86_64.pkg.tar.zst");
    }
}
