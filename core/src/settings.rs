//! User settings, kept in one JSON file.

use crate::{files, Json, Res};
use std::{collections::BTreeMap, env, fs, io::ErrorKind, path::{Path, PathBuf}, sync::Mutex};

/// Two saves at once must not overwrite each other's change.
static LOCK: Mutex<()> = Mutex::new(());

pub fn handle(cmd: &str, a: &Json) -> Res {
    let path = path()?;
    match cmd {
        "get" => load(&path),
        "set" => set(&path, a.str_arg("key")?, a.get("value").clone()),
        "path" => Ok(path.to_string_lossy().into_owned().into()),
        "vscode" => Ok(crate::vscode::find()),
        _ => Err(format!("unknown command settings.{cmd}")),
    }
}

pub fn shutdown() {}

pub(crate) fn path() -> Result<PathBuf, String> {
    Ok(home("XDG_CONFIG_HOME", ".config")?.join("dewim/settings.json"))
}

/// One of the user's base folders: from its variable, or else its usual place in HOME.
pub(crate) fn home(variable: &str, usual: &str) -> Result<PathBuf, String> {
    let absolute = |name| env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let dir = absolute(variable).or_else(|| absolute("HOME").map(|h| h.join(usual)));
    dir.ok_or_else(|| "HOME is not set, so Dewim has no place for its files.".into())
}

fn load(path: &Path) -> Res {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Json::Obj(BTreeMap::new())),
        Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
    };
    if text.trim().is_empty() {
        return Ok(Json::Obj(BTreeMap::new()));
    }
    match Json::parse(&text) {
        Ok(v @ Json::Obj(_)) => Ok(v),
        Ok(_) => Err(format!("{} must contain a JSON object. Fix it to use your settings.", path.display())),
        Err(e) => Err(format!("{} is not valid JSON ({e}). Fix it to use your settings.", path.display())),
    }
}

/// A file that doesn't parse stops here, so it is never overwritten.
fn set(path: &Path, key: &str, value: Json) -> Res {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Json::Obj(mut map) = load(path)? else { return Ok(obj! {}) };
    map.insert(key.to_owned(), value);
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    // One key per line, so the file stays easy to edit by hand.
    let lines: Vec<_> = map.iter().map(|(k, v)| format!("  {}: {v}", Json::from(k))).collect();
    files::write_atomic(path, format!("{{\n{}\n}}\n", lines.join(",\n")).as_bytes())?;
    Ok(Json::Obj(map))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_never_overwrites_a_broken_file() {
        let dir = env::temp_dir().join(format!("dewim-settings-{}", std::process::id()));
        let file = dir.join("dewim/settings.json");
        assert_eq!(load(&file).unwrap(), obj! {});
        set(&file, "fontSize", 15.into()).unwrap();
        set(&file, "font \"x\"", "é".into()).unwrap();
        assert_eq!(load(&file).unwrap(), obj! { "fontSize" => 15, "font \"x\"" => "é" });
        for broken in ["{ \"fontSize\": 15,", "[1]"] {
            fs::write(&file, broken).unwrap();
            assert!(load(&file).is_err());
            assert!(set(&file, "fontSize", 16.into()).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), broken);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
