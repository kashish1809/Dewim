//! Which folders the user trusts. Language servers can run code from the
//! folder they work in, so they only start in trusted ones.

use crate::{files, os, settings, ssh, Json, Res};
use std::{collections::BTreeSet, fs, path::{Path, PathBuf}, sync::Mutex};

static LOCK: Mutex<()> = Mutex::new(());

pub fn handle(cmd: &str, a: &Json) -> Res {
    let root = a.str_arg("root")?;
    match cmd {
        "get" => Ok(is_trusted(root).into()),
        "set" => {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let on = a.get("trusted").as_bool().ok_or("missing argument 'trusted'")?;
            change(&file()?, root, on).map(|_| Json::Null)
        }
        _ => Err(format!("unknown command trust.{cmd}")),
    }
}

/// An error unless the folder, or one above it, is trusted.
pub fn require(root: &str) -> Result<(), String> {
    if is_trusted(root) { Ok(()) } else { Err("This folder isn't trusted yet.".into()) }
}

/// Whether the folder, or one above it, is trusted.
pub(crate) fn is_trusted(root: &str) -> bool {
    file().and_then(|f| load(&f)).is_ok_and(|list| covers(&list, root))
}

fn file() -> Result<PathBuf, String> {
    Ok(settings::path()?.with_file_name("trusted.json"))
}

fn load(file: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let text = match fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(e.to_string()),
    };
    let json = Json::parse(&text).map_err(|e| format!("{} is not valid JSON ({e}).", file.display()))?;
    Ok(json.as_arr().unwrap_or(&[]).iter().filter_map(|p| p.as_str()).map(PathBuf::from).collect())
}

/// Links are resolved first, so a link can't borrow another folder's trust. A folder on
/// another computer is known as ssh://host/path, wherever its files are mounted.
fn real(root: &str) -> std::io::Result<PathBuf> {
    os::canonicalize(root).map(|p| ssh::address(&p).unwrap_or(p))
}

fn covers(list: &BTreeSet<PathBuf>, root: &str) -> bool {
    real(root).is_ok_and(|real| real.ancestors().any(|p| list.contains(p)))
}

fn change(file: &Path, root: &str, on: bool) -> Result<(), String> {
    let mut list = load(file)?;
    let real = real(root).map_err(|e| e.to_string())?;
    if on {
        list.insert(real);
    } else {
        // Trust given to a folder above it would still count, so remove that too.
        list.retain(|p| !real.starts_with(p));
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json: Vec<String> = list.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    files::write_atomic(file, format!("{}\n", Json::from(json)).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_covers_subfolders_but_not_neighbours_or_links() {
        let dir = std::env::temp_dir().join(format!("dewim-trust-{}", std::process::id()));
        for d in ["a/sub", "ab"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        std::os::unix::fs::symlink(dir.join("ab"), dir.join("a/link")).unwrap();
        let file = dir.join("cfg/trusted.json");
        let ok = |n: &str| covers(&load(&file).unwrap(), &p(n));

        assert!(!ok("a"));
        change(&file, &p("a"), true).unwrap();
        assert!(ok("a") && ok("a/sub"));
        assert!(!ok("ab") && !ok("a/link") && !ok("missing") && !ok("."));
        change(&file, &p("a/sub"), false).unwrap();
        assert!(!ok("a") && !ok("a/sub"));

        fs::write(&file, "{broken").unwrap();
        assert!(load(&file).is_err() && change(&file, &p("a"), true).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
