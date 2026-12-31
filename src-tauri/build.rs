use tauri_build::{AppManifest, Attributes, DefaultPermissionRule, InlinedPlugin};

/// GitPilot's commands, read from the one list GitPilot keeps of them, so that all of them may
/// be called from its page in the GitPilot tab.
fn gitpilot_commands() -> &'static [&'static str] {
    let list = "../vendor/gitpilot/src-tauri/src/handler.rs";
    println!("cargo:rerun-if-changed={list}");
    let text = std::fs::read_to_string(list)
        .unwrap_or_else(|e| panic!("can't read {list} ({e}): run git submodule update --init"));
    let names: Vec<&'static str> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("crate::commands::")?.strip_suffix(','))
        .filter_map(|path| path.rsplit("::").next())
        .map(|name| &*Box::leak(name.to_string().into_boxed_str()))
        .collect();
    assert!(names.len() > 100, "found only {} commands in {list}", names.len());
    Box::leak(names.into_boxed_slice())
}

fn main() {
    // Listing the commands makes Tauri check capabilities/default.json before
    // running them, so only the main window's own pages may call the backend.
    let manifest = AppManifest::new().commands(&["core_call", "open_t3code", "update_support", "update_fetch", "update_install", "update_restart", "update_restart_cancelled"]);
    let gitpilot = InlinedPlugin::new()
        .commands(gitpilot_commands())
        .default_permission(DefaultPermissionRule::AllowAllCommands);
    tauri_build::try_build(Attributes::new().app_manifest(manifest).plugin("gitpilot", gitpilot))
        .expect("failed to run tauri-build");
}
