//! Notes: links between Markdown files, backlinks, tags, search, daily notes and the graph.
//! The open folder is the vault. Each vault's notes are indexed in memory and
//! brought up to date by modification time on every query, so no watcher is needed.

use crate::{files, Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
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
            let path = if path.exists() { path } else { path.with_extension("md") };
            let text = read(&path)?;
            Ok(fill_template(&text, a.str_arg("title")?, now()).into())
        }
        "attachment" => attachment(&root, a.str_arg("name")?, a.str_arg("data")?),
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
    if rel.is_absolute() || rel.components().any(|c| matches!(c, Component::ParentDir)) {
        return root.join(default);
    }
    root.join(rel)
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
    if path.starts_with(root) && path != root {
        Ok(path)
    } else {
        Err(format!("{} is not in the folder.", path.display()))
    }
}

fn rel_of(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

fn read(path: &Path) -> Result<String, String> {
    let m = fs::metadata(path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
    if !m.is_file() || m.len() > MAX_SIZE {
        return Err(format!("{} is not a note Dewim can read.", path.display()));
    }
    fs::read_to_string(path).map_err(|e| format!("Could not read {}: {e}", path.display()))
}

// ---------- Parsing ----------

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
    /// The bytes of the whole link in its line.
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Heading {
    level: usize,
    text: String,
    line: usize,
}

#[derive(Clone, Debug)]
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
}

fn utf16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The lines of a note's body: 0-based number, text, and whether it is inside a code fence
/// or the frontmatter (both of which hold no links or tags).
fn lines(text: &str) -> Vec<(usize, &str, bool)> {
    let fm_end = frontmatter(text).map_or(0, |(_, n)| n);
    let mut fence: Option<(u8, usize)> = None;
    text.split('\n')
        .enumerate()
        .map(|(i, raw)| {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            if i < fm_end {
                return (i, line, true);
            }
            let t = line.trim_start();
            let ticks = |c: u8| t.bytes().take_while(|b| *b == c).count();
            for c in *b"`~" {
                let n = ticks(c);
                if n >= 3 {
                    match fence {
                        None => {
                            fence = Some((c, n));
                            return (i, line, true);
                        }
                        Some((fc, fnum)) if fc == c && n >= fnum && t[n..].trim().is_empty() => {
                            fence = None;
                            return (i, line, true);
                        }
                        _ => {}
                    }
                }
            }
            (i, line, fence.is_some())
        })
        .collect()
}

/// Byte ranges of inline code in a line.
fn code_spans(line: &str) -> Vec<(usize, usize)> {
    let b = line.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let n = b[i..].iter().take_while(|c| **c == b'`').count();
        let open = i;
        let mut j = i + n;
        let mut closed = None;
        while j < b.len() {
            if b[j] == b'`' {
                let m = b[j..].iter().take_while(|c| **c == b'`').count();
                if m == n {
                    closed = Some(j + m);
                    break;
                }
                j += m;
            } else {
                j += 1;
            }
        }
        match closed {
            Some(end) => {
                out.push((open, end));
                i = end;
            }
            None => i = open + n,
        }
    }
    out
}

fn inside(spans: &[(usize, usize)], at: usize) -> bool {
    spans.iter().any(|(s, e)| at >= *s && at < *e)
}

/// The links of one line, with their byte spans.
fn line_links(line: &str, n: usize) -> Vec<Link> {
    let code = code_spans(line);
    let mut out = vec![];
    let mut i = 0;
    while let Some(off) = line[i..].find("[[") {
        let at = i + off;
        if inside(&code, at) {
            i = at + 2;
            continue;
        }
        let Some(close) = line[at + 2..].find("]]") else { break };
        let inner = &line[at + 2..at + 2 + close];
        let embed = at > 0 && line.as_bytes()[at - 1] == b'!';
        let start = if embed { at - 1 } else { at };
        let end = at + 2 + close + 2;
        if !inner.is_empty() && !inner.contains("[[") {
            let mut l = parse_inner(inner);
            l.embed = embed;
            l.line = n + 1;
            l.col = utf16(&line[..start]) + 1;
            l.start = start;
            l.end = end;
            out.push(l);
        }
        i = end;
    }
    // Markdown links to notes: [text](path.md)
    let mut i = 0;
    while let Some(off) = line[i..].find("](") {
        let at = i + off;
        i = at + 2;
        if inside(&code, at) || out.iter().any(|l| at >= l.start && at < l.end) {
            continue;
        }
        let Some(open) = line[..at].rfind('[') else { continue };
        let Some(close) = line[at + 2..].find(')') else { continue };
        let url = line[at + 2..at + 2 + close].trim();
        let url = url.strip_prefix('<').and_then(|u| u.strip_suffix('>')).unwrap_or(url);
        let (file, anchor) = url.split_once('#').map_or((url, None), |(f, a)| (f, Some(a)));
        if file.contains("://") || file.starts_with("mailto:") || !file.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let embed = open > 0 && line.as_bytes()[open - 1] == b'!';
        let start = if embed { open - 1 } else { open };
        out.push(Link {
            target: percent_decoded(file),
            heading: anchor.map(percent_decoded),
            block: None,
            alias: Some(line[open + 1..at].to_owned()),
            embed,
            markdown: true,
            line: n + 1,
            col: utf16(&line[..start]) + 1,
            start,
            end: at + 2 + close + 1,
        });
        i = at + 2 + close + 1;
    }
    out.sort_by_key(|l| l.start);
    out
}

fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let hex = s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

/// The inside of `[[ ]]`: target, then #heading or #^block, then |alias.
fn parse_inner(inner: &str) -> Link {
    let (rest, alias) = inner.split_once('|').map_or((inner, None), |(r, a)| (r, Some(a.trim().to_owned())));
    let (target, sub) = rest.split_once('#').map_or((rest, None), |(t, s)| (t, Some(s.trim())));
    let (heading, block) = match sub {
        Some(s) if s.starts_with('^') => (None, Some(s[1..].to_owned())),
        Some(s) if !s.is_empty() => (Some(s.to_owned()), None),
        _ => (None, None),
    };
    Link {
        target: target.trim().to_owned(),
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

/// Tags written in a line, outside code and links.
fn line_tags(line: &str, skip: &[(usize, usize)]) -> Vec<(usize, String)> {
    let mut out = vec![];
    for (at, _) in line.match_indices('#') {
        if inside(skip, at) {
            continue;
        }
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | ',' | '[')) {
            continue;
        }
        let tag: String = line[at + 1..].chars().take_while(|c| tag_char(*c)).collect();
        let tag = tag.trim_end_matches('/');
        if !tag.is_empty() && tag.chars().any(|c| !c.is_ascii_digit()) && !tag.starts_with('/') {
            out.push((at, tag.to_owned()));
        }
    }
    out
}

/// The frontmatter's lines and the number of lines it takes, fences included.
fn frontmatter(text: &str) -> Option<(Vec<&str>, usize)> {
    let mut it = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l));
    if it.next()?.trim_end() != "---" {
        return None;
    }
    let mut body = vec![];
    for l in it {
        if matches!(l.trim_end(), "---" | "...") {
            let n = body.len() + 2;
            return Some((body, n));
        }
        body.push(l);
    }
    None
}

/// Top-level keys of the frontmatter, each with its lines.
fn entries<'a>(lines: &[&'a str]) -> Vec<(String, Vec<&'a str>)> {
    let mut out: Vec<(String, Vec<&str>)> = vec![];
    for l in lines {
        let top = !l.starts_with([' ', '\t', '-']) && !l.trim().is_empty() && !l.starts_with('#');
        if let (true, Some((k, _))) = (top, l.split_once(':')) {
            out.push((k.trim().trim_matches(['"', '\'']).to_owned(), vec![l]));
        } else if let Some(last) = out.last_mut() {
            last.1.push(l);
        }
    }
    out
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

fn yaml_value(lines: &[&str]) -> Json {
    let first = lines[0].split_once(':').map_or("", |(_, v)| v).trim();
    if let Some(inner) = first.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return Json::Arr(inner.split(',').map(str::trim).filter(|s| !s.is_empty()).map(scalar).collect());
    }
    if !first.is_empty() && !matches!(first, "|" | ">" | "|-" | ">-") {
        return scalar(first);
    }
    let rest: Vec<&str> = lines[1..].iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if rest.is_empty() {
        return Json::Null;
    }
    if rest.iter().all(|l| l.trim_start().starts_with("- ") || l.trim() == "-") {
        return Json::Arr(rest.iter().map(|l| scalar(l.trim_start()[1..].trim())).collect());
    }
    // Anything else is kept as its text.
    let indent = rest.iter().map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let text: Vec<&str> = rest.iter().map(|l| &l[indent.min(l.len())..]).collect();
    let sep = if first.starts_with('>') { " " } else { "\n" };
    text.join(sep).into()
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
            for (k, ls) in entries(&fm) {
                props.insert(k, yaml_value(&ls));
            }
        }
        let aliases = str_list(props.get("aliases").or(props.get("alias")).unwrap_or(&Json::Null));
        let mut tags: Vec<String> = str_list(props.get("tags").or(props.get("tag")).unwrap_or(&Json::Null))
            .into_iter()
            .map(|t| t.trim_start_matches('#').to_owned())
            .filter(|t| !t.is_empty())
            .collect();
        let (mut links, mut headings, mut blocks) = (vec![], vec![], vec![]);
        for (i, line, skip) in lines(&text) {
            if skip {
                continue;
            }
            let hashes = line.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&hashes) && line[hashes..].starts_with([' ', '\t']) {
                let t = line[hashes..].trim().trim_end_matches('#').trim();
                headings.push(Heading { level: hashes, text: strip_block(t).0.to_owned(), line: i + 1 });
            }
            if let (_, Some(id)) = strip_block(line) {
                blocks.push((id.to_owned(), i + 1));
            }
            let ls = line_links(line, i);
            if !(1..=6).contains(&hashes) || !line[hashes..].starts_with([' ', '\t']) {
                let mut skip = code_spans(line);
                skip.extend(ls.iter().map(|l| (l.start, l.end)));
                tags.extend(line_tags(line, &skip).into_iter().map(|(_, t)| t));
            }
            links.extend(ls);
        }
        let mut seen = BTreeSet::new();
        tags.retain(|t| seen.insert(t.to_lowercase()));
        Note {
            rel: rel_of(root, path),
            stem: path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            path: path.to_path_buf(),
            mtime,
            size,
            aliases,
            tags,
            props,
            links,
            headings,
            blocks,
            text,
        }
    }

    fn path_str(&self) -> String {
        self.path.to_string_lossy().into_owned()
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
    by_rel: HashMap<String, usize>,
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

fn walk(dir: &Path, out: &mut Vec<(PathBuf, i64, u64)>) {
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
                walk(&path, out);
            }
        } else if name.to_ascii_lowercase().ends_with(".md") {
            let Ok(m) = fs::metadata(&path) else { continue };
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
        walk(root, &mut found);
        let mut old: HashMap<PathBuf, Note> = std::mem::take(&mut self.notes).into_iter().map(|n| (n.path.clone(), n)).collect();
        self.notes = found
            .into_iter()
            .filter_map(|(path, mtime, size)| match old.remove(&path) {
                Some(n) if n.mtime == mtime && n.size == size => Some(n),
                _ => fs::read_to_string(&path).ok().map(|t| Note::parse(root, &path, mtime, size, t)),
            })
            .collect();
        self.by_path.clear();
        self.by_rel.clear();
        self.by_stem.clear();
        self.by_alias.clear();
        for (i, n) in self.notes.iter().enumerate() {
            self.by_path.insert(n.path.clone(), i);
            self.by_rel.insert(n.rel.to_lowercase(), i);
            self.by_stem.entry(n.stem.to_lowercase()).or_default().push(i);
            for a in &n.aliases {
                self.by_alias.entry(a.to_lowercase()).or_default().push(i);
            }
        }
    }

    fn find(&self, path: &Path) -> Option<usize> {
        self.by_path.get(path).copied()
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
        let t = target.trim_start_matches('/').to_lowercase();
        for key in [t.clone(), format!("{t}.md")] {
            if let Some(i) = self.by_rel.get(&key) {
                return Some(*i);
            }
        }
        let stem = t.strip_suffix(".md").unwrap_or(&t);
        let mut found: Vec<usize> = if stem.contains('/') {
            let tail = format!("/{stem}.md");
            self.notes.iter().enumerate().filter(|(_, n)| n.rel.to_lowercase().ends_with(&tail)).map(|(i, _)| i).collect()
        } else {
            self.by_stem.get(stem).cloned().unwrap_or_default()
        };
        if found.is_empty() {
            found = self.by_alias.get(&t).cloned().unwrap_or_default();
        }
        self.closest(found, from)
    }

    fn closest(&self, found: Vec<usize>, from: Option<&Path>) -> Option<usize> {
        let from_dir: Vec<String> = from
            .map(|f| rel_of(&self.root, f))
            .map(|r| r.split('/').map(str::to_owned).collect::<Vec<_>>())
            .map(|mut v| {
                v.pop();
                v
            })
            .unwrap_or_default();
        found.into_iter().min_by_key(|i| {
            let n = &self.notes[*i];
            let parts: Vec<&str> = n.rel.split('/').collect();
            let shared = parts[..parts.len() - 1].iter().zip(&from_dir).take_while(|(a, b)| **a == b.as_str()).count();
            (std::cmp::Reverse(shared), n.rel.len(), n.rel.clone())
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
            None => self.file_target(&l.target, Some(from)).map(|p| p.to_string_lossy().into_owned()),
        }
    }

    fn resolve_link(&self, link: &str, from: Option<&Path>) -> Json {
        let l = parse_inner(link.trim().trim_start_matches('!').trim_start_matches("[[").trim_end_matches("]]"));
        let Some(i) = self.resolve(&l.target, false, from) else {
            let file = self.file_target(&l.target, from).map(|p| p.to_string_lossy().into_owned());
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
        obj! {
            "path" => n.path_str(), "title" => n.stem.as_str(), "aliases" => n.aliases.clone(), "tags" => n.tags.clone(),
            "properties" => Json::Obj(n.props.clone()), "links" => links,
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
            for l in &n.links {
                if self.link_target(l, &n.path) == Some(me) {
                    let text: String = n.text.split('\n').nth(l.line - 1).map_or("", |t| t.trim()).chars().take(200).collect();
                    out.push(obj! { "path" => n.path_str(), "line" => l.line, "col" => l.col, "text" => text });
                }
            }
        }
        out
    }

    fn unlinked(&self, path: &Path) -> Vec<Json> {
        let Some(me) = self.find(path) else { return vec![] };
        let note = &self.notes[me];
        let mut names: Vec<String> = std::iter::once(&note.stem).chain(&note.aliases).map(|s| s.to_ascii_lowercase()).filter(|s| !s.trim().is_empty()).collect();
        names.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let mut out = vec![];
        for (j, n) in self.notes.iter().enumerate() {
            if j == me {
                continue;
            }
            for (i, line, skip) in lines(&n.text) {
                if skip {
                    continue;
                }
                let mut masked = code_spans(line);
                masked.extend(line_links(line, i).iter().map(|l| (l.start, l.end)));
                let low = line.to_ascii_lowercase();
                let mut taken: Vec<(usize, usize)> = vec![];
                for name in &names {
                    for (at, _) in low.match_indices(name.as_str()) {
                        let end = at + name.len();
                        let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                        if word(low[..at].chars().next_back()) || word(low[end..].chars().next()) {
                            continue;
                        }
                        if masked.iter().chain(&taken).any(|(s, e)| at < *e && end > *s) {
                            continue;
                        }
                        taken.push((at, end));
                    }
                }
                taken.sort();
                for (at, end) in taken {
                    let text: String = line.trim().chars().take(200).collect();
                    out.push(obj! {
                        "path" => n.path_str(), "line" => i + 1, "col" => utf16(&line[..at]) + 1,
                        "len" => utf16(&line[at..end]), "text" => text,
                    });
                }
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
            for (i, line) in n.text.split('\n').enumerate() {
                let low = line.to_ascii_lowercase();
                let hit = q.terms.iter().filter_map(|t| low.find(t.as_str())).min();
                if let Some(at) = hit {
                    let text: String = line.trim().chars().take(200).collect();
                    out.push(obj! { "path" => n.path_str(), "line" => i + 1, "col" => utf16(&line[..at]) + 1, "text" => text });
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
            let folder = Path::new(&n.rel).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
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

fn link_text(a: &Json) -> Res {
    let text = a.str_arg("text")?;
    let (line_no, col, len) = (a.int_arg("line")? as usize, a.int_arg("col")? as usize, a.int_arg("len")? as usize);
    let target = a.str_arg("target")?;
    let mut out = String::with_capacity(text.len() + target.len() + 6);
    let mut done = false;
    for (i, raw) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if i + 1 != line_no {
            out.push_str(raw);
            continue;
        }
        let start = byte_at(raw, col);
        let rest = &raw[start..];
        let end = start + byte_at(rest, len + 1);
        let span = &raw[start..end];
        out.push_str(&raw[..start]);
        if span == target {
            out.push_str(&format!("[[{target}]]"));
        } else {
            out.push_str(&format!("[[{target}|{span}]]"));
        }
        out.push_str(&raw[end..]);
        done = true;
    }
    if !done {
        return Err("That line is not in the text.".into());
    }
    Ok(out.into())
}

fn yaml_scalar(v: &Json) -> String {
    match v {
        Json::Str(s) => {
            let plain = !s.is_empty()
                && s.trim() == s
                && !s.starts_with(['-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`'])
                && !s.contains(": ")
                && !s.contains(" #")
                && !s.contains('\n')
                && matches!(scalar(s), Json::Str(_));
            if plain { s.clone() } else { Json::from(s.as_str()).to_string() }
        }
        Json::Null => "null".into(),
        other => other.to_string(),
    }
}

fn yaml_entry(key: &str, v: &Json) -> String {
    match v {
        Json::Arr(a) if a.is_empty() => format!("{key}: []"),
        Json::Arr(a) => {
            let items: Vec<String> = a.iter().map(|x| format!("  - {}", yaml_scalar(x))).collect();
            format!("{key}:\n{}", items.join("\n"))
        }
        Json::Obj(_) => format!("{key}: {v}"),
        _ => format!("{key}: {}", yaml_scalar(v)),
    }
}

/// The text with these frontmatter keys set; a null value removes its key.
fn set_properties(text: &str, props: &BTreeMap<String, Json>) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (old, body) = match frontmatter(text) {
        Some((lines, n)) => {
            let body: Vec<&str> = text.split('\n').skip(n).collect();
            (entries(&lines), body.join("\n"))
        }
        None => (vec![], text.to_owned()),
    };
    let mut out: Vec<String> = vec![];
    let mut done = BTreeSet::new();
    for (k, lines) in &old {
        match props.get(k) {
            Some(Json::Null) => {}
            Some(v) => out.push(yaml_entry(k, v)),
            None => out.push(lines.iter().map(|l| l.trim_end_matches('\r')).collect::<Vec<_>>().join("\n")),
        }
        done.insert(k.clone());
    }
    for (k, v) in props {
        if !done.contains(k) && !v.is_null() {
            out.push(yaml_entry(k, v));
        }
    }
    if out.is_empty() {
        return body;
    }
    let fm = format!("---\n{}\n---\n", out.join("\n")).replace('\n', nl);
    format!("{fm}{body}")
}

// ---------- Rename ----------

fn rename(root: &Path, from: &Path, to: &Path) -> Res {
    if !from.starts_with(root) || !to.starts_with(root) || to == root {
        return Err("Notes can only move inside the folder.".into());
    }
    if fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} is already there.", to.display()));
    }
    // The real folder the note moves to must be inside the vault too, links and all.
    let real_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let mut dir = to.parent().ok_or("bad path")?.to_path_buf();
    while !dir.exists() {
        dir = dir.parent().ok_or("bad path")?.to_path_buf();
    }
    if !fs::canonicalize(&dir).map_err(|e| e.to_string())?.starts_with(&real_root) {
        return Err("Notes can only move inside the folder.".into());
    }
    // Which links point at the note, before it moves.
    let edits: Vec<(PathBuf, Vec<Link>)> = with(root, |v| {
        let me = v.find(from);
        Ok(v.notes
            .iter()
            .filter(|n| n.path != from)
            .filter_map(|n| {
                let ls: Vec<Link> = n.links.iter().filter(|l| me.is_some() && v.link_target(l, &n.path) == me && !l.target.is_empty()).cloned().collect();
                (!ls.is_empty()).then(|| (n.path.clone(), ls))
            })
            .collect())
    })?;
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    fs::rename(from, to).map_err(|e| format!("Could not move {}: {e}", from.display()))?;
    let new_rel = rel_of(root, to);
    let new_stem = to.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut changed = vec![];
    // After the move, so a short name is checked against the notes as they are now.
    let unique = with(root, |v| Ok(v.by_stem.get(&new_stem.to_lowercase()).map_or(0, Vec::len) == 1))?;
    for (path, links) in edits {
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        for l in links.iter().rev() {
            let Some(line) = lines.get_mut(l.line - 1) else { continue };
            if line.get(l.start..l.end).is_none() {
                continue;
            }
            let new = if l.markdown {
                let url = relative(path.parent().unwrap_or(root), to).replace(' ', "%20");
                let anchor = l.heading.as_ref().map(|h| format!("#{h}")).unwrap_or_default();
                format!("{}[{}]({url}{anchor})", if l.embed { "!" } else { "" }, l.alias.clone().unwrap_or_default())
            } else {
                let short = unique && !l.target.contains('/');
                let target = if short { new_stem.clone() } else { new_rel.strip_suffix(".md").unwrap_or(&new_rel).to_owned() };
                let sub = l.heading.as_ref().map(|h| format!("#{h}")).or_else(|| l.block.as_ref().map(|b| format!("#^{b}"))).unwrap_or_default();
                let alias = l.alias.as_ref().map(|a| format!("|{a}")).unwrap_or_default();
                format!("{}[[{target}{sub}{alias}]]", if l.embed { "!" } else { "" })
            };
            line.replace_range(l.start..l.end, &new);
        }
        let new_text = lines.join("\n");
        if new_text != text {
            files::write_atomic(&path, new_text.as_bytes())?;
            changed.push(path.to_string_lossy().into_owned());
        }
    }
    Ok(obj! { "changed" => changed })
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

#[cfg(not(unix))]
fn now() -> When {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (y, m, d) = civil(days / 86400);
    When { y, m, d, hour: days % 86400 / 3600, min: days % 3600 / 60 }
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
    let (y, m, d) = civil(days(base.y, base.m, base.d) + offset);
    let w = When { y, m, d, hour: today.hour, min: today.min };
    let name = format_date(w, &setting("notesDailyFormat", "YYYY-MM-DD"));
    if name.trim().is_empty() || name.split('/').any(|p| p == ".." || p.starts_with('.')) {
        return Err("The daily note format makes no usable file name.".into());
    }
    let path = folder(root, "notesDailyFolder", "Daily").join(format!("{name}.md"));
    if path.exists() {
        return Ok(obj! { "path" => path.to_string_lossy().into_owned(), "created" => false });
    }
    let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let template = templates_dir(root).join("Daily.md");
    let text = match read(&template) {
        Ok(t) => fill_template(&t, &title, w),
        Err(_) => format!("# {title}\n"),
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    files::write_atomic(&path, text.as_bytes())?;
    Ok(obj! { "path" => path.to_string_lossy().into_owned(), "created" => true })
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
        .map(|p| obj! { "name" => p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), "path" => p.to_string_lossy().into_owned() })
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

/// A file name with nothing that could leave its folder or upset a link.
fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = base.chars().map(|c| if c.is_control() || "[]|#^<>:\"?*".contains(c) { '-' } else { c }).collect();
    let clean = clean.trim().trim_start_matches('.').to_owned();
    if clean.is_empty() { "attachment".into() } else { clean.chars().take(120).collect() }
}

fn attachment(root: &Path, name: &str, data: &str) -> Res {
    let bytes = from_base64(data).ok_or("The attachment is not valid base64.")?;
    let dir = folder(root, "notesAttachments", "attachments");
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let name = safe_name(name);
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_owned(), format!(".{e}")),
        _ => (name.clone(), String::new()),
    };
    for n in 1..10_000 {
        let file = if n == 1 { format!("{stem}{ext}") } else { format!("{stem} {n}{ext}") };
        let path = dir.join(&file);
        let f = fs::File::options().write(true).create_new(true).open(&path);
        match f {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not save {}: {e}", path.display())),
            Ok(_) => {
                files::write_atomic(&path, &bytes)?;
                return Ok(obj! { "path" => path.to_string_lossy().into_owned(), "link" => format!("![[{file}]]") });
            }
        }
    }
    Err("Can't find a free name for the attachment.".into())
}

#[cfg(test)]
mod tests;
