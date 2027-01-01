//! Works around a blank or crashing window with NVIDIA's driver on Wayland. Does nothing on Windows.

use std::{env, fs, path::Path};

/// Whether GTK is going to use Wayland.
pub fn on_wayland() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let set = |name| env::var(name).ok().filter(|v| !v.is_empty());
    match set("GDK_BACKEND").and_then(|v| v.split(',').find(|b| ["wayland", "x11"].contains(b)).map(|b| b == "wayland")) {
        Some(wayland) => wayland,
        None => set("WAYLAND_DISPLAY").is_some(),
    }
}

/// WebKitGTK hands over its frames without the acquire point that explicit sync
/// asks for. The compositor then ends the connection ("Error 71") or the window
/// stays blank: https://bugs.webkit.org/show_bug.cgi?id=280210 and
/// https://v2.tauri.app/develop/debug/linux-graphics/
///
/// Call this before any other thread runs, because it changes the environment.
pub fn work_around_nvidia() {
    // Whoever set one of these has already chosen.
    let chosen = ["__NV_DISABLE_EXPLICIT_SYNC", "WEBKIT_DISABLE_DMABUF_RENDERER", "WEBKIT_DISABLE_COMPOSITING_MODE", "WEBKIT_DMABUF_RENDERER_FORCE_SHM"];
    if !on_wayland() || chosen.iter().any(|v| env::var_os(v).is_some()) || !nvidia_draws(Path::new("/sys/class/drm")) {
        return;
    }
    // Without explicit sync, WebKit still draws on the graphics card. Turning its
    // DMABUF renderer off is slower, and on KDE it can leave the window transparent
    // (comment 14 of that bug). Hyprland needs it, because the driver crashes there.
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let hyprland = desktop.split(':').any(|d| d.eq_ignore_ascii_case("hyprland"));
    env::set_var(if hyprland { "WEBKIT_DISABLE_DMABUF_RENDERER" } else { "__NV_DISABLE_EXPLICIT_SYNC" }, "1");
}

/// Whether NVIDIA's own driver runs the main graphics card. On a laptop where the
/// screen belongs to the other card, WebKit draws on that one and needs no help.
fn nvidia_draws(drm: &Path) -> bool {
    let is_main = |device: &Path| ["boot_vga", "boot_display"].iter().any(|f| fs::read_to_string(device.join(f)).is_ok_and(|v| v.trim() == "1"));
    let cards: Vec<(bool, bool)> = fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        // "card0" is a card, "card0-DP-1" one of its outputs.
        .filter(|e| e.file_name().to_str().and_then(|n| n.strip_prefix("card")).is_some_and(|n| n.parse::<u32>().is_ok()))
        .map(|e| {
            let device = e.path().join("device");
            let nvidia = fs::read_link(device.join("driver")).is_ok_and(|d| d.file_name().is_some_and(|n| n == "nvidia"));
            (nvidia, is_main(&device))
        })
        .collect();
    // Some machines don't say which card is the main one.
    let unknown = !cards.iter().any(|&(_, main)| main);
    cards.iter().any(|&(nvidia, main)| nvidia && (main || unknown))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_a_main_nvidia_card_counts() {
        let dir = env::temp_dir().join(format!("dewim-drm-{}", std::process::id()));
        let card = |set: &str, name: &str, driver: &str, main: &str| {
            let device = dir.join(set).join(name).join("device");
            fs::create_dir_all(&device).unwrap();
            symlink(format!("../../../bus/pci/drivers/{driver}"), device.join("driver")).unwrap();
            if !main.is_empty() {
                fs::write(device.join("boot_vga"), format!("{main}\n")).unwrap();
            }
        };
        card("desktop", "card1", "nvidia", "1");
        card("laptop", "card0", "nvidia", "0");
        card("laptop", "card1", "i915", "1");
        card("unknown", "card0", "nvidia", "");
        card("nouveau", "card0", "nouveau", "1");
        card("output", "card0-DP-1", "nvidia", "1");
        let found = ["desktop", "laptop", "unknown", "nouveau", "output", "missing"].map(|set| nvidia_draws(&dir.join(set)));
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [true, false, true, false, false, false]);
    }
}
