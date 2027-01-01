//! The network for plugins: `curl` for the hosts in their plugin.json, `git` to install one.

use super::{has, manifest, Source, MAX_CODE, MAX_MANIFEST, MAX_OUTPUT};
use crate::{os, tool, Json, Res};
use std::{
    env, fs,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs},
};

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];
/// Headers that carry cookies, say where the request goes or change where it ends.
const NOT_HEADERS: &[&str] = &["cookie", "host", "connection", "content-length", "transfer-encoding", "expect", "te", "trailer", "upgrade", "keep-alive"];

/// {status, type, text, redirect}: the answer, redirects included, which are never followed.
pub fn fetch(info: &Json, a: &Json, job: &str) -> Res {
    let (host, path) = split(a.str_arg("url")?)?;
    if !has(info, "hosts", host) {
        return Err(format!("{host} isn't among the \"hosts\" in plugin.json."));
    }
    let method = a.get("method").as_str().unwrap_or("GET");
    if !METHODS.contains(&method) {
        return Err(format!("The method has to be one of {}.", METHODS.join(", ")));
    }
    let (base, protocol, place) = address(host)?;
    // Everything goes in on stdin: others can read a program's arguments.
    let mut config = format!("url = {}\nrequest = \"{method}\"\n", quoted(&format!("{base}{path}"))?);
    let mut typed = false;
    for h in a.get("headers").as_arr().unwrap_or(&[]) {
        let (name, value) = match h.as_arr() {
            Some([Json::Str(n), Json::Str(v)]) => (n.to_ascii_lowercase(), v.trim()),
            _ => return Err("The headers have to be texts.".into()),
        };
        let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        if !token || NOT_HEADERS.contains(&name.as_str()) || name.starts_with("proxy-") || value.contains(char::is_control) {
            return Err(format!("A plugin can't send the header {name:?}."));
        }
        typed |= name == "content-type";
        // curl leaves out a header without a value, unless it ends like this.
        let line = if value.is_empty() { format!("{name};") } else { format!("{name}: {value}") };
        config += &format!("header = {}\n", quoted(&line)?);
    }
    if let Some(body) = a.get("body").as_str() {
        if method == "GET" {
            return Err("A GET request has no body.".into());
        }
        if !typed {
            config += "header = \"content-type: text/plain;charset=UTF-8\"\n";
        }
        config += &format!("data-raw = {}\n", quoted(body)?);
    }
    let mut curl = os::command("curl");
    // -q: not the user's .curlrc, which could follow redirects or send cookies.
    curl.args(["-q", "--silent", "--show-error", "--globoff", "--proto", protocol, "--connect-timeout", "10", "--max-time", "30"])
        .args(["--max-filesize", &MAX_OUTPUT.to_string(), "--user-agent", "Dewim", "--write-out", "\n%{http_code}\t%{content_type}\t%{redirect_url}", "--config", "-"]);
    if !cfg!(windows) {
        curl.arg("--compressed"); // the curl that comes with Windows refuses this
    }
    if let Some(place) = place {
        curl.args(["--resolve", &place]);
    }
    // A proxy would look the host up again, and could find another address than the one checked.
    for name in ["http_proxy", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"] {
        curl.env_remove(name);
    }
    let out = tool::output(&mut curl, config.as_bytes(), job, 35, MAX_OUTPUT + 4096).map_err(|e| {
        if e.contains("is not installed") { format!("curl isn't installed. Install it with: {}", os::install("curl", "cURL.cURL")) } else { e }
    })?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(format!("{host} can't be reached: {}", why.split_once(") ").map_or(why.as_str(), |(_, why)| why)));
    }
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    let (text, end) = out.rsplit_once('\n').unwrap_or(("", &out));
    let mut end = end.splitn(3, '\t');
    let status = end.next().and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let mut more = || Some(end.next().unwrap_or("").to_owned()).filter(|s| !s.is_empty());
    Ok(obj! { "status" => status, "type" => more(), "redirect" => more(), "text" => text })
}

/// The host, and what follows it, of a plain https address.
fn split(url: &str) -> Result<(&str, &str), String> {
    let rest = url.strip_prefix("https://").ok_or("A plugin can only use https addresses.")?;
    let rest = rest.split('#').next().unwrap_or("");
    let (host, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    if !manifest::host(host) || !path.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return Err("This address isn't one a plugin can use: https://, a host name, and a path.".into());
    }
    Ok((host, path))
}

/// Where a host is, the protocol, and the addresses that curl has to use for it.
/// Debug builds can be sent to a stand-in, for tests.
fn address(host: &str) -> Result<(String, &'static str, Option<String>), String> {
    #[cfg(debug_assertions)]
    if let Ok(base) = env::var("DEWIM_TEST_NETWORK") {
        return Ok((format!("{base}/{host}"), "=http", None));
    }
    let found = (host, 443).to_socket_addrs().map_err(|_| format!("{host} can't be found. Are you online?"))?;
    let found: Vec<IpAddr> = found.map(|a| a.ip()).collect();
    Ok((format!("https://{host}"), "=https", Some(pinned(host, &found)?)))
}

/// Looked up once and handed to curl, so a second answer can't point into the user's own network.
fn pinned(host: &str, found: &[IpAddr]) -> Result<String, String> {
    if found.is_empty() || !found.iter().all(|ip| public(*ip)) {
        return Err(format!("{host} is in a private network, which plugins can't reach."));
    }
    let list: Vec<String> = found.iter().map(|ip| if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() }).collect();
    Ok(format!("{host}:443:{}", list.join(",")))
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_documentation() || a == 0 || a >= 224
                || (a == 100 && (64..128).contains(&b)) || (a == 192 && b == 0 && c == 0) || (a == 198 && (b == 18 || b == 19)))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public(IpAddr::V4(Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8))); // NAT64
            }
            // What is in use of the public range, without Teredo, 6to4 and examples, which stand for other addresses.
            s[0] & 0xe000 == 0x2000 && ip != Ipv6Addr::UNSPECIFIED && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
        }
    }
}

/// A value in curl's config file.
fn quoted(s: &str) -> Result<String, String> {
    if s.contains('\0') {
        return Err("A plugin can only send text.".into());
    }
    let s = s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r");
    Ok(format!("\"{s}\""))
}

/// The two files of a plugin in a public Git repository. Nothing is checked out and
/// no config, hook or filter is used, so nothing from the repository can run.
pub fn clone(url: &str) -> Result<Source, String> {
    split(url).map_err(|_| "Use an address like https://github.com/name/plugin.")?;
    #[cfg(debug_assertions)]
    if let Ok(base) = env::var("DEWIM_TEST_GIT") {
        return clone_with(&url.replacen("https:/", &base, 1), "file");
    }
    clone_with(url, "https")
}

pub(super) fn clone_with(url: &str, protocol: &str) -> Result<Source, String> {
    let dir = env::temp_dir().join(format!("dewim-plugin-{}-{:?}", std::process::id(), std::time::Instant::now()).replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', ""));
    os::new_private_dir(&dir).map_err(|e| e.to_string())?;
    let git = |args: &[&str], max| {
        let mut cmd = os::command("git");
        if cfg!(windows) {
            // Git's own config says there where its certificates are, and isn't read here. Windows has them too.
            cmd.args(["-c", "http.sslBackend=schannel"]);
        }
        // Git itself knows /dev/null, also on Windows.
        cmd.args(["-c", "protocol.allow=never", "-c", &format!("protocol.{protocol}.allow=always"), "-c", "core.hooksPath=/dev/null", "-c", "credential.helper="])
            .args(args)
            .current_dir(&dir)
            .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_TERMINAL_PROMPT", "0").env("GIT_ASKPASS", "true")
            .env("LC_ALL", "C.UTF-8")
            .env_remove("GIT_DIR").env_remove("GIT_CONFIG_PARAMETERS").env_remove("GIT_CONFIG_COUNT");
        let out = tool::output(&mut cmd, &[], "plugin install", 60, max)
            .map_err(|e| if e.contains("is not installed") { format!("Git is not installed. Install it with: {}", os::install("git", "Git.Git")) } else { e })?;
        if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()) }
    };
    let file = |name: &str, max: u64| {
        let missing = |_| format!("There is no {name} at the top of this repository, or it is too large.");
        let bytes = git(&["-C", "repo", "cat-file", "blob", &format!("HEAD:{name}")], max + 1).map_err(missing)?;
        String::from_utf8(bytes).map_err(|_| format!("{name} is not a text file."))
    };
    let source = (|| {
        git(&["clone", "--quiet", "--depth", "1", "--no-tags", "--no-checkout", "--template=", "--filter=blob:none", "--", url, "repo"], MAX_OUTPUT)
            .map_err(|e| format!("The plugin can't be fetched: {e}"))?;
        let manifest = file("plugin.json", MAX_MANIFEST)?;
        let code = file(manifest::parse(&manifest)?.str_arg("main")?, MAX_CODE)?;
        Ok(Source { manifest, code })
    })();
    let _ = fs::remove_dir_all(&dir);
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(split("https://a.example/x?y=1#z"), Ok(("a.example", "/x?y=1")));
        assert_eq!(split("https://a.example?y"), Ok(("a.example", "?y")));
        for bad in ["http://a.example/", "file:///etc/passwd", "https://a.example:8080/", "https://a.example@b.example/", "https://127.0.0.1/", "https://[::1]/", "https://localhost/",
            "https://a.example\\@b.example/", "https://a.example/\nurl = x", "https://a.example/ x", "https://", "https:///x", "//a.example"] {
            assert!(split(bad).is_err(), "{bad}");
        }
        let ip = |s: &str| public(s.parse().unwrap());
        for good in ["93.184.216.34", "1.1.1.1", "2606:4700::1111", "64:ff9b::101:101"] {
            assert!(ip(good), "{good}");
        }
        for bad in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "172.16.0.1", "169.254.169.254", "100.64.0.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "198.18.0.1",
            "::1", "::", "fe80::1", "fc00::1", "::ffff:127.0.0.1", "2002:7f00:1::", "2001:0:1::", "64:ff9b::7f00:1", "ff02::1"] {
            assert!(!ip(bad), "{bad}");
        }
        // One private address among public ones is enough to refuse.
        let list = |l: &[&str]| pinned("a.example", &l.iter().map(|s| s.parse().unwrap()).collect::<Vec<_>>());
        assert!(list(&["1.1.1.1", "10.0.0.1"]).is_err() && list(&[]).is_err());
        assert_eq!(list(&["1.1.1.1", "2606:4700::1111"]).unwrap(), "a.example:443:1.1.1.1,[2606:4700::1111]");
        assert_eq!(quoted("a\"\\\n\r@é").unwrap(), "\"a\\\"\\\\\\n\\r@é\"");
    }
}
