use super::{dictionary::*, *};

fn dict(aff: &str, words: &[&str]) -> Dictionary {
    Dictionary::parse(aff.as_bytes(), format!("{}\n{}\n", words.len(), words.join("\n")).as_bytes()).unwrap()
}

fn judge(d: &Dictionary, right: &str, wrong: &str) {
    let refused: Vec<_> = right.split_whitespace().filter(|w| !d.check(w)).collect();
    let allowed: Vec<_> = wrong.split_whitespace().filter(|w| d.check(w)).collect();
    assert!(refused.is_empty() && allowed.is_empty(), "refused {refused:?}, allowed {allowed:?}");
}

fn first(d: &Dictionary, word: &str) -> String {
    suggest::suggest(d, word, false, std::iter::empty()).into_iter().next().unwrap_or_default()
}

#[test]
fn affixes_follow_their_conditions_and_combine() {
    let d = dict(
        "SET UTF-8\nPFX A Y 1\nPFX A 0 re .\nPFX N N 1\nPFX N 0 non .\nSFX B Y 4\nSFX B 0 ed [^ey]\nSFX B 0 ed [aeiou]y\nSFX B y ied [^aeiou]y\nSFX B 0 d e\nSFX C N 1\nSFX C 0 ness .\n",
        &["work/AB", "try/B", "play/AB", "bake/B", "kind/NC", "y/B"],
    );
    judge(&d, "work rework worked reworked tried played baked kindness nonkind try",
        "trys tryed playied bakeed bakd rebake rekind nonkindness ied workedre re ed reed");
}

#[test]
fn suffixes_on_suffixes_and_affixes_that_need_others() {
    // As in hunspell's own examples: drink, drinkable, drinkables, but no drinks.
    let d = dict("SFX S Y 1\nSFX S 0 s .\nSFX Y Y 1\nSFX Y 0 able/S .\n", &["drink/Y"]);
    judge(&d, "drink drinkable drinkables", "drinks drinkable's drinkabless");
    // A stem that is no word by itself, and a suffix that needs a prefix.
    let d = dict("NEEDAFFIX X\nPFX P Y 1\nPFX P 0 un .\nSFX S Y 1\nSFX S 0 s/X .\nSFX T Y 1\nSFX T 0 t .\n", &["foo/PSX", "bar/PS", "baz/XT"]);
    judge(&d, "unfoo unfoos bar unbar unbars bazt", "foo foos bars baz");
    // Both ends together or none, like German "ge…t".
    let d = dict("CIRCUMFIX C\nPFX G Y 1\nPFX G 0 ge/C .\nSFX T Y 1\nSFX T 0 t/GC .\nSFX N Y 1\nSFX N 0 en .\n", &["mach/TN"]);
    judge(&d, "mach gemacht machen", "gemach macht gemachen");
}

#[test]
fn capitals() {
    let d = dict("KEEPCASE K\nFORBIDDENWORD !\nSFX S Y 1\nSFX S 0 s .\n", &["house/S", "London", "NATO", "iPod", "km/K", "Ijs/!", "foos/!", "foo/S"]);
    judge(&d, "house House HOUSE Houses HOUSES London LONDON NATO iPod km foo Foo", "hOuse london Nato nato IPod ipod Km KM foos Foos Ijs");
}

#[test]
fn same_word_with_different_marks() {
    let d = dict("SFX S Y 1\nSFX S 0 s .\nSFX D Y 1\nSFX D 0 ed .\n", &["work/S", "work/D"]);
    judge(&d, "work works worked", "workeds");
}

#[test]
fn compounds() {
    let d = dict("COMPOUNDFLAG A\nCOMPOUNDMIN 3\n", &["foot/A", "ball/A", "game/A", "ab/A", "red"]);
    judge(&d, "football footballgame Football", "footab redball ballred footbal");
    let d = dict(
        "COMPOUNDBEGIN B\nCOMPOUNDMIDDLE M\nCOMPOUNDEND E\nONLYINCOMPOUND O\nCOMPOUNDPERMITFLAG P\nCHECKCOMPOUNDDUP\nCHECKCOMPOUNDTRIPLE\nSFX S Y 1\nSFX S 0 s/POBM .\nSFX N Y 1\nSFX N 0 en .\n",
        &["arbeit/BSN", "amt/EN", "zeit/BME", "schiff/B", "fahrt/E"],
    );
    judge(&d, "arbeitsamt arbeitszeit arbeitszeitamt zeitamten", "schifffahrt arbeits amtarbeit arbeitenamt zeitzeit arbeitszeitzeitamt");
    let d = dict("COMPOUNDMIN 1\nONLYINCOMPOUND c\nCOMPOUNDRULE 2\nCOMPOUNDRULE n*1t\nCOMPOUNDRULE n*mp\n",
        &["0/nm", "1/n1", "2/nm", "0th/pt", "1st/p", "1th/tc", "2nd/p", "2th/tc"]);
    judge(&d, "10th 12th 21st 1st 102nd 20th 112th", "1th 2th 11st 12nd 21th");
}

#[test]
fn long_words_take_no_time() {
    let d = dict("COMPOUNDFLAG A\nCOMPOUNDMIN 1\nCHECKCOMPOUNDDUP\nCOMPOUNDRULE a*b*a*\n", &["a/Aa", "aa/Ab", "aaa/A", "aaaa/A"]);
    let start = std::time::Instant::now();
    d.check(&format!("{}b", "a".repeat(99)));
    d.check(&"a-".repeat(200));
    d.check(&"é".repeat(5000));
    suggest::suggest(&d, &"ab".repeat(400), false, std::iter::empty());
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

#[test]
fn marks_can_be_long_numbers_or_aliases() {
    let d = dict("FLAG long\nSFX Aa Y 1\nSFX Aa 0 s .\nSFX Ab Y 1\nSFX Ab 0 ed .\n", &["work/AaAb", "play/Ab"]);
    judge(&d, "works worked played", "plays");
    let d = dict("FLAG num\nAF 2\nAF 999,1\nAF 12\nSFX 999 Y 1\nSFX 999 0 s .\nSFX 12 Y 1\nSFX 12 0 ed .\nPFX 1 Y 1\nPFX 1 0 re .\n", &["work/1", "play/2"]);
    judge(&d, "works rework reworks played", "worked plays replay");
}

#[test]
fn other_character_sets_breaks_and_conversions() {
    let mut dic = b"3\r\nna\xefve\r\n\xc9cole/S\r\ncaf\xe9/S\tpo:noun\r\n".to_vec();
    let aff = b"SET ISO8859-1\r\nSFX S Y 1\r\nSFX S 0 s [^s]\r\n";
    judge(&Dictionary::parse(aff, &dic).unwrap(), "naïve Naïve École Écoles ÉCOLE café cafés café-", "naive école cafe");
    dic.extend(b"d\xb3ugi\n");
    judge(&Dictionary::parse(b"SET ISO8859-2\n", &dic).unwrap(), "długi", "dlugi");
    judge(&Dictionary::parse(b"SET KOI8-R\n", b"1\n\xcd\xc9\xd2\n").unwrap(), "мир Мир МИР", "мирь");
    assert!(Dictionary::parse(b"SET ISCII-DEVANAGARI\n", b"1\nx\n").is_err());
    assert!(Dictionary::parse(b"", b"0\n").is_err());

    let d = dict("ICONV 1\nICONV ĳ ij\nIGNORE \u{5b0}\n", &["ijs", "don't", "well", "known", "и\u{5b0}а", "a/b\\/c", "km\\/h"]);
    judge(&d, "ĳs don’t don't well-known -known known- иа и\u{5b0}а km/h", "well-knwon don’");
    judge(&dict("BREAK 0\n", &["well", "known"]), "well", "well-known");
}

#[test]
fn suggestions_are_likely_mistakes_first() {
    let d = dict("TRY esianrtolcdugmphbyfvkwz'\nNOSUGGEST !\nREP 2\nREP alot a_lot\nREP f ph\nMAP 1\nMAP eé\nSFX S Y 1\nSFX S 0 s .\n",
        &["receive/S", "the", "tech", "a", "lot", "phone/S", "don't", "don", "London", "café", "damn/!", "address", "well"]);
    for (typed, meant) in [("recieve", "receive"), ("Recieves", "Receives"), ("teh", "the"), ("alot", "a lot"), ("fone", "phone"), ("dont", "don't"),
        ("don’tt", "don’t"), ("london", "London"), ("cafe", "café"), ("adress", "address"), ("thewell", "the well"), ("wEll", "well")] {
        assert_eq!(first(&d, typed), meant, "{typed}");
    }
    assert!(!suggest::suggest(&d, "damm", false, std::iter::empty()).contains(&"damn".to_string()));
    assert_eq!(suggest::suggest(&d, "Kashsh", false, ["Kashish"].into_iter()), ["Kashish"]);
}

#[test]
fn finds_dictionaries_and_picks_one() {
    let dir = env::temp_dir().join(format!("dewim-spell-find-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    for f in ["de_DE.aff", "de_DE.dic", "en_US.aff", "en_US.dic", "en_GB.aff", "en_GB.dic", "hyph_en_US.dic", "fr_FR.aff"] {
        fs::write(dir.join(f), "").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("nowhere", dir.join("it_IT.dic")).unwrap();
    let found = languages(&[dir.join("missing"), dir.clone(), dir.clone()]);
    assert_eq!(found.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["de_DE", "en_GB", "en_US"]);
    for (system, id) in [("en_GB.UTF-8", "en_GB"), ("de_AT.UTF-8", "de_DE"), ("de_DE@euro", "de_DE"), ("en_IN", "en_US"), ("C", "en_US"), ("", "en_US"), ("ja_JP.UTF-8", "en_US")] {
        assert_eq!(preferred(&found, system).as_deref(), Some(id), "{system}");
    }
    assert_eq!(preferred(&[], "en_US"), None);
    assert!(handle("check", &obj! { "language" => "../../etc/passwd", "words" => vec!["a"] }).is_err());
    fs::remove_dir_all(&dir).unwrap();
}

#[cfg(windows)]
#[test]
fn says_where_dictionaries_go_on_windows() {
    let answer = handle("languages", &Json::Null).unwrap();
    let folder = os::path_text(&own_dictionaries().unwrap());
    assert!(answer.get("install").as_str().unwrap().contains(&folder) && folder.ends_with("/dictionaries") && Path::new(&folder).is_dir(), "{answer}");
    assert!(folders().contains(&PathBuf::from(&folder)));
    let language = windows_language().unwrap();
    assert!(language.len() >= 2 && !language.contains(['-', '\0']), "{language:?}");
    let german = ["de_AT_frami", "de_CH_frami", "de_DE_frami", "en_US"].map(|id| (id.to_owned(), PathBuf::new()));
    assert_eq!(preferred(&german, "de_DE").as_deref(), Some("de_DE_frami"));
    assert_eq!(preferred(&german, "de").as_deref(), Some("de_AT_frami"));
}

#[test]
fn own_words_are_kept_one_on_a_line() {
    let dir = env::temp_dir().join(format!("dewim-spell-own-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let file = dir.join("dewim/dictionary.txt");
    std::thread::scope(|s| {
        for w in ["Dewim", "tauri", "Dewim", "naïf"] {
            let file = &file;
            s.spawn(move || add(file, w).unwrap());
        }
    });
    let mut lines: Vec<_> = fs::read_to_string(&file).unwrap().lines().map(String::from).collect();
    lines.sort();
    assert_eq!(lines, ["Dewim", "naïf", "tauri"]);
    fs::write(&file, "Dewim\r\ntauri").unwrap(); // edited by hand, without a last line break
    add(&file, "o’clock").unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "Dewim\r\ntauri\no'clock\n");
    let words = read_own(&file).unwrap().lines().map(String::from).collect();
    for (w, ok) in [("Dewim", true), ("Dewim’s", true), ("DEWIM", false), ("dewim", false), ("tauri", true), ("Tauri", true), ("TAURI", true), ("taur", false)] {
        assert_eq!(is_own(&words, w), ok, "{w}");
    }
    assert!(add(&file, "two\nlines").is_err());
    fs::write(&file, b"\xff\xfe").unwrap();
    assert!(add(&file, "word").is_err());
    assert_eq!(fs::read(&file).unwrap(), b"\xff\xfe");
    fs::remove_dir_all(&dir).unwrap();
}

/// With the real dictionary, where it is installed.
#[test]
fn english() {
    let (Ok(aff), Ok(dic)) = (fs::read("/usr/share/hunspell/en_US.aff"), fs::read("/usr/share/hunspell/en_US.dic")) else {
        return println!("skipped: hunspell-en_us is not installed");
    };
    let d = Dictionary::parse(&aff, &dic).unwrap();
    judge(&d, "The quick brown foxes weren't jumping over the user's well-known fences don’t London London's PARIS happily unhappiness \
        reorganized 21st 112th tried dictionaries I I'm co-author",
        "teh recieve london i'm 21th 112st tryed dictionarys childs unhappyness thier wo'nt runing");
    let missed = |list: &[(&str, &str)]| -> Vec<String> {
        list.iter().filter_map(|(typed, meant)| {
            let found = suggest::suggest(&d, typed, true, std::iter::empty());
            assert!(found.iter().take(3).any(|f| f == meant), "{typed} for {meant}: {found:?}");
            (found[0] != *meant).then(|| format!("{typed} for {meant}: {found:?}"))
        }).collect()
    };
    let missed: Vec<String> = std::thread::scope(|s| {
        let threads: Vec<_> = COMMON_MISTAKES.chunks(COMMON_MISTAKES.len() / 4 + 1).map(|list| s.spawn(|| missed(list))).collect();
        threads.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    // Another version of the dictionary has other words, so a few may come second.
    assert!(missed.len() <= 5, "{}", missed.join("\n"));
}

const COMMON_MISTAKES: &[(&str, &str)] = &[
    ("teh", "the"), ("recieve", "receive"), ("Recieved", "Received"), ("definately", "definitely"), ("seperate", "separate"),
    ("seperately", "separately"), ("occured", "occurred"), ("occurence", "occurrence"), ("accomodate", "accommodate"), ("acommodate", "accommodate"),
    ("adress", "address"), ("agressive", "aggressive"), ("alot", "a lot"), ("apparant", "apparent"), ("arguement", "argument"), ("assasination", "assassination"),
    ("basicly", "basically"), ("becuase", "because"), ("begining", "beginning"), ("beleive", "believe"), ("buisness", "business"), ("calender", "calendar"),
    ("catagory", "category"), ("cemetary", "cemetery"), ("changable", "changeable"), ("cheif", "chief"), ("collegue", "colleague"), ("comming", "coming"),
    ("commitee", "committee"), ("completly", "completely"), ("concious", "conscious"), ("curiousity", "curiosity"), ("decieve", "deceive"),
    ("dissapear", "disappear"), ("dissapoint", "disappoint"), ("dont", "don't"), ("embarass", "embarrass"), ("enviroment", "environment"), ("existance", "existence"),
    ("Febuary", "February"), ("foriegn", "foreign"), ("fourty", "forty"), ("foward", "forward"), ("freind", "friend"), ("goverment", "government"),
    ("grammer", "grammar"), ("gaurd", "guard"), ("happend", "happened"), ("harrassment", "harassment"), ("heigth", "height"), ("hte", "the"), ("humourous", "humorous"),
    ("imediately", "immediately"), ("independant", "independent"), ("intresting", "interesting"), ("knowlege", "knowledge"), ("liason", "liaison"), ("libary", "library"),
    ("maintainance", "maintenance"), ("millenium", "millennium"), ("mispell", "misspell"), ("neccessary", "necessary"), ("necesary", "necessary"),
    ("noticable", "noticeable"), ("ocasion", "occasion"), ("occassion", "occasion"), ("paralel", "parallel"), ("peice", "piece"), ("persistant", "persistent"),
    ("posession", "possession"), ("prefered", "preferred"), ("privelege", "privilege"), ("priviledge", "privilege"), ("probaly", "probably"), ("pronounciation", "pronunciation"),
    ("publically", "publicly"), ("realy", "really"), ("reccomend", "recommend"), ("recomend", "recommend"), ("refered", "referred"), ("relevent", "relevant"),
    ("religous", "religious"), ("remeber", "remember"), ("resturant", "restaurant"), ("rythm", "rhythm"), ("sieze", "seize"), ("shoudl", "should"), ("similiar", "similar"),
    ("sincerly", "sincerely"), ("speach", "speech"), ("succesful", "successful"), ("succesfully", "successfully"), ("suprise", "surprise"), ("taht", "that"), ("thier", "their"),
    ("tommorow", "tomorrow"), ("tommorrow", "tomorrow"), ("tounge", "tongue"), ("truely", "truly"), ("untill", "until"), ("unforseen", "unforeseen"),
    ("usefull", "useful"), ("vaccum", "vacuum"), ("wich", "which"), ("wierd", "weird"), ("writting", "writing"), ("youre", "you're"), ("wasnt", "wasn't"),
    ("algoritm", "algorithm"), ("programm", "program"), ("lenght", "length"), ("wether", "whether"), ("adn", "and"), ("waht", "what"), ("im", "I'm"),
];
