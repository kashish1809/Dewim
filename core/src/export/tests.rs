//! Real documents through the real programs, where these are installed.

use super::*;

/// For looking at a result by hand: DEWIM_EXPORT="file format trusted out" cargo test try_one -- --ignored
#[test]
#[ignore]
fn try_one() {
    let var = env::var("DEWIM_EXPORT").unwrap();
    let v: Vec<&str> = var.split(' ').collect();
    let text = fs::read_to_string(v[0]).unwrap();
    let t = std::time::Instant::now();
    let (data, notes) = make(Path::new(v[0]), &text, v[1], "out", v.get(4) != Some(&"nocode"), None, v[2] == "trusted").unwrap();
    println!("{:?} {notes:#?}", t.elapsed());
    fs::write(v[3], data).unwrap();
}

fn folder(name: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!("dewim export {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("doc")).unwrap();
    os::canonicalize(dir).unwrap()
}

fn has(program: &str) -> bool {
    desktop_app::find(&[program]).is_some()
}

fn export(file: &Path, text: &str, format: &str, trusted: bool) -> (Vec<u8>, Vec<String>) {
    make(file, text, format, "out", true, None, trusted).unwrap()
}

fn html(file: &Path, text: &str, trusted: bool) -> (String, Vec<String>) {
    let (data, notes) = export(file, text, "html", trusted);
    (String::from_utf8(data).unwrap(), notes)
}

/// The words of a Word file or a PDF.
fn words(data: &[u8], format: &str, dir: &Path) -> String {
    let file = dir.join(format!("made.{format}"));
    fs::write(&file, data).unwrap();
    let mut cmd = if format == "pdf" { os::command("pdftotext") } else { os::command("pandoc") };
    if format == "pdf" { cmd.arg(&file).arg("-") } else { cmd.args(["-s", "-t", "plain", "--wrap=none"]).arg(&file) };
    String::from_utf8_lossy(&cmd.output().unwrap().stdout).into_owned()
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

const REPORT: &str = "---\ntitle: 'A & B: 100%'\nbibliography: refs.bib\n---\n\r\nText **bold** H<sub>2</sub>O $x^2$ and [@key].\n- item\n\n\
    $$\\begin{align} a &= b \\end{align}$$\n\n| a_1 | n |\n|---|--:|\n| x | 5 |\n\n```python\nprint('日本 é ─ 🚀')  # note\n```\n\n\
    <table><tr><td>raw <b>cell</b></td></tr></table>\n\n![Pic](a%20b.png) ![](none.png)\n\n<details><summary>More</summary>\n\nInner *text*.\n\n</details>\n\n\
    Note[^1] Привет 日本語 😀 {{acc}} {{gone}} `{{acc}}`\n\n{{scores}}\n\n[^1]: Foot.";

fn report(name: &str) -> PathBuf {
    let d = folder(name);
    fs::write(d.join("doc/refs.bib"), "@article{key, title={On {DNA}}, author={M{\\\"u}ller, Jo}, year=2020, journal={J}}").unwrap();
    fs::write(d.join("doc/a b.png"), from_base64(PNG).unwrap()).unwrap();
    fs::create_dir_all(d.join("results")).unwrap();
    fs::write(d.join("results/dewim.json"), r#"{"acc": {"text": "93.0% & up"}, "scores": {"type": "table", "columns": ["model"], "rows": [["net_1"]]}}"#).unwrap();
    fs::write(d.join("results/values.tex"), "").unwrap();
    d.join("doc/my report.md")
}

#[test]
fn exports_a_report_to_every_format() {
    if !has("pandoc") {
        return;
    }
    let file = report("all");
    let dir = file.parent().unwrap().to_owned();
    let (page, notes) = html(&file, REPORT, true);
    assert_eq!(notes, ["Image not found: none.png", "There is no result called gone."]);
    for part in ["A &amp; B: 100%", "<sub>2</sub>", "Müller 2020", "<math", "data:image/png;base64,iVBOR", "raw <strong>cell</strong>", "Inner <em>text</em>",
        "Привет 日本語 😀 93.0% &amp; up", "[no result: gone]", "<code>{{acc}}</code>", "net_1</td>", "[Image not found: none.png]"] {
        assert!(page.contains(part), "{part} in {page}");
    }
    assert!(!page.contains("src=\"a") && !page.contains("<script"));
    let (docx, _) = export(&file, REPORT, "docx", false);
    let text = words(&docx, "docx", &dir);
    for part in ["A & B: 100%", "Müller 2020", "93.0% & up", "net_1", "raw cell", "Inner text", "日本 é ─ 🚀"] {
        assert!(text.contains(part), "{part} in {text}");
    }
    for trusted in [true, false] {
        if !has("soffice") || !has("pdftotext") || trusted && !has("xelatex") {
            continue;
        }
        let (pdf, notes) = export(&file, REPORT, "pdf", trusted);
        assert!(pdf.starts_with(b"%PDF"));
        assert_eq!(notes.iter().any(|n| n.starts_with("LibreOffice")), !trusted, "{notes:?}");
        let text = words(&pdf, "pdf", &dir);
        for part in ["A & B: 100%", "Müller 2020", "93.0% & up", "net_1", "raw cell", "Inner text", "Привет", "日本", "Foot."] {
            assert!(text.contains(part), "{trusted}: {part} in {text}");
        }
    }
    fs::remove_dir_all(dir.parent().unwrap()).unwrap();
}

#[test]
fn a_strange_document_reaches_nothing() {
    if !has("pandoc") {
        return;
    }
    let d = folder("strange");
    fs::write(d.join("secret.txt"), "TOPSECRET").unwrap();
    fs::write(d.join("secret.png"), from_base64(PNG).unwrap()).unwrap();
    let link = |to: &str| {
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.join("secret.png"), d.join(to)).unwrap();
        #[cfg(windows)] // where only some users may make links
        let _ = std::os::windows::fs::symlink_file(d.join("secret.png"), d.join(to));
    };
    link("doc/link.png");
    fs::create_dir(d.join("doc/results")).unwrap();
    link("doc/results/f.png");
    fs::write(d.join("doc/results/dewim.json"), r#"{"f": {"type": "figure", "files": ["f.png"]}}"#).unwrap();
    let secret = os::path_text(&d.join("secret.txt"));
    fs::write(d.join("doc/bad.bib"), format!("@article{{k, title={{\\input{{{secret}}} \\include{{{secret}}}}}, author={{A}}, year=2020}}")).unwrap();
    let text = format!("---\ntitle: x\nbibliography: bad.bib\ncsl: {secret}\ncss: {secret}\ntemplate: {secret}\ninclude-before: {secret}\nheader-includes: |\n  \\input{{{secret}}}\n---\n\n\
        \\input{{{secret}}} $\\input{{{secret}}}$ [@k] \\immediate\\write18{{touch {0}/ran}} $\\directlua{{os.execute('touch {0}/ran')}}$\n\n\
        ![a](../secret.png) ![b](link.png) ![c]({0}/secret.png) ![d](file://{secret}) ![e]({secret})\n\n\
        <iframe src=\"{secret}\"></iframe>\n\n<table><tr><td><iframe src=\"{secret}\"></iframe><script>alert(1)</script>cell</td></tr></table>\n\n<object data=\"{secret}\"></object>\n\n\
        {{{{f}}}} [click](javascript:alert(1)) [click](&#1;javascript:alert(1)) <a href=\"javascript:alert(2)\" onclick=\"alert(3)\">raw</a> [span]{{onclick=alert(4) style=\"background:url(http://x)\"}}\n\n\
        # Head {{onmouseover=alert(5)}}\n\n```{{=html}}\n<script>alert(6)</script>\n```\n\n```{{=openxml}}\n<w:p/>\n```\n\n```{{.include file=\"{secret}\"}}\n```\n", os::path_text(&d));
    let file = d.join("doc/x.md");
    let mut all = vec![];
    for format in ["html", "docx", "pdf"] {
        if format == "pdf" && !(has("soffice") && has("pdftotext")) {
            continue;
        }
        let (data, notes) = export(&file, &text, format, false);
        assert!(notes.iter().any(|n| n.contains("isn't trusted")), "{notes:?}");
        all.push(if format == "html" { String::from_utf8(data).unwrap() } else { words(&data, format, &d) });
    }
    for out in &all {
        assert!(out.contains("cell") && !out.contains("TOPSECRET"), "{out}");
    }
    let page = all[0].to_ascii_lowercase();
    for part in ["<script", "javascript:", "onclick", "onmouseover", "<iframe", "background:url", "data:image/png"] {
        assert!(!page.contains(part), "{part} in {page}");
    }
    assert!(!d.join("ran").exists());
    // Browsers skip control characters in an address.
    for url in ["javascript:x", " \u{1}javascript:x", "java\tscript:x", "java\nSCRIPT:x"] {
        assert_eq!(scheme(url).as_deref(), Some("javascript"), "{url:?}");
    }
    assert_eq!((scheme("my notes: a.md"), scheme("a/b:c")), (None, None));
    // In a trusted folder the same images are fine.
    assert!(html(&file, "![b](../secret.png)", true).0.contains("data:image/png"));
    #[cfg(windows)]
    {
        let native = os::path_text(&d.join("secret.png")).replace('/', "%5C");
        let (page, notes) = html(&file, &format!("![a]({}) ![b]({native})", os::path_text(&d.join("secret.png")).replace(' ', "%20")), true);
        assert_eq!(page.matches("data:image/png").count(), 2, "{page} {notes:?}");
        let (page, notes) = html(&file, "![a](%5C%5Chost%5Cshare%5Ca.png) ![b](\\\\\\\\host\\\\share\\\\a.png)", true);
        assert!(!page.contains("data:image/png") && !notes.is_empty(), "{page} {notes:?}");
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn exports_notebooks_with_their_output() {
    if !has("pandoc") {
        return;
    }
    let d = folder("notebook");
    let out = |data: Json| Json::Arr(vec![obj! { "output_type" => "display_data", "data" => data }]);
    let code = |source: &str, outputs: Json| obj! { "cell_type" => "code", "source" => source, "outputs" => outputs };
    let text = |s: &str| obj! { "cell_type" => "markdown", "source" => s };
    let nb = obj! { "metadata" => obj! {}, "cells" => vec![
        text("# One\n[to two](#two) $a_1$\n```\nnever closed"), text(""), text("# Two\n![p](attachment:p.png)"),
        code("secret_code = 1", Json::Arr(vec![obj! { "output_type" => "stream", "text" => vec!["\u{1b}[1mbold\u{1b}[0m\n", "1%\r99%\n"] }])),
        code("df", out(obj! { "text/html" => "<style>x</style><table><tr><td>A &lt; B</td></tr></table>", "text/plain" => "unused" })),
        code("chart", out(obj! { "text/html" => "<div id=c></div><script>draw()</script>", "text/plain" => "Chart()" })),
        code("fig", out(obj! { "image/png" => PNG, "text/plain" => "<Figure>" })),
        code("eq", out(obj! { "text/latex" => "$\\displaystyle z^2$", "text/plain" => "z**2" })),
        code("1/0", Json::Arr(vec![obj! { "output_type" => "error", "traceback" => vec!["\u{1b}[31mZeroDivisionError\u{1b}[0m"] }])),
    ] }.to_string();
    let nb = nb.replace("\"source\":\"# Two", &format!("\"attachments\":{{\"p.png\":{{\"image/png\":\"{PNG}\"}}}},\"source\":\"# Two"));
    let file = d.join("doc/n.ipynb");
    let (page, notes) = html(&file, &nb, false);
    assert!(notes.is_empty(), "{notes:?}");
    for part in ["href=\"#two\"", "id=\"two\"", "bold\n99%", "A &lt; B</td>", "Chart()", "<math", "ZeroDivisionError", "secret_code"] {
        assert!(page.contains(part), "{part} in {page}");
    }
    assert_eq!(page.matches("data:image/png").count(), 2);
    assert!(!page.contains("unused") && !page.contains("draw()") && !page.contains('\u{1b}'));
    let (data, _) = make(&file, &nb, "html", "out", false, None, false).unwrap();
    let page = String::from_utf8(data).unwrap();
    assert!(!page.contains("secret_code") && page.contains("99%"));
    assert!(make(&file, "{}", "html", "out", true, None, false).unwrap_err().contains("no cells"));
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn never_replaces_a_file_without_asking() {
    if !has("pandoc") {
        return;
    }
    let d = folder("replace");
    let (from, to) = (d.join("doc/-a.md"), d.join("doc/-a b.html"));
    let run = |to: &Path, overwrite: bool| {
        handle("run", &obj! { "path" => from.to_str(), "to" => to.to_str(), "text" => "# é", "format" => "html", "overwrite" => overwrite })
    };
    assert_eq!(run(&to, false).unwrap().get("path").as_str(), Some(&*os::path_text(&to)));
    fs::write(&to, "mine").unwrap();
    assert_eq!(run(&to, false).unwrap(), obj! { "exists" => true });
    assert_eq!(fs::read_to_string(&to).unwrap(), "mine");
    run(&to, true).unwrap();
    assert!(fs::read_to_string(&to).unwrap().contains("<h1 id=\"é\">é</h1>"));
    assert!(run(&d.join("doc/x.md"), true).unwrap_err().contains(".html"));
    assert!(run(&d.join("nope/x.html"), false).unwrap_err().contains("no folder"));
    assert!(run(Path::new("x.html"), false).is_err());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn empty_and_broken_input() {
    if !has("pandoc") {
        return;
    }
    let d = folder("empty");
    let file = d.join("doc/x.md");
    html(&file, "", false);
    export(&file, "", "docx", false);
    assert!(make(&file, "---\na: [\n---\nx", "html", "out", true, None, false).unwrap_err().contains("Pandoc couldn't read"));
    // Only a dewim.json makes {{x}} special.
    assert!(html(&file, "{{x}} {{y", false).0.contains("{{x}} {{y"));
    if has("xelatex") && has("soffice") {
        fs::write(d.join("doc/cut.png"), &from_base64(PNG).unwrap()[..40]).unwrap();
        let (pdf, notes) = export(&file, "![](cut.png) $\\nosuch{x}$ after", "pdf", true);
        assert!(words(&pdf, "pdf", &d).contains("after") && !notes.is_empty(), "{notes:?}");
    }
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn a_deep_document_cannot_take_the_app_down() {
    if !has("pandoc") {
        return;
    }
    let d = folder("deep");
    let file = d.join("doc/x.md");
    let (page, _) = html(&file, &format!("{}*x*{} <b>y</b>", "<b>".repeat(20000), "</b>".repeat(20000)), false);
    assert!(page.contains("<strong><strong>") && page.contains("<em>x</em>") && page.contains("<strong>y</strong>"));
    fs::remove_dir_all(d).unwrap();
}

/// Windows would sign in on that computer, and so tell it who the user is.
#[test]
fn other_computers_are_not_asked() {
    let here = env::temp_dir();
    assert_eq!(beside(&here, "a/b.png"), Some(here.join("a/b.png")));
    #[cfg(windows)]
    {
        for name in ["//host/share/a.png", r"\\host\share\a.png", r"\\?\UNC\host\share\a.png", r"\\.\pipe\a"] {
            assert_eq!(beside(&here, name), None, "{name}");
            assert_eq!(beside(Path::new("//other/share/doc"), name), None, "{name}");
        }
        assert!(beside(Path::new(r"\\HOST\share\doc"), "//host/share/a.png").is_some());
        assert!(beside(Path::new("//host/share/doc"), "../a.png").is_some());
        assert!(beside(&here, "D:/a.png").is_some() && beside(&here, r"\a.png").is_some());
    }
}

#[test]
fn small_helpers() {
    assert_eq!(scheme("javascript:x").as_deref(), Some("javascript"));
    assert_eq!((scheme("a/b:c"), scheme("img.png"), scheme("C:")), (None, None, Some("c".into())));
    assert_eq!(percent_decoded("a%20b%C3%A9%zz%"), "a bé%zz%");
    assert_eq!(html_attribute("<img alt='a \"b' data-src=x src = \"y&amp;z\">", "src").as_deref(), Some("y&z"));
    assert_eq!(html_attribute("<img SRC=x>", "src").as_deref(), Some("x"));
    assert_eq!(inner_formula("\\begin{align*}a\\end{align*}"), "\\begin{aligned}a\\end{aligned}");
    assert!(is_formula(" \\begin{align*}x") && !is_formula("\\begin{tabular}"));
    assert_eq!(files::base64(&from_base64("Zm9vYg==").unwrap()), "Zm9vYg==");
    assert_eq!(from_base64("a?"), None);
}

#[test]
fn knows_styles_that_would_be_downloaded() {
    let style = |link: &str| format!("<style><info><rel>&amp;</rel><link href=\"http://x/?a&amp;b\" {link}/></info></style>");
    for bad in ["rel=\"independent-parent\"", "rel = 'independent&#45;parent'", "rel=\n\"&p;\""] {
        assert!(is_pointer(&style(bad)), "{bad}");
    }
    assert!(is_pointer("<!DOCTYPE style [<!ENTITY p \"x\">]><style/>"));
    assert!(!is_pointer(&style("rel=\"self\"")) && !is_pointer("rel") && !is_pointer("rel=é"));
}
