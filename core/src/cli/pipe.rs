//! Hands files to the open window on Windows, through a named pipe. Everyone on the computer can see
//! the names of pipes and make one, so the pipe lets in only the user who made it, and a second
//! start sends nothing before it knows that the pipe is this user's.

use super::{Json, Open};
use std::{
    ffi::c_void,
    fs::File,
    io::{self, BufRead, BufReader, Error, ErrorKind, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
    },
    ptr,
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_MESSAGE: u64 = 1024 * 1024;

const PIPE_ACCESS_DUPLEX: u32 = 0x3;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x8;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const TOKEN_QUERY: u32 = 0x8;
const TOKEN_USER: i32 = 1;
const SDDL_REVISION_1: u32 = 1;
const SE_KERNEL_OBJECT: i32 = 6;
const OWNER_SECURITY_INFORMATION: u32 = 0x1;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;
const ERROR_PIPE_CONNECTED: i32 = 535;
const ERROR_IO_PENDING: i32 = 997;

const INFINITE: u32 = u32::MAX;
const WAIT_OBJECT_0: u32 = 0;

/// OVERLAPPED, in which Windows keeps the state of a request.
#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    event: RawHandle,
}

/// SECURITY_ATTRIBUTES
#[repr(C)]
struct Security {
    length: u32,
    descriptor: *mut c_void,
    inherit: i32,
}

/// TOKEN_USER, with room behind it for the SID that it points to.
#[repr(C)]
struct TokenUser {
    sid: *const c_void,
    attributes: u32,
    room: [u32; 32],
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> RawHandle;
    fn GetCurrentProcessId() -> u32;
    fn ProcessIdToSessionId(process: u32, session: *mut u32) -> i32;
    fn OpenProcess(access: u32, inherit: i32, process: u32) -> RawHandle;
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
    fn CreateEventW(security: *const c_void, manual_reset: i32, set: i32, name: *const u16) -> RawHandle;
    fn SetEvent(event: RawHandle) -> i32;
    fn WaitForMultipleObjects(count: u32, handles: *const RawHandle, all: i32, ms: u32) -> u32;
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, instances: u32, out: u32, r#in: u32, ms: u32, security: *const Security) -> RawHandle;
    fn ConnectNamedPipe(pipe: RawHandle, request: *mut Overlapped) -> i32;
    fn GetNamedPipeServerProcessId(pipe: RawHandle, process: *mut u32) -> i32;
    fn ReadFile(file: RawHandle, buffer: *mut c_void, size: u32, done: *mut u32, request: *mut Overlapped) -> i32;
    fn WriteFile(file: RawHandle, buffer: *const c_void, size: u32, done: *mut u32, request: *mut Overlapped) -> i32;
    fn GetOverlappedResult(file: RawHandle, request: *const Overlapped, done: *mut u32, wait: i32) -> i32;
    fn CancelIoEx(file: RawHandle, request: *const Overlapped) -> i32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: RawHandle, access: u32, token: *mut RawHandle) -> i32;
    fn GetTokenInformation(token: RawHandle, class: i32, out: *mut c_void, size: u32, needed: *mut u32) -> i32;
    fn ConvertSidToStringSidW(sid: *const c_void, text: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(text: *const u16, revision: u32, descriptor: *mut *mut c_void, size: *mut u32) -> i32;
    fn GetSecurityInfo(
        object: RawHandle,
        kind: i32,
        what: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        descriptor: *mut *mut c_void,
    ) -> u32;
}

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(process: u32) -> i32;
}

/// The error of the last call, if that says it failed.
fn check(result: i32) -> io::Result<()> {
    if result == 0 { Err(Error::last_os_error()) } else { Ok(()) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: both pointers may be null: the usual security, and no name.
    let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    check((!handle.is_null()).into())?;
    // SAFETY: a handle that Windows just gave us, which nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

// ---------- Who is who ----------

/// A user's SID as text, such as S-1-5-21-1-2-3-1001.
///
/// # Safety
/// `sid` has to point to a SID.
unsafe fn sid_text(sid: *const c_void) -> io::Result<String> {
    let mut text = ptr::null_mut();
    check(ConvertSidToStringSidW(sid, &mut text))?;
    let length = (0..).take_while(|i| *text.add(*i) != 0).count();
    let out = String::from_utf16_lossy(std::slice::from_raw_parts(text, length));
    LocalFree(text.cast());
    Ok(out)
}

/// The user that a process runs as.
fn user_of(process: RawHandle) -> io::Result<String> {
    let mut token = ptr::null_mut();
    // SAFETY: the process is an open handle, or the one that stands for this process.
    check(unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) })?;
    // SAFETY: a handle that Windows just gave us, which nothing else owns.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut user = TokenUser { sid: ptr::null(), attributes: 0, room: [0; 32] };
    let size = size_of::<TokenUser>() as u32;
    // SAFETY: Windows writes at most `size` bytes: a TOKEN_USER and behind it the SID, which takes up to 68.
    // `user` stays in its place while the SID in it is read.
    unsafe {
        check(GetTokenInformation(token.as_raw_handle(), TOKEN_USER, (&raw mut user).cast(), size, &mut 0))?;
        sid_text((&raw const user.sid).read())
    }
}

fn this_user() -> io::Result<String> {
    // SAFETY: this takes nothing, and what it gives doesn't have to be closed.
    user_of(unsafe { GetCurrentProcess() })
}

/// The user that a pipe belongs to.
fn owner_of(pipe: &File) -> io::Result<String> {
    let (mut owner, mut descriptor) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the pipe is open, and what isn't asked for may be null.
    let error = unsafe {
        GetSecurityInfo(pipe.as_raw_handle(), SE_KERNEL_OBJECT, OWNER_SECURITY_INFORMATION, &mut owner, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), &mut descriptor)
    };
    if error != 0 {
        return Err(Error::from_raw_os_error(error as i32));
    }
    if owner.is_null() {
        return Err(Error::other("the pipe belongs to nobody"));
    }
    // SAFETY: the owner is a SID in the descriptor, which is ours to free once.
    unsafe {
        let text = sid_text(owner);
        LocalFree(descriptor);
        text
    }
}

/// The name of this user's pipe. One for each time they are signed in, as a window in another
/// session can't be seen here. Development builds use their own, so `npm run tauri dev` starts
/// even while the installed Dewim is open.
pub fn name() -> io::Result<String> {
    let mut session = 0;
    // SAFETY: it writes one number.
    check(unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) })?;
    let program = if cfg!(debug_assertions) { "dewim-dev" } else { "dewim" };
    Ok(format!(r"\\.\pipe\{program}-{session}-{}", this_user()?))
}

// ---------- One end of a pipe ----------

/// One end of a pipe. Reading and writing give up after TIMEOUT.
struct Pipe {
    handle: OwnedHandle,
    done: OwnedHandle,
}

impl Pipe {
    fn new(handle: OwnedHandle) -> io::Result<Pipe> {
        Ok(Pipe { handle, done: event()? })
    }

    /// Starts a request and waits until it is done, for `ms` at most or until `stop` is set.
    fn run(&self, ms: u32, stop: Option<&OwnedHandle>, start: impl FnOnce(RawHandle, *mut Overlapped) -> i32) -> io::Result<usize> {
        let mut request = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: self.done.as_raw_handle() };
        let request = &raw mut request;
        if start(self.handle.as_raw_handle(), request) == 0 {
            let error = Error::last_os_error();
            match error.raw_os_error() {
                Some(ERROR_IO_PENDING) => {}
                Some(ERROR_PIPE_CONNECTED) => return Ok(0), // the other side was faster
                _ => return Err(error),
            }
        }
        let events: Vec<_> = [Some(&self.done), stop].into_iter().flatten().map(|e| e.as_raw_handle()).collect();
        let mut n = 0;
        // SAFETY: the handles are open, and the request is the one that was just started. The last call
        // waits until Windows is done with it, so it can't write to `request` after this function.
        check(unsafe {
            if WaitForMultipleObjects(events.len() as u32, events.as_ptr(), 0, ms) != WAIT_OBJECT_0 {
                CancelIoEx(self.handle.as_raw_handle(), request);
            }
            GetOverlappedResult(self.handle.as_raw_handle(), request, &mut n, 1)
        })?;
        Ok(n as usize)
    }
}

impl Read for Pipe {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let size = buffer.len().min(64 * 1024) as u32;
        // SAFETY: there is room for `size` bytes, and `run` returns only when Windows is done with them.
        match self.run(TIMEOUT.as_millis() as u32, None, |pipe, request| unsafe { ReadFile(pipe, buffer.as_mut_ptr().cast(), size, ptr::null_mut(), request) }) {
            Err(e) if e.kind() == ErrorKind::BrokenPipe => Ok(0), // the other side closed it
            other => other,
        }
    }
}

impl Write for Pipe {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let size = data.len().min(64 * 1024) as u32;
        // SAFETY: as in `read`.
        self.run(TIMEOUT.as_millis() as u32, None, |pipe, request| unsafe { WriteFile(pipe, data.as_ptr().cast(), size, ptr::null_mut(), request) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------- One window ----------

/// The pipe of the open window. When this goes, so does the name, for the next window.
pub struct Listener {
    stop: Arc<OwnedHandle>,
    thread: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // SAFETY: the event is open for as long as this exists.
        unsafe { SetEvent(self.stop.as_raw_handle()) };
        // Not for long: it may be talking to a program that hangs.
        for _ in 0..100 {
            if self.thread.is_finished() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// A new end of the pipe for a start to connect to. The first one fails with "access denied" when there is such a pipe already.
fn create(name: &str, user: &str, first: bool) -> io::Result<Pipe> {
    // The pipe belongs to this user, and nobody else may do anything with it.
    let (name, rules) = (wide(name), wide(&format!("O:{user}D:P(A;;GA;;;{user})")));
    let mut descriptor = ptr::null_mut();
    // SAFETY: the text ends with a zero.
    check(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(rules.as_ptr(), SDDL_REVISION_1, &mut descriptor, ptr::null_mut()) })?;
    let security = Security { length: size_of::<Security>() as u32, descriptor, inherit: 0 };
    let open = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    // SAFETY: the name ends with a zero, and `security` holds the descriptor from above, which is freed once.
    let (handle, error) = unsafe {
        let handle = CreateNamedPipeW(name.as_ptr(), open, PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 64 * 1024, 64 * 1024, 0, &security);
        let error = Error::last_os_error();
        LocalFree(descriptor);
        (handle, error)
    };
    if handle as isize == -1 {
        return Err(error);
    }
    // SAFETY: a handle that Windows just gave us, which nothing else owns.
    Pipe::new(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Gives `open` to the window that is already open (None), or becomes the window that later starts give their files to.
pub fn hand_over(name: &str, open: &Open, receive: impl Fn(Open) -> bool + Send + 'static) -> io::Result<Option<Listener>> {
    let user = this_user()?;
    let begin = Instant::now();
    let first = loop {
        // Of two starts at the same moment, only one can be the first.
        match create(name, &user, true) {
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) => {}
            other => break other?,
        }
        // Without this flag the other side could act in this user's name.
        let pipe = File::options().read(true).write(true).custom_flags(FILE_FLAG_OVERLAPPED).security_qos_flags(SECURITY_IDENTIFICATION).open(name);
        match pipe {
            Ok(pipe) => return send(pipe, &user, open).map(|_| None),
            // Another start is connecting just now, or that window has closed.
            Err(e) if matches!(e.raw_os_error(), Some(ERROR_PIPE_BUSY | ERROR_FILE_NOT_FOUND)) && begin.elapsed() < TIMEOUT => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    };
    let stop = Arc::new(event()?);
    let (name, stopped) = (name.to_owned(), stop.clone());
    let thread = thread::Builder::new().name("starts".into()).spawn(move || listen(first, &name, &user, &stopped, &receive))?;
    Ok(Some(Listener { stop, thread }))
}

fn send(pipe: File, user: &str, open: &Open) -> io::Result<()> {
    let mut server = 0;
    // SAFETY: the pipe is open, and this writes one number.
    check(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server) })?;
    // SAFETY: plain numbers.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, server) };
    check((!process.is_null()).into())?;
    // SAFETY: a handle that Windows just gave us, which nothing else owns.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    // The owner too: a process can end, and its number then belong to another one.
    if user_of(process.as_raw_handle())? != user || owner_of(&pipe)? != user {
        return Err(Error::other("another user has Dewim's pipe"));
    }
    // The user clicked here, so only this process may say who comes to the front.
    // SAFETY: a plain number.
    unsafe { AllowSetForegroundWindow(server) };
    let mut pipe = Pipe::new(pipe.into())?;
    let message = obj! { "folder" => open.folder.clone(), "files" => open.files.clone() };
    pipe.write_all(format!("{message}\n").as_bytes())?;
    let mut reply = String::new();
    // A window that hangs or is closing must not swallow the files.
    match BufReader::new(pipe.take(16)).read_line(&mut reply) {
        Ok(_) if reply == "ok\n" => Ok(()),
        _ => Err(Error::other("the open window doesn't answer")),
    }
}

fn listen(first: Pipe, name: &str, user: &str, stop: &OwnedHandle, receive: &impl Fn(Open) -> bool) {
    let mut next = Some(first);
    loop {
        // Only when there was no room for another one is there none left, and then it's the first again.
        let Some(pipe) = next.take().or_else(|| create(name, user, true).ok()) else {
            // Don't spin until that passes.
            // SAFETY: one open handle.
            if unsafe { WaitForMultipleObjects(1, &stop.as_raw_handle(), 0, 200) } == WAIT_OBJECT_0 {
                return;
            }
            continue;
        };
        // SAFETY: the pipe is open, and `run` returns only when Windows is done with the request.
        let connected = pipe.run(INFINITE, Some(stop), |pipe, request| unsafe { ConnectNamedPipe(pipe, request) });
        // SAFETY: one open handle.
        if unsafe { WaitForMultipleObjects(1, &stop.as_raw_handle(), 0, 0) } == WAIT_OBJECT_0 {
            return;
        }
        // Before this one goes, so that the name is never free while the window is open.
        next = create(name, user, false).ok();
        if connected.is_ok() {
            let _ = answer(pipe, receive);
        }
    }
}

fn answer(mut pipe: Pipe, receive: &impl Fn(Open) -> bool) -> io::Result<()> {
    let mut line = String::new();
    BufReader::new((&mut pipe).take(MAX_MESSAGE)).read_line(&mut line)?;
    let Ok(message @ Json::Obj(_)) = Json::parse(&line) else { return Ok(()) };
    if receive(Open::from_json(&message)) {
        pipe.write_all(b"ok\n")?;
        // Until the other side has read it and closes its end.
        let _ = pipe.read(&mut [0]);
    }
    Ok(())
}

/// A pipe that belongs to the group of administrators while `test` runs, for which the user has to be one.
#[cfg(test)]
pub fn owned_by_administrators(name: &str, test: impl FnOnce()) -> io::Result<()> {
    let _pipe = create(name, "S-1-5-32-544", true)?;
    test();
    Ok(())
}
