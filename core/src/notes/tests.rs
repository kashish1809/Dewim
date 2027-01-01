use super::*;
use crate::files::{link, remove};
use std::env;

/// A folder of notes for one test, removed when the test ends.
struct Vault(PathBuf);

impl std::ops::Deref for Vault {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}

impl AsRef<Path> for Vault {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        remove(&self.0);
    }
}

/// A fresh vault with these files.
fn vault(name: &str, notes: &[(&str, &str)]) -> Vault {
    let dir = env::temp_dir().join(format!("dewim notes {name} {}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (path, text) in notes {
        let p = dir.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    Vault(dir)
}

fn call(cmd: &str, a: Json) -> Json {
    handle(cmd, &a).unwrap()
}

fn s(p: &Path) -> String {
    os::path_text(p)
}

fn text(root: &Path, note: &str) -> String {
    fs::read_to_string(root.join(note)).unwrap()
}

/// Renames a note by paths in the vault, and gives the answer's paths in the vault too.
fn rename_in(root: &Path, from: &str, to: &str) -> Result<(Vec<String>, Vec<String>), String> {
    let r = handle("rename", &obj! { "root" => s(root), "from" => s(&root.join(from)), "to" => s(&root.join(to)) })?;
    let rel = |p: &Json| rel_of(root, Path::new(p.as_str().unwrap()));
    let skipped = r.get("skipped").as_arr().unwrap().iter().map(|x| format!("{}: {}", rel(x.get("path")), x.get("why").as_str().unwrap())).collect();
    Ok((r.get("changed").as_arr().unwrap().iter().map(rel).collect(), skipped))
}

#[test]
fn parses_links_tags_headings_blocks_and_frontmatter() {
    let text = "---\ntitle: \"Hi: there\"\ntags: [one, two]\naliases:\n  - Other name\ncount: 3\n---\n# Top #notatag\nSee [[b]], [[c#Part|the part]] and ![[d#^blk]] and [[#Top]].\n`[[code]] #code` text #nested/tag #123 #ok-1\n```\n[[fenced]] #fenced\n```\nA [md](sub/e%20f.md#H) link http://x.y/#frag line ^blk-1\n";
    let n = Note::parse(Path::new("/v"), Path::new("/v/a.md"), 0, 0, text.into());
    assert_eq!(n.props.get("title"), Some(&Json::from("Hi: there")));
    assert_eq!(n.props.get("count"), Some(&Json::Int(3)));
    assert_eq!(n.aliases, vec!["Other name"]);
    assert_eq!(n.tags, vec!["one", "two", "nested/tag", "ok-1"]);
    type Parts<'a> = (&'a str, Option<&'a str>, Option<&'a str>, Option<&'a str>, bool);
    let t: Vec<Parts> = n
        .links
        .iter()
        .map(|l| (l.target.as_str(), l.heading.as_deref(), l.block.as_deref(), l.alias.as_deref(), l.embed))
        .collect();
    assert_eq!(t[0], ("b", None, None, None, false));
    assert_eq!(t[1], ("c", Some("Part"), None, Some("the part"), false));
    assert_eq!(t[2], ("d", None, Some("blk"), None, true));
    assert_eq!(t[3], ("", Some("Top"), None, None, false));
    assert_eq!(t[4].0, "sub/e f.md");
    assert_eq!(t[4].1, Some("H"));
    assert_eq!(n.links.len(), 5);
    assert_eq!((n.links[0].line, n.links[0].col), (9, 5));
    assert_eq!(n.headings[0].text, "Top #notatag");
    assert_eq!(n.headings[0].line, 8);
    assert_eq!(n.blocks, vec![("blk-1".to_owned(), 14)]);
}

#[test]
fn resolves_by_path_stem_alias_and_closeness() {
    let root = vault("resolve", &[
        ("a/x/from.md", "[[Same]] [[b/Same]] [[nick]] [[Top#Two]] [[Top#^id]]"),
        ("a/x/Same.md", ""),
        ("b/Same.md", ""),
        ("c/Other.md", "---\naliases: [Nick]\n---\n"),
        ("Top.md", "# One\n## Two\npara ^id\n"),
    ]);
    let from = s(&root.join("a/x/from.md"));
    let r = |link: &str| call("resolve", obj! { "root" => s(&root), "link" => link, "from" => from.as_str() });
    assert_eq!(r("same").get("path").as_str(), Some(s(&root.join("a/x/Same.md")).as_str()));
    assert_eq!(r("b/Same").get("path").as_str(), Some(s(&root.join("b/Same.md")).as_str()));
    assert_eq!(r("NICK|shown").get("path").as_str(), Some(s(&root.join("c/Other.md")).as_str()));
    assert_eq!(r("Top#Two").get("line").as_i64(), Some(2));
    assert_eq!(r("Top#^id").get("line").as_i64(), Some(3));
    assert!(r("nothing").get("path").is_null());
    fs::write(root.join("a/x/pic.png"), b"png").unwrap();
    assert_eq!(r("pic.png").get("path").as_str(), Some(s(&root.join("a/x/pic.png")).as_str()));
    assert!(r("../../../etc/passwd.png").get("path").is_null());
    let note = call("note", obj! { "root" => s(&root), "path" => from.as_str() });
    let links = note.get("links").as_arr().unwrap();
    assert_eq!(links.len(), 5);
    assert!(links.iter().all(|l| l.get("resolved").as_str().is_some()));
}

#[test]
fn backlinks_tags_and_list() {
    let root = vault("backlinks", &[
        ("a.md", "Links to [[b]] here #x\n"),
        ("dir/c.md", "---\ntags: x, y/z\n---\n![[b#Head]] and [b](../b.md)\n"),
        ("b.md", "# Head\n[[b]] to itself #y/z\n"),
    ]);
    let b = s(&root.join("b.md"));
    let bl = call("backlinks", obj! { "root" => s(&root), "path" => b.as_str() });
    let bl = bl.as_arr().unwrap();
    assert_eq!(bl.len(), 3);
    assert_eq!(bl[0].get("text").as_str(), Some("Links to [[b]] here #x"));
    assert_eq!((bl[0].get("line").as_i64(), bl[0].get("col").as_i64()), (Some(1), Some(10)));
    let tags = call("tags", obj! { "root" => s(&root) });
    let tags = tags.as_arr().unwrap();
    assert_eq!(tags.iter().map(|t| t.get("tag").as_str().unwrap()).collect::<Vec<_>>(), vec!["x", "y/z"]);
    assert_eq!(tags[1].get("count").as_i64(), Some(2));
    let list = call("list", obj! { "root" => s(&root) });
    assert_eq!(list.as_arr().unwrap().len(), 3);
}

#[test]
fn index_follows_changes() {
    let root = vault("refresh", &[("a.md", "[[b]]"), ("b.md", "")]);
    let b = s(&root.join("b.md"));
    assert_eq!(call("backlinks", obj! { "root" => s(&root), "path" => b.as_str() }).as_arr().unwrap().len(), 1);
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(root.join("a.md"), "no link now, longer text").unwrap();
    assert_eq!(call("backlinks", obj! { "root" => s(&root), "path" => b.as_str() }).as_arr().unwrap().len(), 0);
}

#[test]
fn search_operators() {
    let root = vault("search", &[
        ("work/plan.md", "#project\nThe big plan\nmore words here\n"),
        ("home/list.md", "plan for the weekend\nbig day\n"),
        ("home/other.md", "nothing\n"),
    ]);
    let q = |query: &str| -> Vec<(String, i64)> {
        call("search", obj! { "root" => s(&root), "query" => query })
            .as_arr()
            .unwrap()
            .iter()
            .map(|r| (rel_of(&root, Path::new(r.get("path").as_str().unwrap())), r.get("line").as_i64().unwrap()))
            .collect()
    };
    assert_eq!(q("plan big"), vec![("home/list.md".into(), 1), ("home/list.md".into(), 2), ("work/plan.md".into(), 2)]);
    assert_eq!(q("\"big plan\""), vec![("work/plan.md".into(), 2)]);
    assert_eq!(q("plan -weekend"), vec![("work/plan.md".into(), 2)]);
    assert_eq!(q("tag:#project"), vec![("work/plan.md".into(), 1)]);
    assert_eq!(q("plan path:home"), vec![("home/list.md".into(), 1)]);
    assert_eq!(q("file:other"), vec![("home/other.md".into(), 1)]);
    assert!(q("").is_empty());
}

#[test]
fn daily_dates_and_templates() {
    assert_eq!(civil(days(2024, 2, 29) + 1), (2024, 3, 1));
    assert_eq!(civil(days(2026, 12, 31) + 1), (2027, 1, 1));
    let w = When { y: 2026, m: 1, d: 5, hour: 9, min: 7 };
    assert_eq!(format_date(w, "dddd, MMMM DD YYYY (ddd MMM) HH:mm"), "Monday, January 05 2026 (Mon Jan) 09:07");
    assert_eq!(fill_template("# {{title}} {{date}} {{time}} {{date:DD/MM}} {{other}}", "T", w), "# T 2026-01-05 09:07 05/01 {{other}}");
    let root = vault("daily", &[("Templates/Daily.md", "# {{title}}\n{{date:dddd}}\n")]);
    let r = call("daily", obj! { "root" => s(&root), "date" => "2026-01-05", "offset" => -1 });
    // The settings may name another folder or format, so only the parts that can't change are checked.
    let path = PathBuf::from(r.get("path").as_str().unwrap());
    assert!(path.starts_with(&root));
    assert_eq!(r.get("created").as_bool(), Some(true));
    let again = call("daily", obj! { "root" => s(&root), "date" => "2026-01-04" });
    assert_eq!(again.get("created").as_bool(), Some(false));
    assert!(handle("daily", &obj! { "root" => s(&root), "date" => "2026-02-30" }).is_err());
    let t = call("templates", obj! { "root" => s(&root) });
    let t = t.as_arr().unwrap();
    if setting("notesTemplatesFolder", "Templates") == "Templates" {
        assert_eq!(t[0].get("name").as_str(), Some("Daily"));
        assert!(fs::read_to_string(&path).unwrap().ends_with("\nSunday\n"));
        let text = call("apply_template", obj! { "root" => s(&root), "template" => "Daily", "title" => "X" });
        assert!(text.as_str().unwrap().starts_with("# X\n"));
    }
}

#[test]
fn graph_whole_and_local() {
    let root = vault("graph", &[("a.md", "[[b]] [[ghost]]"), ("b.md", "[[c]]"), ("c.md", ""), ("d.md", "")]);
    let g = call("graph", obj! { "root" => s(&root) });
    assert_eq!(g.get("nodes").as_arr().unwrap().len(), 5);
    assert_eq!(g.get("edges").as_arr().unwrap().len(), 3);
    assert!(g.get("nodes").as_arr().unwrap().iter().any(|n| n.get("id").as_str() == Some("missing:ghost") && n.get("exists").as_bool() == Some(false)));
    let local = call("graph", obj! { "root" => s(&root), "path" => s(&root.join("b.md")) });
    let ids: BTreeSet<String> = local.get("nodes").as_arr().unwrap().iter().map(|n| n.get("title").as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, BTreeSet::from(["a".into(), "b".into(), "c".into()]));
    let deep = call("graph", obj! { "root" => s(&root), "path" => s(&root.join("c.md")), "depth" => 2 });
    assert_eq!(deep.get("nodes").as_arr().unwrap().len(), 3);
}

#[test]
fn unlinked_mentions_and_linking() {
    let root = vault("unlinked", &[
        ("Big Idea.md", "---\naliases: [BI]\n---\n"),
        ("other.md", "The big idea is good. [[Big Idea]] not this. bigideas no. `big idea` no. bi yes\n"),
    ]);
    let u = call("unlinked", obj! { "root" => s(&root), "path" => s(&root.join("Big Idea.md")) });
    let u = u.as_arr().unwrap();
    assert_eq!(u.len(), 2);
    assert_eq!((u[0].get("col").as_i64(), u[0].get("len").as_i64()), (Some(5), Some(8)));
    let text = "The big idea is good.\n";
    let linked = call("link_text", obj! { "text" => text, "line" => 1, "col" => 5, "len" => 8, "target" => "Big Idea" });
    assert_eq!(linked.as_str(), Some("The [[Big Idea|big idea]] is good.\n"));
    let same = call("link_text", obj! { "text" => "é Big Idea", "line" => 1, "col" => 3, "len" => 8, "target" => "Big Idea" });
    assert_eq!(same.as_str(), Some("é [[Big Idea]]"));
}

#[test]
fn sets_properties() {
    let props = |v: Json| match v { Json::Obj(m) => m, _ => unreachable!() };
    let out = set_properties("Body\n", &props(obj! { "tags" => vec!["a", "b"], "title" => "x: y" }));
    assert_eq!(out, "---\ntags:\n  - a\n  - b\ntitle: \"x: y\"\n---\nBody\n");
    let out = set_properties(&out, &props(obj! { "tags" => Json::Null, "n" => 2 }));
    assert_eq!(out, "---\ntitle: \"x: y\"\nn: 2\n---\nBody\n");
    let out = set_properties(&out, &props(obj! { "title" => Json::Null, "n" => Json::Null }));
    assert_eq!(out, "Body\n");
    let n = Note::parse(Path::new("/"), Path::new("/a.md"), 0, 0, set_properties("", &props(obj! { "k" => "true" })));
    assert_eq!(n.props.get("k"), Some(&Json::from("true")));
}

#[test]
fn renames_and_rewrites_links() {
    let root = vault("rename", &[
        ("old.md", "# H\n"),
        ("a.md", "[[old]] [[old#H|see]] ![[old]] [x](old.md)\n"),
        ("sub/b.md", "[[old.md]] and [y](../old.md#H)\n"),
    ]);
    let r = call("rename", obj! { "root" => s(&root), "from" => s(&root.join("old.md")), "to" => s(&root.join("dir/new.md")) });
    assert_eq!(r.get("changed").as_arr().unwrap().len(), 2);
    assert!(root.join("dir/new.md").exists());
    assert_eq!(fs::read_to_string(root.join("a.md")).unwrap(), "[[new]] [[new#H|see]] ![[new]] [x](dir/new.md)\n");
    assert_eq!(fs::read_to_string(root.join("sub/b.md")).unwrap(), "[[new]] and [y](../dir/new.md#H)\n");
    let bad = handle("rename", &obj! { "root" => s(&root), "from" => s(&root.join("a.md")), "to" => s(&root.join("dir/new.md")) });
    assert!(bad.is_err());
    let outside = handle("rename", &obj! { "root" => s(&root), "from" => s(&root.join("a.md")), "to" => "/tmp/x.md" });
    assert!(outside.is_err());
}

#[test]
fn saves_attachments_with_unique_names() {
    let root = vault("attach", &[]);
    fs::create_dir_all(&root).unwrap();
    let a = call("attachment", obj! { "root" => s(&root), "from" => "", "name" => "../p[1].png", "data" => "Zm9v" });
    let b = call("attachment", obj! { "root" => s(&root), "from" => "", "name" => "../p[1].png", "data" => "Zm9v" });
    let (pa, pb) = (a.get("path").as_str().unwrap(), b.get("path").as_str().unwrap());
    assert_ne!(pa, pb);
    assert!(Path::new(pa).starts_with(&root));
    assert_eq!(fs::read(pa).unwrap(), b"foo");
    assert_eq!(a.get("link").as_str(), Some("![[p-1-.png]]"));
}

#[test]
fn indexes_many_notes_quickly() {
    let notes: Vec<(String, String)> = (0..5000).map(|i| (format!("f{}/n{i}.md", i % 50), format!("# Note {i}\nLinks [[n{}]] and #t{} text\n", (i + 1) % 5000, i % 7))).collect();
    let refs: Vec<(&str, &str)> = notes.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let root = vault("many", &refs);
    let started = std::time::Instant::now();
    assert_eq!(call("list", obj! { "root" => s(&root) }).as_arr().unwrap().len(), 5000);
    let first = started.elapsed();
    let started = std::time::Instant::now();
    let bl = call("backlinks", obj! { "root" => s(&root), "path" => s(&root.join("f1/n1.md")) });
    assert_eq!(bl.as_arr().unwrap().len(), 1);
    let again = started.elapsed();
    eprintln!("first {first:?}, again {again:?}");
    assert!(again < std::time::Duration::from_secs(2));
}

#[test]
fn a_rename_changes_only_the_targets_of_links() {
    let note = |wiki: &str, path: &str, angle: &str| {
        format!(
            "\u{feff}[[ {wiki}#Part | see ]] \t\r\n\r\n[x]({path} \"a title\")  [y](<{angle}#My%20Part> 'it (t)') ![[{wiki}|300]]\r\n\
             \r\n| a | b |\r\n|---|---|\r\n| [[{wiki}\\|text]] | ![z]( {path}#H )|\r\n\r\n[text over\nlines]({path})\r\n\r\n\
             [ref]: {path}  \"t\"\r\n[ [[{wiki}]] ]({path}) no line break after [[{wiki}#^id]]"
        )
    };
    let root = vault("bytes", &[("Old.md", "# Part\r\n"), ("sub/a.md", &note("Old", "../Old.md", "../Old.md"))]);
    // Windows has no names with a question mark.
    let (mark, written) = if cfg!(windows) { ("!", "!") } else { ("?", "%3F") };
    let (changed, skipped) = rename_in(&root, "Old.md", &format!("50% (new){mark}.md")).unwrap();
    assert_eq!((changed, skipped), (vec!["sub/a.md".to_owned()], vec![]));
    let new = note(&format!("50% (new){mark}"), &format!("../50%25%20%28new%29{written}.md"), &format!("../50%25 (new){written}.md"));
    assert_eq!(text(&root, "sub/a.md"), new);
    // The new links are found again, and what they say can be taken back.
    rename_in(&root, &format!("50% (new){mark}.md"), "Old.md").unwrap();
    assert_eq!(text(&root, "sub/a.md"), note("Old", "../Old.md", "../Old.md"));
}

#[test]
fn a_rename_leaves_code_alone_and_finds_the_links_around_it() {
    let note = |name: &str| {
        format!(
            "---\nold: \"[[Old]]\"\n---\n```js in a line``` is no fence: [[{name}]]\n\n- ```\n  [[Old]] [x](Old.md)\n  ```\n- [[{name}]]\n\n\
             > ~~~\n> [[Old]]\n[[{name}]] after the quote\n\n````\n```\n[[Old]]\n~~~\n````\n`[[Old]]` ``a ` [[Old]]`` [[{name}]] \\`[[{name}]]\\`\n\n\
             `over\nlines [[Old]]` [[{name}]] `not closed\n\n[[{name}]]` \\[[Old]] [[ and [[{name}]]\n\n``` x\n[[Old]]\n"
        )
    };
    let root = vault("code", &[("Old.md", ""), ("a.md", &note("Old"))]);
    assert_eq!(rename_in(&root, "Old.md", "New.md").unwrap().0, ["a.md"]);
    assert_eq!(text(&root, "a.md"), note("New"));
}

#[test]
fn a_rename_keeps_links_to_notes_of_the_same_name() {
    let root = vault("same", &[
        ("a/Same.md", ""),
        ("b/Same.md", ""),
        ("a/x.md", "[[Same]] [[b/Same]] [[a/Same]] [m](../b/Same.md)"),
        ("b/y.md", "[[same]] [m](Same.md) [n](../a/Same.md)"),
    ]);
    assert_eq!(rename_in(&root, "a/Same.md", "a/Other.md").unwrap().0, ["a/x.md", "b/y.md"]);
    assert_eq!(text(&root, "a/x.md"), "[[Other]] [[b/Same]] [[a/Other]] [m](../b/Same.md)");
    assert_eq!(text(&root, "b/y.md"), "[[same]] [m](Same.md) [n](../a/Other.md)");
    // At the top of the folder the name would take over the links to the other note.
    rename_in(&root, "a/Other.md", "Same.md").unwrap();
    assert_eq!(text(&root, "a/x.md"), "[[Same]] [[b/Same]] [[Same]] [m](../b/Same.md)");
    assert_eq!(text(&root, "b/y.md"), "[[b/Same]] [m](Same.md) [n](../Same.md)");
}

#[test]
fn a_rename_keeps_links_by_alias() {
    let root = vault("alias", &[
        ("Old.md", "---\naliases: [Nick, Old]\n---\n"),
        ("Kay.md", "---\naliases: Plan\n---\n"),
        ("a.md", "[[Nick]] [[nick#Part|n]] [[Old]] [[Plan]] [[Plan#Goals]] ![[Plan]]\n\n|a|\n|-|\n|[[Plan]]|\n"),
    ]);
    rename_in(&root, "Old.md", "New.md").unwrap();
    assert_eq!(text(&root, "a.md"), "[[Nick]] [[nick#Part|n]] [[New]] [[Plan]] [[Plan#Goals]] ![[Plan]]\n\n|a|\n|-|\n|[[Plan]]|\n");
    // A file name comes before an alias, so the links by alias need the other note's name now.
    rename_in(&root, "New.md", "Plan.md").unwrap();
    assert_eq!(
        text(&root, "a.md"),
        "[[Nick]] [[nick#Part|n]] [[Plan]] [[Kay|Plan]] [[Kay#Goals|Plan > Goals]] ![[Kay]]\n\n|a|\n|-|\n|[[Kay\\|Plan]]|\n"
    );
}

#[test]
fn a_moved_note_keeps_its_own_links() {
    let root = vault("own", &[
        ("Old.md", "[[Old#Part]] [[#Part]] and [other](Other.md) [self](./Old.md#part) [root](/Old.md) ![](img/a%20b.png)\n![[pic.png]] ![[Old]] <img> [web](https://x.y/Other.md) [gone](gone.md) [dir](img/) `[x](Other.md)`\n\n[r]: img/a%20b.png\n"),
        ("Other.md", ""),
        ("img/a b.png", "png"),
        ("pic.png", "png"),
        ("Sub/pic.png", "another"),
    ]);
    assert_eq!(rename_in(&root, "Old.md", "Sub/New.md").unwrap().0, ["Sub/New.md"]);
    assert_eq!(
        text(&root, "Sub/New.md"),
        "[[New#Part]] [[#Part]] and [other](../Other.md) [self](./New.md#part) [root](/Sub/New.md) ![](../img/a%20b.png)\n![[/pic.png]] ![[New]] <img> [web](https://x.y/Other.md) [gone](gone.md) [dir](../img/) `[x](Other.md)`\n\n[r]: ../img/a%20b.png\n"
    );
    let note = call("note", obj! { "root" => s(&root), "path" => s(&root.join("Sub/New.md")) });
    let goals: Vec<Option<String>> = note.get("links").as_arr().unwrap().iter().map(|l| l.get("resolved").as_str().map(|p| rel_of(&root, Path::new(p)))).collect();
    let new = || Some("Sub/New.md".to_owned());
    assert_eq!(goals, [new(), new(), Some("Other.md".into()), new(), new(), Some("pic.png".into()), new(), None]);
}

#[test]
fn a_rename_that_fails_puts_everything_back() {
    let notes = [("Old.md", "[[Old]]\n"), ("a.md", "1 [[Old]]\r\n"), ("b.md", "2 [[Old]]"), ("c.md", "3 [[Old]]\n")];
    let root = vault("fails", &notes);
    // Writes, except for some of the times.
    let failing = |times: std::ops::RangeInclusive<i32>| {
        let count = std::cell::Cell::new(0);
        move |path: &Path, data: &[u8]| {
            count.set(count.get() + 1);
            if times.contains(&count.get()) { Err("disk full".into()) } else { files::write_atomic(path, data) }
        }
    };
    let to = root.join("new/folder/New.md");
    let e = move_note(&root, &root.join("Old.md"), &to, &failing(3..=3)).unwrap_err();
    assert_eq!(e, "b.md can't be written: disk full. Nothing was changed");
    for (note, before) in notes {
        assert_eq!(text(&root, note), before);
    }
    assert!(!root.join("new").exists());
    // What can't be put back is named.
    let e = move_note(&root, &root.join("Old.md"), &to, &failing(3..=4)).unwrap_err();
    assert_eq!(e, "b.md can't be written: disk full. The note keeps its name, but links to the new one stayed in a.md");
    assert_eq!((text(&root, "Old.md").as_str(), text(&root, "a.md").as_str()), ("[[Old]]\n", "1 [[New]]\r\n"));
    // Another program's change to a note is neither overwritten nor put back.
    let e = move_note(&root, &root.join("Old.md"), &to, &|path, data| {
        fs::write(root.join("c.md"), "3 [[Old]] and more").unwrap();
        files::write_atomic(path, data)
    });
    assert_eq!(e.unwrap_err(), "c.md changed just now. Nothing was changed");
    assert_eq!((text(&root, "b.md").as_str(), text(&root, "c.md").as_str()), ("2 [[Old]]", "3 [[Old]] and more"));
    // Renaming again does what was left.
    rename_in(&root, "Old.md", "new/folder/New.md").unwrap();
    assert_eq!((text(&root, "a.md").as_str(), text(&root, "c.md").as_str()), ("1 [[New]]\r\n", "3 [[New]] and more"));
}

#[test]
fn a_rename_leaves_notes_it_may_not_write_and_says_so() {
    let root = vault("skips", &[("in/Old.md", "[[Old]]"), ("in/ok.md", "[[Old]]"), ("in/locked.md", "[[Old]]"), ("out.md", "[[Old]]")]);
    let inner = root.join("in");
    fs::write(inner.join("latin.md"), b"caf\xe9 [[Old]]\n").unwrap();
    fs::write(inner.join("binary.md"), b"\0\xe9 [[Old]]\n").unwrap();
    link(root.join("out.md"), inner.join("link.md"));
    // The same note under another name is changed once, under its own.
    link("ok.md", inner.join("twin.md"));
    let mut mode = fs::metadata(inner.join("locked.md")).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(inner.join("locked.md"), mode).unwrap();
    let (changed, skipped) = rename_in(&inner, "Old.md", "New.md").unwrap();
    assert_eq!(changed, ["New.md", "ok.md"]);
    assert_eq!(skipped, ["latin.md: it isn't UTF-8", "link.md: it is a link to a file outside the folder", "locked.md: it is read-only"]);
    assert_eq!(fs::read(inner.join("latin.md")).unwrap(), b"caf\xe9 [[Old]]\n");
    assert_eq!((text(&inner, "twin.md").as_str(), text(&inner, "locked.md").as_str(), text(&root, "out.md").as_str()), ("[[New]]", "[[Old]]", "[[Old]]"));
    assert!(fs::symlink_metadata(inner.join("twin.md")).unwrap().is_symlink());
    // A note in another encoding can be renamed; its bytes stay.
    fs::write(inner.join("ok.md"), "[[latin]]").unwrap();
    assert_eq!(rename_in(&inner, "latin.md", "Café.md").unwrap().0, ["ok.md"]);
    assert_eq!(fs::read(inner.join("Café.md")).unwrap(), b"caf\xe9 [[Old]]\n");
}

#[test]
fn a_rename_refuses_places_where_links_would_break() {
    let root = vault("refuses", &[("in/Old.md", "[[Old]]"), ("in/a.md", "[[Old]]"), ("in/b c.md", ""), ("in/x.txt", ""), ("in/C#/n.md", ""), ("other/x.md", "")]);
    let inner = root.join("in");
    link(root.join("other"), inner.join("up"));
    link("nowhere", inner.join("broken.md"));
    // On Windows a backslash is a slash, and there are more names that lead elsewhere.
    let more = if cfg!(windows) { ["a:b.md", "a.md:b.md", "x?.md", "NUL.md", "con.x.md", "sub./x.md", "C:x.md", "\\x.md", "..\\New.md", "//a/b/c.md"].as_slice() } else { &["a\\b.md"] };
    for to in more.iter().copied().chain([
        "New#1.md", "a^b.md", "a|b.md", "[x].md", "x].md", " x.md", "x .md", "a`b.md", "new\nline.md", ".hidden.md", ".md", ".trash/New.md", "dist/New.md",
        "New.txt", "New", "../New.md", "up/New.md", "up/deep/New.md", "a.md", "Old.md", "broken.md", "a.md/New.md", "", "C#/Plan",
    ]) {
        assert!(rename_in(&inner, "Old.md", to).is_err(), "{to:?}");
    }
    for from in ["x.txt", "gone.md", "C#", "", "../other/x.md", "broken.md", "up/x.md"] {
        assert!(rename_in(&inner, from, "New.md").is_err(), "{from:?}");
    }
    assert_eq!((text(&inner, "Old.md").as_str(), text(&inner, "a.md").as_str()), ("[[Old]]", "[[Old]]"));
    assert_eq!(fs::read_dir(&inner).unwrap().count(), 7);
    assert_eq!(fs::read_dir(root.join("other")).unwrap().count(), 1);
    // A folder with such a name is fine as long as the links do without it.
    fs::write(inner.join("a.md"), "[[Old]] [[/Old]]").unwrap();
    rename_in(&inner, "Old.md", "C#/New.md").unwrap();
    assert_eq!(text(&inner, "a.md"), "[[New]] [[New]]");
    fs::write(inner.join("New.md"), "").unwrap();
    assert!(rename_in(&inner, "C#/New.md", "C#/n2.md").is_ok());
    fs::write(inner.join("a.md"), "[[n2]]").unwrap();
    let e = rename_in(&inner, "b c.md", "n2.md").unwrap_err();
    assert!(e.contains("C#/n2.md"), "{e}");
    assert_eq!(text(&inner, "a.md"), "[[n2]]");
}

#[test]
fn a_rename_can_change_only_the_case() {
    let root = vault("case", &[("old.md", ""), ("a.md", "[[old]] [[OLD|o]] [x](old.md)"), ("Sub/c.md", "")]);
    rename_in(&root, "old.md", "Old.md").unwrap();
    assert_eq!(text(&root, "a.md"), "[[Old]] [[Old|o]] [x](Old.md)");
    let names = |dir: &Path| fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect::<BTreeSet<_>>();
    assert!(names(&root).contains("Old.md") && !names(&root).contains("old.md"));
    if cfg!(windows) {
        // Names in any letters lead to the same file, and links get the ones on the disk.
        let found = call("backlinks", obj! { "root" => s(&root), "path" => s(&root.join("OLD.MD")) });
        assert_eq!(found.as_arr().unwrap().len(), 3);
        fs::write(root.join("Sub/Old.md"), "").unwrap();
        fs::write(root.join("a.md"), "[x](OLD.md) [[/old]]").unwrap();
        assert!(rename_in(&root, "Old.md", "sub/old.md").is_err());
        rename_in(&root, "Old.md", "sub/new.md").unwrap();
        assert_eq!(text(&root, "a.md"), "[x](Sub/new.md) [[/Sub/new]]");
        return;
    }
    // Two notes whose names differ only in case are two notes.
    fs::write(root.join("b.md"), "").unwrap();
    fs::write(root.join("B.md"), "[[b]] [[B]]").unwrap();
    assert!(rename_in(&root, "b.md", "B.md").is_err());
    rename_in(&root, "b.md", "c.md").unwrap();
    assert_eq!(text(&root, "B.md"), "[[c]] [[B]]");
}

#[test]
fn a_bar_with_a_backslash_starts_an_alias() {
    let root = vault("bar", &[("Ideas.md", "# One\n"), ("t.md", "| a |\n|---|\n| [[Ideas\\|text]] [[Ideas#One\\|two]] |\n")]);
    let note = call("note", obj! { "root" => s(&root), "path" => s(&root.join("t.md")) });
    let links = note.get("links").as_arr().unwrap();
    let ideas = s(&root.join("Ideas.md"));
    for (l, alias) in links.iter().zip(["text", "two"]) {
        assert_eq!((l.get("target").as_str(), l.get("alias").as_str(), l.get("resolved").as_str()), (Some("Ideas"), Some(alias), Some(ideas.as_str())));
    }
    assert_eq!(links[1].get("heading").as_str(), Some("One"));
    let r = call("resolve", obj! { "root" => s(&root), "link" => "Ideas#One\\|two" });
    assert_eq!((r.get("path").as_str(), r.get("line").as_i64()), (Some(ideas.as_str()), Some(1)));
    assert_eq!(call("backlinks", obj! { "root" => s(&root), "path" => ideas.as_str() }).as_arr().unwrap().len(), 2);
    let graph = call("graph", obj! { "root" => s(&root) });
    assert_eq!((graph.get("nodes").as_arr().unwrap().len(), graph.get("edges").as_arr().unwrap().len()), (2, 1));
    rename_in(&root, "Ideas.md", "Plans.md").unwrap();
    assert_eq!(text(&root, "t.md"), "| a |\n|---|\n| [[Plans\\|text]] [[Plans#One\\|two]] |\n");
}

#[test]
fn setting_a_property_keeps_every_other_line() {
    let set = |text: &str, props: Json| call("set_properties_text", obj! { "text" => text, "properties" => props }).as_str().unwrap().to_owned();
    let text = "\u{feff}--- \r\n# mine\r\ntags: [a, \"b, c\"] # two\r\n\r\n# about\r\nauthor:\r\n  name: X\r\n\r\n  mail: y@z\r\nid: 1234567890123456789\r\ndue:\r\nlong: goes\r\n  on\r\nstray\r\nitems:\r\n- one # first\r\n# note\r\n- 'two'\r\ntitle:   'It''s'\r\n...\r\nBody\n[[x]]";
    // The page sends all properties back, as it got them, with the one it changes.
    let note = Note::parse(Path::new("/"), Path::new("/a.md"), 0, 0, text.into());
    let page = |change: Json| match (super::Vault::default().json_of(&note).get("properties").clone(), change) {
        (Json::Obj(mut all), Json::Obj(change)) => {
            all.extend(change);
            // Numbers are floating point in the page.
            all.insert("id".into(), Json::Num(1234567890123456789i64 as f64));
            Json::Obj(all)
        }
        _ => unreachable!(),
    };
    assert_eq!(set(text, page(obj! {})), text);
    assert_eq!(set(text, obj! {}), text);
    for (change, old, new) in [
        (obj! { "title" => "New" }, "title:   'It''s'", "title: New"),
        (obj! { "title" => Json::Null }, "title:   'It''s'\r\n", ""),
        (obj! { "tags" => vec!["a", "x, y", "z"] }, "[a, \"b, c\"] # two", "[a, \"x, y\", z] # two"),
        (obj! { "items" => vec!["two", "three"] }, "- one # first\r\n# note\r\n- 'two'", "# note\r\n- 'two'\r\n- three"),
        (obj! { "due" => "2026-01-05" }, "due:", "due: 2026-01-05"),
        (obj! { "new: one" => "a #b" }, "...\r\n", "\"new: one\": \"a #b\"\r\n...\r\n"),
    ] {
        assert_eq!(set(text, page(change)), text.replacen(old, new, 1));
    }
    // Without a closing line there is no frontmatter, and neither is text between two lines across the page.
    for text in ["---\ntitle: x\n\nBody", "---\nSome [[text]]\n---\nmore\n", "\u{feff}Body", "", "---"] {
        let mark = if text.starts_with(BOM) { "\u{feff}" } else { "" };
        assert_eq!(set(text, obj! { "k" => 1 }), format!("{mark}---\nk: 1\n---\n{}", text.trim_start_matches(BOM)));
        assert_eq!(set(text, obj! { "k" => Json::Null }), text);
    }
    // Taking the last property away takes the fences too, unless that makes frontmatter of what follows.
    assert_eq!(set("---\na: 1\n---\n---\nb: 2\n---\n", obj! { "a" => Json::Null }), "---\n---\n---\nb: 2\n---\n");
    assert!(handle("set_properties_text", &obj! { "text" => "", "properties" => obj! { " " => 1 } }).is_err());
}

#[test]
fn reads_the_values_of_properties() {
    let read = |yaml: &str| Note::parse(Path::new("/"), Path::new("/a.md"), 0, 0, format!("---\n{yaml}\n---\n"));
    let n = read("aliases: [\"Doe, John\", 'It''s', x] # c\ntags: # none\n  - a # b\n\n  # c\n  - \"d\"\n\"a: b\": >\n  one\n  two\nm: [1,\n  2]");
    assert_eq!((n.aliases, n.tags), (vec!["Doe, John".to_owned(), "It's".into(), "x".into()], vec!["a".to_owned(), "d".into()]));
    assert_eq!((n.props.get("a: b"), n.props.get("m")), (Some(&"one two".into()), Some(&vec![1, 2].into())));
    // A wide space at the start of a line is three bytes long.
    assert_eq!(read("k:\n  a\n \u{3000}b").props.get("k"), Some(&" a\n\u{3000}b".into()));
}

#[test]
fn links_a_mention_by_its_columns() {
    let link = |text: &str, line: i64, col: i64, len: i64, target: &str| {
        handle("link_text", &obj! { "text" => text, "line" => line, "col" => col, "len" => len, "target" => target }).map(|t| t.as_str().unwrap().to_owned())
    };
    // An emoji takes two columns.
    assert_eq!(link("a\r\n😀 big idea\r\n", 2, 4, 8, "Big idea").unwrap(), "a\r\n😀 [[Big idea|big idea]]\r\n");
    assert_eq!(link("\u{feff}idea 😀", 1, 1, 4, "Idea").unwrap(), "\u{feff}[[Idea|idea]] 😀");
    assert_eq!(link("a|b\n-|-\nidea|c\n", 3, 1, 4, "Idea").unwrap(), "a|b\n-|-\n[[Idea\\|idea]]|c\n");
    assert_eq!(link("so idea\r\n", 1, 4, 99, "Idea").unwrap(), "so [[Idea|idea]]\r\n");
    for (line, col, len) in [(0, 1, 1), (3, 1, 1), (-1, 1, 1), (1, 0, 1), (1, 1, 0), (1, 1, -1), (1, 99, 1), (i64::MAX, 1, 1), (1, i64::MAX, i64::MAX)] {
        assert!(link("idea\n", line, col, len, "Idea").is_err(), "{line} {col} {len}");
    }
    assert!(link("a [1] b", 1, 3, 3, "[1]").is_err());
    // The mention and its column, as the page compares and sends them.
    let long = "😀 ".repeat(90) + "idea";
    let root = vault("columns", &[("Idea.md", ""), ("b.md", &format!("\u{feff}{long}\nidea [[Idea]]\n"))]);
    let found = call("unlinked", obj! { "root" => s(&root), "path" => s(&root.join("Idea.md")) });
    let found = found.as_arr().unwrap();
    assert_eq!((found[0].get("line").as_i64(), found[0].get("col").as_i64(), found[1].get("line").as_i64()), (Some(1), Some(271), Some(2)));
    assert_eq!(utf16(found[0].get("text").as_str().unwrap()), 200);
}

#[test]
fn a_new_note_or_attachment_never_replaces_a_file_or_leaves_the_folder() {
    let root = vault("new", &[("in/n/a.md", ""), ("in/n/pic.png", "mine"), ("out/x", "")]);
    let inner = root.join("in");
    let daily = |date: &str, offset: i64| handle("daily", &obj! { "root" => s(&inner), "date" => date, "offset" => offset });
    let path = PathBuf::from(daily("2026-01-05", 0).unwrap().get("path").as_str().unwrap());
    // A broken link has the name of tomorrow's note.
    let broken = path.with_file_name(path.file_name().unwrap().to_string_lossy().replace("05", "06"));
    link("nowhere", &broken);
    assert_eq!(daily("2026-01-05", 1).unwrap().get("created").as_bool(), Some(false));
    assert!(fs::symlink_metadata(&broken).unwrap().is_symlink());
    for (date, offset) in [("2026-01-05", i64::MAX), ("2026-01-05", i64::MIN), ("9999999999999999-01-01", 0)] {
        assert!(daily(date, offset).is_err());
    }
    let save = |name: &str| handle("attachment", &obj! { "root" => s(&inner), "from" => s(&inner.join("n/a.md")), "name" => name, "data" => "Zm9v" });
    let name = |r: Json| Path::new(r.get("path").as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned();
    // The link would show the image next to the note.
    let saved = save("pic.png").unwrap();
    assert_eq!((saved.get("link").as_str(), name(saved.clone()).as_str()), (Some("![[pic 2.png]]"), "pic 2.png"));
    let long = name(save(&("日本".repeat(90) + ".png")).unwrap());
    assert!(long.len() <= 255 && long.ends_with(".png"));
    assert_eq!((name(save(". .x").unwrap()), name(save("..").unwrap())), ("x".to_owned(), "attachment".to_owned()));
    for (given, windows) in [("con.png", "_con.png"), ("a. .", "a"), ("NUL", "_NUL")] {
        let wanted = if cfg!(windows) { windows } else { given };
        assert_eq!(name(save(given).unwrap()), wanted);
        assert!(inner.join("attachments").join(wanted).is_file() || setting("notesAttachments", "attachments") != "attachments");
    }
    // The folders for both may be links that lead out of the folder.
    let folder = |path: &Path| path.parent().unwrap().to_path_buf();
    for dir in [folder(&path), folder(Path::new(saved.get("path").as_str().unwrap()))] {
        fs::remove_dir_all(&dir).unwrap();
        link(root.join("out"), &dir);
    }
    assert!(daily("2026-01-05", 0).is_err() && save("pic.png").is_err());
    assert_eq!(fs::read_dir(root.join("out")).unwrap().count(), 1);
}

#[test]
fn reads_odd_text_and_long_lines() {
    let parts = ["[[", "]]", "](", "[", ")", "`", "```", "\\", "|", "#", "^", "!", "<", ">", "- ", "\r\n", "\n", "---\n", "\u{feff}", "\u{3000}", "é", "😀", "%", "%2", "a.md", ": ", "\"", "'", ",", "{", " ^a", "\0"];
    let mut n = 7usize;
    for _ in 0..3000 {
        let text: String = (0..30).map(|_| { n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); parts[(n >> 33) % parts.len()] }).collect();
        for text in [text.clone(), format!("---\nk: {text}\n---\n")] {
            let note = Note::parse(Path::new("/"), Path::new("/a.md"), 0, 0, text.clone());
            assert!(note.links.iter().all(|l| l.markdown || text[l.name.clone()] == l.target));
            let props = note.props.into_iter().filter(|(_, v)| !v.is_null()).collect();
            assert_eq!(set_properties(&text, &props), text);
        }
    }
    let started = std::time::Instant::now();
    for part in ["[[a]] ", "[[a", "](", "[a](b.md) ", "`` ` ", "[", "<a `b` [[c]]", "[x](<", "- "] {
        Note::parse(Path::new("/"), Path::new("/a.md"), 0, 0, part.repeat(300_000 / part.len()));
    }
    assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
}

#[test]
fn the_index_goes_on_after_a_panic() {
    let root = vault("panic", &[("a.md", "[[b]]"), ("b.md", "")]);
    let _ = std::panic::catch_unwind(|| with(&root, |_| -> Result<(), String> { panic!("a panic on purpose") }));
    assert_eq!(call("backlinks", obj! { "root" => s(&root), "path" => s(&root.join("b.md")) }).as_arr().unwrap().len(), 1);
}

#[test]
fn renaming_a_note_changes_its_cards_in_canvases_and_nothing_else() {
    let board = "{\n\t\"nodes\":[\n\t\t{\"id\":\"1\",\"type\":\"file\",\"file\":\"a/Old one.md\",\"later\":[1.50]},\n\t\t{\"id\":\"2\",\"type\":\"file\",\"file\" : \"Old one.md\"},\n\t\t{\"id\":\"3\",\"type\":\"text\",\"text\":\"\\\"file\\\":\\\"a/Old one.md\\\"\"}\n\t],\"edges\":[]\n}\n";
    let v = vault("cards", &[
        ("a/Old one.md", "one"), ("Old one.md", "another"), ("Board.canvas", board),
        ("Broken.canvas", "{\"file\":\"a/Old one.md\""), ("Other.canvas", "{\"nodes\":[]}"),
    ]);
    let new = if cfg!(windows) { "b/New 'q' é.md" } else { "b/New \"q\" é.md" };
    let answer = call("rename", obj! { "root" => s(&v), "from" => "a/Old one.md", "to" => new });
    assert_eq!(answer.get("changed").as_arr().unwrap().len(), 1, "{answer}");
    // Only the one card has another file: spaces, numbers, order and the text of the last card are as before.
    let wanted = board.replacen("\"a/Old one.md\"", &Json::from(new).to_string(), 1);
    assert_eq!(fs::read_to_string(v.join("Board.canvas")).unwrap(), wanted);
    assert_eq!(fs::read_to_string(v.join("Broken.canvas")).unwrap(), "{\"file\":\"a/Old one.md\"");
    assert!(v.join(new).exists());
}

#[test]
fn a_rename_that_fails_puts_canvases_back_too() {
    let board = "{\"nodes\":[{\"id\":\"1\",\"type\":\"file\",\"file\":\"Old.md\"}]}";
    let v = vault("cards back", &[("Old.md", "x"), ("a.md", "[[Old]]"), ("A.canvas", board), ("B.canvas", board)]);
    let write = |p: &Path, text: &[u8]| if p.ends_with("B.canvas") { Err("the disk is full".into()) } else { files::write_atomic(p, text) };
    let why = move_note(&v, &v.join("Old.md"), &v.join("New.md"), &write).unwrap_err();
    assert!(why.contains("the disk is full") && why.ends_with("Nothing was changed"), "{why}");
    assert_eq!(fs::read_to_string(v.join("A.canvas")).unwrap(), board);
    assert_eq!(fs::read_to_string(v.join("a.md")).unwrap(), "[[Old]]");
    assert!(v.join("Old.md").exists() && !v.join("New.md").exists());
}

#[test]
fn now_is_the_local_time() {
    let n = now();
    assert!((2026..2200).contains(&n.y) && (1..=12).contains(&n.m) && (1..=31).contains(&n.d) && n.hour < 24 && n.min < 60, "{n:?}");
    // Nowhere is the clock more than 14 hours away from UTC.
    let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64 / 60;
    let here = (days(n.y, n.m, n.d) * 24 + n.hour) * 60 + n.min;
    assert!((here - utc).abs() <= 14 * 60 + 1, "{n:?}");
}

#[cfg(windows)]
#[test]
fn only_paths_in_the_folder_are_read() {
    let root = vault("windows paths", &[("in/a.md", "# A"), ("out.md", "")]);
    let inner = root.join("in");
    fs::write(inner.join("a.md:b.md"), "hidden").unwrap();
    for path in ["a.md:b.md", "..\\out.md", "C:a.md", "\\a.md", "NUL.md", "//localhost/C$/a.md"] {
        assert!(handle("note", &obj! { "root" => s(&inner), "path" => path }).is_err(), "{path}");
    }
    for path in ["a.md", "A.md", ".\\a.md", &s(&inner.join("a.md")), &s(&inner.join("a.md")).replace('/', "\\")] {
        assert_eq!(call("note", obj! { "root" => s(&inner), "path" => path }).get("title").as_str(), Some("a"), "{path}");
    }
    // All paths in answers have slashes.
    let graph = call("graph", obj! { "root" => s(&root) });
    let node = graph.get("nodes").as_arr().unwrap().iter().find(|n| n.get("title").as_str() == Some("a")).unwrap().clone();
    assert_eq!((node.get("id").as_str(), node.get("folder").as_str()), (Some(&*format!("{}/in/a.md", s(&root))), Some("in")));
}
