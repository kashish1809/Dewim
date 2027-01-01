//! LaTeX: build with latexmk, read the log, and SyncTeX jumps in both directions.

use crate::{os::{self, Start}, tool::Group, Json, Res};
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    fs,
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::Duration,
};

struct Running {
    /// latexmk and all it started, such as pdflatex.
    group: Group,
    cancelled: bool,
}

/// Builds in progress, by main document.
static BUILDS: Mutex<BTreeMap<PathBuf, Running>> = Mutex::new(BTreeMap::new());

fn builds() -> MutexGuard<'static, BTreeMap<PathBuf, Running>> {
    BUILDS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "build" => build(a.str_arg("path")?, a.get("engine").as_str().unwrap_or("pdf")),
        "cancel" => cancel(a.get("path").as_str()),
        "clean" => clean(a.str_arg("path")?),
        "forward" => forward(
            a.str_arg("tex")?,
            a.int_arg("line")?,
            a.get("col").as_i64().unwrap_or(1),
            a.str_arg("pdf")?,
        ),
        "inverse" => {
            let num = |k: &str| a.get(k).as_f64().ok_or_else(|| format!("missing number argument '{k}'"));
            inverse(a.str_arg("pdf")?, a.int_arg("page")?, num("x")?, num("y")?)
        }
        "word_count" => word_count(a.str_arg("path")?),
        _ => Err(format!("unknown command latex.{cmd}")),
    }
}

/// Stop all builds.
pub fn shutdown() {
    let _ = cancel(None);
}

/// A program of TeX Live or MiKTeX, in PATH or, on Windows, where they are installed: a Dewim that
/// was open during that doesn't know the new PATH yet.
pub(crate) fn program(name: &str) -> Option<PathBuf> {
    let found = os::find(name);
    #[cfg(windows)]
    let found = found.or_else(|| {
        let base = |variable: &str| std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
        let mut dirs: Vec<PathBuf> = base("LOCALAPPDATA").map(|b| b.join("Programs")).into_iter().chain(base("ProgramFiles"))
            .map(|b| b.join("MiKTeX/miktex/bin/x64")).collect();
        let mut years: Vec<PathBuf> = fs::read_dir("C:/texlive").into_iter().flatten().flatten().map(|e| e.path()).collect();
        years.sort();
        dirs.extend(years.iter().rev().map(|y| y.join("bin/windows")));
        os::find_in(name, &dirs)
    });
    found
}

/// To run such a program. On Windows the others beside it may be missing from PATH, and it needs them.
pub(crate) fn command(program: &Path) -> Command {
    let mut c = os::command(program);
    if let (true, Some(dir)) = (cfg!(windows), program.parent().filter(|d| d.is_absolute())) {
        let mut dirs = os::search_path();
        dirs.insert(0, dir.to_owned());
        if let Ok(path) = std::env::join_paths(dirs) {
            c.env("PATH", path);
        }
    }
    c
}

/// The same by name. A script, which MiKTeX leaves to a Perl that it doesn't have, says what is missing.
fn script(name: &str) -> Result<Command, String> {
    let Some(path) = program(name).filter(|_| cfg!(windows)) else { return Ok(os::command(name)) };
    if is_miktex(&path) && os::find("perl").is_none() {
        return Err(format!("MiKTeX's {name} needs Perl, which isn't installed. Install it with: {} and start Dewim again.", os::install("perl", "StrawberryPerl.StrawberryPerl")));
    }
    Ok(command(&path))
}

/// TeX wraps the lines of its log at 79 columns, unless the variable max_print_line says otherwise.
/// MiKTeX has an option for that instead, which others don't know.
pub(crate) fn long_lines(program: &Path) -> Option<&'static str> {
    is_miktex(program).then_some("--max-print-line=10000")
}

fn is_miktex(program: &Path) -> bool {
    cfg!(windows) && program.iter().any(|d| d.eq_ignore_ascii_case("miktex"))
}

fn start_error(prog: &str, package: &str, e: std::io::Error) -> String {
    if e.kind() == ErrorKind::NotFound {
        format!("{prog} is not installed. Install it with: {}", os::install(package, "MiKTeX.MiKTeX"))
    } else {
        format!("Could not start {prog}: {e}")
    }
}

/// latexmk in the document's folder. It would run any Perl in a latexmkrc of
/// that folder, so opening a stranger's project could run code: only the
/// user's own rc file is read.
fn latexmk(root: &Path) -> Result<Command, String> {
    let mut c = script("latexmk")?;
    c.arg("-norc");
    if let Some(home) = os::home() {
        let rc = [home.join(".config/latexmk/latexmkrc"), home.join(".latexmkrc")];
        if let Some(rc) = rc.iter().find(|p| p.is_file()) {
            c.arg("-r").arg(rc);
        }
    }
    c.current_dir(root.parent().unwrap_or(Path::new("/"))).stdin(Stdio::null());
    Ok(c)
}

/// "./name.tex", so a name starting with "-" is not read as an option.
fn dot_name(root: &Path) -> OsString {
    let mut name = OsString::from("./"); // TeX wants this slash on Windows too
    name.push(root.file_name().unwrap_or_default());
    name
}

fn build(path: &str, engine: &str) -> Res {
    let engine = match engine {
        "pdf" => "-pdf",
        "xelatex" => "-pdfxe",
        "lualatex" => "-pdflua",
        _ => return Err(format!("unknown LaTeX engine {engine}")),
    };
    let root = find_root(Path::new(path))?;
    let mut cmd = latexmk(&root)?;
    cmd.args([engine, "-interaction=nonstopmode", "-file-line-error", "-synctex=1"])
        .arg("-latexoption=-no-shell-escape");
    let long = long_lines(Path::new(cmd.get_program())).map(|o| format!("-latexoption={o}"));
    cmd.args(long).arg(dot_name(&root))
        .env("max_print_line", "10000")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.own_group();

    let mut child = {
        let mut running = builds();
        if running.contains_key(&root) {
            return Err("This document is already being built.".into());
        }
        let child = cmd.spawn().map_err(|e| start_error("latexmk", "texlive-binextra", e))?;
        running.insert(root.clone(), Running { group: Group::of(&child), cancelled: false });
        child
    };
    let stderr = child.stderr.take().map(|s| thread::spawn(move || read_all(s)));
    let mut output = child.stdout.take().map(read_all).unwrap_or_default();
    output += &stderr.and_then(|t| t.join().ok()).unwrap_or_default();
    // Reap under the lock, so cancel() never signals a recycled process id.
    let (success, cancelled) = loop {
        let mut running = builds();
        match child.try_wait() {
            Ok(None) => {}
            done => {
                let cancelled = running.remove(&root).is_some_and(|r| r.cancelled);
                break (matches!(done, Ok(Some(s)) if s.success()), cancelled);
            }
        }
        drop(running);
        thread::sleep(Duration::from_millis(10));
    };
    if cancelled {
        return Err("Build stopped.".into());
    }

    let log = fs::read(root.with_extension("log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut problems = parse_log(&log, &root);
    // A .blg from before the bibliography was removed no longer matters.
    let aux = fs::read(root.with_extension("aux")).unwrap_or_default();
    if log.contains("biblatex.sty") || String::from_utf8_lossy(&aux).contains("\\bibdata{") {
        let blg = fs::read(root.with_extension("blg")).unwrap_or_default();
        for p in parse_blg(&String::from_utf8_lossy(&blg), &root) {
            // LaTeX already reports a missing entry, at the line that cites it.
            let key = p.message.strip_prefix(NO_ENTRY).map(|k| k.split(['"', '\'']).nth(1).unwrap_or(k));
            if !key.is_some_and(|k| problems.iter().any(|q| q.message.contains(&format!("`{k}'")) || q.message.contains(&format!("'{k}'")))) {
                problems.push(p);
            }
        }
        problems.sort_by_key(|p| !p.error);
    }
    if !success && !problems.iter().any(|p| p.error) {
        let why = output.lines().rev().find(|l| l.contains("rror") || l.contains("not found")).unwrap_or("The build failed. See the log.");
        problems.insert(0, Problem { error: true, file: root.clone(), line: 1, message: why.trim().to_string() });
    }
    let pdf = root.with_extension("pdf");
    Ok(obj! {
        "ok" => success,
        "pdf" => pdf.is_file().then(|| text(&pdf)),
        "problems" => problems.into_iter().map(|p| obj! {
            "severity" => if p.error { "error" } else { "warning" },
            "file" => text(&p.file),
            "line" => p.line,
            "message" => p.message,
        }).collect::<Vec<_>>(),
        "log" => tail(if log.is_empty() { &output } else { &log }, 20_000),
    })
}

fn read_all(mut r: impl Read) -> String {
    let mut b = vec![];
    let _ = r.read_to_end(&mut b);
    String::from_utf8_lossy(&b).into_owned()
}

fn text(p: &Path) -> String {
    os::path_text(p)
}

fn tail(s: &str, max: usize) -> &str {
    let mut i = s.len().saturating_sub(max);
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

/// Stop the build of the given document, or every build without a path.
fn cancel(path: Option<&str>) -> Res {
    let root = path.map(|p| find_root(Path::new(p))).transpose()?;
    let mut stopped = 0;
    for (_, r) in builds().iter_mut().filter(|(k, _)| root.as_ref().is_none_or(|r| r == *k)) {
        r.cancelled = true;
        r.group.kill();
        stopped += 1;
    }
    Ok(stopped.into())
}

/// Not .bbl: some projects come with one and no .bib file to rebuild it from.
const GENERATED: &[&str] = &[
    "aux", "bcf", "blg", "fdb_latexmk", "fls", "idx", "ilg", "ind", "lof", "log", "lot", "nav", "out", "run.xml", "snm",
    "synctex.gz", "toc", "vrb", "xdv",
];

/// Remove the files a build leaves behind, but keep the PDF.
fn clean(path: &str) -> Res {
    let root = find_root(Path::new(path))?;
    if builds().contains_key(&root) {
        return Err("This document is being built. Stop the build first.".into());
    }
    // Not `latexmk -c`: it silently skips names with spaces.
    let dir = root.parent().unwrap_or(Path::new("/"));
    let written = fs::read(root.with_extension("fls")).unwrap_or_default();
    for line in String::from_utf8_lossy(&written).lines() {
        // Chapters read with \include have their own .aux file.
        if let Some(f) = line.strip_prefix("OUTPUT ").filter(|f| f.ends_with(".aux")) {
            let f = clean_path(&dir.join(f));
            if f.starts_with(dir) {
                let _ = fs::remove_file(f);
            }
        }
    }
    for ext in GENERATED {
        let _ = fs::remove_file(root.with_extension(ext));
    }
    Ok(Json::Null)
}

// ---------- Main document ----------

pub(crate) fn find_root(path: &Path) -> Result<PathBuf, String> {
    let start = os::canonicalize(path).map_err(|e| format!("{}: {e}", text(path)))?;
    let mut file = start.clone();
    let mut seen = HashSet::new();
    while seen.insert(file.clone()) {
        let src = String::from_utf8_lossy(&fs::read(&file).map_err(|e| e.to_string())?).into_owned();
        let dir = file.parent().unwrap_or(Path::new("/")).to_path_buf();
        if let Some(root) = src.lines().take(30).find_map(magic_root) {
            let p = dir.join(root);
            return os::canonicalize(&p)
                .or_else(|_| os::canonicalize(with_tex(&p)))
                .map_err(|_| format!("The main document {root}, named in {}, does not exist.", text(&file)));
        }
        if has_class(&src) {
            return Ok(file);
        }
        // Go up to the file that includes this one; prefer a real main document.
        let mut parents: Vec<(bool, PathBuf)> = [Some(dir.as_path()), dir.parent()]
            .into_iter()
            .flatten()
            .flat_map(tex_files)
            .filter(|p| !seen.contains(p))
            .filter_map(|p| {
                let src = String::from_utf8_lossy(&fs::read(&p).ok()?).into_owned();
                includes(&src, p.parent()?, &file).then(|| (!has_class(&src), p))
            })
            .collect();
        parents.sort();
        match parents.into_iter().next() {
            Some((_, p)) => file = p,
            None => break,
        }
    }
    Err(format!(
        "No main document found for {}. Add a first line such as: % !TEX root = main.tex",
        start.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// The value of a `% !TEX root = main.tex` line.
fn magic_root(line: &str) -> Option<&str> {
    let s = line.trim().strip_prefix('%')?.trim_start();
    let s = s.get(..4).filter(|t| t.eq_ignore_ascii_case("!tex")).map(|_| s[4..].trim_start())?;
    let s = s.get(..4).filter(|t| t.eq_ignore_ascii_case("root")).map(|_| s[4..].trim_start())?;
    s.strip_prefix('=').map(str::trim).filter(|s| !s.is_empty())
}

/// The line without its comment.
pub(crate) fn code(line: &str) -> &str {
    let b = line.as_bytes();
    let end = (0..b.len()).find(|&i| b[i] == b'%' && (i == 0 || b[i - 1] != b'\\'));
    &line[..end.unwrap_or(b.len())]
}

fn has_class(src: &str) -> bool {
    src.lines().any(|l| code(l).contains("\\documentclass"))
}

fn tex_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else { return vec![] };
    entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "tex") && p.is_file()).collect()
}

fn with_tex(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".tex");
    s.into()
}

fn includes(src: &str, dir: &Path, target: &Path) -> bool {
    src.lines().map(code).any(|l| {
        ["\\input", "\\include", "\\subfile"].iter().any(|c| {
            l.match_indices(c).any(|(i, _)| {
                let rest = l[i + c.len()..].trim_start();
                let Some(name) = rest.strip_prefix('{').and_then(|r| r.split('}').next()) else { return false };
                let p = dir.join(name.trim().trim_matches('"'));
                // Paths are relative to the main document, which may be one folder up.
                let up = dir.parent().map(|d| d.join(name.trim()));
                [Some(p), up].into_iter().flatten().any(|p| {
                    [with_tex(&p), p].iter().any(|p| os::canonicalize(p).is_ok_and(|p| p == target))
                })
            })
        })
    })
}

/// The main document and the files it reads with \input and the like, with
/// their text. `open` has the text of files that are open and maybe not saved.
pub(crate) fn sources(main: &Path, open: &Json) -> Vec<(PathBuf, String)> {
    let dir = main.parent().unwrap_or(Path::new("/"));
    let mut found: Vec<(PathBuf, String)> = vec![];
    let mut next = vec![main.to_path_buf()];
    while let Some(path) = next.pop() {
        if found.len() > 200 || found.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let on_disk = || Some(String::from_utf8_lossy(&fs::read(&path).ok()?).into_owned());
        let Some(src) = open.get(&text(&path)).as_str().map(str::to_owned).or_else(on_disk) else { continue };
        for line in src.lines().map(code) {
            for (at, _) in line.match_indices('\\') {
                let Some((name, rest)) = line[at + 1..].split_once('{') else { continue };
                if ["input", "include", "subfile"].contains(&name.trim_end()) {
                    let file = clean_path(&dir.join(rest.split('}').next().unwrap_or("").trim().trim_matches('"')));
                    next.extend([with_tex(&file), file].into_iter().find(|p| p.is_file()));
                }
            }
        }
        found.push((path, src));
    }
    found
}

// ---------- Log ----------

struct Problem {
    error: bool,
    file: PathBuf,
    line: u32,
    message: String,
}

fn parse_log(log: &str, root: &Path) -> Vec<Problem> {
    read_log(log, root, cfg!(windows))
}

/// `bare`: whether names may start with a letter: MiKTeX writes "(main.tex" for "(./main.tex", and "(C:\\…".
fn read_log(log: &str, root: &Path, bare: bool) -> Vec<Problem> {
    let dir = root.parent().unwrap_or(Path::new("/"));
    let mut out: Vec<Problem> = vec![];
    let mut open: Vec<Option<PathBuf>> = vec![]; // files TeX has open, one entry per "("
    let mut lines = log.lines().peekable();
    while let Some(line) = lines.next() {
        let current = || open.iter().rev().flatten().next().cloned().unwrap_or_else(|| root.to_path_buf());
        if let Some((file, n, msg)) = file_line_error(line) {
            let mut message = msg.to_string();
            // The context line stops right after the unknown command, so name it.
            if let Some((_, at)) = skip_context(&mut lines).filter(|_| msg.starts_with("Undefined control sequence")) {
                if let Some(i) = at.rfind('\\') {
                    message = format!("Undefined control sequence: {}", at[i..].trim());
                }
            }
            out.push(Problem { error: true, file: real(&dir.join(file)), line: n, message });
        } else if let Some(msg) = line.strip_prefix("! ") {
            let n = skip_context(&mut lines).map_or(1, |(n, _)| n);
            // "==> Fatal error" only repeats that an earlier error stopped TeX.
            if !msg.trim_start().starts_with("==>") || !out.iter().any(|p| p.error) {
                out.push(Problem { error: true, file: current(), line: n, message: msg.trim().to_string() });
            }
        } else if let Some((who, first)) = warning(line) {
            let mut msg = first.to_string();
            let cont = format!("({who})");
            while let Some(more) = lines.peek().and_then(|l| l.strip_prefix(&cont)) {
                msg = format!("{msg} {}", more.trim());
                lines.next();
            }
            if !msg.starts_with("There were undefined") {
                let n = number_after(&msg, "input line ").unwrap_or(1);
                out.push(Problem { error: false, file: current(), line: n, message: msg });
            }
        } else if line.starts_with("Overfull \\") || line.starts_with("Underfull \\") {
            // Underfull boxes are common and rarely matter, so they are not listed.
            if line.starts_with('O') {
                let n = number_after(line, "at lines ").or_else(|| number_after(line, "at line ")).unwrap_or(1);
                out.push(Problem { error: false, file: current(), line: n, message: line.trim().to_string() });
            }
            // The text of the box follows, up to an empty line.
            while lines.peek().is_some_and(|l| !l.trim().is_empty()) {
                lines.next();
            }
        } else {
            track_files(line, dir, bare, &mut open);
        }
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert((p.file.clone(), p.line, p.message.clone())));
    out.sort_by_key(|p| !p.error);
    out
}

const NO_ENTRY: &str = "I didn't find a database entry for ";

/// Errors and warnings in the log of BibTeX or Biber.
fn parse_blg(blg: &str, root: &Path) -> Vec<Problem> {
    let dir = root.parent().unwrap_or(Path::new("/"));
    let mut bibs: Vec<PathBuf> = vec![];
    let mut out: Vec<Problem> = vec![];
    for line in blg.lines() {
        let named = line.strip_prefix("Database file #").and_then(|l| l.split_once(": ")).map(|(_, f)| f);
        if let Some(f) = named.or_else(|| line.split_once("data source '").and_then(|(_, f)| f.split('\'').next())) {
            bibs.push(real(&dir.join(f.trim())));
        } else if let Some(((_, level), msg)) = line.split_once(" - ").and_then(|(head, msg)| Some((head.split_once("> ")?, msg))) {
            // Biber: "[70] Utils.pm:410> WARN - text"
            if level == "WARN" || level == "ERROR" {
                let n = number_after(msg, ", line ").unwrap_or(1);
                // It names a temporary copy, not the file itself.
                let message = msg.strip_prefix("BibTeX subsystem: ").map_or(msg, |m| m.splitn(3, ", ").nth(2).unwrap_or(m));
                let file = bibs.last().cloned().unwrap_or_else(|| root.to_path_buf());
                out.push(Problem { error: level == "ERROR", file, line: n, message: message.trim().to_string() });
            }
        } else if let Some(msg) = line.strip_prefix("Warning--") {
            out.push(Problem { error: false, file: root.to_path_buf(), line: 1, message: msg.to_string() });
        } else if let Some((msg, place)) = line.split_once("--line ") {
            // "text---line 5 of file refs.bib", or the place on a line of its own after the text.
            let Some((n, file)) = place.split_once(" of file ") else { continue };
            let (n, file) = (n.parse().unwrap_or(1), real(&dir.join(file.trim())));
            let msg = msg.trim_end_matches('-');
            if !msg.is_empty() {
                out.push(Problem { error: true, file, line: n, message: msg.to_string() });
            } else if let Some(p) = out.last_mut() {
                // A line number in the .aux file helps nobody.
                if file.extension().is_none_or(|e| e != "aux") {
                    (p.file, p.line) = (file, n);
                }
            }
        } else if line.starts_with("I couldn't open ") || line.starts_with("I found no ") {
            let msg = line.split("---").next().unwrap_or(line);
            out.push(Problem { error: true, file: root.to_path_buf(), line: 1, message: msg.to_string() });
        }
    }
    // Point "empty journal in smith20" at that entry.
    let sources: Vec<_> = bibs.iter().filter_map(|b| Some((b, String::from_utf8_lossy(&fs::read(b).ok()?).into_owned()))).collect();
    for p in out.iter_mut().filter(|p| p.line == 1 && !p.message.starts_with(NO_ENTRY)) {
        let words = || p.message.split_whitespace().map(|w| w.trim_matches(['\'', '"', ',', '(', ')', ':']));
        let found = sources.iter().find_map(|(file, src)| {
            let keys = src.lines().enumerate().filter_map(|(i, l)| {
                let (_, key) = l.trim_start().strip_prefix('@')?.split_once(['{', '('])?;
                Some((i as u32 + 1, key.split(',').next()?.trim()))
            });
            keys.filter(|(_, k)| !k.is_empty()).find(|(_, k)| words().last() == Some(k) || p.message.contains(&format!("'{k}'"))).map(|(n, _)| (file, n))
        });
        if let Some((file, n)) = found {
            (p.file, p.line) = ((*file).clone(), n);
        }
    }
    out
}

/// "./a.tex:12: Undefined control sequence."
fn file_line_error(line: &str) -> Option<(&str, u32, &str)> {
    line.match_indices(':').find_map(|(i, _)| {
        let (num, msg) = line[i + 1..].split_once(": ")?;
        let file = &line[..i];
        let named = Path::new(file).extension().is_some_and(|e| !e.is_empty() && !e.to_string_lossy().contains(' '));
        Some((file, num.parse().ok().filter(|_| named)?, msg))
    })
}

/// Skip the source lines shown after an error, which end at "l.12 …" and one
/// more line. Returns that line's number and text.
fn skip_context<'a>(lines: &mut std::iter::Peekable<impl Iterator<Item = &'a str> + Clone>) -> Option<(u32, &'a str)> {
    let ahead = lines.clone().take(30).position(|l| l.starts_with("l."))?;
    // Another error first: this one had no context.
    if lines.clone().take(ahead).any(|l| l.starts_with("! ") || file_line_error(l).is_some()) {
        return None;
    }
    let at = lines.nth(ahead)?;
    lines.next();
    Some((number_after(at, "l.")?, at))
}

/// Splits "Package foo Warning: text" into ("foo", "text").
fn warning(line: &str) -> Option<(&str, &str)> {
    let (head, msg) = line.split_once(" Warning: ")?;
    let who = match head.split_once(' ') {
        None if head == "LaTeX" => "LaTeX",
        Some(("LaTeX", _)) => "Font",
        Some(("Package" | "Class" | "Module", name)) => name,
        _ => return None,
    };
    Some((who, msg.trim()))
}

fn number_after(s: &str, key: &str) -> Option<u32> {
    let rest = &s[s.find(key)? + key.len()..];
    rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
}

/// TeX prints "(file" when it opens a file and ")" when it closes it.
fn track_files(line: &str, dir: &Path, bare: bool, open: &mut Vec<Option<PathBuf>>) {
    let mut i = 0;
    while let Some(j) = line[i..].find(['(', ')']) {
        i += j + 1;
        if line.as_bytes()[i - 1] == b')' {
            open.pop();
            continue;
        }
        let rest = &line[i..];
        // Names may contain spaces and brackets, so try each possible end.
        let marked = rest.starts_with(['.', '/', '"']);
        // On Windows a path that starts like this is on another computer, and looking there takes long.
        let far = bare && (rest.starts_with("//") || rest.starts_with(r"\\"));
        let found = (!far && (marked || bare)).then(|| {
            rest.char_indices().map(|(k, c)| (k, " )(\"".contains(c))).chain([(rest.len(), true)]).filter(|&(k, end)| end && k > 0).find_map(|(k, _)| {
                let name = rest[..k].trim_matches('"');
                let p = dir.join(name);
                ((marked || name.contains('.')) && p.is_file()).then(|| (k, real(&p)))
            })
        }).flatten();
        if let Some((k, _)) = &found {
            i += k;
        }
        open.push(found.map(|(_, p)| p));
    }
}

/// A file that another program names. Windows finds it also by other capital letters, which the
/// page would take for another file.
fn real(p: &Path) -> PathBuf {
    let p = clean_path(p);
    if cfg!(windows) { os::canonicalize(&p).unwrap_or(p) } else { p }
}

/// Drops "." and resolves ".." in "/dir/./a.tex".
fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => { out.pop(); }
            c => out.push(c),
        }
    }
    out
}

// ---------- Word count ----------

/// Words in the whole document that `path` belongs to.
fn word_count(path: &str) -> Res {
    let root = find_root(Path::new(path))?;
    let mut child = script("texcount")?
        .args(["-inc", "-total", "-q", "-utf8"])
        .arg(dot_name(&root))
        .current_dir(root.parent().unwrap_or(Path::new("/")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| start_error("texcount", "texlive-binextra", e))?;
    let out = child.stdout.take().map(|s| thread::spawn(move || read_all(s)));
    let mut waited = 0;
    while matches!(child.try_wait(), Ok(None)) {
        if waited >= 20_000 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Counting words took too long, so it was stopped.".into());
        }
        thread::sleep(Duration::from_millis(20));
        waited += 20;
    }
    let mut count = parse_count(&out.and_then(|t| t.join().ok()).unwrap_or_default())?;
    count.push(("file".into(), text(&root).into()));
    Ok(Json::Obj(count.into_iter().collect()))
}

fn parse_count(out: &str) -> Result<Vec<(String, Json)>, String> {
    let get = |k: &str| out.lines().find_map(|l| l.trim().strip_prefix(k)?.trim().parse::<i64>().ok());
    let words = get("Words in text:").ok_or("texcount gave no word count for this document.")?;
    Ok(vec![
        ("text".into(), words.into()),
        ("headers".into(), get("Words in headers:").unwrap_or(0).into()),
        ("captions".into(), get("Words outside text (captions, etc.):").unwrap_or(0).into()),
    ])
}

// ---------- SyncTeX ----------

fn synctex(mode: &str, args: &[(&str, String)], pdf: &Path) -> Result<String, String> {
    if !["synctex.gz", "synctex"].iter().any(|e| pdf.with_extension(e).is_file()) {
        return Err("There is no SyncTeX data for this PDF. Build the document first.".into());
    }
    let mut c = program("synctex").filter(|_| cfg!(windows)).map_or_else(|| os::command("synctex"), |p| command(&p));
    c.arg(mode).stdin(Stdio::null()).current_dir(pdf.parent().unwrap_or(Path::new("/")));
    for (flag, value) in args {
        c.arg(flag).arg(value);
    }
    let out = c.output().map_err(|e| start_error("synctex", "texlive-binextra", e))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The first "Key:value" in synctex's output.
fn field<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    out.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':')).map(str::trim)
}

fn forward(tex: &str, line: i64, col: i64, pdf: &str) -> Res {
    let abs = |p: &str| os::canonicalize(p).map_err(|e| format!("{p}: {e}"));
    let (tex, pdf) = (abs(tex)?, abs(pdf)?);
    let out = synctex("view", &[("-i", format!("{line}:{col}:{}", text(&tex))), ("-o", text(&pdf))], &pdf)?;
    let num = |k| field(&out, k).and_then(|v| v.parse::<f64>().ok());
    match (num("Page"), num("h"), num("v"), num("W"), num("H")) {
        // "v" is the bottom of the box, measured from the top of the page.
        (Some(page), Some(x), Some(v), Some(w), Some(h)) => {
            Ok(obj! { "page" => page as i64, "x" => x, "y" => v - h, "w" => w, "h" => h })
        }
        _ => Err("This line has no matching place in the PDF.".into()),
    }
}

fn inverse(pdf: &str, page: i64, x: f64, y: f64) -> Res {
    let pdf = os::canonicalize(pdf).map_err(|e| format!("{pdf}: {e}"))?;
    let out = synctex("edit", &[("-o", format!("{page}:{x:.2}:{y:.2}:{}", text(&pdf)))], &pdf)?;
    match (field(&out, "Input"), field(&out, "Line").and_then(|l| l.parse::<i64>().ok())) {
        (Some(file), Some(line)) => {
            let file = real(&pdf.parent().unwrap_or(Path::new("/")).join(file));
            Ok(obj! { "file" => text(&file), "line" => line.max(1) })
        }
        _ => Err("This place in the PDF has no matching source line.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim latex {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        for (f, body) in files {
            let p = dir.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        os::canonicalize(dir).unwrap()
    }

    #[test]
    fn finds_the_main_document() {
        let d = project("root", &[
            ("main.tex", "\\documentclass{article}\n\\input{parts/one}\n% \\input{parts/two}"),
            ("parts/one.tex", "\\input{parts/deep}"),
            ("parts/deep.tex", "x"),
            ("parts/two.tex", "y"),
            ("parts/three.tex", "%!TeX root=../main\nz"),
        ]);
        for f in ["main.tex", "parts/one.tex", "parts/deep.tex", "parts/three.tex"] {
            assert_eq!(find_root(&d.join(f)).unwrap(), d.join("main.tex"), "{f}");
        }
        assert!(find_root(&d.join("parts/two.tex")).unwrap_err().contains("No main document"));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn builds_jumps_and_cleans() {
        if os::command("latexmk").arg("-v").output().is_err() {
            return;
        }
        let d = project("build", &[
            ("my paper.tex", "\\documentclass{article}\n\\begin{document}\nHello world.\n\nSee \\ref{nope}.\n\n\\input{parts/part one}\n\\end{document}\n"),
            ("parts/part one.tex", "First line.\n\n\\noindent\\rule{900pt}{1pt}\n\nWarn \\cite{gone}.\n"),
        ]);
        let part = d.join("parts/part one.tex");
        let r = build(&text(&part), "pdf").unwrap();
        assert_eq!(r.get("ok"), &Json::Bool(true), "{r}");
        let pdf = r.get("pdf").as_str().unwrap().to_string();
        let find = |r: &Json, s: &str| {
            let p = r.get("problems").as_arr().unwrap().iter().find(|p| p.get("message").as_str().unwrap().contains(s));
            p.map(|p| (p.get("file").as_str().unwrap().to_string(), p.get("line").as_i64().unwrap()))
        };
        assert_eq!(find(&r, "`nope'"), Some((text(&d.join("my paper.tex")), 5)), "{r}");
        assert_eq!(find(&r, "`gone'"), Some((text(&part), 5)), "{r}");
        assert_eq!(find(&r, "Overfull"), Some((text(&part), 3)), "{r}");

        let at = forward(&text(&part), 1, 1, &pdf).unwrap();
        let n = |k| at.get(k).as_f64().unwrap();
        let back = inverse(&pdf, at.get("page").as_i64().unwrap(), n("x") + 20.0, n("y") + n("h") / 2.0).unwrap();
        assert_eq!((back.get("file").as_str().unwrap(), back.get("line").as_i64()), (text(&part).as_str(), Some(1)), "{at}");

        fs::write(&part, "Fine.\n\n\\undefinedthing (\n").unwrap();
        let r = build(&text(&part), "pdf").unwrap();
        assert_eq!(r.get("ok"), &Json::Bool(false));
        assert_eq!(find(&r, "Undefined control sequence: \\undefinedthing"), Some((text(&part), 3)), "{r}");

        clean(&text(&part)).unwrap();
        assert!(!d.join("my paper.aux").exists() && d.join("my paper.pdf").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn knows_which_file_a_log_is_about() {
        let d = project("log", &[("my main.tex", ""), ("parts/one.tex", ""), ("size10.clo", "")]);
        let warn = "LaTeX Warning: Reference `x' on page 1 undefined on input line 7.\n";
        for (main, one, bare) in [("./my main.tex", "./parts/one.tex", false), ("./my main.tex", "./parts/one.tex", true), ("my main.tex", "parts/one.tex", true)] {
            let clo = d.join("size10.clo");
            let log = format!("**./my main.tex\n({main}\nLaTeX2e <2026-06-01> (see 1.2) (\"{}\"\nFile: size10.clo (size option)\n)\n({one} (//host/a.tex)\n{warn}) [1]\n{warn})\n", text(&clo));
            let found: Vec<_> = read_log(&log, &d.join("my main.tex"), bare).into_iter().map(|p| (text(&p.file), p.line)).collect();
            assert_eq!(found, [(text(&d.join("parts/one.tex")), 7), (text(&d.join("my main.tex")), 7)], "{log}");
        }
        fs::remove_dir_all(d).unwrap();
    }

    /// What TeX Live and MiKTeX write on Windows.
    #[cfg(windows)]
    #[test]
    fn reads_logs_with_the_paths_of_windows() {
        let d = project("windows", &[("main.tex", ""), ("Parts/One.tex", "")]);
        let native = text(&d).replace('/', "\\");
        let log = format!("({native}\\main.tex\n(parts\\one.tex\nLaTeX Warning: Citation `a' undefined on input line 3.\n)\n{native}\\parts\\one.tex:12: Undefined control sequence.\nl.12 \\nope\n\n)\n");
        let found: Vec<_> = parse_log(&log, &d.join("main.tex")).into_iter().map(|p| (p.error, text(&p.file), p.line)).collect();
        let one = text(&d.join("Parts/One.tex"));
        assert_eq!(found, [(true, one.clone(), 12), (false, one, 3)]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn reads_bibliography_logs() {
        let d = project("bib", &[("refs.bib", "@article{good, title={T}}\n@article{twice,}\n@article{twice,}\n@book{bad, author={B} title={C}}\n")]);
        let root = d.join("m.tex");
        let list = |blg: &str| -> Vec<(bool, String, u32, String)> {
            parse_blg(blg, &root).into_iter().map(|p| (p.error, text(p.file.strip_prefix(&d).unwrap()), p.line, p.message)).collect()
        };
        let row = |e, f: &str, n, m: &str| (e, f.to_string(), n, m.to_string());
        let bibtex = "I couldn't open database file nofile.bib\n---line 9 of file m.aux\n : \\bibdata{refs\nDatabase file #1: refs.bib\n\
            Repeated entry---line 3 of file refs.bib\n : @article{twice\nWarning--string name \"undefd\" is undefined\n--line 4 of file refs.bib\n\
            Warning--empty journal in good\nWarning--I didn't find a database entry for \"gone\"\n(There were 2 error messages)\n";
        assert_eq!(list(bibtex), [
            row(true, "m.tex", 1, "I couldn't open database file nofile.bib"),
            row(true, "refs.bib", 3, "Repeated entry"),
            row(false, "refs.bib", 4, "string name \"undefd\" is undefined"),
            row(false, "refs.bib", 1, "empty journal in good"),
            row(false, "m.tex", 1, "I didn't find a database entry for \"gone\""),
        ]);
        let biber = "[0] Config.pm:307> INFO - This is Biber\n[66] Biber.pm:4> INFO - Found BibTeX data source 'refs.bib'\n\
            [70] Utils.pm:410> WARN - Duplicate entry key: 'twice' in file 'refs.bib', skipping ...\n\
            [70] Utils.pm:410> ERROR - BibTeX subsystem: /tmp/x/a.utf8, line 4, syntax error: found \"title\", expected end of entry\n\
            [80] Biber.pm:131> INFO - WARNINGS: 1\n";
        assert_eq!(list(biber), [
            row(false, "refs.bib", 2, "Duplicate entry key: 'twice' in file 'refs.bib', skipping ..."),
            row(true, "refs.bib", 4, "syntax error: found \"title\", expected end of entry"),
        ]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn reads_word_counts() {
        let out = "Total\nWords in text: 120\nWords in headers: 4\nWords outside text (captions, etc.): 7\nNumber of headers: 2\n";
        let count: Vec<_> = parse_count(out).unwrap().into_iter().map(|(_, n)| n.as_i64()).collect();
        assert_eq!(count, [Some(120), Some(4), Some(7)]);
        assert!(parse_count("").is_err());
    }

    #[test]
    fn stops_a_build_that_never_ends() {
        if os::command("latexmk").arg("-v").output().is_err() {
            return;
        }
        let d = project("loop", &[("a.tex", "\\documentclass{article}\\begin{document}\\loop\\iftrue\\repeat\\end{document}")]);
        let path = text(&d.join("a.tex"));
        let p = path.clone();
        let t = thread::spawn(move || build(&p, "pdf"));
        while !builds().contains_key(&d.join("a.tex")) {
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(500));
        assert!(build(&path, "pdf").unwrap_err().contains("already"));
        assert_eq!(cancel(Some(&path)).unwrap(), Json::Int(1));
        assert_eq!(t.join().unwrap().unwrap_err(), "Build stopped.");
        fs::remove_dir_all(d).unwrap();
    }
}
