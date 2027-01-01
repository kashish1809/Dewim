//! What files need on Windows alone: the recycle bin, and saving over a file without losing
//! who may open it or stumbling over programs that have it open.

use super::{busy, patient};
use crate::os;
use std::{
    ffi::c_void,
    fs, io,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr,
    sync::atomic::{AtomicI32, AtomicU32, Ordering::SeqCst},
    thread,
};

/// For Windows: with its own slashes, as the shell takes no others, and a zero at the end.
fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().map(|c| if c == u16::from(b'/') { u16::from(b'\\') } else { c }).chain([0]).collect()
}

// ---------- Saving ----------

/// The attributes of a file that its next version keeps: hidden, system, archive, not indexed and encrypted.
pub const KEPT: u32 = 0x2 | 0x4 | 0x20 | 0x2000 | 0x4000;

const DACL_SECURITY_INFORMATION: u32 = 4;

#[link(name = "advapi32")]
extern "system" {
    fn GetFileSecurityW(name: *const u16, what: u32, out: *mut c_void, size: u32, needed: *mut u32) -> i32;
    fn SetFileSecurityW(name: *const u16, what: u32, descriptor: *const c_void) -> i32;
}

/// Who may open a file, as a security descriptor, which has to lie at a multiple of four bytes.
fn access(path: &Path) -> Option<Vec<u32>> {
    let name = wide(path);
    let mut size = 0;
    // SAFETY: the name ends with a zero, and nothing is written but the size, as there is room for nothing else.
    unsafe { GetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, ptr::null_mut(), 0, &mut size) };
    let mut out = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: as before, and `out` has room for `size` bytes.
    let done = unsafe { GetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, out.as_mut_ptr().cast(), size, &mut size) };
    (size > 0 && done != 0).then_some(out)
}

/// Lets the same people open `new` as `old`. A new file gets that from its folder, which may let
/// in more. False when it can't be done.
pub fn same_access(old: &Path, new: &Path) -> bool {
    let Some(wanted) = access(old) else { return true }; // such as on a USB stick, which has no such thing
    if access(new).as_ref() == Some(&wanted) {
        return true;
    }
    let name = wide(new);
    // SAFETY: the name ends with a zero, and the descriptor is one that Windows gave.
    unsafe { SetFileSecurityW(name.as_ptr(), DACL_SECURITY_INFORMATION, wanted.as_ptr().cast()) != 0 }
}

/// Puts the finished file `new` in the place of `target`. When that can't be, because another
/// program has the file open or (without `may_move`) it would lose something, its contents are
/// written over instead. All of them are in `new` until that is done.
pub fn replace(new: &Path, target: &Path, may_move: bool) -> Result<(), String> {
    let text = |e: io::Error| e.to_string();
    if may_move {
        match patient(|| fs::rename(new, target)) {
            Err(e) if busy(&e) && target.is_file() => {}
            other => return other.map_err(text),
        }
    }
    let data = fs::read(new).map_err(text)?;
    let mut file = patient(|| fs::File::options().write(true).open(target)).map_err(text)?;
    let written = io::Write::write_all(&mut file, &data).and_then(|_| file.set_len(data.len() as u64)).and_then(|_| file.sync_all());
    let Err(e) = written else {
        let _ = fs::remove_file(new);
        return Ok(());
    };
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let safe = target.with_file_name(format!("{name}.dewim-saved"));
    let place = if fs::rename(new, &safe).is_ok() { format!(". All of the new text is in {}", os::path_text(&safe)) } else { String::new() };
    Err(format!("{e}{place}"))
}

// ---------- The recycle bin ----------

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

impl PartialEq for Guid {
    fn eq(&self, other: &Guid) -> bool {
        (self.0, self.1, self.2, self.3) == (other.0, other.1, other.2, other.3)
    }
}

const FILE_OPERATION: Guid = Guid(0x3ad0_5575, 0x8857, 0x4850, [0x92, 0x77, 0x11, 0xb8, 0x5b, 0xdb, 0x8e, 0x09]);
const I_FILE_OPERATION: Guid = Guid(0x947a_ab5f, 0x0a5c, 0x4c13, [0xb4, 0xd6, 0x4b, 0xf7, 0x83, 0x6f, 0xc9, 0xf8]);
const I_SHELL_ITEM: Guid = Guid(0x4382_6d1e, 0xe718, 0x42ee, [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe]);
const I_PROGRESS_SINK: Guid = Guid(0x04b0_f1a7, 0x9490, 0x44bc, [0x96, 0xe1, 0x42, 0x96, 0xa3, 0x12, 0x52, 0xe2]);
const I_UNKNOWN: Guid = Guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);

const E_ABORT: i32 = 0x8000_4004_u32 as i32;
const E_NO_INTERFACE: i32 = 0x8000_4002_u32 as i32;

const CLSCTX_ALL: u32 = 0x17;
/// COINIT_APARTMENTTHREADED and COINIT_DISABLE_OLE1DDE
const ONE_THREAD: u32 = 0x2 | 0x4;
const DRIVE_FIXED: u32 = 3;

/// No questions, no progress and no errors on the screen (FOF_SILENT, FOF_NOCONFIRMATION, FOF_NOERRORUI),
/// into the bin (FOF_ALLOWUNDO, FOFX_RECYCLEONDELETE), without the folder that belongs to a saved web
/// page (FOF_NO_CONNECTED_ELEMENTS), and stop at the first error (FOFX_EARLYFAILURE). Should Windows
/// still want to delete something for good, it has to ask the user first (FOF_WANTNUKEWARNING).
const FLAGS: u32 = 0x4 | 0x10 | 0x400 | 0x40 | 0x8_0000 | 0x2000 | 0x10_0000 | 0x4000;
/// Set in what the shell says before it deletes an item, when that goes to the bin.
const TSF_DELETE_RECYCLE_IF_POSSIBLE: u32 = 0x80;

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *const c_void, how: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(class: *const Guid, outer: *const c_void, context: u32, interface: *const Guid, out: *mut *mut c_void) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHCreateItemFromParsingName(path: *const u16, context: *const c_void, interface: *const Guid, out: *mut *mut c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetVolumePathNameW(path: *const u16, out: *mut u16, size: u32) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
}

type Any = *mut c_void;
type Text = *const u16;

/// IFileOperation: its functions in the order of shobjidl_core.h. Those not used here only keep their place.
#[repr(C)]
struct OperationTable {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(Any) -> u32,
    advise_and_unadvise: [usize; 2],
    set_operation_flags: unsafe extern "system" fn(Any, u32) -> i32,
    /// From SetProgressMessage to CopyItems.
    others: [usize; 12],
    delete_item: unsafe extern "system" fn(Any, Any, Any) -> i32,
    delete_items_and_new_item: [usize; 2],
    perform_operations: unsafe extern "system" fn(Any) -> i32,
    get_any_operations_aborted: unsafe extern "system" fn(Any, *mut i32) -> i32,
}

/// The start of every COM interface.
#[repr(C)]
struct UnknownTable {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(Any) -> u32,
}

/// A COM object that is let go when this goes out of scope.
struct Object(Any);

impl Object {
    fn table<T>(&self) -> &T {
        // SAFETY: an object of COM starts with the address of its table, which lives as long as the object.
        unsafe { &**self.0.cast::<*const T>() }
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: this is the one reference that was given to us, and it isn't used after this.
        unsafe { (self.table::<UnknownTable>().release)(self.0) };
    }
}

/// IFileOperationProgressSink: the shell asks it before each item, and tells it what became of it.
#[repr(C)]
struct SinkTable {
    query_interface: unsafe extern "system" fn(*mut Sink, *const Guid, *mut Any) -> i32,
    add_ref: unsafe extern "system" fn(*mut Sink) -> u32,
    release: unsafe extern "system" fn(*mut Sink) -> u32,
    start_operations: unsafe extern "system" fn(*mut Sink) -> i32,
    finish_operations: unsafe extern "system" fn(*mut Sink, i32) -> i32,
    pre_rename: unsafe extern "system" fn(*mut Sink, u32, Any, Text) -> i32,
    post_rename: unsafe extern "system" fn(*mut Sink, u32, Any, Text, i32, Any) -> i32,
    pre_move: unsafe extern "system" fn(*mut Sink, u32, Any, Any, Text) -> i32,
    post_move: unsafe extern "system" fn(*mut Sink, u32, Any, Any, Text, i32, Any) -> i32,
    pre_copy: unsafe extern "system" fn(*mut Sink, u32, Any, Any, Text) -> i32,
    post_copy: unsafe extern "system" fn(*mut Sink, u32, Any, Any, Text, i32, Any) -> i32,
    pre_delete: unsafe extern "system" fn(*mut Sink, u32, Any) -> i32,
    post_delete: unsafe extern "system" fn(*mut Sink, u32, Any, i32, Any) -> i32,
    pre_new: unsafe extern "system" fn(*mut Sink, u32, Any, Text) -> i32,
    post_new: unsafe extern "system" fn(*mut Sink, u32, Any, Text, Text, u32, i32, Any) -> i32,
    update_progress: unsafe extern "system" fn(*mut Sink, u32, u32) -> i32,
    reset_timer: unsafe extern "system" fn(*mut Sink) -> i32,
    pause_timer: unsafe extern "system" fn(*mut Sink) -> i32,
    resume_timer: unsafe extern "system" fn(*mut Sink) -> i32,
}

#[repr(C)]
struct Sink {
    table: *const SinkTable,
    /// How many hold it. The last one to let go frees it.
    count: AtomicU32,
    /// Whether an item was kept because it would not have gone to the bin.
    refused: AtomicU32,
    /// The error that an item ended with.
    error: AtomicI32,
}

static SINK: SinkTable = {
    // SAFETY (all of these): COM calls them with the object they were made for, while someone holds it.
    unsafe extern "system" fn query_interface(this: *mut Sink, wanted: *const Guid, out: *mut Any) -> i32 {
        let known = unsafe { *wanted == I_UNKNOWN || *wanted == I_PROGRESS_SINK };
        unsafe { *out = if known { this.cast() } else { ptr::null_mut() } };
        if !known {
            return E_NO_INTERFACE;
        }
        unsafe { add_ref(this) };
        0
    }
    unsafe extern "system" fn add_ref(this: *mut Sink) -> u32 {
        unsafe { (*this).count.fetch_add(1, SeqCst) + 1 }
    }
    unsafe extern "system" fn release(this: *mut Sink) -> u32 {
        let left = unsafe { (*this).count.fetch_sub(1, SeqCst) - 1 };
        if left == 0 {
            // SAFETY: it was made by Box::into_raw, and nobody holds it any more.
            drop(unsafe { Box::from_raw(this) });
        }
        left
    }
    unsafe extern "system" fn nothing(_: *mut Sink) -> i32 {
        0
    }
    unsafe extern "system" fn finish(_: *mut Sink, _: i32) -> i32 {
        0
    }
    unsafe extern "system" fn pre_named(_: *mut Sink, _: u32, _: Any, _: Text) -> i32 {
        0
    }
    unsafe extern "system" fn post_rename(_: *mut Sink, _: u32, _: Any, _: Text, _: i32, _: Any) -> i32 {
        0
    }
    unsafe extern "system" fn pre_placed(_: *mut Sink, _: u32, _: Any, _: Any, _: Text) -> i32 {
        0
    }
    unsafe extern "system" fn post_placed(_: *mut Sink, _: u32, _: Any, _: Any, _: Text, _: i32, _: Any) -> i32 {
        0
    }
    unsafe extern "system" fn pre_delete(this: *mut Sink, flags: u32, _: Any) -> i32 {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE != 0 {
            return 0;
        }
        // It would be gone for good. An error here stops the shell before it touches the item.
        unsafe { (*this).refused.store(1, SeqCst) };
        E_ABORT
    }
    unsafe extern "system" fn post_delete(this: *mut Sink, _: u32, _: Any, result: i32, _: Any) -> i32 {
        if result < 0 {
            unsafe { (*this).error.store(result, SeqCst) };
        }
        0
    }
    unsafe extern "system" fn post_new(_: *mut Sink, _: u32, _: Any, _: Text, _: Text, _: u32, _: i32, _: Any) -> i32 {
        0
    }
    unsafe extern "system" fn progress(_: *mut Sink, _: u32, _: u32) -> i32 {
        0
    }
    SinkTable {
        query_interface,
        add_ref,
        release,
        start_operations: nothing,
        finish_operations: finish,
        pre_rename: pre_named,
        post_rename,
        pre_move: pre_placed,
        post_move: post_placed,
        pre_copy: pre_placed,
        post_copy: post_placed,
        pre_delete,
        post_delete,
        pre_new: pre_named,
        post_new,
        update_progress: progress,
        reset_timer: nothing,
        pause_timer: nothing,
        resume_timer: nothing,
    }
};

const NO_BIN: &str = "It can't go to the recycle bin from here, such as from a network drive or a USB stick, or when it is too big or the bin is \
    turned off. Dewim deletes nothing for good, so it is still there.";

/// Moves a file or folder to the recycle bin. What can't go there stays where it is.
pub fn recycle(item: &Path) -> Result<(), String> {
    let name = wide(item);
    // The start of the name of its drive is never longer than the whole path.
    let mut root = vec![0u16; name.len() + 2];
    // SAFETY: the name ends with a zero, and `root` has the room that is given.
    let drive = unsafe {
        if GetVolumePathNameW(name.as_ptr(), root.as_mut_ptr(), root.len() as u32) == 0 { 0 } else { GetDriveTypeW(root.as_ptr()) }
    };
    if drive != DRIVE_FIXED {
        return Err(NO_BIN.into());
    }
    // The shell needs a thread that was set up for it, and others here may be set up in another way.
    thread::spawn(move || {
        // SAFETY: nothing else ran on this thread, and it is undone below after all objects are gone.
        let ready = unsafe { CoInitializeEx(ptr::null(), ONE_THREAD) };
        if ready < 0 {
            return Err(why(ready));
        }
        let done = delete(&name);
        // SAFETY: it belongs to the call above, which worked.
        unsafe { CoUninitialize() };
        done
    })
    .join()
    .unwrap_or_else(|_| Err("Windows gave no answer.".into()))?;
    if fs::symlink_metadata(item).is_ok() {
        return Err(NO_BIN.into());
    }
    Ok(())
}

/// Runs on a thread of its own, with COM ready.
fn delete(name: &[u16]) -> Result<(), String> {
    let ok = |result: i32| if result < 0 { Err(why(result)) } else { Ok(()) };
    let sink: *mut Sink = Box::into_raw(Box::new(Sink { table: &SINK, count: 1.into(), refused: 0.into(), error: 0.into() }));
    // Its functions are laid out like those of any other object, so this lets go of our part at the end.
    let held = Object(sink.cast());
    let (mut operation, mut item) = (ptr::null_mut(), ptr::null_mut());
    // SAFETY: the identifiers belong to the interfaces whose tables are used, every address lives
    // through the calls, and objects are only used after the call that makes them worked.
    let (performed, aborted) = unsafe {
        ok(CoCreateInstance(&FILE_OPERATION, ptr::null(), CLSCTX_ALL, &I_FILE_OPERATION, &mut operation))?;
        let operation = Object(operation);
        let table: &OperationTable = operation.table();
        ok((table.set_operation_flags)(operation.0, FLAGS))?;
        ok(SHCreateItemFromParsingName(name.as_ptr(), ptr::null(), &I_SHELL_ITEM, &mut item))?;
        let item = Object(item);
        ok((table.delete_item)(operation.0, item.0, held.0))?;
        let performed = (table.perform_operations)(operation.0);
        let mut aborted = 0;
        (table.get_any_operations_aborted)(operation.0, &mut aborted);
        (performed, aborted)
    };
    // SAFETY: `held` still holds it.
    let (refused, error) = unsafe { ((*sink).refused.load(SeqCst) != 0, (*sink).error.load(SeqCst)) };
    if refused {
        return Err(NO_BIN.into());
    }
    ok(error)?;
    ok(performed)?;
    if aborted != 0 { Err(NO_BIN.into()) } else { Ok(()) }
}

/// An error of the shell in words, which has few of its own.
fn why(result: i32) -> String {
    let code = result as u32;
    if code >> 16 == 0x8007 {
        return format!("Can't move this to the recycle bin: {}", io::Error::from_raw_os_error((code & 0xffff) as i32));
    }
    format!("Can't move this to the recycle bin. Another program may have it open, or something in it. (Windows says {code:#x}.)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::write_atomic;
    use std::{
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::PathBuf,
    };

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dewim-windows-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        os::canonicalize(&dir).unwrap()
    }

    fn run(program: &str, args: &[&str]) -> String {
        let out = os::command(program).args(args).output().unwrap();
        assert!(out.status.success(), "{program} {args:?}: {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn a_save_keeps_attributes_and_who_may_read() {
        let dir = folder("keeps");
        let file = dir.join("a.txt");
        fs::write(&file, "old").unwrap();
        let name = os::path_text(&file).replace('/', "\\");
        run("icacls", &[&name, "/inheritance:r", "/grant:r", &format!("{}:F", std::env::var("USERNAME").unwrap())]);
        run("attrib", &["+h", &name]);
        // Who may do what with it, one in a line
        let (before, made) = (run("icacls", &[&name]), fs::metadata(&file).unwrap().created().unwrap());
        fs::write(dir.join("other"), "").unwrap();
        assert_ne!(access(&file), access(&dir.join("other")), "it isn't what the folder gives to everything");
        write_atomic(&file, b"new").unwrap();
        let meta = fs::metadata(&file).unwrap();
        assert_eq!((fs::read_to_string(&file).unwrap().as_str(), meta.file_attributes() & 0x2, meta.created().unwrap()), ("new", 0x2, made));
        assert_eq!(run("icacls", &[&name]), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saves_while_other_programs_have_the_file_open() {
        let dir = folder("open");
        let file = dir.join("a.txt");
        // What others may still do with it: 1 is read, 2 write, and 4 move or delete.
        for (others, works) in [(7, true), (3, true), (1, false)] {
            fs::write(&file, "the old text, which is longer").unwrap();
            let open = fs::File::options().read(true).share_mode(others).open(&file).unwrap();
            assert_eq!(write_atomic(&file, b"new").is_ok(), works, "{others}");
            drop(open);
            assert_eq!(fs::read_to_string(&file).unwrap(), if works { "new" } else { "the old text, which is longer" });
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "nothing is left behind");
        }
        // A virus scanner looks into it for a moment.
        let open = fs::File::options().read(true).share_mode(1).open(&file).unwrap();
        let scan = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(200));
            drop(open);
        });
        write_atomic(&file, b"newer").unwrap();
        scan.join().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "newer");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Whether the recycle bin of the drive has a note about an item with this name in its path.
    fn in_bin(item: &Path) -> bool {
        let name: Vec<u8> = item.file_name().unwrap().encode_wide().flat_map(u16::to_le_bytes).collect();
        let bin = item.components().take(2).collect::<PathBuf>().join("$Recycle.Bin");
        let users = fs::read_dir(bin).unwrap().flatten();
        let notes = users.filter_map(|u| fs::read_dir(u.path()).ok()).flat_map(|d| d.flatten()).filter(|e| e.file_name().to_string_lossy().starts_with("$I"));
        notes.filter_map(|e| fs::read(e.path()).ok()).any(|note| note.windows(name.len()).any(|w| w == name))
    }

    #[test]
    fn the_bin_takes_files_and_folders_and_never_deletes() {
        let dir = folder("bin");
        let id = std::process::id();
        let (file, sub) = (dir.join(format!("fïle {id}.txt")), dir.join(format!("folder {id}")));
        fs::write(&file, "text").unwrap();
        fs::create_dir_all(sub.join("in")).unwrap();
        fs::write(sub.join("in/b.txt"), "text").unwrap();
        // The page that was saved with this folder, which the shell would take along.
        let (page, parts) = (dir.join("page.htm"), dir.join("page_files"));
        fs::write(&page, "").unwrap();
        fs::create_dir(&parts).unwrap();
        for item in [&file, &sub, &page] {
            recycle(item).unwrap();
            assert!(!item.exists() && in_bin(item), "{item:?}");
        }
        assert!(parts.exists());

        // One that is open stays, as does one on another computer, which has no bin for us.
        fs::write(&file, "text").unwrap();
        let open = fs::File::options().read(true).share_mode(3).open(&file).unwrap();
        assert!(recycle(&file).is_err());
        drop(open);
        assert!(file.exists());
        let share = os::path_text(&file).replacen(':', "$", 1);
        let share = PathBuf::from(format!("//localhost/{share}"));
        if share.exists() {
            assert_eq!(recycle(&share), Err(NO_BIN.into()));
            assert!(file.exists());
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
