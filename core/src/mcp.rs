//! `dewim mcp [folder]`: the notes of a folder for coding agents, over the Model Context Protocol.
//!
//! Messages are JSON-RPC 2.0, one per line, on standard input and output. Standard output
//! carries nothing else; logs go to standard error.

use crate::{files, os, Json};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Serves requests on standard input until it closes; the exit code.
pub fn serve(folder: &Path) -> i32 {
    let root = match os::canonicalize(folder) {
        Ok(r) if r.is_dir() => r,
        _ => {
            eprintln!("dewim mcp: {} is not a folder.", os::path_text(folder));
            return 1;
        }
    };
    eprintln!("dewim mcp: serving the notes in {}", os::path_text(&root));
    let server = Server { root, trust: crate::trust::require };
    match server.run(io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("dewim mcp: {e}");
            1
        }
    }
}

struct Server {
    /// The folder, with links resolved.
    root: PathBuf,
    /// Whether the folder is trusted, asked before each write.
    trust: fn(&str) -> Result<(), String>,
}

type Reply = Result<Json, (i64, String)>;

/// Longer lines than this are refused rather than read whole.
const MAX_MESSAGE: u64 = 16 * 1024 * 1024;
/// The notes index skips bigger files, so they aren't notes to an agent either.
const MAX_NOTE: u64 = 2 * 1024 * 1024;

/// The text of a note, unless it is too big to be one.
fn read_note(path: &Path) -> io::Result<String> {
    if fs::metadata(path)?.len() > MAX_NOTE {
        return Err(io::Error::other("the note is larger than 2 MB"));
    }
    fs::read_to_string(path)
}

impl Server {
    /// Answers each line of `input` on `out` until the input ends.
    fn run(&self, mut input: impl BufRead, mut out: impl Write) -> io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = io::Read::take(&mut input, MAX_MESSAGE).read_until(b'\n', &mut line)?;
            if n == 0 {
                return Ok(());
            }
            if n as u64 == MAX_MESSAGE && line.last() != Some(&b'\n') {
                // Too long to be a request: skip the rest of the line instead of keeping it.
                loop {
                    line.clear();
                    let more = io::Read::take(&mut input, MAX_MESSAGE).read_until(b'\n', &mut line)?;
                    if more == 0 || line.last() == Some(&b'\n') {
                        break;
                    }
                }
                writeln!(out, "{}", error(Json::Null, -32600, "The message is too large.".into()))?;
                out.flush()?;
                continue;
            }
            let text = String::from_utf8_lossy(&line);
            if text.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.reply(text.trim()) {
                writeln!(out, "{reply}")?;
                out.flush()?;
            }
        }
    }

    /// The answer to one message; none for a notification.
    fn reply(&self, line: &str) -> Option<Json> {
        let msg = match Json::parse(line) {
            Ok(m @ Json::Obj(_)) => m,
            Ok(_) => return Some(error(Json::Null, -32600, "Invalid request".into())),
            Err(e) => return Some(error(Json::Null, -32700, format!("Parse error: {e}"))),
        };
        let notification = matches!(&msg, Json::Obj(m) if !m.contains_key("id"));
        let id = msg.get("id").clone();
        let Some(method) = msg.get("method").as_str() else {
            return (!notification).then(|| error(id, -32600, "Invalid request".into()));
        };
        let result: Reply = match method {
            // A notification gets no answer, so it may not call a tool that writes either.
            _ if notification => return None,
            "initialize" => Ok(initialize(msg.get("params"))),
            "ping" => Ok(obj! {}),
            "tools/list" => Ok(obj! { "tools" => tools() }),
            "tools/call" => self.call(msg.get("params")),
            _ => Err((-32601, format!("Method not found: {method}"))),
        };
        if notification {
            return None;
        }
        Some(match result {
            Ok(r) => obj! { "jsonrpc" => "2.0", "id" => id, "result" => r },
            Err((code, message)) => error(id, code, message),
        })
    }

    fn call(&self, params: &Json) -> Reply {
        let name = params.get("name").as_str().ok_or((-32602, "Missing tool name".to_string()))?;
        let args = match params.get("arguments") {
            Json::Null => obj! {},
            a @ Json::Obj(_) => a.clone(),
            _ => return Err((-32602, "Tool arguments must be an object".into())),
        };
        if !TOOLS.iter().any(|t| t.0 == name) {
            return Err((-32602, format!("Unknown tool: {name}")));
        }
        let (text, failed) = match self.tool(name, &args) {
            Ok(t) => (t, false),
            Err(e) => (e, true),
        };
        Ok(obj! {
            "content" => vec![obj! { "type" => "text", "text" => text }],
            "isError" => failed,
        })
    }

    fn tool(&self, name: &str, a: &Json) -> Result<String, String> {
        match name {
            "search_notes" => {
                let mut args = obj! { "query" => a.str_arg("query")? };
                if let Some(n) = a.get("limit").as_i64() {
                    set(&mut args, "limit", n.into());
                }
                let hits = self.notes("search", args)?;
                Ok(self.lines(&hits, "No notes match."))
            }
            "read_note" => {
                let path = self.note_arg(a)?;
                let text = read_note(&path).map_err(|e| format!("Couldn't read {}: {e}", self.rel(&path)))?;
                Ok(format!("{}\n\n{text}", self.rel(&path)))
            }
            "list_backlinks" => {
                let path = self.note_arg(a)?;
                let hits = self.notes("backlinks", obj! { "path" => os::path_text(&path) })?;
                Ok(self.lines(&hits, "No notes link here."))
            }
            "list_tags" => {
                let tags = self.notes("tags", obj! {})?;
                let rows: Vec<String> = arr(&tags).iter().map(|t| {
                    let tag = t.get("tag").as_str().unwrap_or("");
                    let tag = if tag.starts_with('#') { tag.to_string() } else { format!("#{tag}") };
                    let paths: Vec<String> = arr(t.get("paths")).iter().filter_map(|p| p.as_str()).map(|p| self.rel(Path::new(p))).collect();
                    format!("{tag} ({}): {}", t.get("count").as_i64().unwrap_or(paths.len() as i64), paths.join(", "))
                }).collect();
                Ok(if rows.is_empty() { "No tags.".into() } else { rows.join("\n") })
            }
            "note_outline" => {
                let path = self.note_arg(a)?;
                let note = self.notes("note", obj! { "path" => os::path_text(&path) })?;
                let mut rows = vec![self.rel(&path)];
                for h in arr(note.get("headings")) {
                    let level = h.get("level").as_i64().unwrap_or(1).clamp(1, 6) as usize;
                    let line = h.get("line").as_i64().unwrap_or(0);
                    rows.push(format!("{}{} {} (line {line})", "  ".repeat(level - 1), "#".repeat(level), h.get("text").as_str().unwrap_or("")));
                }
                let tags: Vec<&str> = arr(note.get("tags")).iter().filter_map(|t| t.as_str()).collect();
                if !tags.is_empty() {
                    rows.push(format!("Tags: {}", tags.join(", ")));
                }
                let links: Vec<String> = arr(note.get("links")).iter().map(|l| {
                    let target = l.get("target").as_str().unwrap_or("");
                    match l.get("resolved").as_str() {
                        Some(p) => format!("{target} -> {}", self.rel(Path::new(p))),
                        None => format!("{target} (no such note)"),
                    }
                }).collect();
                if !links.is_empty() {
                    rows.push(format!("Links: {}", links.join(", ")));
                }
                Ok(rows.join("\n"))
            }
            "daily_note" => {
                // The daily note is made when missing, so this writes too.
                self.trusted()?;
                let mut args = obj! {};
                if let Some(d) = a.get("date").as_str() {
                    let day = d.len() == 10 && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
                    if !day {
                        return Err("The date must look like 2026-12-31.".into());
                    }
                    set(&mut args, "date", d.into());
                }
                if let Some(n) = a.get("offset").as_i64() {
                    set(&mut args, "offset", n.into());
                }
                let daily = self.notes("daily", args)?;
                let path = self.inside(daily.str_arg("path")?, false)?;
                let text = read_note(&path).map_err(|e| e.to_string())?;
                Ok(format!("{}\n\n{text}", self.rel(&path)))
            }
            "related_notes" => {
                let path = self.note_arg(a)?;
                let graph = self.notes("graph", obj! { "path" => os::path_text(&path), "depth" => 1 })?;
                let rows: Vec<String> = arr(graph.get("nodes")).iter().filter_map(|n| {
                    let id = n.get("id").as_str()?;
                    if Path::new(id) == path {
                        return None;
                    }
                    Some(match id.strip_prefix("missing:") {
                        Some(target) if n.get("exists").as_bool() == Some(false) => format!("{target} (no such note yet)"),
                        _ => self.rel(Path::new(id)),
                    })
                }).collect();
                Ok(if rows.is_empty() { "No related notes.".into() } else { rows.join("\n") })
            }
            "create_note" => {
                self.trusted()?;
                let path = self.inside(a.str_arg("path")?, true)?;
                let text = match a.get("content").as_str() {
                    Some(t) if !t.is_empty() => ended(t),
                    _ => format!("# {}\n", path.file_stem().unwrap_or_default().to_string_lossy()),
                };
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    // A link put in place while the folders were made must not lead outside.
                    if !os::canonicalize(dir).is_ok_and(|real| real.starts_with(&self.root)) {
                        return Err(format!("{} is outside the folder.", a.str_arg("path")?));
                    }
                }
                files::write_atomic(&path, text.as_bytes())?;
                Ok(format!("Created {}.", self.rel(&path)))
            }
            "append_to_note" => {
                self.trusted()?;
                let path = self.note_arg(a)?;
                let add = a.str_arg("text")?;
                let mut text = read_note(&path).map_err(|e| e.to_string())?;
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(&ended(add));
                files::write_atomic(&path, text.as_bytes())?;
                Ok(format!("Added to {}.", self.rel(&path)))
            }
            "replace_section" => {
                self.trusted()?;
                let path = self.note_arg(a)?;
                let text = read_note(&path).map_err(|e| e.to_string())?;
                let new = replace_section(&text, a.str_arg("heading")?, a.str_arg("content")?)
                    .ok_or_else(|| format!("{} has no heading \"{}\".", self.rel(&path), a.get("heading").as_str().unwrap_or("")))?;
                files::write_atomic(&path, new.as_bytes())?;
                Ok(format!("Replaced the section in {}.", self.rel(&path)))
            }
            _ => Err(format!("Unknown tool: {name}")),
        }
    }

    fn root_str(&self) -> String {
        os::path_text(&self.root)
    }

    fn trusted(&self) -> Result<(), String> {
        (self.trust)(&self.root_str()).map_err(|e| format!("{e} Trust it in Dewim to let agents change its notes."))
    }

    fn notes(&self, cmd: &str, mut args: Json) -> Result<Json, String> {
        set(&mut args, "root", self.root_str().into());
        crate::notes::handle(cmd, &args)
    }

    /// The note named by `path`, or else by `link` (the inside of [[ ]]).
    fn note_arg(&self, a: &Json) -> Result<PathBuf, String> {
        // A name without .md, such as "Ideas", is read as a link to that note.
        let path = a.get("path").as_str().filter(|p| is_md(Path::new(p)));
        if let Some(p) = path {
            return self.inside(p, false);
        }
        let link = a.get("link").as_str().or(a.get("path").as_str()).ok_or("Give a path or a link.")?;
        if link.contains("..") {
            return Err(format!("{link} is outside the folder."));
        }
        let found = self.notes("resolve", obj! { "link" => link })?;
        let path = found.get("path").as_str().ok_or_else(|| format!("No note matches [[{link}]]."))?;
        self.inside(path, false)
    }

    /// The whole path of one from an agent, which starts in the folder unless it is absolute. None when
    /// it starts somewhere else. This doesn't look at the disk: only asking for a path on another computer
    /// would make Windows sign the user in there.
    fn whole(&self, p: &Path) -> Option<PathBuf> {
        if p.is_absolute() {
            // The same drive or share, written the same way: `\\?\C:` and `\\.\C:` are others.
            return (p.components().next() == self.root.components().next()).then(|| p.to_path_buf());
        }
        // On Windows `\x` and `C:x` are not absolute, but don't start in the folder either.
        p.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| self.root.join(p))
    }

    /// A Markdown note inside the folder. Refuses paths that leave it, by `..`, by an
    /// absolute path elsewhere or through a link, and hidden folders.
    fn inside(&self, path: &str, new: bool) -> Result<PathBuf, String> {
        let outside = || format!("{path} is outside the folder.");
        let p = Path::new(path);
        if !is_md(p) {
            return Err(format!("{path} is not a Markdown note (.md)."));
        }
        if p.components().any(|c| c == Component::ParentDir) {
            return Err(outside());
        }
        let full = self.whole(p).ok_or_else(outside)?;
        // On Windows a name can mean a device (NUL.md) or a hidden part of another file (a.md:b.md).
        if let Some(why) = files::path_problem(p) {
            return Err(format!("{path} can't be a note. {why}"));
        }
        if !new {
            let real = os::canonicalize(&full).map_err(|_| format!("There is no note at {path}."))?;
            if !real.starts_with(&self.root) {
                return Err(outside());
            }
            if !real.is_file() || !is_md(&real) {
                return Err(format!("{path} is not a Markdown note (.md)."));
            }
            if real.strip_prefix(&self.root).is_ok_and(|rel| rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.'))) {
                return Err(format!("{path} is in a hidden folder."));
            }
            return Ok(real);
        }
        if full.symlink_metadata().is_ok() {
            return Err(format!("{path} already exists."));
        }
        let mut dir = full.parent().ok_or_else(outside)?;
        while dir.symlink_metadata().is_err() {
            dir = dir.parent().ok_or_else(outside)?;
        }
        let real = os::canonicalize(dir).map_err(|e| e.to_string())?;
        if !real.starts_with(&self.root) {
            return Err(outside());
        }
        let rest = full.strip_prefix(dir).map_err(|_| outside())?;
        let made = real.join(rest);
        let hidden = made.strip_prefix(&self.root).map_err(|_| outside())?.components()
            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
        if hidden {
            return Err(format!("{path} is in a hidden folder."));
        }
        Ok(made)
    }

    /// A path as the agent should see it: relative to the folder.
    fn rel(&self, path: &Path) -> String {
        os::path_text(path.strip_prefix(&self.root).unwrap_or(path))
    }

    /// Hits of `{path, line, text}` as `path:line: text` lines. Not those in a note that is a link
    /// to a file outside the folder: `read_note` refuses it, so no part of it may show here.
    fn lines(&self, hits: &Json, none: &str) -> String {
        let mut may_show: std::collections::HashMap<&str, bool> = Default::default();
        let rows: Vec<String> = arr(hits).iter().filter_map(|h| {
            let path = h.get("path").as_str().unwrap_or("");
            if !*may_show.entry(path).or_insert_with(|| self.inside(path, false).is_ok()) {
                return None;
            }
            Some(format!("{}:{}: {}", self.rel(Path::new(path)), h.get("line").as_i64().unwrap_or(0), h.get("text").as_str().unwrap_or("")))
        }).collect();
        if rows.is_empty() { none.into() } else { rows.join("\n") }
    }
}

fn initialize(params: &Json) -> Json {
    let asked = params.get("protocolVersion").as_str().unwrap_or("");
    let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
    obj! {
        "protocolVersion" => *version,
        "capabilities" => obj! { "tools" => obj! {} },
        "serverInfo" => obj! { "name" => "dewim", "version" => env!("CARGO_PKG_VERSION") },
        "instructions" => "The Markdown notes of one folder: search them, read them, follow [[links]] and backlinks, and add to them. Paths are relative to the folder.",
    }
}

fn error(id: Json, code: i64, message: String) -> Json {
    obj! { "jsonrpc" => "2.0", "id" => id, "error" => obj! { "code" => code, "message" => message } }
}

fn set(obj: &mut Json, key: &str, value: Json) {
    if let Json::Obj(m) = obj {
        m.insert(key.into(), value);
    }
}

fn arr(v: &Json) -> &[Json] {
    v.as_arr().unwrap_or(&[])
}

fn is_md(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// The text with a line break at the end.
fn ended(text: &str) -> String {
    if text.ends_with('\n') { text.into() } else { format!("{text}\n") }
}

/// The level and text of an ATX heading line, such as `## Plans`.
fn heading(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let level = t.bytes().take_while(|b| *b == b'#').count();
    let rest = &t[level..];
    if !(1..=6).contains(&level) || !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    Some((level, rest.trim().trim_end_matches('#').trim_end()))
}

/// The text with the body under `name` (up to the next heading of the same or a higher
/// level) replaced by `body`; none when no heading has that name.
fn replace_section(text: &str, name: &str, body: &str) -> Option<String> {
    let name = name.trim().trim_start_matches('#').trim();
    let lines: Vec<&str> = text.lines().collect();
    let mut fence = false;
    let mut start = None;
    let mut end = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        let Some((level, title)) = heading(line) else { continue };
        match start {
            None if title.eq_ignore_ascii_case(name) => start = Some((i, level)),
            Some((_, at)) if level <= at => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let (at, _) = start?;
    let mut out: Vec<&str> = lines[..=at].to_vec();
    let body = body.trim_matches('\n');
    if !body.is_empty() {
        out.extend(body.lines());
    }
    if end < lines.len() {
        out.push("");
        out.extend(&lines[end..]);
    }
    Some(out.join("\n") + "\n")
}

/// Name, description, properties and the required ones.
type ToolSpec = (&'static str, &'static str, &'static [(&'static str, &'static str, &'static str)], &'static [&'static str]);

const NOTE: (&str, &str, &str) = ("path", "string", "The note's path relative to the folder, such as \"Projects/Plan.md\".");
const LINK: (&str, &str, &str) = ("link", "string", "Instead of a path: a link as written inside [[ ]], such as \"Plan\" or \"Plan#Goals\".");

const TOOLS: [ToolSpec; 10] = [
    ("search_notes", "Search the notes. Words must all appear in a note (case-insensitive); \"quoted phrase\", tag:#name, path:folder, file:name and -word (exclude) narrow it. Returns path:line: text for each matching line.",
        &[("query", "string", "What to look for."), ("limit", "integer", "The most lines to return (default 200).")], &["query"]),
    ("read_note", "Read a note's full Markdown, by path or by [[link]].", &[NOTE, LINK], &[]),
    ("list_backlinks", "List the lines in other notes that link to this note.", &[NOTE, LINK], &[]),
    ("list_tags", "List every tag in the notes, with how many notes use it and which.", &[], &[]),
    ("note_outline", "A note's headings with their line numbers, its tags and its links.", &[NOTE, LINK], &[]),
    ("daily_note", "Read the daily note for a day, making it from the daily template when it doesn't exist yet. Needs the folder trusted in Dewim.",
        &[("date", "string", "The day as YYYY-MM-DD (default today)."), ("offset", "integer", "Days from that day, such as -1 for the day before.")], &[]),
    ("related_notes", "List the notes this note links to and the notes that link to it, including links to notes that don't exist yet.", &[NOTE, LINK], &[]),
    ("create_note", "Make a new note. Refuses a path that exists, leaves the folder or isn't .md. Needs the folder trusted in Dewim.",
        &[NOTE, ("content", "string", "The note's Markdown (default a heading with its name).")], &["path"]),
    ("append_to_note", "Add text at the end of a note. Needs the folder trusted in Dewim.",
        &[NOTE, LINK, ("text", "string", "The Markdown to add.")], &["text"]),
    ("replace_section", "Replace what is under a heading, up to the next heading of the same or a higher level. The heading itself stays. Needs the folder trusted in Dewim.",
        &[NOTE, LINK, ("heading", "string", "The heading's text, without the #s."), ("content", "string", "The new Markdown under it.")], &["heading", "content"]),
];

fn tools() -> Json {
    let list: Vec<Json> = TOOLS.iter().map(|(name, description, props, required)| {
        let mut properties = obj! {};
        for (key, kind, about) in props.iter() {
            set(&mut properties, key, obj! { "type" => *kind, "description" => *about });
        }
        obj! {
            "name" => *name,
            "description" => *description,
            "inputSchema" => obj! { "type" => "object", "properties" => properties, "required" => required.to_vec() },
        }
    }).collect();
    list.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim-mcp-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("vault")).unwrap();
        os::canonicalize(&dir).unwrap()
    }

    fn server(dir: &Path, trusted: bool) -> Server {
        fn yes(_: &str) -> Result<(), String> { Ok(()) }
        fn no(_: &str) -> Result<(), String> { Err("This folder isn't trusted yet.".into()) }
        Server { root: dir.join("vault"), trust: if trusted { yes } else { no } }
    }

    #[test]
    #[cfg(unix)]
    fn search_shows_nothing_of_a_file_outside_the_folder() {
        let dir = folder("outside");
        fs::write(dir.join("secret.md"), "The word is swordfish, see [[Mine]].\n").unwrap();
        fs::write(dir.join("vault/Mine.md"), "No swordfish here.\n").unwrap();
        std::os::unix::fs::symlink(dir.join("secret.md"), dir.join("vault/Linked.md")).unwrap();
        let s = server(&dir, false);
        let found = s.tool("search_notes", &obj! { "query" => "swordfish" }).unwrap();
        assert_eq!(found, "Mine.md:1: No swordfish here.");
        assert_eq!(s.tool("list_backlinks", &obj! { "path" => "Mine.md" }).unwrap(), "No notes link here.");
        fs::remove_dir_all(&dir).unwrap();
    }

    fn ask(s: &Server, line: &str) -> Json {
        s.reply(line).expect("a reply")
    }

    fn call(s: &Server, name: &str, args: Json) -> (bool, String) {
        let msg = obj! { "jsonrpc" => "2.0", "id" => 1, "method" => "tools/call", "params" => obj! { "name" => name, "arguments" => args } };
        let r = ask(s, &msg.to_string());
        let result = r.get("result");
        let text = arr(result.get("content")).first().and_then(|c| c.get("text").as_str()).unwrap_or("").to_string();
        (result.get("isError").as_bool().unwrap_or(false), text)
    }

    #[test]
    fn mcp_initialize_and_ping_over_lines() {
        let dir = folder("init");
        let s = server(&dir, false);
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#, "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, "\n",
            "\n",
            r#"{"jsonrpc":"2.0","id":"p","method":"ping"}"#, "\n",
        );
        let mut out = Vec::new();
        s.run(input.as_bytes(), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let replies: Vec<Json> = text.lines().map(|l| Json::parse(l).unwrap()).collect();
        assert_eq!(replies.len(), 2, "the notification gets no answer: {text}");
        let init = replies[0].get("result");
        assert_eq!(replies[0].get("id"), &Json::Int(1));
        assert_eq!(init.get("protocolVersion").as_str(), Some("2025-03-26"));
        assert_eq!(init.get("serverInfo").get("name").as_str(), Some("dewim"));
        assert_eq!(init.get("serverInfo").get("version").as_str(), Some(env!("CARGO_PKG_VERSION")));
        assert!(matches!(init.get("capabilities").get("tools"), Json::Obj(_)));
        assert_eq!(replies[1].get("id").as_str(), Some("p"));
        assert_eq!(replies[1].get("result"), &obj! {});

        let other = ask(&s, r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"1999-01-01"}}"#);
        assert_eq!(other.get("result").get("protocolVersion").as_str(), Some("2025-06-18"));
    }

    #[test]
    fn mcp_lists_tools_with_schemas() {
        let dir = folder("list");
        let r = ask(&server(&dir, false), r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#);
        let tools = arr(r.get("result").get("tools"));
        let names: Vec<&str> = tools.iter().filter_map(|t| t.get("name").as_str()).collect();
        assert_eq!(names, ["search_notes", "read_note", "list_backlinks", "list_tags", "note_outline", "daily_note",
            "related_notes", "create_note", "append_to_note", "replace_section"]);
        for t in tools {
            assert!(!t.get("description").as_str().unwrap_or("").is_empty());
            assert_eq!(t.get("inputSchema").get("type").as_str(), Some("object"));
            assert!(matches!(t.get("inputSchema").get("properties"), Json::Obj(_)));
        }
    }

    #[test]
    fn mcp_protocol_errors() {
        let dir = folder("errors");
        let s = server(&dir, false);
        let r = ask(&s, r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"format_disk","arguments":{}}}"#);
        assert_eq!(r.get("error").get("code").as_i64(), Some(-32602));
        assert_eq!(r.get("id"), &Json::Int(3));
        let r = ask(&s, r#"{"jsonrpc":"2.0","id":4,"method":"resources/list"}"#);
        assert_eq!(r.get("error").get("code").as_i64(), Some(-32601));
        let r = ask(&s, r#"{"jsonrpc":"2.0","id":5,"method":"#);
        assert_eq!(r.get("error").get("code").as_i64(), Some(-32700));
        assert!(r.get("id").is_null());
        assert!(s.reply(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#).is_none());
    }

    #[test]
    fn mcp_refuses_paths_outside_the_folder() {
        let dir = folder("escape");
        let s = server(&dir, true);
        fs::write(dir.join("secret.md"), "secret").unwrap();
        fs::write(dir.join("vault/plain.txt"), "text").unwrap();
        fs::write(dir.join("vault/ok.md"), "# Ok\n").unwrap();
        files::link(dir.join("secret.md"), dir.join("vault/link.md"));
        files::link(&dir, dir.join("vault/up"));
        let outside = os::path_text(&dir.join("secret.md"));
        for path in ["../secret.md", outside.as_str(), "link.md", "up/secret.md", "plain.txt"] {
            let (failed, text) = call(&s, "read_note", obj! { "path" => path });
            assert!(failed, "read {path}: {text}");
            assert!(!text.contains("secret") || text.contains("outside") || text.contains("Markdown"), "{text}");
        }
        for path in ["../new.md", "up/new.md", "up/deeper/new.md", "/tmp/dewim-mcp-new.md", "note.txt", ".hidden/x.md"] {
            let (failed, text) = call(&s, "create_note", obj! { "path" => path, "content" => "x" });
            assert!(failed, "create {path}: {text}");
        }
        assert!(!dir.join("new.md").exists() && !dir.join("deeper").exists());
        for tool in ["append_to_note", "replace_section"] {
            let (failed, _) = call(&s, tool, obj! { "path" => "link.md", "text" => "x", "heading" => "Ok", "content" => "x" });
            assert!(failed, "{tool} through a link");
        }
        assert_eq!(fs::read_to_string(dir.join("secret.md")).unwrap(), "secret");
        let (failed, text) = call(&s, "read_note", obj! { "path" => "ok.md" });
        assert!(!failed && text.ends_with("# Ok\n"), "{text}");
    }

    /// Windows has many more ways to write a path. Each of these leads, or would lead, to something
    /// that isn't a note of the folder.
    #[cfg(windows)]
    #[test]
    fn mcp_refuses_every_windows_way_out_of_the_folder() {
        let dir = folder("windows");
        let vault = dir.join("vault");
        let s = server(&dir, true);
        fs::write(dir.join("secret.md"), "swordfish").unwrap();
        fs::write(vault.join("ok.md"), "# Ok\n").unwrap();
        fs::write(vault.join("ok.md:part.md"), "swordfish").unwrap();
        for hidden in [".git", "sub"] {
            fs::create_dir(vault.join(hidden)).unwrap();
            fs::write(vault.join(hidden).join("in.md"), "swordfish").unwrap();
        }
        let junction = os::path_text(&vault.join("junction")).replace('/', "\\");
        let goal = os::path_text(&dir).replace('/', "\\");
        assert!(os::command("cmd").args(["/C", "mklink", "/J", &junction, &goal]).status().unwrap().success());
        assert_eq!(fs::read_to_string(vault.join("junction/secret.md")).unwrap(), "swordfish");

        // C:/… without its drive, and with a dollar for the share of that drive.
        let secret = os::path_text(&dir.join("secret.md"));
        let (drive, rest) = secret.split_at(2);
        let back = rest.replace('/', "\\");
        let share = format!("localhost\\{}${back}", &drive[..1]);
        let ways_out = [
            format!("{drive}{rest}"), format!("{drive}{back}"), rest.to_owned(), back.clone(), format!("{drive}secret.md"), format!("{drive}..\\secret.md"),
            format!("\\\\?\\{drive}{back}"), format!("\\\\.\\{drive}{back}"), format!("//?/{drive}{rest}"), format!("//./{drive}{rest}"), format!("\\??\\{drive}{back}"),
            format!("\\\\{share}"), format!("//{}", share.replace('\\', "/")), format!("\\\\?\\UNC\\{share}"),
            "..\\secret.md".into(), "sub\\..\\..\\secret.md".into(), "sub/../../secret.md".into(), ".. /secret.md".into(), "..\\.\\secret.md".into(),
            "junction/secret.md".into(), "junction\\secret.md".into(), "JUNCTI~1/secret.md".into(),
            "ok.md:part.md".into(), "ok.md:part.md:$DATA".into(), "ok.md::$INDEX_ALLOCATION/x.md".into(),
            ".git/in.md".into(), ".git\\in.md".into(), ".GIT/in.md".into(), "GIT~1/in.md".into(), "sub./in.md".into(), "sub /in.md".into(), ".../in.md".into(),
            "NUL.md".into(), "nul .md".into(), "CON.md".into(), "sub/AUX.md".into(), "COM1.md".into(), "LPT1.x.md".into(), "CONIN$.md".into(),
            "\\\\.\\pipe\\x.md".into(), "\\\\.\\NUL\\x.md".into(), "ok.md.".into(), "a?.md".into(), "*.md".into(),
        ];
        let listing = || {
            let mut all: Vec<_> = fs::read_dir(&dir).unwrap().chain(fs::read_dir(&vault).unwrap()).chain(fs::read_dir(vault.join("sub")).unwrap()).map(|e| e.unwrap().path()).collect();
            all.sort();
            all
        };
        let before = listing();
        for path in &ways_out {
            for args in [obj! { "path" => path.as_str() }, obj! { "link" => path.as_str() }] {
                let (failed, text) = call(&s, "read_note", args);
                // As a link, a name with something after it may lead to the note itself.
                assert!(!text.contains("swordfish") && (failed || text.ends_with("# Ok\n")), "read {path}: {text}");
            }
            // Not every drive has short names. Without them, these are names like any other.
            if !path.contains('~') || vault.join(path).exists() {
                for new in [path.clone(), path.replace("secret.md", "new.md").replace("in.md", "new.md").replace("part.md", "new.md")] {
                    let (failed, text) = call(&s, "create_note", obj! { "path" => new.as_str(), "content" => "x" });
                    assert!(failed, "create {new}: {text}");
                }
            }
            for tool in ["append_to_note", "replace_section"] {
                let (failed, text) = call(&s, tool, obj! { "path" => path.as_str(), "text" => "x", "heading" => "Ok", "content" => "x" });
                assert!(failed, "{tool} {path}: {text}");
            }
        }
        assert_eq!(listing(), before);
        assert!(fs::metadata(vault.join("ok.md:new.md")).is_err());
        assert_eq!((fs::read_to_string(dir.join("secret.md")).unwrap(), fs::read_to_string(vault.join("ok.md")).unwrap()), ("swordfish".into(), "# Ok\n".into()));

        // The same note, in all the ways that do lead into the folder
        let whole = os::path_text(&vault.join("sub/in.md"));
        for path in ["sub/in.md", "sub\\in.md", "SUB/IN.MD", "./sub/in.md", &whole, &whole.to_lowercase(), &whole.to_uppercase(), &whole.replace('/', "\\")] {
            let (failed, text) = call(&s, "read_note", obj! { "path" => path });
            assert!(!failed && text.starts_with("sub/in.md\n"), "{path}: {text}");
        }
        let (failed, text) = call(&s, "create_note", obj! { "path" => "SUB\\deep\\new.md" });
        assert!(!failed && text == "Created sub/deep/new.md.", "{text}");
        fs::remove_dir(vault.join("junction")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn mcp_untrusted_folder_refuses_writes() {
        let dir = folder("untrusted");
        let s = server(&dir, false);
        fs::write(dir.join("vault/a.md"), "# A\n").unwrap();
        for (tool, args) in [
            ("create_note", obj! { "path" => "b.md", "content" => "x" }),
            ("append_to_note", obj! { "path" => "a.md", "text" => "x" }),
            ("replace_section", obj! { "path" => "a.md", "heading" => "A", "content" => "x" }),
            ("daily_note", obj! {}),
        ] {
            let (failed, text) = call(&s, tool, args);
            assert!(failed && text.contains("trusted"), "{tool}: {text}");
        }
        assert!(!dir.join("vault/b.md").exists());
        assert_eq!(fs::read_to_string(dir.join("vault/a.md")).unwrap(), "# A\n");
    }

    #[test]
    fn mcp_writes_in_a_trusted_folder() {
        let dir = folder("writes");
        let s = server(&dir, true);
        let (failed, text) = call(&s, "create_note", obj! { "path" => "Projects/Plan.md", "content" => "# Plan\n\n## Goals\nold\n\n## Later\nkeep" });
        assert!(!failed, "{text}");
        let (failed, _) = call(&s, "create_note", obj! { "path" => "Projects/Plan.md" });
        assert!(failed, "an existing note is not replaced");
        let (failed, text) = call(&s, "replace_section", obj! { "path" => "Projects/Plan.md", "heading" => "goals", "content" => "new\nlines" });
        assert!(!failed, "{text}");
        let (failed, text) = call(&s, "append_to_note", obj! { "path" => "Projects/Plan.md", "text" => "- end" });
        assert!(!failed, "{text}");
        assert_eq!(fs::read_to_string(dir.join("vault/Projects/Plan.md")).unwrap(),
            "# Plan\n\n## Goals\nnew\nlines\n\n## Later\nkeep\n- end\n");
        let (failed, _) = call(&s, "replace_section", obj! { "path" => "Projects/Plan.md", "heading" => "Missing", "content" => "x" });
        assert!(failed);
    }

    #[test]
    fn mcp_replace_section_skips_code_and_keeps_subsections_apart() {
        let text = "# A\n```\n# Not\n```\nbody\n### Sub\ns\n# B\nb\n";
        assert_eq!(replace_section(text, "A", "x").unwrap(), "# A\nx\n\n# B\nb\n");
        assert_eq!(replace_section(text, "Not", "x"), None);
        assert_eq!(replace_section(text, "Sub", "y").unwrap(), "# A\n```\n# Not\n```\nbody\n### Sub\ny\n\n# B\nb\n");
    }
}
