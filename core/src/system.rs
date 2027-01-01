//! How busy the computer is, and how much of that is Dewim.

use crate::{Json, Res};
#[cfg(not(windows))]
use linux::{disk, family, memory, processors};
use std::{collections::HashMap, sync::Mutex};
#[cfg(windows)]
use windows::{disk, family, memory, processors};

/// Processor time so far, in ticks: all of it, the busy part, and by process.
#[derive(Default, Clone)]
struct Times {
    total: u64,
    busy: u64,
    of: HashMap<u32, u64>,
}

static LAST: Mutex<Option<Times>> = Mutex::new(None);

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "usage" => usage(a.get("path").as_str().unwrap_or("/"), a.get("detail").as_bool() == Some(true)),
        _ => Err(format!("unknown command system.{cmd}")),
    }
}

fn usage(path: &str, detail: bool) -> Res {
    let (total, busy) = processors()?;
    let (mem_total, mem_free) = memory()?;
    let family = if detail { family() } else { vec![] };
    let now = Times { total, busy, of: family.iter().map(|p| (p.pid, p.ticks)).collect() };
    let last = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(now.clone());

    // Percent of all processors since the last call. The first call has nothing to compare with.
    let span = last.as_ref().map_or(0, |l| total.saturating_sub(l.total));
    let share = |ticks: u64| if span == 0 { 0.0 } else { (ticks as f64 * 100.0 / span as f64).min(100.0) };
    let cpu = last.as_ref().map_or(0.0, |l| share(busy.saturating_sub(l.busy)));
    let mut out = obj! {
        "cpu" => cpu, "cores" => std::thread::available_parallelism().map_or(1, |n| n.get()),
        "memory" => mem_total.saturating_sub(mem_free), "memory_total" => mem_total,
    };
    if detail {
        // Processes with the same name, such as a browser engine's, count as one.
        let mut parts: HashMap<&str, (f64, u64, usize)> = HashMap::new();
        for p in &family {
            let before = last.as_ref().and_then(|l| l.of.get(&p.pid)).copied().unwrap_or(p.ticks);
            let part = parts.entry(&p.name).or_default();
            *part = (part.0 + share(p.ticks.saturating_sub(before)), part.1 + p.memory, part.2 + 1);
        }
        let mut parts: Vec<_> = parts.into_iter().collect();
        parts.sort_by_key(|(name, (_, memory, _))| (std::cmp::Reverse(*memory), *name));
        let list: Vec<Json> = parts.into_iter()
            .map(|(name, (cpu, memory, count))| obj! { "name" => name, "cpu" => cpu, "memory" => memory, "count" => count })
            .collect();
        let (disk_total, disk_free) = disk(path).unwrap_or((0, 0));
        if let Json::Obj(m) = &mut out {
            m.insert("parts".into(), list.into());
            m.insert("disk".into(), disk_total.saturating_sub(disk_free).into());
            m.insert("disk_total".into(), disk_total.into());
        }
    }
    Ok(out)
}

struct Process {
    pid: u32,
    name: String,
    ticks: u64,
    memory: u64,
}

#[cfg(not(windows))]
mod linux {
    use super::Process;
    use std::{collections::HashMap, fs};

    fn read(path: &str) -> Result<String, String> {
        fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
    }

    /// (all, busy) ticks of all processors so far.
    pub fn processors() -> Result<(u64, u64), String> {
        cpu_times(&read("/proc/stat")?).ok_or("could not read the processor's times".into())
    }

    /// (total, available) bytes.
    pub fn memory() -> Result<(u64, u64), String> {
        memory_size(&read("/proc/meminfo")?).ok_or("could not read the memory's size".into())
    }

    /// (all, busy) ticks from the first line of /proc/stat.
    fn cpu_times(stat: &str) -> Option<(u64, u64)> {
        let n: Vec<u64> = stat.lines().next()?.strip_prefix("cpu ")?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
        // user nice system idle iowait irq softirq steal; guest time is part of user already.
        let total: u64 = n.iter().take(8).sum();
        Some((total, total - n.get(3)? - n.get(4)?))
    }

    /// (total, available) bytes.
    fn memory_size(info: &str) -> Option<(u64, u64)> {
        let field = |name: &str| {
            let line = info.lines().find_map(|l| l.strip_prefix(name))?;
            line.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024)
        };
        Some((field("MemTotal:")?, field("MemAvailable:")?))
    }

    /// Name, parent and ticks from /proc/<pid>/stat. The name may hold spaces and brackets.
    fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
        let (open, close) = (stat.find('(')?, stat.rfind(')')?);
        let rest: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
        Some((stat.get(open + 1..close)?.to_owned(), rest.get(1)?.parse().ok()?, rest.get(11)?.parse::<u64>().ok()? + rest.get(12)?.parse::<u64>().ok()?))
    }

    /// Dewim and every process it started, directly or not.
    pub fn family() -> Vec<Process> {
        let mut children: HashMap<u32, Vec<(u32, String, u64)>> = HashMap::new();
        let me = std::process::id();
        let mut found = vec![];
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Some((name, parent, ticks)) = fs::read_to_string(entry.path().join("stat")).ok().and_then(|s| parse_stat(&s)) else { continue };
            if pid == me {
                found.push((pid, name, ticks));
            } else {
                children.entry(parent).or_default().push((pid, name, ticks));
            }
        }
        let mut i = 0;
        while i < found.len() {
            found.extend(children.remove(&found[i].0).unwrap_or_default());
            i += 1;
        }
        found.into_iter().map(|(pid, name, ticks)| Process { pid, name, ticks, memory: memory_of(pid) }).collect()
    }

    /// Memory of one process. Parts shared with others are split between them, so the sum is right.
    fn memory_of(pid: u32) -> u64 {
        let kb = |file: &str, name: &str| {
            let text = fs::read_to_string(format!("/proc/{pid}/{file}")).ok()?;
            text.lines().find_map(|l| l.strip_prefix(name))?.split_whitespace().next()?.parse::<u64>().ok()
        };
        kb("smaps_rollup", "Pss:").or_else(|| kb("status", "VmRSS:")).unwrap_or(0) * 1024
    }

    /// (total, available) bytes of the disk that holds `path`.
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    pub fn disk(path: &str) -> Option<(u64, u64)> {
        use std::{ffi::{c_char, c_int, CString}, os::unix::ffi::OsStrExt};
        // struct statvfs on 64-bit Linux, with room to spare.
        #[repr(C)]
        struct Statvfs { bsize: u64, frsize: u64, blocks: u64, bfree: u64, bavail: u64, rest: [u64; 16] }
        extern "C" {
            fn statvfs(path: *const c_char, out: *mut Statvfs) -> c_int;
        }
        let path = CString::new(std::ffi::OsStr::new(path).as_bytes()).ok()?;
        let mut s = Statvfs { bsize: 0, frsize: 0, blocks: 0, bfree: 0, bavail: 0, rest: [0; 16] };
        // Safe: both pointers are valid for the call, and the buffer is larger than needed.
        if unsafe { statvfs(path.as_ptr(), &mut s) } != 0 {
            return None;
        }
        // Like df: space kept for the system counts as neither used nor free.
        Some(((s.blocks - s.bfree + s.bavail) * s.frsize, s.bavail * s.frsize))
    }

    #[cfg(not(all(target_os = "linux", target_pointer_width = "64")))]
    pub fn disk(_: &str) -> Option<(u64, u64)> {
        None
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn reads_the_kernels_files() {
            assert_eq!(cpu_times("cpu  10 1 5 80 4 0 2 0 9 0\ncpu0 1 1 1 1 1\n"), Some((102, 18)));
            assert_eq!(memory_size("MemTotal:  1000 kB\nMemFree: 1 kB\nMemAvailable:   400 kB\n"), Some((1_024_000, 409_600)));
            let stat = "42 (a (b) c) S 7 42 42 0 -1 4194304 1 2 3 4 25 6 0 0 20 0 1 0 100 1 1";
            assert_eq!(parse_stat(stat), Some(("a (b) c".into(), 7, 31)));
            assert_eq!(parse_stat("nonsense"), None);
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::Process;
    use std::{
        collections::HashMap,
        ffi::{c_void, OsString},
        io::Error,
        mem::{size_of, zeroed},
        os::windows::{
            ffi::{OsStrExt, OsStringExt},
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        path::Path,
        ptr::null_mut,
    };

    /// FILETIME: a number of 100 ns in two halves.
    #[repr(C)]
    #[derive(Default)]
    struct FileTime { low: u32, high: u32 }

    impl FileTime {
        fn ticks(&self) -> u64 {
            (self.high as u64) << 32 | self.low as u64
        }
    }

    /// MEMORYSTATUSEX
    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatus { length: u32, load: u32, total: u64, available: u64, rest: [u64; 5] }

    /// PROCESSENTRY32W
    #[repr(C)]
    struct Entry { size: u32, usage: u32, pid: u32, heap: usize, module: u32, threads: u32, parent: u32, priority: i32, flags: u32, name: [u16; 260] }

    /// PROCESS_MEMORY_COUNTERS_EX2. Windows from before 2023 leaves the last two alone.
    #[repr(C)]
    #[derive(Default)]
    struct Counters { size: u32, faults: u32, peak: usize, working_set: usize, pools: [usize; 4], commit: usize, commit_peak: usize, private: usize, private_working_set: usize, shared: u64 }

    #[allow(clashing_extern_declarations)] // pty.rs knows a shorter form of these counters
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemTimes(idle: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetProcessTimes(process: *mut c_void, created: *mut FileTime, ended: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32) -> i32;
        fn GetDiskFreeSpaceExW(folder: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 2;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    /// (all, busy) ticks of all processors so far.
    pub fn processors() -> Result<(u64, u64), String> {
        let (mut idle, mut kernel, mut user) = <(FileTime, FileTime, FileTime)>::default();
        // SAFETY: the three pointers are valid for the call.
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return Err(format!("could not read the processor's times: {}", Error::last_os_error()));
        }
        // The kernel's time has the idle time in it.
        let all = kernel.ticks() + user.ticks();
        Ok((all, all.saturating_sub(idle.ticks())))
    }

    /// (total, available) bytes.
    pub fn memory() -> Result<(u64, u64), String> {
        let mut status = MemoryStatus { length: size_of::<MemoryStatus>() as u32, ..Default::default() };
        // SAFETY: the pointer is valid for the call, and the structure says how long it is.
        if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
            return Err(format!("could not read the memory's size: {}", Error::last_os_error()));
        }
        Ok((status.total, status.available))
    }

    /// Every process: number, the number of what started it, and the name of its program.
    fn processes() -> Vec<(u32, u32, String)> {
        // SAFETY: a plain call. It gives a new handle, or INVALID_HANDLE_VALUE, which is -1.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot as isize == -1 {
            return vec![];
        }
        // SAFETY: the handle is new, and nothing else closes it.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        // SAFETY: the structure has only numbers, for which zero is a value.
        let mut entry: Entry = unsafe { zeroed() };
        entry.size = size_of::<Entry>() as u32;
        let mut out = vec![];
        // SAFETY: the handle is open, and the structure valid and as long as it says.
        let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        while more != 0 {
            let end = entry.name.iter().position(|c| *c == 0).unwrap_or(entry.name.len());
            let name = OsString::from_wide(&entry.name[..end]).to_string_lossy().into_owned();
            out.push((entry.pid, entry.parent, name));
            // SAFETY: as above.
            more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }
        out
    }

    struct Numbers { started: u64, ticks: u64, memory: u64 }

    fn numbers(pid: u32) -> Option<Numbers> {
        // SAFETY: a plain call. It gives a new handle, or null.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if process.is_null() {
            return None;
        }
        // SAFETY: the handle is new, and nothing else closes it.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        let (mut started, mut ended, mut kernel, mut user) = <(FileTime, FileTime, FileTime, FileTime)>::default();
        // SAFETY: the handle is open, and the four pointers are valid for the call.
        if unsafe { GetProcessTimes(process.as_raw_handle(), &mut started, &mut ended, &mut kernel, &mut user) } == 0 {
            return None;
        }
        let mut counters = Counters::default();
        // SAFETY: the handle is open, and the structure valid and as long as the last argument says.
        let known = unsafe { K32GetProcessMemoryInfo(process.as_raw_handle(), &mut counters, size_of::<Counters>() as u32) } != 0;
        // What is its own, as shared parts would be counted for each process. Where Windows doesn't
        // tell that, it is at most as much as it has asked for, and as is in memory.
        let own = if counters.private_working_set > 0 { counters.private_working_set } else { counters.private.min(counters.working_set) };
        Some(Numbers { started: started.ticks(), ticks: kernel.ticks() + user.ticks(), memory: if known { own as u64 } else { 0 } })
    }

    /// Dewim and every process it started, directly or not.
    pub fn family() -> Vec<Process> {
        family_of(std::process::id(), processes(), numbers)
    }

    fn family_of(first: u32, all: Vec<(u32, u32, String)>, numbers: impl Fn(u32) -> Option<Numbers>) -> Vec<Process> {
        let mut children: HashMap<u32, Vec<(u32, String)>> = HashMap::new();
        let mut next = vec![];
        for (pid, parent, name) in all {
            if pid == first {
                next.push((pid, name, 0));
            } else {
                children.entry(parent).or_default().push((pid, name));
            }
        }
        let mut found = vec![];
        while let Some((pid, name, parent_started)) = next.pop() {
            // The number of a process that has ended can go to another one, which then looks like
            // the parent of what the old one started. But it is younger than that.
            let Some(n) = numbers(pid).filter(|n| n.started >= parent_started) else { continue };
            next.extend(children.remove(&pid).unwrap_or_default().into_iter().map(|(pid, name)| (pid, name, n.started)));
            let end = name.len().saturating_sub(4);
            let short = if name.get(end..).is_some_and(|e| e.eq_ignore_ascii_case(".exe")) { name[..end].to_owned() } else { name };
            found.push(Process { pid, name: short, ticks: n.ticks, memory: n.memory });
        }
        found
    }

    /// (total, available) bytes of the disk that holds `path`.
    pub fn disk(path: &str) -> Option<(u64, u64)> {
        // A folder that is gone, or whose path is too long for this call, is on the disk of the one above it.
        Path::new(path).ancestors().find_map(|folder| {
            // A share on another computer has to end like this.
            let text = folder.to_str()?.replace('/', r"\").trim_end_matches('\\').to_owned() + r"\";
            let wide: Vec<u16> = std::ffi::OsStr::new(&text).encode_wide().chain([0]).collect();
            let (mut available, mut total) = (0, 0);
            // SAFETY: the text ends with a zero, the two numbers are valid, and the last may be null.
            let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, null_mut()) } != 0;
            ok.then_some((total, available))
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn structures_are_as_long_as_in_windows() {
            assert_eq!((size_of::<MemoryStatus>(), size_of::<Entry>(), size_of::<Counters>()), (64, 568, 96));
            assert_eq!((std::mem::offset_of!(Entry, parent), std::mem::offset_of!(Entry, name)), (32, 44));
        }

        #[test]
        fn a_child_is_younger_than_its_parent() {
            let all = [(10, 1, "dewim.exe"), (11, 10, "child.EXE"), (12, 11, "grandchild"), (13, 10, "old.exe"), (14, 13, "of the old one")];
            let all = all.map(|(pid, parent, name)| (pid, parent, name.to_owned())).to_vec();
            // 13 was started by an earlier process with the number 10.
            let numbers = |pid| Some(Numbers { started: [100, 110, 120, 50, 60][pid as usize - 10], ticks: 1, memory: 1 });
            let mut names: Vec<String> = family_of(10, all, numbers).into_iter().map(|p| p.name).collect();
            names.sort();
            assert_eq!(names, ["child", "dewim", "grandchild"]);
        }

        #[test]
        fn finds_the_disk_of_any_folder() {
            let here = std::env::temp_dir().to_str().unwrap().replace('\\', "/");
            let (total, available) = disk(&here).unwrap();
            assert!(available > 0 && available < total);
            assert_eq!(disk(&format!("{here}/not there/{}", "long/".repeat(80))).unwrap().0, total);
            assert!(disk("/").is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_itself_and_its_children() {
        let (program, args) = if cfg!(windows) { ("ping", vec!["-n", "6", "127.0.0.1"]) } else { ("sleep", vec!["5"]) };
        let mut child = crate::os::command(program).args(args).stdout(std::process::Stdio::null()).spawn().unwrap();
        let ask = || handle("usage", &obj! { "path" => "/", "detail" => true }).unwrap();
        ask();
        let end = std::time::Instant::now() + std::time::Duration::from_millis(300);
        let mut n = 0u64;
        while std::time::Instant::now() < end {
            n = std::hint::black_box(n + 1);
        }
        let u = ask();
        child.kill().unwrap();
        child.wait().unwrap();
        let num = |j: &Json, k: &str| j.get(k).as_f64().unwrap();
        assert!(num(&u, "cpu") > 0.0 && num(&u, "cpu") <= 100.0);
        assert!(num(&u, "memory") > 0.0 && num(&u, "memory") < num(&u, "memory_total"));
        assert!(num(&u, "disk") > 0.0 && num(&u, "disk") < num(&u, "disk_total"));
        let parts = u.get("parts").as_arr().unwrap();
        assert!(parts.iter().any(|p| p.get("name").as_str().unwrap().eq_ignore_ascii_case(program)));
        assert!(parts.iter().any(|p| num(p, "cpu") > 1.0 && num(p, "memory") > 100_000.0), "{u}");
    }
}
