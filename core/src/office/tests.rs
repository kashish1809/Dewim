//! The save flow against a stand-in for the document server, and real
//! conversions when LibreOffice is installed.

use super::*;
use std::sync::Once;

/// What the stand-in serves as the edited document.
static EDITED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

/// How the stand-in answers commands.
static COMMAND_ERROR: AtomicUsize = AtomicUsize::new(0);

fn setup() -> PathBuf {
    static ONCE: Once = Once::new();
    let base = std::env::temp_dir().join(format!("dewim-office-{}", std::process::id()));
    ONCE.call_once(|| {
        fs::create_dir_all(&base).unwrap();
        std::env::set_var("XDG_CONFIG_HOME", base.join("config"));
        std::env::set_var("XDG_CACHE_HOME", base.join("cache dir"));
    });
    fs::canonicalize(base).unwrap()
}

fn fake_document_server() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    DS_PORT.store(l.local_addr().unwrap().port(), Ordering::SeqCst);
    thread::spawn(move || {
        for s in l.incoming().flatten() {
            let req = http::read_request(&s).unwrap();
            let target = req.first.split(' ').nth(1).unwrap().to_string();
            if target == "/healthcheck" {
                http::reply(&s, 200, "text/plain", b"true");
            } else if target == "/command" {
                let body = Json::parse(std::str::from_utf8(&req.body).unwrap()).unwrap();
                let p = crypto::verify(body.get("token").as_str().unwrap(), &secret().unwrap().0).unwrap();
                assert_eq!((p.get("c").as_str(), p.get("operation").as_str()), (Some("forcesave"), Some("command")));
                let code = COMMAND_ERROR.load(Ordering::SeqCst);
                http::reply(&s, 200, "application/json", obj! { "error" => code as i64 }.to_string().as_bytes());
                if code != 0 {
                    continue;
                }
                let (key, mark) = (p.get("key").as_str().unwrap().to_string(), p.get("userdata").clone());
                thread::spawn(move || {
                    // A save made with the editor's own button ends first: not the one waited for.
                    *lock(&EDITED) = b"button".to_vec();
                    assert_eq!(post(&with(result(6, &key, "docx"), "forcesavetype", 1.into()), true), r#"{"error":0}"#);
                    thread::sleep(Duration::from_millis(100));
                    *lock(&EDITED) = b"new text".to_vec();
                    let msg = with(with(result(6, &key, "docx"), "forcesavetype", 0.into()), "userdata", mark);
                    assert_eq!(post(&msg, true), r#"{"error":0}"#);
                });
            } else if target == "/cache/out?md5=a" {
                // In two chunks, as nginx may send it.
                let data = lock(&EDITED).clone();
                let (a, b) = data.split_at(data.len() / 2);
                let mut out = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
                for c in [a, b] {
                    out.extend(format!("{:x}\r\n", c.len()).bytes());
                    out.extend_from_slice(c);
                    out.extend(b"\r\n");
                }
                out.extend(b"0\r\n\r\n");
                (&s).write_all(&out).unwrap();
            } else {
                http::reply(&s, 404, "text/plain", b"");
            }
        }
    });
}

fn result(status: i64, key: &str, kind: &str) -> Json {
    obj! { "status" => status, "key" => key, "filetype" => kind, "url" => "http://elsewhere.invalid/cache/out?md5=a" }
}

fn with(mut msg: Json, key: &str, value: Json) -> Json {
    if let Json::Obj(m) = &mut msg {
        m.insert(key.into(), value);
    }
    msg
}

fn callback_target() -> (u16, String) {
    let st = lock(&STATE);
    let x = st.as_ref().unwrap();
    (x.port, format!("/callback/{}/{}", x.token, x.docs.keys().next().unwrap()))
}

/// Report to Dewim as the document server does, signed in the body or a header.
fn post(msg: &Json, in_body: bool) -> String {
    let (port, target) = callback_target();
    let secret = secret().unwrap().0;
    let (body, auth) = if in_body {
        (obj! { "token" => crypto::sign(msg, &secret) }.to_string(), String::new())
    } else {
        let t = crypto::sign(&obj! { "payload" => msg.clone() }, &secret);
        (msg.to_string(), format!("Authorization: Bearer {t}\r\n"))
    };
    send(port, &format!("POST {target} HTTP/1.1\r\n{auth}Content-Length: {}\r\n\r\n{body}", body.len())).1
}

fn send(port: u16, text: &str) -> (String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(text.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head.split(' ').nth(1).unwrap().to_string(), body.to_string())
}

fn key() -> String {
    lock(&STATE).as_ref().unwrap().docs.values().next().unwrap().key.clone()
}

#[test]
fn edit_and_save() {
    let dir = setup().join("edit");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a <script> b.docx");
    fs::write(&file, "old").unwrap();
    let arg = obj! { "path" => file.to_string_lossy().into_owned() };
    fake_document_server();

    let url = handle("open", &arg).unwrap().get("url").as_str().unwrap().to_string();
    let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port, page) = rest.split_once('/').unwrap();
    let port: u16 = port.parse().unwrap();

    // The page: a signed config, and no way out of the script element.
    let (code, html) = send(port, &format!("GET /{page} HTTP/1.1\r\n\r\n"));
    assert_eq!(code, "200");
    assert!(!html.contains("a <script>"));
    let line = html.lines().find(|l| l.starts_with("const config = ")).unwrap();
    let config = Json::parse(line.trim_start_matches("const config = ").trim_end_matches(';')).unwrap();
    let signed = crypto::verify(config.get("token").as_str().unwrap(), &secret().unwrap().0).unwrap();
    assert_eq!(signed.get("document"), config.get("document"));
    assert_eq!(signed.get("documentType").as_str(), Some("word"));

    // The file itself, only with the right token and id.
    let target = page.replace("editor/", "file/");
    assert_eq!(send(port, &format!("GET /{target} HTTP/1.1\r\n\r\n")), ("200".into(), "old".into()));
    assert_eq!(send(port, &format!("GET /{target}0 HTTP/1.1\r\n\r\n")).0, "404");
    let id = page.rsplit('/').next().unwrap();
    assert_eq!(send(port, &format!("GET /file/{}/{id} HTTP/1.1\r\n\r\n", "0".repeat(48))).0, "404");
    assert_eq!(send(port, "GET /etc/passwd HTTP/1.1\r\n\r\n").0, "404");
    assert_eq!(send(port, &format!("POST /{target} HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n")).0, "400");

    // Ctrl+S: forced save, same session.
    let first = key();
    handle("save", &arg).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new text");
    assert_eq!(key(), first);

    // Nothing new is fine; a session the server lost is not.
    COMMAND_ERROR.store(4, Ordering::SeqCst);
    handle("save", &arg).unwrap();
    COMMAND_ERROR.store(1, Ordering::SeqCst);
    assert!(handle("save", &arg).unwrap_err().contains("no longer"));

    // Unsigned or wrongly signed reports change nothing.
    *lock(&EDITED) = b"evil".to_vec();
    let msg = result(2, &first, "docx").to_string();
    let (_, target) = callback_target();
    let (_, body) = send(port, &format!("POST {target} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{msg}", msg.len()));
    assert!(body.contains("bad signature"), "{body}");
    assert_eq!(fs::read(&file).unwrap(), b"new text");

    // Nor does a token the server made for a download.
    let other = with(with(obj! {}, "payload", result(2, &first, "docx")), "operation", "download".into());
    assert!(post(&other, true).contains("bad signature"));
    assert_eq!(fs::read(&file).unwrap(), b"new text");

    // Editing and closing without changes don't save.
    for s in [1, 4] {
        assert_eq!(post(&obj! { "status" => s, "key" => &first }, true), r#"{"error":0}"#);
    }
    assert_eq!(fs::read(&file).unwrap(), b"new text");

    // Closed with nothing new since the forced save: not written again, new key.
    COMMAND_ERROR.store(0, Ordering::SeqCst);
    handle("save", &arg).unwrap();
    *lock(&EDITED) = b"again".to_vec();
    let unchanged = |key: &str| with(result(2, key, "docx"), "notmodified", true.into());
    assert_eq!(post(&unchanged(&first), true), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"new text");
    let first = key();
    // But written when this session's forced save never arrived.
    *lock(&EDITED) = b"was missing".to_vec();
    assert_eq!(post(&unchanged(&first), true), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"was missing");
    let first = key();

    // Closed with changes: saved, and the next session gets a new key.
    *lock(&EDITED) = b"final".to_vec();
    assert_eq!(post(&result(2, &first, "docx"), false), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"final");
    let second = key();
    assert_ne!(second, first);

    // A failed download is reported, not swallowed.
    let bad = obj! { "status" => 2, "key" => &second, "url" => "http://x/missing" };
    assert!(post(&bad, true).contains("\"error\":1"));
    assert_eq!(fs::read(&file).unwrap(), b"final");
    assert_eq!(key(), second);

    // A report from an old session goes next to the file, not over it.
    *lock(&EDITED) = b"late".to_vec();
    assert_eq!(post(&result(2, &first, "docx"), true), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"final");
    assert_eq!(key(), second);
    let copies = || fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("saved copy")).count();
    assert_eq!(copies(), 1);

    // Closed with "don't save": the final report is ignored.
    handle("discard", &arg).unwrap();
    assert_eq!(post(&result(2, &second, "docx"), true), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"final");
    assert_eq!(copies(), 1);
    assert_ne!(key(), second);

    // Changed by another program while open: both versions are kept.
    thread::sleep(Duration::from_millis(20));
    fs::write(&file, "outside").unwrap();
    assert_eq!(post(&result(2, &key(), "docx"), true), r#"{"error":0}"#);
    assert_eq!(fs::read(&file).unwrap(), b"outside");
    assert_eq!(copies(), 2);
}

#[test]
fn docker_errors_give_commands() {
    assert_eq!(docker_problem("docker is not installed").unwrap().0, "missing");
    let denied = "permission denied while trying to connect to the Docker daemon socket";
    assert_eq!(docker_problem(denied).unwrap().0, "denied");
    assert_eq!(docker_problem("failed to connect to the docker API at unix:///x").unwrap().0, "stopped");
    assert!(docker_problem("No such image").is_none());
}

#[test]
fn secret_is_private_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    let dir = setup();
    let a = secret().unwrap().0;
    assert_eq!(secret().unwrap(), (a, false));
    let mode = fs::metadata(dir.join("config/dewim/onlyoffice-secret")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn converts_and_caches() {
    if !on_path("soffice") {
        return;
    }
    let dir = setup();
    let file = dir.join("-t é.rtf");
    fs::write(&file, r"{\rtf1\ansi Hello from Dewim}").unwrap();
    let arg = obj! { "path" => file.to_string_lossy().into_owned() };
    let out = handle("preview", &arg).unwrap();
    let pdf = PathBuf::from(out.get("pdf").as_str().unwrap());
    assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF"));
    let made = files::mtime(&pdf);
    assert_eq!(handle("preview", &arg).unwrap(), out);
    assert_eq!(files::mtime(&pdf), made);
}

#[test]
fn slow_programs_are_stopped() {
    let t = Instant::now();
    assert!(run(Command::new("sh").args(["-c", "sleep 20 & sleep 20"]), 1).unwrap_err().contains("too long"));
    assert!(t.elapsed() < Duration::from_secs(5));
}
