//! Just enough of a look at source code to find tests in it.

use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Rust,
    JavaScript,
    Go,
}

/// The source with everything inside comments and strings turned into spaces, byte
/// for byte, so that positions stay the same. The quotes themselves stay.
pub fn mask(source: &str, language: Language) -> Vec<u8> {
    let mut m = Mask { from: source.as_bytes(), to: source.as_bytes().to_vec(), i: 0, language };
    m.code(false);
    m.to
}

struct Mask<'a> {
    from: &'a [u8],
    to: Vec<u8>,
    i: usize,
    language: Language,
}

impl Mask<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.from.get(self.i + ahead).copied().unwrap_or(0)
    }

    fn blank(&mut self, range: Range<usize>) {
        let end = range.end.min(self.to.len());
        for b in &mut self.to[range.start.min(end)..end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }

    /// Code up to the end, or up to the brace that closes a `${`.
    fn code(&mut self, inside: bool) {
        let mut depth = 0;
        while self.i < self.from.len() {
            let c = self.peek(0);
            let start = self.i;
            match (c, self.peek(1), self.language) {
                (b'/', b'/', _) => {
                    while self.i < self.from.len() && self.peek(0) != b'\n' {
                        self.i += 1;
                    }
                    self.blank(start..self.i);
                }
                (b'/', b'*', _) => {
                    self.i += 2;
                    let mut open = 1;
                    while self.i < self.from.len() && open > 0 {
                        match (self.peek(0), self.peek(1)) {
                            (b'*', b'/') => (open, self.i) = (open - 1, self.i + 2),
                            (b'/', b'*') if self.language == Language::Rust => (open, self.i) = (open + 1, self.i + 2),
                            _ => self.i += 1,
                        }
                    }
                    self.blank(start..self.i);
                }
                (b'"', ..) => self.string(b'"', self.language == Language::Rust),
                (b'\'', _, Language::Rust) => {
                    // 'a' and '\n' are characters, 'a without an end is a lifetime.
                    let one = std::str::from_utf8(&self.from[self.i + 1..(self.i + 5).min(self.from.len())]).unwrap_or_else(|e| std::str::from_utf8(&self.from[self.i + 1..self.i + 1 + e.valid_up_to()]).unwrap_or(""));
                    let width = one.chars().next().map_or(1, char::len_utf8);
                    if self.peek(1) == b'\\' || self.peek(1 + width) == b'\'' { self.string(b'\'', false) } else { self.i += 1 }
                }
                (b'\'', ..) => self.string(b'\'', false),
                (b'`', _, Language::Go) => {
                    self.i += 1;
                    while self.i < self.from.len() && self.peek(0) != b'`' {
                        self.i += 1;
                    }
                    self.blank(start + 1..self.i);
                    self.i += 1;
                }
                (b'`', _, Language::JavaScript) => self.template(),
                (b'r', b'"' | b'#', Language::Rust) if !self.after_word(true) => self.raw_string(),
                (b'/', _, Language::JavaScript) if self.regex_starts() => self.regex(),
                (b'{', ..) => (depth, self.i) = (depth + 1, self.i + 1),
                (b'}', ..) if inside && depth == 0 => return,
                (b'}', ..) => (depth, self.i) = (depth - 1, self.i + 1),
                _ => self.i += 1,
            }
        }
    }

    /// Whether the last byte belongs to a word. `b` before a raw string doesn't count.
    fn after_word(&self, byte_string: bool) -> bool {
        let word = |i: usize| self.from.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
        let i = self.i;
        i > 0 && word(i - 1) && !(byte_string && matches!(self.from[i - 1], b'b' | b'c') && !(i > 1 && word(i - 2)))
    }

    fn string(&mut self, quote: u8, many_lines: bool) {
        self.i += 1;
        let start = self.i;
        while self.i < self.from.len() && self.peek(0) != quote {
            // One without an end, such as an apostrophe in text, ends with its line.
            if self.peek(0) == b'\n' && !many_lines {
                break;
            }
            self.i += if self.peek(0) == b'\\' { 2 } else { 1 };
        }
        self.i = self.i.min(self.from.len());
        self.blank(start..self.i);
        self.i += 1;
    }

    fn raw_string(&mut self) {
        let mut hashes = 0;
        while self.peek(1 + hashes) == b'#' {
            hashes += 1;
        }
        if self.peek(1 + hashes) != b'"' {
            return self.i += 1 + hashes; // r#name
        }
        self.i += 2 + hashes;
        let start = self.i;
        while self.i < self.from.len() && !(self.peek(0) == b'"' && (1..=hashes).all(|n| self.peek(n) == b'#')) {
            self.i += 1;
        }
        self.blank(start..self.i);
        self.i += 1 + hashes;
    }

    fn template(&mut self) {
        self.i += 1;
        let mut start = self.i;
        let whole = self.i;
        while self.i < self.from.len() && self.peek(0) != b'`' {
            match (self.peek(0), self.peek(1)) {
                (b'\\', _) => self.i += 2,
                (b'$', b'{') => {
                    self.i += 2;
                    self.code(true);
                    // The code in it has nothing of interest either.
                    self.blank(start..self.i);
                    start = self.i;
                }
                _ => self.i += 1,
            }
        }
        self.i = self.i.min(self.from.len());
        self.blank(whole..self.i);
        self.i += 1;
    }

    /// Whether a slash here starts a regular expression, or divides.
    fn regex_starts(&self) -> bool {
        let before = self.to[..self.i].trim_ascii_end();
        let word = before.iter().rev().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'$').count();
        match before.last() {
            None => true,
            Some(_) if word > 0 => [&b"return"[..], b"typeof", b"case", b"in", b"of", b"await", b"yield"].contains(&&before[before.len() - word..]),
            Some(c) => !b")]}\"'`<".contains(c),
        }
    }

    fn regex(&mut self) {
        let start = self.i + 1;
        let mut set = false;
        let mut i = start;
        while let Some(c) = self.from.get(i) {
            match c {
                b'\n' => return self.i += 1, // it was a division after all
                b'\\' => i += 1,
                b'[' => set = true,
                b']' => set = false,
                b'/' if !set => break,
                _ => {}
            }
            i += 1;
        }
        self.blank(start..i);
        self.i = i + 1;
    }
}

/// Line numbers of positions, starting at 1.
pub struct Lines(Vec<usize>);

impl Lines {
    pub fn new(text: &str) -> Lines {
        Lines(std::iter::once(0).chain(text.bytes().enumerate().filter(|(_, b)| *b == b'\n').map(|(i, _)| i + 1)).collect())
    }
    pub fn of(&self, at: usize) -> i64 {
        self.0.partition_point(|start| *start <= at) as i64
    }
}

pub fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

#[cfg(test)]
mod tests {
    use super::*;

    fn masked(source: &str, language: Language) -> String {
        let out = String::from_utf8(mask(source, language)).unwrap();
        assert_eq!(out.len(), source.len());
        out
    }

    #[test]
    fn hides_strings_and_comments() {
        use Language::*;
        assert_eq!(masked("a // b\nc /* d /* e */ f */ g", Rust), "a     \nc                   g");
        assert_eq!(masked("a /* b /* c */ d", JavaScript), "a              d");
        assert_eq!(masked(r##"r#"a"b"# br"c" 'x' '\'' &'a T "q\"r" r#type"##, Rust), r##"r#"   "# br" " ' ' '  ' &'a T "    " r#type"##);
        assert_eq!(masked("'é' {", Rust), "'  ' {");
        assert_eq!(masked("`a${ {b: `c`} }d` {", JavaScript), "`               ` {");
        assert_eq!(masked("x = /[/'\"]+/g; a / b / 'c'", JavaScript), "x = /      /g; a / b / ' '");
        assert_eq!(masked("<p>Don't</p>\nfoo('x')", JavaScript), "<p>Don'     \nfoo(' ')");
        assert_eq!(masked("`a\n'` 'b'", Go), "` \n ` ' '");
        for broken in ["\"", "'", "`", "`${", "/*", "/", "r#\"", "\\", "\"\\", "'\\", "`\\", "}", "r#", "'é"] {
            for l in [Rust, JavaScript, Go] {
                mask(broken, l); // must not panic
            }
        }
    }
}
