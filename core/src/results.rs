//! Results of programs (numbers, tables and figures) that reports show.
//! results.py saves them as plain files in the project's results folder. This
//! finds them, and says where they are used and whether their code has changed.

use crate::{files, jupyter, latex, office::crypto, os, search, tool, trust, Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Component, Path, PathBuf},
};

/// `import dewim` in the programs that Dewim runs.
const HELPER: &str = include_str!("results.py");
const FIRST: &str = include_str!("results_first.py");
const MAX_FILE: u64 = 20 * 1024 * 1024;

pub type Entries = BTreeMap<String, Json>;

pub fn handle(cmd: &str, a: &Json) -> Res {
    let root = a.get("root").as_str().map(Path::new);
    match cmd {
        "get" => {
            let from = Path::new(a.str_arg("path")?).parent().unwrap_or(Path::new("/"));
            let Some(folder) = find(from, root) else { return Ok(Json::Null) };
            let entries = load(&folder)?;
            let shown = |(name, e): (&String, &Json)| (name.clone(), show(&folder, e));
            Ok(obj! { "folder" => text(&folder), "entries" => Json::Obj(entries.iter().map(shown).collect()) })
        }
        "list" => {
            let root = root.ok_or("Open a folder first.")?;
            let from = a.get("path").as_str().and_then(|p| Path::new(p).parent()).filter(|p| p.starts_with(root)).unwrap_or(root);
            list(root, find(from, Some(root)).or_else(|| find(root, Some(root))), a.get("open"))
        }
        "setup" => {
            let path = Path::new(a.str_arg("path")?);
            let folder = find(path.parent().unwrap_or(Path::new("/")), root).ok_or("There are no results yet.")?;
            setup(path, &folder, a.get("open"))
        }
        // A copy of the helper for the project, so that its programs also run without Dewim.
        "helper" => {
            let path = Path::new(a.str_arg("folder")?).join("dewim.py");
            let made = fs::File::options().write(true).create_new(true).open(&path);
            made.and_then(|mut f| std::io::Write::write_all(&mut f, HELPER.as_bytes())).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => "This folder already has a dewim.py.".to_string(),
                _ => e.to_string(),
            })?;
            Ok(text(&path).into())
        }
        _ => Err(format!("unknown command results.{cmd}")),
    }
}

fn text(p: &Path) -> String {
    os::path_text(p)
}

/// PYTHONPATH with the helper at its end, for Python programs that Dewim starts.
pub fn python_path() -> Option<(&'static str, String)> {
    let dir = helper_dir().ok()?;
    let old = env::var("PYTHONPATH").ok().filter(|p| !p.is_empty()).unwrap_or_default();
    let old = env::split_paths(&old).filter(|_| !old.is_empty());
    Some(("PYTHONPATH", env::join_paths(old.chain([dir])).ok()?.into_string().ok()?))
}

/// The folder with this version of the helper.
fn helper_dir() -> Result<PathBuf, String> {
    let dir = os::own_folder("XDG_DATA_HOME", ".local/share").ok_or("HOME is not set.")?.join("python");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for (name, code) in [("_dewim_results.py", HELPER), ("dewim.py", FIRST)] {
        let path = dir.join(name);
        if fs::read(&path).ok().as_deref() != Some(code.as_bytes()) {
            files::write_atomic(&path, code.as_bytes())?;
        }
    }
    Ok(dir)
}

/// The results folder for a file in `from`: the nearest one above it, as in
/// results.py, or else one in a folder directly below `root`.
pub fn find(from: &Path, root: Option<&Path>) -> Option<PathBuf> {
    let results = |dir: &Path| Some(dir.join("results")).filter(|r| r.join("dewim.json").is_file());
    let home = os::home();
    let above = from.ancestors().skip(1).take_while(|d| d.parent().is_some() && Some(*d) != home.as_deref());
    results(from).or_else(|| above.into_iter().find_map(results)).or_else(|| {
        let mut dirs: Vec<_> = fs::read_dir(root?).ok()?.flatten().map(|e| e.path()).collect();
        dirs.sort();
        dirs.iter().find_map(|d| results(d))
    })
}

/// Everything in dewim.json. In a trusted folder, values.tex and the tables
/// are made again first if another program wrote the file.
pub fn load(folder: &Path) -> Result<Entries, String> {
    let path = folder.join("dewim.json");
    let bad = |e: String| format!("{} can't be read: {e}", text(&path));
    let meta = fs::metadata(&path).map_err(|e| bad(e.to_string()))?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return Err(bad("it is too large".into()));
    }
    let json = Json::parse(&fs::read_to_string(&path).map_err(|e| bad(e.to_string()))?).map_err(bad)?;
    let Json::Obj(mut entries) = json else { return Err(bad("it must hold a JSON object".into())) };
    entries.retain(|name, e| is_name(name) && matches!(e, Json::Obj(_)));
    if files::mtime(&folder.join("values.tex")) < files::mtime(&path) && trust::is_trusted(&text(folder)) {
        build(folder)?;
    }
    Ok(entries)
}

/// Make values.tex and the tables from dewim.json.
fn build(folder: &Path) -> Result<(), String> {
    let python = jupyter::installed_python().ok_or_else(jupyter::no_python)?;
    let mut cmd = os::command(python);
    cmd.arg("-I");
    if cfg!(windows) {
        cmd.args(["-X", "utf8"]); // for the names in its messages
    }
    let made = tool::run(cmd.arg(helper_dir()?.join("_dewim_results.py")).arg(folder), "results", 20);
    made.map(|_| ()).map_err(|e| e.lines().last().unwrap_or("The results couldn't be written for LaTeX.").to_string())
}

/// The same rule as NAME in results.py.
pub fn is_name(s: &str) -> bool {
    let b = s.as_bytes();
    b.first().is_some_and(u8::is_ascii_alphanumeric)
        && (0..b.len()).all(|i| match b[i] {
            b'.' | b'-' => b.get(i + 1).is_some_and(u8::is_ascii_alphanumeric),
            c => c == b'_' || c.is_ascii_alphanumeric(),
        })
}

/// The first of a figure's files with one of these endings.
pub fn image(folder: &Path, entry: &Json, kinds: &[&str]) -> Option<PathBuf> {
    // Only files in the results folder itself.
    let plain = |f: &&Path| f.components().count() == 1 && matches!(f.components().next(), Some(Component::Normal(_)));
    let files: Vec<&Path> = entry.get("files").as_arr()?.iter().filter_map(Json::as_str).map(Path::new).filter(plain).collect();
    let file = kinds.iter().find_map(|k| files.iter().find(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case(k))))?;
    Some(folder.join(file)).filter(|p| p.is_file())
}

/// What the interface needs to show a result.
fn show(folder: &Path, e: &Json) -> Json {
    let picture = image(folder, e, &["png", "svg", "jpg", "jpeg"]);
    // LaTeX prefers the PDF, so a new one counts, too.
    let mtime = [&picture, &image(folder, e, &["pdf"])].into_iter().flatten().filter_map(|p| files::mtime(p)).max();
    // Any program can write the file, so only what is as expected goes on.
    let list = |v: &Json| v.as_arr().map(<[Json]>::to_vec);
    let rows = list(e.get("rows")).map(|rows| rows.into_iter().filter(|r| r.as_arr().is_some()).collect::<Vec<_>>());
    obj! {
        "type" => kind(e), "text" => words(e), "columns" => list(e.get("columns")), "rows" => rows,
        "right" => list(e.get("right")), "mtime" => mtime, "image" => picture.map(|p| text(&p)),
    }
}

pub fn kind(e: &Json) -> &'static str {
    match e.get("type").as_str() {
        Some("table") => "table",
        Some("figure") => "figure",
        _ => "value",
    }
}

/// The text of a value. A program in another language may give only the number.
pub fn words(e: &Json) -> String {
    match (e.get("text"), e.get("value")) {
        (Json::Str(s), _) | (Json::Null, Json::Str(s)) => s.clone(),
        (Json::Null, Json::Null) => String::new(),
        (Json::Null, v) | (v, _) => v.to_string(),
    }
}

/// The lines that a LaTeX document still needs before \\result works in it.
fn setup(path: &Path, folder: &Path, open: &Json) -> Res {
    let main = latex::find_root(path)?;
    let sources = latex::sources(&main, open);
    if sources.iter().flat_map(|(_, s)| s.lines()).any(|l| latex::code(l).contains("results/values")) {
        return Ok(Json::Arr(vec![]));
    }
    let src = sources.first().map_or("", |(_, s)| s.as_str());
    let begin = src.lines().position(|l| latex::code(l).contains("\\begin{document}"));
    let begin = begin.ok_or("The main document has no \\begin{document}, so there is no place to load the results.")?;
    let to = relative(main.parent().unwrap_or(Path::new("/")), &os::canonicalize(folder).map_err(|e| e.to_string())?);
    // The document still builds before the first run, and without Dewim.
    let mut lines = "\\providecommand\\result[1]{\\textbf{[no result: \\texttt{\\detokenize{#1}}]}}\n".to_string();
    if to != "results/" {
        lines += &format!("\\newcommand\\resultsdir{{{to}}}\n");
    }
    lines += &format!("\\InputIfFileExists{{{to}values.tex}}{{}}{{}}");
    Ok(Json::Arr(vec![obj! { "path" => text(&main), "line" => begin + 1, "text" => lines }]))
}

/// The way from one folder to another, with a slash at the end.
fn relative(from: &Path, to: &Path) -> String {
    let same = from.components().zip(to.components()).take_while(|(a, b)| a == b).count();
    if same == 0 {
        return text(to) + "/"; // another drive on Windows
    }
    let up = "../".repeat(from.components().count() - same);
    to.components().skip(same).fold(up, |path, c| path + &c.as_os_str().to_string_lossy() + "/")
}

// ---------- The list ----------

/// {folder, results: [{name, type, text, …, from, run, time, stale, uses: [{file, line}]}]}.
/// Results that a report asks for but nobody made have no type.
fn list(root: &Path, folder: Option<PathBuf>, open: &Json) -> Res {
    let entries = folder.as_deref().map_or(Ok(Entries::new()), load)?;
    let mut uses: BTreeMap<String, Vec<Json>> = BTreeMap::new();
    let all = search::handle("files", &obj! { "root" => text(root) })?;
    for file in all.as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str) {
        let path = root.join(file);
        let tex = match path.extension().and_then(|e| e.to_str()) {
            Some("tex" | "ltx") => true,
            Some("md" | "markdown") => false,
            _ => continue,
        };
        // The files that results.py made don't use anything.
        if folder.as_ref().is_some_and(|f| path.starts_with(f)) {
            continue;
        }
        let name = text(&path);
        let on_disk = || fs::metadata(&path).ok().filter(|m| m.is_file() && m.len() < MAX_FILE).and_then(|_| fs::read_to_string(&path).ok());
        let Some(content) = open.get(&name).as_str().map(str::to_owned).or_else(on_disk) else { continue };
        for (line, result) in used(&content, tex) {
            uses.entry(result).or_default().push(obj! { "file" => name.clone(), "line" => line });
        }
    }
    let names: BTreeSet<&String> = entries.keys().chain(uses.keys()).collect();
    let project = folder.as_deref().and_then(Path::parent);
    let rows = names.into_iter().map(|name| {
        let mut row = obj! { "name" => name, "uses" => uses.get(name).cloned().unwrap_or_default() };
        if let (Json::Obj(row), Some(e), Some(folder), Some(project)) = (&mut row, entries.get(name), &folder, project) {
            if let Json::Obj(shown) = show(folder, e) {
                row.extend(shown);
            }
            let from = e.get("from").as_str();
            row.insert("from".into(), from.into());
            row.insert("run".into(), from.and_then(|f| inside(project, f)).map(|p| text(&p)).into());
            row.insert("time".into(), e.get("time").clone());
            row.insert("stale".into(), stale(project, e, open).into());
        }
        row
    });
    Ok(obj! { "results" => rows.collect::<Vec<_>>(), "folder" => folder.as_deref().map(text) })
}

/// The results a report asks for, with their lines.
fn used(content: &str, tex: bool) -> Vec<(usize, String)> {
    let mut found = vec![];
    let mut fence: Option<&str> = None;
    for (i, line) in content.lines().enumerate() {
        let (line, start, end) = if tex { (latex::code(line), "\\result{", "}") } else { (line, "{{", "}}") };
        if !tex {
            // Code shows {{name}} as it is written.
            let mark = ["```", "~~~"].into_iter().find(|m| line.trim_start().starts_with(m));
            if fence.is_some() || mark.is_some() {
                fence = if fence.is_none() { mark } else if fence == mark { None } else { fence };
                continue;
            }
        }
        for (at, _) in line.match_indices(start) {
            let name = line[at + start.len()..].split(end).next().unwrap_or("");
            let in_code = !tex && line[..at].matches('`').count() % 2 == 1;
            if is_name(name) && !in_code && line[at + start.len() + name.len()..].starts_with(end) {
                found.push((i + 1, name.to_owned()));
            }
        }
    }
    found
}

/// A file of the project by its relative name, if it exists.
fn inside(project: &Path, name: &str) -> Option<PathBuf> {
    let plain = Path::new(name).components().all(|c| matches!(c, Component::Normal(_)));
    Some(project.join(name)).filter(|p| plain && p.is_file())
}

/// Why a result may be out of date, or None.
fn stale(project: &Path, e: &Json, open: &Json) -> Option<String> {
    let from = e.get("from").as_str();
    let Json::Obj(code) = e.get("code") else {
        // From another language, without fingerprints: go by the time.
        let path = inside(project, from?)?;
        let changed = files::mtime(&path)? / 1000 > e.get("time").as_f64()? as i64;
        return changed.then(|| format!("{} has changed since", from.unwrap_or("Its code")));
    };
    code.iter().find_map(|(name, was)| {
        let Some(path) = inside(project, name) else { return Some(format!("{name} is gone")) };
        let was = was.as_str()?;
        let same = if name.ends_with(".ipynb") {
            let content = open.get(&text(&path)).as_str().map(str::to_owned).or_else(|| fs::read_to_string(&path).ok())?;
            let cells = Json::parse(&content).ok()?;
            let cells = cells.get("cells").as_arr()?;
            cells.iter().any(|c| fingerprint(joined(c.get("source")).as_bytes()) == was)
        } else {
            fingerprint(&fs::read(&path).ok()?) == was
        };
        (!same).then(|| format!("{name} has changed since"))
    })
}

fn fingerprint(data: &[u8]) -> String {
    crypto::hex(&crypto::sha256(data)[..8])
}

/// Text in a notebook: a string, or a list of lines.
pub fn joined(v: &Json) -> String {
    match v {
        Json::Str(s) => s.clone(),
        Json::Arr(a) => a.iter().filter_map(Json::as_str).collect(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Output, Stdio};

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = env::temp_dir().join(format!("dewim results {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        for (f, body) in files {
            fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
            fs::write(dir.join(f), body).unwrap();
        }
        os::canonicalize(dir).unwrap()
    }

    fn python(file: &Path) -> std::process::Command {
        let mut c = os::command(jupyter::installed_python().unwrap());
        c.arg(file).current_dir(file.parent().unwrap()).envs(python_path()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn run(file: &Path) -> Output {
        python(file).output().unwrap()
    }

    fn row(list: &Json, name: &str) -> Json {
        list.get("results").as_arr().unwrap().iter().find(|r| r.get("name").as_str() == Some(name)).cloned().unwrap()
    }

    #[test]
    fn lists_results_with_their_uses_and_age() {
        let d = project("list", &[
            ("code/lib.py", "import dewim\ndef save(x): dewim.value('acc', x, '{:.1%}')\n"),
            ("code/tråin it.py", "import dewim, lib\nlib.save(0.93)\ndewim.table('scores', [{'m': 'a_b', 'f1': 0.5}])\n"),
            ("paper/main.tex", "\\result{acc} % \\result{hidden}\n\\result{gone} \\resultx{no}\n"),
            ("paper/notes.md", "{{acc}} `{{code}}` {{ spaced }}\n```\n{{fenced}}\n```\n{{acc}}\n"),
        ]);
        let main = d.join("code/tråin it.py");
        let out = run(&main);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(find(&d.join("paper"), None), Some(d.join("results")));
        let list = |open: Json| handle("list", &obj! { "root" => text(&d), "path" => text(&d.join("paper/main.tex")), "open" => open }).unwrap();
        let all = list(Json::Null);
        assert_eq!(all.get("results").as_arr().unwrap().len(), 3, "{all}");
        let acc = row(&all, "acc");
        assert_eq!((acc.get("text").as_str(), acc.get("from").as_str()), (Some("93.0%"), Some("code/tråin it.py")));
        assert_eq!(acc.get("run").as_str(), Some(&*text(&main)));
        assert!(acc.get("stale").is_null(), "{acc}");
        let lines: Vec<_> = acc.get("uses").as_arr().unwrap().iter().map(|u| u.get("line").as_i64().unwrap()).collect();
        assert_eq!(lines, [1, 1, 5]);
        assert!(row(&all, "gone").get("type").is_null());
        assert_eq!(row(&all, "scores").get("rows").to_string(), "[[\"a_b\",\"0.5\"]]");
        // Unsaved text counts, and so does a change in a module that the program uses.
        let unsaved = list(obj! { text(&d.join("paper/main.tex")) => "\\result{new}" });
        assert!(unsaved.get("results").as_arr().unwrap().iter().any(|r| r.get("name").as_str() == Some("new")));
        fs::write(d.join("code/lib.py"), "").unwrap();
        let all = list(Json::Null);
        assert_eq!(row(&all, "acc").get("stale").as_str(), Some("code/lib.py has changed since"));
        assert!(row(&all, "scores").get("stale").is_null());
        fs::remove_file(&main).unwrap();
        assert_eq!(row(&list(Json::Null), "scores").get("stale").as_str(), Some("code/tråin it.py is gone"));
        assert!(row(&list(Json::Null), "scores").get("run").is_null());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn many_programs_can_save_at_once() {
        let d = project("race", &[("w.py", "import dewim, sys, threading\nn = sys.argv[1]\n\
            t = [threading.Thread(target=lambda i=i: dewim.value(f'v{n}_{i}', i)) for i in range(8)]\n[x.start() for x in t]; [x.join() for x in t]\n")]);
        let all: Vec<_> = (0..6).map(|n| python(&d.join("w.py")).arg(n.to_string()).spawn().unwrap()).collect();
        for c in all {
            let out = c.wait_with_output().unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        assert_eq!(load(&d.join("results")).unwrap().len(), 48);
        let tex = fs::read_to_string(d.join("results/values.tex")).unwrap();
        assert_eq!(tex.matches("\\expandafter").count(), 48);
        let left: Vec<_> = fs::read_dir(d.join("results")).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left.len(), 2, "{left:?}");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn never_takes_the_place_of_other_files_or_modules() {
        let d = project("own", &[
            ("a/dewim.py", "mine = 1"), ("a/x.py", "import dewim; assert dewim.mine; assert not hasattr(dewim, 'value')"),
            ("b/site/dewim/__init__.py", "mine = 2"),
            ("b/x.py", "import sys; sys.path.append('site'); import dewim; assert dewim.mine == 2"),
            ("c/dewim/readme", "only a folder"), ("c/x.py", "import dewim; dewim.value('one', 1)"),
            ("results/plot.png", "by hand"), ("results/scores.tex", "by hand"),
            ("d/x.py", "import dewim\nopen('new.png', 'w').write('x')\n\
                for f in (lambda: dewim.figure('plot', 'new.png'), lambda: dewim.table('scores', [[1]])):\n    try: f()\n    except FileExistsError: print('kept')\n\
                dewim.figure('plot', '../results/plot.png')\n"),
        ]);
        for f in ["a/x.py", "b/x.py", "c/x.py"] {
            let out = run(&d.join(f));
            assert!(out.status.success(), "{f} {out:?}");
        }
        let out = run(&d.join("d/x.py"));
        assert_eq!(String::from_utf8_lossy(&out.stdout).lines().collect::<Vec<_>>(), ["kept", "kept"], "{out:?}");
        assert_eq!(fs::read_to_string(d.join("results/plot.png")).unwrap(), "by hand");
        assert_eq!(fs::read_to_string(d.join("results/scores.tex")).unwrap(), "by hand");
        let entries = load(&d.join("results")).unwrap();
        assert_eq!(entries.keys().collect::<Vec<_>>(), ["one", "plot"]);
        // A broken file is never overwritten.
        fs::write(d.join("results/dewim.json"), "{broken").unwrap();
        assert!(!run(&d.join("c/x.py")).status.success() && load(&d.join("results")).is_err());
        assert_eq!(fs::read_to_string(d.join("results/dewim.json")).unwrap(), "{broken");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn other_languages_write_only_the_json() {
        let d = project("json", &[("results/dewim.json", r#"{"n": {"value": 12}, "p": {"text": "5 % & more"},
            "t": {"type": "table", "columns": ["a"], "rows": [["x_1"], "bad", ["1", "2"]]}, "bad name": {"text": "x"},
            "f": {"type": "figure", "files": ["../../etc/x.png", "f.png"]}, "s": "not an entry", "r": {"text": "1", "from": "sim.R", "time": 1000}}"#),
            ("sim.R", ""), ("results/f.png", "")]);
        let folder = d.join("results");
        assert!(build(&folder).unwrap_err().contains("doesn't hold results"));
        let good = fs::read_to_string(folder.join("dewim.json")).unwrap().replace("\"s\": \"not an entry\",", "");
        fs::write(folder.join("dewim.json"), good).unwrap();
        build(&folder).unwrap();
        let tex = fs::read_to_string(folder.join("values.tex")).unwrap();
        assert!(tex.contains("dewim@n\\endcsname{12}") && tex.contains("{5 \\% \\& more}") && !tex.contains("bad name"), "{tex}");
        assert!(tex.contains("{\\resultsdir f.png}") && !tex.contains("etc"));
        assert!(fs::read_to_string(folder.join("t.tex")).unwrap().contains("1 & 2 \\\\"));
        let entries = load(&folder).unwrap();
        assert_eq!((words(&entries["n"]).as_str(), words(&entries["p"]).as_str()), ("12", "5 % & more"));
        assert_eq!(image(&folder, &entries["f"], &["pdf", "png"]), Some(folder.join("f.png")));
        assert_eq!(stale(&d, &entries["r"], &Json::Null).as_deref(), Some("sim.R has changed since"));
        assert_eq!(show(&folder, &entries["t"]).get("rows").to_string(), r#"[["x_1"],["1","2"]]"#);
        assert!(show(&folder, &obj! { "type" => "table", "columns" => "ab", "rows" => "cd" }).get("columns").is_null());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cells_are_known_by_their_code() {
        let cell = "import dewim\ndewim.value('x', 1)";
        let print = fingerprint(cell.as_bytes());
        let e = obj! { "from" => "n.ipynb", "code" => obj! { "n.ipynb" => print } };
        let notebook = |code: Vec<&str>| obj! { "cells" => vec![obj! { "source" => "other" }, obj! { "source" => code }] }.to_string();
        let d = project("cell", &[("n.ipynb", &notebook(vec!["import dewim\n", "dewim.value('x', 1)"]))]);
        assert_eq!(stale(&d, &e, &Json::Null), None);
        let open = obj! { text(&d.join("n.ipynb")) => notebook(vec!["x = 2"]) };
        assert_eq!(stale(&d, &e, &open).as_deref(), Some("n.ipynb has changed since"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn sets_up_a_document() {
        let d = project("setup", &[
            ("results/dewim.json", "{}"), ("main.tex", "\\documentclass{article}\n\\input{parts/a}\n\\begin{document}\n"), ("parts/a.tex", ""),
            ("paper/p.tex", "\\documentclass{article}\n% results/values\n\\begin{document}\n"),
        ]);
        let edits = |file: &str, open: Json| handle("setup", &obj! { "path" => text(&d.join(file)), "root" => text(&d), "open" => open });
        let e = edits("parts/a.tex", Json::Null).unwrap().as_arr().unwrap()[0].clone();
        assert_eq!((e.get("path").as_str(), e.get("line").as_i64()), (Some(&*text(&d.join("main.tex"))), Some(3)));
        assert!(e.get("text").as_str().unwrap().ends_with("\n\\InputIfFileExists{results/values.tex}{}{}"));
        let e = edits("paper/p.tex", Json::Null).unwrap().to_string();
        assert!(e.contains("resultsdir{../results/}") && e.contains("{../results/values.tex}"), "{e}");
        let open = obj! { text(&d.join("parts/a.tex")) => "\\input{results/values.tex}" };
        assert_eq!(edits("main.tex", open).unwrap(), Json::Arr(vec![]));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn a_program_keeps_its_own_python_path() {
        let d = project("path", &[("lib/mine.py", "x = 7"), ("run.py", "import mine, dewim\nprint(mine.x, dewim.value('a', 1))\n")]);
        let (name, all) = python_path().unwrap();
        let all = env::join_paths([d.join("lib")].into_iter().chain(env::split_paths(&all))).unwrap();
        let out = python(&d.join("run.py")).env(name, all).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "7 1", "{out:?}");
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn another_drive_has_no_way_back() {
        assert_eq!(relative(Path::new("C:/a/b"), Path::new("D:/x/results")), "D:/x/results/");
        assert_eq!(relative(Path::new("C:/a/b"), Path::new("C:/a/results")), "../results/");
    }

    #[test]
    fn names() {
        for good in ["a", "A1", "top_1.a-b", "a__b", "a_", "1x"] {
            assert!(is_name(good), "{good}");
        }
        for bad in ["", "_a", "a.", "a--b", "a b", "é", "a/b", "-a", "a._b"] {
            assert!(!is_name(bad), "{bad}");
        }
    }
}
