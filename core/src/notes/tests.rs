use super::*;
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
        let _ = fs::remove_dir_all(&self.0);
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
    p.to_string_lossy().into_owned()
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
    let _ = fs::remove_dir_all(&root);
}
