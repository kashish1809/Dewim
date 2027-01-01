//! Finds and creates files with snippets, in VS Code's format: the user's own in
//! Dewim's config folder, and a project's in its .vscode folder. The frontend reads them.

use crate::{files, os, settings, Json, Res};
use std::{fs, io::{ErrorKind, Write}, path::{Path, PathBuf}};

/// Much more than anyone writes; anything bigger is not a snippet file.
const MAX: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 500;

pub fn handle(cmd: &str, a: &Json) -> Res {
    let own = settings::path()?.with_file_name("snippets");
    let folder = |root: &str| Path::new(root).join(".vscode");
    match cmd {
        "list" => {
            let mut files = list(&own, &["json", "code-snippets"], false);
            if let Some(root) = a.get("root").as_str() {
                files.extend(list(&folder(root), &["code-snippets"], true));
            }
            Ok(files.into())
        }
        // The path of a file, which is made with this text unless it is there.
        "create" => {
            let dir = a.get("root").as_str().map_or(own, folder);
            create(&dir, a.str_arg("name")?, a.str_arg("text")?).map(|p| os::path_text(&p).into())
        }
        _ => Err(format!("unknown command snippets.{cmd}")),
    }
}

/// The files in a folder with one of these endings, by name.
pub(crate) fn list(dir: &Path, endings: &[&str], project: bool) -> Vec<Json> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| endings.iter().any(|x| e == *x)))
        .collect();
    paths.sort();
    paths.truncate(MAX_FILES);
    paths.into_iter().map(|path| {
        let text = match fs::metadata(&path) {
            Err(e) => Err(e.to_string()),
            // Reading a pipe could wait for ever.
            Ok(m) if !m.is_file() => Err("not a file".into()),
            Ok(m) if m.len() > MAX => Err("too large".into()),
            Ok(_) => fs::read_to_string(&path).map_err(|e| e.to_string()),
        };
        let (text, error) = match text {
            Ok(t) => (Some(t), None),
            Err(e) => (None, Some(e)),
        };
        obj! {
            "path" => os::path_text(&path),
            "name" => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            "text" => text, "error" => error, "project" => project,
        }
    }).collect()
}

fn create(dir: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    if name.starts_with('.') || name.contains(['/', '\0']) || !(name.ends_with(".json") || name.ends_with(".code-snippets")) {
        return Err("This is no name for a snippet file.".into());
    }
    if let Some(why) = files::name_problem(name) {
        return Err(why);
    }
    let path = dir.join(name);
    let fail = |e| format!("Could not create {}: {e}", os::path_text(&path));
    fs::create_dir_all(dir).map_err(fail)?;
    match fs::File::options().write(true).create_new(true).open(&path) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(fail(e)),
        Err(_) => {}
        Ok(mut f) => f.write_all(text.as_bytes()).map_err(fail)?,
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_once_and_lists_what_it_can_read() {
        let dir = std::env::temp_dir().join(format!("dewim-snippets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(list(&dir, &["json"], false).is_empty());
        let path = create(&dir, "python.json", "{}").unwrap();
        fs::write(&path, "{ \"é\": 1 }").unwrap();
        assert_eq!(create(&dir, "python.json", "{}").unwrap(), path);
        for bad in ["../x.json", "a/b.json", ".json", "x.txt", "", if cfg!(windows) { r"a\b.json" } else { "/b.json" }] {
            assert!(create(&dir, bad, "{}").is_err(), "{bad}");
        }
        fs::write(dir.join("all.code-snippets"), b"\xff").unwrap();
        fs::write(dir.join("notes.txt"), "").unwrap();
        fs::create_dir(dir.join("dir.json")).unwrap();
        #[cfg(unix)]
        assert!(os::command("mkfifo").arg(dir.join("pipe.json")).status().unwrap().success());
        files::link("nowhere", dir.join("link.json"));

        let found = list(&dir, &["json", "code-snippets"], true);
        let names: Vec<_> = found.iter().map(|f| (f.get("name").as_str().unwrap(), f.get("text").as_str(), f.get("error").is_null())).collect();
        let mut wanted = vec![("all.code-snippets", None, false), ("dir.json", None, false), ("link.json", None, false), ("pipe.json", None, false), ("python.json", Some("{ \"é\": 1 }"), true)];
        wanted.retain(|w| cfg!(unix) || w.0 != "pipe.json");
        assert_eq!(names, wanted);
        assert!(found.iter().all(|f| !f.get("path").as_str().unwrap().contains('\\')));
        fs::remove_dir_all(&dir).unwrap();
    }
}
