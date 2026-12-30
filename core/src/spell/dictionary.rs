//! Hunspell dictionaries: reads a .aff/.dic pair and decides whether a word is
//! right. See hunspell(5) for what the rules mean. Left out, as few dictionaries
//! use them: COMPLEXPREFIXES, CHECKCOMPOUNDPATTERN, CHECKCOMPOUNDREP and CHECKSHARPS.

use std::{borrow::Cow, collections::{HashMap, HashSet}};

/// A word's or a rule's mark. 0 stands for "this dictionary has none".
type Flag = u32;

/// Longer words are never checked, so that no input can keep us busy.
pub const MAX_WORD: usize = 100;

pub struct Affix {
    flag: Flag,
    /// Whether it goes together with an affix at the other end.
    cross: bool,
    pub strip: String,
    pub add: String,
    /// What the word it is added to must begin (prefix) or end (suffix) with.
    cond: Vec<Letters>,
    /// Marks of the resulting form, such as another affix it may take.
    then: Vec<Flag>,
}

/// One place of a condition: any of these letters, or any but these.
struct Letters {
    not: bool,
    of: Vec<char>,
}

#[derive(Default)]
pub struct Affixes {
    pub list: Vec<Affix>,
    by_text: HashMap<String, Vec<u32>>,
    by_flag: HashMap<Flag, Vec<u32>>,
    longest: usize,
}

impl Affixes {
    fn index(&mut self) {
        for (i, a) in self.list.iter().enumerate() {
            self.by_text.entry(a.add.clone()).or_default().push(i as u32);
            self.by_flag.entry(a.flag).or_default().push(i as u32);
            self.longest = self.longest.max(a.add.len());
        }
    }
    /// Those whose text stands at the start of `word`, or at its end.
    fn at<'a>(&'a self, word: &'a str, end: bool) -> impl Iterator<Item = &'a Affix> {
        (0..=self.longest.min(word.len()))
            .filter_map(move |n| if end { word.get(word.len() - n..) } else { word.get(..n) })
            .filter_map(|text| self.by_text.get(text))
            .flatten()
            .map(|&i| &self.list[i as usize])
    }
    pub fn of<'a>(&'a self, flags: &'a [Flag]) -> impl Iterator<Item = &'a Affix> {
        flags.iter().filter_map(|f| self.by_flag.get(f)).flatten().map(|&i| &self.list[i as usize])
    }
}

impl Affix {
    pub fn fits(&self, root: &str, end: bool) -> bool {
        let ok = |(l, c): (&Letters, char)| l.of.contains(&c) != l.not;
        let n = self.cond.len();
        let mut met = 0;
        let mut count = |pair| {
            met += 1;
            ok(pair)
        };
        let all = if end { self.cond.iter().rev().zip(root.chars().rev()).all(&mut count) } else { self.cond.iter().zip(root.chars()).all(&mut count) };
        all && met == n
    }
}

/// Where in a compound a part stands.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Alone,
    First,
    Middle,
    Last,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Verdict {
    Wrong,
    /// Listed as wrong, so no other rule may allow it.
    Forbidden,
    Right,
    /// Right, but only with these capitals.
    AsWritten,
}

/// Marks with a meaning of their own.
#[derive(Default)]
struct Special {
    forbidden: Flag,
    no_suggest: Flag,
    need_affix: Flag,
    keep_case: Flag,
    circumfix: Flag,
    only_in_compound: Flag,
    compound: Flag,
    first: Flag,
    middle: Flag,
    last: Flag,
    permit: Flag,
    forbid: Flag,
}

struct Entry {
    start: u32,
    len: u16,
    flags: u32,
}

#[derive(Default)]
pub struct Dictionary {
    /// All words behind each other: much smaller than a string for each.
    text: String,
    entries: Vec<Entry>,
    /// Hash table of entry number + 1; 0 is a free place.
    table: Vec<u32>,
    /// The different sets of marks, which many words share.
    flags: Vec<Vec<Flag>>,
    pub prefixes: Affixes,
    pub suffixes: Affixes,
    /// Whether suffixes can follow suffixes.
    twofold: bool,
    special: Special,
    full_strip: bool,
    breaks: Vec<String>,
    ignore: Vec<char>,
    input: Vec<(String, String)>,
    output: Vec<(String, String)>,
    compound_min: usize,
    compound_max: usize,
    no_double: bool,
    no_triple: bool,
    no_capital: bool,
    compound_rules: Vec<Vec<(Flag, char)>>,
    /// For suggestions: letters by how common they are, common mistakes, related
    /// letters and the rows of the keyboard.
    pub letters: Vec<char>,
    pub mistakes: Vec<(String, String)>,
    pub related: Vec<Vec<char>>,
    pub keyboard: Vec<Vec<char>>,
}

#[derive(Default, PartialEq)]
enum FlagKind {
    #[default]
    Char,
    Long,
    Number,
}

fn hash(word: &str) -> usize {
    word.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3)) as usize
}

/// The upper part of an 8-bit character set; None for UTF-8.
fn char_set(name: &str) -> Result<Option<Vec<char>>, String> {
    let plain: String = name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let upper = match plain.trim_start_matches("microsoft").trim_start_matches("windows") {
        "" | "utf8" => return Ok(None),
        "iso88591" => return Ok(Some((0xa0..=0xffu8).map(char::from).collect())),
        "iso88592" => "\u{a0}Ą˘Ł¤ĽŚ§¨ŠŞŤŹ\u{ad}ŽŻ°ą˛ł´ľśˇ¸šşťź˝žżŔÁÂĂÄĹĆÇČÉĘËĚÍÎĎĐŃŇÓÔŐÖ×ŘŮÚŰÜÝŢßŕáâăäĺćçčéęëěíîďđńňóôőö÷řůúűüýţ˙",
        "iso88595" => "\u{a0}ЁЂЃЄЅІЇЈЉЊЋЌ\u{ad}ЎЏАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя№ёђѓєѕіїјљњћќ§ўџ",
        "iso88597" => "\u{a0}‘’£€₯¦§¨©ͺ«¬\u{ad}�―°±²³΄΅Ά·ΈΉΊ»Ό½ΎΏΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡ�ΣΤΥΦΧΨΩΪΫάέήίΰαβγδεζηθικλμνξοπρςστυφχψωϊϋόύώ�",
        "iso88599" => "\u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯°±²³´µ¶·¸¹º»¼½¾¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏĞÑÒÓÔÕÖ×ØÙÚÛÜİŞßàáâãäåæçèéêëìíîïğñòóôõö÷øùúûüışÿ",
        "iso885913" => "\u{a0}”¢£¤„¦§Ø©Ŗ«¬\u{ad}®Æ°±²³“µ¶·ø¹ŗ»¼½¾æĄĮĀĆÄÅĘĒČÉŹĖĢĶĪĻŠŃŅÓŌÕÖ×ŲŁŚŪÜŻŽßąįāćäåęēčéźėģķīļšńņóōõö÷ųłśūüżž’",
        "iso885915" => "\u{a0}¡¢£€¥Š§š©ª«¬\u{ad}®¯°±²³Žµ¶·ž¹º»ŒœŸ¿ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõö÷øùúûüýþÿ",
        "koi8r" => "─│┌┐└┘├┤┬┴┼▀▄█▌▐░▒▓⌠■∙√≈≤≥\u{a0}⌡°²·÷═║╒ё╓╔╕╖╗╘╙╚╛╜╝╞╟╠╡Ё╢╣╤╥╦╧╨╩╪╫╬©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ",
        "koi8u" => "─│┌┐└┘├┤┬┴┼▀▄█▌▐░▒▓⌠■∙√≈≤≥\u{a0}⌡°²·÷═║╒ёє╔ії╗╘╙╚╛ґ╝╞╟╠╡ЁЄ╣ІЇ╦╧╨╩╪Ґ╬©юабцдефгхийклмнопярстужвьызшэщчъЮАБЦДЕФГХИЙКЛМНОПЯРСТУЖВЬЫЗШЭЩЧЪ",
        "cp1251" => "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏђ‘’“”•–—�™љ›њќћџ\u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї°±Ііґµ¶·ё№є»јЅѕїАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюя",
        _ => return Err(format!("it is written in {name}, which Dewim can't read")),
    };
    Ok(Some(upper.chars().collect()))
}

fn decode<'a>(bytes: &'a [u8], set: &Option<Vec<char>>) -> Cow<'a, str> {
    match set {
        Some(upper) if !bytes.is_ascii() => {
            let first = 256 - upper.len();
            Cow::Owned(bytes.iter().map(|&b| match b as usize {
                b if b >= first => upper[b - first],
                b if b < 128 => b as u8 as char,
                _ => '\u{fffd}',
            }).collect())
        }
        _ => String::from_utf8_lossy(bytes),
    }
}

/// Cut at the first "/" that no "\" stands before: the word, and its marks if it has any.
fn split_flags(s: &str) -> (Cow<'_, str>, Option<&str>) {
    let mut from = s.chars().next().map_or(0, char::len_utf8); // a leading "/" is part of the word
    while let Some(i) = s.get(from..).and_then(|r| r.find('/')).map(|i| i + from) {
        if s.as_bytes()[i - 1] != b'\\' {
            return (unescape(&s[..i]), Some(&s[i + 1..]));
        }
        from = i + 1;
    }
    (unescape(s), None)
}

fn unescape(s: &str) -> Cow<'_, str> {
    if s.contains("\\/") { Cow::Owned(s.replace("\\/", "/")) } else { Cow::Borrowed(s) }
}

/// "0" stands for nothing.
fn text(s: &str) -> String {
    if s == "0" { String::new() } else { s.to_owned() }
}

fn condition(s: &str) -> Vec<Letters> {
    let mut out = Vec::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '.' => Letters { not: true, of: vec![] },
            '[' => {
                let mut of: Vec<char> = chars.by_ref().take_while(|&c| c != ']').collect();
                let not = of.first() == Some(&'^');
                if not {
                    of.remove(0);
                }
                Letters { not, of }
            }
            c => Letters { not: false, of: vec![c] },
        });
    }
    out
}

/// Replace every "from" of the table, the longest first.
fn convert<'a>(word: &'a str, table: &[(String, String)]) -> Cow<'a, str> {
    if !table.iter().any(|(from, _)| word.contains(from.as_str())) {
        return Cow::Borrowed(word);
    }
    let mut out = String::new();
    let mut rest = word;
    while let Some(c) = rest.chars().next() {
        match table.iter().filter(|(from, _)| rest.starts_with(from.as_str())).max_by_key(|(from, _)| from.len()) {
            Some((from, to)) => {
                out.push_str(to);
                rest = &rest[from.len()..];
            }
            None => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    Cow::Owned(out)
}

#[derive(PartialEq)]
pub enum Capitals {
    None,
    First,
    All,
    Mixed,
}

pub fn capitals(word: &str) -> Capitals {
    let letters = || word.chars().filter(|c| c.is_alphabetic());
    // Letters of scripts without capitals count as neither.
    let upper = letters().filter(|c| c.is_uppercase()).count();
    let lower = letters().any(|c| c.is_lowercase());
    match upper {
        0 => Capitals::None,
        1 if word.chars().next().is_some_and(char::is_uppercase) => Capitals::First,
        _ if !lower => Capitals::All,
        _ => Capitals::Mixed,
    }
}

pub fn capitalise(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

impl Dictionary {
    pub fn parse(aff: &[u8], dic: &[u8]) -> Result<Dictionary, String> {
        let aff = aff.strip_prefix(b"\xef\xbb\xbf").unwrap_or(aff);
        let dic = dic.strip_prefix(b"\xef\xbb\xbf").unwrap_or(dic);
        let named = aff.split(|&b| b == b'\n').find_map(|l| l.strip_prefix(b"SET"));
        let set = char_set(String::from_utf8_lossy(named.unwrap_or_default()).trim())?;
        let mut d = Dictionary { compound_min: 3, compound_max: usize::MAX, ..Default::default() };
        let mut reader = Flags::default();
        d.read_affixes(&decode(aff, &set), &mut reader);
        d.read_words(dic, &set, &reader);
        if d.entries.is_empty() {
            return Err("it has no words".into());
        }
        Ok(d)
    }

    fn read_affixes(&mut self, aff: &str, reader: &mut Flags) {
        // Affix rules come as a heading with their number, and then the rules.
        let mut left: HashMap<(bool, Flag), (usize, bool)> = HashMap::new();
        let mut has_breaks = false;
        // Marks can only be read once FLAG and AF are known, and those come first.
        for line in aff.lines() {
            let mut f = line.split_whitespace();
            let (Some(key), Some(value)) = (f.next(), f.next()) else {
                match line.trim() {
                    "FULLSTRIP" => self.full_strip = true,
                    "CHECKCOMPOUNDDUP" => self.no_double = true,
                    "CHECKCOMPOUNDTRIPLE" => self.no_triple = true,
                    "CHECKCOMPOUNDCASE" => self.no_capital = true,
                    _ => {}
                }
                continue;
            };
            let second = f.next();
            let pair = || second.map(|to| (value.to_owned(), to.to_owned()));
            let flag = |reader: &Flags| reader.read_plain(value).first().copied().unwrap_or(0);
            let s = &mut self.special;
            match key {
                "FLAG" => reader.kind = match value {
                    "long" => FlagKind::Long,
                    "num" => FlagKind::Number,
                    _ => FlagKind::Char,
                },
                "AF" => {
                    // The first one only says how many follow.
                    if reader.counted {
                        let set = reader.read_plain(value);
                        reader.sets.push(set);
                    }
                    reader.counted = true;
                }
                "TRY" => self.letters = value.chars().collect(),
                "KEY" => self.keyboard = value.split('|').map(|r| r.chars().collect()).collect(),
                "MAP" => {
                    // Several letters in brackets count as one; only single ones are used here.
                    if value.parse::<usize>().is_err() && !value.contains('(') {
                        self.related.push(value.chars().collect());
                    }
                }
                "REP" => self.mistakes.extend(pair().map(|(from, to)| (from, to.replace('_', " ")))),
                "ICONV" => self.input.extend(pair()),
                "OCONV" => self.output.extend(pair()),
                "IGNORE" => self.ignore = value.chars().collect(),
                "BREAK" => {
                    has_breaks = true;
                    if value.parse::<usize>().is_err() {
                        self.breaks.push(value.to_owned());
                    }
                }
                "NOSUGGEST" => s.no_suggest = flag(reader),
                "FORBIDDENWORD" => s.forbidden = flag(reader),
                "NEEDAFFIX" | "PSEUDOROOT" => s.need_affix = flag(reader),
                "KEEPCASE" => s.keep_case = flag(reader),
                "CIRCUMFIX" => s.circumfix = flag(reader),
                "ONLYINCOMPOUND" => s.only_in_compound = flag(reader),
                "COMPOUNDFLAG" => s.compound = flag(reader),
                "COMPOUNDBEGIN" => s.first = flag(reader),
                "COMPOUNDMIDDLE" => s.middle = flag(reader),
                "COMPOUNDEND" | "COMPOUNDLAST" => s.last = flag(reader),
                "COMPOUNDPERMITFLAG" => s.permit = flag(reader),
                "COMPOUNDFORBIDFLAG" => s.forbid = flag(reader),
                "COMPOUNDMIN" => self.compound_min = value.parse().unwrap_or(3).max(1),
                "COMPOUNDWORDMAX" => self.compound_max = value.parse().unwrap_or(usize::MAX),
                "COMPOUNDRULE" if value.parse::<usize>().is_err() => self.compound_rules.push(reader.rule(value)),
                "PFX" | "SFX" => {
                    let (Some(strip), Some(add)) = (second, f.next()) else { continue };
                    let flag = flag(reader);
                    let state = left.entry((key == "PFX", flag)).or_default();
                    if state.0 == 0 {
                        if let ("Y" | "N", Ok(n)) = (strip, add.parse()) {
                            *state = (n, strip == "Y");
                            continue;
                        }
                    }
                    state.0 = state.0.saturating_sub(1);
                    let (add, then) = split_flags(add);
                    let then = then.map(|t| reader.read(t)).unwrap_or_default();
                    let affix = Affix { flag, cross: state.1, strip: text(strip), add: text(&add), cond: condition(f.next().unwrap_or(".")), then };
                    if key == "PFX" { self.prefixes.list.push(affix) } else { self.suffixes.list.push(affix) }
                }
                _ => {}
            }
        }
        if !has_breaks {
            self.breaks = ["-", "^-", "-$"].map(String::from).into();
        }
        for table in [&mut self.input, &mut self.output, &mut self.mistakes] {
            table.retain(|(from, _)| !from.trim_matches(['^', '$']).is_empty());
        }
        self.breaks.retain(|b| !b.trim_matches(['^', '$']).is_empty());
        if self.keyboard.is_empty() {
            self.keyboard = ["qwertyuiop", "asdfghjkl", "zxcvbnm"].map(|r| r.chars().collect()).into();
        }
        self.prefixes.index();
        self.suffixes.index();
        self.twofold = self.suffixes.list.iter().any(|a| self.suffixes.of(&a.then).next().is_some());
    }

    fn read_words(&mut self, dic: &[u8], set: &Option<Vec<char>>, reader: &Flags) {
        let mut known: HashMap<String, u32> = HashMap::new();
        self.flags.push(Vec::new());
        self.text.reserve(dic.len());
        for (i, line) in dic.split(|&b| b == b'\n').enumerate() {
            // What a tab, or a space and "po:", starts describes the word.
            let line = line.split(|&b| b == b'\t' || b == b'\r').next().unwrap_or_default();
            let line = decode(line, set);
            let end = line.match_indices(' ').find(|(i, _)| matches!(line.as_bytes().get(i + 1..i + 4), Some([a, b, b':']) if a.is_ascii_lowercase() && b.is_ascii_lowercase()));
            let line = line[..end.map_or(line.len(), |(i, _)| i)].trim();
            // The first line is the number of words.
            if line.is_empty() || (i == 0 && line.bytes().all(|b| b.is_ascii_digit())) {
                continue;
            }
            let (word, marks) = split_flags(line);
            let word = self.without_ignored(&word);
            if word.is_empty() || word.len() > u16::MAX as usize {
                continue;
            }
            let flags = match marks.map(str::trim) {
                None | Some("") => 0,
                Some(marks) => *known.entry(marks.to_owned()).or_insert_with(|| {
                    self.flags.push(reader.read(marks));
                    self.flags.len() as u32 - 1
                }),
            };
            self.entries.push(Entry { start: self.text.len() as u32, len: word.len() as u16, flags });
            self.text.push_str(&word);
        }
        self.text.shrink_to_fit();
        self.entries.shrink_to_fit();
        let size = (self.entries.len() * 3 / 2 + 1).next_power_of_two(); // never full, as a search ends at a free place
        self.table = vec![0; size];
        for i in 0..self.entries.len() {
            let mut at = hash(self.word(&self.entries[i])) & (size - 1);
            while self.table[at] != 0 {
                at = (at + 1) & (size - 1);
            }
            self.table[at] = i as u32 + 1;
        }
    }

    fn word(&self, e: &Entry) -> &str {
        &self.text[e.start as usize..e.start as usize + e.len as usize]
    }

    /// The marks of each entry for this word; most words have none or one.
    fn lookup<'a>(&'a self, word: &'a str) -> impl Iterator<Item = &'a [Flag]> {
        let mask = self.table.len() - 1;
        let mut at = hash(word) & mask;
        std::iter::from_fn(move || {
            let i = self.table[at];
            at = (at + 1) & mask;
            (i != 0).then(|| &self.entries[i as usize - 1])
        })
        .filter(move |e| self.word(e) == word)
        .map(|e| self.flags[e.flags as usize].as_slice())
    }

    /// Words worth suggesting forms of, with their marks and whether they stand alone.
    pub fn roots(&self) -> impl Iterator<Item = (&str, &[Flag], bool)> {
        let s = &self.special;
        self.entries.iter().map(|e| (self.word(e), self.flags[e.flags as usize].as_slice())).filter_map(|(w, f)| {
            let hidden = has(f, s.forbidden) || has(f, s.no_suggest) || has(f, s.only_in_compound);
            (!hidden).then_some((w, f, !has(f, s.need_affix)))
        })
    }

    /// Whether the dictionary asks not to suggest this word, such as swear words.
    pub fn hidden(&self, word: &str) -> bool {
        let lower = word.to_lowercase();
        [word, lower.as_str()].iter().any(|w| self.lookup(w).any(|f| has(f, self.special.no_suggest)))
    }

    fn without_ignored<'a>(&self, word: &'a str) -> Cow<'a, str> {
        if self.ignore.is_empty() { Cow::Borrowed(word) } else { Cow::Owned(word.replace(self.ignore.as_slice(), "")) }
    }

    /// A word from a text as the dictionary writes it.
    pub fn normal(&self, word: &str) -> String {
        let word = convert(word, &self.input);
        self.without_ignored(&word).replace('’', "'")
    }

    /// A word of the dictionary as it should look in a text.
    pub fn shown(&self, word: &str) -> String {
        convert(word, &self.output).into_owned()
    }

    pub fn check(&self, word: &str) -> bool {
        let word = self.normal(word);
        word.len() > MAX_WORD * 4 || !word.chars().any(char::is_alphabetic) || self.good(&word, 0)
    }

    /// `word` as `normal` returns it.
    pub fn good(&self, word: &str, depth: usize) -> bool {
        match self.cased(word) {
            Verdict::Right | Verdict::AsWritten => return true,
            Verdict::Forbidden => return false,
            Verdict::Wrong => {}
        }
        // "well-known" is right when both parts are.
        depth < 8 && self.breaks.iter().any(|b| {
            if let Some(b) = b.strip_prefix('^') {
                word.strip_prefix(b).is_some_and(|rest| !rest.is_empty() && self.good(rest, depth + 1))
            } else if let Some(b) = b.strip_suffix('$') {
                word.strip_suffix(b).is_some_and(|rest| !rest.is_empty() && self.good(rest, depth + 1))
            } else {
                word.split_once(b.as_str()).is_some_and(|(l, r)| !l.is_empty() && !r.is_empty() && self.good(l, depth + 1) && self.good(r, depth + 1))
            }
        })
    }

    /// Words may start with a capital or be all capitals, but not lose theirs.
    pub fn cased(&self, word: &str) -> Verdict {
        let exact = self.exact(word);
        let shape = capitals(word);
        if exact != Verdict::Wrong || matches!(shape, Capitals::None | Capitals::Mixed) {
            return exact;
        }
        let lower = word.to_lowercase();
        let other = if shape == Capitals::All { self.exact(&capitalise(&lower)) } else { Verdict::Wrong };
        match if other == Verdict::Wrong { self.exact(&lower) } else { other } {
            Verdict::AsWritten => Verdict::Wrong,
            v => v,
        }
    }

    fn right(&self, flags: &[Flag]) -> Verdict {
        if has(flags, self.special.keep_case) { Verdict::AsWritten } else { Verdict::Right }
    }

    fn exact(&self, word: &str) -> Verdict {
        let s = &self.special;
        if self.lookup(word).any(|f| has(f, s.forbidden)) {
            return Verdict::Forbidden;
        }
        if let Some(f) = self.lookup(word).find(|f| !has(f, s.need_affix) && !has(f, s.only_in_compound)) {
            return self.right(f);
        }
        match self.affixed(word, Place::Alone) {
            Verdict::Wrong if self.compound(word) => Verdict::Right,
            v => v,
        }
    }

    /// Take affixes off until a word of the dictionary is left that allows them.
    fn affixed(&self, word: &str, place: Place) -> Verdict {
        let mut found = Verdict::Wrong;
        // True once the answer is known.
        let mut root = |root: &str, p: Option<&Affix>, s: Option<&Affix>, outer: Option<&Affix>| {
            for flags in self.lookup(root) {
                if self.allows(flags, p, s, outer, place) {
                    found = if has(flags, self.special.forbidden) { Verdict::Forbidden } else { self.right(flags) };
                    return true;
                }
            }
            false
        };
        let strip = |word: &str, a: &Affix, end: bool| -> Option<String> {
            if word.len() == a.add.len() && !self.full_strip {
                return None;
            }
            let root = if end { format!("{}{}", &word[..word.len() - a.add.len()], a.strip) } else { format!("{}{}", a.strip, &word[a.add.len()..]) };
            (!root.is_empty() && a.fits(&root, end)).then_some(root)
        };
        let mut without_suffix = |word: &str, p: Option<&Affix>| {
            for outer in self.suffixes.at(word, true) {
                let Some(stem) = strip(word, outer, true) else { continue };
                if root(&stem, p, Some(outer), None) {
                    return true;
                }
                if !self.twofold {
                    continue;
                }
                for inner in self.suffixes.at(&stem, true).filter(|inner| inner.then.contains(&outer.flag)) {
                    if strip(&stem, inner, true).is_some_and(|r| root(&r, p, Some(inner), Some(outer))) {
                        return true;
                    }
                }
            }
            p.is_some() && root(word, p, None, None)
        };
        if !without_suffix(word, None) {
            for p in self.prefixes.at(word, false) {
                if strip(word, p, false).is_some_and(|rest| without_suffix(&rest, Some(p))) {
                    break;
                }
            }
        }
        found
    }

    /// Whether a word with these marks takes these affixes: a prefix, a suffix and one behind that.
    fn allows(&self, root: &[Flag], p: Option<&Affix>, s: Option<&Affix>, outer: Option<&Affix>, place: Place) -> bool {
        let sp = &self.special;
        let carries = |a: Option<&Affix>, f: Flag| a.is_some_and(|a| has(&a.then, f));
        let any = |f: Flag| carries(p, f) || carries(s, f) || carries(outer, f);
        if let Some(p) = p {
            if !has(root, p.flag) && !(s.is_some_and(|s| has(root, s.flag)) && (carries(s, p.flag) || carries(outer, p.flag))) {
                return false;
            }
            if s.is_some() && !(p.cross && s.is_some_and(|s| s.cross) && outer.is_none_or(|o| o.cross)) {
                return false;
            }
        }
        if s.is_some_and(|s| !has(root, s.flag) && !carries(p, s.flag)) {
            return false;
        }
        // An affix may itself need another one, or one at the other end.
        if [p, s, outer].into_iter().flatten().all(|a| has(&a.then, sp.need_affix)) || carries(p, sp.circumfix) != (carries(s, sp.circumfix) || carries(outer, sp.circumfix)) {
            return false;
        }
        if place == Place::Alone {
            return !has(root, sp.only_in_compound) && !any(sp.only_in_compound);
        }
        // Inside a compound, affixes only stand at its ends, unless they say otherwise.
        let last = outer.or(s);
        let inside = |a: Option<&Affix>, edge: Place| a.is_some() && place != edge && !carries(a, sp.permit);
        !any(sp.forbid) && !inside(p, Place::First) && !inside(last, Place::Last) && (self.joins(root, place) || [p, s, outer].into_iter().flatten().any(|a| self.joins(&a.then, place)))
    }

    /// Whether these marks allow being part of a compound at this place.
    fn joins(&self, flags: &[Flag], place: Place) -> bool {
        let s = &self.special;
        has(flags, s.compound) || has(flags, match place {
            Place::First => s.first,
            Place::Middle => s.middle,
            _ => s.last,
        })
    }

    fn compound(&self, word: &str) -> bool {
        let s = &self.special;
        if self.compound_rules.is_empty() && [s.compound, s.first, s.last] == [0; 3] {
            return false;
        }
        let length = word.chars().count();
        if length > MAX_WORD || length < 2 * self.compound_min {
            return false;
        }
        [s.compound, s.first, s.last] != [0; 3] && self.parts(word, 0, 0, 1, &mut HashSet::new())
            || self.compound_rules.iter().any(|rule| self.by_rule(word, 0, rule, 0, &mut HashSet::new()))
    }

    /// Whether the rest of a compound, from `at`, is made of parts; the part before it starts at `from`.
    /// `seen` holds the places that were tried already, as trying them again would take for ever.
    fn parts(&self, word: &str, from: usize, at: usize, count: usize, seen: &mut HashSet<(usize, usize)>) -> bool {
        if !seen.insert((from, at)) {
            return false;
        }
        let (before, rest) = (&word[from..at], &word[at..]);
        let is_part = |part: &str, place: Place| {
            let s = &self.special;
            let direct = self.lookup(part).any(|f| !has(f, s.need_affix) && !has(f, s.forbidden) && self.joins(f, place));
            let joint_ok = || {
                let (Some(a), Some(b)) = (before.chars().next_back(), part.chars().next()) else { return true };
                let mut end = before.chars().rev();
                let triple = (end.next(), end.next()) == (Some(b), Some(b)) || a == b && part.chars().nth(1) == Some(b);
                !(self.no_double && before == part || self.no_triple && triple || self.no_capital && (a.is_uppercase() || b.is_uppercase()))
            };
            joint_ok() && (direct || matches!(self.affixed(part, place), Verdict::Right | Verdict::AsWritten))
        };
        if at > 0 && rest.chars().count() >= self.compound_min && is_part(rest, Place::Last) {
            return true;
        }
        if count < self.compound_max {
            let place = if at == 0 { Place::First } else { Place::Middle };
            for (n, _) in rest.char_indices().skip(self.compound_min) {
                if is_part(&rest[..n], place) && self.parts(word, at, at + n, count + 1, seen) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether the word, from `at`, is made of words whose marks follow a rule such as "n*1t", from its place `i`.
    fn by_rule(&self, word: &str, at: usize, rule: &[(Flag, char)], i: usize, seen: &mut HashSet<(usize, usize)>) -> bool {
        let Some(&(flag, times)) = rule.get(i) else { return at == word.len() };
        if !seen.insert((at, i)) {
            return false;
        }
        if times != ' ' && self.by_rule(word, at, rule, i + 1, seen) {
            return true;
        }
        let next = if times == '*' { i } else { i + 1 };
        let ends = word[at..].char_indices().map(|(n, _)| at + n).chain([word.len()]).skip(self.compound_min);
        // One word by itself is no compound.
        ends.filter(|&end| at > 0 || end < word.len())
            .any(|end| self.lookup(&word[at..end]).any(|f| has(f, flag)) && self.by_rule(word, end, rule, next, seen))
    }
}

fn has(flags: &[Flag], flag: Flag) -> bool {
    flag != 0 && flags.contains(&flag)
}

/// Reads marks the way the dictionary writes them.
#[derive(Default)]
struct Flags {
    kind: FlagKind,
    /// "AF" gives sets of marks a number.
    sets: Vec<Vec<Flag>>,
    counted: bool,
}

impl Flags {
    fn read(&self, s: &str) -> Vec<Flag> {
        match s.parse::<usize>() {
            Ok(n) if !self.sets.is_empty() => n.checked_sub(1).and_then(|n| self.sets.get(n)).cloned().unwrap_or_default(),
            _ => self.read_plain(s),
        }
    }

    fn read_plain(&self, s: &str) -> Vec<Flag> {
        match self.kind {
            FlagKind::Char => s.chars().map(|c| c as Flag).collect(),
            FlagKind::Long => {
                let chars: Vec<char> = s.chars().collect();
                chars.chunks_exact(2).map(|c| (c[0] as Flag) << 16 | c[1] as Flag).collect()
            }
            FlagKind::Number => s.split(',').filter_map(|n| n.trim().parse().ok()).collect(),
        }
    }

    /// "(aa)(bb)*" or "a*b?": marks, each with " ", "*" or "?" for how often.
    fn rule(&self, s: &str) -> Vec<(Flag, char)> {
        let mut out: Vec<(Flag, char)> = Vec::new();
        let mut rest = s;
        while let Some(c) = rest.chars().next() {
            let mut n = c.len_utf8();
            match c {
                '*' | '?' => {
                    if let Some(last) = out.last_mut() {
                        last.1 = c;
                    }
                }
                '(' => {
                    n = rest.find(')').unwrap_or(rest.len() - 1) + 1;
                    out.extend(self.read_plain(rest[1..n].trim_end_matches(')')).first().map(|&f| (f, ' ')));
                }
                c => out.push((c as Flag, ' ')),
            }
            rest = &rest[n..];
        }
        out
    }
}
