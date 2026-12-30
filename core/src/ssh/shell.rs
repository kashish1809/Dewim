//! Command lines for the shell of another computer.

/// A word for a POSIX shell.
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// A script for `sh`, as a command that every login shell reads the same way.
/// fish and csh treat quotes, backslashes, `!` and line breaks in their own
/// ways, so those are written as numbers that only `sh` turns back.
pub fn any_shell(script: &str) -> String {
    let mut text = String::new();
    for b in script.bytes() {
        match b {
            b' ' | b'-' | b'_' | b'.' | b'/' | b',' | b':' | b'=' | b'+' | b'@' => text.push(b as char),
            _ if b.is_ascii_alphanumeric() => text.push(b as char),
            _ => text += &format!("\\0{b:03o}"),
        }
    }
    format!("sh -c 'eval \"$(printf %b \"{text}\")\"'")
}

/// The same with the variables of a login, such as a PATH with ~/.cargo/bin in it.
pub fn login_shell(script: &str) -> String {
    let inner = quote(&any_shell(script));
    // csh has no options for this. Without $SHELL there is nothing to ask.
    any_shell(&format!("case \"${{SHELL##*/}}\" in ''|*csh) eval {inner};; *) exec \"$SHELL\" -l -c {inner};; esac"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const NASTY: &[&str] = &["plain", "", " two  words ", "it's \"quoted\"", "$(touch x) `id` $HOME", "-n", "a\\b\\0101\\n", "ünï€😀", "!x %s %% #", "line\nbreak\n", "~;&|<>*?[a]{b,c}"];

    #[test]
    fn words_arrive_as_they_are() {
        let script = format!("printf '%s|' {}", NASTY.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "));
        let want: String = NASTY.iter().map(|w| format!("{w}|")).collect();
        let mut tried = 0;
        for shell in ["sh", "dash", "bash", "zsh", "fish", "tcsh"] {
            for line in [any_shell(&script), login_shell(&script)] {
                let Ok(out) = Command::new(shell).arg("-c").arg(line).env("SHELL", "/bin/sh").output() else { continue };
                assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{shell}: {}", String::from_utf8_lossy(&out.stderr));
                tried += 1;
            }
        }
        assert!(tried >= 2);
    }

    #[test]
    fn only_harmless_characters_are_left() {
        let line = any_shell(&NASTY.concat());
        let inside = line.strip_prefix("sh -c 'eval \"$(printf %b \"").unwrap().strip_suffix("\")\"'").unwrap();
        assert!(inside.chars().all(|c| c.is_ascii_alphanumeric() || " -_./,:=+@\\".contains(c)), "{inside}");
        assert!(!inside.contains("\\\\"));
    }
}
