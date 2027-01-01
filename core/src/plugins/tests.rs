use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};
#[cfg(unix)]
use std::os::unix::fs::symlink;

#[cfg(windows)]
fn symlink(to: impl AsRef<Path>, at: impl AsRef<Path>) -> std::io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    if to.as_ref().is_dir() { symlink_dir(to, at) } else { symlink_file(to, at) }
}

struct Test {
    dir: PathBuf,
    place: Place,
}

impl Test {
    fn new(name: &str) -> Test {
        let dir = std::env::temp_dir().join(format!("dewim-plugins-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("open/sub")).unwrap();
        let dir = os::canonicalize(dir).unwrap();
        Test { place: Place { plugins: dir.join("cfg/plugins"), data: dir.join("cfg/plugin-data") }, dir }
    }
    fn p(&self, name: &str) -> String {
        path_text(&self.dir.join(name))
    }
    fn write(&self, name: &str, text: &str) {
        let file = self.dir.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    /// Install and allow a plugin with these further fields.
    fn plugin(&self, id: &str, more: &str) {
        self.place.handle("install", &obj! { "manifest" => manifest(id, "1.0", more), "code" => "1" }).unwrap();
    }
    fn state(&self, id: &str) -> (String, bool) {
        let all = self.place.handle("list", &Json::Null).unwrap();
        let p = all.get("plugins").as_arr().unwrap().iter().find(|p| p.get("id").as_str() == Some(id)).unwrap().clone();
        (p.get("state").as_str().or(p.get("error").as_str()).unwrap().into(), p.get("on") == &Json::Bool(true))
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn manifest(id: &str, version: &str, more: &str) -> String {
    format!(r#"{{"id":"{id}","name":"A","version":"{version}","dewim":1{more}}}"#)
}

const FILES: &str = r#","permissions":["files:read","files:write"]"#;

#[test]
fn nothing_runs_until_it_is_allowed_and_a_change_asks_again() {
    let t = Test::new("allow");
    let id = |id: &str| obj! { "id" => id };
    t.write("cfg/plugins/a/plugin.json", &manifest("a", "1.0", ""));
    t.write("cfg/plugins/a/main.js", "one");
    assert_eq!(t.state("a"), ("new".into(), false));
    // Turning it on isn't the same as allowing it.
    t.place.handle("set", &obj! { "id" => "a", "on" => true }).unwrap();
    assert!(t.place.handle("start", &id("a")).is_err());

    let seen = t.place.handle("review", &id("a")).unwrap();
    assert!(seen.get("before").is_null());
    let allow = |code: &str| t.place.handle("allow", &obj! { "id" => "a", "manifest" => manifest("a", "1.0", ""), "code" => code });
    assert!(allow("two").is_err(), "only what is in the folder can be allowed");
    allow("one").unwrap();
    assert_eq!(t.state("a"), ("ok".into(), true));
    assert_eq!(t.place.handle("start", &id("a")).unwrap().get("code").as_str(), Some("one"));

    for change in [("main.js", "one "), ("plugin.json", &manifest("a", "1.0", r#","permissions":["clipboard"]"#))] {
        let file = format!("cfg/plugins/a/{}", change.0);
        let before = fs::read_to_string(t.p(&file)).unwrap();
        t.write(&file, change.1);
        assert_eq!(t.state("a").0, "changed");
        assert!(t.place.handle("start", &id("a")).is_err());
        t.write(&file, &before);
        assert_eq!(t.state("a").0, "ok");
    }
    t.place.handle("set", &obj! { "id" => "a", "on" => false }).unwrap();
    assert!(t.place.handle("start", &id("a")).is_err() && t.place.handle("keys", &id("a")).is_err());
}

#[test]
fn broken_plugins_say_what_is_wrong() {
    let t = Test::new("broken");
    t.write("cfg/plugins/empty/x", "");
    t.write("cfg/plugins/other/plugin.json", &manifest("a", "1", ""));
    t.write("cfg/plugins/other/main.js", "");
    t.write("cfg/plugins/big/plugin.json", &manifest("big", "1", ""));
    t.write("cfg/plugins/big/main.js", &"x".repeat(MAX_CODE as usize + 1));
    t.write("cfg/plugins/Bad Name/plugin.json", "{}");
    t.write("cfg/plugins/pipe/plugin.json", &manifest("pipe", "1", ""));
    #[cfg(unix)]
    assert!(os::command("mkfifo").arg(t.p("cfg/plugins/pipe/main.js")).status().unwrap().success());
    #[cfg(windows)]
    fs::create_dir(t.p("cfg/plugins/pipe/main.js")).unwrap();
    for (id, why) in [("empty", "missing"), ("other", "same"), ("big", "too large"), ("Bad Name", "small letters"), ("pipe", "not a file")] {
        assert!(t.state(id).0.contains(why), "{id}: {}", t.state(id).0);
    }
    for id in ["..", "../open", "a/b", "", "/etc"] {
        for cmd in ["review", "start", "set", "remove", "open_folder", "load", "create"] {
            assert!(t.place.handle(cmd, &obj! { "id" => id, "key" => "x", "name" => "x" }).is_err(), "{cmd} {id}");
        }
    }
    assert!(t.dir.join("open/sub").exists());
}

#[test]
fn installs_replaces_creates_and_removes() {
    let t = Test::new("install");
    t.write("from/plugin.json", &manifest("a", "1.0", ""));
    t.write("from/main.js", "one");
    t.write("from/more.js", "left out");
    let take = |from: &str| t.place.handle("take", &obj! { "folder" => t.p(from) });
    let seen = take("from").unwrap();
    assert!(seen.get("before").is_null() && !t.dir.join("cfg/plugins/a").exists());
    t.place.handle("install", &seen).unwrap();
    assert_eq!(t.state("a"), ("ok".into(), true));
    assert!(!t.dir.join("cfg/plugins/a/more.js").exists());
    assert_eq!(take("from").unwrap().get("before").get("version").as_str(), Some("1.0"));
    assert!(take("open").is_err());

    // A plugin that is linked to where it is made is never overwritten.
    t.write("work/plugin.json", &manifest("linked", "1.0", ""));
    t.write("work/main.js", "mine");
    symlink(t.p("work"), t.p("cfg/plugins/linked")).unwrap();
    assert_eq!(t.state("linked").0, "new");
    let other = obj! { "manifest" => manifest("linked", "2.0", ""), "code" => "theirs" };
    assert!(t.place.handle("install", &other).unwrap_err().contains("link"));
    assert_eq!(fs::read_to_string(t.p("work/main.js")).unwrap(), "mine");

    let made = t.place.handle("create", &obj! { "id" => "mine", "name" => "My \"own\"" }).unwrap();
    assert!(made.as_arr().unwrap().iter().all(|p| Path::new(p.as_str().unwrap()).is_file()));
    assert_eq!(t.state("mine"), ("ok".into(), true));
    assert!(t.place.flag("mine", "dev") && !t.place.flag("a", "dev"));
    assert!(t.place.handle("create", &obj! { "id" => "mine", "name" => "x" }).is_err());
}

#[test]
fn files_stay_inside_the_folder() {
    let t = Test::new("inside");
    t.plugin("a", FILES);
    t.plugin("reader", r#","permissions":["files:read"]"#);
    t.plugin("none", "");
    t.write("secret.txt", "secret");
    t.write("open/ä b.txt", "text\r\nno end");
    t.write("open/.git/config", "[core]");
    symlink(t.p("secret.txt"), t.p("open/link.txt")).unwrap();
    symlink(&t.dir, t.p("open/up")).unwrap();
    symlink(t.p("open/.git"), t.p("open/history")).unwrap();
    symlink(t.p("nowhere"), t.p("open/broken")).unwrap();
    symlink(t.p("open/ä b.txt"), t.p("open/fine")).unwrap();
    let root = t.p("open");
    let ask = |cmd: &str, id: &str, path: &str| t.place.handle(cmd, &obj! { "id" => id, "root" => root.as_str(), "path" => path, "text" => "new" });

    assert_eq!(ask("read", "a", "ä b.txt").unwrap().as_str(), Some("text\r\nno end"));
    assert!(ask("read", "reader", "fine").is_ok());
    let absolute = t.p("open/ä b.txt");
    for bad in [
        "../secret.txt", "sub/../../secret.txt", "/etc/passwd", &absolute, "link.txt", "up/secret.txt", "broken", ".git/config", ".GIT/config", ".git/hooks/post-commit",
        "history/config", "up/open/.git/config", "sub/.git", "", ".", "./ä b.txt", "a\0b", "up/cfg/plugin-data/a/state.json",
    ] {
        for cmd in ["read", "write", "path"] {
            assert!(ask(cmd, "a", bad).is_err(), "{cmd} {bad:?}");
        }
    }
    assert_eq!(fs::read_to_string(t.p("secret.txt")).unwrap(), "secret");
    assert!(!t.dir.join("nowhere").exists() && !t.dir.join("open/.git/hooks").exists());

    ask("write", "a", "sub/new.txt").unwrap();
    ask("write", "a", "fine").unwrap(); // a link that stays inside
    assert_eq!(fs::read_to_string(t.p("open/ä b.txt")).unwrap(), "new");
    assert!(ask("write", "a", "missing/new.txt").unwrap_err().contains("no folder"));
    assert!(ask("write", "reader", "x").unwrap_err().contains("files:write") && ask("read", "none", "ä b.txt").is_err());

    // Dewim's own folder, opened as the project, would let a plugin allow itself everything.
    let own = |path: &str| t.place.handle("write", &obj! { "id" => "a", "root" => t.p("cfg"), "path" => path, "text" => "{}" });
    assert!(own("plugin-data/none/state.json").is_err() && own("settings.json").is_err());
    let git = t.place.handle("read", &obj! { "id" => "a", "root" => t.p("open/.git"), "path" => "config" });
    assert!(git.is_err());

    #[cfg(unix)]
    assert!(os::command("mkfifo").arg(t.p("open/pipe")).status().unwrap().success());
    assert!(ask("read", "a", "pipe").is_err());
    t.place.handle("set", &obj! { "id" => "a", "on" => false }).unwrap();
    assert!(ask("read", "a", "ä b.txt").unwrap_err().contains("off"));
}

#[cfg(windows)]
#[test]
fn files_stay_inside_the_folder_on_windows() {
    let t = Test::new("inside-windows");
    t.plugin("a", FILES);
    t.write("secret.txt", "secret");
    t.write("open/a.txt", "text");
    t.write("open/.git/config", "[core]");
    let ask = |cmd: &str, path: &str| t.place.handle(cmd, &obj! { "id" => "a", "root" => t.p("open"), "path" => path, "text" => "new" });
    let native = t.p("open").replace('/', r"\");
    let (drive, rest) = native.split_once(':').unwrap();
    let share = format!(r"\\localhost\{drive}${rest}\a.txt");
    let verbatim = format!(r"\\?\{native}\a.txt");
    let (absolute, no_drive, drive_only) = (format!(r"{native}\a.txt"), format!(r"{rest}\a.txt"), format!("{drive}:a.txt"));
    for bad in [
        &*absolute, &no_drive, &drive_only, &share, &verbatim, r"\a.txt", r"..\secret.txt", r"sub\..\..\secret.txt", r"sub/..\../secret.txt", "C:", "C:.", "Z:a.txt",
        r"\\.\CON", r"\\.\C:\Windows\win.ini", r"\\.\pipe\x", r"\??\C:\x", "CON", "NUL", "nul.txt", r"sub\aux", "sub/COM1", "LPT1.log", "NUL/x", "CONIN$",
        "a.txt:b", "a.txt::$DATA", ".:b", "sub:b", "sub::$INDEX_ALLOCATION/x", "a.txt.", "a.txt ", "sub./x", "sub /x", "...", "a?.txt", "a*", "a|b", "a\"b", "a\nb",
        r".git\config", r".GIT\config", ".git./config", ".git /config", ".git::$INDEX_ALLOCATION/config", "GIT~1/config", r"sub\.git",
    ] {
        for cmd in ["read", "write", "path"] {
            assert!(ask(cmd, bad).is_err(), "{cmd} {bad:?}");
        }
    }
    assert_eq!(fs::read_to_string(t.p("secret.txt")).unwrap(), "secret");
    assert_eq!(fs::read_to_string(t.p("open/a.txt")).unwrap(), "text");
    assert_eq!(fs::read_to_string(t.p("open/.git/config")).unwrap(), "[core]");

    // Either slash, and the same file whatever its case.
    ask("write", r"sub\new.txt").unwrap();
    assert_eq!(ask("read", "SUB/NEW.TXT").unwrap().as_str(), Some("new"));
    assert_eq!(ask("path", r"sub\new.txt").unwrap().as_str(), Some(&*t.p("open/sub/new.txt")));

    // A junction needs no rights to make, and leads out like any link.
    let made = os::command("cmd").args(["/D", "/C", "mklink", "/J", "open\\out", "cfg"]).current_dir(&t.dir).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    assert!(ask("read", "out/plugin-data/a/state.json").is_err() && ask("write", "out/x.txt").is_err() && !t.dir.join("cfg/x.txt").exists());

    // The same rules for the folder of a plugin.
    for id in ["con", "nul", "com1"] {
        assert!(t.place.handle("create", &obj! { "id" => id, "name" => "x" }).is_err(), "{id}");
    }
}

#[test]
fn storage_is_each_plugins_own() {
    let t = Test::new("store");
    t.plugin("a", "");
    t.plugin("b", "");
    let save = |id: &str, key: &str, value: Json| t.place.handle("save", &obj! { "id" => id, "key" => key, "value" => value });
    let load = |id: &str, key: &str| t.place.handle("load", &obj! { "id" => id, "key" => key }).unwrap();
    let value = obj! { "__proto__" => obj! { "x" => 1 }, "ü" => vec![1, 2] };
    save("a", "__proto__", value.clone()).unwrap();
    assert_eq!((load("a", "__proto__"), load("b", "__proto__")), (value, Json::Null));
    save("a", "../b", 1.into()).unwrap(); // only a name
    assert_eq!(t.place.handle("keys", &obj! { "id" => "a" }).unwrap(), Json::from(vec!["../b", "__proto__"]));
    save("a", "../b", Json::Null).unwrap();
    assert!(save("a", "big", "x".repeat(MAX_STORE).into()).is_err());
    assert_eq!(t.place.handle("keys", &obj! { "id" => "a" }).unwrap(), Json::from(vec!["__proto__"]));

    // Many at once, and none is lost.
    thread::scope(|s| {
        for i in 0..20 {
            let save = &save;
            s.spawn(move || save("b", &format!("k{i}"), i.into()).unwrap());
        }
    });
    assert_eq!(t.place.handle("keys", &obj! { "id" => "b" }).unwrap().as_arr().unwrap().len(), 20);
}

#[test]
fn runs_only_the_programs_that_are_listed() {
    let t = Test::new("run");
    t.plugin("a", r#","permissions":["run"],"programs":["cat","pwd","cmd","sleep","no-such-program"]"#);
    let run = |program: &str, args: Vec<&str>, input: &str, secs: i32| t.place.run(&obj! { "id" => "a", "root" => t.p("open"), "program" => program, "args" => args, "input" => input, "seconds" => secs });
    let out = run("cat", vec!["-", "$(echo no); x"], "ä\n", 5).unwrap();
    assert_eq!((out.get("code").as_i64(), out.get("stdout").as_str()), (Some(1), Some("ä\n")));
    assert!(out.get("stderr").as_str().unwrap().contains("$(echo no); x"), "no shell reads the arguments");
    // The one of Git on Windows writes paths its own way.
    let here = if cfg!(windows) { run("cmd", vec!["/D", "/C", "cd"], "", 5) } else { run("pwd", vec![], "", 5) }.unwrap();
    assert_eq!(Path::new(here.get("stdout").as_str().unwrap().trim()), Path::new(&t.p("open")));
    for bad in ["sh", "/bin/cat", "../cat", "cat ", ""] {
        assert!(run(bad, vec![], "", 5).unwrap_err().contains("programs"), "{bad}");
    }
    assert!(run("no-such-program", vec![], "", 5).unwrap_err().contains("not installed"));
    assert!(run("cat", vec!["/dev/zero"], "", 20).unwrap_err().contains("too much"));
    assert!(run("sleep", vec!["20"], "", 1).unwrap_err().contains("too long"));
    // Turning a plugin off ends what it started.
    thread::scope(|s| {
        let slow = s.spawn(|| run("sleep", vec!["20"], "", 60));
        // A stop that comes before the program has started stops nothing, so stop until it ends.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !slow.is_finished() && std::time::Instant::now() < end {
            t.place.handle("stop", &obj! { "id" => "a" }).unwrap();
            thread::sleep(std::time::Duration::from_millis(50));
        }
        assert_eq!(slow.join().unwrap().unwrap_err(), tool::STOPPED);
    });
    // This folder isn't trusted.
    let a = obj! { "id" => "a", "root" => t.p("open"), "program" => "cat" };
    assert!(t.place.handle("run", &a).unwrap_err().contains("trusted"));
}

#[test]
fn the_network_is_only_what_is_listed() {
    // Answers with what it was asked. Nothing but this test may set the variable.
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    std::env::set_var("DEWIM_TEST_NETWORK", format!("http://{}", server.local_addr().unwrap()));
    thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut head = String::new();
            while r.read_line(&mut head).is_ok_and(|n| n > 2) {}
            let size = head.to_ascii_lowercase().split("content-length: ").nth(1).and_then(|v| v.lines().next()?.parse().ok()).unwrap_or(0);
            let mut body = vec![0; size];
            r.read_exact(&mut body).unwrap();
            let more = if head.contains("/away") { "Location: https://evil.example/x\r\n" } else { "Set-Cookie: a=1\r\nContent-Type: text/x\r\n" };
            let status = if head.contains("/away") { 302 } else { 200 };
            let text = if head.contains("/huge") { "x".repeat(MAX_OUTPUT as usize + 1) } else { format!("{head}{}", String::from_utf8(body).unwrap()) };
            let _ = write!(s, "HTTP/1.1 {status} X\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
        }
    });
    let t = Test::new("net");
    t.plugin("a", r#","permissions":["network"],"hosts":["api.example.com"]"#);
    t.plugin("none", "");
    let ask = |id: &str, url: &str, more: Json| {
        let Json::Obj(mut a) = more else { panic!() };
        a.extend([("id".into(), id.into()), ("url".into(), url.into())]);
        t.place.handle("fetch", &Json::Obj(a))
    };
    let header = |n: &str, v: &str| obj! { "headers" => vec![Json::from(vec![n, v])] };
    let get = ask("a", "https://api.example.com/x?q=%22#part", header("X-Key", "@/etc/passwd")).unwrap();
    assert_eq!((get.get("status").as_i64(), get.get("type").as_str()), (Some(200), Some("text/x")));
    let text = get.get("text").as_str().unwrap();
    assert!(text.starts_with("GET /api.example.com/x?q=%22 HTTP") && text.contains("x-key: @/etc/passwd\r\n"), "{text}");
    assert!(!get.to_string().to_lowercase().contains("cookie"));

    // A body that looks like curl's own settings or a file name stays a body.
    let body = "@/etc/passwd\"\nurl = \"https://evil.example\\\r\nä";
    let sent = ask("a", "https://api.example.com/", obj! { "method" => "POST", "body" => body }).unwrap();
    assert!(sent.get("text").as_str().unwrap().ends_with(&format!("\r\n\r\n{body}")), "{sent}");

    let away = ask("a", "https://api.example.com/away", obj! {}).unwrap();
    assert_eq!((away.get("status").as_i64(), away.get("redirect").as_str()), (Some(302), Some("https://evil.example/x")));
    assert!(ask("a", "https://api.example.com/huge", obj! {}).is_err());
    for bad in ["https://evil.example/", "https://example.com/", "https://api.example.com.evil.example/", "http://api.example.com/", "https://api.example.com@evil.example/", "file:///etc/passwd", "https://api.example.com:22/"] {
        assert!(ask("a", bad, obj! {}).is_err(), "{bad}");
    }
    for bad in [header("Cookie", "a=1"), header("Host", "evil.example"), header("X", "a\r\nCookie: b"), header("a b", "x"), header("", "x"), obj! { "method" => "GET\nurl = x" }, obj! { "method" => "POST", "body" => "a\0" }, obj! { "body" => "x" }] {
        assert!(ask("a", "https://api.example.com/", bad.clone()).is_err(), "{bad}");
    }
    assert!(ask("none", "https://api.example.com/", obj! {}).unwrap_err().contains("permission"));
}

#[test]
fn installing_from_git_runs_nothing() {
    let t = Test::new("git");
    t.write("repo/plugin.json", &manifest("a", "1.0", ""));
    t.write("repo/main.js", "from git");
    t.write("repo/.gitattributes", "* filter=evil\n");
    // No signing or hooks from this computer's git config.
    let git = |args: &[&str]| {
        let own = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"];
        let ok = os::command("git").args(["-C", &t.p("repo")]).args(own).args(args).output().unwrap();
        assert!(ok.status.success(), "{}", String::from_utf8_lossy(&ok.stderr));
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["commit", "-qm", "one"]);
    let url = format!("file://{}{}", if cfg!(windows) { "/" } else { "" }, t.p("repo"));
    let source = net::clone_with(&url, "file").unwrap();
    assert_eq!((source.code.as_str(), source.manifest), ("from git", manifest("a", "1.0", "")));
    assert!(net::clone_with(&url, "https").is_err());

    // A link in the repository is only its text here. Git on Windows makes none unless it is told to.
    #[cfg(unix)]
    {
        fs::remove_file(t.p("repo/main.js")).unwrap();
        symlink("/etc/passwd", t.p("repo/main.js")).unwrap();
        git(&["commit", "-qam", "two"]);
        assert_eq!(net::clone_with(&url, "file").unwrap().code, "/etc/passwd");
    }
    git(&["rm", "-q", "plugin.json"]);
    git(&["commit", "-qm", "three"]);
    assert!(net::clone_with(&url, "file").is_err_and(|e| e.contains("no plugin.json")));

    for bad in ["ext::sh -c x", "git@host:a/b.git", "http://a.example/x", "--upload-pack=x", "https://u:p@a.example/x", "/tmp", "file:///tmp"] {
        assert!(net::clone(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_examples_and_the_template_are_valid() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/plugins");
    let mut n = 0;
    for e in fs::read_dir(examples).unwrap().flatten() {
        let source = read_source(&e.path()).unwrap();
        assert_eq!(manifest::parse(&source.manifest).unwrap().get("id").as_str(), e.file_name().to_str());
        n += 1;
    }
    assert_eq!(n, 3);
}
