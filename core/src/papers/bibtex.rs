//! Reading and writing BibTeX: entries, accents, keys and capitals.

use std::collections::HashMap;

/// Values are as they stand between the braces, so with LaTeX's own spelling of accents.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: String,
    pub key: String,
    pub fields: Vec<(String, String)>,
}

impl Entry {
    pub fn get(&self, name: &str) -> &str {
        self.fields.iter().find(|(n, _)| n == name).map_or("", |(_, v)| v)
    }
}

// ---------- Accents ----------

/// LaTeX's accent, the letters with it, and the same letters without.
const ACCENTS: &[(&str, &str, &str)] = &[
    ("'", "áéíóúýćńśźĺŕǵḱḿẃÁÉÍÓÚÝĆŃŚŹĹŔ", "aeiouycnszlrgkmwAEIOUYCNSZLR"),
    ("`", "àèìòùǹẁỳÀÈÌÒÙ", "aeiounwyAEIOU"),
    ("^", "âêîôûĉĝĥĵŝŵŷÂÊÎÔÛĈĜĤĴŜŴŶ", "aeioucghjswyAEIOUCGHJSWY"),
    ("\"", "äëïöüÿẅÄËÏÖÜŸ", "aeiouywAEIOUY"),
    ("~", "ãñõĩũẽỹÃÑÕĨŨ", "anoiueyANOIU"),
    ("=", "āēīōūȳĀĒĪŌŪ", "aeiouyAEIOU"),
    (".", "ċėġżȧḃḋṁṡĊĖĠİŻ", "cegzabdmsCEGIZ"),
    ("c", "çşţȩķļņŗģÇŞŢĶĻŅŖĢ", "csteklnrgCSTKLNRG"),
    ("d", "ạẹịọụṭḍṣḥṇṛẓḷẠẸỊỌỤṬḌṢḤ", "aeioutdshnrzlAEIOUTDSH"),
    ("v", "čďěňřšťžǎǐǒǔǧǩľČĎĚŇŘŠŤŽĽ", "cdenrstzaiougklCDENRSTZL"),
    ("u", "ăĕğĭŏŭĂĞŬ", "aegiouAGU"),
    ("H", "őűŐŰ", "ouOU"),
    ("k", "ąęįųǫĄĘĮŲ", "aeiuoAEIU"),
    ("r", "ůŮ", "uU"),
];
/// Letters with a command of their own, and how a key spells them.
const LETTERS: &[(char, &str, &str)] = &[
    ('ß', "ss", "ss"), ('ø', "o", "o"), ('Ø', "O", "O"), ('ł', "l", "l"), ('Ł', "L", "L"), ('æ', "ae", "ae"), ('Æ', "AE", "AE"),
    ('œ', "oe", "oe"), ('Œ', "OE", "OE"), ('å', "aa", "a"), ('Å', "AA", "A"), ('ı', "i", "i"), ('đ', "dj", "d"), ('Đ', "DJ", "D"),
    ('ð', "dh", "d"), ('Ð', "DH", "D"), ('þ', "th", "th"), ('Þ', "TH", "TH"),
];

fn accent(c: char) -> Option<(&'static str, char)> {
    ACCENTS.iter().find_map(|(accent, with, without)| Some((*accent, without.chars().nth(with.chars().position(|w| w == c)?)?)))
}

fn with_accent(accent: &str, letter: char) -> Option<char> {
    let (_, with, without) = ACCENTS.iter().find(|(a, ..)| *a == accent)?;
    with.chars().nth(without.chars().position(|w| w == letter)?)
}

/// Marks for parts that are lower or higher, from where a title had <sub> and <sup>.
pub const SUB: char = '\u{e000}';
pub const SUP: char = '\u{e001}';
pub const END: char = '\u{e002}';

/// Plain text as BibTeX. With `tex` the text may hold formulas and commands, which stay.
pub fn encode(text: &str, tex: bool) -> String {
    let mut out = String::new();
    let mut formula = false;
    let mut before = ' ';
    for c in text.chars() {
        let escaped = tex && before == '\\';
        before = if escaped { ' ' } else { c };
        match c {
            '$' if tex && !escaped => {
                formula = !formula;
                out.push(c);
            }
            c if formula || escaped => out.push(c),
            '\\' | '{' | '}' if tex => out.push(c),
            '&' | '%' | '#' | '_' | '$' => out.extend(['\\', c]),
            '\\' => out += "\\textbackslash{}",
            '{' | '}' => {} // BibTeX counts them, even with a backslash
            '^' => out += "\\^{}",
            '~' => out += "\\~{}",
            '“' => out += "``",
            '"' | '”' => out += "''",
            '‘' => out.push('`'),
            '’' => out.push('\''),
            '–' => out += "--",
            '—' => out += "---",
            '‐' | '‑' => out.push('-'),
            '…' => out += "\\ldots{}",
            '\u{a0}' => out.push('~'),
            SUB => out += "$_{",
            SUP => out += "$^{",
            END => out += "}$",
            c => match (accent(c), LETTERS.iter().find(|(l, ..)| *l == c)) {
                (Some((a, letter)), _) => out += &format!("{{\\{a}{{{letter}}}}}"),
                (_, Some((_, command, _))) => out += &format!("{{\\{command}}}"),
                _ => out.push(c),
            },
        }
    }
    out
}

/// BibTeX as plain text: accents as letters, and no braces or other commands.
pub fn decode(tex: &str) -> String {
    let mut out = String::new();
    let c: Vec<char> = tex.chars().collect();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '\\' => {
                let from = i + 1;
                let mut to = from + 1;
                while c.get(from).is_some_and(char::is_ascii_alphabetic) && c.get(to).is_some_and(char::is_ascii_alphabetic) {
                    to += 1;
                }
                let name: String = c[from.min(c.len())..to.min(c.len())].iter().collect();
                i = to;
                // The letter that an accent is for may be in braces, or be \i.
                let mut at = i;
                while c.get(at).is_some_and(|c| *c == '{' || *c == ' ' || *c == '\\') {
                    at += 1;
                }
                if let Some(letter) = c.get(at).and_then(|l| with_accent(&name, *l)) {
                    out.push(letter);
                    i = at + 1;
                } else if let Some((letter, ..)) = LETTERS.iter().find(|(_, command, _)| *command == name) {
                    out.push(*letter);
                    i += (c.get(i) == Some(&' ')) as usize;
                } else if name == "ldots" || name == "dots" {
                    out.push('…');
                } else if name == "textbackslash" {
                    out.push('\\');
                } else if name.len() == 1 && "&%#_${}".contains(&name) {
                    out += &name;
                }
            }
            '{' | '}' => i += 1,
            '~' => {
                out.push(' ');
                i += 1;
            }
            '-' if c.get(i + 1) == Some(&'-') => {
                let n = c[i..].iter().take_while(|c| **c == '-').count();
                out.push(if n == 2 { '–' } else { '—' });
                i += n;
            }
            '`' | '\'' if c.get(i + 1) == Some(&c[i]) => {
                out.push(if c[i] == '`' { '“' } else { '”' });
                i += 2;
            }
            l => {
                out.push(l);
                i += 1;
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Only the letters and digits, small and without accents, to compare titles and make keys.
pub fn fold(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match (accent(c), LETTERS.iter().find(|(l, ..)| *l == c)) {
            (Some((_, letter)), _) => out.push(letter.to_ascii_lowercase()),
            (_, Some((.., plain))) => out += &plain.to_lowercase(),
            _ if c.is_alphanumeric() => out.extend(c.to_lowercase()),
            _ => {}
        }
    }
    out
}

/// Words that stay small in titles with capitals.
const LINKS: &[&str] = &["with", "from", "into", "over", "under", "between", "using", "through", "without", "towards", "toward", "that", "than", "within"];

/// A title as BibTeX. Many styles make titles small, so braces keep the capitals of names and short forms.
pub fn title(text: &str, tex: bool) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let capital = |w: &str| w.chars().find(|c| c.is_alphanumeric()).is_some_and(char::is_uppercase);
    // In "Attention Is All You Need" capitals say nothing; in "A test of Bayesian methods" they do.
    let long = words.iter().skip(1).filter(|w| w.chars().count() > 3 && !LINKS.contains(w));
    let (mut small, mut big) = (0, 0);
    for w in long {
        match w.chars().filter(|c| c.is_uppercase()).count() {
            0 => small += 1,
            1 if capital(w) => big += 1,
            _ => {}
        }
    }
    let sentence = small > 0 && small * 2 >= big;
    if !text.chars().any(char::is_lowercase) {
        return encode(&words.join(" "), tex);
    }
    let mut out: Vec<String> = vec![];
    let mut first = true;
    let mut i = 0;
    while i < words.len() {
        // A formula with spaces is one word.
        let mut end = i + 1;
        while tex && words[i..end].iter().map(|w| w.matches('$').count()).sum::<usize>() % 2 == 1 && end < words.len() {
            end += 1;
        }
        let word = words[i..end].join(" ");
        i = end;
        if word.contains('$') && tex {
            let encoded = encode(&word, tex);
            out.push(if word.chars().any(char::is_uppercase) { format!("{{{encoded}}}") } else { encoded });
        } else {
            let parts = word.split('-').enumerate().map(|(n, part)| {
                let mut core = part.trim_matches(|c: char| !c.is_alphanumeric() && c != END && c != '\\' && c != '{' && c != '}');
                if core.contains(['\\', '{', '}']) {
                    core = part;
                }
                let later = core.chars().skip(1).any(char::is_uppercase);
                let alone = core.chars().count() == 1 && core != "A" && capital(core);
                let name = sentence && capital(core) && !(first && n == 0);
                if core.is_empty() || !(later || alone && !(first && n == 0) || name) {
                    return encode(part, tex);
                }
                let at = part.find(core).unwrap_or(0);
                format!("{}{{{}}}{}", encode(&part[..at], tex), encode(core, tex), encode(&part[at + core.len()..], tex))
            });
            out.push(parts.collect::<Vec<_>>().join("-"));
        }
        // Styles keep the capital after a colon by themselves.
        first = word.ends_with([':', '?', '!', '.']);
    }
    out.join(" ")
}

// ---------- Names and keys ----------

/// The names in an author field, without those that are only "others".
pub fn names(field: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0i32;
    for word in field.split_whitespace() {
        if word.eq_ignore_ascii_case("and") && depth == 0 {
            out.push(String::new());
            continue;
        }
        depth += word.matches('{').count() as i32 - word.matches('}').count() as i32;
        let name = out.last_mut().unwrap();
        if !name.is_empty() {
            name.push(' ');
        }
        *name += word;
    }
    out.retain(|n| !n.is_empty() && n != "others");
    out
}

/// The family name, in plain text: of "van Gogh, V.", "Vincent van Gogh" or "{A Group}".
pub fn family(name: &str) -> String {
    if name.starts_with('{') && name.ends_with('}') && !name[1..name.len() - 1].contains(['{', '}']) {
        return decode(name);
    }
    if let Some((family, _)) = name.split_once(',') {
        return decode(family);
    }
    let name = decode(name);
    let words: Vec<&str> = name.split(' ').collect();
    let small = |w: &&str| w.starts_with(char::is_lowercase);
    let from = words.iter().position(small).filter(|i| *i > 0).unwrap_or(words.len() - 1);
    words[from..].join(" ")
}

/// Words that say nothing about a paper.
const SMALL: &[&str] = &[
    "a", "an", "the", "on", "in", "of", "for", "and", "or", "to", "with", "from", "by", "at", "is", "are", "what", "how", "why", "when", "do",
    "does", "can", "towards", "toward", "via", "using", "der", "die", "das", "ein", "eine", "le", "la", "les", "un", "une",
];

/// author2020word, with a letter behind it if that key is taken.
pub fn key(entry: &Entry, taken: impl Fn(&str) -> bool) -> String {
    let ascii = |s: &str| fold(s).chars().filter(char::is_ascii_alphanumeric).collect::<String>();
    let people = if entry.get("author").is_empty() { entry.get("editor") } else { entry.get("author") };
    let author = names(people).first().map(|n| ascii(&family(n))).filter(|a| !a.is_empty()).unwrap_or_else(|| "anon".into());
    let title = decode(entry.get("title"));
    let words: Vec<String> = title.split(|c: char| c.is_whitespace() || c == '-' || c == ':').map(ascii).filter(|w| !w.is_empty()).collect();
    let word = words.iter().find(|w| !SMALL.contains(&w.as_str()) && !w.starts_with(|c: char| c.is_ascii_digit())).or(words.first());
    let base = format!("{author}{}{}", ascii(entry.get("year")), word.map_or("", String::as_str));
    let letters = (b'a'..=b'z').map(|c| format!("{base}{}", c as char));
    let more = (2..).map(|n| format!("{base}-{n}"));
    std::iter::once(base.clone()).chain(letters).chain(more).find(|k| !taken(k)).unwrap_or(base)
}

// ---------- Files ----------

/// The entries of a .bib file. What can't be read is skipped.
pub fn parse(text: &str) -> Vec<Entry> {
    let mut out = vec![];
    let mut strings: HashMap<String, String> = HashMap::new();
    let mut p = Reader { text, at: 0 };
    while let Some(i) = text[p.at..].find('@') {
        p.at += i + 1;
        let start = p.at;
        let kind = p.word(|c| c.is_ascii_alphabetic()).to_ascii_lowercase();
        p.space();
        if kind.is_empty() || kind == "comment" || !(p.take('{') || p.take('(')) {
            continue;
        }
        if kind == "preamble" {
            continue; // the next @ goes on from here
        }
        if kind == "string" {
            if let Some((name, value)) = p.field(&strings) {
                strings.insert(name, value);
            }
            continue;
        }
        p.space();
        let key = p.word(|c| !c.is_whitespace() && !",{}()=\"".contains(c)).to_owned();
        p.space();
        let mut entry = Entry { kind, key, fields: vec![] };
        while p.take(',') {
            p.space();
            if p.peek().is_none_or(|c| c == '}' || c == ')') {
                break;
            }
            let Some(field) = p.field(&strings) else { break };
            entry.fields.push(field);
            p.space();
        }
        if !entry.key.is_empty() {
            out.push(entry);
        } else {
            p.at = start;
        }
    }
    out
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn take(&mut self, c: char) -> bool {
        let is = self.peek() == Some(c);
        if is {
            self.at += c.len_utf8();
        }
        is
    }

    fn word(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let rest = &self.text[self.at..];
        let word = &rest[..rest.find(|c| !f(c)).unwrap_or(rest.len())];
        self.at += word.len();
        word
    }

    fn space(&mut self) {
        self.word(char::is_whitespace);
    }

    /// name = {value} # "more" # name
    fn field(&mut self, strings: &HashMap<String, String>) -> Option<(String, String)> {
        self.space();
        let name = self.word(|c| !c.is_whitespace() && !",{}()=\"#@".contains(c)).to_ascii_lowercase();
        self.space();
        if name.is_empty() || !self.take('=') {
            return None;
        }
        let mut value = String::new();
        loop {
            self.space();
            match self.peek()? {
                open @ ('{' | '"') => {
                    self.at += 1;
                    let rest = &self.text[self.at..];
                    let (mut depth, mut end, mut before) = (0, None, ' ');
                    for (i, c) in rest.char_indices() {
                        match c {
                            '"' if open == '"' && depth == 0 && before != '\\' => end = Some(i),
                            '}' if open == '{' && depth == 0 => end = Some(i),
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        before = c;
                        if end.is_some() {
                            break;
                        }
                    }
                    value += &rest[..end?];
                    self.at += end? + 1;
                }
                _ => {
                    let word = self.word(|c| !c.is_whitespace() && !",{}()=\"#".contains(c));
                    if word.is_empty() {
                        return None;
                    }
                    value += strings.get(&word.to_ascii_lowercase()).map_or(word, String::as_str);
                }
            }
            self.space();
            if !self.take('#') {
                return Some((name, value.split_whitespace().collect::<Vec<_>>().join(" ")));
            }
        }
    }
}

pub fn write(entry: &Entry) -> String {
    let width = entry.fields.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    // A brace too many would end the entry, and take the ones after it along. BibTeX counts \{, too.
    let whole = |v: &str| {
        let depths = v.chars().scan(0, |d, c| { *d += (c == '{') as i32 - (c == '}') as i32; Some(*d) });
        depths.clone().all(|d| d >= 0) && depths.last().unwrap_or(0) == 0
    };
    let value = |v: &str| if whole(v) { v.to_owned() } else { v.replace("\\{", "").replace("\\}", "").replace(['{', '}'], "") };
    let fields: String = entry.fields.iter().map(|(n, v)| format!("  {n:width$} = {{{}}},\n", value(v))).collect();
    format!("@{}{{{},\n{fields}}}\n", entry.kind, entry.key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_go_both_ways() {
        for (accent, with, without) in ACCENTS {
            assert_eq!(with.chars().count(), without.chars().count(), "{accent}");
            assert_eq!(decode(&encode(with, false)), *with);
        }
        let all = "Müller Łukasz Ødegård Çelik Dvořák Erdős ß æ Đorđe İ ñ — “q” … 100% & a_b #1 $5";
        assert_eq!(encode("Müller & Dvořák: 5% a_b", false), "M{\\\"{u}}ller \\& Dvo{\\v{r}}{\\'{a}}k: 5\\% a\\_b");
        assert_eq!(decode(&encode(all, false)), all);
        assert_eq!(decode(r#"G{\"o}del \"Odon Erd\H{o}s Caf\'{e} na\"{\i}ve {\ss} \o x \emph{it} $x_1$"#), "Gödel Ödon Erdős Café naïve ß øx it $x_1$");
        assert_eq!(encode("日本 Привет", false), "日本 Привет");
        assert_eq!(encode("a{b}\\c", false), "ab\\textbackslash{}c");
        assert_eq!(encode("$\\ell_1$ & \\'e 5% \\& x_y", true), "$\\ell_1$ \\& \\'e 5\\% \\& x\\_y");
        assert_eq!(encode(&format!("H{SUB}2{END}O"), false), "H$_{2}$O");
    }

    #[test]
    fn titles_keep_their_capitals() {
        for (from, to) in [
            ("Attention Is All You Need", "Attention Is All You Need"),
            ("BERT: Pre-training of Deep Bidirectional Transformers", "{BERT}: Pre-training of Deep Bidirectional Transformers"),
            ("A test of Bayesian methods in Europe", "A test of {Bayesian} methods in {Europe}"),
            ("On non-Euclidean geometry and mRNA (DNA) by McDonald", "On non-{Euclidean} geometry and {mRNA} ({DNA}) by {McDonald}"),
            ("DEEP LEARNING", "DEEP LEARNING"),
            ("Vitamin C and the common cold", "Vitamin {C} and the common cold"),
            ("Über die Größe", "{\\\"{U}}ber die Gr{\\\"{o}}{\\ss}e"),
        ] {
            assert_eq!(title(from, false), to);
        }
        assert_eq!(title("The $L^2$ norm of $a + B$ maps", true), "The {$L^2$} norm of {$a + B$} maps");
        assert_eq!(title("Schr\\\"odinger operators", true), "Schr\\\"odinger operators");
    }

    #[test]
    fn keys_are_short_and_free() {
        let e = |author: &str, year: &str, title: &str| Entry { kind: "article".into(), key: String::new(), fields: vec![
            ("author".into(), author.into()), ("year".into(), year.into()), ("title".into(), title.into())] };
        let free = |e: &Entry| key(e, |_| false);
        assert_eq!(free(&e("Vaswani, Ashish and Shazeer, Noam", "2017", "Attention Is All You Need")), "vaswani2017attention");
        assert_eq!(free(&e("Laurens van der Maaten and Geoffrey Hinton", "2008", "Visualizing Data using t-SNE")), "vandermaaten2008visualizing");
        assert_eq!(free(&e("M{\\\"u}ller-Stra{\\ss}e, J.", "", "On the {DNA}")), "mullerstrassedna");
        assert_eq!(free(&e("{World Health Organization}", "2020", "A 3-step plan")), "worldhealthorganization2020step");
        assert_eq!(free(&e("", "2020", "")), "anon2020");
        assert_eq!(free(&e("王, 伟", "2020", "日本")), "anon2020");
        let taken = ["smith2020word", "smith2020worda"];
        assert_eq!(key(&e("Smith, A.", "2020", "Word"), |k| taken.contains(&k)), "smith2020wordb");
    }

    #[test]
    fn reads_real_files() {
        let text = "% a comment with name@example.org\n@string{jml = \"J. of \" # {ML}}\n@preamble{\"\\newcommand{\\x}{y}\"}\n@comment{@article{no, title={x}}}\n\
            @Article{ one ,\n  Title = {The {DNA} of\n    {M}{\\\"u}ller}, year=2020, journal = jml # \" (JML)\", note = \"say \"\"\n}\n\
            @book(two, title = \"A {\"}quoted{\"} one\", month = jan)\n@misc{three}\n@article{broken, title = {never closed\n@article{after, year = 1999}";
        let all = parse(text);
        let keys: Vec<_> = all.iter().map(|e| e.key.as_str()).collect();
        assert!(keys.starts_with(&["no", "one", "two", "three"]), "{keys:?}");
        assert_eq!((all[1].kind.as_str(), all[1].get("title"), all[1].get("journal")), ("article", "The {DNA} of {M}{\\\"u}ller", "J. of ML (JML)"));
        assert_eq!((all[2].get("title"), all[2].get("month")), ("A {\"}quoted{\"} one", "jan"));
        for odd in ["", "@", "@article", "@article{", "@article{x,", "@article{x, a", "@article{x, a=", "@article{x, a={é", "@article{é, a=\"}\"}", "@{}", "@string{", "\u{feff}@misc{k,}"] {
            parse(odd);
        }
        let e = parse("@misc{k, title={T}, author = {A and B},}").remove(0);
        assert_eq!(write(&e), "@misc{k,\n  title  = {T},\n  author = {A and B},\n}\n");
        assert_eq!(parse(&write(&e)), [e]);
    }

    #[test]
    fn finds_family_names() {
        assert_eq!(names("Smith, A and {Barnes and Noble} and others"), ["Smith, A", "{Barnes and Noble}"]);
        for (name, is) in [("van Gogh, V.", "van Gogh"), ("Vincent van Gogh", "van Gogh"), ("{A Group}", "A Group"), ("Plato", "Plato"), ("Jo M{\\\"u}ller", "Müller")] {
            assert_eq!(family(name), is);
        }
    }
}
