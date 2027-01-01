//! Browsing, reading and changing files.

use crate::{os, ssh, Json, Res};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    time::UNIX_EPOCH,
};

#[cfg(windows)]
mod windows;

/// Folders hidden from the file tree.
pub const HIDDEN: &[&str] = &[".git", "node_modules", "target", "__pycache__"];
/// FILE_ATTRIBUTE_HIDDEN and FILE_ATTRIBUTE_SYSTEM. Many files that people made have only the first.
#[cfg(windows)]
const HIDDEN_SYSTEM: u32 = 0x2 | 0x4;
const MAX_TEXT: u64 = 50 * 1024 * 1024;

fn err(e: std::io::Error) -> String {
    e.to_string()
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "list" => list(a.str_arg("path")?),
        "read" => read(a.str_arg("path")?),
        "read_base64" => {
            let path = a.str_arg("path")?;
            regular(path)?;
            fs::read(path).map(|b| base64(&b).into()).map_err(err)
        }
        "write" => {
            let path = Path::new(a.str_arg("path")?);
            // Windows takes "a." for "a", so this would be written over another file.
            if let Some(problem) = path_problem(path) {
                return Err(problem);
            }
            // `mtime` is the version the user agreed to replace; there may be a newer one by now.
            if a.get("mtime").as_i64().is_some_and(|known| mtime(path) != Some(known)) {
                return Err("another program changed it just now. Save again to choose what to keep.".into());
            }
            // Only a save that the user asked for may replace a read-only file.
            if a.get("auto").as_bool() == Some(true) && fs::metadata(path).is_ok_and(|m| m.permissions().readonly()) {
                return Err("it is read-only.".into());
            }
            write_atomic(path, a.str_arg("text")?.as_bytes())?;
            Ok(mtime(path).into())
        }
        "mtime" => Ok(mtime(Path::new(a.str_arg("path")?)).into()),
        "create_file" => fs::File::options()
            .write(true)
            .create_new(true)
            .open(new_path(a, "path")?)
            .map(|_| Json::Null)
            .map_err(err),
        "create_dir" => fs::create_dir(new_path(a, "path")?).map(|_| Json::Null).map_err(err),
        "rename" => {
            let (from, to) = (Path::new(a.str_arg("from")?), new_path(a, "to")?);
            if taken(from, to) {
                return Err("A file with that name already exists.".into());
            }
            patient(|| fs::rename(from, to)).map(|_| Json::Null).map_err(err)
        }
        "trash" => {
            let path = own_item(a)?;
            if let Some(place) = path.to_str().and_then(ssh::locate) {
                return ssh::trash(&place).map(|_| Json::Null);
            }
            #[cfg(unix)]
            trash(&path, &data_home()?)?;
            #[cfg(windows)]
            windows::recycle(&path)?;
            Ok(Json::Null)
        }
        "duplicate" => duplicate(&own_item(a)?).map(|p| os::path_text(&p).into()),
        _ => Err(format!("unknown command files.{cmd}")),
    }
}

/// The path of something to make. On Windows its name must be one that Windows can have: a colon,
/// for one, would put the text in a hidden part of another file.
fn new_path<'a>(a: &'a Json, key: &str) -> Result<&'a Path, String> {
    let path = Path::new(a.str_arg(key)?);
    match path.file_name().and_then(|n| name_problem(&n.to_string_lossy())) {
        Some(why) => Err(why),
        None => Ok(path),
    }
}

/// Why this system can't have a file or folder with this name.
pub(crate) fn name_problem(name: &str) -> Option<String> {
    if cfg!(windows) { windows_name_problem(name) } else { None }
}

/// The same for every name in a path.
pub(crate) fn path_problem(path: &Path) -> Option<String> {
    path.components().filter(|c| matches!(c, Component::Normal(_))).find_map(|c| name_problem(&c.as_os_str().to_string_lossy()))
}

/// The names that Windows refuses, or reads as the name of something else: a device, a hidden
/// part of a file (after a colon), or the name without the dots and spaces at its end.
fn windows_name_problem(name: &str) -> Option<String> {
    if name.contains(|c: char| r#"<>:"|?*\/"#.contains(c) || c.is_control()) {
        return Some(r#"On Windows a name can't have any of these: < > : " | ? * \ /"#.into());
    }
    if name.ends_with(['.', ' ']) {
        return Some("On Windows a name can't end with a dot or a space.".into());
    }
    // What comes after the first dot doesn't matter: NUL.txt is the device too.
    let device = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let port = |p: &str| device.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.contains(['1', '2', '3', '4', '5', '6', '7', '8', '9', '\u{b9}', '\u{b2}', '\u{b3}']));
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&&*device) || port("COM") || port("LPT") {
        return Some(format!("Windows keeps the name {name} for itself."));
    }
    None
}

/// Whether something else is at `to`. On a disk that ignores case, an item's own name in other letters is not.
pub(crate) fn taken(from: &Path, to: &Path) -> bool {
    // Not exists(): that misses a broken link, which a rename would replace.
    if fs::symlink_metadata(to).is_err() {
        return false;
    }
    let lower = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let own = from.file_name() != to.file_name() && from.parent() == to.parent() && lower(from) == lower(to);
    let listed = || match to.parent().map(fs::read_dir) {
        Some(Ok(dir)) => dir.flatten().any(|e| Some(e.file_name().as_os_str()) == to.file_name()),
        _ => true,
    };
    !own || listed()
}

/// Whether Windows refused because a program has the file open. Access denied can mean that too.
fn busy(e: &io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    cfg!(windows) && matches!(e.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION))
}

/// Does something with a file, again for up to a second while another program has it open. On
/// Windows virus scanners look into every new file, and nobody can move it meanwhile.
pub(crate) fn patient<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for wait in [10, 20, 40, 80, 160, 320] {
        match f() {
            Err(e) if busy(&e) => std::thread::sleep(std::time::Duration::from_millis(wait)),
            other => return other,
        }
    }
    f()
}

/// The item in `path`, with links in its parent folders resolved but not the
/// item itself. Refuses the open folder (`root`) and the folders around it.
fn own_item(a: &Json) -> Result<PathBuf, String> {
    let path = Path::new(a.str_arg("path")?);
    let name = path.file_name().filter(|_| path.is_absolute()).ok_or("This item can't be changed.")?;
    let parent = path.parent().ok_or("This item can't be changed.")?;
    // Windows would take one with a dot at its end for another item, without the dot.
    if let Some(why) = name_problem(&name.to_string_lossy()) {
        return Err(why);
    }
    let mut item = os::canonicalize(parent).map_err(err)?.join(name);
    // Names come in capital and small letters and in a short form on Windows, so this is the one on the disk.
    if !fs::symlink_metadata(&item).map_err(err)?.is_symlink() {
        item = os::canonicalize(&item).map_err(err)?;
    }
    if let Some(root) = a.get("root").as_str() {
        if os::canonicalize(root).map_err(err)?.starts_with(&item) {
            return Err("The open folder itself can't be changed here.".into());
        }
    }
    Ok(item)
}

#[cfg(unix)]
fn data_home() -> Result<PathBuf, String> {
    os::folder("XDG_DATA_HOME", ".local/share")
        .ok_or_else(|| "Can't find the trash: HOME is not set.".into())
}

/// Move to the home trash, as in the freedesktop.org Trash specification.
/// Items on another file system go through `gio trash`. Never deletes.
#[cfg(unix)]
fn trash(item: &Path, data_home: &Path) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt};
    let can = data_home.join("Trash");
    let (files, info) = (can.join("files"), can.join("info"));
    for d in [&files, &info] {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(d).map_err(err)?;
    }
    if os::canonicalize(&can).map_err(err)?.starts_with(item) {
        return Err("This folder contains the trash, so it can't be moved there.".into());
    }
    let name = item.file_name().ok_or("bad file name")?.as_bytes();
    // Leave room for the number and ".trashinfo" in the 255 bytes of a name.
    let name = std::ffi::OsStr::from_bytes(&name[..name.len().min(230)]);
    for n in 1..100_000 {
        let mut unique = name.to_os_string();
        if n > 1 {
            unique.push(format!(".{n}"));
        }
        let to = files.join(&unique);
        unique.push(".trashinfo");
        let note = info.join(&unique);
        // Creating the info file first claims the name.
        let mut f = match fs::File::options().write(true).create_new(true).open(&note) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => r.map_err(err)?,
        };
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent(item.as_os_str().as_bytes()), local_time());
        let moved = if fs::symlink_metadata(&to).is_ok() {
            Err(io::ErrorKind::AlreadyExists.into())
        } else {
            f.write_all(text.as_bytes()).and_then(|_| fs::rename(item, &to))
        };
        let Err(e) = moved else { return Ok(()) };
        let _ = fs::remove_file(&note);
        const EXDEV: i32 = 18;
        if e.raw_os_error() == Some(EXDEV) {
            return gio_trash(item);
        }
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(format!("Can't move this to the trash: {e}"));
        }
    }
    Err("Can't find a free name in the trash.".into())
}

#[cfg(unix)]
fn gio_trash(item: &Path) -> Result<(), String> {
    match os::command("gio").args(["trash", "--"]).arg(item).output() {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(format!("Can't move this to the trash: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(
            "This item is on another drive than your trash. To trash it from here, install gio: sudo pacman -S glib2".into(),
        ),
        Err(e) => Err(err(e)),
    }
}

pub(crate) fn percent(path: &[u8]) -> String {
    path.iter()
        .map(|&b| match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ if b.is_ascii_alphanumeric() => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Now as YYYY-MM-DDThh:mm:ss in local time, which std can't do by itself.
#[cfg(unix)]
fn local_time() -> String {
    use std::ffi::{c_char, c_int, c_long};
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }
    extern "C" {
        fn localtime_r(time: *const c_long, out: *mut Tm) -> *mut Tm;
    }
    let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as c_long;
    // SAFETY: Tm has the C layout and all-zero is a valid value; both pointers live through the call.
    let t = unsafe {
        let mut t: Tm = std::mem::zeroed();
        localtime_r(&now, &mut t);
        t
    };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", t.year + 1900, t.mon + 1, t.mday, t.hour, t.min, t.sec)
}

/// Copy next to the original as "name copy.ext", "name copy 2.ext"…
fn duplicate(item: &Path) -> Result<PathBuf, String> {
    let is_dir = fs::symlink_metadata(item).map_err(err)?.is_dir();
    let part = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned());
    let (stem, ext) = if is_dir { (part(item.file_name()), None) } else { (part(item.file_stem()), part(item.extension())) };
    let stem = stem.ok_or("bad file name")?;
    let ext = ext.map(|e| format!(".{e}")).unwrap_or_default();
    for n in 1..100_000 {
        let number = if n > 1 { format!(" {n}") } else { String::new() };
        let to = item.with_file_name(format!("{stem} copy{number}{ext}"));
        if fs::symlink_metadata(&to).is_ok() {
            continue;
        }
        return match copy(item, &to) {
            Ok(()) => Ok(to),
            Err(e) => Err(format!("The copy is incomplete: {e}")),
        };
    }
    Err("Can't find a free name for the copy.".into())
}

/// Copy a file, link or folder to a new path. Links are copied as links and
/// nothing that exists is overwritten.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        let goal = fs::read_link(from)?;
        #[cfg(unix)]
        return std::os::unix::fs::symlink(goal, to);
        #[cfg(windows)]
        {
            use std::os::windows::fs::{symlink_dir, symlink_file, FileTypeExt};
            let made = if meta.file_type().is_symlink_dir() { symlink_dir(goal, to) } else { symlink_file(goal, to) };
            return made.map_err(|e| io::Error::other(format!("{} is a link, and Windows makes links only in its developer mode ({e})", os::path_text(from))));
        }
    }
    if meta.is_dir() {
        fs::create_dir(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    } else if meta.is_file() {
        let mut out = fs::File::options().write(true).create_new(true).open(to)?;
        io::copy(&mut fs::File::open(from)?, &mut out)?;
    } else {
        // Opening a pipe or device could block for ever.
        return Err(io::Error::other(format!("{} is not a regular file", os::path_text(from))));
    }
    fs::set_permissions(to, meta.permissions())
}

/// One folder level: folders first, then files, alphabetically.
fn list(path: &str) -> Res {
    let mut out: Vec<(bool, String, String)> = fs::read_dir(path)
        .map_err(err)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if HIDDEN.contains(&name.as_str()) {
                return None;
            }
            // What Explorer never shows either, such as desktop.ini and the recycle bin of a drive.
            #[cfg(windows)]
            if e.metadata().is_ok_and(|m| std::os::windows::fs::MetadataExt::file_attributes(&m) & HIDDEN_SYSTEM == HIDDEN_SYSTEM) {
                return None;
            }
            // `is_dir` on the path follows symlinks, so linked folders open too.
            Some((e.path().is_dir(), name, os::path_text(&e.path())))
        })
        .collect();
    out.sort_by_key(|(dir, name, _)| (!dir, name.to_lowercase()));
    Ok(Json::Arr(
        out.into_iter()
            .map(|(dir, name, path)| obj! { "name" => name, "path" => path, "is_dir" => dir })
            .collect(),
    ))
}

/// Reading a pipe or a device could wait for ever.
pub(crate) fn regular(path: &str) -> Result<fs::Metadata, String> {
    let m = fs::metadata(path).map_err(err)?;
    if m.is_file() { Ok(m) } else { Err("This is not a regular file.".into()) }
}

fn read(path: &str) -> Res {
    if regular(path)?.len() > MAX_TEXT {
        return Err("This file is over 50 MB, too large to open as text.".into());
    }
    String::from_utf8(fs::read(path).map_err(err)?)
        .map(Json::from)
        .map_err(|_| "This is a binary file, so it can't be opened as text.".into())
}

/// Write to a temporary file next to the target, then rename over it, so a
/// crash or a power cut can't leave a half-written file. Keeps permissions, follows symlinks.
/// On Windows it writes into the target when a program that has it open lets nobody replace it.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    write_with(path, data, 0o666)
}

/// The same, but a new file is readable only by its owner.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<(), String> {
    write_with(path, data, 0o600)
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn write_with(path: &Path, data: &[u8], new_mode: u32) -> Result<(), String> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::{fchown, MetadataExt, OpenOptionsExt, PermissionsExt};
    #[cfg(windows)]
    use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
    let target = os::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut name = target.file_name().ok_or("bad file name")?.to_string_lossy().into_owned();
    if let Some(why) = name_problem(&name) {
        return Err(why);
    }
    name.truncate(name.floor_char_boundary(200)); // a name has room for 255 bytes, with what is added here
    // The file's own permissions from the start, so a private file is never readable by others.
    let old = fs::metadata(&target).ok();
    #[cfg(unix)]
    let mode = old.as_ref().map(|m| m.permissions().mode() & 0o7777);
    // Windows refuses to write to such a file, but not to put another in its place.
    #[cfg(windows)]
    if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err("it is read-only. Clear that in its properties in Explorer first.".into());
    }
    for n in 0..1000 {
        let tmp = target.with_file_name(format!(".{name}.dewim-{}-{n}", std::process::id()));
        // A new file only: never a file or a link that is already there under this name.
        let mut new = fs::File::options();
        #[cfg(unix)]
        new.mode(mode.unwrap_or(new_mode));
        #[cfg(windows)]
        if let Some(m) = &old {
            new.attributes(m.file_attributes() & windows::KEPT);
        }
        let mut f = match new.write(true).create_new(true).open(&tmp) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            r => r.map_err(err)?,
        };
        // Its owner and group too, as far as the system lets us.
        #[cfg(unix)]
        if let Some(m) = &old {
            let _ = fchown(&f, Some(m.uid()), Some(m.gid())).or_else(|_| fchown(&f, None, Some(m.gid())));
        }
        // Who may open it, before there is anything in it, and when the file was made.
        #[cfg(windows)]
        let same_access = old.as_ref().is_none_or(|m| {
            let _ = m.created().and_then(|t| f.set_times(fs::FileTimes::new().set_created(t)));
            windows::same_access(&target, &tmp)
        });
        let written = f.write_all(data);
        #[cfg(unix)]
        let written = written.and_then(|_| mode.map_or(Ok(()), |m| f.set_permissions(fs::Permissions::from_mode(m))));
        let written = written.and_then(|_| f.sync_all()).map_err(err);
        drop(f); // Windows doesn't rename a file that is open
        #[cfg(unix)]
        let res = written.and_then(|_| fs::rename(&tmp, &target).map_err(err));
        #[cfg(windows)]
        let res = written.and_then(|_| windows::replace(&tmp, &target, same_access));
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        } else if let Some(dir) = target.parent() {
            // The new name has to reach the disk too. Not every file system can do this.
            let _ = fs::File::open(dir).and_then(|d| d.sync_all());
        }
        return res;
    }
    Err("Can't find a free name for a temporary file.".into())
}

pub fn mtime(path: &Path) -> Option<i64> {
    let t = fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64)
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

/// A link for a test, to a file or a folder. Windows lets administrators make them, and everyone in its developer mode.
#[cfg(test)]
pub(crate) fn link(goal: impl AsRef<Path>, at: impl AsRef<Path>) {
    let (goal, at) = (goal.as_ref(), at.as_ref());
    #[cfg(unix)]
    std::os::unix::fs::symlink(goal, at).unwrap();
    #[cfg(windows)]
    if at.with_file_name("x").parent().unwrap().join(goal).is_dir() {
        std::os::windows::fs::symlink_dir(goal, at).unwrap();
    } else {
        std::os::windows::fs::symlink_file(goal, at).unwrap();
    }
}

/// Takes a test's folder away. On Windows a program that just ended, or a git still at work in the background,
/// can keep it for a moment, and a folder left behind there does no harm.
#[cfg(test)]
pub(crate) fn remove(dir: &Path) {
    for _ in 0..50 {
        if fs::remove_dir_all(dir).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(if cfg!(windows) { 100 } else { 0 }));
    }
    assert!(cfg!(windows), "{} can't be removed", dir.display());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_only(path: &Path, on: bool) {
        let mut p = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(&mut p, if on { 0o444 } else { 0o644 });
        #[cfg(windows)]
        p.set_readonly(on);
        fs::set_permissions(path, p).unwrap();
    }

    #[test]
    fn saving_never_writes_through_a_link_left_in_its_place() {
        let dir = std::env::temp_dir().join(format!("dewim-files-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (file, other) = (dir.join("notes.txt"), dir.join("other"));
        fs::write(&file, "old").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        fs::write(&other, "keep").unwrap();
        // Someone left a link under the name of the temporary file.
        link(&other, dir.join(format!(".notes.txt.dewim-{}-0", std::process::id())));
        write_atomic(&file, b"new").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        assert!(!fs::symlink_metadata(&file).unwrap().is_symlink());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_save_keeps_what_another_program_wrote() {
        let dir = std::env::temp_dir().join(format!("dewim-files-mtime-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        fs::write(&file, "one").unwrap();
        let write = |mtime: Option<i64>, auto: bool| {
            handle("write", &obj! { "path" => os::path_text(&file), "text" => "mine", "mtime" => mtime, "auto" => auto })
        };
        let known = mtime(&file);
        assert!(write(known.map(|t| t - 1), false).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "one");
        let now = write(known, true).unwrap().as_i64();
        assert_eq!((now, fs::read_to_string(&file).unwrap().as_str()), (mtime(&file), "mine"));
        read_only(&file, true);
        assert!(write(now, true).is_err());
        // Windows itself keeps programs from writing to it.
        assert_eq!(write(now, false).is_ok(), cfg!(unix));
        read_only(&file, false);
        fs::remove_file(&file).unwrap();
        assert!(write(now, true).is_err() && !file.exists());
        assert!(write(None, false).is_ok());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_save_keeps_the_owner_and_the_group() {
        use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
        let file = std::env::temp_dir().join(format!("dewim-files-owner-{}", std::process::id()));
        fs::write(&file, "old").unwrap();
        // Only root can give a file away; others see that a save works as before.
        let _ = chown(&file, Some(1234), Some(4321));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();
        let of = |m: fs::Metadata| (m.uid(), m.gid(), m.mode());
        let before = of(fs::metadata(&file).unwrap());
        write_atomic(&file, b"new").unwrap();
        assert_eq!((of(fs::metadata(&file).unwrap()), fs::read_to_string(&file).unwrap().as_str()), (before, "new"));
        fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_long_name_can_be_saved() {
        let dir = std::env::temp_dir().join(format!("dewim-files-long-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("é".repeat(127));
        for text in ["new", "again"] {
            write_atomic(&file, text.as_bytes()).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_read() {
        let dir = std::env::temp_dir().join(format!("dewim-files-pipe-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let pipe = dir.join("README.md");
        let _ = fs::remove_file(&pipe);
        assert!(os::command("mkfifo").arg(&pipe).status().unwrap().success());
        let path = pipe.to_string_lossy().into_owned();
        assert!(handle("read", &obj! { "path" => path.clone() }).is_err());
        assert!(handle("read_base64", &obj! { "path" => path }).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn base64_matches_known_values() {
        for (a, b) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(a.as_bytes()), b);
        }
    }

    #[test]
    fn write_read_list_rename() {
        let dir = std::env::temp_dir().join(format!("dewim-files-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        let p = |n: &str| os::path_text(&dir.join(n));
        handle("write", &obj! { "path" => p("b.txt"), "text" => "héllo" }).unwrap();
        assert_eq!(handle("read", &obj! { "path" => p("b.txt") }).unwrap(), Json::from("héllo"));
        handle("create_file", &obj! { "path" => p("a.txt") }).unwrap();
        assert!(handle("create_file", &obj! { "path" => p("a.txt") }).is_err());
        assert!(handle("rename", &obj! { "from" => p("a.txt"), "to" => p("b.txt") }).is_err());
        let list = || {
            let l = handle("list", &obj! { "path" => os::path_text(&dir) }).unwrap();
            let all = |key: &str| l.as_arr().unwrap().iter().map(|e| e.get(key).as_str().unwrap().to_owned()).collect::<Vec<_>>();
            (all("name"), all("path"))
        };
        assert_eq!(list(), (["sub", "a.txt", "b.txt"].map(str::to_owned).into(), ["sub", "a.txt", "b.txt"].map(p).into()));
        // Another name for the same file on Windows
        handle("rename", &obj! { "from" => p("a.txt"), "to" => p("A.txt") }).unwrap();
        handle("rename", &obj! { "from" => p("sub"), "to" => p("Sub") }).unwrap();
        assert_eq!(list().0, ["Sub", "A.txt", "b.txt"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_that_windows_cannot_have() {
        for bad in [
            "a:b", "a.md:stream", "a?", "*", "a|b", "<a>", "\"", "a\\b", "a/b", "a\nb", "\0", "a.", "a ", "...", ".. ", "NUL", "nul", "Con.txt", "aux.tar.gz", "COM1", "com9.md",
            "LPT\u{b9}", "prn .md", "CONIN$", "conout$.x",
        ] {
            assert!(windows_name_problem(bad).is_some(), "{bad:?}");
        }
        for good in ["a", ".a", "a.b.c", "a b", "é日😀", "COM", "COM0", "COM10", "COMé", "console.md", "nul-1", "$x", "-", "a'(b)[c]{d}&%;,=+~`#!@^_"] {
            assert_eq!(windows_name_problem(good), None, "{good:?}");
        }
        // On Linux all of them are fine.
        assert_eq!(name_problem("a:b").is_some(), cfg!(windows));
    }

    #[cfg(windows)]
    #[test]
    fn nothing_is_made_under_a_name_that_means_something_else() {
        let dir = std::env::temp_dir().join(format!("dewim-files-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a"), "a").unwrap();
        for bad in ["a:b", "NUL", "con.txt", "a.", "a ", "x?"] {
            let path = || format!("{}/{bad}", os::path_text(&dir));
            assert!(handle("create_file", &obj! { "path" => path() }).is_err(), "{bad}");
            assert!(handle("create_dir", &obj! { "path" => path() }).is_err(), "{bad}");
            assert!(handle("rename", &obj! { "from" => os::path_text(&dir.join("a")), "to" => path() }).is_err(), "{bad}");
            assert!(handle("write", &obj! { "path" => path(), "text" => "x" }).is_err(), "{bad}");
            assert!(handle("trash", &obj! { "path" => path() }).is_err(), "{bad}");
        }
        assert_eq!((fs::read_to_string(dir.join("a")).unwrap().as_str(), fs::read_dir(&dir).unwrap().count()), ("a", 1));
        // The open folder is off limits, however it is written.
        let root = os::path_text(&dir);
        for path in [root.to_uppercase(), root.to_lowercase(), root.replace('/', "\\")] {
            assert!(handle("trash", &obj! { "path" => path, "root" => root.as_str() }).unwrap_err().contains("open folder"));
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn trash_keeps_everything_and_writes_info() {
        let dir = std::env::temp_dir().join(format!("dewim-trash-{}", std::process::id()));
        let (work, data) = (dir.join("my wörk"), dir.join("data"));
        fs::create_dir_all(&work).unwrap();
        let work = os::canonicalize(&work).unwrap();
        for text in ["one", "two"] {
            fs::write(work.join("a.txt"), text).unwrap();
            trash(&work.join("a.txt"), &data).unwrap();
            assert!(!work.join("a.txt").exists());
        }
        let can = data.join("Trash");
        assert_eq!(fs::read_to_string(can.join("files/a.txt")).unwrap(), "one");
        assert_eq!(fs::read_to_string(can.join("files/a.txt.2")).unwrap(), "two");
        let info = fs::read_to_string(can.join("info/a.txt.trashinfo")).unwrap();
        let lines: Vec<_> = info.lines().collect();
        assert_eq!(lines[0], "[Trash Info]");
        assert!(lines[1].starts_with("Path=/") && lines[1].ends_with("/my%20w%C3%B6rk/a.txt"), "{info}");
        assert_eq!(lines[2].len(), "DeletionDate=2026-12-24T15:20:00".len());
        // A file left in files/ without its info is not overwritten, and links are moved, not followed.
        fs::write(can.join("files/link"), "old").unwrap();
        std::os::unix::fs::symlink(&work, work.join("link")).unwrap();
        trash(&work.join("link"), &data).unwrap();
        assert_eq!(fs::read_to_string(can.join("files/link")).unwrap(), "old");
        assert!(fs::symlink_metadata(can.join("files/link.2")).unwrap().is_symlink());
        assert!(!can.join("info/link.trashinfo").exists());
        assert!(trash(&os::canonicalize(&dir).unwrap(), &data).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn duplicate_copies_folders_but_not_through_links() {
        let dir = std::env::temp_dir().join(format!("dewim-dup-{}", std::process::id()));
        fs::create_dir_all(dir.join("src.d/in")).unwrap();
        let dir = os::canonicalize(&dir).unwrap();
        fs::write(dir.join("src.d/in/a.txt"), "hi").unwrap();
        link("..", dir.join("src.d/up"));
        let dup = |n: &str| {
            let a = obj! { "path" => os::path_text(&dir.join(n)), "root" => os::path_text(&dir) };
            handle("duplicate", &a).map(|p| os::path_text(Path::new(p.as_str().unwrap()).strip_prefix(&dir).unwrap()))
        };
        assert_eq!(dup("src.d").unwrap(), "src.d copy");
        assert_eq!(fs::read_to_string(dir.join("src.d copy/in/a.txt")).unwrap(), "hi");
        assert_eq!(fs::read_link(dir.join("src.d copy/up")).unwrap(), Path::new(".."));
        assert_eq!(dup("src.d/in/a.txt").unwrap(), "src.d/in/a copy.txt");
        assert_eq!(dup("src.d/in/a.txt").unwrap(), "src.d/in/a copy 2.txt");
        // The open folder and its parents are off limits, for the trash too.
        for p in [dir.as_path(), dir.parent().unwrap()] {
            let a = obj! { "path" => os::path_text(p), "root" => os::path_text(&dir) };
            assert!(handle("duplicate", &a).is_err());
            assert!(handle("trash", &a).is_err());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
