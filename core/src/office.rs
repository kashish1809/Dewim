//! Office documents: a read-only PDF of the document, made by LibreOffice.
//! Editing happens in the ONLYOFFICE desktop app (see onlyoffice.rs), and the
//! view follows the file when it is saved there.

use crate::{desktop_app, files, os, tool, Json, Res};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

pub(crate) mod crypto;

/// LibreOffice can't run twice with one profile.
static CONVERT: Mutex<()> = Mutex::new(());

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "preview" => preview(a.str_arg("path")?),
        _ => Err(format!("unknown command office.{cmd}")),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn home(var: &str, fallback: &str) -> Result<PathBuf, String> {
    os::own_folder(var, fallback).ok_or("HOME is not set".into())
}

/// LibreOffice's program. On Windows its installer leaves PATH alone, but notes the folder.
pub(crate) fn soffice() -> Option<PathBuf> {
    let found = desktop_app::find(&["soffice"]);
    #[cfg(windows)]
    let found = found.or_else(|| os::find_in("soffice.com", &[registered(r"SOFTWARE\LibreOffice\UNO\InstallPath")?]));
    found
}

/// The text that a program's installer left in the registry, for this user or for all.
#[cfg(windows)]
fn registered(key: &str) -> Option<PathBuf> {
    use std::{ffi::{c_void, OsString}, os::windows::ffi::OsStringExt, ptr};
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(root: *mut c_void, key: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, size: *mut u32) -> i32;
    }
    const USER: u32 = 0x8000_0001;
    const MACHINE: u32 = 0x8000_0002;
    const TEXT: u32 = 2; // RRF_RT_REG_SZ
    let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
    [USER, MACHINE].into_iter().find_map(|root| {
        let mut data = [0u16; 1024];
        let mut size = size_of_val(&data) as u32;
        // These two roots are fixed numbers, which Windows extends with their sign.
        let root = root as i32 as isize as *mut c_void;
        // SAFETY: `key` ends in a zero and a null value asks for the key's own. `data` has room for
        // `size` bytes, and both live until the call returns.
        let failed = unsafe { RegGetValueW(root, key.as_ptr(), ptr::null(), TEXT, ptr::null_mut(), data.as_mut_ptr().cast(), &mut size) };
        let text = data.split(|u| *u == 0).next().filter(|t| failed == 0 && !t.is_empty())?;
        Some(PathBuf::from(OsString::from_wide(text))).filter(|p| p.is_absolute())
    })
}

/// A folder as an address: file:///home/me or file:///C:/Users/me.
fn address(path: &Path) -> String {
    let text = if cfg!(windows) { os::path_text(path).into_bytes() } else { path.as_os_str().as_encoded_bytes().to_vec() };
    let drive = cfg!(windows) && text.get(1) == Some(&b':');
    let share = cfg!(windows) && text.starts_with(b"//"); // the other computer's name follows
    let start = if drive { "file:///" } else if share { "file:" } else { "file://" };
    let rest = text.iter().enumerate().map(|(i, b)| match b {
        b'/' | b'.' | b'-' | b'_' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => (*b as char).to_string(),
        b':' if drive && i == 1 => ":".into(),
        b => format!("%{b:02X}"),
    });
    start.to_owned() + &rest.collect::<String>()
}

fn ext(p: &Path) -> String {
    p.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The documents LibreOffice can show.
fn is_document(ext: &str) -> bool {
    matches!(ext, "docx" | "doc" | "odt" | "rtf" | "xlsx" | "xls" | "ods" | "csv" | "pptx" | "ppt" | "odp")
}

// ---- Read-only view ----

/// Convert to PDF with LibreOffice. Kept until the document changes.
fn preview(path: &str) -> Res {
    let path = os::canonicalize(path).map_err(|e| e.to_string())?;
    if !is_document(&ext(&path)) {
        return Err("This is not an office document.".into());
    }
    let dir = home("XDG_CACHE_HOME", ".cache")?.join("office");
    let name = crypto::hex(&crypto::sha256(path.as_os_str().as_encoded_bytes())[..12]);
    let pdf = dir.join(format!("{name}-{}.pdf", files::mtime(&path).unwrap_or(0)));
    let done = obj! { "pdf" => os::path_text(&pdf) };
    let _one = lock(&CONVERT);
    if pdf.is_file() {
        return Ok(done);
    }
    let out = dir.join(format!("{name}.tmp"));
    let _ = fs::remove_dir_all(&out);
    let res = convert(&path, &out, "office").and_then(|made| {
        for old in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if old.file_name().to_string_lossy().starts_with(&format!("{name}-")) {
                let _ = fs::remove_file(old.path());
            }
        }
        fs::rename(made, &pdf).map(|_| done).map_err(|e| e.to_string())
    });
    let _ = fs::remove_dir_all(&out);
    res
}

/// Make a PDF of a document in the folder `out`. `job` is for `tool::stop`.
pub(crate) fn to_pdf(doc: &Path, out: &Path, job: &'static str) -> Result<PathBuf, String> {
    let _one = lock(&CONVERT);
    convert(doc, out, job)
}

/// The caller holds CONVERT.
fn convert(doc: &Path, out: &Path, job: &'static str) -> Result<PathBuf, String> {
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let profile = home("XDG_CACHE_HOME", ".cache")?.join("office/profile");
    fs::create_dir_all(&profile).map_err(|e| e.to_string())?;
    let program = if cfg!(windows) { soffice() } else { None };
    let res = tool::run(
        os::command(program.unwrap_or("soffice".into()))
            .arg(format!("-env:UserInstallation={}", address(&profile)))
            .args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir"])
            .arg(desktop_app::native(out))
            .arg(desktop_app::native(doc)), // absolute, so never taken for an option
        job,
        120,
    );
    let made = fs::read_dir(out).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| ext(p) == "pdf"));
    match (res, made) {
        (Err(e), _) if e.contains("is not installed") => Err(format!("LibreOffice is not installed. Run: {}", os::install("libreoffice-fresh", "TheDocumentFoundation.LibreOffice"))),
        (Err(e), _) => Err(format!("LibreOffice could not convert this document. {e}")),
        // It also reports success when it couldn't read the file.
        (Ok(_), None) => Err("LibreOffice could not read this document.".into()),
        (Ok(_), Some(made)) => Ok(made),
    }
}

#[cfg(test)]
mod tests;
