//! What fontconfig says about fonts, read from the font files themselves, for Windows, which has
//! no fontconfig: https://learn.microsoft.com/typography/opentype/spec/

use super::fonts::Font;
use crate::os;
use std::{
    env,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// The fonts of Windows, and those that the user added. Without those in colour, or with several
/// forms in one file, which can't go into a PDF.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn installed() -> Vec<Font> {
    let base = |variable: &str, folder: &str| env::var_os(variable).map(|b| PathBuf::from(b).join(folder)).filter(|p| p.is_absolute());
    let dirs = [base("SystemRoot", "Fonts"), base("LOCALAPPDATA", "Microsoft/Windows/Fonts")];
    let files = dirs.into_iter().flatten().filter_map(|d| fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path());
    let mut all: Vec<Font> = files.flat_map(|f| read(&f)).collect();
    all.sort_by(|a, b| (&a.file, a.index).cmp(&(&b.file, b.index)));
    all
}

/// The fonts in a file: several in a .ttc, and none in a file that isn't a font or can't be used.
pub fn read(path: &Path) -> Vec<Font> {
    let kind = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(kind.as_str(), "ttf" | "otf" | "ttc" | "otc") {
        return vec![];
    }
    let Ok(mut file) = File::open(path) else { return vec![] };
    let Some(head) = part(&mut file, 0, 12) else { return vec![] };
    let starts: Vec<u64> = if head.starts_with(b"ttcf") {
        let count = u32_at(&head, 8).unwrap_or(0).min(64);
        let list = part(&mut file, 12, count as usize * 4).unwrap_or_default();
        (0..count as usize).filter_map(|i| Some(u32_at(&list, i * 4)?.into())).collect()
    } else {
        vec![0]
    };
    starts.into_iter().enumerate().filter_map(|(i, start)| one(&mut file, start, os::path_text(path), i as u32)).collect()
}

fn one(file: &mut File, start: u64, name: String, index: u32) -> Option<Font> {
    let head = part(file, start, 12)?;
    let count = u16_at(&head, 4)? as usize;
    let list = part(file, start + 12, count * 16)?;
    let all: Vec<_> = list.chunks_exact(16).filter_map(|t| Some((<[u8; 4]>::try_from(&t[..4]).ok()?, u32_at(t, 8)?, u32_at(t, 12)?))).collect();
    if all.iter().any(|(tag, ..)| [b"COLR", b"CBDT", b"sbix", b"fvar"].contains(&tag)) {
        return None;
    }
    let mut table = |tag: &[u8; 4]| {
        let (_, at, size) = all.iter().find(|t| t.0 == *tag)?;
        // No table that is read here is anywhere near this big.
        part(file, (*at).into(), (*size).min(8 << 20) as usize)
    };
    let (names, map) = (table(b"name")?, table(b"cmap")?);
    let style = table(b"OS/2").unwrap_or_default();
    Some(Font {
        file: name,
        index,
        family: family(&names)?,
        ranges: ranges(&map)?,
        regular: u16_at(&style, 4) == Some(400) && u16_at(&style, 62).is_some_and(|s| s & 1 == 0),
    })
}

fn part(file: &mut File, at: u64, size: usize) -> Option<Vec<u8>> {
    let mut out = vec![];
    file.seek(SeekFrom::Start(at)).ok()?;
    file.take(size as u64).read_to_end(&mut out).ok()?;
    (out.len() == size).then_some(out)
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The family, without the "Light" or "Condensed" of this one if it says so, and in English if it has that name.
fn family(names: &[u8]) -> Option<String> {
    let text = u16_at(names, 4)? as usize;
    let all = names.get(6..)?.chunks_exact(12).take(u16_at(names, 2)? as usize).filter_map(|r| {
        // Names for Windows are in UTF-16. 1 is the family and 16 the wider one, and 0x409 is English.
        let of = |i: usize| u16_at(r, i * 2);
        let kind = of(3)?;
        if of(0)? != 3 || ![1, 16].contains(&kind) {
            return None;
        }
        let bytes = names.get(text + of(5)? as usize..)?.get(..of(4)? as usize)?;
        let units: Vec<u16> = bytes.chunks_exact(2).map(|u| u16::from_be_bytes([u[0], u[1]])).collect();
        Some(((kind, of(2)? == 0x409), String::from_utf16_lossy(&units)))
    });
    all.max_by_key(|(rank, _)| *rank).map(|(_, name)| name)
}

/// The characters that have a picture, from first to last.
fn ranges(map: &[u8]) -> Option<Vec<(u32, u32)>> {
    let tables: Vec<(u16, &[u8])> = map.get(4..)?.chunks_exact(8).take(u16_at(map, 2)? as usize).filter_map(|r| {
        let unicode = matches!((u16_at(r, 0)?, u16_at(r, 2)?), (0, _) | (3, 1 | 10));
        let table = map.get(u32_at(r, 4)? as usize..)?;
        unicode.then_some((u16_at(table, 0)?, table))
    }).collect();
    let of = |format| tables.iter().find(|t| t.0 == format).map(|t| t.1);
    let mut out: Vec<(u32, u32)> = vec![];
    let mut add = |from: u32, to: u32| match out.last_mut() {
        Some(last) if last.1 + 1 == from => last.1 = to,
        _ => out.push((from, to)),
    };
    if let Some(t) = of(12) {
        for g in t.get(16..)?.chunks_exact(12).take(u32_at(t, 12)? as usize) {
            let (from, to) = (u32_at(g, 0)?, u32_at(g, 4)?.min(0x10ffff));
            // Picture 0 is the one for a character that is missing.
            let from = if u32_at(g, 8)? == 0 { from + 1 } else { from };
            if from <= to {
                add(from, to);
            }
        }
    } else if let Some(t) = of(4) {
        let size = u16_at(t, 6)? as usize;
        for s in (0..size).step_by(2) {
            let (last, first) = (u16_at(t, 14 + s)?, u16_at(t, 16 + size + s)?);
            let (delta, offset) = (u16_at(t, 16 + 2 * size + s)?, u16_at(t, 16 + 3 * size + s)?);
            for c in first..=last {
                let picture = if offset == 0 {
                    c.wrapping_add(delta)
                } else {
                    // Counted from the place of the offset itself.
                    match u16_at(t, 16 + 3 * size + s + offset as usize + 2 * (c - first) as usize) {
                        None | Some(0) => 0,
                        Some(p) => p.wrapping_add(delta),
                    }
                };
                if picture != 0 && c != 0xffff {
                    add(c.into(), c.into());
                }
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn finds_the_fonts_of_windows() {
        let all = installed();
        let arial = all.iter().find(|f| f.family == "Arial" && f.regular).unwrap();
        assert!(arial.has('a') && arial.has('Ж') && !arial.has('日') && arial.file.ends_with("/arial.ttf"), "{}", arial.file);
        assert!(all.iter().any(|f| f.has('─')));
    }

    /// Some of the fonts that are installed here, as fontconfig reads them.
    #[cfg(unix)]
    #[test]
    fn reads_what_fontconfig_reads() {
        use std::collections::BTreeMap;
        let Ok(out) = os::command("fc-list").args(["-f", super::super::fonts::FORMAT]).output() else { return };
        let mut files: BTreeMap<String, Vec<Font>> = BTreeMap::new();
        for f in String::from_utf8_lossy(&out.stdout).lines().filter_map(Font::parse).filter(|f| f.index < 0x10000) {
            files.entry(f.file.clone()).or_default().push(f);
        }
        // Ranges that touch are one. Control characters count for some versions and not for others.
        let joined = |f: &Font| {
            let mut out: Vec<(u32, u32)> = vec![];
            for (from, to) in f.ranges.iter().filter(|r| r.1 > 0x20).map(|r| (r.0.max(0x21), r.1)) {
                match out.last_mut() {
                    Some(last) if last.1 + 1 >= from => last.1 = last.1.max(to),
                    _ => out.push((from, to)),
                }
            }
            out
        };
        let (mut tried, mut wrong) = (0, vec![]);
        for (file, theirs) in files.iter().step_by(files.len() / 60 + 1) {
            for ours in read(Path::new(file)) {
                let Some(theirs) = theirs.iter().find(|f| f.index == ours.index) else { continue };
                tried += 1;
                if ours.family != theirs.family || joined(&ours) != joined(theirs) {
                    wrong.push(format!("{file} {}: {} and {}", ours.index, ours.family, theirs.family));
                }
            }
        }
        println!("{tried} fonts, {} read otherwise: {wrong:#?}", wrong.len());
        // fontconfig corrects a few fonts that are wrong themselves.
        assert!(wrong.len() * 10 <= tried, "{} of {tried}:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn broken_files_are_no_fonts() {
        let dir = env::temp_dir().join(format!("dewim-fonts-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.ttf");
        for data in [&b""[..], b"\0\x01\0\0", b"ttcf\0\x01\0\0\xff\xff\xff\xff", &[0xff; 400], b"\0\x01\0\0\0\x01\0\0\0\0\0\0cmap\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff"] {
            fs::write(&file, data).unwrap();
            assert!(read(&file).is_empty());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
