//! Backups of unsaved text, so that a crash or a power cut loses no work.
//!
//! Every window keeps its backups in a folder of its own, which it locks. The
//! kernel drops that lock when the process ends, however it ends, so a folder
//! that can be locked belongs to a window that crashed or was killed.

use crate::{files, os, ssh, trust::key, Json, Res};
use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, File, TryLockError},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

static STORE: Mutex<Option<Store>> = Mutex::new(None);

fn store() -> MutexGuard<'static, Option<Store>> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn handle(cmd: &str, a: &Json) -> Res {
    if cmd == "copy" {
        return keep_copy(Path::new(a.str_arg("path")?), a.str_arg("text")?).map(|p| os::path_text(&p).into());
    }
    let mut slot = store();
    if slot.is_none() {
        let own = os::own_folder("XDG_STATE_HOME", ".local/state").ok_or("HOME is not set, so Dewim has no place for its files.")?;
        *slot = Some(Store { home: own.join("backups"), open: BTreeMap::new() });
    }
    let store = slot.as_mut().ok_or("no store")?;
    let session = name(a.str_arg("session")?)?;
    match cmd {
        "find" => {
            let known: Vec<&str> = a.get("known").as_arr().unwrap_or(&[]).iter().filter_map(Json::as_str).collect();
            store.find(session, a.get("root").as_str(), &known)
        }
        "write" => {
            let doc = Doc {
                path: a.str_arg("path")?.to_owned(),
                kind: a.str_arg("kind")?.to_owned(),
                mtime: a.get("mtime").as_i64(),
                base: None,
            };
            store.write(session, name(a.str_arg("id")?)?, doc, a.str_arg("text")?).map(|_| Json::Null)
        }
        "remove" => store.remove(session, name(a.str_arg("id")?)?).map(|_| Json::Null),
        _ => Err(format!("unknown command recovery.{cmd}")),
    }
}

/// Backups stay: this also runs when the system ends Dewim without a question.
pub fn shutdown() {
    if let Some(store) = store().take() {
        for Session { dir, _lock, .. } in store.open.into_values() {
            if backups(&dir).is_empty() {
                drop(_lock); // Windows may keep a folder in which a file is open
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }
}

/// Ids become file names.
fn name(id: &str) -> Result<&str, String> {
    let ok = (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if ok { Ok(id) } else { Err("bad backup name".into()) }
}

/// What a backup is of.
struct Doc {
    path: String,
    /// The view it was edited in.
    kind: String,
    /// When the file was last changed as it was loaded. Only for writing a backup.
    mtime: Option<i64>,
    /// A hash of what was in it then.
    base: Option<String>,
}

struct Session {
    dir: PathBuf,
    /// Locked for as long as this window lives.
    _lock: File,
    /// The hash of each loaded file, by backup, so it is worked out only once.
    bases: HashMap<String, (i64, Option<String>)>,
}

impl Session {
    fn file(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.backup"))
    }
}

struct Store {
    home: PathBuf,
    /// By the name the page chose, which survives a reload of the page.
    open: BTreeMap<String, Session>,
}

impl Store {
    /// Only one window at a time may add, take over or clear away folders.
    fn lock_all(&self) -> Result<File, String> {
        os::private_dir(&self.home).map_err(text)?;
        #[cfg(unix)]
        fs::set_permissions(&self.home, std::os::unix::fs::PermissionsExt::from_mode(0o700)).map_err(text)?;
        let lock = lock_file(&self.home)?;
        lock.lock().map_err(text)?;
        Ok(lock)
    }

    /// The window's own folder, created and locked when it isn't yet.
    fn session(&mut self, name: &str) -> Result<&mut Session, String> {
        // Someone may have cleaned up the whole folder meanwhile.
        if self.open.get(name).is_some_and(|s| !s.dir.join("lock").exists()) {
            self.open.remove(name);
        }
        if !self.open.contains_key(name) {
            let _all = self.lock_all()?;
            let dir = self.home.join(name);
            os::private_dir(&dir).map_err(text)?;
            let lock = lock_file(&dir)?;
            lock.try_lock().map_err(|_| "Another window uses these backups.")?;
            self.open.insert(name.to_owned(), Session { dir, _lock: lock, bases: HashMap::new() });
        }
        self.open.get_mut(name).ok_or_else(|| "no session".into())
    }

    fn write(&mut self, session: &str, id: &str, mut doc: Doc, text: &str) -> Result<(), String> {
        let session = self.session(session)?;
        // Without the file at hand there is nothing to work out; the next copy tries again.
        if let Some(mtime) = doc.mtime.filter(|_| ssh::reachable(&doc.path)) {
            let known = session.bases.get(id).filter(|(at, _)| *at == mtime).map(|(_, hash)| hash.clone());
            doc.base = known.unwrap_or_else(|| {
                // Changed since it was loaded: then we can't tell any more what it looked like.
                let same = || files::mtime(Path::new(&doc.path)) == Some(mtime);
                let hash = Some(()).filter(|_| same()).and_then(|_| read(&doc.path)).map(|b| hash(&b)).filter(|_| same());
                session.bases.insert(id.to_owned(), (mtime, hash.clone()));
                hash
            });
        }
        let head = obj! {
            "path" => doc.path, "kind" => doc.kind, "base" => doc.base,
            "size" => text.len(), "sum" => hash(text.as_bytes()),
        };
        files::write_private(&session.file(id), format!("{head}\n{text}").as_bytes())
    }

    fn remove(&mut self, session: &str, id: &str) -> Result<(), String> {
        let Some(session) = self.open.get_mut(session) else { return Ok(()) };
        session.bases.remove(id);
        match files::patient(|| fs::remove_file(session.file(id))) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(text(e)),
            _ => Ok(()),
        }
    }

    /// Unsaved work that belongs in this window: its own from before a reload,
    /// and that of crashed windows which had the same folder open, or none.
    fn find(&mut self, session: &str, root: Option<&str>, known: &[&str]) -> Res {
        let own = self.session(session)?.dir.clone();
        let _all = self.lock_all()?;
        let folder = own.join("folder");
        match root {
            Some(root) => files::write_private(&folder, root.as_bytes())?,
            None => drop(fs::remove_file(&folder)),
        }
        let mut elsewhere = Vec::new();
        for dir in fs::read_dir(&self.home).map_err(text)?.flatten() {
            let dir = dir.path();
            if dir == own || !dir.join("lock").is_file() {
                continue;
            }
            let lock = match lock_file(&dir) {
                Ok(lock) => lock,
                Err(_) => continue,
            };
            match lock.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => continue, // that window is still open
                Err(TryLockError::Error(e)) => return Err(text(e)),
            }
            let list = backups(&dir);
            let theirs = fs::read_to_string(dir.join("folder")).ok();
            if let Some(theirs) = theirs.filter(|t| !list.is_empty() && (ssh::locate(t).is_some() || Path::new(t).is_dir()) && !root.is_some_and(|r| same_folder(r, t))) {
                elsewhere.push(theirs);
                continue;
            }
            for file in list {
                let to = own.join(file.file_name().ok_or("bad backup name")?);
                files::patient(|| fs::rename(&file, &to)).map_err(text)?;
            }
            drop(lock); // as in `shutdown`; nobody else can take it, because of the lock on all
            let _ = fs::remove_dir_all(&dir);
        }

        let (mut found, mut damaged) = (Vec::new(), Vec::new());
        for file in backups(&own) {
            let id = file.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_owned();
            if known.contains(&id.as_str()) {
                continue;
            }
            let Some((doc, text)) = load(&file) else {
                // Kept, because a person may still find something in it.
                let dir = self.home.join("damaged");
                let to = dir.join(file.file_name().unwrap_or_default());
                os::private_dir(&dir).map_err(self::text)?;
                files::patient(|| fs::rename(&file, &to)).map_err(self::text)?;
                damaged.push(os::path_text(&to));
                continue;
            };
            let Some(state) = compare(&doc, &text) else {
                let _ = fs::remove_file(&file);
                continue;
            };
            found.push(obj! { "id" => id, "path" => doc.path, "kind" => doc.kind, "text" => text, "state" => state });
        }
        elsewhere.sort();
        elsewhere.dedup();
        Ok(obj! { "files" => found, "damaged" => damaged, "elsewhere" => elsewhere })
    }
}

/// How the file on disk compares with the one the unsaved text started from.
/// None when the disk already has that text, so nothing is lost.
fn compare(doc: &Doc, text: &str) -> Option<&'static str> {
    let path = Path::new(&doc.path);
    if fs::metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
        return if text.is_empty() { None } else { Some("gone") };
    }
    let now = read(&doc.path);
    if now.as_deref() == Some(text.as_bytes()) {
        return None;
    }
    let same = now.is_some_and(|b| doc.base.as_ref().is_some_and(|base| *base == hash(&b)));
    Some(if same { "same" } else { "changed" })
}

fn read(path: &str) -> Option<Vec<u8>> {
    files::regular(path).ok()?;
    fs::read(path).ok()
}

fn load(file: &Path) -> Option<(Doc, String)> {
    let mut all = Vec::new();
    File::open(file).ok()?.read_to_end(&mut all).ok()?;
    let all = String::from_utf8(all).ok()?;
    let (head, body) = all.split_once('\n')?;
    let head = Json::parse(head).ok()?;
    if head.get("size").as_i64() != Some(body.len() as i64) || head.get("sum").as_str() != Some(&hash(body.as_bytes())) {
        return None;
    }
    let doc = Doc {
        path: head.get("path").as_str().filter(|p| Path::new(p).is_absolute())?.to_owned(),
        kind: head.get("kind").as_str()?.to_owned(),
        mtime: None,
        base: head.get("base").as_str().map(str::to_owned),
    };
    Some((doc, body.to_owned()))
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    let mut list: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "backup"))
        .collect();
    list.sort();
    list
}

fn lock_file(dir: &Path) -> Result<File, String> {
    os::private(File::options().create(true).truncate(false).write(true)).open(dir.join("lock")).map_err(text)
}

fn same_folder(a: &str, b: &str) -> bool {
    key(Path::new(a)) == key(Path::new(b)) || os::canonicalize(a).is_ok_and(|a| os::canonicalize(b).is_ok_and(|b| a == b))
}

/// FNV-1a, to notice changes and damage. The same in every version of Dewim.
fn hash(data: &[u8]) -> String {
    let h = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3));
    format!("{h:016x}")
}

fn text(e: std::io::Error) -> String {
    e.to_string()
}

/// Write unsaved text beside the file it belongs to, as "name (unsaved).ext". Overwrites nothing.
fn keep_copy(path: &Path, unsaved: &str) -> Result<PathBuf, String> {
    let part = |s: Option<&std::ffi::OsStr>| s.map(|s| s.to_string_lossy().into_owned());
    let stem = part(path.file_stem()).ok_or("bad file name")?;
    let ext = part(path.extension()).map(|e| format!(".{e}")).unwrap_or_default();
    // As private as the original.
    #[cfg(unix)]
    let mode = fs::metadata(path).map_or(0o600, |m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o666 | 0o200);
    for n in 1..1000 {
        let number = if n > 1 { format!(" {n}") } else { String::new() };
        let to = path.with_file_name(format!("{stem} (unsaved{number}){ext}"));
        let mut new = File::options();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut new, mode);
        match new.write(true).create_new(true).open(&to) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            r => r.map_err(text)?,
        };
        return files::write_atomic(&to, unsaved.as_bytes()).inspect_err(|_| drop(fs::remove_file(&to))).map(|_| to);
    }
    Err("Can't find a free name for the copy.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A folder for one test, and what makes a separate window on its backups.
    fn setup(name: &str) -> (Dir, impl Fn() -> Store) {
        let dir = std::env::temp_dir().join(format!("dewim-recovery-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("work/other")).unwrap();
        let home = dir.join("state/backups");
        (Dir(dir), move || Store { home: home.clone(), open: BTreeMap::new() })
    }

    fn doc(path: &Path) -> Doc {
        Doc { path: os::path_text(path), kind: "text".into(), mtime: files::mtime(path), base: None }
    }

    /// End a window as the kernel does after kill -9. A program that another test is just
    /// starting holds a copy of the lock for a moment, so wait until it's free.
    fn crash(window: Store) {
        let dirs: Vec<_> = window.open.values().map(|s| s.dir.clone()).collect();
        drop(window);
        for dir in dirs {
            lock_file(&dir).unwrap().lock().unwrap();
        }
    }

    /// path=text:state of everything found.
    fn list(found: &Json) -> Vec<String> {
        let of = |f: &Json, k: &str| f.get(k).as_str().unwrap().to_owned();
        let mut all: Vec<_> = found
            .get("files")
            .as_arr()
            .unwrap()
            .iter()
            .map(|f| format!("{}={}:{}", of(f, "path").rsplit('/').next().unwrap(), of(f, "text"), of(f, "state")))
            .collect();
        all.sort();
        all
    }

    #[test]
    fn a_crashed_window_gives_its_work_to_the_next_but_a_live_one_keeps_it() {
        let (dir, window) = setup("live");
        let work = dir.0.join("work");
        let root = work.to_str();
        // Windows has no names with quotes.
        let name = if cfg!(windows) { "ä '1'.txt" } else { "ä \"1\".txt" };
        let file = work.join(name);
        fs::write(&file, "disk\r\n").unwrap();

        let mut a = window();
        a.find("a", root, &[]).unwrap();
        a.write("a", "1", doc(&file), "mine\r\n\u{0}\nend").unwrap();
        #[cfg(unix)]
        {
            let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(a.home.clone()), mode(a.home.join("a")), mode(a.home.join("a/1.backup"))), (0o700, 0o700, 0o600));
        }

        // Another window neither takes nor removes it, whether it has this folder open or not.
        let mut b = window();
        for r in [root, None] {
            assert_eq!(b.find("b", r, &[]).unwrap(), obj! { "files" => Vec::<Json>::new(), "damaged" => Vec::<Json>::new(), "elsewhere" => Vec::<Json>::new() });
        }
        assert!(a.home.join("a/1.backup").exists());
        assert!(b.session("a").is_err());

        crash(a);
        let found = b.find("b", root, &[]).unwrap();
        assert_eq!(list(&found), [format!("{name}=mine\r\n\0\nend:same")]);
        assert!(!b.home.join("a").exists() && b.home.join("b/1.backup").exists());
        assert!(list(&b.find("b", root, &["1"]).unwrap()).is_empty());
        // The window that has it now crashes too, before anyone saved.
        crash(b);
        let mut c = window();
        assert_eq!(list(&c.find("c", root, &[]).unwrap()).len(), 1);
        c.remove("c", "1").unwrap();
        c.remove("c", "1").unwrap();
        crash(c);
        assert!(list(&window().find("d", root, &[]).unwrap()).is_empty());
    }

    #[test]
    fn work_waits_for_its_folder() {
        let (dir, window) = setup("folder");
        let work = dir.0.join("work");
        let other = work.join("other");
        fs::write(work.join("a"), "a").unwrap();
        let mut a = window();
        a.find("a", work.to_str(), &[]).unwrap();
        a.write("a", "1", doc(&work.join("a")), "mine").unwrap();
        crash(a);
        let mut b = window();
        let found = b.find("b", other.to_str(), &[]).unwrap();
        assert!(list(&found).is_empty());
        assert_eq!(found.get("elsewhere"), &vec![work.to_str().unwrap()].into());
        // The same folder, written in another way.
        let same = format!("{}/other/..", work.display());
        let same = if cfg!(windows) { same.to_uppercase() } else { same };
        assert_eq!(list(&b.find("b", Some(&same), &[]).unwrap()), ["a=mine:same"]);
        crash(b);
        // A folder that is gone can't be opened any more, so its work comes back anywhere.
        fs::rename(&work, dir.0.join("moved")).unwrap();
        assert_eq!(list(&window().find("c", None, &[]).unwrap()), ["a=mine:gone"]);
    }

    #[test]
    fn it_knows_what_happened_to_the_file_meanwhile() {
        let (dir, window) = setup("states");
        let work = dir.0.join("work");
        let mut a = window();
        let mut names = vec!["same", "touched", "changed", "saved", "gone", "late"];
        names.extend(cfg!(unix).then_some("pipe"));
        for name in names {
            let file = work.join(name);
            fs::write(&file, "disk").unwrap();
            let mut doc = doc(&file);
            if name == "late" {
                doc.mtime = doc.mtime.map(|t| t - 5000); // changed after it was loaded, before the first backup
            }
            a.write("a", name, doc, "mine").unwrap();
        }
        crash(a);
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(work.join("touched"), "disk").unwrap();
        fs::write(work.join("changed"), "disk 2").unwrap();
        fs::write(work.join("saved"), "mine").unwrap();
        fs::remove_file(work.join("gone")).unwrap();
        #[cfg(unix)]
        {
            fs::remove_file(work.join("pipe")).unwrap();
            assert!(os::command("mkfifo").arg(work.join("pipe")).status().unwrap().success());
        }
        let mut b = window();
        let found = list(&b.find("b", None, &[]).unwrap());
        let mut wanted = vec!["changed=mine:changed", "gone=mine:gone", "late=mine:changed", "pipe=mine:changed", "same=mine:same", "touched=mine:same"];
        wanted.retain(|w| cfg!(unix) || !w.starts_with("pipe"));
        assert_eq!(found, wanted);
        assert!(!b.home.join("b/saved.backup").exists());
    }

    #[test]
    fn damaged_backups_are_put_aside_and_the_rest_comes_back() {
        let (dir, window) = setup("damaged");
        let file = dir.0.join("work/a");
        fs::write(&file, "disk").unwrap();
        let mut a = window();
        for id in ["good", "short", "flipped", "empty", "head"] {
            a.write("a", id, doc(&file), "some unsaved text").unwrap();
        }
        let own = a.home.join("a");
        crash(a);
        let change = |id: &str, f: &dyn Fn(Vec<u8>) -> Vec<u8>| {
            let p = own.join(format!("{id}.backup"));
            fs::write(&p, f(fs::read(&p).unwrap())).unwrap();
        };
        change("short", &|b| b[..b.len() - 3].to_vec());
        change("flipped", &|mut b| {
            *b.last_mut().unwrap() ^= 1;
            b
        });
        change("empty", &|_| Vec::new());
        change("head", &|b| b"\xff{".iter().copied().chain(b).collect());
        fs::write(own.join(".half.backup.dewim-1-0"), "never finished").unwrap();
        let mut b = window();
        let found = b.find("b", None, &[]).unwrap();
        assert_eq!(list(&found), ["a=some unsaved text:same"]);
        assert_eq!(found.get("damaged").as_arr().unwrap().len(), 4);
        assert!(found.get("damaged").as_arr().unwrap().iter().all(|p| Path::new(p.as_str().unwrap()).exists()));
        assert!(!own.exists());
        assert_eq!(b.find("b", None, &[]).unwrap().get("damaged"), &Vec::<Json>::new().into());
    }

    #[test]
    fn many_windows_starting_at_once_share_the_work_out() {
        let (dir, window) = setup("race");
        let file = dir.0.join("work/a");
        fs::write(&file, "disk").unwrap();
        let mut a = window();
        for n in 0..20 {
            a.write(&format!("old-{}", n % 4), &n.to_string(), doc(&file), &format!("text {n}")).unwrap();
        }
        crash(a);
        let all: Vec<_> = std::thread::scope(|s| {
            let jobs: Vec<_> = (0..6)
                .map(|n| {
                    let mut w = window();
                    s.spawn(move || (w.find(&format!("new-{n}"), None, &[]).unwrap(), w))
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        let mut found: Vec<_> = all.iter().flat_map(|(f, _)| list(f)).collect();
        found.sort();
        found.dedup();
        assert_eq!((found.len(), all.iter().map(|(f, _)| list(f).len()).sum::<usize>()), (20, 20));
    }

    #[test]
    fn a_copy_overwrites_nothing_and_stays_private() {
        let (dir, _) = setup("copy");
        let file = dir.0.join("work/.a b.tar.gz");
        fs::write(&file, "disk").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let one = keep_copy(&file, "one").unwrap();
        let two = keep_copy(&file, "two").unwrap();
        assert_eq!(one.file_name().unwrap(), ".a b.tar (unsaved).gz");
        assert_eq!((fs::read_to_string(&one).unwrap(), fs::read_to_string(&two).unwrap()), ("one".into(), "two".into()));
        #[cfg(unix)]
        assert_eq!(fs::metadata(&two).unwrap().permissions().mode() & 0o777, 0o600);
        for bad in ["", "..", "a/b", "a.b", &"x".repeat(65)] {
            assert!(super::name(bad).is_err());
        }
    }
}
