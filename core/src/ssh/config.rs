//! The names in ~/.ssh/config, to offer them. ssh itself reads all the rest.

use super::Host;
use std::{fs, path::{Path, PathBuf}};

pub fn hosts(home: &Path) -> Vec<String> {
    let mut out = Vec::new();
    read(&home.join(".ssh/config"), home, &mut Vec::new(), &mut out);
    out
}

fn read(file: &Path, home: &Path, seen: &mut Vec<PathBuf>, out: &mut Vec<String>) {
    // Files may include each other. A pipe or a huge file isn't a configuration.
    if seen.iter().any(|s| s == file) || !fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() < 1 << 20) {
        return;
    }
    seen.push(file.to_owned());
    let text = fs::read(file).unwrap_or_default();
    for line in String::from_utf8_lossy(&text).lines() {
        let line = line.trim();
        let Some(end) = line.find(|c: char| c.is_whitespace() || c == '=') else { continue };
        let rest = line[end..].trim_start();
        let words = words(rest.strip_prefix('=').unwrap_or(rest));
        match line[..end].to_ascii_lowercase().as_str() {
            "host" => {
                for name in words {
                    let pattern = name.starts_with('!') || name.contains(['*', '?']);
                    if !pattern && !out.contains(&name) && Host::parse(&name).is_ok() {
                        out.push(name);
                    }
                }
            }
            "include" => words.iter().flat_map(|w| included(w, home)).for_each(|f| read(&f, home, seen, out)),
            _ => {}
        }
    }
}

fn words(text: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted) = (Vec::new(), String::new(), false);
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted && word.is_empty() => break,
            c if c.is_whitespace() && !quoted => out.push(std::mem::take(&mut word)),
            c => word.push(c),
        }
    }
    out.push(word);
    out.retain(|w| !w.is_empty());
    out
}

/// The files of an Include, which may have wildcards in the last part of the path.
fn included(pattern: &str, home: &Path) -> Vec<PathBuf> {
    let path = match pattern.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => home.join(".ssh").join(pattern),
    };
    let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else { return vec![] };
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let mut found: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| (name.starts_with('.') || !n.starts_with('.')) && matches(name.as_bytes(), n.as_bytes())))
        .map(|e| e.path()).collect();
    found.sort();
    found
}

fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match (pattern.split_first(), name.split_first()) {
        (None, None) => true,
        (Some((b'*', rest)), _) => (0..=name.len()).any(|i| matches(rest, &name[i..])),
        (Some((p, rest)), Some((n, left))) => (*p == b'?' || p == n) && matches(rest, left),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_names_but_not_patterns() {
        let home = std::env::temp_dir().join(format!("dewim-sshconfig-{}", std::process::id()));
        fs::create_dir_all(home.join(".ssh/conf.d")).unwrap();
        assert!(hosts(&home).is_empty());
        fs::write(home.join(".ssh/config"), "# Host no\nInclude conf.d/*.conf missing \"~/more hosts\"\r\nHOST = box  \"büro\" *.lan !bad te?t # last\n  HostName 10.0.0.1\nHost=-oProxyCommand=x a;b box\n\tHost tab\nMatch host other\nInclude config\n").unwrap();
        fs::write(home.join(".ssh/conf.d/b.conf"), "Host two\n").unwrap();
        fs::write(home.join(".ssh/conf.d/a.conf"), "Host one\n").unwrap();
        fs::write(home.join(".ssh/conf.d/.hidden.conf"), "Host hidden\n").unwrap();
        fs::write(home.join("more hosts"), "host three").unwrap();
        assert_eq!(hosts(&home), ["one", "two", "three", "box", "büro", "tab"]);
        fs::remove_dir_all(&home).unwrap();
    }
}
