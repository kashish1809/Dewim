//! Spell checking, with the dictionaries that Arch's hunspell packages install. On Windows they
//! come with LibreOffice, or the user puts them into a folder of Dewim's.

use crate::{files, os, settings, Json, Res};
use dictionary::{capitals, Capitals, Dictionary};
use std::{
    collections::HashSet,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

mod dictionary;
mod suggest;

/// The dictionary in use. One at a time, as each takes a few MB.
static LOADED: Mutex<Option<(PathBuf, Arc<Dictionary>)>> = Mutex::new(None);
/// The user's own words, and when their file was last changed.
static OWN: Mutex<Option<(SystemTime, Arc<HashSet<String>>)>> = Mutex::new(None);
/// Two words added at once must not overwrite each other.
static ADDING: Mutex<()> = Mutex::new(());

/// No dictionary is anywhere near this big.
const MAX_FILE: u64 = 64 * 1024 * 1024;

pub fn handle(cmd: &str, a: &Json) -> Res {
    match cmd {
        "languages" => {
            let found = languages(&folders());
            let preferred = preferred(&found, &env_language());
            let mut answer = obj! { "installed" => found.into_iter().map(|(id, _)| id).collect::<Vec<_>>(), "preferred" => preferred };
            if let (Json::Obj(answer), true, Some(folder)) = (&mut answer, cfg!(windows), own_dictionaries()) {
                let _ = fs::create_dir_all(&folder);
                answer.insert("install".into(), format!(
                    "put its .aff and .dic file into {}, or install LibreOffice, which has those of many languages: {}",
                    os::path_text(&folder), os::install("libreoffice-fresh", "TheDocumentFoundation.LibreOffice")
                ).into());
            }
            Ok(answer)
        }
        // The words that are wrong.
        "check" => {
            let d = load(a.str_arg("language")?)?;
            let own = own(&own_path()?)?;
            let words = a.get("words").as_arr().ok_or("missing list argument 'words'")?;
            let wrong = words.iter().filter_map(Json::as_str).filter(|w| !d.check(w) && !is_own(&own, w));
            Ok(wrong.map(String::from).collect::<Vec<_>>().into())
        }
        "suggest" => {
            let language = a.str_arg("language")?;
            let d = load(language)?;
            let own = own(&own_path()?)?;
            Ok(suggest::suggest(&d, a.str_arg("word")?, language.starts_with("en"), own.iter().map(String::as_str)).into())
        }
        "add" => add(&own_path()?, a.str_arg("word")?).map(|_| Json::Null),
        "own_path" => {
            let path = own_path()?;
            create(&path)?;
            Ok(os::path_text(&path).into())
        }
        _ => Err(format!("unknown command spell.{cmd}")),
    }
}

// ---------- Dictionaries ----------

fn folders() -> Vec<PathBuf> {
    // DICPATH is hunspell's own variable for more folders.
    let more = env::var_os("DICPATH").map(|p| env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    let more = more.into_iter().filter(|p| p.is_absolute());
    #[cfg(windows)]
    return more.chain(own_dictionaries()).chain(of_libreoffice()).collect();
    #[cfg(not(windows))]
    more.chain(["/usr/share/hunspell", "/usr/share/myspell/dicts"].map(PathBuf::from)).collect()
}

/// Where the user can put dictionaries on Windows, which has no place for them.
fn own_dictionaries() -> Option<PathBuf> {
    os::own_folder("XDG_DATA_HOME", ".local/share").map(|d| d.join("dictionaries"))
}

/// LibreOffice has a folder for the dictionaries of each language, such as share/extensions/dict-en.
#[cfg(windows)]
fn of_libreoffice() -> Vec<PathBuf> {
    let program = crate::office::soffice();
    let Some(extensions) = program.as_deref().and_then(|p| Some(p.parent()?.parent()?.join("share/extensions"))) else { return vec![] };
    let mut all: Vec<PathBuf> = fs::read_dir(extensions).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    all.sort();
    all
}

/// Names such as "en_US" with the path of their .dic file, sorted.
fn languages(folders: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for entry in folders.iter().filter_map(|f| fs::read_dir(f).ok()).flatten().flatten() {
        let path = entry.path();
        let (Some(name), true) = (path.file_stem().and_then(|n| n.to_str()), path.extension().is_some_and(|e| e == "dic")) else { continue };
        // Hyphenation patterns also end in .dic, but have no .aff.
        if path.with_extension("aff").is_file() && path.is_file() && !out.iter().any(|(id, _)| id == name) {
            out.push((name.to_owned(), path));
        }
    }
    out.sort();
    out
}

/// The system's language, such as "de_DE".
fn env_language() -> String {
    let set = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|v| env::var(v).ok()).find(|v| !v.is_empty());
    #[cfg(windows)]
    let set = set.or_else(windows_language);
    set.unwrap_or_default()
}

/// The language that Windows itself is shown in.
#[cfg(windows)]
fn windows_language() -> Option<String> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
        fn LCIDToLocaleName(locale: u32, name: *mut u16, size: i32, flags: u32) -> i32;
    }
    let mut name = [0u16; 85]; // the longest that Windows has
    // SAFETY: the first takes nothing. The second writes at most as many units as `name` has.
    let size = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage().into(), name.as_mut_ptr(), name.len() as i32, 0) };
    // With the zero at its end, and 0 if it failed.
    let name = name.get(..usize::try_from(size).ok()?.checked_sub(1)?)?;
    Some(String::from_utf16_lossy(name).replace('-', "_"))
}

fn preferred(found: &[(String, PathBuf)], system: &str) -> Option<String> {
    let system = system.split(['.', '@']).next().unwrap_or_default();
    let language = system.split('_').next().unwrap_or_default();
    let same = |id: &str| id.split(['_', '-']).next() == Some(language);
    let names = || found.iter().map(|(id, _)| id.as_str());
    // LibreOffice calls the German ones de_AT_frami, de_CH_frami and de_DE_frami.
    let longer = |id: &str| cfg!(windows) && system.contains('_') && id.strip_prefix(system).is_some_and(|more| more.starts_with('_'));
    names().find(|id| *id == system)
        .or_else(|| names().find(|id| longer(id)))
        .or_else(|| names().find(|id| !matches!(language, "" | "C" | "POSIX" | "en") && same(id)))
        .or_else(|| names().find(|id| *id == "en_US"))
        .or_else(|| names().find(|id| id.starts_with("en")))
        .or_else(|| names().next())
        .map(String::from)
}

fn load(language: &str) -> Result<Arc<Dictionary>, String> {
    let (_, path) = languages(&folders()).into_iter().find(|(id, _)| id == language)
        .ok_or_else(|| format!("The spelling dictionary {language} isn't installed. Choose another one in Settings."))?;
    // Held while reading, so that two calls at once don't both read it.
    let mut loaded = LOADED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, d)) = loaded.as_ref().filter(|(p, _)| *p == path) {
        return Ok(d.clone());
    }
    let read = |path: &Path| match fs::metadata(path) {
        Ok(m) if m.len() > MAX_FILE => Err(format!("{} is too large for a dictionary.", os::path_text(path))),
        _ => fs::read(path).map_err(|e| format!("Could not read {}: {e}", os::path_text(path))),
    };
    *loaded = None; // first, so that two never take memory at once
    let d = Dictionary::parse(&read(&path.with_extension("aff"))?, &read(&path)?)
        .map_err(|e| format!("The spelling dictionary {language} can't be used: {e}."))?;
    let d = Arc::new(d);
    *loaded = Some((path, d.clone()));
    Ok(d)
}

// ---------- The user's own words ----------

fn own_path() -> Result<PathBuf, String> {
    Ok(settings::path()?.with_file_name("dictionary.txt"))
}

fn create(path: &Path) -> Result<(), String> {
    let fail = |e| format!("Could not create {}: {e}", os::path_text(path));
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(fail)?;
    }
    match fs::File::options().write(true).create_new(true).open(path) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => Err(fail(e)),
        _ => Ok(()),
    }
}

/// One word on each line.
fn own(path: &Path) -> Result<Arc<HashSet<String>>, String> {
    let Ok(changed) = fs::metadata(path).and_then(|m| m.modified()) else { return Ok(Arc::default()) };
    let mut kept = OWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, words)) = kept.as_ref().filter(|(t, _)| *t == changed) {
        return Ok(words.clone());
    }
    let words = Arc::new(read_own(path)?.lines().map(|l| plain(l.trim())).filter(|l| !l.is_empty()).collect::<HashSet<_>>());
    *kept = Some((changed, words.clone()));
    Ok(words)
}

fn read_own(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        r => r.map_err(|e| format!("Could not read your dictionary {}: {e}", os::path_text(path))),
    }
}

fn plain(word: &str) -> String {
    word.replace('’', "'")
}

/// Own words may start with a capital, be all capitals or take "'s", as others.
fn is_own(own: &HashSet<String>, word: &str) -> bool {
    if own.is_empty() {
        return false;
    }
    let word = plain(word);
    let known = |w: &str| own.contains(w) || (matches!(capitals(w), Capitals::First | Capitals::All) && own.contains(&w.to_lowercase()));
    known(&word) || word.strip_suffix("'s").is_some_and(known)
}

/// Fails for a file that can't be read, so it is never overwritten.
fn add(path: &Path, word: &str) -> Result<(), String> {
    let word = plain(word.trim());
    if word.is_empty() || word.contains(['\n', '\r']) {
        return Err("This word can't be added.".into());
    }
    let _guard = ADDING.lock().unwrap_or_else(|e| e.into_inner());
    create(path)?;
    let mut text = read_own(path)?;
    if text.lines().any(|l| plain(l.trim()) == word) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&word);
    text.push('\n');
    files::write_atomic(path, text.as_bytes()).map_err(|e| format!("Could not save {}: {e}", os::path_text(path)))?;
    *OWN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(())
}

#[cfg(test)]
mod tests;
