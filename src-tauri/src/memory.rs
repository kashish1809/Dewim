//! Keeps the page's memory down where WebKit shows it, which is not on Windows.

use std::{env, ffi::OsString};

/// WebKit's JavaScript engine lets its heap double before it collects the garbage.
/// That suits a web page that is closed soon more than an editor that stays open all
/// day. In its "mini" mode the heap grows by about a quarter instead. With a
/// 7,000-line C file open, the page then took about 285 MB instead of 320 MB, and
/// with GitPilot's tab open too about 340 MB instead of 400 MB. Some actions took a
/// few tens of milliseconds longer.
const MINI_MODE: &str = "JSC_forceMiniVMMode";

/// The page's process starts later and inherits the environment. Programs started
/// from Dewim inherit it too, but only other WebKit programs read it.
///
/// Call this before any other thread runs, because it changes the environment.
pub fn collect_garbage_sooner() {
    if !cfg!(target_os = "linux") {
        return;
    }
    if let Some(value) = choose(env::var_os(MINI_MODE)) {
        env::set_var(MINI_MODE, value);
    }
}

/// Whoever set it has already chosen: `JSC_forceMiniVMMode=0` keeps WebKit's own way.
fn choose(set: Option<OsString>) -> Option<&'static str> {
    set.is_none().then_some("1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_already_set_stays() {
        assert_eq!(choose(None), Some("1"));
        assert_eq!(choose(Some("0".into())), None);
        assert_eq!(choose(Some("".into())), None);
    }
}
