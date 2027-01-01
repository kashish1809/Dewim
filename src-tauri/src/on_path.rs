//! Puts Dewim's folder in the user's PATH on Windows and takes it out again, so that terminals
//! and coding agents find `dewim`. The installer and the uninstaller run this
//! (windows/hooks.nsh): their own script language would cut off a PATH over 1,024 characters.

#![cfg_attr(not(windows), allow(dead_code))]

/// Does what `--add-to-path` or `--remove-from-path` asks for. None without either of them.
#[cfg(windows)]
pub fn run() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    let change = match args.next()?.to_str()? {
        "--add-to-path" => with,
        "--remove-from-path" => without,
        _ => return None,
    };
    if args.next().is_some() {
        return None;
    }
    let exe = std::env::current_exe().ok();
    let folder = exe.as_deref().and_then(|e| e.parent()?.to_str());
    Some(match folder.ok_or(0).and_then(|folder| registry::change(|path| change(path, folder))) {
        Ok(()) => 0,
        Err(_) => 1,
    })
}

/// The PATH with the folder at its end. None when it's there already, or can't be.
fn with(path: &str, folder: &str) -> Option<String> {
    if folder.contains(';') || path.split(';').any(|entry| same(entry, folder)) {
        return None;
    }
    let between = if path.is_empty() || path.ends_with(';') { "" } else { ";" };
    Some(format!("{path}{between}{folder}"))
}

/// The PATH without the folder, and with all else as it was. None when it isn't there.
fn without(path: &str, folder: &str) -> Option<String> {
    let rest: Vec<&str> = path.split(';').filter(|entry| !same(entry, folder)).collect();
    let rest = rest.join(";");
    (rest != path).then_some(rest)
}

/// Whether an entry means the folder: in any case, maybe quoted, maybe with a backslash at its end.
fn same(entry: &str, folder: &str) -> bool {
    let plain = |text: &str| text.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_lowercase();
    plain(entry) == plain(folder)
}

#[cfg(windows)]
mod registry {
    use std::{ffi::c_void, ptr::{null, null_mut}};

    type Key = *mut c_void;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(key: Key, sub: *const u16, options: u32, access: u32, opened: *mut Key) -> i32;
        fn RegQueryValueExW(key: Key, name: *const u16, reserved: *const u32, kind: *mut u32, data: *mut u8, bytes: *mut u32) -> i32;
        fn RegSetValueExW(key: Key, name: *const u16, reserved: u32, kind: u32, data: *const u8, bytes: u32) -> i32;
        fn RegCloseKey(key: Key) -> i32;
    }
    #[link(name = "user32")]
    extern "system" {
        fn SendMessageTimeoutW(window: *mut c_void, message: u32, w: usize, l: isize, flags: u32, millis: u32, result: *mut usize) -> isize;
    }

    const CURRENT_USER: Key = 0x8000_0001_u32 as i32 as isize as Key;
    const QUERY_AND_SET: u32 = 0x0001 | 0x0002;
    const NOT_FOUND: i32 = 2;
    const MORE_DATA: i32 = 234;
    /// Text, and text in which names such as %USERPROFILE% stand for their value.
    const TEXT: u32 = 1;
    const EXPANDED_TEXT: u32 = 2;

    /// Closes the key on every way out.
    struct Open(Key);
    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: the key was opened by `change` and is closed only here.
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    /// Gives the user's PATH, as it is written in the registry, to `new`, and keeps what comes
    /// back. What can't be read whole and exactly isn't touched. Fails with Windows' error code.
    pub fn change(new: impl Fn(&str) -> Option<String>) -> Result<(), i32> {
        let (folder, name) = (wide("Environment"), wide("Path"));
        let mut key = null_mut();
        // SAFETY: both texts end with a 0, and `key` is written only when this succeeds.
        let code = unsafe { RegOpenKeyExW(CURRENT_USER, folder.as_ptr(), 0, QUERY_AND_SET, &mut key) };
        if code != 0 {
            return Err(code);
        }
        let key = Open(key);
        let mut kind = EXPANDED_TEXT;
        let mut data: Vec<u16> = vec![0; 4096];
        let path = loop {
            let mut bytes = (data.len() * 2) as u32;
            // SAFETY: the key is open, and `bytes` says how much room there is in `data`.
            match unsafe { RegQueryValueExW(key.0, name.as_ptr(), null(), &mut kind, data.as_mut_ptr().cast(), &mut bytes) } {
                0 if kind == TEXT || kind == EXPANDED_TEXT => {
                    let text = data.get(..bytes as usize / 2).ok_or(MORE_DATA)?;
                    let end = text.iter().rposition(|&c| c != 0).map_or(0, |last| last + 1);
                    break String::from_utf16(&text[..end]).ok().filter(|t| !t.contains('\0')).ok_or(1)?;
                }
                0 => return Err(1),
                NOT_FOUND => {
                    kind = EXPANDED_TEXT;
                    break String::new();
                }
                // It may have grown since, so there is always room for more than it asked for.
                MORE_DATA => data.resize((bytes as usize / 2).max(data.len()) + 1024, 0),
                code => return Err(code),
            }
        };
        let Some(path) = new(&path) else { return Ok(()) };
        let path = wide(&path);
        // SAFETY: the key is open, and the length is that of the text with its 0.
        let code = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, kind, path.as_ptr().cast(), (path.len() * 2) as u32) };
        if code != 0 {
            return Err(code);
        }
        // Tells the desktop, so that terminals opened from now on have the new PATH.
        const ALL_WINDOWS: *mut c_void = 0xffff as *mut c_void;
        const SETTING_CHANGED: u32 = 0x001A;
        const SKIP_HUNG_ONES: u32 = 0x0002;
        // SAFETY: the text ends with a 0 and lives until the call returns.
        unsafe { SendMessageTimeoutW(ALL_WINDOWS, SETTING_CHANGED, 0, folder.as_ptr() as isize, SKIP_HUNG_ONES, 2000, null_mut()) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEWIM: &str = r"C:\Users\me\AppData\Local\Dewim";

    #[test]
    fn the_folder_goes_in_once_and_comes_out_again() {
        let long = (0..200).map(|i| format!(r"%USERPROFILE%\a folder\{i}")).collect::<Vec<_>>().join(";");
        for path in ["", r"C:\bin", r"C:\bin;;D:\x y", &long] {
            let more = with(path, DEWIM).unwrap();
            assert!(more.starts_with(path) && more.ends_with(DEWIM));
            assert_eq!(with(&more, DEWIM), None);
            assert_eq!(without(&more, DEWIM).as_deref(), Some(path));
            assert_eq!(without(path, DEWIM), None);
        }
        assert_eq!(with(r"C:\bin;", DEWIM).unwrap(), format!(r"C:\bin;{DEWIM}"));
        assert_eq!(with("", "C:\\a;b"), None);
    }

    #[test]
    fn knows_the_folder_however_it_is_written() {
        for entry in [r"c:\users\ME\appdata\local\dewim", r"C:\Users\me\AppData\Local\Dewim\", "\"C:\\Users\\me\\AppData\\Local\\Dewim\""] {
            assert_eq!(with(&format!(r"C:\bin;{entry}"), DEWIM), None, "{entry}");
            assert_eq!(without(&format!(r"{entry};C:\bin"), DEWIM).as_deref(), Some(r"C:\bin"), "{entry}");
        }
        assert_eq!(without(r"C:\Users\me\AppData\Local\Dewim2", DEWIM), None);
    }
}
