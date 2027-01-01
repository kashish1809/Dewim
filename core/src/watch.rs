//! Notices when other programs change the open folder or the open files, through inotify on
//! Linux and ReadDirectoryChangesW on Windows (watch/windows.rs). A thread collects changes
//! for a moment and sends them together as "files-watch" {paths, git, all}.

use crate::{os, ssh, Json, Res};
use std::path::PathBuf;

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        // Replaces the current watch. `files` are the open files: those outside the
        // folder, behind a link or in a hidden folder are only seen this way.
        "set" => {
            let root = a.get("root").as_str().map(PathBuf::from);
            let files: Vec<_> = a.get("files").as_arr().unwrap_or(&[]).iter().filter_map(|f| f.as_str().map(PathBuf::from)).collect();
            if root.iter().chain(&files).any(|p| !p.is_absolute()) {
                return Err("watch.set needs absolute paths".into());
            }
            // Nothing here sees what happens on another computer.
            let (far, files): (Vec<_>, _) = files.into_iter().partition(|f| f.to_str().and_then(ssh::locate).is_some());
            let far = ssh::watch(a.get("root").as_str(), far);
            let root = root.filter(|r| r.to_str().and_then(ssh::locate).is_none());
            let mut out = imp::set(root, files)?;
            if let Json::Obj(out) = &mut out {
                if let Some(Json::Arr(missed)) = out.get_mut("missed") {
                    missed.extend(far.iter().map(|p| Json::from(os::path_text(p))));
                }
            }
            Ok(out)
        }
        _ => Err(format!("unknown command watch.{cmd}")),
    }
}

/// Stop watching and wait for the thread to end.
pub fn shutdown() {
    imp::shutdown();
}

#[cfg(not(any(target_os = "linux", windows)))]
mod imp {
    use super::*;

    /// "supported: false" tells the frontend to keep checking by itself.
    pub fn set(_: Option<PathBuf>, _: Vec<PathBuf>) -> Res {
        Ok(obj! { "supported" => false })
    }
    pub fn shutdown() {}
}

#[cfg(any(target_os = "linux", windows))]
use common as imp;

/// The same on both systems: the thread, what counts as a change, and when changes are sent.
#[cfg(any(target_os = "linux", windows))]
mod common {
    #[cfg(target_os = "linux")]
    use super::linux as system;
    #[cfg(windows)]
    use super::windows as system;
    use super::*;
    use crate::files::HIDDEN;
    use std::{
        collections::BTreeSet,
        ffi::OsStr,
        fs,
        path::Path,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc, Mutex, MutexGuard,
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };

    /// How long changes are collected. Doubles up to MAX_WINDOW while they come without a break.
    const WINDOW: Duration = Duration::from_millis(100);
    const MAX_WINDOW: Duration = Duration::from_millis(800);
    /// Pause between reads, so a program that writes all the time doesn't wake us each time.
    pub const REST: Duration = Duration::from_millis(20);
    /// How often to look again for a folder that is gone. On Linux also how often an open file is
    /// reported that is written to but never closed, such as a log.
    pub const SLOW: Duration = Duration::from_secs(1);
    const MAX_PATHS: usize = 500;

    pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- Starting and stopping ----------

    pub type Sink = Arc<dyn Fn(&str, &Json) + Send + Sync>;
    /// The open files, and where to answer which of them can't be watched.
    type Mail = (Vec<PathBuf>, mpsc::Sender<Vec<PathBuf>>);

    /// What the thread and its callers share.
    pub struct Shared {
        pub wake: system::Wake,
        pub stop: AtomicBool,
        pub mail: Mutex<Option<Mail>>,
    }

    impl Shared {
        fn stop(&self) {
            self.stop.store(true, Ordering::SeqCst);
            self.wake.wake();
        }
    }

    pub struct Running {
        root: Option<PathBuf>,
        shared: Arc<Shared>,
        thread: JoinHandle<()>,
    }

    static CURRENT: Mutex<Option<Running>> = Mutex::new(None);

    pub fn set(root: Option<PathBuf>, files: Vec<PathBuf>) -> Res {
        set_in(&CURRENT, root, files, Arc::new(crate::emit))
    }

    pub fn shutdown() {
        stop_in(&CURRENT);
    }

    pub fn set_in(slot: &Mutex<Option<Running>>, root: Option<PathBuf>, files: Vec<PathBuf>, sink: Sink) -> Res {
        let (tx, rx) = mpsc::channel();
        {
            let mut current = lock(slot);
            // The same folder is not read again just because a file was opened.
            if !current.as_ref().is_some_and(|r| r.root == root && !r.thread.is_finished()) {
                // The old thread ends by itself; waiting could take long on a slow drive.
                if let Some(old) = current.take() {
                    old.shared.stop();
                }
                *current = Some(start(root, sink)?);
            }
            if let Some(r) = &*current {
                *lock(&r.shared.mail) = Some((files.clone(), tx));
                r.shared.wake.wake();
            }
        }
        // No answer: the thread hangs on a slow drive or has been replaced.
        let missed = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(files);
        let missed: Vec<_> = missed.iter().map(|p| os::path_text(p)).collect();
        Ok(obj! { "supported" => true, "missed" => missed })
    }

    pub fn stop_in(slot: &Mutex<Option<Running>>) {
        let Some(r) = lock(slot).take() else { return };
        r.shared.stop();
        for _ in 0..200 {
            if r.thread.is_finished() {
                let _ = r.thread.join();
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn start(root: Option<PathBuf>, sink: Sink) -> Result<Running, String> {
        let run = system::prepare(root.clone(), sink)?;
        let shared = Arc::new(Shared { wake: system::Wake::new().map_err(|e| e.to_string())?, stop: AtomicBool::new(false), mail: Mutex::new(None) });
        let theirs = shared.clone();
        let thread = thread::Builder::new().name("watch".into()).spawn(move || run(&theirs)).map_err(|e| e.to_string())?;
        Ok(Running { root, shared, thread })
    }

    // ---------- Changes ----------

    /// Changes that are not sent yet.
    pub struct News {
        pub paths: BTreeSet<PathBuf>,
        pub git: bool,
        pub all: bool,
        pub due: Option<Instant>,
        window: Duration,
        busy_until: Instant,
    }

    impl News {
        pub fn new() -> News {
            News { paths: BTreeSet::new(), git: false, all: false, due: None, window: WINDOW, busy_until: Instant::now() }
        }

        fn stir(&mut self) {
            if self.due.is_none() {
                let now = Instant::now();
                self.window = if now < self.busy_until { (self.window * 2).min(MAX_WINDOW) } else { WINDOW };
                self.due = Some(now + self.window);
            }
        }

        pub fn report(&mut self, path: PathBuf) {
            self.stir();
            if !self.all {
                self.paths.insert(path);
                if self.paths.len() > MAX_PATHS {
                    self.report_all();
                }
            }
        }

        pub fn report_all(&mut self) {
            self.stir();
            self.all = true;
            // Half a list could be mistaken for the whole.
            self.paths.clear();
        }

        pub fn report_git(&mut self) {
            self.stir();
            self.git = true;
        }

        /// Whether it is time to send them.
        pub fn is_due(&self, now: Instant) -> bool {
            self.due.is_some_and(|t| t <= now)
        }

        pub fn send(&mut self, now: Instant, sink: &Sink) {
            self.due = None;
            self.busy_until = now + WINDOW / 2;
            let paths: Vec<_> = std::mem::take(&mut self.paths).iter().map(|p| os::path_text(p)).collect();
            sink("files-watch", &obj! { "paths" => paths, "git" => self.git, "all" => self.all });
            (self.git, self.all) = (false, false);
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Kind {
        /// A folder of the tree.
        Tree,
        /// A .git folder, where only HEAD, index and refs count.
        Git,
        /// .git/refs or a folder in it.
        Refs,
    }

    impl Kind {
        /// What something in such a folder is, by its name. None for what nobody wants to know about.
        pub fn of(self, name: &OsStr) -> Option<Kind> {
            match self {
                Kind::Tree if name == ".git" => Some(Kind::Git),
                Kind::Tree if HIDDEN.iter().any(|h| name == *h) || own_temp(name) => None,
                Kind::Tree => Some(Kind::Tree),
                Kind::Git if name == "refs" => Some(Kind::Refs),
                Kind::Git if name == "HEAD" || name == "index" => Some(Kind::Git),
                Kind::Git => None,
                Kind::Refs if name.as_encoded_bytes().ends_with(b".lock") => None,
                Kind::Refs => Some(Kind::Refs),
            }
        }
    }

    /// Takes apart what ReadDirectoryChangesW writes: for each change a FILE_NOTIFY_INFORMATION, which is the
    /// distance to the next one or 0, the kind of change, the length of the name, and the name itself.
    #[cfg(any(windows, test))]
    pub fn records(mut words: &[u32]) -> Vec<(u32, Vec<u16>)> {
        let mut out = vec![];
        while let [next, action, bytes, name @ ..] = words {
            out.push((*action, name.iter().flat_map(|w| [*w as u16, (*w >> 16) as u16]).take(*bytes as usize / 2).collect()));
            words = match *next as usize / 4 {
                0 => &[],
                n => words.get(n..).unwrap_or(&[]),
            };
        }
        out
    }

    /// ".name.dewim-123-0", which files::write_atomic renames over the real file.
    fn own_temp(name: &OsStr) -> bool {
        let Some((start, end)) = name.to_str().and_then(|n| n.rsplit_once(".dewim-")) else { return false };
        let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        start.starts_with('.') && end.split_once('-').is_some_and(|(pid, n)| number(pid) && number(n))
    }

    /// The Git folders of the repository that `root` is in. A linked worktree has
    /// a .git file that names its own folder, and that one names the shared folder.
    pub fn git_folders(root: &Path) -> Vec<(PathBuf, Kind)> {
        let Some(repo) = root.ancestors().find(|a| a.join(".git").exists()) else { return vec![] };
        let dot = repo.join(".git");
        if dot.is_dir() {
            return vec![(dot, Kind::Git)];
        }
        let text = fs::read_to_string(&dot).unwrap_or_default();
        let Some(dir) = text.trim().strip_prefix("gitdir:").map(|d| repo.join(d.trim())) else { return vec![] };
        let shared = fs::read_to_string(dir.join("commondir")).ok().map(|c| (dir.join(c.trim()).join("refs"), Kind::Refs));
        [(dir, Kind::Git)].into_iter().chain(shared).collect()
    }
}

#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
mod linux {
    use super::{common::*, *};
    use std::{
        collections::{BTreeMap, HashMap, VecDeque},
        ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString, OsStr, OsString},
        fs, io,
        ops::Bound,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::OsStrExt,
        },
        path::Path,
        rc::Rc,
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };

    const MODIFY: u32 = 0x2;
    const CLOSE_WRITE: u32 = 0x8;
    const MOVED_FROM: u32 = 0x40;
    const MOVED_TO: u32 = 0x80;
    const CREATE: u32 = 0x100;
    const DELETE: u32 = 0x200;
    const DELETE_SELF: u32 = 0x400;
    const MOVE_SELF: u32 = 0x800;
    const Q_OVERFLOW: u32 = 0x4000;
    const IGNORED: u32 = 0x8000;
    const ONLYDIR: u32 = 0x0100_0000;
    const DONT_FOLLOW: u32 = 0x0200_0000;
    const EXCL_UNLINK: u32 = 0x0400_0000;
    const ISDIR: u32 = 0x4000_0000;
    // The same for every watch, because adding a folder again replaces its mask.
    const MASK: u32 = MODIFY | CLOSE_WRITE | MOVED_FROM | MOVED_TO | CREATE | DELETE | DELETE_SELF | MOVE_SELF | ONLYDIR | EXCL_UNLINK;

    const CLOEXEC: c_int = 0o2000000;
    const NONBLOCK: c_int = 0o4000;
    const POLLIN: i16 = 1;

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: i16,
        revents: i16,
    }

    extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, path: *const c_char, mask: u32) -> c_int;
        fn inotify_rm_watch(fd: c_int, wd: c_int) -> c_int;
        fn eventfd(value: c_uint, flags: c_int) -> c_int;
        fn poll(fds: *mut PollFd, n: c_ulong, timeout: c_int) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, len: usize) -> isize;
        fn write(fd: c_int, buf: *const c_void, len: usize) -> isize;
    }

    fn owned(fd: c_int) -> io::Result<OwnedFd> {
        // SAFETY: a descriptor the kernel just gave us, which nothing else owns.
        if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(unsafe { OwnedFd::from_raw_fd(fd) }) }
    }

    fn inotify() -> io::Result<OwnedFd> {
        // SAFETY: no pointers involved.
        owned(unsafe { inotify_init1(CLOEXEC | NONBLOCK) })
    }

    /// Ends the thread's sleep.
    pub struct Wake(OwnedFd);

    impl Wake {
        pub fn new() -> io::Result<Wake> {
            // SAFETY: no pointers involved.
            owned(unsafe { eventfd(0, CLOEXEC | NONBLOCK) }).map(Wake)
        }
        pub fn wake(&self) {
            // SAFETY: an eventfd takes exactly these 8 bytes, which live through the call.
            unsafe { write(self.0.as_raw_fd(), (&1u64 as *const u64).cast(), 8) };
        }
    }

    /// What the thread is to run, once it is certain that this can work.
    pub fn prepare(root: Option<PathBuf>, sink: Sink) -> Result<impl FnOnce(&Shared) + Send, String> {
        let fd = inotify().map_err(|e| {
            const EMFILE: i32 = 24;
            match e.raw_os_error() {
                Some(EMFILE) => "Can't watch for file changes: too many programs do so already. To raise the limit, run: sudo sysctl fs.inotify.max_user_instances=512".to_string(),
                _ => format!("Can't watch for file changes: {e}"),
            }
        })?;
        Ok(move |shared: &Shared| Watcher::new(fd, root, sink).run(shared))
    }

    // ---------- The thread ----------

    struct Dir {
        path: Rc<Path>,
        kind: Kind,
    }

    /// A folder that still has to be watched and read.
    struct Job {
        path: PathBuf,
        kind: Kind,
        /// Whether the folder is new, so that what is in it counts as a change.
        new: bool,
    }

    struct Watcher {
        fd: OwnedFd,
        sink: Sink,
        root: Option<PathBuf>,
        /// Watched folders by watch descriptor, and the way back.
        dirs: HashMap<c_int, Dir>,
        by_path: BTreeMap<Rc<Path>, c_int>,
        /// The open files, and the names to look for in their folders.
        open: Vec<PathBuf>,
        names: HashMap<c_int, Vec<(OsString, PathBuf)>>,
        jobs: VecDeque<Job>,
        told_limit: bool,

        news: News,
        /// Open files being written to, and when to report them if the writer hasn't closed them.
        slow: HashMap<PathBuf, Instant>,

        /// Changes were missed, so everything must be watched anew.
        broken: bool,
        /// When to look again for a folder that is gone.
        retry: Option<Instant>,
        /// Send "all" once the folders have been read again.
        all_after: bool,
    }

    impl Watcher {
        fn new(fd: OwnedFd, root: Option<PathBuf>, sink: Sink) -> Self {
            Watcher {
                fd,
                sink,
                root,
                dirs: HashMap::new(),
                by_path: BTreeMap::new(),
                open: vec![],
                names: HashMap::new(),
                jobs: VecDeque::new(),
                told_limit: false,
                news: News::new(),
                slow: HashMap::new(),
                broken: false,
                retry: None,
                all_after: false,
            }
        }

        fn run(mut self, shared: &Shared) {
            let mut buf = vec![0u8; 64 * 1024];
            let mut rest = false;
            self.watch_root();
            loop {
                let timeout = if !self.jobs.is_empty() { Some(Duration::ZERO) } else if rest { Some(REST) } else { self.timeout() };
                let mut fds = [shared.wake.0.as_raw_fd(), self.fd.as_raw_fd()].map(|fd| PollFd { fd, events: POLLIN, revents: 0 });
                // Whole milliseconds, rounded up, or the last one would be spent spinning.
                let ms = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000) as c_int);
                // SAFETY: both entries live through the call. While resting only the first is used.
                unsafe { poll(fds.as_mut_ptr(), if rest { 1 } else { 2 }, ms) };
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                if fds[0].revents != 0 {
                    // SAFETY: buf has room for the 8 bytes. This resets the counter.
                    unsafe { read(shared.wake.0.as_raw_fd(), buf.as_mut_ptr().cast(), 8) };
                    let mail = lock(&shared.mail).take();
                    if let Some((files, answer)) = mail {
                        let _ = answer.send(self.set_open(files));
                    }
                }
                rest = fds[1].revents != 0 && self.read_events(&mut buf);
                // A few at a time, so events and new requests don't wait for a large tree.
                for _ in 0..64 {
                    let Some(job) = self.jobs.pop_front() else { break };
                    self.scan(job);
                }
                self.tick();
            }
        }

        /// Time until something has to be done without a new event.
        fn timeout(&self) -> Option<Duration> {
            let next = self.slow.values().chain(&self.news.due).chain(&self.retry).min()?;
            Some(next.saturating_duration_since(Instant::now()))
        }

        fn tick(&mut self) {
            let now = Instant::now();
            if !self.slow.is_empty() {
                let (late, waiting): (HashMap<_, _>, _) = std::mem::take(&mut self.slow).into_iter().partition(|(_, at)| *at <= now);
                self.slow = waiting;
                late.into_keys().for_each(|p| self.news.report(p));
            }
            if self.all_after && self.jobs.is_empty() {
                self.all_after = false;
                self.news.report_all();
            }
            if self.news.is_due(now) {
                self.news.send(now, &self.sink);
                if std::mem::take(&mut self.broken) {
                    self.restart();
                }
            }
            if self.retry.is_some_and(|t| t <= now) {
                self.retry = Some(now + SLOW);
                if self.root.as_ref().is_none_or(|r| r.is_dir()) {
                    self.restart();
                }
            }
        }

        /// Forget everything and watch anew. A new inotify instance drops all old watches at once.
        fn restart(&mut self) {
            let Ok(fd) = inotify() else {
                self.retry = Some(Instant::now() + SLOW);
                return;
            };
            self.fd = fd;
            self.retry = None;
            self.dirs.clear();
            self.by_path.clear();
            self.names.clear();
            self.jobs.clear();
            let open = std::mem::take(&mut self.open);
            self.set_open(open);
            self.watch_root();
            // Nobody watched in the meantime.
            self.all_after = true;
        }

        // ----- Watching folders -----

        fn add(&self, path: &Path, flags: u32) -> io::Result<c_int> {
            let c = CString::new(path.as_os_str().as_bytes())?;
            // SAFETY: c is a NUL-terminated string that lives through the call.
            let wd = unsafe { inotify_add_watch(self.fd.as_raw_fd(), c.as_ptr(), MASK | flags) };
            if wd < 0 { Err(io::Error::last_os_error()) } else { Ok(wd) }
        }

        fn remove(&self, wd: c_int) {
            // SAFETY: no pointers involved. Fails harmlessly when the watch is already gone.
            unsafe { inotify_rm_watch(self.fd.as_raw_fd(), wd) };
        }

        /// Watch the folders of the open files. Returns the files that can't be watched.
        fn set_open(&mut self, files: Vec<PathBuf>) -> Vec<PathBuf> {
            let old = std::mem::take(&mut self.names);
            let mut missed = vec![];
            for file in &files {
                // A link changes when it is replaced and when the file it leads to changes.
                let real = os::canonicalize(file).ok().filter(|r| r != file);
                let mut ok = true;
                for path in [Some(file), real.as_ref()].into_iter().flatten() {
                    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { continue };
                    match self.add(dir, 0) {
                        Ok(wd) => self.names.entry(wd).or_default().push((name.into(), file.clone())),
                        Err(_) => ok = false,
                    }
                }
                if !ok {
                    missed.push(file.clone());
                }
            }
            for wd in old.keys().filter(|wd| !self.names.contains_key(wd) && !self.dirs.contains_key(wd)) {
                self.remove(*wd);
            }
            self.open = files;
            missed
        }

        fn watch_root(&mut self) {
            let Some(root) = self.root.clone() else { return };
            // Git's few folders first, in case the limit is reached. The nearest
            // folders of the tree come next, because the queue goes level by level.
            self.jobs.extend(git_folders(&root).into_iter().map(|(path, kind)| Job { path, kind, new: false }));
            self.jobs.push_back(Job { path: root, kind: Kind::Tree, new: false });
        }

        fn is_root(&self, path: &Path) -> bool {
            self.root.as_deref() == Some(path)
        }

        fn scan(&mut self, job: Job) {
            let Job { path, kind, new } = job;
            let root = self.is_root(&path);
            // Watch first and read after, so nothing slips through in between.
            // Links are not followed, except for the open folder itself.
            let wd = match self.add(&path, if root { 0 } else { DONT_FOLLOW }) {
                Ok(wd) => wd,
                Err(e) => {
                    const ENOMEM: i32 = 12;
                    const ENOSPC: i32 = 28;
                    if matches!(e.raw_os_error(), Some(ENOSPC | ENOMEM)) {
                        self.limit_reached();
                    } else if root && !path.is_dir() {
                        self.retry = Some(Instant::now() + SLOW);
                    }
                    return; // gone again, or not ours to read
                }
            };
            if self.dirs.get(&wd).is_some_and(|d| *d.path == *path) {
                return; // already read
            }
            self.insert(wd, &path, kind);
            for entry in fs::read_dir(&path).into_iter().flatten().flatten() {
                let name = entry.file_name();
                self.found(&path, kind, &name, entry.file_type().is_ok_and(|t| t.is_dir()), new);
            }
        }

        /// Something in a watched folder: report it if it's new, and watch it if it's a folder.
        fn found(&mut self, dir: &Path, kind: Kind, name: &OsStr, is_dir: bool, new: bool) {
            let Some(inside) = kind.of(name) else { return };
            let path = dir.join(name);
            if new && inside == Kind::Tree {
                self.news.report(path.clone());
            } else if new {
                self.news.report_git();
            }
            if is_dir {
                let job = Job { path, kind: inside, new };
                // A new folder is probably being filled right now, so it goes first.
                if new { self.jobs.push_front(job) } else { self.jobs.push_back(job) }
            }
        }

        fn insert(&mut self, wd: c_int, path: &Path, kind: Kind) {
            let path: Rc<Path> = path.into();
            if let Some(old) = self.dirs.insert(wd, Dir { path: path.clone(), kind }) {
                self.by_path.remove(&old.path);
            }
            if let Some(stale) = self.by_path.insert(path, wd) {
                self.dirs.remove(&stale);
            }
        }

        /// Stop watching a folder that was moved or deleted, and all folders in it.
        fn forget(&mut self, path: &Path) {
            // Paths sort part by part, so everything inside follows directly.
            let inside: Vec<_> = self
                .by_path
                .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
                .take_while(|(p, _)| p.starts_with(path))
                .map(|(p, wd)| (p.clone(), *wd))
                .collect();
            for (path, wd) in inside {
                self.by_path.remove(&path);
                self.dirs.remove(&wd);
                if !self.names.contains_key(&wd) {
                    self.remove(wd);
                }
            }
        }

        fn limit_reached(&mut self) {
            self.jobs.clear();
            if std::mem::replace(&mut self.told_limit, true) {
                return;
            }
            let max = fs::read_to_string("/proc/sys/fs/inotify/max_user_watches").unwrap_or_default();
            let max = max.trim();
            let message = format!(
                "This folder is too large to watch completely: the system allows {max} watched folders. Changes in the other folders show up when you come back to the window. \
                 To raise the limit, run: echo fs.inotify.max_user_watches=1048576 | sudo tee /etc/sysctl.d/60-inotify.conf && sudo sysctl --system"
            );
            (self.sink)("watch-limit", &obj! { "message" => message });
        }

        // ----- Events -----

        /// True when there were any.
        fn read_events(&mut self, buf: &mut [u8]) -> bool {
            // SAFETY: the kernel writes at most buf.len() bytes into buf.
            let n = unsafe { read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            let mut left = &buf[..n.max(0) as usize];
            // Each event: descriptor, mask, cookie and name length, then the name padded with NULs.
            while let Some((head, tail)) = left.split_at_checked(16) {
                let int = |i: usize| u32::from_ne_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
                let Some((name, next)) = tail.split_at_checked(int(12) as usize) else { break };
                let name = name.split(|b| *b == 0).next().unwrap_or(&[]);
                self.event(int(0) as c_int, int(4), OsStr::from_bytes(name));
                left = next;
            }
            n > 0
        }

        fn event(&mut self, wd: c_int, mask: u32, name: &OsStr) {
            if mask & Q_OVERFLOW != 0 {
                self.broken = true;
                return self.news.report_all();
            }
            if name.is_empty() {
                return self.folder_event(wd, mask);
            }
            for (_, path) in self.names.get(&wd).into_iter().flatten().filter(|(n, _)| n == name).cloned().collect::<Vec<_>>() {
                if mask & MODIFY != 0 {
                    self.slow.entry(path).or_insert_with(|| Instant::now() + SLOW);
                } else {
                    self.slow.remove(&path);
                    self.news.report(path);
                }
            }
            let Some(Dir { path, kind }) = self.dirs.get(&wd) else { return };
            if mask & MODIFY != 0 {
                return; // reported when the file is closed
            }
            let (path, kind) = (path.clone(), *kind);
            let is_dir = mask & ISDIR != 0;
            if is_dir && mask & (MOVED_FROM | DELETE) != 0 {
                self.forget(&path.join(name));
            }
            self.found(&path, kind, name, is_dir && mask & (CREATE | MOVED_TO) != 0, true);
        }

        /// Something happened to a watched folder itself.
        fn folder_event(&mut self, wd: c_int, mask: u32) {
            let gone = mask & IGNORED != 0;
            let is_root = self.dirs.get(&wd).is_some_and(|d| self.is_root(&d.path));
            if is_root && (gone || mask & MOVE_SELF != 0) {
                // The open folder was deleted or renamed. It may come back under its old name.
                self.news.report_all();
                self.retry = Some(Instant::now() + SLOW);
            }
            if gone {
                self.names.remove(&wd);
                if let Some(dir) = self.dirs.remove(&wd) {
                    if self.by_path.get(&dir.path) == Some(&wd) {
                        self.by_path.remove(&dir.path);
                    }
                }
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::common::{records, set_in, stop_in, Running, Sink};
    use super::*;
    use crate::files::{link, patient};
    use std::{
        fs,
        path::Path,
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc, Arc, Mutex, MutexGuard,
        },
        thread::sleep,
        time::Duration,
    };
    #[cfg(target_os = "linux")]
    use std::time::Instant;

    #[test]
    fn create_write_rename_delete() {
        let mut t = Probe::new("basic");
        fs::write(t.p("a.txt"), "1").unwrap();
        t.expect(&["a.txt"]);
        fs::write(t.p("a.txt"), "2").unwrap();
        t.expect(&["a.txt"]);
        rename(&t.p("a.txt"), &t.p("b.txt"));
        t.expect(&["a.txt", "b.txt"]);
        fs::remove_file(t.p("b.txt")).unwrap();
        t.expect(&["b.txt"]);
        t.expect_silence();
    }

    #[test]
    fn atomic_replace_reports_only_the_file() {
        let mut t = Probe::new("atomic");
        crate::files::write_atomic(&t.p("a.txt"), b"1").unwrap();
        assert_eq!(t.next().paths, ["a.txt"]);
        crate::files::write_atomic(&t.p("a.txt"), b"2").unwrap();
        assert_eq!(t.next().paths, ["a.txt"]);
        fs::write(t.p(".x.dewim-"), "not ours").unwrap();
        assert_eq!(t.next().paths, [".x.dewim-"]);
    }

    #[test]
    fn new_folders_are_watched_at_once() {
        let mut t = Probe::new("nested");
        fs::create_dir_all(t.p("a/b/c")).unwrap();
        fs::write(t.p("a/b/c/f.txt"), "1").unwrap();
        t.expect(&["a", "a/b", "a/b/c", "a/b/c/f.txt"]);
        fs::write(t.p("a/b/c/f.txt"), "2").unwrap();
        t.expect(&["a/b/c/f.txt"]);
        // Deleted and made again under the same name.
        fs::remove_dir_all(t.p("a")).unwrap();
        fs::create_dir_all(t.p("a/b")).unwrap();
        t.expect(&["a", "a/b", "a/b/c", "a/b/c/f.txt"]);
        fs::write(t.p("a/b/g.txt"), "3").unwrap();
        t.expect(&["a/b/g.txt"]);
    }

    #[test]
    fn a_renamed_folder_is_watched_under_its_new_name() {
        let mut t = Probe::new("rename");
        fs::create_dir_all(t.p("old/in")).unwrap();
        fs::create_dir_all(t.p("old-2")).unwrap();
        t.expect(&["old", "old/in", "old-2"]);
        rename(&t.p("old"), &t.p("new"));
        t.expect(&["old", "new", "new/in"]);
        fs::write(t.p("new/in/f"), "").unwrap();
        fs::write(t.p("old-2/f"), "").unwrap();
        t.expect(&["new/in/f", "old-2/f"]);
        // Moved out of the open folder: no longer our business.
        let away = t.dir.with_extension("away");
        rename(&t.p("new"), &away);
        t.expect(&["new"]);
        fs::write(away.join("in/f"), "2").unwrap();
        t.expect_silence();
        fs::remove_dir_all(&away).unwrap();
    }

    #[test]
    fn a_burst_becomes_all() {
        let mut t = Probe::new("burst");
        for i in 0..2000 {
            fs::write(t.p(&format!("f{i}")), "x").unwrap();
        }
        let mut seen = 0;
        while seen < 2000 {
            let c = t.next();
            assert!(c.paths.len() <= 500 && !(c.all && !c.paths.is_empty()));
            seen += if c.all { 2000 } else { c.paths.len() };
        }
        t.settle();
        fs::write(t.p("f1"), "y").unwrap();
        let c = t.next();
        assert_eq!((c.paths, c.all), (vec!["f1".to_string()], false));
    }

    #[test]
    fn hidden_folders_and_links() {
        let mut t = Probe::new("hidden");
        for d in ["target/x", "node_modules", "real"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        link(&t.dir, t.p("real/loop"));
        t.expect(&["real", "real/loop"]);
        fs::write(t.p("target/x/f"), "").unwrap();
        fs::write(t.p("node_modules/f"), "").unwrap();
        t.expect_silence();
        fs::write(t.p("real/f"), "").unwrap();
        t.expect(&["real/f"]);
        t.expect_silence();
    }

    #[test]
    fn git_state_but_not_git_objects() {
        let mut t = Probe::new("git");
        fs::create_dir_all(t.p(".git/refs/heads")).unwrap();
        fs::create_dir_all(t.p(".git/objects/ab")).unwrap();
        let c = t.next();
        assert!(c.git && c.paths.is_empty() && !c.all, "{c:?}");
        fs::write(t.p(".git/objects/ab/cd"), "").unwrap();
        fs::write(t.p(".git/index.lock"), "").unwrap();
        t.expect_silence();
        // As Git does it, when it adds a file and when it changes to another branch.
        for name in ["index", "HEAD"] {
            fs::write(t.p(&format!(".git/{name}.lock")), "").unwrap();
            rename(&t.p(&format!(".git/{name}.lock")), &t.p(&format!(".git/{name}")));
            let c = t.next();
            assert!(c.git && c.paths.is_empty(), "{name}: {c:?}");
        }
        fs::create_dir(t.p(".git/refs/heads/topic")).unwrap();
        fs::write(t.p(".git/refs/heads/topic/a"), "").unwrap();
        assert!(t.next().git);
        t.settle();
        fs::write(t.p(".git/refs/heads/topic/a"), "2").unwrap();
        let c = t.next();
        assert!(c.git && c.paths.is_empty(), "{c:?}");
    }

    #[test]
    fn a_linked_worktree_uses_the_shared_refs() {
        let mut t = Probe::new("worktree");
        for d in ["main/.git/worktrees/w", "main/.git/refs/heads", "w/src"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        fs::write(t.p("main/.git/worktrees/w/commondir"), "../..\n").unwrap();
        fs::write(t.p("w/.git"), format!("gitdir: {}\n", t.p("main/.git/worktrees/w").display())).unwrap();
        t.watch("w/src", &[]);
        for f in ["main/.git/refs/heads/x", "main/.git/worktrees/w/HEAD"] {
            fs::write(t.p(f), "1").unwrap();
            let c = t.next();
            assert!(c.git && c.paths.is_empty(), "{f}: {c:?}");
        }
    }

    #[test]
    fn open_files_outside_the_folder() {
        let mut t = Probe::new("outside");
        for d in ["root/node_modules/m", "other"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        for f in ["other/a", "other/b", "root/node_modules/m/i.js"] {
            fs::write(t.p(f), "1").unwrap();
        }
        link(t.p("other/b"), t.p("root/link"));
        t.watch("root", &["other/a", "root/node_modules/m/i.js", "root/link"]);
        for (written, seen) in [("other/a", "other/a"), ("root/node_modules/m/i.js", "root/node_modules/m/i.js"), ("other/b", "root/link")] {
            crate::files::write_atomic(&t.p(written), b"2").unwrap();
            assert_eq!(t.next().paths, [seen]);
        }
        fs::write(t.p("other/c"), "not open").unwrap();
        t.expect_silence();
        // The same folder with other files: the old ones are dropped.
        t.watch("root", &["other/c"]);
        fs::write(t.p("other/a"), "3").unwrap();
        t.expect_silence();
        // A program that keeps an open file open, such as one writing a log.
        use std::io::Write;
        let mut log = fs::File::options().append(true).open(t.p("other/c")).unwrap();
        log.write_all(b"line").unwrap();
        assert_eq!(t.next().paths, ["other/c"]);
        // A file in a folder that doesn't exist can't be watched.
        assert_eq!(t.watch("root", &["none/x", "other/a"]), ["none/x"]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn switching_folders_and_stopping_leaves_nothing_open() {
        let mut t = Probe::new("switch");
        for d in ["one", "two"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        let before = inotify_fds();
        for _ in 0..20 {
            t.watch("one", &[]);
            t.watch("two", &[]);
        }
        fs::write(t.p("one/f"), "").unwrap();
        fs::write(t.p("two/f"), "").unwrap();
        assert_eq!(t.next().paths, ["two/f"]);
        t.expect_silence();
        assert_eq!(inotify_fds(), before);
        let started = Instant::now();
        stop_in(&t.slot);
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(inotify_fds(), before - 1);
        fs::write(t.p("two/f"), "2").unwrap();
        t.expect_silence();
    }

    #[test]
    fn the_folder_itself_can_vanish_and_come_back() {
        let mut t = Probe::new("vanish");
        fs::create_dir_all(t.p("root")).unwrap();
        t.watch("root", &[]);
        fs::remove_dir_all(t.p("root")).unwrap();
        assert!(t.next().all);
        patient(|| fs::create_dir_all(t.p("root"))).unwrap();
        assert!(t.next().all);
        fs::write(t.p("root/f"), "").unwrap();
        t.expect(&["root/f"]);
    }

    /// Windows says nothing when a watched folder is renamed, and goes on reporting under its old name.
    #[test]
    #[cfg(windows)]
    fn a_renamed_root_is_noticed() {
        let mut t = Probe::new("moved");
        fs::create_dir_all(t.p("root")).unwrap();
        t.watch("root", &[]);
        rename(&t.p("root"), &t.p("other"));
        assert!(t.next().all);
        fs::write(t.p("other/f"), "1").unwrap();
        t.expect_silence();
        rename(&t.p("other"), &t.p("root"));
        assert!(t.next().all);
        fs::write(t.p("root/f"), "2").unwrap();
        t.expect(&["root/f"]);
    }

    #[test]
    #[cfg(windows)]
    fn the_folder_is_free_as_soon_as_nobody_watches_it() {
        use std::os::windows::fs::OpenOptionsExt;
        let mut t = Probe::new("free");
        for d in ["one/in", "two", "other"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        fs::write(t.p("other/a"), "1").unwrap();
        // Opens a folder (FILE_LIST_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS) in a way that fails while anyone else has it open.
        let alone = |dir: &Path| fs::File::options().access_mode(1).share_mode(0).custom_flags(0x0200_0000).open(dir).is_ok();
        let free = |dir: PathBuf| (0..100).any(|_| alone(&dir) || { sleep(Duration::from_millis(20)); false });
        for _ in 0..20 {
            t.watch("one", &["other/a"]);
            assert!(!alone(&t.p("one")) && !alone(&t.p("other")));
            t.watch("two", &[]);
        }
        assert!(free(t.p("one")) && free(t.p("other")));
        // A folder that is watched can still go, and its place be taken.
        fs::remove_dir_all(t.p("two")).unwrap();
        patient(|| fs::create_dir(t.p("two"))).unwrap();
        while !t.next().all {}
        stop_in(&t.slot);
        assert!(free(t.p("two")));
        fs::write(t.p("two/f"), "").unwrap();
        t.expect_silence();
        fs::remove_dir_all(t.p("two")).unwrap();
        assert!(!t.p("two").exists());
    }

    #[test]
    #[cfg(windows)]
    fn other_letters_are_the_same_but_stay_as_the_page_has_them() {
        let mut t = Probe::new("letters");
        for d in ["root/Sub", "Other"] {
            fs::create_dir_all(t.p(d)).unwrap();
        }
        for f in ["root/Sub/In.txt", "Other/Out.txt"] {
            fs::write(t.p(f), "1").unwrap();
        }
        assert!(t.watch("ROOT", &["ROOT/sub/in.txt", "other/OUT.txt"]).is_empty());
        fs::write(t.p("Other/Out.txt"), "2").unwrap();
        t.expect(&["other/OUT.txt"]);
        // Once as the open file, and once as the tree has it.
        fs::write(t.p("root/Sub/In.txt"), "2").unwrap();
        t.expect(&["ROOT/sub/in.txt", "ROOT/Sub/In.txt"]);
    }

    /// Fills the 1 MB in which Windows keeps changes while the thread can't ask for them.
    #[test]
    #[cfg(windows)]
    fn a_full_buffer_means_all() {
        let mut t = Probe::new("overflow");
        t.blocked.store(true, Ordering::SeqCst);
        fs::write(t.p("start"), "").unwrap();
        sleep(Duration::from_millis(300)); // now stuck in sending
        fs::create_dir(t.p("missed")).unwrap();
        // In a hidden folder, as a build or an installation would: that fills it just as well.
        fs::create_dir(t.p("target")).unwrap();
        for i in 0..4000 {
            fs::write(t.p(&format!("target/{i:0150}")), "x").unwrap();
        }
        t.blocked.store(false, Ordering::SeqCst);
        while !t.next().all {}
        t.settle();
        fs::write(t.p("missed/f"), "").unwrap();
        t.expect(&["missed/f"]);
    }

    #[test]
    fn what_windows_writes_is_taken_apart() {
        let change = |last: bool, action: u32, name: &str| {
            let name: Vec<u16> = name.encode_utf16().collect();
            let mut words = vec![0, action, name.len() as u32 * 2];
            words.extend(name.chunks(2).map(|c| u32::from(c[0]) | u32::from(c.get(1).copied().unwrap_or(0xffff)) << 16));
            words[0] = if last { 0 } else { words.len() as u32 * 4 };
            words
        };
        let read = |words: &[u32]| records(words).into_iter().map(|(a, n)| (a, String::from_utf16(&n).unwrap())).collect::<Vec<_>>();
        let all = [change(false, 4, "src\\é.rs"), change(false, 5, "src\\even"), change(true, 1, "x"), vec![7; 9]].concat();
        assert_eq!(read(&all), [(4, "src\\é.rs".into()), (5, "src\\even".into()), (1, "x".into())]);
        // Nonsense ends it, and is no reason to go on for ever.
        assert!(read(&[]).is_empty() && read(&[0, 1]).is_empty());
        assert_eq!(read(&[1, 1, 2, 65, 0]), [(1, "A".into())]);
        assert_eq!(read(&[4000, 1, 200, 65]), [(1, "A\0".into())]);
    }

    /// Fills the kernel's queue while the thread can't read it, then checks that watching goes on.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_full_queue_means_all() {
        let mut t = Probe::new("overflow");
        t.blocked.store(true, Ordering::SeqCst);
        fs::write(t.p("start"), "").unwrap();
        sleep(Duration::from_millis(300)); // now stuck in sending
        fs::create_dir(t.p("missed")).unwrap();
        let max: usize = fs::read_to_string("/proc/sys/fs/inotify/max_queued_events").unwrap().trim().parse().unwrap();
        for i in 0..max + 1000 {
            fs::write(t.p(["a", "b"][i % 2]), "").unwrap(); // the same event twice in a row counts once
        }
        t.blocked.store(false, Ordering::SeqCst);
        while !t.next().all {}
        t.settle();
        fs::write(t.p("missed/f"), "").unwrap();
        t.expect(&["missed/f"]);
    }

    /// Run with a low limit: unshare -Ur sh -c 'echo 60 > /proc/sys/user/max_inotify_watches && exec "$0" "$@"' \
    ///   target/debug/deps/dewim_core-… --ignored --nocapture watch_limit
    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "needs a low limit"]
    fn watch_limit() {
        let mut t = Probe::new("limit");
        for i in 0..100 {
            fs::create_dir_all(t.p(&format!("root/d{i}/deep"))).unwrap();
        }
        t.watch("root", &[]);
        assert_eq!(t.limits, 1);
        fs::write(t.p("root/f"), "").unwrap();
        t.expect(&["root/f"]);
        // Still nothing left for new folders, and no second message about it.
        fs::create_dir(t.p("root/new")).unwrap();
        t.expect(&["root/new"]);
        assert_eq!(t.limits, 1);
    }

    #[test]
    #[cfg(target_os = "linux")]
    #[ignore = "a measurement, best run with --release and --nocapture"]
    fn big_tree() {
        let mut t = Probe::new("big");
        let at = |i: usize| format!("root/a{}/b{}/c{i}", i % 20, i % 400);
        for i in 0..19_580 {
            fs::create_dir_all(t.p(&at(i))).unwrap();
            fs::write(t.p(&at(i)).join("file.txt"), "x").unwrap();
        }
        let before = memory_kb();
        let started = Instant::now();
        t.watch("root", &[]);
        println!("watch.set answered after {:?}", started.elapsed());
        while inotify_watches() < 20_000 {
            sleep(Duration::from_millis(1));
        }
        println!("{} folders watched after {:?}, {} KB more memory", inotify_watches(), started.elapsed(), memory_kb() - before);
        let started = Instant::now();
        fs::write(t.p(&at(19_579)).join("file.txt"), "y").unwrap();
        println!("{:?} seen after {:?}", t.next().paths, started.elapsed());
        let started = Instant::now();
        fs::rename(t.p("root/a1"), t.p("root/z1")).unwrap();
        assert!(t.next().all);
        println!("folder with 1,000 folders renamed, seen after {:?}", started.elapsed());
        let started = Instant::now();
        t.watch("root/a0", &[]);
        println!("switched to another folder in {:?}", started.elapsed());
        let started = Instant::now();
        stop_in(&t.slot);
        println!("stopped in {:?}", started.elapsed());
    }

    /// Windows refuses this while a virus scanner looks into the file.
    fn rename(from: &Path, to: &Path) {
        patient(|| fs::rename(from, to)).unwrap();
    }

    #[derive(Debug, Default)]
    struct Change {
        paths: Vec<String>,
        git: bool,
        all: bool,
    }

    /// A temporary folder that is being watched, and what was reported about it.
    struct Probe {
        dir: PathBuf,
        slot: Mutex<Option<Running>>,
        sink: Sink,
        events: mpsc::Receiver<(String, Json)>,
        /// While true, the thread hangs when it sends something.
        blocked: Arc<AtomicBool>,
        /// Messages about the limit.
        limits: usize,
        /// One test at a time, so counting descriptors works.
        _one: MutexGuard<'static, ()>,
    }

    impl Probe {
        fn new(name: &str) -> Probe {
            static ONE: Mutex<()> = Mutex::new(());
            let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let dir = std::env::temp_dir().join(format!("dewim-watch-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let (tx, events) = mpsc::channel();
            let blocked = Arc::new(AtomicBool::new(false));
            let gate = blocked.clone();
            let sink: Sink = Arc::new(move |name, v| {
                while gate.load(Ordering::SeqCst) {
                    sleep(Duration::from_millis(5));
                }
                let _ = tx.send((name.into(), v.clone()));
            });
            let mut t = Probe { dir, slot: Mutex::new(None), sink, events, blocked, limits: 0, _one: one };
            t.watch("", &[]);
            t
        }
        fn p(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
        fn rel(&self, list: &Json) -> Vec<String> {
            let rel = |p: &str| {
                assert!(cfg!(unix) || !p.contains('\\'), "{p}");
                os::path_text(Path::new(p).strip_prefix(&self.dir).unwrap())
            };
            list.as_arr().unwrap().iter().map(|p| rel(p.as_str().unwrap())).collect()
        }
        /// Replace the watch, and forget what the old one reported. Returns the missed files.
        fn watch(&mut self, root: &str, files: &[&str]) -> Vec<String> {
            let files = files.iter().map(|f| self.p(f)).collect();
            let answer = set_in(&self.slot, Some(self.p(root)), files, self.sink.clone()).unwrap();
            assert_eq!(answer.get("supported").as_bool(), Some(true));
            sleep(Duration::from_millis(60)); // small folders are read by then
            while self.change(Duration::ZERO).is_some() {}
            self.rel(answer.get("missed"))
        }
        fn change(&mut self, wait: Duration) -> Option<Change> {
            loop {
                let (name, v) = self.events.recv_timeout(wait).ok()?;
                if name == "files-watch" {
                    let is = |k| v.get(k).as_bool().unwrap();
                    return Some(Change { paths: self.rel(v.get("paths")), git: is("git"), all: is("all") });
                }
                assert!(name == "watch-limit" && v.get("message").as_str().unwrap().contains("max_user_watches"));
                self.limits += 1;
            }
        }
        fn next(&mut self) -> Change {
            self.change(Duration::from_secs(5)).expect("no change was reported")
        }
        /// Until nothing more is reported for a while.
        fn settle(&mut self) {
            while self.change(Duration::from_millis(1500)).is_some() {}
        }
        /// All of these paths are reported, and no others.
        fn expect(&mut self, paths: &[&str]) {
            let mut seen = Change::default();
            while !paths.iter().all(|p| seen.paths.iter().any(|q| q == p)) {
                let Some(c) = self.change(Duration::from_secs(5)) else { panic!("only got {seen:?}") };
                seen.paths.extend(c.paths);
                assert!(seen.paths.iter().all(|p| paths.contains(&p.as_str())) && !c.git && !c.all, "{seen:?}");
            }
        }
        fn expect_silence(&mut self) {
            if let Some(c) = self.change(Duration::from_millis(400)) {
                panic!("unexpected {c:?}");
            }
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            stop_in(&self.slot);
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(target_os = "linux")]
    fn inotify_fds() -> usize {
        let links = fs::read_dir("/proc/self/fd").unwrap().flatten().filter_map(|e| fs::read_link(e.path()).ok());
        links.filter(|l| l.to_string_lossy().contains("inotify")).count()
    }

    #[cfg(target_os = "linux")]
    /// Folders watched by this process, as the kernel counts them.
    fn inotify_watches() -> usize {
        let files = fs::read_dir("/proc/self/fdinfo").unwrap().flatten().filter_map(|e| fs::read_to_string(e.path()).ok());
        files.map(|t| t.lines().filter(|l| l.starts_with("inotify wd:")).count()).sum()
    }

    #[cfg(target_os = "linux")]
    fn memory_kb() -> i64 {
        let status = fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    }
}
