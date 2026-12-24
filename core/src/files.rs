//! Browsing, reading and changing files.

use crate::{Json, Res};
use std::{fs, path::Path, time::UNIX_EPOCH};

/// Folders hidden from the file tree.
pub const HIDDEN: &[&str] = &[".git", "node_modules", "target", "__pycache__"];
const MAX_TEXT: u64 = 50 * 1024 * 1024;

fn err(e: std::io::Error) -> String {
    e.to_string()
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "list" => list(a.str_arg("path")?),
        "read" => read(a.str_arg("path")?),
        "read_base64" => fs::read(a.str_arg("path")?).map(|b| base64(&b).into()).map_err(err),
        "write" => {
            let path = a.str_arg("path")?;
            write_atomic(Path::new(path), a.str_arg("text")?.as_bytes())?;
            Ok(mtime(Path::new(path)).into())
        }
        "mtime" => Ok(mtime(Path::new(a.str_arg("path")?)).into()),
        "create_file" => fs::File::options()
            .write(true)
            .create_new(true)
            .open(a.str_arg("path")?)
            .map(|_| Json::Null)
            .map_err(err),
        "create_dir" => fs::create_dir(a.str_arg("path")?).map(|_| Json::Null).map_err(err),
        "rename" => {
            let to = a.str_arg("to")?;
            if Path::new(to).exists() {
                return Err("A file with that name already exists.".into());
            }
            fs::rename(a.str_arg("from")?, to).map(|_| Json::Null).map_err(err)
        }
        _ => Err(format!("unknown command files.{cmd}")),
    }
}

/// One folder level: folders first, then files, alphabetically.
fn list(path: &str) -> Res {
    let mut out: Vec<(bool, String, String)> = fs::read_dir(path)
        .map_err(err)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if HIDDEN.contains(&name.as_str()) {
                return None;
            }
            // `is_dir` on the path follows symlinks, so linked folders open too.
            Some((e.path().is_dir(), name, e.path().to_string_lossy().into_owned()))
        })
        .collect();
    out.sort_by_key(|(dir, name, _)| (!dir, name.to_lowercase()));
    Ok(Json::Arr(
        out.into_iter()
            .map(|(dir, name, path)| obj! { "name" => name, "path" => path, "is_dir" => dir })
            .collect(),
    ))
}

fn read(path: &str) -> Res {
    if fs::metadata(path).map_err(err)?.len() > MAX_TEXT {
        return Err("This file is over 50 MB, too large to open as text.".into());
    }
    String::from_utf8(fs::read(path).map_err(err)?)
        .map(Json::from)
        .map_err(|_| "This is a binary file, so it can't be opened as text.".into())
}

/// Write to a temporary file next to the target, then rename over it, so a
/// crash can't leave a half-written file. Keeps permissions, follows symlinks.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target.file_name().ok_or("bad file name")?.to_string_lossy().into_owned();
    let tmp = target.with_file_name(format!(".{name}.dewim-{}", std::process::id()));
    let res = fs::write(&tmp, data)
        .and_then(|_| match fs::metadata(&target) {
            Ok(m) => fs::set_permissions(&tmp, m.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|_| fs::rename(&tmp, &target));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res.map_err(err)
}

pub fn mtime(path: &Path) -> Option<i64> {
    let t = fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_values() {
        for (a, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }

    #[test]
    fn write_read_list_rename() {
        let dir = std::env::temp_dir().join(format!("dewim-files-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        handle("write", &obj! { "path" => p("b.txt"), "text" => "héllo" }).unwrap();
        assert_eq!(handle("read", &obj! { "path" => p("b.txt") }).unwrap(), Json::from("héllo"));
        handle("create_file", &obj! { "path" => p("a.txt") }).unwrap();
        assert!(handle("create_file", &obj! { "path" => p("a.txt") }).is_err());
        assert!(handle("rename", &obj! { "from" => p("a.txt"), "to" => p("b.txt") }).is_err());
        let l = handle("list", &obj! { "path" => dir.to_string_lossy().into_owned() }).unwrap();
        let names: Vec<_> = l.as_arr().unwrap().iter().map(|e| e.get("name").as_str().unwrap()).collect();
        assert_eq!(names, ["sub", "a.txt", "b.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }
}
