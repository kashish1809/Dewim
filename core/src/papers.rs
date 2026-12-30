//! Finds papers at Crossref and arXiv, and adds them to BibTeX files.
//!
//! `curl` talks to them, because the standard library has no TLS. It gets
//! nothing but the search words, and only ever goes to HOSTS.

use crate::{files, latex, tool, Json, Res};
use bibtex::{Entry, END, SUB, SUP};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
};

mod bibtex;

const JOB: &str = "papers";
/// The last four are where doi.org sends requests for BibTeX.
const HOSTS: &[&str] = &["api.crossref.org", "export.arxiv.org", "doi.org", "data.crosscite.org", "api.datacite.org", "data.datacite.org", "data.crossref.org"];
/// One change to a .bib file at a time.
static ADDING: Mutex<()> = Mutex::new(());

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "search" => search(a.str_arg("query")?),
        "cancel" => {
            tool::stop(JOB);
            Ok(Json::Null)
        }
        "files" => bibliographies(Path::new(a.str_arg("path")?), a.get("open")),
        "saved" => {
            let entries = paths(a).iter().flat_map(|p| bibtex::parse(&read(p, a.get("open")).unwrap_or_default())).collect::<Vec<_>>();
            Ok(entries.iter().map(|e| paper(e, "")).collect::<Vec<_>>().into())
        }
        "add" => add(a),
        _ => Err(format!("unknown command papers.{cmd}")),
    }
}

fn paths(a: &Json) -> Vec<PathBuf> {
    a.get("bibs").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).map(PathBuf::from).collect()
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// A file's text in the editor, if it is open there, or else on disk.
fn read(path: &Path, open: &Json) -> Option<String> {
    open.get(&text(path)).as_str().map(str::to_owned).or_else(|| Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned()))
}

// ---------- The web ----------

/// Where a host is. Debug builds can be sent to a stand-in, for tests.
fn address(host: &str) -> (String, &'static str) {
    #[cfg(debug_assertions)]
    if let Ok(base) = std::env::var("DEWIM_TEST_PAPERS") {
        return (format!("{base}/{host}"), "=http");
    }
    (format!("https://{host}"), "=https")
}

/// The status and the body. Follows redirects between HOSTS only.
fn get(host: &str, path: &str, accept: &str) -> Result<(u16, String), String> {
    let (mut host, mut path) = (host.to_owned(), path.to_owned());
    for _ in 0..5 {
        let (base, protocol) = address(&host);
        let mut curl = Command::new("curl");
        // -q: not the user's .curlrc, which could send more than the search.
        curl.args(["-q", "--silent", "--show-error", "--globoff", "--proto", protocol, "--connect-timeout", "8", "--max-time", "20"])
            .args(["--max-filesize", "10000000", "--user-agent", "Dewim", "--header", &format!("Accept: {accept}")])
            .args(["--write-out", "\n%{http_code} %{redirect_url}", "--url", &format!("{base}{path}")]);
        let out = tool::run(&mut curl, JOB, 25).map_err(|e| {
            if e.contains("is not installed") {
                "curl isn't installed. Install it with: sudo pacman -S --needed curl".into()
            } else if e == tool::STOPPED {
                e
            } else {
                let why = e.split_once(") ").map_or(e.as_str(), |(_, why)| why);
                format!("{host} can't be reached: {why}")
            }
        })?;
        let out = String::from_utf8_lossy(&out).into_owned();
        let (body, end) = out.rsplit_once('\n').unwrap_or(("", &out));
        let (status, to) = end.split_once(' ').unwrap_or((end, ""));
        let status: u16 = status.parse().unwrap_or(0);
        if !(300..400).contains(&status) {
            return Ok((status, body.to_owned()));
        }
        // An http address among HOSTS is asked over https.
        let to = to.split_once("://").map_or("", |(_, to)| to);
        let (next, rest) = to.split_at(to.find('/').unwrap_or(to.len()));
        if !HOSTS.contains(&next) {
            return Err(format!("{host} sent Dewim to another address, which it doesn't follow."));
        }
        (host, path) = (next.to_owned(), rest.to_owned());
    }
    Err(format!("{host} sends requests in a circle."))
}

/// The body of an answer that went well.
fn ask(host: &str, path: &str, accept: &str) -> Result<String, String> {
    match get(host, path, accept)? {
        (200, body) => Ok(body),
        (429, _) => Err(format!("{host} is asked too often just now. Try again in a minute.")),
        (status, _) => Err(format!("{host} answered with error {status}.")),
    }
}

fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The DOI in a DOI, an address or a citation.
fn doi_in(s: &str) -> Option<String> {
    let s = &s[s.match_indices("10.").map(|(i, _)| i).find(|&i| {
        let digits = s[i + 3..].bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
        (4..=12).contains(&digits) && s[i + 3 + digits..].starts_with('/') && !s[..i].ends_with(char::is_alphanumeric)
    })?..];
    let mut doi = s.split(|c: char| c.is_whitespace() || c == '"').next()?.trim_end_matches(['.', ',', ';', ']', '}', '>']);
    // A bracket may belong to it: 10.1016/S0140-6736(20)30183-5
    while doi.ends_with(')') && doi.matches(')').count() > doi.matches('(').count() {
        doi = &doi[..doi.len() - 1];
    }
    (doi.split_once('/')?.1 != "").then(|| doi.to_owned())
}

/// The number of an arXiv paper, without its version: 1706.03762 or math.GT/0309136.
fn arxiv_in(s: &str) -> Option<String> {
    let s = s.trim();
    let marked = s.to_ascii_lowercase().contains("arxiv");
    let id = s.rsplit_once("abs/").or_else(|| s.rsplit_once("pdf/")).map_or(s, |(_, id)| id);
    let id = if marked { id.rsplit_once(':').map_or(id, |(_, id)| id) } else { id }.trim();
    let id = id.split(['?', '#', ' ']).next()?.trim_end_matches(".pdf");
    let id = match id.rfind('v') {
        Some(v) if v > 0 && id[v + 1..].bytes().all(|b| b.is_ascii_digit()) && v + 1 < id.len() => &id[..v],
        _ => id,
    };
    let digits = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let new = id.split_once('.').is_some_and(|(a, b)| digits(a, 4..=4) && digits(b, 4..=5));
    let old = id.split_once('/').is_some_and(|(a, b)| {
        digits(b, 7..=7) && !a.is_empty() && a.starts_with(|c: char| c.is_ascii_lowercase()) && a.bytes().all(|b| b.is_ascii_alphabetic() || b"-.".contains(&b))
    });
    (new || old).then(|| id.to_owned())
}

/// {papers, note}: papers that fit words, a DOI, or an arXiv number.
fn search(query: &str) -> Res {
    tool::stop(JOB); // the search before this one
    let query = query.trim();
    let found = |papers: Vec<Entry>, source: &str, note: Option<String>| {
        obj! { "papers" => papers.iter().map(|e| paper(e, source)).collect::<Vec<_>>(), "note" => note }
    };
    if let Some(id) = arxiv_in(query).or_else(|| doi_in(query).and_then(|d| Some(d.to_ascii_lowercase().strip_prefix("10.48550/arxiv.")?.to_owned()))) {
        let papers = from_arxiv(&ask("export.arxiv.org", &format!("/api/query?id_list={}", escape(&id)), "application/atom+xml")?);
        return Ok(found(papers, "arXiv", None));
    }
    if let Some(doi) = doi_in(query) {
        let (status, body) = get("api.crossref.org", &format!("/works/{}", escape(&doi)), "application/json")?;
        if status == 200 {
            let work = Json::parse(&body).map_err(|_| "Crossref's answer can't be read.")?;
            return Ok(found(from_crossref(work.get("message")).into_iter().collect(), "Crossref", None));
        }
        // Others than Crossref give out DOIs too, for data sets and programs for example.
        let path = format!("/{}", doi.split('/').map(escape).collect::<Vec<_>>().join("/"));
        let (status, body) = get("doi.org", &path, "application/x-bibtex")?;
        let papers: Vec<Entry> = if status == 200 { bibtex::parse(&body).iter().map(tidy).collect() } else { vec![] };
        return Ok(found(papers, "doi.org", (status != 200).then(|| "There is no paper with this DOI.".into())));
    }
    let words: Vec<String> = query.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(escape).collect();
    if words.is_empty() {
        return Ok(found(vec![], "", None));
    }
    let arxiv = thread::spawn({
        let all = words.iter().map(|w| format!("all:{w}")).collect::<Vec<_>>().join("+AND+");
        move || ask("export.arxiv.org", &format!("/api/query?max_results=8&search_query={all}"), "application/atom+xml")
    });
    const FIELDS: &str = "DOI,title,subtitle,author,editor,issued,container-title,type,volume,issue,page,article-number,publisher,institution,ISBN";
    let crossref = ask("api.crossref.org", &format!("/works?rows=12&select={}&query.bibliographic={}", escape(FIELDS), escape(query)), "application/json");
    let arxiv = arxiv.join().unwrap_or_else(|_| Err("arXiv's answer can't be read.".into()));
    let note = match (&crossref, &arxiv) {
        (Err(e), _) if e == tool::STOPPED => return Err(e.clone()),
        (Err(e), Err(_)) => return Err(e.clone()),
        (Err(e), _) | (_, Err(e)) => Some(e.clone()),
        _ => None,
    };
    let works = crossref.ok().and_then(|b| Json::parse(&b).ok()).unwrap_or(Json::Null);
    let mut published = works.get("message").get("items").as_arr().unwrap_or(&[]).iter().filter_map(from_crossref);
    let mut preprints = arxiv.map(|x| from_arxiv(&x)).unwrap_or_default().into_iter();
    // Each has its best first, so take turns. A paper in both is wanted as it was published.
    let mut all: Vec<(Entry, &str)> = vec![];
    loop {
        let (a, b) = (published.next(), preprints.next());
        if a.is_none() && b.is_none() {
            break;
        }
        for (e, source) in a.map(|e| (e, "Crossref")).into_iter().chain(b.map(|e| (e, "arXiv"))) {
            match all.iter().position(|(o, _)| same(o, &e)) {
                Some(i) if all[i].1 == "arXiv" && source == "Crossref" => all[i] = (e, source),
                Some(_) => {}
                None => all.push((e, source)),
            }
        }
    }
    let same_title = |e: &Entry| bibtex::fold(&bibtex::decode(e.get("title"))) == bibtex::fold(query);
    all.sort_by_key(|(e, _)| !same_title(e));
    Ok(obj! { "papers" => all.iter().map(|(e, s)| paper(e, s)).collect::<Vec<_>>(), "note" => note })
}

/// What the interface shows of an entry, and the entry itself to give back to `add`.
fn paper(e: &Entry, source: &str) -> Json {
    let people = if e.get("author").is_empty() { e.get("editor") } else { e.get("author") };
    let names: Vec<String> = bibtex::names(people).iter().map(|n| bibtex::family(n)).collect();
    let authors = if names.len() > 4 { format!("{}, …", names[..3].join(", ")) } else { names.join(", ") };
    let venue = ["journal", "journaltitle", "booktitle", "publisher", "school", "institution", "howpublished"].iter().map(|f| e.get(f)).find(|v| !v.is_empty());
    let year = Some(e.get("year")).filter(|y| !y.is_empty()).unwrap_or(e.get("date").split('-').next().unwrap_or(""));
    obj! {
        "key" => e.key.clone(), "title" => bibtex::decode(e.get("title")).replace(['$', '_', '^'], ""), "authors" => authors, "year" => year,
        "venue" => bibtex::decode(venue.unwrap_or(if e.get("eprint").is_empty() { "" } else { "arXiv" })), "source" => source, "kind" => e.kind.clone(),
        "fields" => e.fields.iter().map(|(n, v)| Json::from(vec![n.as_str(), v.as_str()])).collect::<Vec<_>>(),
    }
}

/// Text from a record on the web: without tags, and with &amp; and the like put right.
fn from_markup(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('<') {
        out += before;
        // "p < 0.05" has no tag.
        let Some((tag, next)) = after.split_once('>').filter(|(t, _)| t.starts_with(|c: char| c == '/' || c.is_ascii_alphabetic())) else {
            out.push('<');
            rest = after;
            continue;
        };
        match tag.to_ascii_lowercase().as_str() {
            "sub" => out.push(SUB),
            "sup" => out.push(SUP),
            "/sub" | "/sup" => out.push(END),
            _ => {}
        }
        rest = next;
    }
    out += rest;
    // Some records were escaped twice.
    for _ in 0..2 {
        out = unescape(&out);
    }
    if out.matches([SUB, SUP]).count() != out.matches(END).count() {
        out = out.replace([SUB, SUP, END], "");
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once('&') {
        out += before;
        let found = after.split_once(';').filter(|(name, _)| name.len() < 9).and_then(|(name, next)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let n = name.strip_prefix('#')?;
                    char::from_u32(n.strip_prefix(['x', 'X']).map_or_else(|| n.parse().ok(), |h| u32::from_str_radix(h, 16).ok())?)?
                }
            };
            Some((c, next))
        });
        match found {
            Some((c, next)) => {
                out.push(c);
                rest = next;
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out + rest
}

fn entry(kind: &str, fields: Vec<(&str, String)>) -> Entry {
    let fields = fields.into_iter().filter(|(_, v)| !v.is_empty()).map(|(n, v)| (n.to_owned(), v)).collect();
    Entry { kind: kind.into(), key: String::new(), fields }
}

/// A record of Crossref: https://github.com/CrossRef/rest-api-doc
fn from_crossref(w: &Json) -> Option<Entry> {
    let first = |k: &str| from_markup(w.get(k).as_arr().and_then(|a| a.first()).and_then(Json::as_str).unwrap_or(""));
    let word = |k: &str| bibtex::encode(&from_markup(w.get(k).as_str().unwrap_or("")), false);
    let mut title = first("title");
    let subtitle = first("subtitle");
    if title.is_empty() {
        return None;
    }
    if !subtitle.is_empty() && !bibtex::fold(&title).contains(&bibtex::fold(&subtitle)) {
        title = format!("{title}: {subtitle}");
    }
    let people = |k: &str| {
        let names = w.get(k).as_arr().unwrap_or(&[]).iter().filter_map(|p| {
            let part = |k: &str| bibtex::encode(&from_markup(p.get(k).as_str().unwrap_or("")), false);
            let (family, given, suffix, group) = (part("family"), part("given"), part("suffix"), part("name"));
            Some(match (family.is_empty(), given.is_empty()) {
                (true, true) if group.is_empty() => return None,
                (true, true) => format!("{{{group}}}"),
                (true, false) => format!("{{{given}}}"),
                (false, true) => format!("{{{family}}}"),
                _ if suffix.is_empty() => format!("{family}, {given}"),
                _ => format!("{family}, {suffix}, {given}"),
            })
        });
        names.collect::<Vec<_>>().join(" and ")
    };
    let year = w.get("issued").get("date-parts").as_arr().and_then(|d| d.first()?.as_arr()?.first()?.as_i64());
    let year = year.map(|y| y.to_string()).unwrap_or_default();
    let pages = Some(word("page")).filter(|p| !p.is_empty()).unwrap_or_else(|| word("article-number")).replace("--", "-").replace('-', "--");
    let within = bibtex::encode(&first("container-title"), false);
    let institution = w.get("institution").as_arr().and_then(|a| a.first()).unwrap_or(w.get("institution"));
    let institution = Some(bibtex::encode(&from_markup(institution.get("name").as_str().unwrap_or("")), false)).filter(|i| !i.is_empty());
    let (publisher, doi) = (word("publisher"), w.get("DOI").as_str().unwrap_or("").to_owned());
    let mut fields = vec![("title", bibtex::title(&title, false)), ("author", people("author"))];
    let kind = match w.get("type").as_str().unwrap_or("") {
        "journal-article" => {
            fields.extend([("journal", within), ("volume", word("volume")), ("number", word("issue")), ("pages", pages)]);
            "article"
        }
        "proceedings-article" => {
            fields.extend([("booktitle", within), ("pages", pages), ("publisher", publisher)]);
            "inproceedings"
        }
        "book-chapter" | "book-section" | "book-part" | "reference-entry" => {
            fields.extend([("editor", people("editor")), ("booktitle", within), ("pages", pages), ("publisher", publisher)]);
            "incollection"
        }
        "book" | "monograph" | "edited-book" | "reference-book" => {
            fields.extend([("editor", people("editor")), ("publisher", publisher), ("isbn", first("ISBN"))]);
            "book"
        }
        "dissertation" => {
            fields.push(("school", institution.unwrap_or(publisher)));
            "phdthesis"
        }
        "report" => {
            fields.push(("institution", institution.unwrap_or(publisher)));
            "techreport"
        }
        _ => {
            fields.push(("howpublished", if within.is_empty() { institution.unwrap_or(publisher) } else { within }));
            "misc"
        }
    };
    fields.extend([("year", year), ("doi", doi)]);
    Some(entry(kind, fields))
}

/// The papers in arXiv's Atom feed: https://info.arxiv.org/help/api/user-manual.html
fn from_arxiv(feed: &str) -> Vec<Entry> {
    fn inside<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
        let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
        let mut rest = xml;
        std::iter::from_fn(move || loop {
            let after = &rest[rest.find(&open)? + open.len()..];
            rest = after;
            if after.starts_with(|c: char| c == '>' || c.is_whitespace()) {
                let (_, body) = after.split_once('>')?;
                let (body, next) = body.split_once(&close)?;
                rest = next;
                return Some(body);
            }
        })
    }
    let papers = inside(feed, "entry").filter_map(|e| {
        let one = |tag: &str| inside(e, tag).next().map(from_markup).unwrap_or_default();
        // A wrong number gives an entry called "Error".
        let id = arxiv_in(inside(e, "id").next()?).filter(|_| one("title") != "Error")?;
        let authors: Vec<String> = inside(e, "author").filter_map(|a| inside(a, "name").next()).map(|n| bibtex::encode(&from_markup(n), false)).collect();
        let class = e.split_once("<arxiv:primary_category").and_then(|(_, c)| c.split_once("term=\"")?.1.split('"').next()).unwrap_or("");
        Some(entry("misc", vec![
            ("title", bibtex::title(&one("title"), true)),
            ("author", authors.join(" and ")),
            ("year", one("published").chars().take(4).collect()),
            ("eprint", id),
            ("archiveprefix", "arXiv".into()),
            ("primaryclass", class.into()),
            ("doi", one("arxiv:doi")),
        ]))
    });
    papers.collect()
}

/// An entry that another service wrote, in the same form as our own.
fn tidy(e: &Entry) -> Entry {
    const KEEP: &[&str] = &["title", "author", "editor", "journal", "booktitle", "volume", "number", "pages", "year", "publisher", "school", "institution", "doi", "url", "isbn"];
    let fields = KEEP.iter().filter(|name| !e.get(name).is_empty()).map(|name| {
        let old = e.get(name);
        let new = match *name {
            "title" => bibtex::title(&from_markup(&bibtex::decode(old)), false),
            "doi" | "url" => old.replace("\\_", "_").replace("\\%", "%"),
            "author" | "editor" => {
                let name = |n: &String| {
                    let clean = bibtex::encode(&bibtex::decode(n), false);
                    if n.starts_with('{') && n.ends_with('}') && !n.contains(',') { format!("{{{clean}}}") } else { clean }
                };
                bibtex::names(old).iter().map(name).collect::<Vec<_>>().join(" and ")
            }
            _ => bibtex::encode(&from_markup(&bibtex::decode(old)), false),
        };
        (*name, new)
    });
    let kind = if e.kind == "phdthesis" || e.kind == "techreport" || !e.get("journal").is_empty() || !e.get("booktitle").is_empty() || e.kind == "book" { e.kind.as_str() } else { "misc" };
    entry(kind, fields.collect())
}

// ---------- The project's own files ----------

/// Whether two entries are the same paper: by DOI or arXiv number, or by title and first author.
fn same(a: &Entry, b: &Entry) -> bool {
    let doi = |e: &Entry| doi_in(&e.get("doi").replace("\\_", "_")).or_else(|| doi_in(e.get("url"))).map(|d| d.to_ascii_lowercase());
    if let (Some(x), Some(y)) = (doi(a), doi(b)) {
        if x == y {
            return true;
        }
    }
    let arxiv = |e: &Entry| arxiv_in(e.get("eprint")).or_else(|| doi(e)?.strip_prefix("10.48550/arxiv.").map(str::to_owned));
    if let (Some(x), Some(y)) = (arxiv(a), arxiv(b)) {
        return x == y;
    }
    let title = |e: &Entry| bibtex::fold(&bibtex::decode(e.get("title")));
    let author = |e: &Entry| bibtex::names(e.get("author")).first().map(|n| bibtex::fold(&bibtex::family(n))).unwrap_or_default();
    !title(a).is_empty() && title(a) == title(b) && author(a) == author(b)
}

/// {key, file, added}. `bibs` are the document's files, and the first takes the
/// new entry. `added` is null when one of them has the paper already.
/// With `edit`, the entry is only given back, for a file with unsaved changes.
fn add(a: &Json) -> Res {
    let _one = ADDING.lock().unwrap_or_else(|e| e.into_inner());
    let bibs = paths(a);
    let file = bibs.first().ok_or("missing argument 'bibs'")?;
    if file.extension().is_none_or(|e| !e.eq_ignore_ascii_case("bib")) {
        return Err(format!("Dewim can only add papers to .bib files, not to {}.", file.display()));
    }
    let open = a.get("open");
    let old = match read(file, open) {
        Some(old) => old,
        None if a.get("create").as_bool() == Some(true) => String::new(),
        None => return Err(format!("{} doesn't exist.", file.display())),
    };
    let p = a.get("paper");
    let mut new = Entry { kind: p.str_arg("kind")?.to_owned(), key: p.get("key").as_str().unwrap_or("").to_owned(), fields: vec![] };
    for f in p.get("fields").as_arr().unwrap_or(&[]) {
        if let Some([Json::Str(name), Json::Str(value)]) = f.as_arr() {
            new.fields.push((name.clone(), value.clone()));
        }
    }
    let mut known = bibtex::parse(&old);
    known.extend(bibs[1..].iter().flat_map(|b| bibtex::parse(&read(b, open).unwrap_or_default())));
    if let Some(there) = known.iter().find(|e| same(e, &new)) {
        return Ok(obj! { "key" => there.key.clone(), "file" => text(file), "added" => Json::Null });
    }
    new.key = bibtex::key(&new, |k| known.iter().any(|e| e.key.eq_ignore_ascii_case(k)));
    let gap = if old.is_empty() || old.ends_with("\n\n") { "" } else if old.ends_with('\n') { "\n" } else { "\n\n" };
    let mut added = format!("{gap}{}", bibtex::write(&new));
    if old.contains("\r\n") {
        added = added.replace('\n', "\r\n");
    }
    if a.get("edit").as_bool() != Some(true) {
        // In bytes, so that a file in another encoding keeps its letters.
        let mut data = if open.get(&text(file)).is_null() { fs::read(file).unwrap_or_default() } else { old.into_bytes() };
        data.extend(added.as_bytes());
        files::write_atomic(file, &data)?;
    }
    Ok(obj! { "key" => new.key, "file" => text(file), "added" => added })
}

/// {main, bibs, edits}: the .bib files of a document. Without any, `bibs` has
/// the one to make, and `edits` the lines that make the document use it.
fn bibliographies(path: &Path, open: &Json) -> Res {
    let tex = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("ltx"));
    let main = if tex { latex::find_root(path).unwrap_or_else(|_| path.to_path_buf()) } else { path.to_path_buf() };
    let dir = main.parent().unwrap_or(Path::new("/"));
    let mut names: Vec<String> = vec![];
    let mut edits = vec![];
    let new = "references";
    let mut edit = |line: usize, text: String| edits.push(obj! { "path" => self::text(&main), "line" => line, "text" => text });
    if tex {
        let sources = latex::sources(&main, open);
        let lines = || sources.iter().flat_map(|(_, s)| s.lines()).map(latex::code);
        for line in lines() {
            for (command, many) in [("\\bibliography", true), ("\\addbibresource", false), ("\\nobibliography", true)] {
                for (at, _) in line.match_indices(command) {
                    let rest = line[at + command.len()..].trim_start();
                    // \addbibresource[options]{file.bib}, but not \bibliographystyle
                    let rest = if rest.starts_with('[') { rest.split_once(']').map_or("", |(_, r)| r) } else { rest };
                    let Some(list) = rest.trim_start().strip_prefix('{').and_then(|r| r.split('}').next()) else { continue };
                    names.extend(list.split(',').map(|n| if many { format!("{}.bib", n.trim().trim_end_matches(".bib")) } else { n.trim().to_owned() }));
                }
            }
        }
        if names.is_empty() {
            let src = sources.first().map_or("", |(_, s)| s.as_str());
            let has = |what: &str| lines().any(|l| l.contains(what));
            let at = |what: &str| src.lines().position(|l| latex::code(l).contains(what)).map(|i| i + 1);
            let (Some(begin), Some(end)) = (at("\\begin{document}"), at("\\end{document}")) else {
                return Err("The main document has no \\begin{document} and \\end{document}, so there is no place for a bibliography.".into());
            };
            // The last first, so that the lines before it keep their numbers.
            if has("{biblatex}") {
                if !has("\\printbibliography") {
                    edit(end, "\\printbibliography".into());
                }
                edit(begin, format!("\\addbibresource{{{new}.bib}}"));
            } else {
                let style = if has("\\bibliographystyle") { "" } else { "\\bibliographystyle{plain}\n" };
                edit(end, format!("{style}\\bibliography{{{new}}}"));
            }
        }
    } else {
        let src = read(path, open).unwrap_or_default();
        let front: Vec<&str> = if src.lines().next().is_some_and(|l| l.trim_end() == "---") {
            src.lines().skip(1).take_while(|l| !matches!(l.trim_end(), "---" | "...")).collect()
        } else {
            vec![]
        };
        if let Some(at) = front.iter().position(|l| l.starts_with("bibliography:")) {
            let value = front[at]["bibliography:".len()..].trim();
            let below = front[at + 1..].iter().map_while(|l| l.trim_start().strip_prefix("- "));
            let list: Vec<&str> = if value.is_empty() { below.collect() } else { value.trim_matches(['[', ']']).split(',').collect() };
            names.extend(list.iter().map(|n| n.trim().trim_matches(['"', '\'']).to_owned()).filter(|n| !n.is_empty()));
        }
        if names.is_empty() {
            let line = format!("bibliography: {new}.bib");
            if front.is_empty() { edit(1, format!("---\n{line}\n---\n")) } else { edit(2, line) }
        }
    }
    let fresh = names.is_empty();
    if fresh {
        names.push(format!("{new}.bib"));
    }
    names.dedup();
    let mut bibs: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
    // New papers go to the first one that exists.
    bibs.sort_by_key(|b| !b.is_file());
    let bibs: Vec<Json> = bibs.iter().map(|b| obj! { "path" => text(b), "exists" => b.is_file() }).collect();
    Ok(obj! { "main" => text(&main), "bibs" => bibs, "edits" => edits })
}

#[cfg(test)]
mod tests;
