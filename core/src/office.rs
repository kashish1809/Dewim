//! Office documents: a read-only PDF of the document, made by LibreOffice.
//! Editing happens in the ONLYOFFICE desktop app (see onlyoffice.rs), and the
//! view follows the file when it is saved there.

use crate::{files, Json, Res};
use std::{
    fs,
    io::Read,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

mod crypto;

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

// ---- Programs ----

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

/// Run a program and return its output. After `secs` the program and
/// everything it started is killed.
fn run(cmd: &mut Command, secs: u64) -> Result<String, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("{name} is not installed") } else { e.to_string() })?;
    fn drain(r: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let mut b = vec![];
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut b);
            }
            String::from_utf8_lossy(&b).trim().to_string()
        })
    }
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let end = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break s,
            None if Instant::now() > end => {
                // SAFETY: plain system call on the process group made above.
                unsafe { kill(-(child.id() as i32), 9) };
                let _ = child.wait();
                return Err(format!("{name} took too long and was stopped"));
            }
            None => thread::sleep(Duration::from_millis(30)),
        }
    };
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    if status.success() { Ok(out) } else { Err(if err.is_empty() { out } else { err }) }
}

#[cfg(test)]
fn on_path(prog: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(prog).is_file()))
}


fn home(var: &str, fallback: &str) -> Result<PathBuf, String> {
    let base = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = base.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)));
    Ok(base.ok_or("HOME is not set")?.join("dewim"))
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
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !is_document(&ext(&path)) {
        return Err("This is not an office document.".into());
    }
    let dir = home("XDG_CACHE_HOME", ".cache")?.join("office");
    let name = crypto::hex(&crypto::sha256(path.as_os_str().as_encoded_bytes())[..12]);
    let pdf = dir.join(format!("{name}-{}.pdf", files::mtime(&path).unwrap_or(0)));
    let done = obj! { "pdf" => pdf.to_string_lossy().into_owned() };
    let _one = lock(&CONVERT);
    if pdf.is_file() {
        return Ok(done);
    }
    let out = dir.join(format!("{name}.tmp"));
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let profile: String = dir.join("profile").as_os_str().as_encoded_bytes().iter().map(|b| match b {
        b'/' | b'.' | b'-' | b'_' | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z' => (*b as char).to_string(),
        b => format!("%{b:02X}"),
    }).collect();
    let res = run(
        Command::new("soffice")
            .arg(format!("-env:UserInstallation=file://{profile}"))
            .args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir"])
            .arg(&out)
            .arg(&path), // absolute, so never taken for an option
        120,
    );
    let made = fs::read_dir(&out).ok().and_then(|d| d.flatten().map(|e| e.path()).find(|p| ext(p) == "pdf"));
    let res = match (res, made) {
        (Err(e), _) if e.contains("is not installed") => {
            Err("LibreOffice is not installed. Run: sudo pacman -S libreoffice-fresh".to_string())
        }
        (Err(e), _) => Err(format!("LibreOffice could not convert this document. {e}")),
        // It also reports success when it couldn't read the file.
        (Ok(_), None) => Err("LibreOffice could not read this document.".into()),
        (Ok(_), Some(made)) => {
            for old in fs::read_dir(&dir).into_iter().flatten().flatten() {
                if old.file_name().to_string_lossy().starts_with(&format!("{name}-")) {
                    let _ = fs::remove_file(old.path());
                }
            }
            fs::rename(made, &pdf).map(|_| done).map_err(|e| e.to_string())
        }
    };
    let _ = fs::remove_dir_all(&out);
    res
}

#[cfg(test)]
mod tests;
