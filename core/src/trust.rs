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
    let json = Json::parse(&text).map_err(|e| format!("{} is not valid JSON ({e}).", os::path_text(file)))?;
    Ok(json.as_arr().unwrap_or(&[]).iter().filter_map(|p| p.as_str()).map(PathBuf::from).collect())
}

/// Links are resolved first, so a link can't borrow another folder's trust. A folder on
/// another computer is known as ssh://host/path, wherever its files are mounted.
fn real(root: &str) -> std::io::Result<PathBuf> {
    os::canonicalize(root).map(|p| ssh::address(&p).unwrap_or(p))
}

fn covers(list: &BTreeSet<PathBuf>, root: &str) -> bool {
    real(root).is_ok_and(|real| real.ancestors().any(|p| list.iter().any(|known| Path::new(&key(known)) == Path::new(&key(p)))))
}

/// The same text for every way to write a path, to compare paths by. Windows takes capital and
/// small letters for the same, and both slashes. It doesn't look at the disk.
pub(crate) fn key(path: &Path) -> String {
    let text = os::path_text(path);
    if cfg!(windows) { text.chars().map(capital).collect() } else { text }
}

/// A letter's capital as Windows has it for file names: always one letter, so ß stays, and never an
/// ASCII one for another, so the sign for Kelvin is no k. More would make two folders out to be one.
fn capital(c: char) -> char {
    let mut capitals = c.to_uppercase();
    match (capitals.next(), capitals.next()) {
        (Some(one), None) if one.is_ascii() == c.is_ascii() => one,
        _ => c,
    }
}

fn change(file: &Path, root: &str, on: bool) -> Result<(), String> {
    let mut list = load(file)?;
    let real = real(root).map_err(|e| e.to_string())?;
    if on {
        list.insert(real);
    } else {
        // Trust given to a folder above it would still count, so remove that too.
        list.retain(|p| !Path::new(&key(&real)).starts_with(key(p)));
    }
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json: Vec<String> = list.iter().map(|p| os::path_text(p)).collect();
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
        let p = |n: &str| os::path_text(&dir.join(n));
        files::link(dir.join("ab"), dir.join("a/link"));
        let file = dir.join("cfg/trusted.json");
        let ok = |n: &str| covers(&load(&file).unwrap(), &p(n));

        assert!(!ok("a"));
        change(&file, &p("a"), true).unwrap();
        assert!(ok("a") && ok("a/sub"));
        assert!(!ok("ab") && !ok("a/link") && !ok("missing") && !ok("."));
        change(&file, &p("a/sub"), false).unwrap();
        assert!(!ok("a") && !ok("a/sub"));

        // On Windows other letters name the same folder, and the file holds paths with /.
        change(&file, &p("a"), true).unwrap();
        assert_eq!(ok("A") && ok("A/SUB") && !ok("AB"), cfg!(windows));
        let real = os::path_text(&os::canonicalize(p("a")).unwrap());
        assert_eq!(Json::parse(&fs::read_to_string(&file).unwrap()).unwrap(), Json::from(vec![real.clone()]));
        // Nor does it matter how someone wrote it there. An empty line trusts nothing.
        fs::write(&file, Json::from(vec![real.to_uppercase()]).to_string()).unwrap();
        assert_eq!(ok("a/sub"), cfg!(windows));
        fs::write(&file, Json::from(vec![format!("{real}/"), String::new()]).to_string()).unwrap();
        assert!(ok("a/sub") && !ok("ab"));

        fs::write(&file, "{broken").unwrap();
        assert!(load(&file).is_err() && change(&file, &p("a"), true).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn capitals_are_those_of_file_names() {
        for (small, big) in [('a', 'A'), ('é', 'É'), ('ж', 'Ж'), ('A', 'A'), ('1', '1')] {
            assert_eq!(capital(small), big);
        }
        // ß would become two letters, and these three an ordinary I, S and, as a small letter, k.
        for other in ['ß', 'ı', 'ſ', '\u{212a}'] {
            assert_eq!(capital(other), other);
        }
        assert_eq!(key(Path::new("/a/É")), if cfg!(windows) { "/A/É" } else { "/a/É" });
    }
}
