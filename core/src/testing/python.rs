//! Python: python.py does the work inside the project's own Python, with pytest
//! if that has it and unittest if not.

use crate::os;
use super::*;
use crate::jupyter;

pub const HELPER: &str = include_str!("python.py");
/// Without the empty path, a token.py in the project isn't taken for the one the helper needs.
const BOOT: &str = "import sys; sys.path[:] = filter(None, sys.path); code = sys.argv.pop(1); exec(compile(code, '<dewim-test>', 'exec'), {'__name__': '__dewim_test__'})";
/// Files that mark the folder pytest and imports start from.
const PROJECT: [&str; 6] = ["pytest.ini", "pyproject.toml", "tox.ini", "setup.cfg", "setup.py", "manage.py"];

fn is_test(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.strip_suffix(".py").is_some_and(|n| n.starts_with("test_") || n.ends_with("_test") || n == "tests")
}

/// Whether a project says itself which files hold its tests, so that their names say nothing.
fn names_files(dir: &Path) -> bool {
    PROJECT.iter().any(|f| read(&dir.join(f)).is_some_and(|t| t.contains("python_files")))
}

fn project(root: &Path, file: &Path) -> PathBuf {
    above(root, file, |d| PROJECT.iter().any(|f| d.join(f).is_file())).unwrap_or(root.to_owned())
}

fn command(dir: &Path) -> Command {
    let mut cmd = os::command(jupyter::find_python(&dir.join("x.py")));
    cmd.args(["-c", BOOT, HELPER]).current_dir(dir).env("PYTHONIOENCODING", "utf-8").env("PYTHONUNBUFFERED", "1");
    cmd
}

/// The helper resolves links; this gives paths as the rest of Dewim writes them.
fn as_opened(root: &Path) -> impl Fn(&Json) -> PathBuf {
    let (root, real) = (root.to_owned(), os::canonicalize(root).unwrap_or(root.to_owned()));
    move |path| {
        let path = PathBuf::from(path.as_str().unwrap_or(""));
        path.strip_prefix(&real).map(|rest| root.join(rest)).unwrap_or(path)
    }
}

fn names(n: &Json) -> Vec<String> {
    n.get("names").as_arr().unwrap_or(&[]).iter().filter_map(|n| n.as_str().map(str::to_owned)).collect()
}

fn place(n: &Json, path: &impl Fn(&Json) -> PathBuf) -> Option<(PathBuf, i64)> {
    let at = n.get("at").as_arr()?;
    Some((path(at.first()?), at.get(1)?.as_i64()?))
}

pub fn find(root: &Path, files: &[PathBuf], only: Option<&Path>) -> Vec<Suite> {
    let mut projects: BTreeMap<PathBuf, Vec<&Path>> = BTreeMap::new();
    let mut own_names: BTreeMap<PathBuf, bool> = BTreeMap::new();
    for file in files.iter().filter(|f| f.extension().is_some_and(|e| e == "py")) {
        let dir = project(root, file);
        if is_test(file) || *own_names.entry(dir.clone()).or_insert_with(|| names_files(&dir)) {
            projects.entry(dir).or_default().push(file);
        }
    }
    projects.into_iter().map(|(dir, files)| {
        let files: Vec<Json> = files.iter().map(|f| f.to_string_lossy().into_owned().into()).collect();
        let mut ask = obj! { "do" => "find", "files" => files.clone() };
        if let (Json::Obj(m), true) = (&mut ask, only.is_some()) {
            m.insert("only".into(), files.into());
        }
        let mut suite = Suite { runner: "python", dir: dir.clone(), ..Suite::default() };
        match look(&mut command(&dir), &ask.to_string()) {
            Ok((code, out, notes)) => {
                let path = as_opened(root);
                for n in &notes {
                    let file = path(n.get("file"));
                    // A project inside this one lists its own.
                    if project(root, &file) != dir {
                        continue;
                    }
                    if n.get("state").as_str() == Some("failed") {
                        let line = place(n, &path).filter(|(p, _)| *p == file).map(|(_, l)| l);
                        suite.broken.push((file, cut(n.get("message").as_str().unwrap_or("")), line));
                    } else {
                        suite.tests.push(Test { file, names: names(n), line: n.get("line").as_i64(), group: n.get("group").as_bool() == Some(true) });
                    }
                }
                // 5: pytest found no tests.
                if notes.is_empty() && !matches!(code, Some(0 | 5)) {
                    suite.problem = Some(format!("Python couldn't list the tests:\n{}", tail(&out)));
                }
            }
            Err(e) => suite.problem = Some(if e.ends_with("isn't installed.") { "Python 3 was not found. Install it with: sudo pacman -S python".into() } else { e }),
        }
        suite
    }).collect()
}

pub fn run(run: &Run, root: &Path, dir: &Path, items: Items) -> Result<(), String> {
    let text = |p: &Path| Json::from(p.to_string_lossy().into_owned());
    let all: Vec<Json> = walk(dir).iter().filter(|f| is_test(f) && project(root, f) == dir).map(|f| text(f)).collect();
    let items = items.map_or(Json::Null, |list| list.into_iter().map(|(f, n)| Json::Arr(vec![text(&f), n.into()])).collect::<Vec<_>>().into());
    let ask = obj! { "do" => "run", "files" => all, "items" => items };
    let path = as_opened(root);
    let mut any = false;
    let mut last = String::new();
    let code = run.program(&mut command(dir), &ask.to_string(), true, |s| match s {
        Said::Line(l) => {
            last += &l;
            if last.len() > 64 * 1024 {
                last = last.split_off(last.floor_char_boundary(32 * 1024));
            }
        }
        Said::Note(n) => {
            any = true;
            let Some(state) = state(n.get("state").as_str()) else { return };
            run.outcome(Outcome {
                file: path(n.get("file")), names: names(&n), line: None, state, ms: n.get("ms").as_f64(),
                message: n.get("message").as_str().unwrap_or("").into(), at: place(&n, &path),
            });
        }
    })?;
    match code {
        Some(0 | 1 | 5) => Ok(()),
        Some(2) if any => Ok(()), // files that couldn't be loaded, which it said
        None if run.stopped.load(SeqCst) => Ok(()),
        None => Err("Python crashed while it ran the tests. The output says more.".into()),
        Some(_) => Err(format!("Python couldn't run the tests:\n{}", tail(&last))),
    }
}
