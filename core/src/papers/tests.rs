//! Against a stand-in with answers as the services document them. The services
//! themselves are asked in tests/papers_online.rs.

use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{Mutex, Once},
};

static ASKED: Mutex<Vec<String>> = Mutex::new(vec![]);

fn stand_in() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        std::env::set_var("DEWIM_TEST_PAPERS", format!("http://{}", server.local_addr().unwrap()));
        thread::spawn(move || {
            for mut s in server.incoming().flatten() {
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut head = String::new();
                    while r.read_line(&mut head).is_ok_and(|n| n > 2) {}
                    let (status, more, body) = answer(head.split(' ').nth(1).unwrap());
                    ASKED.lock().unwrap().push(head);
                    let _ = write!(s, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n{more}Connection: close\r\n\r\n{body}", body.len());
                });
            }
        });
    });
}

fn answer(path: &str) -> (u16, &'static str, &'static str) {
    let redirect = |to| (302, to, "<html>Handle Redirect</html>");
    match path {
        p if p.contains("nothingatall") && p.contains("crossref") => (503, "", "down"),
        p if p.contains("nothingatall") => (429, "", ""),
        p if p.contains("onlyarxiv") && p.contains("crossref") => (500, "", ""),
        "/api.crossref.org/works/10.1038%2Fnature14539" => (200, "", include_str!("../../tests/papers/crossref-work.json")),
        p if p.starts_with("/api.crossref.org/works?") => (200, "", include_str!("../../tests/papers/crossref-works.json")),
        p if p.starts_with("/api.crossref.org/works/") => (404, "", "Resource not found."),
        p if p.starts_with("/export.arxiv.org/api/query?") => (200, "", include_str!("../../tests/papers/arxiv.xml")),
        "/doi.org/10.5281/zenodo.3509134" => redirect("Location: https://data.crosscite.org/10.5281%2Fzenodo.3509134\r\n"),
        "/data.crosscite.org/10.5281%2Fzenodo.3509134" => (200, "", include_str!("../../tests/papers/datacite.bib")),
        "/doi.org/10.5281/evil" => redirect("Location: https://evil.example/x\r\n"),
        "/doi.org/10.5281/circle" => redirect("Location: https://doi.org/10.5281/circle\r\n"),
        _ => (404, "", "<html>DOI Not Found</html>"),
    }
}

fn find(query: &str) -> Result<Json, String> {
    // One search ends the one before it, so tests take turns.
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    stand_in();
    search(query)
}

fn list(found: &Json) -> Vec<String> {
    let line = |p: &Json| ["title", "authors", "year", "source"].map(|k| p.get(k).as_str().unwrap().to_owned()).join(" | ");
    found.get("papers").as_arr().unwrap().iter().map(line).collect()
}

fn bib(paper: &Json) -> String {
    let fields = paper.get("fields").as_arr().unwrap().iter().map(|f| {
        let f = f.as_arr().unwrap();
        format!("{}={}", f[0].as_str().unwrap(), f[1].as_str().unwrap())
    });
    format!("@{} {}", paper.get("kind").as_str().unwrap(), fields.collect::<Vec<_>>().join("; "))
}

#[test]
fn searches_by_words() {
    let found = find("deep \"learning\" & more").unwrap();
    assert_eq!(list(&found), [
        "Deep learning | LeCun, Bengio, Hinton | 2015 | Crossref",
        "Attention Is All You Need | Vaswani, Kaiser | 2017 | arXiv",
        "Deep Residual Learning for Image Recognition | He, Zhang | 2016 | Crossref",
        "R&D of CO2 capture in E. coli: 50% better: A DNA study | Müller, The CO2 & Climate Group | 2020 | Crossref",
        "Deep Learning | Bach |  | Crossref",
    ]);
    let papers = found.get("papers").as_arr().unwrap();
    assert_eq!(bib(&papers[0]), "@article title=Deep learning; author=LeCun, Yann and Bengio, Yoshua and Hinton, Geoffrey; journal=Nature; volume=521; \
        number=7553; pages=436--444; year=2015; doi=10.1038/nature14539");
    assert_eq!(bib(&papers[1]), "@misc title=Attention Is All You Need; author=Ashish Vaswani and {\\L}ukasz Kaiser; year=2017; eprint=1706.03762; \
        archiveprefix=arXiv; primaryclass=cs.CL");
    assert_eq!(bib(&papers[3]), "@article title={R\\&D} of {CO$_{2}$} capture in {E}. coli: 50\\% better: A {DNA} study; \
        author=M{\\\"{u}}ller, Jr., Jos{\\'{e}} and {The CO2 \\& Climate Group}; journal=Science \\& Society; pages=e1234; year=2020; doi=10.1002/abc.1_2");
    // Nothing but the search goes out.
    let asked = ASKED.lock().unwrap().iter().find(|a| a.contains("crossref.org/works?") && a.contains("bibliographic=deep")).unwrap().to_lowercase();
    assert!(asked.contains("user-agent: dewim\r\n") && asked.contains("query.bibliographic=deep%20%22learning%22%20%26%20more"), "{asked}");
    assert_eq!(asked.lines().filter(|l| l.contains(": ")).count(), 3, "{asked}");
}

#[test]
fn finds_by_doi_and_number() {
    for q in ["10.1038/nature14539", "https://doi.org/10.1038/nature14539", "doi:10.1038/nature14539."] {
        assert_eq!(list(&find(q).unwrap()), ["Deep learning | LeCun, Bengio, Hinton | 2015 | Crossref"]);
    }
    let found = find("10.5281/zenodo.3509134").unwrap();
    assert_eq!(bib(&found.get("papers").as_arr().unwrap()[0]), "@misc title=pandas-dev/pandas: Pandas \\& {PyData}; \
        author={The pandas development team} and M{\\\"{u}}ller, Ann; year=2024; publisher=Zenodo; doi=10.5281/ZENODO.3509134; url=https://zenodo.org/record/3509134");
    assert!(find("arXiv:1706.03762v7").unwrap().to_string().contains("1706.03762"));
    assert_eq!(find("10.1234/unknown").unwrap().get("note").as_str(), Some("There is no paper with this DOI."));
    assert!(find("10.5281/evil").unwrap_err().contains("another address"));
    assert!(find("10.5281/circle").unwrap_err().contains("circle"));
}

#[test]
fn says_what_went_wrong() {
    assert_eq!(find("nothingatall").unwrap_err(), "api.crossref.org answered with error 503.");
    let half = find("onlyarxiv").unwrap();
    assert_eq!((half.get("papers").as_arr().unwrap().len(), half.get("note").as_str()), (2, Some("api.crossref.org answered with error 500.")));
    assert!(find(" ,. ").unwrap().get("papers").as_arr().unwrap().is_empty());
}

#[test]
fn knows_dois_and_numbers() {
    for (q, doi) in [
        ("see 10.1000/xyz123, page 3", Some("10.1000/xyz123")), ("(10.1016/S0140-6736(20)30183-5)", Some("10.1016/S0140-6736(20)30183-5")),
        ("https://doi.org/10.1002/abc", Some("10.1002/abc")), ("version 10.5 / 3", None), ("10.12/x", None), ("10.1000/", None), ("é10.1000/é", None),
    ] {
        assert_eq!(doi_in(q).as_deref(), doi, "{q}");
    }
    for (q, id) in [
        ("1706.03762", Some("1706.03762")), ("https://arxiv.org/pdf/1706.03762v7.pdf", Some("1706.03762")), ("arXiv:2101.00001 [cs.LG]", Some("2101.00001")),
        ("math.GT/0309136v2", Some("math.GT/0309136")), ("hep-th/9901001", Some("hep-th/9901001")), ("arxiv transformers", None), ("3.14159", None), ("10.1000/1234567", None), ("vé", None),
    ] {
        assert_eq!(arxiv_in(q).as_deref(), id, "{q}");
    }
    assert_eq!(from_markup("p < 0.05 &amp;amp; <i>x</i> &#233; &nope; <sub>"), "p < 0.05 & x é &nope;");
}

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dewim papers {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (f, body) in files {
        fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        fs::write(dir.join(f), body).unwrap();
    }
    fs::canonicalize(dir).unwrap()
}

fn sample(title: &str, doi: &str) -> Json {
    paper(&entry("article", vec![("title", title.into()), ("author", "M{\\\"{u}}ller, Jo".into()), ("year", "2020".into()), ("doi", doi.into())]), "")
}

#[test]
fn adds_once_and_keeps_the_file() {
    let d = project("add", &[("a.bib", "@article{old,\r\n title={On {DNA} and Gr{\\\"o}bner}, author={Jo M{\\\"u}ller}, doi={https://doi.org/10.1000/ABC}}"), ("b.bib", "@misc{other, title={Else}, author={Jo Müller}}"), ("new.bib", "")]);
    fs::write(d.join("latin1.bib"), b"% caf\xe9\n").unwrap();
    let add = |file: &str, p: Json, more: Json| {
        let mut a = obj! { "paper" => p, "bibs" => vec![text(&d.join(file)), text(&d.join("b.bib"))] };
        if let (Json::Obj(a), Json::Obj(more)) = (&mut a, more) {
            a.extend(more);
        }
        handle("add", &a)
    };
    let key = |r: &Json| r.get("key").as_str().unwrap().to_owned();
    // The same DOI, the same title, and one that another file of the document has.
    for p in [sample("X", "10.1000/abc"), sample("On DNA and Gröbner", ""), sample("Else", "")] {
        assert!(add("a.bib", p, obj! {}).unwrap().get("added").is_null());
    }
    let r = add("a.bib", sample("Fresh {W}ords", "10.1000/x_y"), obj! {}).unwrap();
    assert_eq!(key(&r), "muller2020fresh");
    let after = fs::read_to_string(d.join("a.bib")).unwrap();
    assert!(after.contains("ABC}}\r\n\r\n@article{muller2020fresh,\r\n  title  = {Fresh {W}ords},\r\n") && !after.replace("\r\n", "").contains('\n'), "{after}");
    assert_eq!(key(&add("a.bib", sample("Fresh air", ""), obj! {}).unwrap()), "muller2020fresha");
    // Unsaved text is neither lost nor written.
    let open = obj! { "open" => obj! { text(&d.join("a.bib")) => "@misc{muller2020one, title={y}}" }, "edit" => true };
    let r = add("a.bib", sample("One more", ""), open).unwrap();
    assert_eq!((key(&r).as_str(), r.get("added").as_str().unwrap().starts_with("\n\n@article{muller2020onea,")), ("muller2020onea", true));
    assert!(!fs::read_to_string(d.join("a.bib")).unwrap().contains("onea"));
    add("latin1.bib", sample("Z", ""), obj! {}).unwrap();
    assert!(fs::read(d.join("latin1.bib")).unwrap().starts_with(b"% caf\xe9\n\n@article"));
    assert!(add("none.bib", sample("Z", ""), obj! {}).unwrap_err().contains("doesn't exist"));
    add("none.bib", sample("Z", ""), obj! { "create" => true }).unwrap();
    assert!(add("notes.txt", sample("Z", ""), obj! { "create" => true }).unwrap_err().contains(".bib"));
    // Many at once.
    let all: Vec<_> = (0..8).map(|n| {
        let a = obj! { "paper" => sample(&format!("Paper {n}"), ""), "bibs" => vec![text(&d.join("new.bib"))] };
        thread::spawn(move || handle("add", &a).unwrap())
    }).collect();
    let keys: std::collections::BTreeSet<_> = all.into_iter().map(|t| key(&t.join().unwrap())).collect();
    assert_eq!((keys.len(), bibtex::parse(&fs::read_to_string(d.join("new.bib")).unwrap()).len()), (8, 8));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn finds_the_files_of_a_document() {
    let d = project("files", &[
        ("main.tex", "\\documentclass{article}\n\\input{setup}\n\\begin{document}\n\\include{parts/one}\n% \\bibliography{no}\n\\bibliographystyle{plain}\n\\end{document}\n"),
        ("setup.tex", "\\addbibresource[location=local]{lib/my refs.bib}\n\\bibliography{second,third.bib}"), ("parts/one.tex", "x"), ("third.bib", ""),
        ("plain.tex", "\\documentclass{article}\n\\begin{document}\nx\n\\end{document}\n"),
        ("latex.tex", "\\documentclass{article}\n\\usepackage{biblatex}\n\\begin{document}\nx\n\\end{document}\n"),
        ("a.md", "---\ntitle: x\nbibliography:\n  - \"one.bib\"\n  - two.bib\n---\nbibliography: no.bib"), ("b.md", "---\ntitle: x\n---\n"), ("c.md", "# Hi\n"),
        ("d.md", "---\nbibliography: [x.bib, 'y.bib']\n---\n"),
    ]);
    let files = |name: &str, open: Json| {
        let r = bibliographies(&d.join(name), &open).unwrap();
        let bibs: Vec<_> = r.get("bibs").as_arr().unwrap().iter().map(|b| {
            let path = Path::new(b.get("path").as_str().unwrap()).strip_prefix(&d).unwrap().display().to_string();
            path + if b.get("exists").as_bool().unwrap() { "" } else { "?" }
        }).collect();
        let edits: Vec<_> = r.get("edits").as_arr().unwrap().iter().map(|e| format!("{}: {}", e.get("line"), e.get("text").as_str().unwrap())).collect();
        (bibs, edits)
    };
    assert_eq!(files("parts/one.tex", Json::Null), (vec!["third.bib".into(), "lib/my refs.bib?".into(), "second.bib?".into()], vec![]));
    assert_eq!(files("plain.tex", Json::Null), (vec!["references.bib?".into()], vec!["4: \\bibliographystyle{plain}\n\\bibliography{references}".into()]));
    assert_eq!(files("latex.tex", Json::Null).1, ["5: \\printbibliography", "3: \\addbibresource{references.bib}"]);
    assert_eq!(files("a.md", Json::Null).0, ["one.bib?", "two.bib?"]);
    assert_eq!(files("d.md", Json::Null).0, ["x.bib?", "y.bib?"]);
    assert_eq!(files("b.md", Json::Null).1, ["2: bibliography: references.bib"]);
    assert_eq!(files("c.md", Json::Null).1, ["1: ---\nbibliography: references.bib\n---\n"]);
    let open = obj! { text(&d.join("plain.tex")) => "\\documentclass{a}\n\\bibliography{typed}" };
    assert_eq!(files("plain.tex", open).0, ["typed.bib?"]);
    assert!(bibliographies(&d.join("setup.tex"), &obj! { text(&d.join("main.tex")) => "\\documentclass{x}" }).is_err());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn nothing_from_the_web_ends_an_entry_early() {
    let e = from_crossref(&Json::parse(r#"{"type": "book", "title": ["A } b { \\ c } }"], "author": [{"family": "X}, y=", "given": "{"}], "publisher": "P}\n@misc{evil,",
        "ISBN": ["1}2"], "DOI": "10.1000/a}{b}", "volume": "}"}"#).unwrap()).unwrap();
    let a = from_arxiv("<entry><id>http://arxiv.org/abs/1706.03762v1</id><title>A $\\mathbb{R$ b} \\} c</title><author><name>A } B</name></author><arxiv:doi>10.1/}</arxiv:doi>\
        <arxiv:primary_category term=\"cs}\"/></entry>").remove(0);
    let t = tidy(&bibtex::parse("@article{k, title = {A \\} b}, doi = {10.1/\\}x}, url = {http://x/\\{}, author = \"A \\} B\", year = 2020}").remove(0));
    for mut e in [e, a, t] {
        e.key = "k".into();
        let text = bibtex::write(&e);
        let all = bibtex::parse(&format!("{text}@misc{{after, x = {{1}}}}"));
        assert_eq!(all.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(), ["k", "after"], "{text}");
        assert_eq!(all[0].fields.len(), e.fields.len(), "{text}");
    }
}
