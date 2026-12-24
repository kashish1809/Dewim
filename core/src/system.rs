//! How busy the computer is, and how much of that is Dewim. Linux only.

use crate::{Json, Res};
use std::{
    collections::HashMap,
    fs,
    os::unix::ffi::OsStrExt,
    sync::Mutex,
};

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

fn read(path: &str) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn usage(path: &str, detail: bool) -> Res {
    let (total, busy) = cpu_times(&read("/proc/stat")?).ok_or("could not read the processor's times")?;
    let (mem_total, mem_free) = memory(&read("/proc/meminfo")?).ok_or("could not read the memory's size")?;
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

/// (all, busy) ticks from the first line of /proc/stat.
fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let n: Vec<u64> = stat.lines().next()?.strip_prefix("cpu ")?.split_whitespace().filter_map(|v| v.parse().ok()).collect();
    // user nice system idle iowait irq softirq steal; guest time is part of user already.
    let total: u64 = n.iter().take(8).sum();
    Some((total, total - n.get(3)? - n.get(4)?))
}

/// (total, available) bytes.
fn memory(info: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        let line = info.lines().find_map(|l| l.strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024)
    };
    Some((field("MemTotal:")?, field("MemAvailable:")?))
}

struct Process {
    pid: u32,
    name: String,
    ticks: u64,
    memory: u64,
}

/// Name, parent and ticks from /proc/<pid>/stat. The name may hold spaces and brackets.
fn parse_stat(stat: &str) -> Option<(String, u32, u64)> {
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let rest: Vec<&str> = stat.get(close + 1..)?.split_whitespace().collect();
    Some((stat.get(open + 1..close)?.to_owned(), rest.get(1)?.parse().ok()?, rest.get(11)?.parse::<u64>().ok()? + rest.get(12)?.parse::<u64>().ok()?))
}

/// Dewim and every process it started, directly or not.
fn family() -> Vec<Process> {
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
fn disk(path: &str) -> Option<(u64, u64)> {
    use std::ffi::{c_char, c_int, CString};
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
fn disk(_: &str) -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_kernels_files() {
        assert_eq!(cpu_times("cpu  10 1 5 80 4 0 2 0 9 0\ncpu0 1 1 1 1 1\n"), Some((102, 18)));
        assert_eq!(memory("MemTotal:  1000 kB\nMemFree: 1 kB\nMemAvailable:   400 kB\n"), Some((1_024_000, 409_600)));
        let stat = "42 (a (b) c) S 7 42 42 0 -1 4194304 1 2 3 4 25 6 0 0 20 0 1 0 100 1 1";
        assert_eq!(parse_stat(stat), Some(("a (b) c".into(), 7, 31)));
        assert_eq!(parse_stat("nonsense"), None);
    }

    #[test]
    fn measures_itself_and_its_children() {
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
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
        assert!(parts.iter().any(|p| p.get("name").as_str() == Some("sleep")));
        assert!(parts.iter().any(|p| num(p, "cpu") > 1.0 && num(p, "memory") > 100_000.0), "{u}");
    }
}
