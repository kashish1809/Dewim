//! Asks GitHub through the real gh, only to read: a busy public repository's pull
//! requests and issues, as the GitHub panel does. Skipped when gh isn't installed,
//! isn't signed in, or GitHub can't be reached.

use dewim_core::{dispatch, obj, Json};

const REPO: &str = "github.com/cli/cli";

fn gh(cmd: &str, args: Json) -> Result<Json, String> {
    let mut all = obj! { "root" => env!("CARGO_MANIFEST_DIR"), "repo" => REPO };
    if let (Json::Obj(all), Json::Obj(more)) = (&mut all, args) {
        all.extend(more);
    }
    dispatch(&format!("github.{cmd}"), &all)
}

#[test]
fn reads_pull_requests_and_issues() {
    match dispatch("github.setup", &obj! { "root" => env!("CARGO_MANIFEST_DIR") }) {
        Ok(s) if s.get("state").as_str() == Some("ready") => {}
        other => return eprintln!("skipped: gh isn't ready here: {other:?}"),
    }
    let repo = match gh("repo", obj! {}) {
        Ok(r) => r,
        Err(e) => return eprintln!("skipped: {e}"),
    };
    assert_eq!(repo.get("nameWithOwner").as_str(), Some("cli/cli"), "{repo}");
    assert!(repo.get("defaultBranchRef").get("name").as_str().is_some(), "{repo}");

    let prs = gh("list", obj! { "kind" => "pr", "limit" => 3 }).unwrap();
    let items = prs.get("items").as_arr().unwrap();
    assert_eq!((items.len(), prs.get("more").as_bool()), (3, Some(true)), "{prs}");
    for field in ["number", "title", "author", "updatedAt", "isDraft", "headRefName"] {
        assert!(!matches!(items[0].get(field), Json::Null), "{field} is missing: {}", items[0]);
    }
    // The search with words and a filter, as typed in the panel.
    gh("list", obj! { "kind" => "pr", "limit" => 2, "state" => "closed", "filter" => "review", "text" => "fix" }).unwrap();
    gh("list", obj! { "kind" => "issue", "limit" => 2, "filter" => "assigned" }).unwrap();

    let number = items[0].get("number").as_i64().unwrap();
    let pr = gh("pr", obj! { "number" => number }).unwrap();
    assert_eq!(pr.get("number").as_i64(), Some(number), "{pr}");
    assert_eq!(pr.get("headRefOid").as_str().map(str::len), Some(40), "{pr}");
    assert!(pr.get("comments").as_arr().is_some() && pr.get("reviews").as_arr().is_some(), "{pr}");

    let files = gh("diff", obj! { "number" => number }).unwrap();
    let files = files.as_arr().unwrap();
    assert!(!files.is_empty(), "no files in the changes of #{number}");
    assert!(files.iter().all(|f| f.get("path").as_str().is_some_and(|p| !p.is_empty())), "{files:?}");

    gh("line_comments", obj! { "number" => number }).unwrap().as_arr().unwrap();

    let issues = gh("list", obj! { "kind" => "issue", "limit" => 1 }).unwrap();
    let issue = issues.get("items").as_arr().unwrap()[0].get("number").as_i64().unwrap();
    let shown = gh("issue", obj! { "number" => issue }).unwrap();
    assert!(shown.get("url").as_str().is_some_and(|u| u.ends_with(&format!("/issues/{issue}"))), "{shown}");
}
