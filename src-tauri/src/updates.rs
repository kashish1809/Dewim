//! Updates from Dewim's GitHub releases. Tauri's updater reads `latest.json` from the newest
//! release and checks what it downloads against the public key in `tauri.conf.json`, which
//! also binds the signature to the version, so an old release can't be passed off as new.
//! The AppImage is replaced by the updater. The Arch and Debian packages are installed as
//! root by pacman or dpkg, from a copy that root writes itself (see `install_as_root`). On
//! Windows the updater starts Dewim's installer and ends Dewim, whose program file can't be
//! replaced while it runs; the installer starts the new version.

use serde::Serialize;
use std::{
    env, fs,
    io::Write,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{async_runtime, utils::config::BundleType, AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

/// Written by the Arch package (packaging/PKGBUILD). pacman owns such a copy, so its updates
/// go through pacman, and the release has a signed package for it in `latest.json`.
const PACKAGE_MANAGER: &str = "/usr/share/dewim/package-manager";

/// A window closed this long after "Restart" is a restart. Quitting may wait for Neovim to
/// exit, or for an answer about unsaved files; a later quit is an ordinary one.
const RESTART_WITHIN: Duration = Duration::from_secs(120);

/// The longest a download may take.
const DOWNLOAD_WITHIN: Duration = Duration::from_secs(30 * 60);

/// How this copy was installed, which decides how an update is installed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pacman,
    Deb,
    AppImage,
    /// Dewim's installer for Windows.
    Nsis,
    /// Built by hand, or installed some other way: it can only say that there is a new version.
    Other,
}

impl Kind {
    pub fn current() -> Kind {
        let marker = if cfg!(windows) { None } else { fs::read_to_string(PACKAGE_MANAGER).ok() };
        Kind::detect(marker.as_deref(), tauri::utils::platform::bundle_type(), env::var_os("APPIMAGE").is_some())
    }

    fn detect(marker: Option<&str>, bundle: Option<BundleType>, in_appimage: bool) -> Kind {
        match (marker.map(str::trim), bundle) {
            (Some("pacman"), _) => Kind::Pacman,
            (Some(_), _) => Kind::Other,
            (None, Some(BundleType::Deb)) => Kind::Deb,
            (None, Some(BundleType::AppImage)) => Kind::AppImage,
            (None, Some(BundleType::Nsis)) => Kind::Nsis,
            // The AppImage's own runtime sets $APPIMAGE.
            (None, _) if in_appimage => Kind::AppImage,
            _ => Kind::Other,
        }
    }

    /// The entry of `latest.json` for this kind, such as "linux-x86_64-pacman".
    fn target(self) -> Option<String> {
        let (system, name) = match self {
            Kind::Pacman => ("linux", "pacman"),
            Kind::Deb => ("linux", "deb"),
            Kind::AppImage => ("linux", "appimage"),
            Kind::Nsis => ("windows", "nsis"),
            Kind::Other => return None,
        };
        Some(format!("{system}-{}-{name}", env::consts::ARCH))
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
    /// Held while a check, download or install runs, so that they take turns.
    busy: async_runtime::Mutex<()>,
    ready: Mutex<Option<(Update, Vec<u8>)>>,
    restart: Mutex<Option<Instant>>,
    /// Everything Dewim runs has been stopped for the Windows installer, and its window is hidden.
    stopped: AtomicBool,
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
    let _turn = state.busy.lock().await;
    let kind = Kind::current();
    let stop = app.clone();
    let mut builder = app
        .updater_builder()
        .timeout(Duration::from_secs(30))
        // Only on Windows: what runs right before the installer starts. The updater ends Dewim
        // after that, without the usual way out.
        .on_before_exit(move || {
            stop.state::<Updates>().stopped.store(true, Ordering::Relaxed);
            dewim_core::shutdown();
            stop.cleanup_before_exit();
        })
        // The updater would pass on Dewim's own arguments, and a file named there may be looked
        // for in another folder now. The last session has it open anyway.
        .restart_after_install(false)
        .installer_arg("/R");
    if let Some(target) = kind.target() {
        builder = builder.target(target);
    }
    let Some(mut update) = builder.build().map_err(explain)?.check().await.map_err(explain)? else {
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
    // The 30 seconds were for the check: a package takes longer on a slow line, but a stalled
    // download must still end, or later checks and installs would wait for it forever.
    update.timeout = Some(DOWNLOAD_WITHIN);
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

/// Installs the downloaded update. It takes effect when Dewim starts again. On Windows this
/// ends Dewim, so the page asks about unsaved files first.
#[tauri::command]
pub async fn update_install(app: AppHandle, state: State<'_, Updates>) -> Result<String, String> {
    let _turn = state.busy.lock().await;
    let Some((update, bytes)) = state.ready.lock().unwrap().take() else {
        return Err("There's no downloaded update to install. Check for updates first.".into());
    };
    let version = update.version.clone();
    let kind = Kind::current();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let done = match kind {
            Kind::Pacman => install_as_root(&bytes, &package_name(&update.version), &["pacman", "-U", "--noconfirm"]),
            Kind::Deb => install_as_root(&bytes, "dewim.deb", &["dpkg", "-i"]),
            _ => update.install(&bytes).map_err(explain),
        };
        (done, update, bytes)
    })
    .await
    .map_err(|e| e.to_string())?;
    match result {
        (Ok(()), ..) => Ok(version),
        // Too late to go on: nothing that Dewim ran is left.
        (Err(e), ..) if state.stopped.load(Ordering::Relaxed) => {
            let text = format!("The update to Dewim {version} wasn't installed, because its installer didn't start: {e}\n\nDewim opens again as it was.");
            let _ = async_runtime::spawn_blocking(move || {
                app.dialog().message(text).title("Dewim").kind(MessageDialogKind::Error).blocking_show();
                app.restart();
            })
            .await;
            Err("The update wasn't installed.".into())
        }
        // Kept, so that "Install" can be pressed again.
        (Err(e), update, bytes) => {
            state.ready.lock().unwrap().get_or_insert((update, bytes));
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

/// Forgets a restart that was asked for, because the user chose not to quit after all, so a
/// later ordinary quit doesn't start Dewim again.
#[tauri::command]
pub fn update_restart_cancelled(state: State<'_, Updates>) {
    *state.restart.lock().unwrap() = None;
}

/// Whether the main window closed because of "Restart".
pub fn restart_asked<R: Runtime>(app: &AppHandle<R>) -> bool {
    app.try_state::<Updates>()
        .and_then(|s| *s.restart.lock().unwrap())
        .is_some_and(|at| at.elapsed() < RESTART_WITHIN)
}

/// Installs the checked package with `program`, as root through pkexec, which asks for the
/// password. Root writes the bytes into a folder of its own, so no program of the user's can
/// swap the file while the password prompt is open.
fn install_as_root(bytes: &[u8], name: &str, program: &[&str]) -> Result<(), String> {
    const SCRIPT: &str = r#"set -e; d=$(mktemp -d); trap 'rm -rf "$d"' EXIT; cat > "$d/$1"; f="$d/$1"; shift; "$@" "$f""#;
    let child = Command::new("pkexec")
        .args(["/bin/sh", "-c", SCRIPT, "sh", name])
        .args(program)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("pkexec isn't installed, so Dewim can't ask for your password. Install polkit, or install the package from the release page.".into())
        }
        Err(e) => return Err(format!("Couldn't start pkexec: {e}")),
    };
    // A refused prompt closes the pipe early: the exit code says why.
    let written = child.stdin.take().map(|mut input| input.write_all(bytes));
    let out = child.wait_with_output().map_err(|e| format!("Couldn't wait for pkexec: {e}"))?;
    match out.status.code() {
        // 126: the password prompt was dismissed. 127: not allowed.
        Some(126 | 127) => Err("The update wasn't installed: the password prompt was cancelled or refused.".into()),
        None => Err("The update wasn't installed: the installer was stopped.".into()),
        Some(0) if matches!(written, Some(Ok(()))) => Ok(()),
        _ => Err(format!("{} couldn't install the update: {}", program[0], String::from_utf8_lossy(&out.stderr).trim())),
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
        assert_eq!(Kind::detect(None, Some(BundleType::Nsis), false), Kind::Nsis);
        assert_eq!(Kind::detect(None, None, false), Kind::Other);
        assert_eq!(Kind::Pacman.target().as_deref(), Some(&*format!("linux-{}-pacman", env::consts::ARCH)));
        assert_eq!(Kind::Nsis.target().as_deref(), Some(&*format!("windows-{}-nsis", env::consts::ARCH)));
        assert_eq!(Kind::Other.target(), None);
    }

    #[test]
    fn the_package_name_keeps_only_safe_characters() {
        assert_eq!(package_name("0.4.0"), "dewim-0.4.0-1-x86_64.pkg.tar.zst");
        assert_eq!(package_name("0.4.0/../x"), "dewim-0.4.0..x-1-x86_64.pkg.tar.zst");
    }
}
