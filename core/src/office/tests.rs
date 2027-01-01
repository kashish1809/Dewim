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
    os::canonicalize(base).unwrap()
}

#[test]
fn folders_as_addresses() {
    #[cfg(unix)]
    assert_eq!(address(Path::new("/home/me/é a:b")), "file:///home/me/%C3%A9%20a%3Ab");
    #[cfg(windows)]
    {
        assert_eq!(address(Path::new(r"C:\Users\é b")), "file:///C:/Users/%C3%A9%20b");
        assert_eq!(address(Path::new("//server/share/x")), "file://server/share/x");
        // Windows has this one everywhere.
        assert!(registered(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\nothing like this").is_none());
        assert!(registered(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\WORDPAD.EXE").is_none_or(|p| p.is_absolute()));
    }
}

#[test]
fn converts_and_caches() {
    if soffice().is_none() {
        return;
    }
    let dir = setup();
    let file = dir.join("-t é.rtf");
    fs::write(&file, r"{\rtf1\ansi Hello from Dewim}").unwrap();
    let arg = obj! { "path" => os::path_text(&file) };
    let out = handle("preview", &arg).unwrap();
    let pdf = PathBuf::from(out.get("pdf").as_str().unwrap());
    assert!(fs::read(&pdf).unwrap().starts_with(b"%PDF"));
    let made = files::mtime(&pdf);
    assert_eq!(handle("preview", &arg).unwrap(), out);
    assert_eq!(files::mtime(&pdf), made);
}
