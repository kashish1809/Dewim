//! Search in files with ripgrep, or a plain literal search without it.

use crate::{files::HIDDEN, Json, Res};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{atomic::{AtomicU64, Ordering::SeqCst}, Mutex},
    thread,
};

const MAX_MATCHES: usize = 2000;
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
            let q = Query {
                text: a.str_arg("query")?,
                regex: a.get("regex").as_bool().unwrap_or(false),
                case: a.get("case").as_bool().unwrap_or(false),
                word: a.get("word").as_bool().unwrap_or(false),
            };
            let root = folder(a)?;
            let id = cancel();
            if q.text.is_empty() {
                return Ok(Found::default().json(false));
            }
            match with_rg(root, &q, id) {
                Err(e) if e.kind() == ErrorKind::NotFound && q.regex => {
                    Err("Regular expressions need ripgrep. Install it with: sudo pacman -S ripgrep".into())
                }
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(plain(root, &q, id)),
                Err(e) => Err(format!("Could not start ripgrep: {e}")),
                Ok(r) => r,
            }
        }
        "cancel" => {
            cancel();
            Ok(Json::Null)
        }
        "files" => {
            let root = folder(a)?;
            let mut list = rg_files(root).unwrap_or_else(|_| {
                let mut out = Vec::new();
                walk(root, &mut |p| {
                    out.push(p.to_owned());
                    out.len() < MAX_FILES
                });
                out
            });
            list.sort_unstable();
            Ok(list.into())
        }
        _ => Err(format!("unknown command search.{cmd}")),
    }
}

pub fn shutdown() {
    cancel();
}

struct Query<'a> {
    text: &'a str,
    regex: bool,
    case: bool,
    word: bool,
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

/// Matches grouped by file.
#[derive(Default)]
struct Found {
    files: BTreeMap<String, Vec<Json>>,
    count: usize,
}

impl Found {
    /// Add the match at bytes `from..to` of `line`. False when the list is full.
    fn add(&mut self, path: &str, number: i64, line: &str, from: usize, to: usize) -> bool {
        let line = line.trim_end_matches(['\n', '\r']);
        let (Some(before), Some(hit)) = (line.get(..from), line.get(from..to.min(line.len()).max(from))) else {
            return true;
        };
        let utf16 = |s: &str| s.encode_utf16().count(); // what the editor counts in
        // Show only the part of a long line around the match.
        let cut = before.char_indices().rev().nth(LEAD).map_or(0, |(i, _)| i);
        let text: String = line[cut..].chars().take(PREVIEW).collect();
        let start = utf16(&before[cut..]);
        let end = (start + utf16(hit)).min(utf16(&text));
        self.files.entry(path.to_owned()).or_default().push(obj! {
            "line" => number, "col" => utf16(before) + 1, "text" => text, "start" => start, "end" => end,
        });
        self.count += 1;
        self.count < MAX_MATCHES
    }

    fn json(self, cancelled: bool) -> Json {
        let files: Vec<Json> =
            self.files.into_iter().map(|(path, m)| obj! { "path" => path, "matches" => m }).collect();
        obj! {
            "files" => files, "count" => self.count,
            "truncated" => self.count >= MAX_MATCHES, "cancelled" => cancelled,
        }
    }
}

fn rg(root: &Path) -> Command {
    let mut c = Command::new("rg");
    c.current_dir(root).args(["--no-config", "--hidden"]);
    for name in HIDDEN {
        c.arg("-g").arg(format!("!{name}"));
    }
    c.stdin(Stdio::null()).stdout(Stdio::piped());
    c
}

fn with_rg(root: &Path, q: &Query, id: u64) -> std::io::Result<Res> {
    let mut c = rg(root);
    c.args(["--json", "--max-filesize", "5M", if q.case { "-s" } else { "-i" }]);
    if !q.regex {
        c.arg("-F");
    }
    if q.word {
        c.arg("-w");
    }
    let mut child = c.args(["--", q.text, "."]).stderr(Stdio::piped()).spawn()?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    {
        let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
        if CURRENT.load(SeqCst) != id {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(Ok(Found::default().json(true)));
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
    let mut found = Found::default();
    if let Some(out) = out {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if !add_event(&mut found, &line) {
                break;
            }
        }
    }
    let mut slot = CHILD.lock().unwrap_or_else(|e| e.into_inner());
    if CURRENT.load(SeqCst) != id {
        return Ok(Ok(Found::default().json(true)));
    }
    let mut code = None;
    if let Some(mut child) = slot.take() {
        if found.count >= MAX_MATCHES {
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
    }
    Ok(Ok(found.json(false)))
}

/// One line of `rg --json`. False when the list is full.
fn add_event(found: &mut Found, line: &str) -> bool {
    let Ok(e) = Json::parse(line) else { return true };
    let d = e.get("data");
    let (Some("match"), Some(path), Some(text)) =
        (e.get("type").as_str(), d.get("path").get("text").as_str(), d.get("lines").get("text").as_str())
    else {
        return true;
    };
    let path = path.strip_prefix("./").unwrap_or(path);
    let at = |m: &Json, k| m.get(k).as_i64().unwrap_or(0) as usize;
    let number = d.get("line_number").as_i64().unwrap_or(1);
    d.get("submatches")
        .as_arr()
        .unwrap_or(&[])
        .iter()
        .all(|m| found.add(path, number, text, at(m, "start"), at(m, "end")))
}

fn rg_files(root: &Path) -> std::io::Result<Vec<String>> {
    let mut child = rg(root).args(["--files", "-0"]).stderr(Stdio::null()).spawn()?;
    let mut list = Vec::new();
    if let Some(out) = child.stdout.take() {
        for name in BufReader::new(out).split(0).map_while(Result::ok).take(MAX_FILES) {
            list.extend(String::from_utf8(name).ok());
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(list)
}

/// Visit files below `root` by relative path until `f` returns false. Links are not followed.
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
                if let Some(rel) = path.strip_prefix(root).ok().and_then(|p| p.to_str()) {
                    if !f(rel) {
                        return;
                    }
                }
            }
        }
    }
}

fn plain(root: &Path, q: &Query, id: u64) -> Json {
    let mut found = Found::default();
    walk(root, &mut |rel| {
        if CURRENT.load(SeqCst) != id {
            return false;
        }
        let path = root.join(rel);
        if fs::metadata(&path).map_or(true, |m| m.len() > MAX_FILE_SIZE) {
            return true;
        }
        let Some(text) = fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { return true };
        if text.contains('\0') {
            return true;
        }
        text.lines()
            .enumerate()
            .all(|(n, line)| find(line, q).into_iter().all(|(a, b)| found.add(rel, n as i64 + 1, line, a, b)))
    });
    found.json(CURRENT.load(SeqCst) != id)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ripgrep_and_plain_search_agree() {
        let dir = std::env::temp_dir().join(format!("dewim-search-{}", std::process::id()));
        fs::create_dir_all(dir.join("node_modules")).unwrap();
        fs::create_dir_all(dir.join("a b")).unwrap();
        fs::write(dir.join("a b/-x.txt"), "nothing\n😀é Foo.bar foo.bar\nfoo.barn\n").unwrap();
        fs::write(dir.join("node_modules/y"), "foo.bar\n").unwrap();
        let root = dir.to_str().unwrap();
        let q = |text, case, word| Query { text, regex: false, case, word };
        for (query, count) in [(q("foo.bar", false, false), 3), (q("foo.bar", true, false), 2), (q("foo.bar", false, true), 2), (q("--", false, false), 0)] {
            // Another test may start a search and cancel this one, so all searching stays in this test.
            let fast = with_rg(&dir, &query, cancel()).unwrap().unwrap();
            assert_eq!(fast, plain(&dir, &query, cancel()));
            assert_eq!(fast.get("count").as_i64(), Some(count));
        }
        let hit = handle("text", &obj! { "root" => root, "query" => "f.o", "regex" => true, "case" => true }).unwrap();
        let first = &hit.get("files").as_arr().unwrap()[0];
        assert_eq!(first.get("path").as_str(), Some("a b/-x.txt"));
        let m = &first.get("matches").as_arr().unwrap()[0];
        assert_eq!((m.get("line").as_i64(), m.get("col").as_i64()), (Some(2), Some(13)));
        assert!(handle("text", &obj! { "root" => root, "query" => "(", "regex" => true }).is_err());

        fs::write(dir.join("many"), format!("{}hit\n", "x".repeat(500)).repeat(3000)).unwrap();
        let many = handle("text", &obj! { "root" => root, "query" => "hit" }).unwrap();
        assert_eq!(many.get("truncated"), &Json::Bool(true));
        let m = &many.get("files").as_arr().unwrap()[0].get("matches").as_arr().unwrap()[0];
        let (s, e) = (m.get("start").as_i64().unwrap() as usize, m.get("end").as_i64().unwrap() as usize);
        assert_eq!((m.get("col").as_i64(), &m.get("text").as_str().unwrap()[s..e]), (Some(501), "hit"));

        assert_eq!(handle("files", &obj! { "root" => root }).unwrap(), vec!["a b/-x.txt", "many"].into());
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
