//! Search in files with ripgrep, or a plain literal search without it.

use crate::{files::HIDDEN, os, replace, ssh, Json, Res};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicU64, Ordering::SeqCst}, Mutex},
    thread,
};

const MAX_MATCHES: usize = 2000;
/// A replace shows all it would change, so it has room for more.
const MAX_REPLACED: usize = 20_000;
/// Text of the lines that are kept for a search, in bytes.
const MAX_KEPT: usize = 64 * 1024 * 1024;
const MAX_FILES: usize = 50_000;
const MAX_FILE_SIZE: u64 = 5 * 1024 * 1024;
/// Characters shown before a match, and in total, when a line is long.
const LEAD: usize = 60;
const PREVIEW: usize = 300;

/// Each search takes a new number; a search whose number is no longer current stops.
static CURRENT: AtomicU64 = AtomicU64::new(0);
static CHILD: Mutex<Option<Child>> = Mutex::new(None);

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "text" => {
            let with = a.get("replace").as_str();
            let q = Query {
                text: a.str_arg("query")?,
                regex: a.get("regex").as_bool().unwrap_or(false),
                case: a.get("case").as_bool().unwrap_or(false),
                word: a.get("word").as_bool().unwrap_or(false),
                limit: if with.is_some() { MAX_REPLACED } else { MAX_MATCHES },
            };
            let root = folder(a)?;
            let id = cancel();
            let mut found = Found::default();
            if q.text.is_empty() {
                return Ok(found.json());
            }
            match with_rg(root, &q, id, &mut found) {
                Err(e) if e.kind() == ErrorKind::NotFound && q.regex => {
                    return Err(format!("Regular expressions need ripgrep. Install it with: {}", os::install("ripgrep", "BurntSushi.ripgrep.MSVC")));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => plain(root, &q, id, &mut found),
                Err(e) => return Err(format!("Could not start ripgrep: {e}")),
                Ok(r) => r?,
            }
            search_open(root, &q, a.get("open").as_arr().unwrap_or(&[]), &mut found)?;
            match with {
                Some(with) if !found.cancelled => replace::preview(root, &q, with, id, found),
                _ => Ok(found.json()),
            }
        }
        "replace" => replace::apply(a),
        "undo_replace" => replace::undo(),
        "cancel" => {
            cancel();
            Ok(Json::Null)
        }
        "files" => {
            let root = folder(a)?;
            let mut list = files(root);
            list.sort_unstable();
            Ok(list.into())
        }
        _ => Err(format!("unknown command search.{cmd}")),
    }
}

pub fn shutdown() {
    cancel();
}

pub(crate) struct Query<'a> {
    pub text: &'a str,
    pub regex: bool,
    pub case: bool,
    pub word: bool,
    /// How many matches to look for.
    pub limit: usize,
}

fn folder(a: &Json) -> Result<&Path, String> {
    let root = Path::new(a.str_arg("root")?);
    if root.is_dir() { Ok(root) } else { Err("That folder doesn't exist.".into()) }
}

/// Stop the running search and return the number for the next one.
fn cancel() -> u64 {
    let mut child = CHILD.lock().unwrap_or_else(|e| e.into_inner());
    let id = CURRENT.fetch_add(1, SeqCst) + 1;
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    id
}

/// One match in a line, by bytes.
pub(crate) struct Hit {
    pub from: usize,
    pub to: usize,
    /// What a replace would put there.
    pub new: Option<String>,
}

/// A line with matches, without its line ending.
pub(crate) struct Line {
    pub number: i64,
    /// Where it starts in the file, in bytes and not counting a byte order mark.
    pub at: usize,
    pub text: String,
    pub hits: Vec<Hit>,
}

#[derive(Default)]
pub(crate) struct FileHits {
    pub lines: Vec<Line>,
    /// Searched as it is in an editor with unsaved changes, not as it is on disk.
    pub open: bool,
    /// Why nothing can be replaced in it.
    pub locked: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct Found {
    /// By path, relative to the folder.
    pub files: BTreeMap<String, FileHits>,
    count: usize,
    kept: usize,
    full: bool,
    cancelled: bool,
}

impl Found {
    /// Add a line with its matches. False when there is no room for more.
    fn add(&mut self, q: &Query, path: &str, number: i64, at: usize, line: &str, matches: impl IntoIterator<Item = (usize, usize)>) -> bool {
        let line = line.trim_end_matches(['\n', '\r']);
        let mut hits: Vec<Hit> = matches
            .into_iter()
            .map(|(from, to)| Hit { from, to: to.min(line.len()), new: None })
            .filter(|h| line.get(h.from..h.to).is_some())
            .collect();
        hits.truncate(q.limit - self.count);
        if !hits.is_empty() {
            self.count += hits.len();
            self.kept += line.len();
            self.files.entry(path.to_owned()).or_default().lines.push(Line { number, at, text: line.to_owned(), hits });
        }
        self.full |= self.count >= q.limit || self.kept >= MAX_KEPT;
        !self.full
    }

    fn remove(&mut self, path: &str) {
        if let Some(f) = self.files.remove(path) {
            self.count -= f.lines.iter().map(|l| l.hits.len()).sum::<usize>();
        }
    }

    pub fn json(&self) -> Json {
        let files: Vec<Json> = self
            .files
            .iter()
            .map(|(path, f)| {
                let matches: Vec<Json> = f.lines.iter().flat_map(shown).collect();
                obj! { "path" => path, "matches" => matches, "open" => f.open, "locked" => f.locked }
            })
            .collect();
        obj! { "files" => files, "count" => self.count, "truncated" => self.full, "cancelled" => self.cancelled }
    }
}

/// The matches of a line, with the part of the line to show around each.
fn shown(line: &Line) -> Vec<Json> {
    let utf16 = |s: &str| s.encode_utf16().count(); // what the editor counts in
    let (mut at, mut col) = (0, 1);
    line.hits
        .iter()
        .map(|hit| {
            col += utf16(&line.text[at..hit.from]);
            at = hit.from;
            let before = &line.text[..hit.from];
            let cut = before.char_indices().rev().nth(LEAD).map_or(0, |(i, _)| i);
            let text: String = line.text[cut..].chars().take(PREVIEW).collect();
            let start = utf16(&before[cut..]);
            let len = utf16(&line.text[hit.from..hit.to]);
            let mut m = obj! {
                "line" => line.number, "col" => col, "text" => text.as_str(), "start" => start, "end" => (start + len).min(utf16(&text)),
            };
            if let (Json::Obj(m), Some(new)) = (&mut m, &hit.new) {
                m.insert("endCol".into(), (col + len).into());
                m.insert("new".into(), new.into());
            }
            m
        })
        .collect()
}

fn rg(root: &Path) -> Command {
    let mut c = os::command("rg");
    c.current_dir(root).args(["--no-config", "--hidden"]);
    for name in HIDDEN {
        c.arg("-g").arg(format!("!{name}"));
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped());
    c
}

/// ripgrep on the computer that has the files, if it is installed there. Reading them all from here is slow, but works.
fn near_files(root: &Path, c: Command) -> std::io::Result<(Command, Option<ssh::Turn>)> {
    let Some(place) = root.to_str().and_then(ssh::locate).filter(|p| p.has_rg()) else { return Ok((c, None)) };
    let (mut c, turn) = place.wrap(&c).map_err(std::io::Error::other)?;
    c.stdin(Stdio::null()).stdout(Stdio::piped());
    Ok((c, Some(turn)))
}

/// What makes ripgrep look for the query the same way every time.
pub(crate) fn rg_query(c: &mut Command, q: &Query) {
    c.arg(if q.case { "-s" } else { "-i" });
    // With --crlf, "$" and "." stop before a Windows line ending instead of taking half of it.
    c.arg(if q.regex { "--crlf" } else { "-F" });
    if q.word {
        c.arg("-w");
    }
}

fn with_rg(root: &Path, q: &Query, id: u64, found: &mut Found) -> std::io::Result<Result<(), String>> {
    let mut c = rg(root);
    c.args(["--json", "--max-filesize", "5M"]);
    rg_query(&mut c, q);
    c.args(["--", q.text, "."]);
    let (mut c, _turn) = near_files(root, c)?;
    let mut child = c.stderr(Stdio::piped()).spawn()?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    {
        let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
        if CURRENT.load(SeqCst) != id {
            let _ = child.kill();
            let _ = child.wait();
            found.cancelled = true;
            return Ok(Ok(()));
        }
        *slot = Some(child);
    }
    let err = thread::spawn(move || {
        let mut s = Vec::new();
        if let Some(mut e) = err {
            let _ = (&mut e).take(4096).read_to_end(&mut s);
            // ripgrep quits when nobody reads its warnings, so read them all.
            let _ = std::io::copy(&mut e, &mut std::io::sink());
        }
        String::from_utf8_lossy(&s).trim().to_owned()
    });
    if let Some(out) = out {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if !add_event(found, q, &line, None) {
                break;
            }
        }
    }
    let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
    if CURRENT.load(SeqCst) != id {
        *found = Found { cancelled: true, ..Found::default() };
        return Ok(Ok(()));
    }
    let mut code = None;
    if let Some(mut child) = slot.take() {
        if found.full {
            let _ = child.kill();
        }
        code = child.wait().ok().and_then(|s| s.code());
    }
    drop(slot);
    // Code 2 with results means only some files could not be read.
    if code == Some(2) && found.count == 0 {
        let msg = err.join().unwrap_or_default();
        if msg.contains("regex parse error") {
            return Ok(Err(msg));
        }
        if msg.contains("is not allowed in a regex") {
            return Ok(Err("Search looks at one line at a time, so it can't look for line breaks.".into()));
        }
    }
    Ok(Ok(()))
}

/// One line of `rg --json`; `name` is the path of a text it reads from a pipe. False when the list is full.
fn add_event(found: &mut Found, q: &Query, line: &str, name: Option<&str>) -> bool {
    let Ok(e) = Json::parse(line) else { return true };
    let d = e.get("data");
    let Some(path) = name.or(d.get("path").get("text").as_str()) else { return true };
    let path = os::path_text(Path::new(path)); // ripgrep writes \ on Windows
    let path = path.strip_prefix("./").unwrap_or(&path);
    if ssh::climbs(path) {
        return true; // another computer's ripgrep may say anything
    }
    let number = |j: &Json, k| j.get(k).as_i64().unwrap_or(0) as usize;
    match (e.get("type").as_str(), d.get("lines").get("text").as_str()) {
        (Some("match"), Some(text)) => {
            let hits = d.get("submatches").as_arr().unwrap_or(&[]).iter().map(|m| (number(m, "start"), number(m, "end")));
            found.add(q, path, d.get("line_number").as_i64().unwrap_or(1), number(d, "absolute_offset"), text, hits)
        }
        // It turned out to be a binary file further down.
        (Some("end"), _) if !d.get("binary_offset").is_null() && name.is_none() => {
            found.remove(path);
            true
        }
        _ => true,
    }
}

/// Search files with unsaved changes as they are in the editor. `open` has their full paths and texts.
fn search_open(root: &Path, q: &Query, open: &[Json], found: &mut Found) -> Result<(), String> {
    let inside: Vec<(String, &str)> = open
        .iter()
        .filter_map(|f| Some((os::path_text(Path::new(f.get("path").as_str()?).strip_prefix(root).ok()?), f.get("text").as_str()?)))
        .collect();
    if inside.is_empty() || found.cancelled {
        return Ok(());
    }
    // Only files that the search would look at: not ignored ones, and not links.
    let listed: HashSet<String> = files(root).into_iter().collect();
    for (path, text) in inside.iter().filter(|(p, _)| listed.contains(p)) {
        found.remove(path);
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut c = os::command("rg");
        c.args(["--no-config", "--json", "-a"]);
        rg_query(&mut c, q);
        c.args(["--", q.text, "-"]);
        match pipe(c, text) {
            Ok(out) => {
                let _ = out.lines().all(|line| add_event(found, q, line, Some(path)));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let _ = plain_text(q, path, text, found);
            }
            Err(e) => return Err(format!("Could not search {path}: {e}")),
        }
        if let Some(f) = found.files.get_mut(path) {
            f.open = true;
        }
    }
    Ok(())
}

/// Run a program with `input` and return what it prints.
pub(crate) fn pipe(mut c: Command, input: &str) -> std::io::Result<String> {
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stdin = child.stdin.take();
    let out = thread::scope(|s| {
        s.spawn(move || stdin.map(|mut i| i.write_all(input.as_bytes())));
        let mut out = Vec::new();
        let read = child.stdout.take().map(|mut o| o.read_to_end(&mut out));
        read.unwrap_or(Ok(0)).map(|_| out)
    });
    let _ = child.wait();
    String::from_utf8(out?).map_err(std::io::Error::other)
}

/// Every file that a search looks at.
fn files(root: &Path) -> Vec<String> {
    rg_files(root).unwrap_or_else(|_| {
        let mut out = Vec::new();
        walk(root, &mut |p| {
            out.push(p.to_owned());
            out.len() < MAX_FILES
        });
        out
    })
}

fn rg_files(root: &Path) -> std::io::Result<Vec<String>> {
    let mut c = rg(root);
    c.args(["--files", "-0"]);
    let (mut c, _turn) = near_files(root, c)?;
    let mut child = c.stderr(Stdio::null()).spawn()?;
    let mut list = Vec::new();
    if let Some(out) = child.stdout.take() {
        for name in BufReader::new(out).split(0).map_while(Result::ok).take(MAX_FILES) {
            list.extend(String::from_utf8(name).ok().map(|n| os::path_text(Path::new(&n))).filter(|n| !ssh::climbs(n)));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(list)
}

/// Visit files below `root` by relative path, with / between the names, until `f` returns false. Links are not followed.
fn walk(root: &Path, f: &mut dyn FnMut(&str) -> bool) {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(kind) = e.file_type() else { continue };
            let path = e.path();
            if kind.is_dir() {
                if !HIDDEN.iter().any(|h| e.file_name() == *h) {
                    dirs.push(path);
                }
            } else if kind.is_file() {
                if let Some(rel) = path.strip_prefix(root).ok().filter(|p| p.to_str().is_some()) {
                    if !f(&os::path_text(rel)) {
                        return;
                    }
                }
            }
        }
    }
}

fn plain(root: &Path, q: &Query, id: u64, found: &mut Found) {
    walk(root, &mut |rel| {
        if CURRENT.load(SeqCst) != id {
            return false;
        }
        let path = root.join(rel);
        if fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_SIZE) {
            return true;
        }
        let Some(text) = fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { return true };
        text.contains('\0') || plain_text(q, rel, text.strip_prefix('\u{feff}').unwrap_or(&text), found)
    });
    if CURRENT.load(SeqCst) != id {
        *found = Found { cancelled: true, ..Found::default() };
    }
}

fn plain_text(q: &Query, path: &str, text: &str, found: &mut Found) -> bool {
    let mut at = 0;
    text.split_inclusive('\n').enumerate().all(|(n, line)| {
        let start = at;
        at += line.len();
        found.add(q, path, n as i64 + 1, start, line, find(line.trim_end_matches(['\n', '\r']), q))
    })
}

/// Byte ranges of literal matches in a line.
fn find(line: &str, q: &Query) -> Vec<(usize, usize)> {
    let same = |a: char, b: char| a == b || (!q.case && a.to_lowercase().eq(b.to_lowercase()));
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    let mut out = Vec::new();
    let mut next = 0;
    for (i, _) in line.char_indices() {
        if i < next {
            continue;
        }
        let mut rest = line[i..].chars();
        if !q.text.chars().all(|c| rest.next().is_some_and(|r| same(r, c))) {
            continue;
        }
        let end = line.len() - rest.as_str().len();
        if q.word && (is_word(line[..i].chars().next_back()) || is_word(rest.next())) {
            continue;
        }
        out.push((i, end));
        next = end;
    }
    out
}

/// A search cancels the one before it, so tests that search take turns.
#[cfg(test)]
pub(crate) static TURN: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_text_without_ripgrep_and_in_unsaved_files() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("dewim-search-plain-{}", std::process::id()));
        fs::create_dir_all(dir.join("a b/c")).unwrap();
        fs::write(dir.join("a b/c/x.txt"), "one\r\nhit\r\n").unwrap();
        let q = Query { text: "hit", regex: false, case: false, word: false, limit: 9 };
        let mut found = Found::default();
        plain(&dir, &q, cancel(), &mut found);
        assert_eq!(found.files.keys().collect::<Vec<_>>(), ["a b/c/x.txt"]);
        // The path as the page has it, and the text as it is in the editor
        let open = obj! { "path" => os::path_text(&dir.join("a b/c/x.txt")), "text" => "hit hit" };
        let all = handle("text", &obj! { "root" => os::path_text(&dir), "query" => "hit", "open" => vec![open] }).unwrap();
        let file = &all.get("files").as_arr().unwrap()[0];
        assert_eq!((file.get("path").as_str(), file.get("open"), file.get("matches").as_arr().unwrap().len()), (Some("a b/c/x.txt"), &Json::Bool(true), 2));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn paths_from_ripgrep_get_slashes() {
        let q = Query { text: "x", regex: false, case: false, word: false, limit: 9 };
        let mut found = Found::default();
        for path in [r".\\a b\\c.txt", r"..\\out", r".\\a\\..\\..\\out"] {
            let line = format!(r#"{{"type":"match","data":{{"path":{{"text":"{path}"}},"lines":{{"text":"x\n"}},"line_number":1,"absolute_offset":0,"submatches":[{{"start":0,"end":1}}]}}}}"#);
            assert!(add_event(&mut found, &q, &line, None));
        }
        assert_eq!(found.files.keys().collect::<Vec<_>>(), ["a b/c.txt"]);
    }

    #[test]
    fn matches_outside_the_folder_are_not_shown() {
        let q = Query { text: "x", regex: false, case: false, word: false, limit: 9 };
        let mut found = Found::default();
        for path in ["../../home/me/.bashrc", "./a/../../b", "./a..b"] {
            let line = format!(r#"{{"type":"match","data":{{"path":{{"text":"{path}"}},"lines":{{"text":"x\n"}},"line_number":1,"absolute_offset":0,"submatches":[{{"start":0,"end":1}}]}}}}"#);
            assert!(add_event(&mut found, &q, &line, None));
        }
        assert_eq!(found.files.keys().collect::<Vec<_>>(), ["a..b"]);
    }

    #[test]
    fn ripgrep_and_plain_search_agree() {
        // The machine that tests Dewim on Windows may not have it.
        if os::find("rg").is_none() && cfg!(windows) {
            return;
        }
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("dewim-search-{}", std::process::id()));
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::create_dir_all(dir.join("a b")).unwrap();
        fs::write(dir.join("a b/-x.txt"), "nothing\n😀é Foo.bar foo.bar\nfoo.barn\n").unwrap();
        fs::write(dir.join("node_modules/y"), "foo.bar\n").unwrap();
        let root = dir.to_str().unwrap();
        let q = |text, case, word| Query { text, regex: false, case, word, limit: MAX_MATCHES };
        for (query, count) in [(q("foo.bar", false, false), 3), (q("foo.bar", true, false), 2), (q("foo.bar", false, true), 2), (q("--", false, false), 0)] {
            let (mut fast, mut slow) = (Found::default(), Found::default());
            with_rg(&dir, &query, cancel(), &mut fast).unwrap().unwrap();
            plain(&dir, &query, cancel(), &mut slow);
            let starts = |f: &Found| f.files.values().flat_map(|f| f.lines.iter().map(|l| l.at)).collect::<Vec<_>>();
            assert_eq!(starts(&fast), starts(&slow));
            let fast = fast.json();
            assert_eq!(fast, slow.json());
            assert_eq!(fast.get("count").as_i64(), Some(count));
        }
        let hit = handle("text", &obj! { "root" => root, "query" => "f.o", "regex" => true, "case" => true }).unwrap();
        let first = &hit.get("files").as_arr().unwrap()[0];
        assert_eq!(first.get("path").as_str(), Some("a b/-x.txt"));
        let m = &first.get("matches").as_arr().unwrap()[0];
        assert_eq!((m.get("line").as_i64(), m.get("col").as_i64()), (Some(2), Some(13)));
        for bad in ["(", "a\\n"] {
            assert!(handle("text", &obj! { "root" => root, "query" => bad, "regex" => true }).is_err());
        }

        fs::write(dir.join("many"), format!("{}hit\n", "x".repeat(500)).repeat(3000)).unwrap();
        let many = handle("text", &obj! { "root" => root, "query" => "hit" }).unwrap();
        assert_eq!(many.get("truncated"), &Json::Bool(true));
        let m = &many.get("files").as_arr().unwrap()[0].get("matches").as_arr().unwrap()[0];
        let (s, e) = (m.get("start").as_i64().unwrap() as usize, m.get("end").as_i64().unwrap() as usize);
        assert_eq!((m.get("col").as_i64(), &m.get("text").as_str().unwrap()[s..e]), (Some(501), "hit"));

        assert_eq!(handle("files", &obj! { "root" => root }).unwrap(), vec!["a b/-x.txt", "many"].into());
        let mut slow = vec![];
        walk(&dir, &mut |p| {
            slow.push(p.to_owned());
            true
        });
        slow.sort();
        assert_eq!(slow, ["a b/-x.txt", "many"]);
        fs::remove_dir_all(&dir).unwrap();

        // Many warnings (here for broken ignore files) must not end the search early.
        for n in 0..8 {
            let sub = dir.join(n.to_string());
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join(".ignore"), "a[\n".repeat(3000)).unwrap();
            fs::write(sub.join("z.txt"), "hit\n").unwrap();
        }
        let all = handle("text", &obj! { "root" => root, "query" => "hit" }).unwrap();
        assert_eq!(all.get("count").as_i64(), Some(8));
        fs::remove_dir_all(&dir).unwrap();
    }
}
