//! Reads plugin.json. What comes out has every field, with the right type and a sane size.

use crate::Json;

/// The version of the plugin API in docs/plugins.md.
const API: i64 = 1;
const PERMISSIONS: &[&str] = &["files:read", "files:write", "run", "network", "clipboard"];

pub fn parse(text: &str) -> Result<Json, String> {
    let m = Json::parse(text).map_err(|e| format!("plugin.json is not valid JSON: {e}."))?;
    read(&m).map_err(|e| format!("plugin.json: {e}"))
}

/// An id is also a folder's name, so it can't lead anywhere else.
pub fn id(id: &str) -> Result<&str, String> {
    let ok = (1..=50).contains(&id.len()) && !id.starts_with('-') && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok && !(cfg!(windows) && !windows_name(id)) { Ok(id) } else { Err("an id is up to 50 small letters, digits and dashes.".into()) }
}

/// Whether Windows takes this for the name of a file in a folder, and of no other one. Some names
/// mean a device there, also with an ending, dots and spaces at the end are left out, and what
/// follows a colon is another part of the file.
pub fn windows_name(name: &str) -> bool {
    let start = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let port = ["COM", "LPT"].iter().filter_map(|d| start.strip_prefix(d)).any(|n| n.chars().count() == 1 && n.contains(|c: char| c.is_ascii_digit() || "¹²³".contains(c)));
    let device = port || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&&*start);
    !name.is_empty() && !device && !name.ends_with(['.', ' ']) && !name.contains(|c: char| c < ' ' || r#"<>:"/\|?*"#.contains(c))
}

/// A host by its full name: no address, port, user name or pattern.
pub fn host(name: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let last = name.rsplit('.').next().unwrap_or("");
    name.len() <= 253 && name.contains('.') && name.split('.').all(label) && last.starts_with(|c: char| c.is_ascii_lowercase())
}

/// Characters that could make a name look like another one, or break out of its line.
fn hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn read(m: &Json) -> Result<Json, String> {
    match m.get("dewim").as_i64() {
        Some(API) => {}
        Some(n) if n > API => return Err("this plugin needs a newer Dewim.".into()),
        _ => return Err(format!("\"dewim\" has to be {API}, the version of the plugin API.")),
    }
    let text = |from: &Json, key: &str, max: usize| match from.get(key) {
        Json::Null => Ok(String::new()),
        Json::Str(s) if s.chars().count() <= max && !s.contains(hidden) => Ok(s.trim().to_owned()),
        _ => Err(format!("\"{key}\" has to be plain text of up to {max} characters.")),
    };
    let needed = |from: &Json, key: &str, max| text(from, key, max).and_then(|t| if t.is_empty() { Err(format!("\"{key}\" is missing.")) } else { Ok(t) });
    let list = |from: &Json, key: &str, max: usize| match from.get(key) {
        Json::Null => Ok(vec![]),
        Json::Arr(l) if l.len() <= max => Ok(l.clone()),
        _ => Err(format!("\"{key}\" has to be a list with up to {max} items.")),
    };
    let names = |key: &str, ok: &dyn Fn(&str) -> bool| {
        let mut out: Vec<String> = vec![];
        for v in list(m, key, 30)? {
            let v = v.as_str().filter(|v| ok(v)).ok_or_else(|| format!("\"{key}\" can't have {v}."))?;
            out.push(v.to_owned());
        }
        Ok::<_, String>(out)
    };

    let main = if m.get("main").is_null() { "main.js".into() } else { needed(m, "main", 60)? };
    if !main.ends_with(".js") || main.contains('/') || main.starts_with('.') || (cfg!(windows) && !windows_name(&main)) {
        return Err("\"main\" has to be the name of a .js file next to plugin.json.".into());
    }
    let permissions = names("permissions", &|p| PERMISSIONS.contains(&p))?;
    let programs = names("programs", &|p| p.len() <= 60 && p.starts_with(|c: char| c.is_ascii_alphanumeric()) && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b)))?;
    let hosts = names("hosts", &host)?;
    for (permission, key, listed) in [("run", "programs", &programs), ("network", "hosts", &hosts)] {
        if permissions.iter().any(|p| p == permission) == listed.is_empty() {
            return Err(format!("the permission \"{permission}\" and the list \"{key}\" go together."));
        }
    }

    let mut commands = vec![];
    for c in list(m, "commands", 50)? {
        commands.push(obj! { "id" => id(&needed(&c, "id", 50)?)?, "title" => needed(&c, "title", 80)?, "keys" => text(&c, "keys", 30)? });
    }
    let mut settings = vec![];
    for s in list(m, "settings", 50)? {
        let (key, kind) = (needed(&s, "key", 50)?, needed(&s, "type", 10)?);
        id(&key).map_err(|_| "the \"key\" of a setting is up to 50 small letters, digits and dashes.")?;
        let options = list(&s, "options", 50)?;
        let default = s.get("default").clone();
        let fits = match kind.as_str() {
            "text" => default.as_str().is_some_and(|d| d.len() <= 1000),
            "number" => default.as_i64().is_some_and(|d| d.abs() <= 1_000_000_000),
            "switch" => default.as_bool().is_some(),
            "choice" => options.len() > 1 && options.contains(&default) && options.iter().all(|o| o.as_str().is_some_and(|o| o.len() <= 40)),
            _ => return Err("the \"type\" of a setting is text, number, switch or choice.".into()),
        };
        if !fits {
            return Err(format!("the setting \"{key}\" needs a \"default\" that fits its type."));
        }
        settings.push(obj! { "key" => key, "title" => needed(&s, "title", 80)?, "hint" => text(&s, "hint", 200)?, "type" => kind, "default" => default, "options" => options });
    }
    Ok(obj! {
        "id" => id(&needed(m, "id", 50)?)?, "name" => needed(m, "name", 60)?, "version" => needed(m, "version", 30)?,
        "description" => text(m, "description", 300)?, "main" => main, "start" => m.get("start").as_bool() == Some(true),
        "permissions" => permissions, "programs" => programs, "hosts" => hosts, "commands" => commands, "settings" => settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(more: &str) -> Result<Json, String> {
        parse(&format!(r#"{{"id":"a-1","name":"A","version":"1.0","dewim":1{more}}}"#))
    }

    #[test]
    fn a_small_one_gets_its_defaults() {
        let m = with("").unwrap();
        assert_eq!(m.get("main").as_str(), Some("main.js"));
        assert_eq!(m.get("start"), &Json::Bool(false));
        assert!(m.get("permissions").as_arr().unwrap().is_empty());
        let full = with(r#","permissions":["run","network"],"programs":["clang-format"],"hosts":["api.example.com"],"start":true,
            "commands":[{"id":"go","title":"Go"}],"settings":[{"key":"n","title":"N","type":"number","default":2},{"key":"c","title":"C","type":"choice","default":"a","options":["a","b"]}]"#).unwrap();
        assert_eq!(full.get("commands").as_arr().unwrap()[0].get("keys").as_str(), Some(""));
    }

    #[test]
    fn refuses_what_could_mislead_or_lead_out() {
        for bad in [
            r#","id":"../x""#, r#","id":"A""#, r#","id":"-a""#, r#","id":"a/b""#, r#","id":"""#, r#","id":5"#,
            r#","name":"Safe\u202egnp""#, r#","name":"a\nb""#, r#","name":"""#, r#","name":["x"]"#, r#","dewim":2"#, r#","dewim":"1""#,
            r#","main":"../main.js""#, r#","main":"/etc/x.js""#, r#","main":"main.sh""#, r#","main":".js""#,
            r#","permissions":["everything"]"#, r#","permissions":"run""#, r#","permissions":["run"]"#, r#","programs":["sh"]"#,
            r#","permissions":["run"],"programs":["/bin/sh"]"#, r#","permissions":["run"],"programs":["-x"]"#, r#","permissions":["run"],"programs":["a b"]"#,
            r#","permissions":["network"]"#, r#","hosts":["a.example"]"#,
            r#","commands":[{"id":"x"}]"#, r#","commands":[{"id":"x:y","title":"T"}]"#, r#","commands":{}"#,
            r#","settings":[{"key":"__proto__","title":"T","type":"switch","default":true}]"#,
            r#","settings":[{"key":"a","title":"T","type":"switch","default":"yes"}]"#, r#","settings":[{"key":"a","title":"T","type":"number","default":2.5}]"#, r#","settings":[{"key":"a","title":"T","type":"choice","default":"z","options":["a","b"]}]"#,
        ] {
            assert!(with(bad).is_err(), "{bad}");
        }
        for bad in [r#","main":"a\\b.js""#, r#","main":"a:b.js""#, r#","main":"con.js""#, r#","id":"nul""#, r#","id":"com1""#] {
            assert_eq!(with(bad).is_err(), cfg!(windows), "{bad}");
        }
        assert!(with(r#","dewim":9"#).unwrap_err().contains("newer"));
        for bad in ["localhost", "127.0.0.1", "1.2", "a.example:80", "u@a.example", "*.example.com", "A.example", "a..b", "-a.example", "a.example.", "[::1]", "a.example/x", ""] {
            assert!(!host(bad), "{bad}");
        }
        assert!(host("api.example.com") && host("xn--bcher-kva.example"));
    }

    #[test]
    fn names_that_mean_something_else_on_windows() {
        for bad in ["", "CON", "nul", "Nul.txt", "aux.tar.gz", "prn ", "NUL .txt", "com1", "LPT9.log", "COM¹", "conin$", "CONOUT$", "a.txt:b", "a::$DATA", ".git.", ".git ", "a.", "...", "a ", r"a\b", "a/b", "C:x", "a?", "a*", "a|b", "<a", "a>", "a\"b", "a\tb"] {
            assert!(!windows_name(bad), "{bad:?}");
        }
        for good in ["a.txt", ".git", ".hidden", "console.js", "com", "com10", "lpt", "nul1", "a b.txt", "null", "ä.ü", "a;b'c", "icon.png"] {
            assert!(windows_name(good), "{good}");
        }
    }
}
