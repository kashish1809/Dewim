//! Opens documents in the ONLYOFFICE desktop app, when it is installed.

use crate::{desktop_app as app, Json, Res};

/// The program and its icon share a name. The first is used by the official
/// packages, onlyoffice-bin (AUR and CachyOS, made from the .deb) and Snap; the
/// second is an alias in some builds; the last is Flatpak's.
const NAMES: &[&str] = &["onlyoffice-desktopeditors", "desktopeditors", "org.onlyoffice.desktopeditors"];
const MISSING: &str = if cfg!(windows) {
    "ONLYOFFICE isn't installed. Install it with: winget install ONLYOFFICE.DesktopEditors"
} else {
    "ONLYOFFICE isn't installed. Install it with: paru -S onlyoffice-bin"
};

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "status" => Ok(obj! { "installed" => app::find(NAMES).is_some(), "icon" => app::icon(NAMES) }),
        "open" => {
            let program = app::find(NAMES).ok_or(MISSING)?;
            app::launch(&program, "ONLYOFFICE", a.get("path").as_str()).map(|_| Json::Null)
        }
        _ => Err(format!("unknown command onlyoffice.{cmd}")),
    }
}
