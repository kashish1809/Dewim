//! A notebook as one document: its text, its code and what the code gave.

use super::{el, is_blank, no_attr, Export, MARKDOWN};
use crate::{results::joined, Json};

enum Part {
    Blocks(Vec<Json>),
    Markdown(String),
    /// HTML, and what to show if nothing is left of it, such as for a chart made by a script.
    Html(String, Vec<Json>),
}

impl Export {
    pub(super) fn read_notebook(&mut self, text: &str, code: bool) -> Result<Json, String> {
        let nb = Json::parse(text).map_err(|e| format!("This notebook can't be read: {e}"))?;
        let cells = nb.get("cells").as_arr().ok_or("This notebook has no cells.")?;
        let meta = nb.get("metadata");
        let language = meta.get("language_info").get("name").as_str().or(meta.get("kernelspec").get("language").as_str()).unwrap_or("python");
        let mut parts = vec![];
        for cell in cells {
            let source = joined(cell.get("source"));
            match cell.get("cell_type").as_str() {
                Some("markdown") => parts.push(Part::Markdown(with_attachments(&source, cell.get("attachments")))),
                Some("code") => {
                    if code && !source.trim().is_empty() {
                        parts.push(Part::Blocks(vec![code_block(&source, Some(language))]));
                    }
                    parts.extend(cell.get("outputs").as_arr().unwrap_or(&[]).iter().filter_map(output));
                }
                _ if source.trim().is_empty() => {}
                _ => parts.push(Part::Blocks(vec![code_block(&source, None)])),
            }
        }
        let pick = |f: fn(&Part) -> Option<&String>| parts.iter().filter_map(f).cloned().collect::<Vec<_>>();
        let markdown = pick(|p| if let Part::Markdown(m) = p { Some(m) } else { None });
        let html = pick(|p| if let Part::Html(h, _) = p { Some(h) } else { None });
        let mut markdown = self.read(&markdown, &format!("{MARKDOWN}-yaml_metadata_block"))?.0.into_iter();
        let mut html = self.read(&html, "html")?.0.into_iter();
        let blocks = parts.into_iter().flat_map(|p| match p {
            Part::Blocks(b) => b,
            Part::Markdown(_) => markdown.next().unwrap_or_default(),
            Part::Html(_, instead) => html.next().filter(|b| !b.iter().all(is_blank)).unwrap_or(instead),
        });
        let blocks = blocks.collect();
        self.document(blocks, Json::Obj(Default::default()))
    }
}

/// Pasted images are inside the cell. Put them in the text, where Markdown can have them too.
fn with_attachments(source: &str, attachments: &Json) -> String {
    let mut text = source.to_owned();
    if let Json::Obj(files) = attachments {
        for (name, kinds) in files {
            let Json::Obj(kinds) = kinds else { continue };
            if let Some((mime, data)) = kinds.iter().next() {
                let data: String = joined(data).split_whitespace().collect();
                text = text.replace(&format!("(attachment:{name}"), &format!("(data:{mime};base64,{data}"));
            }
        }
    }
    text
}

fn code_block(text: &str, language: Option<&str>) -> Json {
    let attr = language.map_or_else(no_attr, |l| Json::Arr(vec!["".into(), vec![l].into(), Json::Arr(vec![])]));
    el("CodeBlock", vec![attr, text.trim_end_matches('\n').into()])
}

fn output(out: &Json) -> Option<Part> {
    let text = |t: String| Some(clean(&t)).filter(|t| !t.trim().is_empty()).map(|t| Part::Blocks(vec![code_block(&t, None)]));
    match out.get("output_type").as_str()? {
        "stream" => return text(joined(out.get("text"))),
        "error" => {
            let lines: Vec<&str> = out.get("traceback").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
            let short = format!("{}: {}", out.get("ename").as_str().unwrap_or("Error"), out.get("evalue").as_str().unwrap_or(""));
            return text(if lines.is_empty() { short } else { lines.join("\n") });
        }
        _ => {}
    }
    let get = |mime: &str| Some(joined(out.get("data").get(mime))).filter(|t| !t.trim().is_empty());
    let html = get("text/html");
    let plain = || get("text/plain").and_then(text);
    if let Some(h) = html.as_ref().filter(|h| h.to_ascii_lowercase().contains("<table")) {
        let instead = plain().map_or(vec![], |p| if let Part::Blocks(b) = p { b } else { vec![] });
        return Some(Part::Html(h.clone(), instead));
    }
    if let Some(m) = get("text/markdown") {
        return Some(Part::Markdown(m));
    }
    let image = |mime: &str| {
        let data = get(mime)?;
        // SVG is text in a notebook, the others are Base64 already.
        let data = if mime == "image/svg+xml" { crate::files::base64(data.as_bytes()) } else { data.split_whitespace().collect() };
        let target: Json = vec![format!("data:{mime};base64,{data}"), String::new()].into();
        Some(Part::Blocks(vec![el("Para", vec![el("Image", vec![no_attr(), Json::Arr(vec![]), target])])]))
    };
    if let Some(p) = ["image/png", "image/jpeg", "image/svg+xml", "image/gif"].into_iter().find_map(image) {
        return Some(p);
    }
    if let Some(l) = get("text/latex") {
        return Some(Part::Markdown(l));
    }
    match (html, plain()) {
        (Some(h), Some(Part::Blocks(b))) => Some(Part::Html(h, b)),
        (Some(h), _) => Some(Part::Html(h, vec![])),
        (None, p) => p,
    }
}

/// Text as a terminal shows it: without colour codes, and with "\r" starting the line again.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' if chars.next_if_eq(&'[').is_some() => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            '\x1b' if chars.next_if_eq(&']').is_some() => while chars.next().is_some_and(|c| c != '\x07' && c != '\x1b') {},
            '\n' | '\t' | '\r' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let last = |line: &str| line.trim_end_matches('\r').rsplit('\r').next().unwrap_or("").to_owned();
    out.split('\n').map(last).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn cleans_terminal_output() {
        assert_eq!(super::clean("\x1b[0;31mred\x1b[0m é\n10%\r50%\r100%\r\nx\x1b]0;title\x07y\x07"), "red é\n100%\nxy");
    }
}
