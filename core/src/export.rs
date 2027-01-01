//! Exports Markdown files and notebooks to PDF, Word and HTML with Pandoc.
//!
//! Pandoc reads the text in its sandbox and gives its document tree as JSON.
//! Everything that could reach outside the document is settled in that tree:
//! images are read here, links and attributes are checked, and raw HTML becomes
//! ordinary text and tables. Only then does Pandoc write the result. LaTeX makes
//! the PDF in trusted folders only, as no filter can stop a formula from
//! reading files. Elsewhere, and without LaTeX, LibreOffice makes it.

use crate::{desktop_app, files, latex, office, os, results, tool, trust, Json, Res};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
};

mod font_files;
mod fonts;
mod notebook;

const JOB: &str = "export";
/// Pandoc's Markdown, moved towards what the preview shows.
const MARKDOWN: &str = "markdown+lists_without_preceding_blankline-blank_before_header-blank_before_blockquote+autolink_bare_uris-simple_tables-multiline_tables-markdown_in_html_blocks";
const MAX_IMAGE: u64 = 100 * 1024 * 1024;
const NEED_LATEX: &str = if cfg!(windows) {
    "winget install MiKTeX.MiKTeX"
} else {
    "sudo pacman -S --needed texlive-xetex texlive-latexrecommended texlive-fontsrecommended"
};

/// Front matter that Word and HTML files use. The rest could name files or carry code.
const META: &[&str] = &[
    "title", "subtitle", "author", "date", "abstract", "keywords", "lang", "dir", "nocite", "link-citations", "reference-section-title", "toc-title",
];

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "run" => export(a),
        "cancel" => {
            tool::stop(JOB);
            Ok(Json::Null)
        }
        _ => Err(format!("unknown command export.{cmd}")),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Latex,
    Docx,
    Html,
}

/// One export: where it reads, where it works, and what to tell the user.
struct Export {
    pandoc: PathBuf,
    /// The document's folder, where relative paths start.
    dir: PathBuf,
    /// Outside a trusted folder, only files below this one are read.
    base: PathBuf,
    trusted: bool,
    /// A private folder that goes when this does.
    tmp: PathBuf,
    results: Option<(PathBuf, results::Entries)>,
    images: usize,
    notes: BTreeSet<String>,
}

impl Drop for Export {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.tmp);
    }
}

/// {path, notes}, or {exists: true} when `to` is there already and `overwrite` isn't set.
fn export(a: &Json) -> Res {
    let path = Path::new(a.str_arg("path")?);
    let to = Path::new(a.str_arg("to")?);
    let format = a.str_arg("format")?;
    let overwrite = a.get("overwrite").as_bool() == Some(true);
    if !matches!(format, "pdf" | "docx" | "html") {
        return Err(format!("unknown format {format}"));
    }
    if !to.is_absolute() || !to.parent().is_some_and(Path::is_dir) {
        return Err(format!("There is no folder {}.", os::path_text(to.parent().unwrap_or(to))));
    }
    if to.is_dir() || to.extension().is_none_or(|e| !e.eq_ignore_ascii_case(format)) {
        return Err(format!("The file name must end in .{format}."));
    }
    if !overwrite && fs::symlink_metadata(to).is_ok() {
        return Ok(obj! { "exists" => true });
    }

    let root = a.get("root").as_str().and_then(|r| os::canonicalize(r).ok());
    let trusted = path.parent().is_some_and(|d| trust::is_trusted(&os::path_text(d)));
    let stem = to.file_stem().unwrap_or_default().to_string_lossy();
    let (data, notes) = make(path, a.str_arg("text")?, format, &stem, a.get("code").as_bool() != Some(false), root, trusted)?;
    save(&data, to, overwrite)?;
    Ok(obj! { "path" => os::path_text(to), "notes" => notes })
}

/// The document as a file of that format, and what the user should know about it.
/// `code`: whether to keep the code of a notebook.
fn make(path: &Path, text: &str, format: &str, stem: &str, code: bool, root: Option<PathBuf>, trusted: bool) -> Result<(Vec<u8>, Vec<String>), String> {
    let pandoc = desktop_app::find(&["pandoc"]).ok_or_else(|| format!("Pandoc isn't installed. Install it with: {}", os::install("pandoc-cli", "JohnMacFarlane.Pandoc")))?;
    let dir = path.parent().and_then(|d| os::canonicalize(d).ok()).ok_or("The document's folder doesn't exist.")?;
    let notebook = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ipynb"));
    let results = if notebook { None } else { results::find(&dir, root.as_deref()) };
    let mut x = Export {
        pandoc,
        base: root.filter(|r| dir.starts_with(r)).unwrap_or_else(|| dir.clone()),
        dir,
        trusted,
        results: results.map(|r| results::load(&r).map(|e| (r, e))).transpose()?,
        tmp: private_folder()?,
        images: 0,
        notes: BTreeSet::new(),
    };
    let doc = if notebook { x.read_notebook(text, code)? } else { x.read_markdown(text)? };
    let made = match format {
        "pdf" => x.pdf(doc, stem)?,
        "docx" => x.write(doc, Target::Docx, stem)?,
        _ => x.write(doc, Target::Html, stem)?,
    };
    let data = fs::read(made).map_err(|e| e.to_string())?;
    Ok((data, std::mem::take(&mut x.notes).into_iter().collect()))
}

fn private_folder() -> Result<PathBuf, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = env::temp_dir().join(format!("dewim-export-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    // Fails if the name is taken, so nobody else can own it.
    os::new_private_dir(&dir).map_err(|e| format!("{}: {e}", os::path_text(&dir)))?;
    Ok(dir)
}

fn save(data: &[u8], to: &Path, overwrite: bool) -> Result<(), String> {
    if overwrite {
        return files::write_atomic(to, data);
    }
    // Made only now, so a file that appeared meanwhile is still safe.
    let mut file = fs::File::options().write(true).create_new(true).open(to).map_err(|e| format!("Couldn't save {}: {e}", os::path_text(to)))?;
    std::io::Write::write_all(&mut file, data).map_err(|e| {
        let _ = fs::remove_file(to);
        format!("Couldn't save {}: {e}", os::path_text(to))
    })
}

// ---------- The document tree ----------

fn el(kind: &str, content: impl Into<Json>) -> Json {
    let content: Json = content.into();
    obj! { "t" => kind, "c" => content }
}

fn string(s: &str) -> Json {
    el("Str", s)
}

fn no_attr() -> Json {
    Json::Arr(vec!["".into(), Json::Arr(vec![]), Json::Arr(vec![])])
}

fn strong(s: String) -> Json {
    el("Strong", vec![el("Str", s)])
}

fn kind(e: &Json) -> &str {
    e.get("t").as_str().unwrap_or("")
}

/// Part `i` of an element's content.
fn part(e: &Json, i: usize) -> &Json {
    e.get("c").as_arr().and_then(|c| c.get(i)).unwrap_or(&Json::Null)
}

/// Its format and text, if this is raw HTML, TeX or the like.
fn raw(e: &Json) -> Option<(&str, &str)> {
    if matches!(kind(e), "RawInline" | "RawBlock") { Some((part(e, 0).as_str()?, part(e, 1).as_str()?)) } else { None }
}

/// Calls `f` for every list of elements, inner ones first.
fn each_list(v: &mut Json, f: &mut dyn FnMut(&mut Vec<Json>)) {
    match v {
        Json::Arr(a) => {
            a.iter_mut().for_each(|x| each_list(x, f));
            if a.iter().any(|x| !kind(x).is_empty()) {
                f(a);
            }
        }
        Json::Obj(m) => m.values_mut().for_each(|x| each_list(x, f)),
        _ => {}
    }
}

/// Replaces each element by what `f` makes of it.
fn replace(list: &mut Vec<Json>, mut f: impl FnMut(Json) -> Vec<Json>) {
    *list = std::mem::take(list).into_iter().flat_map(&mut f).collect();
}

/// The words of an element or list, without their formatting.
fn plain(v: &Json) -> String {
    match v {
        Json::Arr(a) => a.iter().map(plain).collect(),
        Json::Obj(_) => match (kind(v), v.get("c")) {
            ("Str" | "MetaString", Json::Str(s)) => s.clone(),
            ("Space" | "SoftBreak", _) => " ".into(),
            ("Code" | "Math", _) => part(v, 1).as_str().unwrap_or("").into(),
            ("Link" | "Span", _) => plain(part(v, 1)),
            (_, c) => plain(c),
        },
        _ => String::new(),
    }
}

/// Whether nothing would show, as with HTML that was only a script.
fn is_blank(v: &Json) -> bool {
    match v {
        Json::Arr(a) => a.iter().all(is_blank),
        Json::Obj(_) => kind(v) != "Image" && plain(v).trim().is_empty() && is_blank(v.get("c")),
        _ => true,
    }
}

/// {name="value"} on headings, links and the like: keep what is harmless.
fn clean_attributes(v: &mut Json) {
    match v {
        Json::Arr(a) => {
            if let [Json::Str(_), Json::Arr(classes), Json::Arr(pairs)] = &mut a[..] {
                let pair = |p: &Json| p.as_arr().is_some_and(|p| p.len() == 2 && p.iter().all(|s| s.as_str().is_some()));
                if classes.iter().all(|c| c.as_str().is_some()) && pairs.iter().all(pair) {
                    let keep = ["width", "height", "startFrom", "start-from", "lang", "dir"];
                    return pairs.retain(|p| p.as_arr().and_then(|p| p[0].as_str()).is_some_and(|name| keep.contains(&name)));
                }
            }
            a.iter_mut().for_each(clean_attributes);
        }
        Json::Obj(m) => m.values_mut().for_each(clean_attributes),
        _ => {}
    }
}

/// The names of environments that are formulas by themselves.
fn is_formula(tex: &str) -> bool {
    let name = tex.trim_start().strip_prefix("\\begin{").and_then(|t| t.split('}').next()).unwrap_or("");
    matches!(name.trim_end_matches('*'), "align" | "equation" | "gather" | "multline" | "eqnarray" | "alignat" | "flalign" | "displaymath" | "math")
}

/// \[ \begin{align} … \] shows in the preview, but LaTeX wants the form for use inside formulas.
fn inner_formula(tex: &str) -> String {
    let mut tex = tex.to_owned();
    for (outer, inner) in [("align", "aligned"), ("gather", "gathered"), ("multline", "gathered"), ("equation", ""), ("eqnarray", "aligned")] {
        for name in [outer.to_string(), format!("{outer}*")] {
            for side in ["begin", "end"] {
                let new = if inner.is_empty() { String::new() } else { format!("\\{side}{{{inner}}}") };
                tex = tex.replace(&format!("\\{side}{{{name}}}"), &new);
            }
        }
    }
    tex
}

/// The value of an attribute in an HTML tag.
fn html_attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let at = lower.match_indices(name).map(|(i, _)| i).find(|&i| {
        lower[..i].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'') && lower[i + name.len()..].trim_start().starts_with('=')
    })?;
    let rest = tag[at + name.len()..].trim_start().strip_prefix('=')?.trim_start();
    let value = match rest.chars().next()? {
        q @ ('"' | '\'') => rest[1..].split(q).next()?,
        _ => rest.split(|c: char| c.is_ascii_whitespace() || c == '>').next()?,
    };
    Some(value.replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

/// <b>…</b> and the like as elements. Pandoc gives the two tags and what is between them.
fn html_tags(list: &mut Vec<Json>) {
    const PAIRS: &[(&str, &str)] = &[
        ("b", "Strong"), ("strong", "Strong"), ("i", "Emph"), ("em", "Emph"), ("u", "Underline"), ("ins", "Underline"), ("s", "Strikeout"),
        ("del", "Strikeout"), ("sub", "Subscript"), ("sup", "Superscript"),
    ];
    let tag = |e: &Json| {
        let (_, tag) = raw(e).filter(|(format, _)| *format == "html")?;
        let tag = tag.strip_prefix('<')?;
        let (close, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
        let name = tag.split(|c: char| !c.is_ascii_alphanumeric()).next()?.to_ascii_lowercase();
        PAIRS.iter().find(|(n, _)| *n == name).map(|p| (p, close))
    };
    // How deep each element is by now. Beyond the limit tags are left out later, as other HTML is.
    let (mut out, mut depths): (Vec<Json>, Vec<usize>) = (vec![], vec![]);
    let mut open: Vec<(&str, usize)> = vec![];
    for e in std::mem::take(list) {
        match tag(&e) {
            Some((pair, false)) => open.push((pair.0, out.len())),
            Some((pair, true)) => {
                if let Some(n) = open.iter().rposition(|(name, _)| *name == pair.0) {
                    let start = open[n].1;
                    open.truncate(n);
                    let depth = depths[start..].iter().max().unwrap_or(&0) + 1;
                    if depth <= 50 {
                        depths.truncate(start);
                        depths.push(depth);
                        let inside = out.split_off(start).split_off(1);
                        out.push(el(pair.1, inside));
                    }
                    continue;
                }
            }
            None => {}
        }
        out.push(e);
        depths.push(0);
    }
    *list = out;
}

/// Whether a link or image names another place than a file. Read as browsers do, which
/// skip control characters: "java\tscript:" is a script to them.
fn scheme(url: &str) -> Option<String> {
    let url: String = url.trim_start_matches(|c: char| c.is_whitespace() || c.is_control()).chars().filter(|c| !c.is_control()).collect();
    let (scheme, _) = url.split_once(':')?;
    let ok = scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c));
    ok.then(|| scheme.to_ascii_lowercase())
}

/// Whether a citation style points to another one, which Pandoc would download. XML has
/// ways to hide that, and no real style uses them.
fn is_pointer(csl: &str) -> bool {
    let value = |after: &str| {
        let v = after.trim_start().strip_prefix('=')?.trim_start();
        v.get(1..)?.split(v.chars().next()?).next().map(|v| v.contains('&'))
    };
    csl.contains("independent-parent") || csl.contains("<!DOCTYPE") || csl.split("rel").skip(1).any(|after| value(after) == Some(true))
}

/// What a document asks for, as a path, with its folder in front. None for a place on another
/// computer or a device, unless the document is there: Windows signs in there as soon as someone looks.
fn beside(dir: &Path, name: &str) -> Option<PathBuf> {
    let path = dir.join(name);
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let prefix = |p: &Path| match p.components().next() {
            Some(Component::Prefix(p)) => Some(p.as_os_str().to_ascii_lowercase().to_string_lossy().replace('/', r"\")),
            _ => None,
        };
        let local = matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)));
        if !local && prefix(&path) != prefix(dir) {
            return None;
        }
    }
    Some(path)
}

fn percent_decoded(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let hex = s.get(i + 1..i + 3).filter(|_| b[i] == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn from_base64(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut bits, mut n) = (vec![], 0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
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

/// The kind of an image, by its content.
fn image_kind(data: &[u8]) -> Option<&'static str> {
    let head = &data[..data.len().min(4096)];
    Some(match head {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'%', b'P', b'D', b'F', ..] => "pdf",
        [b'B', b'M', ..] => "bmp",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'a', b'v', b'i', ..] => "avif",
        _ if String::from_utf8_lossy(head).contains("<svg") => "svg",
        _ => return None,
    })
}

impl Export {
    /// Pandoc with a limit on its memory: one line of HTML can ask for a table of any size.
    fn pandoc(&self) -> Command {
        let mut cmd = os::command(&self.pandoc);
        cmd.args(["+RTS", "-M2G", "-RTS"]);
        cmd
    }

    fn run(&self, cmd: &mut Command, secs: u64) -> Result<Vec<u8>, String> {
        tool::run(cmd.current_dir(&self.tmp), JOB, secs)
    }

    // ---------- Reading ----------

    /// Reads several texts at once, each on its own: the blocks of each, and the front matter.
    fn read(&self, texts: &[String], format: &str) -> Result<(Vec<Vec<Json>>, Json), String> {
        if texts.is_empty() {
            return Ok((vec![], obj! {}));
        }
        let names: Vec<String> = (0..texts.len()).map(|i| format!("part{i}")).collect();
        for (name, text) in names.iter().zip(texts) {
            fs::write(self.tmp.join(name), text).map_err(|e| e.to_string())?;
        }
        // Between two texts comes a file with a word that nobody can guess: only older versions of Pandoc show
        // by themselves where each file ends. Its name is short, as there can be thousands.
        let word = format!("dewim{:016x}", std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), 0));
        fs::write(self.tmp.join("x"), &word).map_err(|e| e.to_string())?;
        let files = names.iter().enumerate().flat_map(|(i, n)| ["x"].into_iter().filter(move |_| i > 0).chain([n.as_str()]));
        let out = self.run(self.pandoc().args(["--sandbox", "--file-scope", "-t", "json", "-f", format]).args(files), 120);
        let out = out.map_err(|e| if e == tool::STOPPED { e } else { format!("Pandoc couldn't read this document. {e}") })?;
        let mut doc = Json::parse(&String::from_utf8_lossy(&out)).map_err(|e| format!("Pandoc's answer can't be read: {e}"))?;
        let blocks = std::mem::replace(field(&mut doc, "blocks"), Json::Null);
        let meta = std::mem::replace(field(&mut doc, "meta"), Json::Null);
        let Json::Arr(blocks) = blocks else { return Err("Pandoc's answer has no text.".into()) };
        if texts.len() == 1 {
            return Ok((vec![blocks], meta));
        }
        let mut parts: Vec<Vec<Json>> = vec![vec![]];
        for b in blocks {
            if plain(&b) == word { parts.push(vec![]) } else if let Some(part) = parts.last_mut() { part.push(b) }
        }
        if parts.len() != texts.len() {
            return Err("Pandoc's answer can't be taken apart.".into());
        }
        for (content, name) in parts.iter_mut().zip(&names) {
            // Older versions put each file in a block with its name as the id, and all put the name before the ids in it.
            if let [only] = &content[..] {
                if part(only, 0).as_arr().and_then(|a| a[0].as_str()) == Some(name) {
                    *content = part(only, 1).as_arr().unwrap_or(&[]).to_vec();
                }
            }
            content.iter_mut().for_each(|b| unscope(b, &format!("{name}__")));
        }
        Ok((parts, meta))
    }

    fn read_markdown(&mut self, text: &str) -> Result<Json, String> {
        let (mut parts, meta) = self.read(&[text.to_owned()], MARKDOWN)?;
        self.document(parts.remove(0), meta)
    }

    /// The whole document, with its raw HTML turned into elements.
    fn document(&self, blocks: Vec<Json>, meta: Json) -> Result<Json, String> {
        let mut doc = obj! { "blocks" => blocks, "meta" => meta };
        let html = |e: &Json| raw(e).filter(|(format, _)| *format == "html" && kind(e) == "RawBlock").map(|(_, text)| text.to_owned());
        let mut found: Vec<String> = vec![];
        each_list(&mut doc, &mut |list| found.extend(list.iter().filter_map(html)));
        // Markdown goes on between other tags, such as <details>, but not in tables.
        let (tables, others): (Vec<_>, Vec<_>) = found.into_iter().partition(|h| h.to_ascii_lowercase().contains("<table"));
        let mut tables = self.read(&tables, "html")?.0.into_iter();
        let inner = MARKDOWN.replace("-markdown_in_html_blocks", "+markdown_in_html_blocks-yaml_metadata_block");
        let mut others = self.read(&others, &inner)?.0.into_iter();
        let mut put = |list: &mut Vec<Json>| {
            replace(list, |e| match html(&e) {
                Some(h) if h.to_ascii_lowercase().contains("<table") => tables.next().unwrap_or_default(),
                Some(_) => others.next().unwrap_or_default(),
                None => vec![e],
            })
        };
        each_list(&mut doc, &mut put);
        Ok(doc)
    }

    // ---------- Making the document safe and complete ----------

    fn settle(&mut self, doc: &mut Json, target: Target) -> Result<(), String> {
        clean_attributes(doc);
        let mut failed = None;
        each_list(doc, &mut |list| {
            html_tags(list);
            replace(list, |e| self.element(e, target).unwrap_or_else(|e| {
                failed.get_or_insert(e);
                vec![]
            }));
        });
        // A table can't stand in the middle of a line.
        each_list(doc, &mut |list| {
            replace(list, |e| if kind(&e) == "ResultTable" {
                vec![strong(format!("[{} is a table: put it on a line of its own]", e.get("c").as_str().unwrap_or("")))]
            } else {
                vec![e]
            })
        });
        failed.map_or(Ok(()), Err)
    }

    fn element(&mut self, e: Json, target: Target) -> Result<Vec<Json>, String> {
        let latex = target == Target::Latex;
        Ok(match kind(&e) {
            "Str" => self.with_results(e, target)?,
            "Para" | "Plain" => match e.get("c").as_arr() {
                Some([only]) if kind(only) == "ResultTable" => vec![self.result_table(only.get("c").as_str().unwrap_or(""))],
                _ => vec![e],
            },
            "Math" if latex => {
                vec![el("Math", vec![part(&e, 0).clone(), inner_formula(part(&e, 1).as_str().unwrap_or("")).into()])]
            }
            "Link" => {
                let url = part(&e, 2).as_arr().and_then(|t| t[0].as_str()).unwrap_or("");
                let safe = scheme(url).is_none_or(|s| ["http", "https", "mailto", "tel", "doi", "ftp"].contains(&s.as_str()));
                if safe { vec![e] } else { part(&e, 1).as_arr().unwrap_or(&[]).to_vec() }
            }
            "Image" => {
                let url = part(&e, 2).as_arr().and_then(|t| t[0].as_str()).unwrap_or("").to_owned();
                self.image(part(&e, 0).clone(), part(&e, 1).clone(), &url, target)?
            }
            "RawInline" | "RawBlock" => {
                let (format, text) = raw(&e).unwrap_or_default();
                let lower = text.to_ascii_lowercase();
                match format {
                    "html" if lower.starts_with("<br") => vec![obj! { "t" => "LineBreak" }],
                    "html" if lower.starts_with("<img") => {
                        let size = ["width", "height"].iter().filter_map(|n| Some(Json::from(vec![n.to_string(), html_attribute(text, n)?])));
                        let attr = Json::Arr(vec!["".into(), Json::Arr(vec![]), Json::Arr(size.collect())]);
                        let alt = html_attribute(text, "alt").filter(|a| !a.is_empty()).map(|a| el("Str", a));
                        self.image(attr, Json::Arr(alt.into_iter().collect()), &html_attribute(text, "src").unwrap_or_default(), target)?
                    }
                    "tex" | "latex" if latex => vec![e],
                    "tex" | "latex" if is_formula(text) => {
                        let math = el("Math", vec![obj! { "t" => "DisplayMath" }, text.into()]);
                        vec![if kind(&e) == "RawBlock" { el("Para", vec![math]) } else { math }]
                    }
                    "tex" | "latex" => {
                        self.notes.insert("LaTeX commands outside formulas were left out.".into());
                        vec![]
                    }
                    _ => vec![],
                }
            }
            _ => vec![e],
        })
    }

    /// Puts results in place of {{name}}.
    fn with_results(&mut self, e: Json, target: Target) -> Result<Vec<Json>, String> {
        let text = e.get("c").as_str().unwrap_or("");
        if self.results.is_none() || !text.contains("{{") {
            return Ok(vec![e]);
        }
        let mut out = vec![];
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("{{") {
            let Some((name, next)) = after.split_once("}}").filter(|(name, _)| results::is_name(name)) else {
                out.push(string(&rest[..before.len() + 2]));
                rest = after;
                continue;
            };
            if !before.is_empty() {
                out.push(string(before));
            }
            let found = self.results.as_ref().and_then(|(folder, all)| Some((folder.clone(), all.get(name)?.clone())));
            match found {
                None => {
                    self.notes.insert(format!("There is no result called {name}."));
                    out.push(strong(format!("[no result: {name}]")));
                }
                Some((folder, r)) if results::kind(&r) == "figure" => {
                    let kinds: &[&str] = if target == Target::Latex { &["pdf", "png", "jpg", "jpeg", "svg"] } else { &["png", "jpg", "jpeg", "svg", "pdf"] };
                    // A link in the results folder can lead out of it.
                    let own = |p: &PathBuf| self.trusted || matches!((os::canonicalize(p), os::canonicalize(&folder)), (Ok(p), Ok(f)) if p.starts_with(&f));
                    match results::image(&folder, &r, kinds).filter(own) {
                        Some(file) => out.extend(self.picture(&file, no_attr(), Json::Arr(vec![]), name, target)?),
                        None => out.push(strong(format!("[no image for {name}]"))),
                    }
                }
                Some((_, r)) if results::kind(&r) == "table" => out.push(el("ResultTable", name)),
                Some((_, r)) => out.push(el("Str", results::words(&r))),
            }
            rest = next;
        }
        if !rest.is_empty() {
            out.push(string(rest));
        }
        Ok(out)
    }

    fn result_table(&self, name: &str) -> Json {
        let e = self.results.as_ref().and_then(|(_, all)| all.get(name)).cloned().unwrap_or(Json::Null);
        let cells = |r: &Json| r.as_arr().unwrap_or(&[]).iter().map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_owned)).collect::<Vec<_>>();
        let rows: Vec<_> = e.get("rows").as_arr().unwrap_or(&[]).iter().map(cells).collect();
        let right = |i: usize| e.get("right").as_arr().and_then(|r| r.get(i)).and_then(Json::as_bool) == Some(true);
        table(&cells(e.get("columns")), &rows, right)
    }

    // ---------- Images ----------

    fn image(&mut self, attr: Json, alt: Json, url: &str, target: Target) -> Result<Vec<Json>, String> {
        if let Some(data) = url.strip_prefix("data:") {
            let data = data.split_once(',').filter(|(head, _)| head.ends_with(";base64")).and_then(|(_, d)| from_base64(&percent_decoded(d)));
            return self.picture_data(data.unwrap_or_default(), attr, alt, "image", target);
        }
        let words = plain(&alt);
        // C:/a.png is a file on Windows, and so is C:%5Ca.png.
        let drive = cfg!(windows) && Path::new(&percent_decoded(url)).is_absolute() && scheme(url).is_some_and(|s| s.len() == 1);
        if scheme(url).is_some() && !drive || url.starts_with("//") {
            self.notes.insert("Images on the web aren't downloaded, so the document links to them.".into());
            let label = format!("Image: {}", if words.is_empty() { url } else { &words });
            let web = scheme(url).is_none_or(|s| s == "http" || s == "https");
            return Ok(vec![if web { el("Link", vec![no_attr(), Json::Arr(vec![el("Str", label)]), vec![url, ""].into()]) } else { el("Str", label) }]);
        }
        let exact = beside(&self.dir, url).filter(|p| p.is_file());
        let path = exact.or_else(|| beside(&self.dir, &percent_decoded(url.split(['?', '#']).next().unwrap_or(url))));
        let allowed = path.as_ref().and_then(|p| os::canonicalize(p).ok()).filter(|p| self.trusted || p.starts_with(&self.base));
        match allowed {
            Some(path) => self.picture(&path, attr, alt, url, target),
            None if path.is_none_or(|p| p.is_file()) => {
                self.notes.insert("Images outside this folder were left out, because the folder isn't trusted.".into());
                Ok(vec![strong(format!("[Image outside this folder: {url}]"))])
            }
            None => {
                self.notes.insert(format!("Image not found: {url}"));
                Ok(vec![strong(format!("[Image not found: {url}]"))])
            }
        }
    }

    fn picture(&mut self, path: &Path, attr: Json, alt: Json, name: &str, target: Target) -> Result<Vec<Json>, String> {
        let ok = fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_IMAGE);
        let data = if ok { fs::read(path).unwrap_or_default() } else { vec![] };
        self.picture_data(data, attr, alt, name, target)
    }

    /// The image itself, in a form that the target can show.
    fn picture_data(&mut self, data: Vec<u8>, mut attr: Json, alt: Json, name: &str, target: Target) -> Result<Vec<Json>, String> {
        let Some(kind) = image_kind(&data) else {
            self.notes.insert(format!("This image can't be read: {name}"));
            return Ok(vec![strong(format!("[This image can't be read: {name}]"))]);
        };
        let fits: &[&str] = match target {
            Target::Latex => &["png", "jpg", "pdf"],
            Target::Docx => &["png", "jpg", "gif"],
            Target::Html => &["png", "jpg", "gif", "webp", "avif", "bmp", "svg"],
        };
        self.images += 1;
        let file = self.tmp.join(format!("image-{}.{kind}", self.images));
        fs::write(&file, &data).map_err(|e| e.to_string())?;
        let (file, kind, data) = if fits.contains(&kind) {
            (file, kind, data)
        } else {
            let to = if kind == "svg" && target == Target::Latex { "pdf" } else { "png" };
            let made = self.tmp.join(format!("image-{}-made.{to}", self.images));
            let (names, package, id): (&[&str], _, _) = match kind {
                "svg" => (&["rsvg-convert"], "librsvg", ""),
                "pdf" => (&["pdftocairo"], "poppler", "oschwartz10612.Poppler"),
                // Windows has a convert.exe of its own, for disks.
                _ if cfg!(windows) => (&["magick"], "imagemagick", "ImageMagick.ImageMagick"),
                _ => (&["magick", "convert"], "imagemagick", ""),
            };
            let Some(program) = desktop_app::find(names) else {
                self.notes.insert(if cfg!(windows) && id.is_empty() {
                    format!("Some images need the program {}, which comes with {package}.", names[0])
                } else {
                    format!("Some images need another program. Install it with: {}", os::install(package, id))
                });
                return Ok(vec![strong(format!("[This image needs {package}: {name}]"))]);
            };
            let mut cmd = os::command(program);
            match kind {
                "svg" => cmd.args(["-f", to, "-z", if to == "png" { "2" } else { "1" }, "-o"]).arg(&made).arg(&file),
                "pdf" => cmd.args(["-png", "-singlefile", "-r", "192"]).arg(&file).arg(made.with_extension("")),
                _ => cmd.arg(format!("{kind}:{}[0]", os::path_text(&file))).arg(format!("png:{}", os::path_text(&made))),
            };
            let done = self.run(&mut cmd, 60);
            if done.as_ref().is_err_and(|e| e == tool::STOPPED) {
                return Err(tool::STOPPED.into());
            }
            let Some(data) = fs::read(&made).ok().filter(|d| done.is_ok() && !d.is_empty()) else {
                self.notes.insert(format!("This image can't be read: {name}"));
                return Ok(vec![strong(format!("[This image can't be read: {name}]"))]);
            };
            // Both are made at twice the usual size, to look sharp.
            if let (Json::Arr(a), Some(width), true) = (&mut attr, data.get(16..20), to == "png" && kind != "webp") {
                if let Some(Json::Arr(size)) = a.get_mut(2).filter(|s| s.as_arr().is_some_and(|s| s.is_empty())) {
                    let width = u32::from_be_bytes([width[0], width[1], width[2], width[3]]);
                    size.push(vec!["width".to_string(), format!("{:.2}in", width as f64 / 192.0)].into());
                }
            }
            (made, to, data)
        };
        let url = if target == Target::Latex {
            file.file_name().unwrap_or_default().to_string_lossy().into_owned()
        } else {
            let mime = match kind {
                "jpg" => "jpeg",
                "svg" => "svg+xml",
                k => k,
            };
            format!("data:image/{mime};base64,{}", files::base64(&data))
        };
        Ok(vec![el("Image", vec![attr, alt, vec![url, String::new()].into()])])
    }

    // ---------- Writing ----------

    fn write(&mut self, mut doc: Json, target: Target, stem: &str) -> Result<PathBuf, String> {
        let mut args: Vec<String> = vec![];
        let Json::Obj(meta) = field(&mut doc, "meta") else { return Err("The front matter can't be read.".into()) };
        let on = |m: &BTreeMap<String, Json>, k: &str| m.get(k).is_some_and(|v| v.get("c").as_bool() == Some(true));
        if on(meta, "toc") {
            args.push("--toc".into());
        }
        if on(meta, "numbersections") || on(meta, "number-sections") {
            args.push("--number-sections".into());
        }
        // Pandoc would open these itself, so they are checked and read here.
        let named = |v: Json| match v.get("c") {
            Json::Arr(list) if kind(&v) == "MetaList" => list.iter().map(plain).collect(),
            _ => vec![plain(&v)],
        };
        let sources: Vec<String> = meta.remove("bibliography").map(named).unwrap_or_default();
        let style: Vec<String> = meta.remove("csl").map(named).unwrap_or_default();
        meta.remove("citation-abbreviations");
        if target != Target::Latex {
            meta.retain(|k, _| META.contains(&k.as_str()));
        } else {
            for (k, v) in [("papersize", "a4"), ("geometry", "margin=2.5cm")] {
                meta.entry(k.into()).or_insert_with(|| el("MetaString", v));
            }
            meta.entry("colorlinks".into()).or_insert_with(|| el("MetaBool", true));
        }
        if !meta.contains_key("title") {
            meta.insert("pagetitle".into(), el("MetaString", stem));
        }
        args.extend(self.bibliography(&sources, &style)?);
        self.settle(&mut doc, target)?;

        let Json::Obj(top) = &mut doc else { unreachable!() };
        top.insert("pandoc-api-version".into(), vec![1, 23].into());
        fs::write(self.tmp.join("doc.json"), doc.to_string()).map_err(|e| e.to_string())?;
        let (format, file) = match target {
            Target::Latex => ("latex", "doc.tex"),
            Target::Docx => ("docx", "doc.docx"),
            Target::Html => ("html5", "doc.html"),
        };
        // Not in the sandbox: distributions keep Pandoc's own templates in files, which it couldn't
        // read then. Nothing in the document names a file any more.
        let mut cmd = self.pandoc();
        cmd.args(["-f", "json", "-t", format, "--standalone", "--mathml", "--highlight-style=tango", "--eol=lf", "-o", file]).args(&args).arg("doc.json");
        self.run(&mut cmd, 120).map_err(|e| if e == tool::STOPPED { e } else { format!("Pandoc couldn't write this document. {e}") })?;
        Ok(self.tmp.join(file))
    }

    /// Pandoc's options for the citations. The files are read in the sandbox first,
    /// because a field in them could name another file.
    fn bibliography(&mut self, sources: &[String], style: &[String]) -> Result<Vec<String>, String> {
        let mut args = vec![];
        for (i, name) in sources.iter().enumerate() {
            let Some(path) = self.own_file(name) else { continue };
            let format = match path.extension().and_then(|e| e.to_str()) {
                Some("json") => "csljson",
                Some("yaml" | "yml") => "cslyaml",
                Some("ris") => "ris",
                _ => "biblatex",
            };
            fs::copy(&path, self.tmp.join("bibliography")).map_err(|e| format!("{name}: {e}"))?;
            let json = self.run(self.pandoc().args(["--sandbox", "-f", format, "-t", "csljson", "bibliography"]), 60);
            let json = json.map_err(|e| if e == tool::STOPPED { e } else { format!("{name} can't be read. {e}") })?;
            fs::write(self.tmp.join(format!("bibliography-{i}.json")), json).map_err(|e| e.to_string())?;
            args.push(format!("--bibliography=bibliography-{i}.json"));
        }
        if args.is_empty() {
            return Ok(args);
        }
        if let Some(path) = style.first().and_then(|name| self.own_file(name)) {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", os::path_text(&path)))?;
            if is_pointer(&text) {
                self.notes.insert("The citation style only points to another one on the web, so the usual style was used.".into());
            } else {
                fs::write(self.tmp.join("style.csl"), text).map_err(|e| e.to_string())?;
                args.push("--csl=style.csl".into());
            }
        }
        args.insert(0, "--citeproc".into());
        Ok(args)
    }

    /// A file that the front matter names, if it may be read.
    fn own_file(&mut self, name: &str) -> Option<PathBuf> {
        let path = beside(&self.dir, name).and_then(|p| os::canonicalize(p).ok()).filter(|p| p.is_file() && (self.trusted || p.starts_with(&self.base)));
        if path.is_none() {
            self.notes.insert(format!("{name}, named at the top of the document, can't be used."));
        }
        path
    }

    // ---------- PDF ----------

    fn pdf(&mut self, mut doc: Json, stem: &str) -> Result<PathBuf, String> {
        let latex = latex::program("xelatex");
        let why = if !self.trusted {
            "LibreOffice made this PDF, because LaTeX only runs in folders you trust.".to_string()
        } else if let Some(xelatex) = latex {
            let before = self.notes.clone();
            match self.latex(doc.clone(), &xelatex, stem) {
                Ok(pdf) => return Ok(pdf),
                Err(e) if e == tool::STOPPED => return Err(e),
                Err(e) => {
                    self.notes = before;
                    format!("LibreOffice made this PDF. {e}")
                }
            }
        } else {
            format!("LibreOffice made this PDF. For LaTeX's typesetting: {NEED_LATEX}")
        };
        // Word fills in the table of contents when it opens the file, but LibreOffice leaves it empty.
        if let Json::Obj(meta) = field(&mut doc, "meta") {
            meta.remove("toc");
        }
        let docx = self.write(doc, Target::Docx, stem)?;
        let pdf = office::to_pdf(&docx, &self.tmp.join("pdf"), JOB).map_err(|e| {
            if e.contains("is not installed") {
                let why = why.replace("LibreOffice made this PDF. ", "").replace("LibreOffice made this PDF, because ", "");
                format!("{why}\nLibreOffice can make PDFs too: {}", os::install("libreoffice-fresh", "TheDocumentFoundation.LibreOffice"))
            } else {
                e
            }
        })?;
        self.notes.insert(why);
        Ok(pdf)
    }

    fn latex(&mut self, doc: Json, xelatex: &Path, stem: &str) -> Result<PathBuf, String> {
        let tex = self.write(doc, Target::Latex, stem)?;
        let text = fs::read_to_string(&tex).map_err(|e| e.to_string())?;
        if text.chars().any(fonts::needs_shaping) && office::soffice().is_some() {
            return Err("LaTeX needs a set-up of its own for one of the scripts in this text.".into());
        }
        let (head, body) = text.split_once("\\begin{document}").ok_or("Pandoc wrote no LaTeX document.")?;
        let fonts = if head.contains("\\setmainfont") { String::new() } else { self.fallback_fonts(&text)? };
        let head = head.replace("\\usepackage{soul}", UNDERLINE);
        fs::write(&tex, format!("{head}{HEADER}{fonts}\\begin{{document}}{body}")).map_err(|e| e.to_string())?;

        let pdf = tex.with_extension("pdf");
        let mut log = String::new();
        for _ in 0..4 {
            let mut cmd = latex::command(xelatex);
            let between = if cfg!(windows) { ';' } else { ':' };
            cmd.args(["-interaction=nonstopmode", "-no-shell-escape"]).args(latex::long_lines(xelatex)).arg("doc.tex")
                // Files that raw LaTeX in the document asks for are beside the document.
                .env("TEXINPUTS", format!(".{between}{}{between}", os::path_text(&self.dir)))
                .env("max_print_line", "10000");
            let done = self.run(&mut cmd, 180);
            log = fs::read(tex.with_extension("log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            if !pdf.is_file() {
                let e = done.err().unwrap_or_default();
                return Err(match log.lines().find_map(|l| l.strip_prefix("! ")) {
                    _ if e == tool::STOPPED => e,
                    _ if e.contains("format file") => format!("For LaTeX's typesetting: {NEED_LATEX}"),
                    Some(l) => format!("LaTeX stopped with: {l}"),
                    None => format!("LaTeX failed: {}", e.lines().last().unwrap_or("no PDF was made")),
                });
            }
            if done.as_ref().is_err_and(|e| e == tool::STOPPED) {
                return Err(tool::STOPPED.into());
            }
            if !log.contains("Rerun") && !log.contains("rerun LaTeX") && !log.contains("No file doc.toc") {
                break;
            }
        }
        if let Some(l) = log.lines().find_map(|l| l.strip_prefix("! ")) {
            self.notes.insert(format!("LaTeX reported a problem, so check the PDF: {l}"));
        }
        // "Missing character: There is no 🚀 (U+1F680) in font …"
        let missing = log.lines().filter_map(|l| l.strip_prefix("Missing character: There is no ")?.chars().next());
        let missing: BTreeSet<char> = missing.filter(|c| !fonts::invisible(*c)).collect();
        if !missing.is_empty() {
            let list: String = missing.iter().take(20).map(|c| format!(" {c}")).collect();
            self.notes.insert(format!("No installed font that LaTeX can use has:{list}. {}", if cfg!(windows) {
                "Google's Noto fonts have many symbols."
            } else {
                "The noto-fonts and ttf-dejavu packages have many symbols."
            }));
        }
        Ok(pdf)
    }
}

/// Pandoc strikes text out with the soul package, which stumbles over some scripts. Neither it nor ulem is in every LaTeX.
const UNDERLINE: &str = r"\newcommand\dewimst[1]{\textcolor{gray}{#1}}\newcommand\dewimul[1]{\underline{#1}}
\IfFileExists{ulem.sty}{\usepackage[normalem]{ulem}\let\st\sout\let\ul\uline}
{\IfFileExists{soul.sty}{\usepackage{soul}}{\let\st\dewimst\let\ul\dewimul}}";

/// After Pandoc's own set-up: long lines of code wrap, and images stay where they are.
const HEADER: &str = r"\IfFileExists{fvextra.sty}{\usepackage{fvextra}
\DefineVerbatimEnvironment{Highlighting}{Verbatim}{breaklines,breakanywhere,commandchars=\\\{\}}
\DefineVerbatimEnvironment{verbatim}{Verbatim}{breaklines,breakanywhere}}{}
\IfFileExists{float.sty}{\usepackage{float}\floatplacement{figure}{H}}{}
";

fn field<'a>(v: &'a mut Json, key: &str) -> &'a mut Json {
    match v {
        Json::Obj(m) => m.entry(key.to_owned()).or_insert(Json::Null),
        _ => v,
    }
}

/// Takes the prefix that Pandoc gave to ids, and to links to them, off again.
fn unscope(v: &mut Json, prefix: &str) {
    match v {
        Json::Str(s) => {
            if let Some(id) = s.strip_prefix(prefix) {
                *s = id.to_owned();
            } else if let Some(id) = s.strip_prefix('#').and_then(|s| s.strip_prefix(prefix)) {
                *s = format!("#{id}");
            }
        }
        Json::Arr(a) => a.iter_mut().for_each(|x| unscope(x, prefix)),
        Json::Obj(m) => m.values_mut().for_each(|x| unscope(x, prefix)),
        _ => {}
    }
}

fn table(columns: &[String], rows: &[Vec<String>], right: impl Fn(usize) -> bool) -> Json {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0).max(columns.len());
    let align = |i| obj! { "t" => if right(i) { "AlignRight" } else { "AlignLeft" } };
    let row = |cells: &[String]| {
        let cell = |i: usize| {
            let text = cells.get(i).map(|c| el("Plain", vec![el("Str", c.clone())]));
            Json::Arr(vec![no_attr(), obj! { "t" => "AlignDefault" }, 1.into(), 1.into(), Json::Arr(text.into_iter().collect())])
        };
        Json::Arr(vec![no_attr(), Json::Arr((0..width).map(cell).collect())])
    };
    let head = if columns.is_empty() { vec![] } else { vec![row(columns)] };
    let body = vec![no_attr(), 0.into(), Json::Arr(vec![]), Json::Arr(rows.iter().map(|r| row(r)).collect())];
    let specs = (0..width).map(|i| Json::Arr(vec![align(i), obj! { "t" => "ColWidthDefault" }]));
    el("Table", vec![
        no_attr(),
        Json::Arr(vec![Json::Null, Json::Arr(vec![])]),
        Json::Arr(specs.collect()),
        Json::Arr(vec![no_attr(), Json::Arr(head)]),
        Json::Arr(vec![Json::Arr(body)]),
        Json::Arr(vec![no_attr(), Json::Arr(vec![])]),
    ])
}

#[cfg(test)]
mod tests;
