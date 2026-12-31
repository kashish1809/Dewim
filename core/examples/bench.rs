//! Times the commands that go over a whole folder or its history, as the app calls them.
//!   cargo run --release --example bench -- /path/to/a/big/repository [command...]
//! Set XDG_CONFIG_HOME to an empty folder: the repository is trusted there for the tests.

use dewim_core::{dispatch, obj, Json};
use std::time::Instant;

fn main() {
    let mut args = std::env::args().skip(1);
    let root = std::fs::canonicalize(args.next().expect("a folder")).unwrap().to_string_lossy().into_owned();
    let only: Vec<String> = args.collect();
    dispatch("trust.set", &obj! { "root" => &*root, "trusted" => true }).unwrap();
    let refs = dispatch("graph.refs", &obj! { "root" => &*root }).unwrap();
    let tips: Vec<Json> = refs.get("refs").as_arr().unwrap_or(&[]).iter().map(|r| r.get("hash").clone()).collect();
    let big = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.is_file()).unwrap();
    let file = std::fs::read_to_string(format!("{root}/src/nvim/eval.c")).ok().map(|_| format!("{root}/src/nvim/eval.c")).unwrap_or(big.to_string_lossy().into());

    let cases: Vec<(&str, &str, Json)> = vec![
        ("files.list", "files.list", obj! { "path" => &*root }),
        ("search.files", "search.files", obj! { "root" => &*root }),
        ("search.text plain", "search.text", obj! { "root" => &*root, "query" => "return" }),
        ("search.text word", "search.text", obj! { "root" => &*root, "query" => "int", "word" => true }),
        ("search.text rare", "search.text", obj! { "root" => &*root, "query" => "nvim_buf_set_lines" }),
        ("git.status", "git.status", obj! { "root" => &*root }),
        ("git.log 1000", "git.log", obj! { "root" => &*root, "limit" => 1000 }),
        ("git.blame", "git.blame", obj! { "root" => &*root, "path" => &*file, "line" => 2000 }),
        ("graph.refs", "graph.refs", obj! { "root" => &*root }),
        ("graph.page 500", "graph.page", obj! { "root" => &*root, "tips" => tips.clone(), "limit" => 500, "skip" => 0 }),
        ("graph.page 5000", "graph.page", obj! { "root" => &*root, "tips" => tips.clone(), "limit" => 5000, "skip" => 0 }),
        ("graph.search", "graph.search", obj! { "root" => &*root, "tips" => tips.clone(), "text" => "fix" }),
        ("graph.search rare", "graph.search", obj! { "root" => &*root, "tips" => tips.clone(), "text" => "justin" }),
        ("graph.history", "graph.history", obj! { "root" => &*root, "path" => &*file }),
        ("testing.find", "testing.find", obj! { "root" => &*root }),
    ];
    for (name, cmd, a) in cases {
        if !only.is_empty() && !only.iter().any(|o| name.starts_with(o.as_str())) {
            continue;
        }
        let mut times = Vec::new();
        let mut size = 0;
        for _ in 0..5 {
            let start = Instant::now();
            let out = dispatch(cmd, &a);
            times.push(start.elapsed().as_secs_f64() * 1000.0);
            match out {
                Ok(v) => size = v.to_string().len(),
                Err(e) => {
                    println!("{name:<20} error: {}", e.chars().take(120).collect::<String>());
                    break;
                }
            }
        }
        times.sort_by(f64::total_cmp);
        if times.len() == 5 {
            println!("{name:<20} {:>9.1} ms  (min {:>8.1})  {:>9} bytes", times[2], times[0], size);
        }
    }
}
