//! Suggestions for a misspelled word: everything the dictionary allows that is
//! close to it, ordered by how likely the mistake is.

use super::dictionary::{capitalise, capitals, Capitals, Dictionary, MAX_WORD};
use std::{borrow::Cow, collections::HashMap, time::{Duration, Instant}};

const MAX: usize = 6;
/// Big dictionaries with many endings take longer; what was found by then has to do.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 60_000 } else { 400 });

/// Dictionaries don't say how common a word is, so of two equally close words the
/// one from this list comes first.
const COMMON_ENGLISH: &str = " a able about above according across act actually add after again against age ago agree all allow almost \
alone along already also although always am among amount an and another answer any anyone anything appear are area around article as ask at \
available away back bad base basically be became because become been before began begin behind being believe below best better between big body book \
both bring build business but by call came can cannot carry case cause center certain chance change character check choose city class clear \
close code colleague come common company complete consider contain continue control could country course create current data day days decide define \
definitely describe design detail develop did didn't difference different difficult do does doesn't doing don't done down during each early \
easy either else end enough especially even ever every everyone everything example experience explain fact fall family far feel few field \
figure file final finally find first follow following for form found four free friend friends from full function further general get give \
given go goes going good got government great group grow had half hand happen happened hard has have he head hear held help her here high him himself \
his history hold home hope hour house how however human i i'm idea if important in include including increase information interest into is \
isn't issue it it's its itself just keep kind knew know knowledge known language large last late later lead learn least leave left less let \
level life light like line list little live local long look lot made main make many matter may maybe me mean means measure meet member might \
mind model moment money month more most move much must my name national nature near necessary need never new next night no nor not note \
nothing now number occur occurred of off offer often old on once one only open or order other our out over own page paper part particular \
people per perhaps person place plan point possible power present probably problem process produce program provide public put question quite \
rather read real really reason receive received recommend remember report research result results return right room run said same save saw say \
says school second section see seem seen sentence separate set several shall she should show side similar simple since small so some someone \
something sometimes soon sort special start state still stop story strong student study such support sure system table take talk teach tell \
text than thank that that's the their them themselves then there therefore these they thing things think third this those though thought \
three through time to today together told tomorrow too took true truth try turn two type under understand united until up upon us use used \
useful user using usually value very view want was way we week weird well went were what when where whether which while white who whole \
whose why will wish with within without word words work world would write writing written wrong year years yes yesterday yet you young your ";

/// How far a typed word is from the one that was meant, by what people get wrong.
struct Distance<'a> {
    d: &'a Dictionary,
    typed: Vec<char>,
    /// `swap` of each typed letter for each ASCII one, as this is asked millions of times.
    swaps: Vec<[f32; 128]>,
}

/// The letter without its accent, for the Latin alphabet.
fn plain(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è'..='ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' | 'į' | 'ı' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'ś' | 'š' | 'ş' => 's',
        'ź' | 'ż' | 'ž' => 'z',
        'ł' => 'l',
        'ř' => 'r',
        'ť' => 't',
        'ď' => 'd',
        'ğ' => 'g',
        c => c,
    }
}

fn vowel(c: char) -> bool {
    "aeiouy".contains(plain(c))
}

impl<'a> Distance<'a> {
    fn new(d: &'a Dictionary, typed: Vec<char>) -> Self {
        let mut new = Distance { d, typed, swaps: Vec::new() };
        new.swaps = new.typed.iter().map(|&t| std::array::from_fn(|m| new.swap(t, m as u8 as char))).collect();
        new
    }

    /// The cost of having typed `a` for `b`.
    fn swap(&self, a: char, b: char) -> f32 {
        if a == b {
            0.0
        } else if plain(a) == plain(b) || self.d.related.iter().any(|r| r.contains(&a) && r.contains(&b)) {
            0.3
        } else if vowel(a) && vowel(b) {
            0.7
        } else if self.d.keyboard.iter().any(|r| r.windows(2).any(|w| w == [a, b] || w == [b, a])) {
            0.8
        } else {
            1.0
        }
    }

    /// Fills `row` with the costs from each beginning of the typed word to `meant`.
    /// Gives up with false once all are above `limit`, as they only grow.
    fn rows(&self, meant: &[char], limit: f32, row: &mut Vec<f32>, rows: &mut [Vec<f32>; 2]) -> bool {
        let t = &self.typed;
        // Letters typed that don't belong: a doubled one is a smaller slip than another.
        let extra = |i: usize| if i > 0 && t[i] == t[i - 1] { 0.5 } else { 0.95 };
        // The first letter is rarely wrong.
        let first = |i: usize| if i == 0 { 0.5 } else { 0.0 };
        let [before, older] = rows;
        row.clear();
        row.push(0.0);
        for i in 0..t.len() {
            row.push(row[i] + extra(i) + first(i));
        }
        for (j, &m) in meant.iter().enumerate() {
            std::mem::swap(older, before);
            std::mem::swap(before, row);
            let missing = match m {
                '\'' => 0.4,
                '-' => 0.6,
                // Only words that all go together well are split.
                ' ' => 1.6,
                _ if j > 0 && meant[j - 1] == m => if vowel(m) { 0.55 } else { 0.5 },
                _ => 0.85,
            } + first(j);
            row.clear();
            row.push(before[0] + missing);
            for i in 0..t.len() {
                let swapped = before[i] + if m.is_ascii() { self.swaps[i][m as usize] } else { self.swap(t[i], m) } + if t[i] == m { 0.0 } else { first(i.min(j)) };
                let mut cost = swapped.min(before[i + 1] + missing).min(row[i] + extra(i));
                if i > 0 && j > 0 && t[i] == meant[j - 1] && t[i - 1] == m && t[i] != m {
                    cost = cost.min(older[i - 1] + 0.6);
                }
                row.push(cost);
            }
            // The row before counts too, as a swap of two letters goes on from there.
            if row.iter().chain(before.iter()).all(|&cost| cost > limit) {
                return false;
            }
        }
        true
    }
}

struct Search<'a> {
    distance: Distance<'a>,
    limit: f32,
    english: bool,
    found: HashMap<String, f32>,
    /// Of the last word that `cost` looked at: whether any beginning came close, and the costs.
    near: bool,
    row: Vec<f32>,
    rows: [Vec<f32>; 2],
    chars: Vec<char>,
}

impl Search<'_> {
    fn cost(&mut self, word: &str) -> f32 {
        self.chars.clear();
        self.chars.extend(word.chars().flat_map(char::to_lowercase));
        self.near = self.distance.rows(&self.chars, self.limit, &mut self.row, &mut self.rows);
        if self.near { self.row[self.distance.typed.len()] } else { f32::MAX }
    }

    /// Keep a right word that is close enough; `cost` caps what the letters say.
    fn add(&mut self, word: &str, cost: f32) {
        let mut cost = self.cost(word).min(cost);
        if cost > self.limit || self.distance.d.hidden(word) {
            return;
        }
        if self.english && word.split(' ').all(|w| COMMON_ENGLISH.contains(&format!(" {} ", w.to_lowercase()))) {
            cost -= 0.35;
        }
        if word != "I" && !word.starts_with("I'") && word.chars().any(char::is_uppercase) {
            cost += 0.4; // names
        }
        let old = self.found.entry(word.to_owned()).or_insert(cost);
        *old = old.min(cost);
    }
}

fn mask(word: impl Iterator<Item = char>) -> u32 {
    word.fold(0, |m, c| m | 1 << (c as u32 % 32))
}

/// `own`: the user's words, which count as right too.
pub fn suggest<'a>(d: &Dictionary, typed: &str, english: bool, own: impl Iterator<Item = &'a str>) -> Vec<String> {
    let until = Instant::now() + PATIENCE;
    let word = d.normal(typed);
    let base = word.to_lowercase();
    let chars: Vec<char> = base.chars().collect();
    let n = chars.len();
    if n == 0 || n > MAX_WORD / 2 {
        return Vec::new();
    }
    let limit = match n {
        1..=3 => 1.3,
        4..=5 => 1.7,
        6..=9 => 2.1,
        _ => 2.7,
    };
    let mut s = Search {
        distance: Distance::new(d, chars.clone()), limit, english,
        found: HashMap::new(), near: false, row: Vec::new(), rows: Default::default(), chars: Vec::new(),
    };
    // Words that only lack their capitals ("london"), or have too many ("HEllo").
    let try_word = |s: &mut Search, text: &str, cost: f32| {
        if d.good(text, 6) {
            return s.add(text, cost);
        }
        for form in [capitalise(text), text.to_uppercase()] {
            if d.good(&form, 6) {
                return s.add(&form, cost);
            }
        }
    };
    if base != word || capitals(&word) == Capitals::None {
        try_word(&mut s, &base, 0.0);
    }

    // Common mistakes, as the dictionary lists them.
    for (from, to) in &d.mistakes {
        let (start, end) = (from.starts_with('^'), from.ends_with('$'));
        let from = from.trim_matches(['^', '$']);
        for (i, _) in base.match_indices(from) {
            if (start && i > 0) || (end && i + from.len() < base.len()) {
                continue;
            }
            let fixed = format!("{}{to}{}", &base[..i], &base[i + from.len()..]);
            if fixed.split(' ').all(|w| d.good(w, 6)) && !fixed.starts_with(' ') && !fixed.ends_with(' ') {
                s.add(&fixed, 0.75);
            } else if !fixed.contains(' ') {
                try_word(&mut s, &fixed, 0.75);
            }
        }
    }

    // One slip, which also finds words made of several others.
    let mut letters: Vec<char> = d.letters.iter().copied().filter(|c| c.is_lowercase() || *c == '\'').take(60).collect();
    if letters.is_empty() {
        letters = ('a'..='z').collect();
    }
    let mut form = String::new();
    let mut try_letters = |s: &mut Search, parts: [&[char]; 4], cost: f32| {
        form.clear();
        form.extend(parts.into_iter().flatten());
        try_word(s, &form, cost);
    };
    for i in 0..=n {
        let (left, right) = chars.split_at(i);
        if i < n {
            try_letters(&mut s, [left, &right[1..], &[], &[]], f32::MAX);
        }
        if i + 1 < n {
            try_letters(&mut s, [left, &[right[1], right[0]], &right[2..], &[]], f32::MAX);
        }
        // One letter in the wrong place: "tounge".
        for to in i + 2..n {
            try_letters(&mut s, [left, &chars[i + 1..=to], &chars[i..=i], &chars[to + 1..]], 1.0);
            try_letters(&mut s, [left, &chars[to..=to], &chars[i..to], &chars[to + 1..]], 1.0);
        }
        for &c in &letters {
            try_letters(&mut s, [left, &[c], right, &[]], f32::MAX);
            if i < n && right[0] != c {
                try_letters(&mut s, [left, &[c], &right[1..], &[]], f32::MAX);
            }
        }
        if Instant::now() > until {
            break;
        }
    }
    // A space that is missing.
    for (i, _) in base.char_indices().skip(1) {
        let (l, r) = base.split_at(i);
        let whole = |w: &str| w.chars().count() > 1 || matches!(w, "a" | "i");
        if whole(l) && whole(r) && d.good(l, 6) && d.good(r, 6) {
            s.add(&format!("{l} {r}"), f32::MAX);
        }
    }

    // Several slips: look at every word of the dictionary that could be meant.
    let letters_typed = mask(chars.iter().copied());
    let longest = |a: &super::dictionary::Affixes| a.list.iter().map(|a| a.add.chars().count()).max().unwrap_or(0);
    let affixes = longest(&d.suffixes) + longest(&d.prefixes);
    let near = |len: usize| len.abs_diff(n) as f32 * 0.4 <= limit;
    let slips = limit.ceil() as u32;
    for (i, (word, flags, alone)) in d.roots().enumerate() {
        if i % 1024 == 0 && Instant::now() > until {
            break;
        }
        let len = word.chars().count();
        // Cheap tests first: most words are far off.
        if len > n + 4 || len + affixes + 4 < n || (mask(word.chars().flat_map(char::to_lowercase)) & !letters_typed).count_ones() > slips {
            continue;
        }
        let prefixed = d.prefixes.of(flags).filter(|a| word.starts_with(a.strip.as_str()) && a.fits(word, false));
        let stems = std::iter::once(None).chain(prefixed.map(Some));
        for prefix in stems {
            let stem = prefix.map_or(Cow::Borrowed(word), |a| Cow::Owned(format!("{}{}", a.add, &word[a.strip.len()..])));
            let cost = s.cost(&stem);
            // An ending can only help a word that is close to a beginning of what was typed.
            let promising = s.near && s.row.iter().any(|&cost| cost <= limit);
            if cost <= limit && (prefix.is_none() && alone || d.good(&stem, 8)) {
                s.add(&stem, f32::MAX);
            }
            if !promising {
                continue;
            }
            let len = stem.chars().count();
            for a in d.suffixes.of(flags) {
                if near((len + a.add.chars().count()).saturating_sub(a.strip.chars().count())) && word.len() > a.strip.len() && word.ends_with(a.strip.as_str()) && a.fits(word, true) {
                    let form = format!("{}{}", &stem[..stem.len() - a.strip.len()], a.add);
                    if s.cost(&form) <= limit && d.good(&form, 8) {
                        s.add(&form, f32::MAX);
                    }
                }
            }
        }
    }
    for word in own {
        s.add(word, f32::MAX);
    }

    let mut found: Vec<(String, f32)> = s.found.into_iter().filter(|(w, _)| *w != word).collect();
    found.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let best = found.first().map_or(0.0, |f| f.1);
    let mut out: Vec<String> = Vec::new();
    for (form, _) in found.iter().take_while(|(_, cost)| *cost <= best + 1.2) {
        let form = match capitals(&word) {
            Capitals::First => capitalise(form),
            Capitals::All if n > 1 => form.to_uppercase(),
            _ => form.clone(),
        };
        let form = d.shown(&form);
        let form = if typed.contains('’') { form.replace('\'', "’") } else { form };
        if form != typed && !out.contains(&form) {
            out.push(form);
        }
        if out.len() == MAX {
            break;
        }
    }
    out
}
