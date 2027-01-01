//! Replace in files. A search with a replacement works out every change and
//! keeps it, so what is written later is exactly what was shown.

use crate::os;
use crate::{
    files,
    search::{pipe, rg_query, Found, Query},
    Json, Res,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::SystemTime,
};

const BOM: &[u8] = b"\xef\xbb\xbf";

/// The last search with a replacement, and what undoes the last replace.
static STATE: Mutex<State> = Mutex::new(State { preview: None, undo: None });

struct State {
    preview: Option<(u64, Batch)>,
    undo: Option<Batch>,
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Changes to files on disk.
struct Batch {
    root: PathBuf,
    /// By path, relative to `root`.
    files: BTreeMap<String, Target>,
}

struct Target {
    stamp: Stamp,
    /// In order, and without overlaps.
    edits: Vec<Edit>,
}

#[derive(Clone)]
struct Edit {
    at: usize,
    old: String,
    new: String,
}

/// Tells one version of a file from the next.
#[derive(Debug, Clone, PartialEq)]
struct Stamp {
    changed: Option<SystemTime>,
    size: u64,
    file: (u64, u64),
}

impl Stamp {
    fn of(m: &fs::Metadata) -> Stamp {
        Stamp { changed: m.modified().ok(), size: m.len(), file: os::file_id(m) }
    }
}

// ---------- What each match becomes ----------

#[derive(Debug, PartialEq)]
enum Part<'a> {
    Text(Cow<'a, str>),
    /// 0 is the whole match.
    Group(usize),
}

/// "$1" to "$99", "$&" for the whole match and "$$" for a dollar sign. A number
/// without a group in the pattern stays as it is, as in JavaScript.
fn parts(with: &str, groups: usize) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut rest = with;
    while let Some(i) = rest.find('$') {
        out.push(Part::Text(rest[..i].into()));
        let after = &rest[i + 1..];
        let digits = after.bytes().take(2).take_while(u8::is_ascii_digit).count();
        let group = (1..=digits).rev().find_map(|n| after[..n].parse().ok().filter(|g| (1..=groups).contains(g)).map(|g| (g, n)));
        let (part, used) = match (after.as_bytes().first(), group) {
            (_, Some((g, n))) => (Part::Group(g), n),
            (Some(b'&'), _) => (Part::Group(0), 1),
            (Some(b'$'), _) => (Part::Text("$".into()), 1),
            _ => (Part::Text("$".into()), 0),
        };
        out.push(part);
        rest = &after[used..];
    }
    out.push(Part::Text(rest.into()));
    out
}

/// How many groups of a pattern have a number.
fn groups(pattern: &str) -> usize {
    let mut count = 0;
    let mut class = 0; // how deep in [...]
    let mut chars = pattern.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => drop(chars.next()),
            '[' => {
                class += 1;
                // "]" right after the start is an ordinary character.
                let start = pattern[i + 1..].strip_prefix('^').unwrap_or(&pattern[i + 1..]);
                if start.starts_with(']') {
                    let skip = pattern[i + 1..].len() - start.len() + 1;
                    chars.by_ref().take(skip).for_each(drop);
                }
            }
            ']' if class > 0 => class -= 1,
            '(' if class == 0 => {
                let rest = &pattern[i + 1..];
                if !rest.starts_with('?') || rest.starts_with("?P<") || rest.starts_with("?<") {
                    count += 1;
                }
            }
            _ => {}
        }
    }
    count
}

fn expand(parts: &[Part], groups: &[&str]) -> String {
    parts
        .iter()
        .map(|p| match p {
            Part::Text(t) => t,
            Part::Group(n) => groups.get(*n).copied().unwrap_or(""),
        })
        .collect()
}

/// Work out what every match becomes, and keep that for `apply`.
pub(crate) fn preview(root: &Path, q: &Query, with: &str, id: u64, mut found: Found) -> Res {
    let parts = if q.regex { parts(with, groups(q.text)) } else { vec![Part::Text(with.into())] };
    let last = parts.iter().map(|p| if let Part::Group(n) = p { *n } else { 0 }).max().unwrap_or(0);
    if last > 0 {
        fill_groups(q, &parts, last, &mut found)?;
    } else {
        for line in found.files.values_mut().flat_map(|f| &mut f.lines) {
            for hit in &mut line.hits {
                hit.new = Some(expand(&parts, &[&line.text[hit.from..hit.to]]));
            }
        }
    }
    let mut batch = Batch { root: root.to_owned(), files: BTreeMap::new() };
    for (path, file) in &mut found.files {
        if file.open {
            continue; // the editor changes these itself
        }
        let (start, stamp) = match look(&root.join(path)) {
            Ok(r) => r,
            Err(why) => {
                file.locked = Some(why);
                continue;
            }
        };
        let edits = file.lines.iter().flat_map(|line| {
            line.hits.iter().map(|hit| Edit {
                at: start + line.at + hit.from,
                old: line.text[hit.from..hit.to].to_owned(),
                new: hit.new.clone().unwrap_or_default(),
            })
        });
        batch.files.insert(path.clone(), Target { stamp, edits: edits.collect() });
    }
    state().preview = Some((id, batch));
    let mut out = found.json();
    if let Json::Obj(m) = &mut out {
        m.insert("id".into(), id.into());
    }
    Ok(out)
}

/// Where the text starts, after a byte order mark, and the file's version.
fn look(path: &Path) -> Result<(usize, Stamp), &'static str> {
    const UNREADABLE: &str = "can't be read";
    let meta = fs::symlink_metadata(path).ok().filter(|m| m.is_file()).ok_or(UNREADABLE)?;
    let mut file = fs::File::open(path).map_err(|_| UNREADABLE)?;
    if meta.permissions().readonly() {
        return Err("read-only");
    }
    let mut first = Vec::new();
    file.by_ref().take(3).read_to_end(&mut first).map_err(|_| UNREADABLE)?;
    if first.starts_with(b"\xff\xfe") || first.starts_with(b"\xfe\xff") {
        return Err("UTF-16"); // ripgrep reads it, but its places are not those in the file
    }
    Ok((if first == BOM { 3 } else { 0 }, Stamp::of(&meta)))
}

/// Let ripgrep itself say what the groups hold: it writes the lines that match
/// once more, with marks around each match and group.
fn fill_groups(q: &Query, parts: &[Part], last: usize, found: &mut Found) -> Result<(), String> {
    let mark = format!("\u{1}{:x}\u{1}", std::process::id());
    let mut template = mark.clone();
    for n in 0..=last {
        template.push_str(&format!("${{{n}}}{mark}"));
    }
    let mut c = os::command("rg");
    c.args(["--no-config", "-a", "--no-line-number", "--no-filename", "--no-heading", "--color=never"]);
    rg_query(&mut c, q);
    c.arg("-r").arg(template).args(["--", q.text, "-"]);
    let lines: Vec<_> = found.files.values_mut().flat_map(|f| &mut f.lines).collect();
    let input: String = lines.iter().flat_map(|l| [l.text.as_str(), "\n"]).collect();
    let wrong = || "Dewim couldn't work out the groups of this search.".to_owned();
    if input.is_empty() {
        return Ok(());
    }
    if input.contains(&mark) {
        return Err(wrong());
    }
    let out = pipe(c, &input).map_err(|e| format!("Could not run ripgrep: {e}"))?;
    let mut marked = out.split_terminator('\n');
    for line in lines {
        let pieces: Vec<&str> = marked.next().ok_or_else(wrong)?.split(mark.as_str()).collect();
        // Text, then for each match: the match, its groups and the text up to the next one.
        let mut at = pieces[0].len();
        let mut seen = HashMap::new();
        for groups in pieces[1..].chunks(last + 2) {
            let whole = groups[0].len();
            seen.insert((at, at + whole), &groups[..groups.len() - 1]);
            at += whole + groups[groups.len() - 1].len();
        }
        for hit in &mut line.hits {
            let groups = seen.get(&(hit.from, hit.to)).filter(|g| g.len() == last + 1 && g[0] == &line.text[hit.from..hit.to]);
            hit.new = Some(expand(parts, groups.ok_or_else(wrong)?));
        }
    }
    Ok(())
}

// ---------- Writing ----------

/// Make changes of the last preview. `files` says which: a path, and the numbers of its matches.
pub(crate) fn apply(a: &Json) -> Res {
    let mut state = state();
    let (_, mut preview) = state.preview.take().filter(|(id, _)| a.get("id").as_i64() == Some(*id as i64)).ok_or("Search again first.")?;
    let mut skipped = Vec::new();
    let mut chosen = BTreeMap::new();
    for f in a.get("files").as_arr().unwrap_or(&[]) {
        let path = f.str_arg("path")?;
        let Some(mut target) = preview.files.remove(path) else {
            skipped.push((path.to_owned(), "it can't be changed".to_owned()));
            continue;
        };
        let mut picks: Vec<usize> = f.get("picks").as_arr().unwrap_or(&[]).iter().filter_map(|n| n.as_i64().map(|n| n as usize)).collect();
        picks.sort_unstable();
        picks.dedup();
        target.edits = picks.iter().filter_map(|&n| target.edits.get(n).cloned()).collect();
        chosen.insert(path.to_owned(), target);
    }
    preview.files = chosen;
    let (undo, answer) = write(preview, skipped, false)?;
    state.undo = Some(undo);
    Ok(answer)
}

/// Take back the last replace, in every file that nobody changed since.
pub(crate) fn undo() -> Res {
    let last = state().undo.take().ok_or("There is no replace to undo.")?;
    write(last, Vec::new(), true).map(|(_, answer)| answer)
}

fn write(batch: Batch, mut skipped: Vec<(String, String)>, undoing: bool) -> Result<(Batch, Json), String> {
    let root = os::canonicalize(&batch.root).map_err(|e| format!("Can't open the folder: {e}"))?;
    let mut back = Batch { root: batch.root, files: BTreeMap::new() };
    for (path, target) in batch.files {
        match change(&root, &path, &target, undoing) {
            Ok(undo) => drop(back.files.insert(path, undo)),
            Err(why) => skipped.push((path, why)),
        }
    }
    let count: usize = back.files.values().map(|t| t.edits.len()).sum();
    let files: Vec<&String> = back.files.keys().collect();
    let skipped: Vec<Json> = skipped.into_iter().map(|(path, why)| obj! { "path" => path, "why" => why }).collect();
    let answer = obj! { "count" => count, "files" => files, "skipped" => skipped };
    Ok((back, answer))
}

/// Change one file, if it still is what the search saw. Returns what undoes it.
fn change(root: &Path, path: &str, target: &Target, undoing: bool) -> Result<Target, String> {
    let path = root.join(path);
    let version = || match fs::symlink_metadata(&path) {
        // A folder on the way may be a link by now, to somewhere outside.
        Ok(m) if m.is_file() && os::canonicalize(&path).is_ok_and(|p| p == path) => Ok(m),
        Ok(_) => Err("it isn't a file of this folder any more".to_owned()),
        Err(e) if e.kind() == ErrorKind::NotFound => Err("it is gone".to_owned()),
        Err(e) => Err(e.to_string()),
    };
    let changed = || format!("it changed after the {}", if undoing { "replace" } else { "search" });
    let meta = version()?;
    if meta.permissions().readonly() {
        return Err("it is read-only".into());
    }
    if Stamp::of(&meta) != target.stamp {
        return Err(changed());
    }
    let data = fs::read(&path).map_err(|e| e.to_string())?;
    if data.contains(&0) {
        return Err("it is a binary file".into());
    }
    // In another encoding, only plain ASCII means the same.
    if !undoing && std::str::from_utf8(&data).is_err() && !target.edits.iter().all(|e| e.new.is_ascii()) {
        return Err("it isn't UTF-8, so the new text could be garbled in it".into());
    }
    let mut out = Vec::with_capacity(data.len());
    let mut done = 0;
    let mut back = Vec::with_capacity(target.edits.len());
    for e in &target.edits {
        let end = e.at + e.old.len();
        if e.at < done || data.get(e.at..end) != Some(e.old.as_bytes()) {
            return Err(changed());
        }
        out.extend_from_slice(&data[done..e.at]);
        back.push(Edit { at: out.len(), old: e.new.clone(), new: e.old.clone() });
        out.extend_from_slice(e.new.as_bytes());
        done = end;
    }
    out.extend_from_slice(&data[done..]);
    if out != data {
        if Stamp::of(&version()?) != target.stamp {
            return Err(changed()); // while we read it
        }
        files::write_atomic(&path, &out)?;
    }
    Ok(Target { stamp: Stamp::of(&version()?), edits: back })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{link, remove};
    use crate::search::{self, TURN};

    struct Folder(PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            remove(&self.0);
        }
    }

    /// Without ripgrep there are no regular expressions. The machine that tests Dewim on Windows may not have it.
    fn no_ripgrep() -> bool {
        cfg!(windows) && os::find("rg").is_none()
    }

    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("dewim-replace-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
        fn write(&self, name: &str, data: impl AsRef<[u8]>) {
            fs::create_dir_all(self.0.join(name).parent().unwrap()).unwrap();
            fs::write(self.0.join(name), data).unwrap();
        }
        fn read(&self, name: &str) -> Vec<u8> {
            fs::read(self.0.join(name)).unwrap()
        }
        fn text(&self, name: &str) -> String {
            String::from_utf8(self.read(name)).unwrap()
        }
        /// `flags`: r for regular expression, c for case, w for whole words.
        fn preview(&self, query: &str, with: &str, flags: &str, open: Vec<Json>) -> Json {
            let on = |f| flags.contains(f);
            let args = obj! {
                "root" => self.0.to_str().unwrap(), "query" => query, "replace" => with,
                "regex" => on('r'), "case" => on('c'), "word" => on('w'), "open" => open,
            };
            search::handle("text", &args).unwrap()
        }
        /// Replace every match, but not those for which `keep` is true.
        fn apply(&self, preview: &Json, keep: impl Fn(&str, usize) -> bool) -> Json {
            let files: Vec<Json> = preview
                .get("files")
                .as_arr()
                .unwrap()
                .iter()
                .map(|f| {
                    let path = f.get("path").as_str().unwrap();
                    let picks: Vec<usize> = (0..f.get("matches").as_arr().unwrap().len()).filter(|&n| !keep(path, n)).collect();
                    obj! { "path" => path, "picks" => picks }
                })
                .collect();
            search::handle("replace", &obj! { "id" => preview.get("id").clone(), "files" => files }).unwrap()
        }
        fn all(&self, query: &str, with: &str, flags: &str) -> Json {
            self.apply(&self.preview(query, with, flags, vec![]), |_, _| false)
        }
    }

    fn undo() -> Json {
        search::handle("undo_replace", &Json::Null).unwrap()
    }

    /// "path: why" of everything that was left alone.
    fn skipped(answer: &Json) -> Vec<String> {
        let of = |s: &Json, k: &str| s.get(k).as_str().unwrap().to_owned();
        answer.get("skipped").as_arr().unwrap().iter().map(|s| format!("{}: {}", of(s, "path"), of(s, "why"))).collect()
    }

    #[test]
    fn templates_and_groups() {
        let show = |with, n| expand(&parts(with, n), &["all", "one", "two"]);
        assert_eq!(show("<$1-$2> $& $$1 $", 2), "<one-two> all $1 $");
        assert_eq!(show("$3 $0 $12 ${1} $x é$2é", 2), "$3 $0 one2 ${1} $x étwoé");
        assert_eq!(show("$1 $&", 0), "$1 all");
        assert_eq!(expand(&parts("$12$1", 12), &["", "1", "", "", "", "", "", "", "", "", "", "", "12"]), "121");
        for (pattern, n) in [
            ("", 0), ("(a)(b(c))", 3), (r"\((a)\)", 1), ("(?:a)(?i)(?P<x>b)(?<y>c)", 2), ("[(](a)[^)(]", 1),
            ("[]()](a)", 1), ("[^](](a)", 1), ("[[:alpha:](](a)", 1), (r"[\]()](a)", 1),
        ] {
            assert_eq!(groups(pattern), n, "{pattern}");
        }
    }

    #[test]
    fn keeps_line_endings_marks_encoding_and_permissions() {
        if no_ripgrep() {
            return;
        }
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let f = Folder::new("bytes");
        f.write("crlf.txt", "foo = 1\r\nbar\r\n\r\nfoo = 2");
        f.write("bom.txt", "\u{feff}foo = 1\nfoo = 2\n");
        f.write("latin.txt", b"caf\xe9 foo = 3\nfoo = 4\n");
        let odd = if cfg!(windows) { "odd names/-é 'x'.txt" } else { "odd names/-é \"x\".txt" };
        f.write(odd, "😀 foo = 5 and foo = 6\n");
        f.write("empty.txt", "");
        f.write("late.bin", [b"foo = 7\n".as_slice(), &vec![b'a'; 200_000], b"\0foo = 8\n"].concat());
        f.write("early.bin", b"\0foo = 7\n");
        f.write("wide.txt", "\u{feff}foo = 9\n".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>());
        f.write("ignored/x.txt", "foo = 1\n");
        f.write(".ignore", "ignored\n");
        f.write("run.sh", "foo = 1\n");
        f.write("fixed.txt", "foo = 1\n");
        #[cfg(unix)]
        let mode = |name: &str, mode: Option<u32>| {
            use std::os::unix::fs::PermissionsExt;
            let p = f.0.join(name);
            if let Some(m) = mode {
                fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
            }
            fs::metadata(&p).unwrap().permissions().mode() & 0o7777
        };
        #[cfg(unix)]
        mode("run.sh", Some(0o4751));
        let mut fixed = fs::metadata(f.0.join("fixed.txt")).unwrap().permissions();
        fixed.set_readonly(true);
        fs::set_permissions(f.0.join("fixed.txt"), fixed).unwrap();
        let names = ["crlf.txt", "bom.txt", "latin.txt", odd, "late.bin", "early.bin", "wide.txt", "ignored/x.txt", "run.sh", "fixed.txt"];
        let before: Vec<_> = names.iter().map(|n| f.read(n)).collect();

        let p = f.preview(r"(foo) = (\d)", "$2 = $1!", "r", vec![]);
        let file = |name: &str| p.get("files").as_arr().unwrap().iter().find(|f| f.get("path").as_str() == Some(name)).cloned();
        assert_eq!(file("fixed.txt").unwrap().get("locked").as_str(), Some("read-only"));
        assert_eq!(file("wide.txt").unwrap().get("locked").as_str(), Some("UTF-16"));
        assert!(file("late.bin").is_none() && file("early.bin").is_none() && file("ignored/x.txt").is_none());
        let odd = file(names[3]).unwrap();
        let second = &odd.get("matches").as_arr().unwrap()[1];
        assert_eq!((second.get("col").as_i64(), second.get("endCol").as_i64(), second.get("new").as_str()), (Some(16), Some(23), Some("6 = foo!")));

        let done = f.apply(&p, |_, _| false);
        assert_eq!((done.get("count").as_i64(), skipped(&done).len()), (Some(8), 2), "{done}");
        assert_eq!(f.text("crlf.txt"), "1 = foo!\r\nbar\r\n\r\n2 = foo!");
        assert_eq!(f.text("bom.txt"), "\u{feff}1 = foo!\n2 = foo!\n");
        // The first line isn't UTF-8, so the search can't show it.
        assert_eq!(f.read("latin.txt"), b"caf\xe9 foo = 3\n4 = foo!\n");
        assert_eq!(f.text(names[3]), "😀 5 = foo! and 6 = foo!\n");
        #[cfg(unix)]
        assert_eq!(mode("run.sh", None), 0o4751);
        assert_eq!(f.text("run.sh"), "1 = foo!\n");

        let back = undo();
        assert_eq!((back.get("count").as_i64(), skipped(&back).len()), (Some(8), 0));
        let after: Vec<_> = names.iter().map(|n| f.read(n)).collect();
        assert!(before == after);
        assert!(search::handle("undo_replace", &Json::Null).is_err());

        // Text in another encoding never gets UTF-8 mixed in.
        assert_eq!(skipped(&f.all("foo = 4", "ü", "c")), ["latin.txt: it isn't UTF-8, so the new text could be garbled in it"]);
        assert_eq!(f.read("latin.txt"), before[2]);
    }

    #[test]
    fn matches_are_the_ones_shown_whatever_the_pattern() {
        if no_ripgrep() {
            return;
        }
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let f = Folder::new("patterns");
        let text = "Foo foo_bar\r\n\r\n  foo  \r\naaa $1 \\1\r\n";
        for (query, with, flags, after) in [
            ("foo", "x", "", "x x_bar\r\n\r\n  x  \r\naaa $1 \\1\r\n"),
            ("foo", "x", "c", "Foo x_bar\r\n\r\n  x  \r\naaa $1 \\1\r\n"),
            ("foo", "x", "w", "x foo_bar\r\n\r\n  x  \r\naaa $1 \\1\r\n"),
            ("foo", "", "", " _bar\r\n\r\n    \r\naaa $1 \\1\r\n"),
            // Without regular expressions, nothing in either field is special.
            ("$1", "$& $$ $1 \\0", "", "Foo foo_bar\r\n\r\n  foo  \r\naaa $& $$ $1 \\0 \\1\r\n"),
            ("(f)(o+)", "$2$1", "rw", "ooF foo_bar\r\n\r\n  oof  \r\naaa $1 \\1\r\n"),
            ("foo", "[$&]", "r", "[Foo] [foo]_bar\r\n\r\n  [foo]  \r\naaa $1 \\1\r\n"),
            ("^", "// ", "r", "// Foo foo_bar\r\n// \r\n//   foo  \r\n// aaa $1 \\1\r\n"),
            ("$", ";", "r", "Foo foo_bar;\r\n;\r\n  foo  ;\r\naaa $1 \\1;\r\n"),
            (r"(\s+)$", "", "r", "Foo foo_bar\r\n\r\n  foo\r\naaa $1 \\1\r\n"),
            (r"(\s*)$", "<$1>", "r", "Foo foo_bar<>\r\n<>\r\n  foo<  >\r\naaa $1 \\1<>\r\n"),
            ("(o)|(a)", "[$1|$2]", "rc", "F[o|][o|] f[o|][o|]_b[|a]r\r\n\r\n  f[o|][o|]  \r\n[|a][|a][|a] $1 \\1\r\n"),
            (".*", "$&$&", "r", "Foo foo_barFoo foo_bar\r\n\r\n  foo    foo  \r\naaa $1 \\1aaa $1 \\1\r\n"),
        ] {
            f.write("a.txt", text);
            // The same text in an editor gets the same matches.
            f.write("b.txt", "something else");
            let open = vec![obj! { "path" => f.0.join("b.txt").to_str().unwrap(), "text" => text }];
            let p = f.preview(query, with, flags, open);
            let files = p.get("files").as_arr().unwrap();
            assert_eq!(files[0].get("matches"), files[1].get("matches"), "{query}");
            assert_eq!((files[0].get("open"), files[1].get("open")), (&Json::Bool(false), &Json::Bool(true)));
            let count = files[0].get("matches").as_arr().unwrap().len();
            let done = f.apply(&p, |path, _| path == "b.txt");
            assert_eq!((f.text("a.txt").as_str(), f.text("b.txt").as_str()), (after, "something else"), "{query} {with} {flags}");
            assert_eq!(done.get("count").as_i64(), Some(count as i64));
            undo();
            assert_eq!(f.text("a.txt"), text);
        }
    }

    #[test]
    fn leaves_out_matches_and_files_that_changed() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let f = Folder::new("changed");
        for name in ["a", "b", "c", "d", "e", "sub/f", "same"] {
            f.write(name, "one one\none\n");
        }
        let outside = Folder::new("outside");
        outside.write("f", "one one\none\n");
        link(outside.0.join("f"), f.0.join("link"));
        let p = f.preview("one", "three", "", vec![]);
        assert_eq!(p.get("files").as_arr().unwrap().len(), 7);
        std::thread::sleep(std::time::Duration::from_millis(15));
        f.write("b", "one one\none!\n");
        f.write("c", "one two\none\n");
        fs::remove_file(f.0.join("d")).unwrap();
        fs::remove_file(f.0.join("e")).unwrap();
        link(outside.0.join("f"), f.0.join("e"));
        fs::rename(f.0.join("sub"), f.0.join("old")).unwrap();
        link(&outside.0, f.0.join("sub"));
        let done = f.apply(&p, |path, n| path == "a" && n == 1);
        assert_eq!(skipped(&done), [
            "b: it changed after the search", "c: it changed after the search", "d: it is gone",
            "e: it isn't a file of this folder any more", "sub/f: it isn't a file of this folder any more",
        ]);
        assert_eq!(done.get("files"), &vec!["a", "same"].into());
        assert_eq!((f.text("a"), f.text("same")), ("three one\nthree\n".into(), "three three\nthree\n".into()));
        assert_eq!((f.text("b"), outside.text("f")), ("one one\none!\n".into(), "one one\none\n".into()));
        assert!(fs::symlink_metadata(f.0.join("link")).unwrap().is_symlink());

        // What was shown once is used once.
        assert!(search::handle("replace", &obj! { "id" => p.get("id").clone(), "files" => Vec::<Json>::new() }).is_err());
        // Someone worked on one of them after the replace: undo keeps that.
        std::thread::sleep(std::time::Duration::from_millis(15));
        f.write("same", "three three\nthree\nmore\n");
        let back = undo();
        assert_eq!(skipped(&back), ["same: it changed after the search".replace("search", "replace")]);
        assert_eq!((f.text("a"), f.text("same")), ("one one\none\n".into(), "three three\nthree\nmore\n".into()));
    }

    #[test]
    fn many_and_long() {
        if no_ripgrep() {
            return;
        }
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let f = Folder::new("many");
        for n in 0..300 {
            f.write(&format!("d{}/{n}.txt", n % 7), "ab\n".repeat(10));
        }
        f.write("one line.js", "x ab;".repeat(100_000));
        let p = f.preview("(a)b", "$1$1", "r", vec![]);
        assert_eq!((p.get("truncated").as_bool(), p.get("count").as_i64()), (Some(true), Some(20_000)));
        fs::remove_file(f.0.join("one line.js")).unwrap();
        let start = std::time::Instant::now();
        let done = f.all("(a)b", "$1$1", "r");
        println!("300 files in {:?}", start.elapsed());
        assert_eq!((done.get("count").as_i64(), done.get("files").as_arr().unwrap().len()), (Some(3000), 300));
        assert_eq!(f.text("d0/0.txt"), "aa\n".repeat(10));
        assert_eq!(undo().get("count").as_i64(), Some(3000));
        assert_eq!(f.text("d6/6.txt"), "ab\n".repeat(10));
    }
}
