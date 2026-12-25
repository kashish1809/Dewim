//! Real conversions, when LibreOffice is installed.

use super::*;
use std::sync::Once;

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
