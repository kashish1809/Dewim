//! Asks Crossref, arXiv and doi.org themselves, to notice when their answers
//! change. Skipped without a connection, or when a service is down or busy.

use dewim_core::{dispatch, obj, Json};

/// The first paper for a query, or None when the service can't be reached.
fn first(query: &str) -> Option<Json> {
    match dispatch("papers.search", &obj! { "query" => query }) {
        Ok(found) => {
            let paper = found.get("papers").as_arr().and_then(|p| p.first()).cloned();
            Some(paper.unwrap_or_else(|| panic!("no paper for {query}: {found}")))
        }
        Err(e) if e.contains("can't be reached") || e.contains("too often") || e.contains("error 5") || e.contains("error 403") => {
            eprintln!("skipped {query}: {e}");
            None
        }
        Err(e) => panic!("{query}: {e}"),
    }
}

#[test]
fn the_services_answer_as_expected() {
    let field = |p: &Json, name: &str| {
        let fields = p.get("fields").as_arr().unwrap().iter().filter_map(Json::as_arr);
        fields.filter(|f| f[0].as_str() == Some(name)).map(|f| f[1].as_str().unwrap().to_owned()).next().unwrap_or_default()
    };
    if let Some(p) = first("10.1038/nature14539") {
        assert_eq!((field(&p, "title").as_str(), field(&p, "journal").as_str(), field(&p, "pages").as_str()), ("Deep learning", "Nature", "436--444"));
        assert!(field(&p, "author").starts_with("LeCun, Yann and Bengio, Yoshua"));
    }
    if let Some(p) = first("https://arxiv.org/abs/1706.03762v7") {
        assert_eq!((p.get("title").as_str(), field(&p, "eprint").as_str(), field(&p, "year").as_str()), (Some("Attention Is All You Need"), "1706.03762", "2017"));
        assert_eq!(field(&p, "primaryclass"), "cs.CL");
    }
    // A DOI of DataCite, which comes as BibTeX over doi.org.
    if let Some(p) = first("10.5281/zenodo.3509134") {
        assert!(p.get("title").as_str().unwrap().to_lowercase().contains("pandas"), "{p}");
    }
    if let Some(p) = first("deep residual learning for image recognition") {
        assert!(p.get("title").as_str().unwrap().to_lowercase().contains("residual"), "{p}");
    }
}
