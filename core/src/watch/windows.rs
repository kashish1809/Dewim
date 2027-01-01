//! The Windows part of watching: one request to ReadDirectoryChangesW covers a folder with all
//! that is in it. An open file outside it is seen through the folder that it is in.

use super::{common::*, *};
use crate::{cli, trust::key};
use std::{
    collections::HashMap,
    ffi::{c_void, OsString},
    fs::{self, File},
    io::{self, ErrorKind},
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    path::Path,
    ptr,
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant, SystemTime},
};

const FILE_LIST_DIRECTORY: u32 = 0x1;
/// FILE_SHARE_READ, WRITE and DELETE: others can do anything with the folder, also rename and delete it.
const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

/// FILE_NOTIFY_CHANGE_FILE_NAME, DIR_NAME, SIZE and LAST_WRITE.
const FILTER: u32 = 0x1 | 0x2 | 0x8 | 0x10;
const ADDED: u32 = 1;
const MODIFIED: u32 = 3;
const RENAMED_NEW_NAME: u32 = 5;

const ERROR_INVALID_PARAMETER: i32 = 87;
const ERROR_IO_INCOMPLETE: i32 = 996;
const ERROR_IO_PENDING: i32 = 997;
const ERROR_NOTIFY_ENUM_DIR: i32 = 1022;

const INFINITE: u32 = u32::MAX;
const WAIT_FAILED: u32 = u32::MAX;
/// WaitForMultipleObjects takes 64 handles, and one of them ends the sleep.
const MAX_WATCHES: usize = 63;

/// Bytes for changes that come in between two requests, for a folder with all in it and for one
/// folder alone. Network drives refuse more than the smaller one.
const BIG: usize = 1024 * 1024;
const SMALL: usize = 64 * 1024;

/// How often to look at the open files themselves. Windows reports what a program writes to a
/// file only when it closes it, which one that writes a log never does, and some network drives report nothing.
const LOOK: Duration = Duration::from_secs(2);

/// OVERLAPPED, in which Windows keeps the state of a request.
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: RawHandle,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateEventW(security: *const c_void, manual_reset: i32, set: i32, name: *const u16) -> RawHandle;
    fn SetEvent(event: RawHandle) -> i32;
    fn WaitForMultipleObjects(count: u32, handles: *const RawHandle, all: i32, ms: u32) -> u32;
    fn ReadDirectoryChangesW(
        folder: RawHandle,
        buffer: *mut c_void,
        size: u32,
        subtree: i32,
        filter: u32,
        written: *mut u32,
        request: *mut Overlapped,
        routine: *const c_void,
    ) -> i32;
    fn GetOverlappedResult(file: RawHandle, request: *const Overlapped, written: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(file: RawHandle, request: *const Overlapped) -> i32;
    fn GetFinalPathNameByHandleW(file: RawHandle, name: *mut u16, size: u32, flags: u32) -> u32;
}

fn event(manual_reset: bool) -> io::Result<OwnedHandle> {
    // SAFETY: both pointers may be null: the usual security, and no name.
    let handle = unsafe { CreateEventW(ptr::null(), manual_reset.into(), 0, ptr::null()) };
    // SAFETY: a handle that Windows just gave us, which nothing else owns.
    if handle.is_null() { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedHandle::from_raw_handle(handle) }) }
}

/// Ends the thread's sleep.
pub struct Wake(OwnedHandle);

impl Wake {
    pub fn new() -> io::Result<Wake> {
        event(false).map(Wake)
    }
    pub fn wake(&self) {
        // SAFETY: the event is open for as long as this exists.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }
}

/// Sleeps until one of these events is set, or for this long.
fn wait(events: &[RawHandle], time: Option<Duration>) {
    // Whole milliseconds, rounded up, or the last one would be spent spinning.
    let ms = time.map_or(INFINITE, |t| t.as_micros().div_ceil(1000).min(u128::from(INFINITE - 1)) as u32);
    // SAFETY: there are as many handles as it says, at most 64, and their owners outlive the call.
    if unsafe { WaitForMultipleObjects(events.len() as u32, events.as_ptr(), 0, ms) } == WAIT_FAILED {
        thread::sleep(REST); // it shouldn't, but then at least without spinning
    }
}

// ---------- One folder ----------

/// A folder that is being watched, with a request open at any time.
struct Watch {
    /// The folder as the page writes it, and where it really is.
    path: PathBuf,
    real: PathBuf,
    /// What its changes are about. None when it is only watched for the open files in it.
    kind: Option<Kind>,
    /// Whether everything in its folders counts too.
    deep: bool,
    folder: File,
    /// Its name when it was opened, in Windows' own words, if it has one.
    name: Option<Vec<u16>>,
    /// Set when the request is done.
    done: OwnedHandle,
    /// Windows writes to these two while a request is open, so they keep their place in memory,
    /// and only raw pointers lead to them. Both come from a Box.
    request: *mut Overlapped,
    buffer: *mut [u32],
    asked: bool,
}

impl Watch {
    fn open(path: &Path, kind: Option<Kind>, deep: bool) -> io::Result<Watch> {
        match Watch::with(path, kind, deep, if deep { BIG } else { SMALL }) {
            Err(e) if deep && e.raw_os_error() == Some(ERROR_INVALID_PARAMETER) => Watch::with(path, kind, deep, SMALL),
            other => other,
        }
    }

    fn with(path: &Path, kind: Option<Kind>, deep: bool, size: usize) -> io::Result<Watch> {
        let folder = File::options()
            .access_mode(FILE_LIST_DIRECTORY)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
            .open(path)?;
        let done = event(true)?;
        let request = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: done.as_raw_handle() };
        let mut watch = Watch {
            path: path.to_owned(),
            real: os::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
            kind,
            deep,
            name: name(&folder),
            folder,
            done,
            request: Box::into_raw(Box::new(request)),
            // As numbers of four bytes, because Windows wants it to start at a multiple of four.
            buffer: Box::into_raw(vec![0u32; size / 4].into_boxed_slice()),
            asked: false,
        };
        watch.ask()?;
        Ok(watch)
    }

    /// Ask for the next changes. Those since the last request come at once: Windows collects them
    /// from the first request until the folder is closed.
    fn ask(&mut self) -> io::Result<()> {
        let mut unused = 0;
        // SAFETY: no request is open, so the two pointers are ours to pass on. What they lead to has
        // the size given here, and `drop` frees it only when Windows is done with it.
        let started = unsafe {
            (*self.request).internal = 0;
            (*self.request).internal_high = 0;
            ReadDirectoryChangesW(
                self.folder.as_raw_handle(),
                self.buffer.cast(),
                self.buffer.len() as u32 * 4,
                self.deep.into(),
                FILTER,
                &mut unused,
                self.request,
                ptr::null(),
            )
        };
        let error = io::Error::last_os_error();
        self.asked = started != 0 || error.raw_os_error() == Some(ERROR_IO_PENDING);
        if self.asked { Ok(()) } else { Err(error) }
    }

    /// What the request brought, as kinds of change and names in this folder. None while it is
    /// open. An empty list means that there was too much to keep.
    fn take(&mut self) -> Option<io::Result<Vec<(u32, PathBuf)>>> {
        let mut written = 0;
        // SAFETY: the request is the one this folder was last asked with, and this doesn't wait.
        let done = unsafe { GetOverlappedResult(self.folder.as_raw_handle(), self.request, &mut written, 0) };
        let error = io::Error::last_os_error();
        if done == 0 && error.raw_os_error() == Some(ERROR_IO_INCOMPLETE) {
            return None;
        }
        self.asked = false;
        if done == 0 {
            return Some(if error.raw_os_error() == Some(ERROR_NOTIFY_ENUM_DIR) { Ok(vec![]) } else { Err(error) });
        }
        // SAFETY: Windows is done with the buffer until `ask` gives it back, and all of it has a value from the start.
        let buffer = unsafe { &*self.buffer };
        let used = &buffer[..(written as usize).div_ceil(4).min(buffer.len())];
        Some(Ok(records(used).into_iter().map(|(action, name)| (action, OsString::from_wide(&name).into())).collect()))
    }

    /// Whether the folder has another name or place now, or is gone.
    fn moved(&self) -> bool {
        name(&self.folder) != self.name
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // SAFETY: if a request is open, it is this one on this folder. The second call waits until Windows
        // is done with it, whether the first one came in time or not. After that nobody else uses the
        // two pointers, which came from Box::into_raw.
        unsafe {
            if self.asked {
                CancelIoEx(self.folder.as_raw_handle(), self.request);
                GetOverlappedResult(self.folder.as_raw_handle(), self.request, &mut 0, 1);
            }
            drop(Box::from_raw(self.request));
            drop(Box::from_raw(self.buffer));
        }
    }
}

/// The path of an open folder, which changes when it is renamed. None when there is none to be had.
fn name(folder: &File) -> Option<Vec<u16>> {
    let mut name = vec![0u16; 1024];
    loop {
        // SAFETY: Windows writes at most as much as there is room for.
        let n = unsafe { GetFinalPathNameByHandleW(folder.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0) } as usize;
        // When the room is too small, this is how much it takes.
        if n > name.len() {
            name.resize(n, 0);
            continue;
        }
        name.truncate(n);
        return Some(name).filter(|n| !n.is_empty());
    }
}

// ---------- The thread ----------

/// What the thread is to run.
pub fn prepare(root: Option<PathBuf>, sink: Sink) -> Result<impl FnOnce(&Shared) + Send, String> {
    Ok(move |shared: &Shared| Watcher::new(root, sink).run(shared))
}

/// Size and time of a file, or None without one.
type Stamp = Option<(u64, Option<SystemTime>)>;

fn stamp(file: &Path) -> Stamp {
    fs::metadata(file).ok().map(|m| (m.len(), m.modified().ok()))
}

struct Watcher {
    sink: Sink,
    root: Option<PathBuf>,
    watches: Vec<Watch>,
    /// The open files, each with how it looked when it was last reported.
    open: Vec<PathBuf>,
    seen: HashMap<PathBuf, Stamp>,
    /// The open files by the paths that Windows may report them under.
    names: HashMap<String, Vec<PathBuf>>,
    news: News,
    /// When to look again for a folder that is gone.
    retry: Option<Instant>,
    look_at: Instant,
}

impl Watcher {
    fn new(root: Option<PathBuf>, sink: Sink) -> Self {
        Watcher {
            sink,
            root,
            watches: vec![],
            open: vec![],
            seen: HashMap::new(),
            names: HashMap::new(),
            news: News::new(),
            retry: None,
            look_at: Instant::now() + LOOK,
        }
    }

    fn run(mut self, shared: &Shared) {
        let mut rest = false;
        self.watch_root();
        loop {
            let mut events = vec![shared.wake.0.as_raw_handle()];
            if !rest {
                events.extend(self.watches.iter().map(|w| w.done.as_raw_handle()));
            }
            wait(&events, if rest { Some(REST) } else { self.timeout() });
            if shared.stop.load(Ordering::SeqCst) {
                return;
            }
            let mail = lock(&shared.mail).take();
            if let Some((files, answer)) = mail {
                let _ = answer.send(self.set_open(files));
            }
            rest = !rest && self.read_events();
            self.tick();
        }
    }

    /// Time until something has to be done without a new event.
    fn timeout(&self) -> Option<Duration> {
        let look = (!self.watches.is_empty() || !self.open.is_empty()).then_some(self.look_at);
        let next = [self.news.due, self.retry, look].into_iter().flatten().min()?;
        Some(next.saturating_duration_since(Instant::now()))
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.look_at <= now {
            self.look();
            self.look_at = Instant::now() + LOOK;
        }
        if self.news.is_due(now) {
            // Before the page is told, so that whatever changes after this is reported again.
            for (file, seen) in &mut self.seen {
                if self.news.all || self.news.paths.contains(file) {
                    *seen = stamp(file);
                }
            }
            self.news.send(now, &self.sink);
        }
        if self.retry.is_some_and(|t| t <= now) {
            self.retry = Some(now + SLOW);
            if self.root.as_ref().is_none_or(|r| r.is_dir()) {
                self.restart();
            }
        }
    }

    /// Forget everything and watch anew.
    fn restart(&mut self) {
        self.retry = None;
        self.watches.clear();
        self.watch_root();
        let open = std::mem::take(&mut self.open);
        self.set_open(open);
        // Nobody watched in the meantime.
        self.news.report_all();
    }

    // ----- Watching folders -----

    /// Watch the open folder, and the files of Git that are outside it.
    fn watch_root(&mut self) {
        let Some(root) = self.root.clone() else { return };
        match Watch::open(&root, Some(Kind::Tree), true) {
            Ok(watch) => self.watches.push(watch),
            Err(_) if !root.is_dir() => self.retry = Some(Instant::now() + SLOW),
            Err(_) => {} // not ours to read, or on a drive that reports nothing
        }
        for (dir, kind) in git_folders(&root) {
            if inside(&root, &dir) {
                continue;
            }
            // Not all that is in a .git folder: its objects would only be in the way.
            if kind == Kind::Git {
                self.watches.extend(Watch::open(&dir.join("refs"), Some(Kind::Refs), true));
            }
            self.watches.extend(Watch::open(&dir, Some(kind), kind == Kind::Refs));
        }
    }

    /// Watch the folders of the open files. Returns the files that can't be watched.
    fn set_open(&mut self, files: Vec<PathBuf>) -> Vec<PathBuf> {
        let (mut old, kept) = self.watches.drain(..).partition(|w| w.kind.is_none());
        self.watches = kept;
        self.names.clear();
        let mut missed = vec![];
        for file in &files {
            // A link changes when it is replaced and when the file it leads to changes.
            let real = os::canonicalize(file).ok().filter(|r| key(r) != key(file));
            let mut ok = true;
            for path in [Some(file), real.as_ref()].into_iter().flatten() {
                let Some(dir) = path.parent() else { continue };
                self.names.entry(key(path)).or_default().push(file.clone());
                ok &= self.covers(path) || self.watch_folder(dir, &mut old);
            }
            if !ok {
                missed.push(file.clone());
            }
        }
        self.seen = files.iter().map(|f| (f.clone(), self.seen.get(f).copied().unwrap_or_else(|| stamp(f)))).collect();
        self.open = files;
        missed
    }

    /// Whether the watch on the open folder sees this path. Not when a link in the folder leads out
    /// of it, but then the real path is somewhere else.
    fn covers(&self, path: &Path) -> bool {
        self.watches.iter().any(|w| w.kind == Some(Kind::Tree) && (inside(&w.path, path) || inside(&w.real, path)))
    }

    /// Watch one folder for the open files in it, with a watch from before if there is one. False when that can't be.
    fn watch_folder(&mut self, dir: &Path, old: &mut Vec<Watch>) -> bool {
        let wanted = key(dir);
        let same = |w: &Watch| key(&w.path) == wanted || key(&w.real) == wanted;
        if self.watches.iter().any(same) {
            return true;
        }
        let watch = match old.iter().position(same) {
            Some(i) => Ok(old.swap_remove(i)),
            None if self.watches.len() >= MAX_WATCHES => return false,
            None => Watch::open(dir, None, false),
        };
        let ok = watch.is_ok();
        self.watches.extend(watch);
        ok
    }

    /// A folder was deleted or renamed, or its drive is gone. It may come back under its old name.
    fn lost(&mut self, i: usize) {
        // This closes it too, and only then does Windows finish deleting it.
        if self.watches.swap_remove(i).kind == Some(Kind::Tree) {
            self.news.report_all();
        }
        self.retry = Some(Instant::now() + SLOW);
    }

    // ----- Changes -----

    /// See LOOK. A folder that is renamed says nothing either, and goes on reporting under its old name.
    fn look(&mut self) {
        while let Some(i) = self.watches.iter().position(Watch::moved) {
            self.lost(i);
        }
        for (file, seen) in &mut self.seen {
            let now = stamp(file);
            if std::mem::replace(seen, now) != now {
                self.news.report(file.clone());
            }
        }
    }

    /// True when there were any.
    fn read_events(&mut self) -> bool {
        let (mut any, mut i) = (false, 0);
        while let Some(watch) = self.watches.get_mut(i) {
            let Some(changes) = watch.take() else {
                i += 1;
                continue;
            };
            any = true;
            let (path, real, kind) = (watch.path.clone(), watch.real.clone(), watch.kind);
            let changes = match changes {
                Ok(changes) if !watch.moved() && watch.ask().is_ok() => changes,
                _ => {
                    self.lost(i); // another watch has its place now
                    continue;
                }
            };
            if changes.is_empty() {
                self.news.report_all();
            }
            for (action, name) in changes {
                self.event(&path, &real, kind, action, name);
            }
            i += 1;
        }
        any
    }

    fn event(&mut self, folder: &Path, real: &Path, kind: Option<Kind>, action: u32, name: PathBuf) {
        // Windows may use the short form of a name, such as PROGRA~1.
        let short = name.as_os_str().as_encoded_bytes().contains(&b'~');
        let long = if short { cli::on_disk(folder, &name).strip_prefix(folder).ok().map(PathBuf::from) } else { None };
        let name = long.unwrap_or(name);
        let path = folder.join(&name);
        let open: Vec<_> = [&path, &real.join(&name)].iter().filter_map(|p| self.names.get(&key(p))).flatten().cloned().collect();
        let about = kind.and_then(|k| name.iter().try_fold(k, Kind::of));
        if open.is_empty() && (about.is_none() || about == Some(Kind::Tree) && self.news.all) {
            return;
        }
        let there = fs::symlink_metadata(&path);
        if action == MODIFIED {
            // The date of a folder changes with each file in it, and for a file that is gone by now there is another event.
            let needless = match &there {
                Ok(m) => m.is_dir(),
                Err(e) => e.kind() == ErrorKind::NotFound,
            };
            if needless {
                return;
            }
        }
        open.into_iter().for_each(|file| self.news.report(file));
        match about {
            Some(Kind::Tree) => {
                self.news.report(path.clone());
                // What was in a folder before it was moved here has no events of its own.
                if matches!(action, ADDED | RENAMED_NEW_NAME) && there.is_ok_and(|m| m.is_dir()) {
                    self.contents(&path);
                }
            }
            Some(_) => self.news.report_git(),
            None => {}
        }
    }

    /// Report everything in a new folder.
    fn contents(&mut self, folder: &Path) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if self.news.all {
                return;
            }
            match Kind::Tree.of(&entry.file_name()) {
                Some(Kind::Tree) => {
                    self.news.report(entry.path());
                    if entry.file_type().is_ok_and(|t| t.is_dir()) {
                        self.contents(&entry.path());
                    }
                }
                Some(_) => self.news.report_git(),
                None => {}
            }
        }
    }
}

/// Whether a path is this folder or in it.
fn inside(folder: &Path, path: &Path) -> bool {
    Path::new(&key(path)).starts_with(key(folder))
}
