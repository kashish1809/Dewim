//! Notes: links between Markdown files, backlinks, tags, search, daily notes and the graph.
//! The open folder is the vault. Each vault's notes are indexed in memory and
//! brought up to date by modification time on every query, so no watcher is needed.

use crate::{files, os, Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs, io,
    ops::Range,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

const MAX_NOTES: usize = 20_000;
const MAX_SIZE: u64 = 2 * 1024 * 1024;
const SKIP: &[&str] = &["node_modules", "target", "dist", "build"];

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "link_text" => return link_text(a),
        "set_properties_text" => {
            let props = match a.get("properties") {
                Json::Obj(m) => m.clone(),
                _ => return Err("missing object argument 'properties'".into()),
            };
            if props.keys().any(|k| k.trim().is_empty()) {
                return Err("A property needs a name.".into());
            }
            return Ok(set_properties(a.str_arg("text")?, &props).into());
        }
        _ => {}
    }
    let root = a.str_arg("root")?;
    let root = PathBuf::from(root);
    if !root.is_absolute() {
        return Err("The folder must be an absolute path.".into());
    }
    match cmd {
        "list" => with(&root, |v| Ok(v.notes.iter().map(|n| n.summary()).collect::<Vec<_>>().into())),
        "note" => {
            let path = inside_root(&root, note_path(&root, a.str_arg("path")?))?;
            with(&root, |v| match v.find(&path) {
                Some(i) => Ok(v.note_json(i)),
                None => {
                    let text = read(&path)?;
                    let n = Note::parse(&root, &path, 0, 0, text);
                    Ok(v.json_of(&n))
                }
            })
        }
        "resolve" => {
            let from = a.get("from").as_str().map(|f| note_path(&root, f));
            with(&root, |v| Ok(v.resolve_link(a.str_arg("link")?, from.as_deref())))
        }
        "backlinks" => {
            let path = note_path(&root, a.str_arg("path")?);
            with(&root, |v| Ok(v.backlinks(&path).into()))
        }
        "unlinked" => {
            let path = note_path(&root, a.str_arg("path")?);
            with(&root, |v| Ok(v.unlinked(&path).into()))
        }
        "tags" => with(&root, |v| Ok(v.tags())),
        "search" => {
            let limit = a.get("limit").as_i64().unwrap_or(200).clamp(1, 100_000) as usize;
            with(&root, |v| Ok(v.search(a.str_arg("query")?, limit).into()))
        }
        "graph" => {
            let path = a.get("path").as_str().map(|p| note_path(&root, p));
            let depth = a.get("depth").as_i64().unwrap_or(1).clamp(0, 50) as usize;
            with(&root, |v| Ok(v.graph(path.as_deref(), depth)))
        }
        "rename" => {
            let (from, to) = (note_path(&root, a.str_arg("from")?), note_path(&root, a.str_arg("to")?));
            rename(&root, &from, &to)
        }
        "daily" => daily(&root, a.get("date").as_str(), a.get("offset").as_i64().unwrap_or(0)),
        "templates" => Ok(templates(&root).into()),
        "apply_template" => {
            let dir = templates_dir(&root);
            let path = inside_root(&dir, note_path(&dir, a.str_arg("template")?))?;
            let path = if path.exists() { path } else { path.with_file_name(format!("{}.md", path.file_name().unwrap_or_default().to_string_lossy())) };
            let text = read(&path)?;
            Ok(fill_template(&text, a.str_arg("title")?, now()).into())
        }
        "attachment" => {
            let from = a.get("from").as_str().filter(|f| !f.is_empty()).map(|f| note_path(&root, f));
            attachment(&root, from.as_deref(), a.str_arg("name")?, a.str_arg("data")?)
        }
        _ => Err(format!("unknown command notes.{cmd}")),
    }
}

// ---------- Settings ----------

fn setting(key: &str, default: &str) -> String {
    let all = crate::settings::handle("get", &Json::Null).unwrap_or(Json::Null);
    match all.get(key).as_str().map(str::trim) {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => default.to_owned(),
    }
}

/// A folder named in the settings, kept inside the vault.
fn folder(root: &Path, key: &str, default: &str) -> PathBuf {
    let name = setting(key, default);
    let rel = Path::new(&name);
    if rel.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return root.join(default);
    }
    normalize(&root.join(rel))
}

fn templates_dir(root: &Path) -> PathBuf {
    folder(root, "notesTemplatesFolder", "Templates")
}

// ---------- Paths ----------

fn note_path(root: &Path, p: &str) -> PathBuf {
    let p = Path::new(p);
    normalize(&if p.is_absolute() { p.to_path_buf() } else { root.join(p) })
}

/// Drops "." and resolves ".." by name only, so paths compare equal however they were written.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

fn inside_root(root: &Path, path: PathBuf) -> Result<PathBuf, String> {
    if !path.starts_with(root) || path == root {
        return Err(format!("{} is not in the folder.", os::path_text(&path)));
    }
    match files::path_problem(&path) {
        Some(why) => Err(why),
        None => Ok(path),
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn stem_of(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Makes a folder of the vault, unless a link on the way would lead out of it.
fn make_folder(root: &Path, dir: &Path) -> Result<(), String> {
    if let Some(why) = files::path_problem(dir) {
        return Err(why);
    }
    let fail = |e: io::Error| format!("Could not create {}: {e}", os::path_text(dir));
    let real = os::canonicalize(root).map_err(fail)?;
    let there = dir.ancestors().find(|d| fs::symlink_metadata(d).is_ok()).unwrap_or(root);
    if !os::canonicalize(there).map_err(fail)?.starts_with(real) {
        return Err(format!("{} leads out of the folder.", rel_of(root, there)));
    }
    fs::create_dir_all(dir).map_err(fail)
}

/// Saves a new file; false when there is something with its name, which stays as it is.
fn create(path: &Path, data: &[u8]) -> Result<bool, String> {
    match fs::File::options().write(true).create_new(true).open(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(format!("Could not save {}: {e}", os::path_text(path))),
        Ok(_) => {}
    }
    files::write_atomic(path, data).map(|()| true).map_err(|e| {
        // Only the empty file that took the name is left, which is no use to anyone.
        if fs::metadata(path).is_ok_and(|m| m.len() == 0) {
            let _ = fs::remove_file(path);
        }
        format!("Could not save {}: {e}", os::path_text(path))
    })
}

fn read(path: &Path) -> Result<String, String> {
    let m = fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", os::path_text(path)))?;
    if !m.is_file() || m.len() > MAX_SIZE {
        return Err(format!("{} is not a note Dewim can read.", os::path_text(path)));
    }
    fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", os::path_text(path)))
}

// ---------- Parsing ----------

const BOM: char = '\u{feff}';

#[derive(Clone, Debug)]
struct Link {
    target: String,
    heading: Option<String>,
    block: Option<String>,
    alias: Option<String>,
    embed: bool,
    /// A Markdown link `[text](file.md)`, whose target is a path relative to the note.
    markdown: bool,
    line: usize,
    col: usize,
    /// The bytes of the whole link in the note's text.
    start: usize,
    end: usize,
    /// The bytes of the target alone, which are all a rename replaces.
    name: Range<usize>,
}

#[derive(Clone, Debug)]
struct Heading {
    level: usize,
    text: String,
    line: usize,
}

#[derive(Clone, Debug, Default)]
struct Note {
    path: PathBuf,
    rel: String,
    stem: String,
    /// In nanoseconds, so an edit within the same second is still seen.
    mtime: i64,
    size: u64,
    aliases: Vec<String>,
    tags: Vec<String>,
    props: BTreeMap<String, Json>,
    links: Vec<Link>,
    headings: Vec<Heading>,
    blocks: Vec<(String, usize)>,
    text: String,
    /// Bytes of the text that hold no plain words: frontmatter, code and links.
    masked: Vec<(usize, usize)>,
    /// The file isn't UTF-8, so its text here is not all of it and must never be written back.
    lossy: bool,
}

fn utf16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Walks along a text and tells the line and the UTF-16 column of each place on the way.
struct Walk<'a> {
    text: &'a str,
    at: usize,
    line: usize,
    col: usize,
    /// Where the line starts, and its text as `shown` made it.
    start: usize,
    shown: Option<String>,
}

impl<'a> Walk<'a> {
    fn new(text: &'a str) -> Walk<'a> {
        let at = if text.starts_with(BOM) { BOM.len_utf8() } else { 0 };
        Walk { text, at, line: 1, col: 1, start: at, shown: None }
    }

    /// Goes on to a byte that is not before the last one.
    fn to(&mut self, at: usize) -> (usize, usize) {
        let part = &self.text[self.at..at];
        if let Some(last) = part.rfind('\n') {
            self.line += part.bytes().filter(|b| *b == b'\n').count();
            self.start = self.at + last + 1;
            self.col = 1 + utf16(&self.text[self.start..at]);
            self.shown = None;
        } else {
            self.col += utf16(part);
        }
        self.at = at;
        (self.line, self.col)
    }

    /// The line it is on, short enough for a list.
    fn shown(&mut self) -> String {
        let (text, start) = (self.text, self.start);
        self.shown.get_or_insert_with(|| short(text[start..].split('\n').next().unwrap_or(""))).clone()
    }
}

/// The first 200 UTF-16 units of a line without the space around it. The page compares them with its own.
fn short(line: &str) -> String {
    let mut units = 0;
    line.trim()
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 200
        })
        .collect()
}

/// The end of the range that holds a byte. The ranges are in order and apart.
fn range_at(ranges: &[(usize, usize)], at: usize) -> Option<usize> {
    let next = ranges.partition_point(|(start, _)| *start <= at);
    ranges[..next].last().map(|(_, end)| *end).filter(|end| at < *end)
}

/// Ranges in order, with those that touch made one.
fn merged(mut ranges: Vec<(usize, usize)>) -> Vec<(usize, usize)> {
    ranges.sort_unstable();
    let mut out: Vec<(usize, usize)> = vec![];
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Whether a backslash takes away the meaning of the byte at `at`.
fn escaped(b: &[u8], at: usize) -> bool {
    b[..at].iter().rev().take_while(|c| **c == b'\\').count() % 2 == 1
}

/// A line of a note, without its line break.
struct Line<'a> {
    text: &'a str,
    /// Where it starts in the note, in bytes.
    at: usize,
    /// Whether it is frontmatter or in a code fence, which hold no links or tags.
    skip: bool,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    let top = frontmatter(text).map_or(0, |(_, n)| n);
    let mut fence = None;
    let mut at = 0;
    text.split('\n')
        .enumerate()
        .map(|(i, raw)| {
            let mut line = Line { text: raw.strip_suffix('\r').unwrap_or(raw), at, skip: false };
            at += raw.len() + 1;
            if let Some(rest) = line.text.strip_prefix(BOM).filter(|_| i == 0) {
                line.at += BOM.len_utf8();
                line.text = rest;
            }
            line.skip = i < top || fenced(line.text, &mut fence);
            line
        })
        .collect()
}

/// An open code fence: its marks, how many quotes it is in, and how far the list item it
/// started in is indented.
struct Fence {
    mark: u8,
    len: usize,
    quotes: usize,
    indent: usize,
}

/// Whether a line belongs to a code fence, which it may open or close.
fn fenced(line: &str, fence: &mut Option<Fence>) -> bool {
    let (quotes, mut rest) = unquoted(line);
    if let Some(f) = fence {
        let t = rest.trim_start();
        let indent: usize = rest[..rest.len() - t.len()].bytes().map(|b| if b == b'\t' { 4 } else { 1 }).sum();
        if quotes > f.quotes || quotes == f.quotes && (t.is_empty() || indent >= f.indent) {
            let n = t.bytes().take_while(|b| *b == f.mark).count();
            if quotes == f.quotes && n >= f.len && t[n..].trim().is_empty() {
                *fence = None;
            }
            return true;
        }
        // The quote or the list item is over, and its code with it.
        *fence = None;
    }
    // A fence may start on the line of a list item.
    let all = rest.len();
    let mut indent = 0;
    while let Some(r) = item(rest) {
        rest = r;
        indent = all - rest.len() + 1;
    }
    let t = rest.trim_start();
    let Some(mark) = t.bytes().next().filter(|b| matches!(b, b'`' | b'~')) else { return false };
    let len = t.bytes().take_while(|b| *b == mark).count();
    // Backticks later in the line make it inline code.
    if len < 3 || mark == b'`' && t[len..].contains('`') {
        return false;
    }
    *fence = Some(Fence { mark, len, quotes, indent });
    true
}

/// How many quotes a line is in, and the line without their marks.
fn unquoted(line: &str) -> (usize, &str) {
    let (mut quotes, mut rest) = (0, line);
    while let Some(r) = rest.trim_start_matches([' ', '\t']).strip_prefix('>') {
        quotes += 1;
        rest = r.strip_prefix(' ').unwrap_or(r);
    }
    (quotes, rest)
}

/// What comes after the mark of a list item, such as `-` or `1.`.
fn item(line: &str) -> Option<&str> {
    let t = line.trim_start_matches([' ', '\t']);
    let rest = match t.strip_prefix(['-', '*', '+']) {
        Some(rest) => rest,
        None => {
            let rest = t.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.strip_prefix(['.', ')']).filter(|_| rest.len() < t.len())?
        }
    };
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then_some(rest)
}

/// The level of a heading line, else 0.
fn heading_level(line: &str) -> usize {
    let n = line.bytes().take_while(|b| *b == b'#').count();
    if n <= 6 && line[n..].starts_with([' ', '\t']) { n } else { 0 }
}

/// Whether a line is the one under a table's header, such as `|---|:-:|`.
fn table_rule(line: &str) -> bool {
    line.contains('|') && line.contains('-') && line.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b'>' | b' ' | b'\t' | b'\r'))
}

/// Byte ranges of a note in which inline code and the text of a link may go on over a line
/// break: paragraphs, or else single lines.
fn blocks(text: &str, lines: &[Line]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    // How many quotes the line before is in, when its paragraph may go on.
    let mut open = None;
    let mut table = false;
    for (i, line) in lines.iter().enumerate() {
        if line.skip {
            (open, table) = (None, false);
            continue;
        }
        let (quotes, rest) = unquoted(line.text);
        let t = rest.trim();
        let rule = t.bytes().all(|b| matches!(b, b'-' | b'=' | b'*' | b'_' | b' ')); // an empty line too
        let end = line.at + line.text.len();
        table = !t.is_empty() && (table || t.contains('|') && lines.get(i + 1).is_some_and(|l| table_rule(l.text)));
        let alone = rule || table || heading_level(t) > 0 || definition(text, line.at, end).is_some();
        match out.last_mut() {
            Some(last) if open == Some(quotes) && !alone && item(rest).is_none() => last.1 = end,
            _ => out.push((line.at, end)),
        }
        open = (!alone).then_some(quotes);
    }
    out
}

/// Byte ranges of inline code: from one run of backticks to the next as long.
fn code_spans(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut runs: Vec<(usize, usize)> = vec![];
    for (at, _) in text.match_indices('`') {
        match runs.last_mut() {
            Some((start, n)) if *start + *n == at => *n += 1,
            _ => runs.push((at, 1)),
        }
    }
    let mut alike: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, (_, n)) in runs.iter().enumerate() {
        alike.entry(*n).or_default().push(i);
    }
    let (mut out, mut i) = (vec![], 0);
    while i < runs.len() {
        let (mut at, mut n) = runs[i];
        if escaped(b, at) {
            (at, n) = (at + 1, n - 1);
        }
        let close = alike.get(&n).and_then(|all| all.get(all.partition_point(|x| *x <= i)));
        i = match close {
            Some(close) => {
                out.push((at, runs[*close].0 + n));
                close + 1
            }
            None => i + 1,
        };
    }
    out
}

/// The links of a note in order, and the byte ranges of its inline code.
fn links(text: &str, lines: &[Line]) -> (Vec<Link>, Vec<(usize, usize)>) {
    let b = text.as_bytes();
    let blocks = blocks(text, lines);
    let code: Vec<_> = blocks.iter().flat_map(|(s, e)| code_spans(&text[*s..*e]).into_iter().map(move |(a, b)| (s + a, s + b))).collect();
    let mut out = vec![];
    for (from, to) in &blocks {
        let mut i = *from;
        while let Some(at) = text[i..*to].find("[[").map(|n| i + n) {
            i = at + 1;
            // The target ends at the first bracket, as in the preview.
            let Some(close) = text[at + 2..*to].find(['[', ']', '\n']).map(|n| at + 2 + n) else { break };
            if close == at + 2 || !text[close..].starts_with("]]") || escaped(b, at) || range_at(&code, at).is_some() {
                continue;
            }
            let mut l = parse_inner(&text[at + 2..close]);
            l.embed = at > *from && b[at - 1] == b'!' && !escaped(b, at - 1);
            l.name = at + 2 + l.name.start..at + 2 + l.name.end;
            (l.start, l.end) = (at - usize::from(l.embed), close + 2);
            i = l.end;
            out.push(l);
        }
    }
    // Markdown links to notes: [text](path.md)
    for a in addresses(text, &blocks, &merged(code.iter().copied().chain(out.iter().map(|l| (l.start, l.end))).collect())) {
        let (file, anchor) = a.parts(text);
        let target = path_in(file);
        if !target.to_ascii_lowercase().ends_with(".md") || has_scheme(file) {
            continue;
        }
        out.push(Link {
            target,
            heading: anchor.map(percent_decoded),
            block: None,
            alias: a.text.map(|(s, e)| text[s..e].to_owned()),
            embed: a.embed,
            markdown: true,
            line: 0,
            col: 0,
            start: a.start,
            end: a.end,
            name: a.from..a.from + file.len(),
        });
    }
    out.sort_by_key(|l| l.start);
    let mut walk = Walk::new(text);
    for l in &mut out {
        (l.line, l.col) = walk.to(l.start);
    }
    (out, code)
}

/// A Markdown link or image `[text](address "title")`, or a definition `[name]: address`.
struct Address {
    /// The bytes of the whole link.
    start: usize,
    end: usize,
    /// The bytes of its text; a definition has none.
    text: Option<(usize, usize)>,
    embed: bool,
    /// The bytes of the address, without the `<` and `>` it may be in.
    from: usize,
    to: usize,
}

impl Address {
    /// The path and the part after `#`.
    fn parts<'a>(&self, text: &'a str) -> (&'a str, Option<&'a str>) {
        let all = &text[self.from..self.to];
        all.split_once('#').map_or((all, None), |(path, anchor)| (path, Some(anchor)))
    }
}

/// The Markdown links, images and definitions in these parts of a text, outside the masked bytes.
fn addresses(text: &str, blocks: &[(usize, usize)], masked: &[(usize, usize)]) -> Vec<Address> {
    let mut out = vec![];
    for (from, to) in blocks {
        let b = &text.as_bytes()[..*to];
        if let Some(a) = definition(text, *from, *to) {
            out.push(a);
            continue;
        }
        let (mut open, mut i) = (vec![], *from);
        while i < b.len() {
            if matches!(b[i], b'\\' | b'[' | b']') {
                if let Some(end) = range_at(masked, i) {
                    i = end;
                    continue;
                }
            }
            match b[i] {
                b'\\' => i += 1,
                b'[' => open.push(i),
                b']' => {
                    let start = open.pop().filter(|_| b.get(i + 1) == Some(&b'('));
                    if let Some((start, (from, to, end))) = start.and_then(|s| Some((s, address(b, i + 2)?))) {
                        let embed = start > 0 && b[start - 1] == b'!' && !escaped(b, start - 1);
                        out.push(Address { start: start - usize::from(embed), end, text: Some((start + 1, i)), embed, from, to });
                        i = end;
                        continue;
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

/// A line `[name]: address`, whose address other links give by its name.
fn definition(text: &str, from: usize, to: usize) -> Option<Address> {
    let line = &text[from..to];
    let t = line.trim_start_matches(' ');
    // `[^1]:` is a footnote.
    if line.len() - t.len() > 3 || !t.starts_with('[') || t.starts_with("[^") || line.contains('\n') {
        return None;
    }
    let colon = t.find("]:")?;
    if t[1..colon].contains(['[', ']']) || t[1..colon].trim().is_empty() {
        return None;
    }
    let b = &text.as_bytes()[..to];
    let at = blank(b, to - t.len() + colon + 2);
    let angle = b.get(at) == Some(&b'<');
    let start = at + usize::from(angle);
    let end = (start..b.len()).find(|i| if angle { b[*i] == b'>' } else { matches!(b[*i], b' ' | b'\t') });
    let end = end.or((!angle).then_some(b.len()))?;
    // Only a title may follow.
    let rest = text[end + usize::from(angle)..b.len()].trim();
    let title = rest.is_empty() || rest.starts_with(['"', '\'', '(']);
    (title && end > start).then_some(Address { start: from, end: b.len(), text: None, embed: false, from: start, to: end })
}

/// Longer addresses can't name a file.
const MAX_ADDRESS: usize = 4096;

/// The address that starts at `at`, just after `](`: its bytes, and where the link ends.
fn address(b: &[u8], at: usize) -> Option<(usize, usize, usize)> {
    let b = &b[..b.len().min(at + MAX_ADDRESS)];
    let from = blank(b, at);
    if b.get(from) == Some(&b'<') {
        let to = (from + 1..b.len()).find(|i| matches!(b[*i], b'<' | b'>' | b'\n') && !escaped(b, *i))?;
        return if b[to] == b'>' { Some((from + 1, to, link_end(b, to + 1)?)) } else { None };
    }
    let (mut i, mut depth, mut spaced) = (from, 0, false);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b')' => {
                let space = b[from..i].iter().rev().take_while(|c| c.is_ascii_whitespace()).count();
                return Some((from, i - space, i + 1));
            }
            // An address ends at a space, but one that was typed with spaces still says what it means.
            c if c.is_ascii_whitespace() && !spaced => {
                if let Some(end) = link_end(b, i) {
                    return Some((from, i, end));
                }
                spaced = true;
            }
            _ => {}
        }
        if spaced && b.get(i) == Some(&b'\n') {
            return None;
        }
        i += 1;
    }
    None
}

/// Where a link ends whose address ends at `at`, after a title if it has one.
fn link_end(b: &[u8], at: usize) -> Option<usize> {
    let i = blank(b, at);
    let quote = match b.get(i)? {
        b')' => return Some(i + 1),
        c @ (b'"' | b'\'') if i > at => *c,
        b'(' if i > at => b')',
        _ => return None,
    };
    let close = (i + 1..b.len()).find(|k| b[*k] == quote && !escaped(b, *k))?;
    let end = blank(b, close + 1);
    (b.get(end) == Some(&b')')).then_some(end + 1)
}

/// The first byte from `at` on that is not a space.
fn blank(b: &[u8], at: usize) -> usize {
    at + b.get(at..).map_or(0, |rest| rest.iter().take_while(|c| c.is_ascii_whitespace()).count())
}

/// Whether an address starts with a scheme, such as `https:`, so that it is no path.
fn has_scheme(address: &str) -> bool {
    let scheme = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    address.split_once(':').is_some_and(|(s, _)| scheme(s))
}

/// The path an address means, in which `\(` and `%28` both stand for a bracket.
fn path_in(address: &str) -> String {
    let mut out = String::with_capacity(address.len());
    let mut chars = address.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '\\' && next.is_ascii_punctuation() => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    percent_decoded(&out)
}

/// An address for a path: what would end it or mean something else is written as `%28`.
fn address_of(path: &str, angle: bool) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        let plain = match c {
            ' ' => angle,
            '(' | ')' => angle,
            '%' | '#' | '?' | '<' | '>' | '\\' | '"' | '`' | '|' | '[' | ']' => false,
            c => !c.is_whitespace() && !c.is_control(),
        };
        if plain {
            out.push(c);
        } else {
            out.extend(c.encode_utf8(&mut [0; 4]).bytes().map(|b| format!("%{b:02X}")));
        }
    }
    out
}

fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        match (b[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

/// The inside of `[[ ]]`: target, then #heading or #^block, then |alias. In a table the bar is written `\|`.
fn parse_inner(inner: &str) -> Link {
    let (rest, alias) = inner.split_once('|').map_or((inner, None), |(r, a)| (r.strip_suffix('\\').unwrap_or(r), Some(a.trim().to_owned())));
    let (target, sub) = rest.split_once('#').map_or((rest, None), |(t, s)| (t, Some(s.trim())));
    let (heading, block) = match sub {
        Some(s) if s.starts_with('^') => (None, Some(s[1..].to_owned())),
        Some(s) if !s.is_empty() => (Some(s.to_owned()), None),
        _ => (None, None),
    };
    let start = target.len() - target.trim_start().len();
    let target = target.trim().to_owned();
    Link {
        name: start..start + target.len(),
        target,
        heading,
        block,
        alias,
        embed: false,
        markdown: false,
        line: 0,
        col: 0,
        start: 0,
        end: 0,
    }
}

fn tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

/// Tags written in a line that starts at the byte `start` of the note, outside the masked bytes.
fn line_tags(line: &str, start: usize, masked: &[(usize, usize)]) -> Vec<String> {
    let mut out = vec![];
    for (at, _) in line.match_indices('#') {
        if range_at(masked, start + at).is_some() {
            continue;
        }
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | ',' | '[')) {
            continue;
        }
        let tag: String = line[at + 1..].chars().take_while(|c| tag_char(*c)).collect();
        let tag = tag.trim_end_matches('/');
        if !tag.is_empty() && tag.chars().any(|c| !c.is_ascii_digit()) && !tag.starts_with('/') {
            out.push(tag.to_owned());
        }
    }
    out
}

/// The frontmatter's lines and the number of lines it takes, fences included.
fn frontmatter(text: &str) -> Option<(Vec<&str>, usize)> {
    let mut it = text.strip_prefix(BOM).unwrap_or(text).split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    if it.next()?.trim_end() != "---" {
        return None;
    }
    let mut body = vec![];
    for l in it {
        if matches!(l.trim_end(), "---" | "...") {
            // Without a key first, these are two lines across the page with text between them.
            let first = body.iter().find(|l: &&&str| !l.trim().is_empty() && !l.trim_start().starts_with('#'));
            if first.is_some_and(|l| key_of(l).is_none()) {
                return None;
            }
            let n = body.len() + 2;
            return Some((body, n));
        }
        body.push(l);
    }
    None
}

/// The key of a frontmatter line such as `title: x`, and what follows its colon.
fn key_of(line: &str) -> Option<(String, &str)> {
    if line.starts_with([' ', '\t', '-', '#', '[', ']', '{', '}']) {
        return None;
    }
    let quoted = if line.starts_with(['"', '\'']) { quote_end(line) } else { None };
    if let Some(end) = quoted {
        let value = line[end + 1..].trim_start().strip_prefix(':')?;
        return scalar(&line[..=end]).as_str().filter(|k| !k.is_empty()).map(|k| (k.to_owned(), value));
    }
    let b = line.as_bytes();
    let colon = line.match_indices(':').map(|(i, _)| i).find(|i| matches!(b.get(i + 1), None | Some(b' ' | b'\t')));
    let colon = colon.or_else(|| line.find(':'))?;
    let key = line[..colon].trim();
    (!key.is_empty()).then(|| (key.to_owned(), &line[colon + 1..]))
}

/// Where the quote ends that a text starts with.
fn quote_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let quote = *b.first()?;
    let mut i = 1;
    while i < b.len() {
        if b[i] == b'\\' && quote == b'"' || b[i] == quote && quote == b'\'' && b.get(i + 1) == Some(&quote) {
            i += 1;
        } else if b[i] == quote {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Top-level keys of the frontmatter, each with the lines it takes. Comments and empty lines
/// after a value belong to no key, nor does a line that can't be part of one.
fn entries(lines: &[&str]) -> Vec<(String, Range<usize>)> {
    let mut out: Vec<(String, Range<usize>)> = vec![];
    // Whether the last key can still go on, and whether a bracket in its value is open.
    let (mut goes_on, mut open) = (false, false);
    for (i, l) in lines.iter().enumerate() {
        if let Some((key, value)) = key_of(l) {
            let value = uncommented(value);
            (goes_on, open) = (true, value.starts_with(['[', '{']) && !value.ends_with([']', '}']));
            out.push((key, i..i + 1));
        } else if !l.trim().is_empty() && !l.starts_with('#') {
            goes_on = goes_on && (open || l.starts_with([' ', '\t']) || is_item(l));
            open = open && !uncommented(l).ends_with([']', '}']);
            if let Some((_, range)) = out.last_mut().filter(|_| goes_on) {
                range.end = i + 1;
            }
        }
    }
    out
}

/// A value without the comment after it.
fn uncommented(s: &str) -> &str {
    let s = s.trim();
    let b = s.as_bytes();
    let flow = s.starts_with(['[', '{']);
    let mut i = 0;
    while i < b.len() {
        let opens = i == 0 || flow && matches!(b[i - 1], b' ' | b',' | b'[' | b'{' | b':');
        if opens && matches!(b[i], b'"' | b'\'') {
            let Some(end) = quote_end(&s[i..]) else { return s };
            i += end;
        } else if b[i] == b'#' && i > 0 && matches!(b[i - 1], b' ' | b'\t') {
            return s[..i].trim_end();
        }
        i += 1;
    }
    s
}

/// The items of an inline list, from the text between its brackets.
fn flow_items(inner: &str) -> Vec<&str> {
    let b = inner.as_bytes();
    let (mut out, mut start, mut depth, mut i) = (vec![], 0, 0usize, 0);
    while i < b.len() {
        match b[i] {
            b'"' | b'\'' if inner[start..i].trim().is_empty() => i += quote_end(&inner[i..]).unwrap_or(0),
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&inner[start..]);
    out.into_iter().map(str::trim).filter(|s| !s.is_empty()).collect()
}

fn scalar(s: &str) -> Json {
    let s = s.trim();
    if s.len() >= 2 && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\''))) {
        if s.starts_with('"') {
            if let Ok(Json::Str(v)) = Json::parse(s) {
                return v.into();
            }
        }
        return s[1..s.len() - 1].replace("''", "'").into();
    }
    match s {
        "" | "~" | "null" => return Json::Null,
        "true" => return true.into(),
        "false" => return false.into(),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        return i.into();
    }
    if s.contains('.') {
        if let Ok(f) = s.parse::<f64>() {
            return f.into();
        }
    }
    s.into()
}

/// How a key's value is written, from its lines.
enum Style {
    /// On the key's line, and maybe going on after it.
    Plain(String),
    /// Text on the lines after a `|`, or after a `>`, which makes them one line.
    Block { folded: bool },
    /// `- item` lines, or lines of another kind.
    Below,
}

fn style(lines: &[&str]) -> Style {
    let first = key_of(lines[0]).map_or("", |(_, value)| value).trim();
    let value = uncommented(first);
    if value.strip_prefix(['|', '>']).is_some_and(|m| m.bytes().all(|b| matches!(b, b'+' | b'-' | b'0'..=b'9'))) {
        return Style::Block { folded: value.starts_with('>') };
    }
    if value.is_empty() || value == "#" || value.starts_with("# ") {
        return Style::Below;
    }
    let mut all = value.to_owned();
    for l in lines[1..].iter().map(|l| uncommented(l)).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        all.push(' ');
        all.push_str(l);
    }
    Style::Plain(all)
}

/// Whether a line is an item of a list.
fn is_item(line: &str) -> bool {
    let t = line.trim();
    t == "-" || t.starts_with("- ")
}

fn yaml_value(lines: &[&str]) -> Json {
    let style = style(lines);
    if let Style::Plain(all) = &style {
        return match all.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            Some(inner) => Json::Arr(flow_items(inner).into_iter().map(scalar).collect()),
            None => scalar(all),
        };
    }
    let rest = &lines[1..];
    if let Style::Below = style {
        let items: Vec<&str> = rest.iter().map(|l| l.trim()).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        if items.is_empty() {
            return Json::Null;
        }
        if items.iter().all(|l| is_item(l)) {
            return Json::Arr(items.iter().map(|l| scalar(uncommented(&l[1..]))).collect());
        }
    }
    // Anything else is kept as its text.
    let space = |l: &str| l.len() - l.trim_start_matches([' ', '\t']).len();
    let indent = rest.iter().filter(|l| !l.trim().is_empty()).map(|l| space(l)).min().unwrap_or(0);
    let text: Vec<&str> = rest.iter().map(|l| &l[indent.min(space(l))..]).collect();
    text.join(if let Style::Block { folded: true } = style { " " } else { "\n" }).trim_end().into()
}

fn str_list(v: &Json) -> Vec<String> {
    match v {
        Json::Arr(a) => a.iter().filter_map(|x| match x {
            Json::Str(s) => Some(s.clone()),
            Json::Int(i) => Some(i.to_string()),
            _ => None,
        }).collect(),
        Json::Str(s) => s.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

impl Note {
    fn parse(root: &Path, path: &Path, mtime: i64, size: u64, text: String) -> Note {
        let mut props = BTreeMap::new();
        if let Some((fm, _)) = frontmatter(&text) {
            for (key, range) in entries(&fm) {
                props.insert(key, yaml_value(&fm[range]));
            }
        }
        let aliases = str_list(props.get("aliases").or(props.get("alias")).unwrap_or(&Json::Null));
        let mut tags: Vec<String> = str_list(props.get("tags").or(props.get("tag")).unwrap_or(&Json::Null))
            .into_iter()
            .map(|t| t.trim_start_matches('#').to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let lines = lines(&text);
        let (links, code) = links(&text, &lines);
        let skipped = lines.iter().filter(|l| l.skip).map(|l| (l.at, l.at + l.text.len()));
        let masked = merged(skipped.chain(code).chain(links.iter().map(|l| (l.start, l.end))).collect());
        let (mut headings, mut blocks) = (vec![], vec![]);
        for (i, line) in lines.iter().enumerate().filter(|(_, l)| !l.skip) {
            if let (_, Some(id)) = strip_block(line.text) {
                blocks.push((id.to_owned(), i + 1));
            }
            let level = heading_level(line.text);
            if level > 0 {
                let t = line.text[level..].trim().trim_end_matches('#').trim();
                headings.push(Heading { level, text: strip_block(t).0.to_owned(), line: i + 1 });
            } else {
                tags.extend(line_tags(line.text, line.at, &masked));
            }
        }
        let mut seen = BTreeSet::new();
        tags.retain(|t| seen.insert(t.to_lowercase()));
        Note {
            rel: rel_of(root, path),
            stem: stem_of(path),
            path: path.to_path_buf(),
            mtime,
            size,
            aliases,
            tags,
            props,
            links,
            headings,
            blocks,
            masked,
            lossy: false,
            text,
        }
    }

    /// Reads a note; none when it can't be read or is a binary file.
    fn load(root: &Path, path: &Path, mtime: i64, size: u64) -> Option<Note> {
        match String::from_utf8(fs::read(path).ok()?) {
            Ok(text) => Some(Note::parse(root, path, mtime, size, text)),
            Err(e) if e.as_bytes().contains(&0) => None,
            // In another encoding, its name and most of its links can still be told.
            Err(e) => {
                let text = String::from_utf8_lossy(e.as_bytes()).into_owned();
                Some(Note { lossy: true, ..Note::parse(root, path, mtime, size, text) })
            }
        }
    }

    fn path_str(&self) -> String {
        os::path_text(&self.path)
    }

    fn summary(&self) -> Json {
        obj! {
            "path" => self.path_str(), "title" => self.stem.as_str(),
            "aliases" => self.aliases.clone(), "tags" => self.tags.clone(), "mtime" => self.mtime / 1_000_000,
        }
    }
}

/// A line without its trailing ` ^id`, and the id.
fn strip_block(line: &str) -> (&str, Option<&str>) {
    let t = line.trim_end();
    if let Some(at) = t.rfind(" ^") {
        let id = &t[at + 2..];
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return (t[..at].trim_end(), Some(id));
        }
    }
    (line, None)
}

// ---------- Index ----------

#[derive(Default)]
struct Vault {
    root: PathBuf,
    notes: Vec<Note>,
    by_path: HashMap<PathBuf, usize>,
    by_rel: HashMap<String, Vec<usize>>,
    by_stem: HashMap<String, Vec<usize>>,
    by_alias: HashMap<String, Vec<usize>>,
}

static INDEX: Mutex<BTreeMap<PathBuf, Vault>> = Mutex::new(BTreeMap::new());

fn with<T>(root: &Path, f: impl FnOnce(&Vault) -> Result<T, String>) -> Result<T, String> {
    let mut all = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    // A few vaults at most stay in memory.
    if !all.contains_key(root) && all.len() >= 4 {
        let first = all.keys().next().cloned();
        if let Some(k) = first {
            all.remove(&k);
        }
    }
    let v = all.entry(root.to_path_buf()).or_default();
    v.refresh(root);
    f(v)
}

fn walk(dir: &Path, ending: &str, out: &mut Vec<(PathBuf, i64, u64)>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= MAX_NOTES {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        let path = e.path();
        if ft.is_dir() {
            if !SKIP.contains(&name.as_str()) {
                walk(&path, ending, out);
            }
        } else if name.to_ascii_lowercase().ends_with(ending) {
            // Windows gives these with the folder, which is much faster than looking at each file.
            let Ok(m) = (if cfg!(windows) && ft.is_file() { e.metadata() } else { fs::metadata(&path) }) else { continue };
            if m.is_file() && m.len() <= MAX_SIZE {
                let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64);
                out.push((path, mtime, m.len()));
            }
        }
    }
}

impl Vault {
    fn refresh(&mut self, root: &Path) {
        self.root = root.to_path_buf();
        let mut found = vec![];
        walk(root, ".md", &mut found);
        let mut old: HashMap<PathBuf, Note> = std::mem::take(&mut self.notes).into_iter().map(|n| (n.path.clone(), n)).collect();
        self.notes = found
            .into_iter()
            .filter_map(|(path, mtime, size)| match old.remove(&path) {
                Some(n) if n.mtime == mtime && n.size == size => Some(n),
                _ => Note::load(root, &path, mtime, size),
            })
            .collect();
        self.index();
    }

    /// Makes the ways to find a note, after the notes changed.
    fn index(&mut self) {
        self.by_path.clear();
        self.by_rel.clear();
        self.by_stem.clear();
        self.by_alias.clear();
        for (i, n) in self.notes.iter().enumerate() {
            self.by_path.insert(n.path.clone(), i);
            self.by_rel.entry(n.rel.to_lowercase()).or_default().push(i);
            self.by_stem.entry(n.stem.to_lowercase()).or_default().push(i);
            for a in &n.aliases {
                self.by_alias.entry(a.to_lowercase()).or_default().push(i);
            }
        }
    }

    fn find(&self, path: &Path) -> Option<usize> {
        // Windows finds a file in any letters, so a path may have others than the disk.
        let any = || self.by_rel.get(&rel_of(&self.root, path).to_lowercase())?.first().copied();
        self.by_path.get(path).copied().or_else(|| if cfg!(windows) { any() } else { None })
    }

    /// The note a link target names, seen from the note at `from`.
    fn resolve(&self, target: &str, markdown: bool, from: Option<&Path>) -> Option<usize> {
        let target = target.trim();
        if target.is_empty() {
            return from.and_then(|f| self.find(f));
        }
        if markdown {
            let base = from.and_then(Path::parent).unwrap_or(&self.root);
            let p = match target.strip_prefix('/') {
                Some(t) => self.root.join(t),
                None => base.join(target),
            };
            return self.find(&normalize(&p));
        }
        let target = target.trim_start_matches('/');
        let t = target.to_lowercase();
        for end in ["", ".md"] {
            if let Some(found) = self.by_rel.get(&format!("{t}{end}")) {
                // Of notes whose paths differ only in case, the one spelled like the link.
                let spelled = format!("{target}{end}");
                return found.iter().copied().min_by_key(|i| (self.notes[*i].rel != spelled, &self.notes[*i].rel));
            }
        }
        let stem = t.strip_suffix(".md").unwrap_or(&t);
        let name = stem.rsplit('/').next().unwrap_or(stem);
        let mut found = self.by_stem.get(name).cloned().unwrap_or_default();
        if name.len() < stem.len() {
            let tail = format!("/{stem}.md");
            found.retain(|i| self.notes[*i].rel.to_lowercase().ends_with(&tail));
        }
        if found.is_empty() {
            found = self.by_alias.get(&t).cloned().unwrap_or_default();
        }
        self.closest(found, from, target)
    }

    fn closest(&self, found: Vec<usize>, from: Option<&Path>, target: &str) -> Option<usize> {
        let from_dir: Vec<String> = from
            .map(|f| rel_of(&self.root, f))
            .map(|r| r.split('/').map(str::to_owned).collect::<Vec<_>>())
            .map(|mut v| {
                v.pop();
                v
            })
            .unwrap_or_default();
        let name = target.rsplit('/').next().unwrap_or(target);
        found.into_iter().min_by_key(|i| {
            let n = &self.notes[*i];
            let parts: Vec<&str> = n.rel.split('/').collect();
            let shared = parts[..parts.len() - 1].iter().zip(&from_dir).take_while(|(a, b)| **a == b.as_str()).count();
            let spelled = n.stem == name || n.rel.ends_with(target);
            (std::cmp::Reverse(shared), n.rel.len(), !spelled, n.rel.clone())
        })
    }

    fn link_target(&self, l: &Link, from: &Path) -> Option<usize> {
        self.resolve(&l.target, l.markdown, Some(from))
    }

    /// A file that is not a note, such as an embedded image: next to the note,
    /// in the attachments folder, or by its path in the vault.
    fn file_target(&self, target: &str, from: Option<&Path>) -> Option<PathBuf> {
        let ext = Path::new(target).extension()?.to_string_lossy().to_ascii_lowercase();
        if ext == "md" || target.contains("..") {
            return None;
        }
        let near = from.and_then(Path::parent).map(|d| d.join(target));
        let places = [near, Some(folder(&self.root, "notesAttachments", "attachments").join(target)), Some(self.root.join(target.trim_start_matches('/')))];
        places.into_iter().flatten().map(|p| normalize(&p)).find(|p| p.starts_with(&self.root) && p.is_file())
    }

    /// Where a link goes: a note, or else a file in the vault.
    fn link_path(&self, l: &Link, from: &Path) -> Option<String> {
        match self.link_target(l, from) {
            Some(i) => Some(self.notes[i].path_str()),
            None if l.markdown => None,
            None => self.file_target(&l.target, Some(from)).map(|p| os::path_text(&p)),
        }
    }

    fn resolve_link(&self, link: &str, from: Option<&Path>) -> Json {
        let l = parse_inner(link.trim().trim_start_matches('!').trim_start_matches("[[").trim_end_matches("]]"));
        let Some(i) = self.resolve(&l.target, false, from) else {
            let file = self.file_target(&l.target, from).map(|p| os::path_text(&p));
            return obj! { "path" => file, "line" => Json::Null };
        };
        let n = &self.notes[i];
        let line = target_line(n, &l);
        obj! { "path" => n.path_str(), "line" => line }
    }

    fn json_of(&self, n: &Note) -> Json {
        let links: Vec<Json> = n
            .links
            .iter()
            .map(|l| {
                obj! {
                    "target" => l.target.as_str(), "heading" => l.heading.clone(), "block" => l.block.clone(),
                    "alias" => l.alias.clone(), "embed" => l.embed, "line" => l.line, "col" => l.col,
                    "resolved" => self.link_path(l, &n.path),
                }
            })
            .collect();
        // An empty value is "" here, as null says to remove a property when the page sends them back.
        let props = n.props.iter().map(|(k, v)| (k.clone(), if v.is_null() { "".into() } else { v.clone() })).collect();
        obj! {
            "path" => n.path_str(), "title" => n.stem.as_str(), "aliases" => n.aliases.clone(), "tags" => n.tags.clone(),
            "properties" => Json::Obj(props), "links" => links,
            "headings" => n.headings.iter().map(|h| obj! { "level" => h.level, "text" => h.text.as_str(), "line" => h.line }).collect::<Vec<_>>(),
            "blocks" => n.blocks.iter().map(|(id, line)| obj! { "id" => id.as_str(), "line" => *line }).collect::<Vec<_>>(),
        }
    }

    fn note_json(&self, i: usize) -> Json {
        self.json_of(&self.notes[i])
    }

    fn backlinks(&self, path: &Path) -> Vec<Json> {
        let Some(me) = self.find(path) else { return vec![] };
        let mut out = vec![];
        for (j, n) in self.notes.iter().enumerate() {
            if j == me {
                continue;
            }
            let mut walk = Walk::new(&n.text);
            for l in n.links.iter().filter(|l| self.link_target(l, &n.path) == Some(me)) {
                walk.to(l.start);
                out.push(obj! { "path" => n.path_str(), "line" => l.line, "col" => l.col, "text" => walk.shown() });
            }
        }
        out
    }

    fn unlinked(&self, path: &Path) -> Vec<Json> {
        let Some(me) = self.find(path) else { return vec![] };
        let note = &self.notes[me];
        let mut names: Vec<String> = std::iter::once(&note.stem).chain(&note.aliases).map(|s| s.to_ascii_lowercase()).filter(|s| !s.trim().is_empty()).collect();
        names.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        let mut out = vec![];
        for (j, n) in self.notes.iter().enumerate() {
            if j == me {
                continue;
            }
            let low = n.text.to_ascii_lowercase();
            // Start and end of each mention.
            let mut found: BTreeMap<usize, usize> = BTreeMap::new();
            for name in &names {
                for (at, _) in low.match_indices(name.as_str()) {
                    let end = at + name.len();
                    let masked = n.masked[..n.masked.partition_point(|(start, _)| *start < end)].last().is_some_and(|(_, e)| *e > at);
                    let taken = found.range(..end).next_back().is_some_and(|(_, e)| *e > at);
                    if !masked && !taken && !word(low[..at].chars().next_back()) && !word(low[end..].chars().next()) {
                        found.insert(at, end);
                    }
                }
            }
            let mut walk = Walk::new(&n.text);
            for (at, end) in found {
                let (line, col) = walk.to(at);
                out.push(obj! {
                    "path" => n.path_str(), "line" => line, "col" => col,
                    "len" => utf16(&n.text[at..end]), "text" => walk.shown(),
                });
            }
        }
        out
    }

    fn tags(&self) -> Json {
        let mut all: BTreeMap<String, (String, BTreeSet<String>, usize)> = BTreeMap::new();
        for n in &self.notes {
            for t in &n.tags {
                let e = all.entry(t.to_lowercase()).or_insert_with(|| (t.clone(), BTreeSet::new(), 0));
                e.1.insert(n.path_str());
                e.2 += 1;
            }
        }
        Json::Arr(all.into_values().map(|(tag, paths, count)| obj! { "tag" => tag, "count" => count, "paths" => paths.into_iter().collect::<Vec<_>>() }).collect())
    }

    fn search(&self, query: &str, limit: usize) -> Vec<Json> {
        let q = Query::parse(query);
        let mut out = vec![];
        for n in &self.notes {
            if out.len() >= limit {
                break;
            }
            if !q.matches(n) {
                continue;
            }
            if q.terms.is_empty() {
                out.push(obj! { "path" => n.path_str(), "line" => 1, "col" => 1, "text" => n.stem.as_str() });
                continue;
            }
            for (i, line) in n.text.strip_prefix(BOM).unwrap_or(&n.text).split('\n').enumerate() {
                let low = line.to_ascii_lowercase();
                let hit = q.terms.iter().filter_map(|t| low.find(t.as_str())).min();
                if let Some(at) = hit {
                    out.push(obj! { "path" => n.path_str(), "line" => i + 1, "col" => utf16(&line[..at]) + 1, "text" => short(line) });
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
        out
    }

    fn graph(&self, path: Option<&Path>, depth: usize) -> Json {
        // Edges between notes, by index; a missing target is its name.
        let mut edges: Vec<(usize, Result<usize, String>)> = vec![];
        for (i, n) in self.notes.iter().enumerate() {
            let mut seen = BTreeSet::new();
            for l in &n.links {
                if l.target.is_empty() {
                    continue;
                }
                let to = self.link_target(l, &n.path).ok_or_else(|| l.target.clone());
                if to != Ok(i) && seen.insert(to.clone()) {
                    edges.push((i, to));
                }
            }
        }
        let keep: Option<BTreeSet<usize>> = path.and_then(|p| self.find(p)).map(|start| {
            let mut set = BTreeSet::from([start]);
            let mut frontier = BTreeSet::from([start]);
            for _ in 0..depth {
                let mut next = BTreeSet::new();
                for (a, b) in &edges {
                    if let Ok(b) = b {
                        for (x, y) in [(*a, *b), (*b, *a)] {
                            if frontier.contains(&x) && set.insert(y) {
                                next.insert(y);
                            }
                        }
                    }
                }
                frontier = next;
            }
            set
        });
        if path.is_some() && keep.is_none() {
            return obj! { "nodes" => Vec::<Json>::new(), "edges" => Vec::<Json>::new() };
        }
        let kept = |i: usize| keep.as_ref().is_none_or(|k| k.contains(&i));
        let mut nodes = vec![];
        for (i, n) in self.notes.iter().enumerate().filter(|(i, _)| kept(*i)) {
            let _ = i;
            let folder = Path::new(&n.rel).parent().map(os::path_text).unwrap_or_default();
            nodes.push(obj! { "id" => n.path_str(), "title" => n.stem.as_str(), "tags" => n.tags.clone(), "folder" => folder, "exists" => true });
        }
        let mut missing = BTreeSet::new();
        let mut out_edges = vec![];
        for (a, b) in &edges {
            let from_kept = kept(*a);
            match b {
                Ok(b) if from_kept && kept(*b) => out_edges.push(obj! { "from" => self.notes[*a].path_str(), "to" => self.notes[*b].path_str() }),
                Err(name) if from_kept && (keep.is_none() || path.and_then(|p| self.find(p)) == Some(*a)) => {
                    let id = format!("missing:{name}");
                    if missing.insert(id.clone()) {
                        nodes.push(obj! { "id" => id.as_str(), "title" => name.as_str(), "tags" => Vec::<String>::new(), "folder" => "", "exists" => false });
                    }
                    out_edges.push(obj! { "from" => self.notes[*a].path_str(), "to" => id });
                }
                _ => {}
            }
        }
        obj! { "nodes" => nodes, "edges" => out_edges }
    }
}

/// The 1-based line a link points at in its note: the heading or block, else none.
fn target_line(n: &Note, l: &Link) -> Option<usize> {
    if let Some(h) = &l.heading {
        let want = h.trim().to_lowercase();
        // A heading path like "A#B" names the last one.
        let want = want.rsplit('#').next().unwrap_or(&want).trim().to_owned();
        return n.headings.iter().find(|x| x.text.to_lowercase() == want).map(|x| x.line);
    }
    if let Some(b) = &l.block {
        return n.blocks.iter().find(|(id, _)| id == b).map(|(_, line)| *line);
    }
    None
}

// ---------- Search queries ----------

#[derive(Default)]
struct Query {
    terms: Vec<String>,
    not: Vec<String>,
    tags: Vec<String>,
    paths: Vec<String>,
    files: Vec<String>,
}

impl Query {
    fn parse(q: &str) -> Query {
        let mut out = Query::default();
        let mut words = vec![];
        let mut rest = q;
        while !rest.trim().is_empty() {
            rest = rest.trim_start();
            let neg = rest.starts_with('-') && rest.len() > 1;
            let r = if neg { &rest[1..] } else { rest };
            let (word, next) = if let Some(r2) = r.strip_prefix('"') {
                match r2.find('"') {
                    Some(e) => (r2[..e].to_owned(), &r2[e + 1..]),
                    None => (r2.to_owned(), ""),
                }
            } else {
                let e = r.find(char::is_whitespace).unwrap_or(r.len());
                (r[..e].to_owned(), &r[e..])
            };
            words.push((neg, word));
            rest = next;
        }
        for (neg, w) in words {
            let low = w.to_ascii_lowercase();
            if low.is_empty() {
                continue;
            }
            if let Some(t) = low.strip_prefix("tag:") {
                out.tags.push(t.trim_start_matches('#').to_owned());
            } else if let Some(p) = low.strip_prefix("path:") {
                out.paths.push(p.trim_matches(['"', '/']).to_owned());
            } else if let Some(f) = low.strip_prefix("file:") {
                out.files.push(f.trim_matches('"').to_owned());
            } else if neg {
                out.not.push(low);
            } else {
                out.terms.push(low);
            }
        }
        out
    }

    fn matches(&self, n: &Note) -> bool {
        let rel = n.rel.to_ascii_lowercase();
        if !self.paths.iter().all(|p| rel.starts_with(&format!("{p}/")) || rel.contains(p.as_str())) {
            return false;
        }
        let stem = n.stem.to_ascii_lowercase();
        if !self.files.iter().all(|f| stem.contains(f.as_str())) {
            return false;
        }
        let tags: Vec<String> = n.tags.iter().map(|t| t.to_lowercase()).collect();
        if !self.tags.iter().all(|t| tags.iter().any(|x| x == t || x.starts_with(&format!("{t}/")))) {
            return false;
        }
        if self.terms.is_empty() && self.not.is_empty() && self.tags.is_empty() && self.paths.is_empty() && self.files.is_empty() {
            return false;
        }
        let low = n.text.to_ascii_lowercase();
        self.terms.iter().all(|t| low.contains(t.as_str()) || stem.contains(t.as_str())) && !self.not.iter().any(|t| low.contains(t.as_str()))
    }
}

// ---------- Text edits ----------

/// UTF-16 column (1-based) to a byte offset in the line.
fn byte_at(line: &str, col: usize) -> usize {
    let mut units = 0;
    for (i, c) in line.char_indices() {
        if units + 1 >= col {
            return i;
        }
        units += c.len_utf16();
    }
    line.len()
}

/// Whether a line is in a table, where a bar ends the cell unless it is written `\|`.
fn in_table(lines: &[&str], i: usize) -> bool {
    let row = |n: usize| lines.get(n).is_some_and(|l| l.contains('|'));
    let top = (0..i).rev().take_while(|n| row(*n)).last().unwrap_or(i);
    row(i) && lines[top..].iter().take(i + 2 - top).any(|l| table_rule(l))
}

fn link_text(a: &Json) -> Res {
    let (text, target) = (a.str_arg("text")?, a.str_arg("target")?);
    let number = |key: &str| a.int_arg(key).map(|n| usize::try_from(n).unwrap_or(0));
    let (line, col, len) = (number("line")?, number("col")?, number("len")?);
    let lines: Vec<&str> = text.split('\n').collect();
    let raw = line.checked_sub(1).and_then(|i| lines.get(i)).ok_or("That line is not in the text.")?;
    // Columns don't count a mark at the start of the file.
    let mark = if line == 1 && raw.starts_with(BOM) { BOM.len_utf8() } else { 0 };
    let start = mark + byte_at(&raw[mark..], col);
    let end = start + byte_at(&raw[start..], len.saturating_add(1));
    let span = raw[start..end].trim_end_matches('\r');
    if col == 0 || len == 0 || span.is_empty() {
        return Err("That text is not in the line.".into());
    }
    if target.trim().is_empty() || [target, span].iter().any(|s| s.contains(['[', ']', '|', '\n', '\r'])) {
        return Err(format!("{target} can't be written as a link."));
    }
    let bar = if in_table(&lines, line - 1) { "\\|" } else { "|" };
    let link = if span == target { format!("[[{target}]]") } else { format!("[[{target}{bar}{span}]]") };
    let before: usize = lines[..line - 1].iter().map(|l| l.len() + 1).sum();
    Ok(edited(text, vec![(before + start..before + start + span.len(), link)]).into())
}

/// A text with these byte ranges replaced, and every other byte as it was.
fn edited(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len() + 64);
    let mut at = 0;
    for (range, new) in edits.iter().filter(|(range, _)| range.end <= text.len()) {
        if range.start >= at {
            out.push_str(&text[at..range.start]);
            out.push_str(new);
            at = range.end;
        }
    }
    out.push_str(&text[at..]);
    out
}

fn yaml_scalar(v: &Json) -> String {
    match v {
        Json::Str(s) => {
            let plain = !s.is_empty()
                && s.trim() == s
                && !s.starts_with(['-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`'])
                && !s.ends_with(':')
                && !s.contains(": ")
                && !s.contains(" #")
                && !s.contains(char::is_control)
                && matches!(scalar(s), Json::Str(_));
            if plain { s.clone() } else { Json::from(s.as_str()).to_string() }
        }
        Json::Null => "null".into(),
        other => other.to_string(),
    }
}

/// A value after its key; `key` comes with the colon.
fn yaml_entry(key: &str, v: &Json) -> String {
    match v {
        Json::Arr(a) if a.is_empty() => format!("{key} []"),
        Json::Arr(a) => {
            let items: Vec<String> = a.iter().map(|x| format!("  - {}", yaml_scalar(x))).collect();
            format!("{key}\n{}", items.join("\n"))
        }
        _ => format!("{key} {}", yaml_scalar(v)),
    }
}

/// A key's lines with another value, written like the old ones and with their comments.
fn changed_entry(old: &[&str], v: &Json) -> String {
    let value = key_of(old[0]).map_or("", |(_, value)| value);
    let key = &old[0][..old[0].len() - value.len()];
    let value = value.trim();
    let is_comment = |l: &&&str| l.trim_start().starts_with('#');
    let (new, comment) = match (style(old), v) {
        (Style::Below, Json::Arr(items)) if !items.is_empty() => return changed_list(old, items),
        (Style::Below, _) => (yaml_entry(key, v), value),
        (Style::Plain(all), Json::Arr(items)) if all.starts_with('[') => {
            // Inside brackets, commas and brackets need quotes too.
            let item = |v: &Json| match v {
                Json::Str(s) if s.contains([',', '[', ']', '{', '}']) => v.to_string(),
                _ => yaml_scalar(v),
            };
            let items: Vec<String> = items.iter().map(item).collect();
            (format!("{key} [{}]", items.join(", ")), value[uncommented(value).len()..].trim())
        }
        _ => (yaml_entry(key, v), value[uncommented(value).len()..].trim()),
    };
    let (first, rest) = new.split_once('\n').map_or((new.as_str(), None), |(a, b)| (a, Some(b)));
    let mut out = vec![if comment.is_empty() { first.to_owned() } else { format!("{first} {comment}") }];
    out.extend(rest.map(str::to_owned));
    if !matches!(style(old), Style::Block { .. }) {
        out.extend(old[1..].iter().filter(is_comment).map(|l| (*l).to_owned()));
    }
    out.join("\n")
}

/// The lines of a list with other items. Those that stay keep their lines, and all comments stay.
fn changed_list(old: &[&str], items: &[Json]) -> String {
    // Each item with its line and the comments above it.
    let mut have: Vec<(Vec<&str>, Option<Json>)> = vec![];
    let mut lines = vec![];
    for l in &old[1..] {
        lines.push(*l);
        if is_item(l) {
            have.push((std::mem::take(&mut lines), Some(scalar(uncommented(&l.trim()[1..])))));
        }
    }
    have.push((lines, None));
    let space = old[1..].iter().find(|l| is_item(l)).map_or("  ", |l| &l[..l.len() - l.trim_start().len()]);
    let mut out = vec![old[0].to_owned()];
    for v in items {
        match have.iter().position(|(_, item)| item.as_ref().is_some_and(|item| same(item, v))) {
            Some(i) => out.extend(have.remove(i).0.into_iter().map(str::to_owned)),
            None => out.push(format!("{space}- {}", yaml_scalar(v))),
        }
    }
    out.extend(have.into_iter().flat_map(|(lines, _)| lines).filter(|l| l.trim_start().starts_with('#')).map(str::to_owned));
    out.join("\n")
}

/// Whether two values are the same. An empty one is "" to the page, where a long number also loses digits.
fn same(a: &Json, b: &Json) -> bool {
    match (a, b) {
        (Json::Arr(a), Json::Arr(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)),
        (Json::Str(s), Json::Null) | (Json::Null, Json::Str(s)) => s.is_empty(),
        _ => a == b || a.as_f64().is_some() && a.as_f64() == b.as_f64(),
    }
}

/// The text with these frontmatter keys set; a null value removes its key. The lines of keys
/// that aren't given, or have their value already, stay as they are.
fn set_properties(text: &str, props: &BTreeMap<String, Json>) -> String {
    let (mark, rest) = text.split_at(if text.starts_with(BOM) { BOM.len_utf8() } else { 0 });
    let nl = if rest.split('\n').next().is_some_and(|l| l.ends_with('\r')) { "\r\n" } else { "\n" };
    let (inner, count) = frontmatter(text).unwrap_or_default();
    let keys = entries(&inner);
    // Of a key that is there twice, the last one counts.
    let last: HashMap<&String, usize> = keys.iter().enumerate().map(|(i, (key, _))| (key, i)).collect();
    let added: String = props
        .iter()
        .filter(|(k, v)| !v.is_null() && !last.contains_key(k))
        .map(|(k, v)| yaml_entry(&format!("{}:", yaml_scalar(&k.into())), v) + "\n")
        .collect();
    let added = added.replace('\n', nl);
    if count == 0 {
        return if added.is_empty() { text.to_owned() } else { format!("{mark}---{nl}{added}---{nl}{rest}") };
    }
    // Lines with their line breaks. The first is the fence, so the inner ones come one later.
    let raw: Vec<&str> = rest.split_inclusive('\n').collect();
    let mut out = String::from(raw[0]);
    let (mut at, mut removed) = (0, false);
    for (i, (key, range)) in keys.iter().enumerate() {
        out.extend(raw[1 + at..1 + range.start].iter().copied());
        at = range.end;
        let old = &inner[range.clone()];
        match props.get(key) {
            Some(Json::Null) => removed = true,
            Some(v) if last[key] == i && !same(v, &yaml_value(old)) => out.push_str(&(changed_entry(old, v) + "\n").replace('\n', nl)),
            _ => out.extend(raw[1 + range.start..1 + range.end].iter().copied()),
        }
    }
    out.extend(raw[1 + at..count - 1].iter().copied());
    out.push_str(&added);
    let body = raw[count..].concat();
    // Without any property left the fences go too, unless the text after them would then be taken for properties.
    if removed && out == raw[0] && frontmatter(&body).is_none() {
        return format!("{mark}{body}");
    }
    format!("{mark}{out}{}{body}", raw[count - 1])
}

// ---------- Rename ----------

/// One rename at a time, so that two can't write over each other's links.
static RENAMING: Mutex<()> = Mutex::new(());

/// Writes a file in one step.
type Write<'a> = &'a dyn Fn(&Path, &[u8]) -> Result<(), String>;

/// A note's text before and after its links change.
struct Change {
    path: PathBuf,
    old: String,
    new: String,
}

/// What a rename has to write, and the notes it must leave with links that need a change, with the reason.
#[derive(Default)]
struct Plan {
    changes: Vec<Change>,
    skipped: Vec<(PathBuf, String)>,
}

fn is_md(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Whether `[[target]]` can name this target.
fn linkable(target: &str) -> bool {
    !target.is_empty() && target.trim() == target && !target.contains(['#', '|', '[', ']', '\\', '`']) && !target.contains(char::is_control)
}

/// Whether a note may move to `to`. The page puts the reasons for a refusal in a sentence of its own.
fn may_move(root: &Path, from: &Path, to: &Path) -> Result<(), String> {
    let inside = |p: &Path| p.starts_with(root) && p != root;
    if !inside(from) || !inside(to) {
        return Err("notes can only move inside the folder".into());
    }
    if !is_md(from) || !is_md(to) {
        return Err("only a note, which ends in .md, can be renamed with its links".into());
    }
    let rel = rel_of(root, to);
    let stem = stem_of(to);
    if from.file_name() != to.file_name() && (!linkable(&stem) || stem.contains('^')) {
        return Err("a name with any of # ^ | [ ] ` \\ or a space at its ends can't be written in a link".into());
    }
    // Windows counts in UTF-16, others in bytes.
    let length = |n: &std::ffi::OsStr| if cfg!(windows) { utf16(&n.to_string_lossy()) } else { n.len() };
    if let Some(why) = files::path_problem(Path::new(&rel)) {
        return Err(why.trim_end_matches('.').to_owned());
    }
    if to.file_name().is_some_and(|n| length(n) > 255) {
        return Err("the name is too long".into());
    }
    let mut parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| p.starts_with('.')) {
        return Err("a name that starts with a dot is hidden, so links to it would break".into());
    }
    parts.pop();
    if let Some(p) = parts.iter().find(|p| SKIP.contains(p)) {
        return Err(format!("Dewim looks for no notes in {p}, so links to it would break"));
    }
    if !from.is_file() {
        return Err(format!("{} is not there any more", rel_of(root, from)));
    }
    if files::taken(from, to) {
        return Err(format!("{rel} is already there"));
    }
    if from.parent() != to.parent() && fs::read_link(from).is_ok_and(|l| l.is_relative()) {
        return Err("it is a link to a file, which it would lose in another folder".into());
    }
    // A folder that is a link leads elsewhere, maybe out of the vault.
    let mut dir = to.parent().ok_or("bad path")?;
    while fs::symlink_metadata(dir).is_err() {
        dir = dir.parent().ok_or("bad path")?;
    }
    let real = |p: &Path| os::canonicalize(p).map_err(|e| format!("{} can't be opened: {e}", os::path_text(p)));
    if real(dir)? != real(root)?.join(dir.strip_prefix(root).unwrap_or(Path::new(""))) {
        return Err(format!("{} is a link to another folder", rel_of(root, dir)));
    }
    Ok(())
}

fn rename(root: &Path, from: &Path, to: &Path) -> Res {
    let to = if cfg!(windows) { as_on_disk(root, to).unwrap_or_else(|| to.to_owned()) } else { to.to_owned() };
    move_note(root, from, &to, &files::write_atomic)
}

/// A new path with its folders spelled as they are on the disk, as links give them. Windows finds
/// them in any letters. None when one of them is a link, which leads elsewhere.
fn as_on_disk(root: &Path, path: &Path) -> Option<PathBuf> {
    let dir = path.ancestors().skip(1).find(|d| fs::symlink_metadata(d).is_ok())?;
    let real = os::canonicalize(dir).ok()?;
    let spelled = root.join(real.strip_prefix(os::canonicalize(root).ok()?).ok()?);
    let same = rel_of(root, &spelled).to_lowercase() == rel_of(root, dir).to_lowercase();
    same.then(|| spelled.join(path.strip_prefix(dir).unwrap_or(path)))
}

/// Moves a note and changes the links that would lead elsewhere without it. All new texts are made
/// before the first is written, and when anything fails, those already written are put back.
fn move_note(root: &Path, from: &Path, to: &Path, write: Write) -> Res {
    let _one = RENAMING.lock().unwrap_or_else(|e| e.into_inner());
    may_move(root, from, to)?;
    // Read every note again: where files keep only whole seconds, the index can miss a change.
    INDEX.lock().unwrap_or_else(|e| e.into_inner()).remove(root);
    let plan = with(root, |v| {
        let mut plan = v.plan(from, to)?;
        v.plan_cards(from, to, &mut plan);
        Ok(plan)
    })?;
    let name = |p: &Path| rel_of(root, p);
    let folder = to.parent().ok_or("bad path")?;
    let new_folders: Vec<&Path> = folder.ancestors().take_while(|d| fs::symlink_metadata(d).is_err()).collect();
    let mut written: Vec<&Change> = vec![];
    let mut run = || {
        fs::create_dir_all(folder).map_err(|e| format!("{} can't be made: {e}", name(folder)))?;
        may_move(root, from, to)?;
        for c in &plan.changes {
            // The new text is made of the old one, so nothing else may have changed it.
            if fs::read(&c.path).ok().as_deref() != Some(c.old.as_bytes()) {
                return Err(format!("{} changed just now", name(&c.path)));
            }
            write(&c.path, c.new.as_bytes()).map_err(|e| format!("{} can't be written: {e}", name(&c.path)))?;
            written.push(c);
        }
        // The note itself moves last: should the power fail before, renaming it again does the rest.
        may_move(root, from, to)?;
        files::patient(|| fs::rename(from, to)).map_err(|e| format!("it can't be moved: {e}"))
    };
    let Err(why) = run() else {
        let place = |p: &Path| os::path_text(if p == from { to } else { p });
        let changed: Vec<String> = plan.changes.iter().map(|c| place(&c.path)).collect();
        let skipped: Vec<Json> = plan.skipped.iter().map(|(path, why)| obj! { "path" => place(path), "why" => why }).collect();
        return Ok(obj! { "changed" => changed, "skipped" => skipped });
    };
    let mut left = vec![];
    for c in written.iter().rev() {
        let ours = fs::read(&c.path).is_ok_and(|now| now == c.new.as_bytes());
        if !ours || write(&c.path, c.old.as_bytes()).is_err() {
            left.push(name(&c.path));
        }
    }
    for d in new_folders {
        let _ = fs::remove_dir(d); // only an empty one goes
    }
    Err(if left.is_empty() {
        format!("{why}. Nothing was changed")
    } else {
        format!("{why}. The note keeps its name, but links to the new one stayed in {}", left.join(", "))
    })
}

impl Vault {
    /// The vault once the note `i` is at `to`, with only what tells where links go.
    fn moved(&self, i: usize, to: &Path) -> Vault {
        let place = |(j, n): (usize, &Note)| {
            let path = if i == j { to } else { &n.path };
            Note { path: path.to_path_buf(), rel: rel_of(&self.root, path), stem: stem_of(path), aliases: n.aliases.clone(), ..Note::default() }
        };
        let mut v = Vault { root: self.root.clone(), notes: self.notes.iter().enumerate().map(place).collect(), ..Vault::default() };
        v.index();
        v
    }

    /// Works out what changes when a note moves, so that every link that led to a note still does.
    fn plan(&self, from: &Path, to: &Path) -> Result<Plan, String> {
        let me = self.find(from).ok_or("it is not among the notes Dewim reads, so links to it would break")?;
        let after = self.moved(me, to);
        let new_name = self.notes[me].stem != after.notes[me].stem;
        let real_root = os::canonicalize(&self.root).map_err(|e| e.to_string())?;
        let mut plan = Plan::default();
        for (i, n) in self.notes.iter().enumerate() {
            let here = &after.notes[i].path;
            let mut edits = vec![];
            let mut lost = None;
            // Paths in the note itself start from its new folder, those to images too.
            if i == me {
                edits = self.own_paths(n, to);
            }
            let own_path = |l: &&Link| i == me && l.markdown && !l.target.starts_with('/');
            for l in n.links.iter().filter(|l| !l.target.is_empty() && !own_path(l)) {
                let Some(goal) = self.link_target(l, &n.path) else {
                    if i == me {
                        edits.extend(self.own_embed(&after, l, from, to));
                    }
                    continue;
                };
                let by_name = l.markdown || says_name(l, &self.notes[goal].stem);
                let follows = goal == me && new_name && by_name;
                if !follows && after.link_target(l, here) == Some(goal) {
                    continue;
                }
                let Some(new) = after.target_for(goal, l, here) else {
                    lost = Some(&after.notes[goal].rel);
                    continue;
                };
                let angle = l.markdown && n.text[..l.name.start].ends_with('<');
                edits.push((l.name.clone(), if l.markdown { address_of(&new, angle) } else { new }));
                // An alias is also what the reader sees.
                if !by_name && !l.embed && l.alias.is_none() {
                    let part = l.heading.as_ref().or(l.block.as_ref()).map(|p| format!(" > {p}")).unwrap_or_default();
                    let bar = if in_table(&n.text.split('\n').collect::<Vec<_>>(), l.line - 1) { "\\|" } else { "|" };
                    edits.push((l.end - 2..l.end - 2, format!("{bar}{}{part}", l.target)));
                }
            }
            edits.retain(|(range, new)| n.text[range.clone()] != **new);
            if edits.is_empty() && lost.is_none() {
                continue;
            }
            match self.may_write(i, &real_root) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(why) => {
                    plan.skipped.push((n.path.clone(), why));
                    continue;
                }
            }
            if let Some(rel) = lost {
                return Err(format!("a link in {} would need the name {rel}, which can't be written in a link", n.rel));
            }
            let new = edited(&n.text, edits);
            // Read the result as a note again: every link must lead where it did.
            let seen = Note::parse(&self.root, here, 0, 0, new);
            let same = |(a, b): (&Link, &Link)| self.link_target(a, &n.path).is_none_or(|goal| after.link_target(b, here) == Some(goal));
            if seen.links.len() != n.links.len() || !n.links.iter().zip(&seen.links).all(same) {
                return Err(format!("the links in {} can't be kept", n.rel));
            }
            plan.changes.push(Change { path: n.path.clone(), old: n.text.clone(), new: seen.text });
        }
        Ok(plan)
    }

    /// Adds the canvases with a card for the note, which gives its path from the vault's folder.
    fn plan_cards(&self, from: &Path, to: &Path, plan: &mut Plan) {
        let mut found = vec![];
        walk(&self.root, ".canvas", &mut found);
        for (path, ..) in found {
            let Ok(old) = fs::read_to_string(&path) else { continue };
            let new = with_card(&old, &rel_of(&self.root, from), &rel_of(&self.root, to));
            if new == old || Json::parse(&old).is_err() {
                continue;
            }
            let inside = os::canonicalize(&self.root).is_ok_and(|root| os::canonicalize(&path).is_ok_and(|p| p.starts_with(root)));
            if !inside {
                plan.skipped.push((path, "it is a link to a file outside the folder".into()));
            } else if fs::metadata(&path).is_ok_and(|m| m.permissions().readonly()) {
                plan.skipped.push((path, "it is read-only".into()));
            } else {
                plan.changes.push(Change { path, old, new });
            }
        }
    }

    /// Whether a rename may write a note, or why not. False for a link to a file that is changed under its own name.
    fn may_write(&self, i: usize, real_root: &Path) -> Result<bool, String> {
        let n = &self.notes[i];
        if n.lossy {
            return Err("it isn't UTF-8".into());
        }
        let real = os::canonicalize(&n.path).map_err(|e| e.to_string())?;
        let rel = real.strip_prefix(real_root).map_err(|_| "it is a link to a file outside the folder".to_owned())?;
        if self.find(&self.root.join(rel)).is_some_and(|k| k != i) {
            return Ok(false);
        }
        if fs::metadata(&real).is_ok_and(|m| m.permissions().readonly()) {
            return Err("it is read-only".into());
        }
        Ok(true)
    }

    /// What a link at `from` has to say to lead to the note `i`: its name while no other note has it, else
    /// its path, or its name again when the path can't be written.
    fn target_for(&self, i: usize, l: &Link, from: &Path) -> Option<String> {
        let n = &self.notes[i];
        let leads = |t: &String| self.resolve(t, l.markdown, Some(from)) == Some(i);
        if l.markdown {
            let new = if l.target.starts_with('/') { format!("/{}", n.rel) } else { relative_like(&l.target, from.parent()?, &n.path) };
            return Some(new).filter(leads);
        }
        let short = !l.target.contains('/') && self.by_stem.get(&n.stem.to_lowercase()).is_some_and(|all| all.len() == 1);
        let path = &n.rel[..n.rel.len() - ".md".len()];
        let slash = if l.target.starts_with('/') { "/" } else { "" };
        let path = format!("{slash}{path}");
        let names = if short { [n.stem.clone(), path] } else { [path, n.stem.clone()] };
        names.into_iter().find(|t| linkable(t) && leads(t))
    }

    /// New addresses for the files that the note `n` gives by a path from its own folder, once it is at `to`.
    fn own_paths(&self, n: &Note, to: &Path) -> Vec<(Range<usize>, String)> {
        let (Some(old), Some(new)) = (n.path.parent(), to.parent()) else { return vec![] };
        let lines = lines(&n.text);
        let (links, code) = links(&n.text, &lines);
        let masked = merged(code.into_iter().chain(links.iter().filter(|l| !l.markdown).map(|l| (l.start, l.end))).collect());
        let mut out = vec![];
        for a in addresses(&n.text, &blocks(&n.text, &lines), &masked) {
            let (file, _) = a.parts(&n.text);
            // An image may have a query, as in `a.png?raw=true`, or just an odd name.
            for file in [file, file.split('?').next().unwrap_or(file)] {
                let path = path_in(file);
                // Windows has more ways to start elsewhere, and looking for a file on another computer signs in there.
                if !Path::new(&path).components().next().is_some_and(|c| !matches!(c, Component::RootDir | Component::Prefix(_))) || has_scheme(file) {
                    break;
                }
                let goal = normalize(&old.join(&path));
                if fs::symlink_metadata(&goal).is_err() {
                    continue;
                }
                let goal = if goal == n.path { to } else { &goal };
                if normalize(&new.join(&path)) != goal {
                    let angle = n.text[..a.from].ends_with('<');
                    out.push((a.from..a.from + file.len(), address_of(&relative_like(&path, new, goal), angle)));
                }
                break;
            }
        }
        out
    }

    /// A new target for an embedded file that was found next to the note.
    fn own_embed(&self, after: &Vault, l: &Link, from: &Path, to: &Path) -> Option<(Range<usize>, String)> {
        let goal = self.file_target(&l.target, Some(from))?;
        let leads = |t: &String| after.file_target(t, Some(to)).as_ref() == Some(&goal);
        if leads(&l.target) {
            return None;
        }
        let rel = rel_of(&self.root, &goal);
        [rel.clone(), format!("/{rel}")].into_iter().find(|t| linkable(t) && leads(t)).map(|t| (l.name.clone(), t))
    }
}

/// A canvas whose cards for the file `old` show `new` instead. Everything else stays as it is written.
fn with_card(text: &str, old: &str, new: &str) -> String {
    const KEY: &str = "\"file\"";
    let mut edits = vec![];
    let mut at = 0;
    while let Some(i) = text[at..].find(KEY) {
        let key = at + i;
        at = key + KEY.len();
        // Inside a string its first quote would have a backslash.
        let Some(value) = text[at..].trim_start().strip_prefix(':').map(str::trim_start).filter(|v| v.starts_with('"') && !text[..key].ends_with('\\')) else {
            continue;
        };
        let mut escaped = false;
        let end = value.char_indices().skip(1).find(|&(_, c)| {
            let ends = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            ends
        });
        let Some((end, _)) = end else { break };
        let start = text.len() - value.len();
        at = start + end + 1;
        if Json::parse(&text[start..at]).is_ok_and(|v| v.as_str() == Some(old)) {
            edits.push((start..at, Json::from(new).to_string()));
        }
    }
    edited(text, edits)
}

/// Whether a link says a note's file name, rather than one of its aliases.
fn says_name(l: &Link, stem: &str) -> bool {
    let target = l.target.to_lowercase();
    target.strip_suffix(".md").unwrap_or(&target).rsplit('/').next() == Some(stem.to_lowercase().as_str())
}

/// The path of `to` as seen from the folder `dir`, with "../" where needed.
fn relative(dir: &Path, to: &Path) -> String {
    let a: Vec<_> = dir.components().collect();
    let b: Vec<_> = to.components().collect();
    let shared = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = vec!["..".into(); a.len() - shared];
    parts.extend(b[shared..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    parts.join("/")
}

/// The same, with the `./` or the last slash that the path had before.
fn relative_like(old: &str, dir: &Path, to: &Path) -> String {
    let new = relative(dir, to);
    if new.is_empty() {
        return ".".into();
    }
    let start = if (old.starts_with("./") || has_scheme(&new)) && !new.starts_with("..") { "./" } else { "" };
    let end = if old.ends_with('/') { "/" } else { "" };
    format!("{start}{new}{end}")
}

// ---------- Dates, daily notes and templates ----------

#[derive(Clone, Copy, Debug, PartialEq)]
struct When {
    y: i64,
    m: i64,
    d: i64,
    hour: i64,
    min: i64,
}

#[cfg(unix)]
fn now() -> When {
    use std::ffi::{c_char, c_int, c_long};
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const c_long, out: *mut Tm) -> *mut Tm;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as c_long;
    // SAFETY: Tm has the C layout and all-zero is a valid value; both pointers live through the call.
    let t = unsafe {
        let mut t: Tm = std::mem::zeroed();
        localtime_r(&now, &mut t);
        t
    };
    When { y: t.year as i64 + 1900, m: t.mon as i64 + 1, d: t.mday as i64, hour: t.hour as i64, min: t.min as i64 }
}

#[cfg(windows)]
fn now() -> When {
    /// SYSTEMTIME
    #[repr(C)]
    #[derive(Default)]
    struct Time {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(out: *mut Time);
    }
    let mut t = Time::default();
    // SAFETY: Time has the layout of SYSTEMTIME, and lives through the call, which only fills it in.
    unsafe { GetLocalTime(&mut t) };
    When { y: t.year.into(), m: t.month.into(), d: t.day.into(), hour: t.hour.into(), min: t.minute.into() }
}

fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// A date in a format of YYYY MM DD ddd dddd MMM MMMM HH mm tokens.
fn format_date(w: When, format: &str) -> String {
    let wday = (days(w.y, w.m, w.d) + 4).rem_euclid(7) as usize;
    let month = MONTHS[(w.m - 1).clamp(0, 11) as usize];
    let tokens: [(&str, String); 10] = [
        ("YYYY", format!("{:04}", w.y)),
        ("MMMM", month.into()),
        ("MMM", month[..3].into()),
        ("MM", format!("{:02}", w.m)),
        ("dddd", DAYS[wday].into()),
        ("ddd", DAYS[wday][..3].into()),
        ("DD", format!("{:02}", w.d)),
        ("HH", format!("{:02}", w.hour)),
        ("mm", format!("{:02}", w.min)),
        ("YY", format!("{:02}", w.y.rem_euclid(100))),
    ];
    let mut out = String::new();
    let mut rest = format;
    'outer: while !rest.is_empty() {
        for (t, v) in &tokens {
            if let Some(r) = rest.strip_prefix(t) {
                out.push_str(v);
                rest = r;
                continue 'outer;
            }
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn parse_date(s: &str) -> Option<When> {
    let mut it = s.trim().splitn(3, '-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || civil(days(y, m, d)) != (y, m, d) {
        return None;
    }
    Some(When { y, m, d, hour: 0, min: 0 })
}

fn fill_template(text: &str, title: &str, w: When) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("{{") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[at..]);
            return out;
        };
        let key = after[..end].trim();
        let value = match key {
            "title" => Some(title.to_owned()),
            "date" => Some(format_date(w, "YYYY-MM-DD")),
            "time" => Some(format_date(w, "HH:mm")),
            k => k.strip_prefix("date:").or_else(|| k.strip_prefix("time:")).map(|f| format_date(w, f.trim())),
        };
        match value {
            Some(v) => out.push_str(&v),
            None => out.push_str(&rest[at..at + 2 + end + 2]),
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn daily(root: &Path, date: Option<&str>, offset: i64) -> Res {
    let today = now();
    let base = match date {
        Some(s) => parse_date(s).ok_or_else(|| format!("{s} is not a date like 2026-01-31."))?,
        None => today,
    };
    if base.y > 9999 || offset.unsigned_abs() > 1_000_000 {
        return Err("That day is too far away.".into());
    }
    let (y, m, d) = civil(days(base.y, base.m, base.d) + offset);
    let w = When { y, m, d, hour: today.hour, min: today.min };
    let name = format_date(w, &setting("notesDailyFormat", "YYYY-MM-DD"));
    if name.split('/').any(|p| p.trim().is_empty() || p.starts_with('.')) {
        return Err("The daily note format makes no usable file name.".into());
    }
    let path = folder(root, "notesDailyFolder", "Daily").join(format!("{name}.md"));
    // On Windows a colon, as in HH:mm, would put the note in a hidden part of another file.
    let path = inside_root(root, path).map_err(|e| format!("The daily note format makes no usable file name. {e}"))?;
    let answer = |created: bool| Ok(obj! { "path" => os::path_text(&path), "created" => created });
    // Not exists(): that misses a broken link.
    if fs::symlink_metadata(&path).is_ok() {
        return answer(false);
    }
    let title = stem_of(&path);
    let template = templates_dir(root).join("Daily.md");
    let text = match read(&template) {
        Ok(t) => fill_template(&t, &title, w),
        Err(_) => format!("# {title}\n"),
    };
    make_folder(root, path.parent().unwrap_or(root))?;
    answer(create(&path, text.as_bytes())?)
}

fn templates(root: &Path) -> Vec<Json> {
    let dir = templates_dir(root);
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) && p.is_file())
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|p| obj! { "name" => p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), "path" => os::path_text(&p) })
        .collect()
}

// ---------- Attachments ----------

fn from_base64(s: &str) -> Option<Vec<u8>> {
    let s = s.split_once(";base64,").map_or(s, |(_, d)| d);
    let (mut out, mut bits, mut n) = (vec![], 0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
        }
    }
    Some(out)
}

/// A file name with nothing that could leave its folder or upset a link, and its ending.
fn safe_name(name: &str) -> (String, String) {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().map(|c| if c.is_control() || "[]|#^<>:\"?*".contains(c) { '-' } else { c }).collect();
    let clean = clean.trim_end().trim_start_matches(|c: char| c == '.' || c.is_whitespace());
    let clean = if cfg!(windows) { clean.trim_end_matches(['.', ' ']) } else { clean };
    let (stem, end) = match clean.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() && !end.is_empty() && end.len() <= 10 => (stem, format!(".{end}")),
        _ => (clean, String::new()),
    };
    // A name has room for 255 bytes, with its ending and a number.
    let stem = stem[..stem.floor_char_boundary(200)].trim_end();
    let stem = if stem.is_empty() { "attachment" } else { stem };
    // Such as con.png, which is a device on Windows
    let mark = if files::name_problem(&format!("{stem}{end}")).is_some() { "_" } else { "" };
    (format!("{mark}{stem}"), end)
}

fn attachment(root: &Path, from: Option<&Path>, name: &str, data: &str) -> Res {
    let bytes = from_base64(data).ok_or("The attachment is not valid base64.")?;
    let dir = folder(root, "notesAttachments", "attachments");
    make_folder(root, &dir)?;
    let (stem, end) = safe_name(name);
    for n in 1..10_000 {
        let file = if n == 1 { format!("{stem}{end}") } else { format!("{stem} {n}{end}") };
        // The link would show a file of that name next to the note instead.
        if from.and_then(Path::parent).is_some_and(|d| fs::symlink_metadata(d.join(&file)).is_ok()) {
            continue;
        }
        let path = dir.join(&file);
        if create(&path, &bytes)? {
            return Ok(obj! { "path" => os::path_text(&path), "link" => format!("![[{file}]]") });
        }
    }
    Err("Can't find a free name for the attachment.".into())
}

#[cfg(test)]
mod tests;
