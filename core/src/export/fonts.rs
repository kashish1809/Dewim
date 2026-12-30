//! Fonts for the characters that LaTeX's own fonts don't have. XeTeX can switch
//! the font by itself when a character of another class comes, also in code.

use super::Export;
use crate::{desktop_app, tool};
use std::{collections::BTreeSet, fmt::Write, path::Path, process::Command};

/// Scripts that run from right to left, or whose letters change with those beside them.
pub fn needs_shaping(c: char) -> bool {
    matches!(c as u32, 0x590..=0x109f | 0x1780..=0x18af | 0xa840..=0xabff | 0xfb1d..=0xfdff | 0xfe70..=0xfefe | 0x10800..=0x11fff | 0x1e800..=0x1efff)
}

/// Joiners and variation marks, which only change the characters beside them.
pub fn invisible(c: char) -> bool {
    matches!(c as u32, 0xad | 0x200b..=0x200f | 0x2060..=0x2064 | 0xfe00..=0xfe0f | 0xfeff | 0xe0000..=0xe01ef)
}

/// A font file, with the characters it has as fontconfig lists them: "20-7e a0-17f 2013".
struct Font {
    file: String,
    index: u32,
    family: String,
    ranges: Vec<(u32, u32)>,
}

impl Font {
    fn parse(line: &str) -> Option<Font> {
        let mut f = line.split('\t');
        let (file, index, family) = (f.next()?.to_owned(), f.next()?.parse().ok()?, f.next()?.to_owned());
        let ranges = f.next()?.split_whitespace().filter_map(|r| {
            let (from, to) = r.split_once('-').unwrap_or((r, r));
            Some((u32::from_str_radix(from, 16).ok()?, u32::from_str_radix(to, 16).ok()?))
        });
        Some(Font { ranges: ranges.collect(), file, index, family })
    }

    fn has(&self, c: char) -> bool {
        self.ranges.iter().any(|(from, to)| (*from..=*to).contains(&(c as u32)))
    }
}

const FORMAT: &str = "%{file}\t%{index}\t%{family[0]}\t%{charset}\n";

impl Export {
    fn fonts(&self, program: &str, what: &[&str]) -> Result<Vec<Font>, String> {
        let Some(program) = desktop_app::find(&[program]) else { return Ok(vec![]) };
        match self.run(Command::new(program).args(["-f", FORMAT]).args(what), 60) {
            Ok(out) => Ok(String::from_utf8_lossy(&out).lines().filter_map(Font::parse).collect()),
            Err(e) if e == tool::STOPPED => Err(e),
            Err(_) => Ok(vec![]),
        }
    }

    fn latex_font(&self, name: &str) -> Result<Option<Font>, String> {
        let file = desktop_app::find(&["kpsewhich"]).and_then(|k| self.run(Command::new(k).arg(name), 20).ok());
        let file = file.map(|f| String::from_utf8_lossy(&f).trim().to_owned()).filter(|f| Path::new(f).is_file());
        Ok(file.map(|f| self.fonts("fc-query", &[&f])).transpose()?.and_then(|f| f.into_iter().next()))
    }

    /// LaTeX code for the preamble that gives other fonts to the characters that need one.
    pub(super) fn fallback_fonts(&self, tex: &str) -> Result<String, String> {
        let mut need: BTreeSet<char> = tex.chars().filter(|c| *c as u32 > 0xff && !invisible(*c)).collect();
        if need.is_empty() {
            return Ok(String::new());
        }
        // Text and code have a font each, and a character may be in either.
        let own = [self.latex_font("lmroman10-regular.otf")?, self.latex_font("lmmono10-regular.otf")?];
        let usual = |c: char| (c as u32) < 0x180 || matches!(c as u32, 0x2010..=0x2026);
        need.retain(|c| !own.iter().all(|f| f.as_ref().map_or(usual(*c), |f| f.has(*c))));
        if need.is_empty() {
            return Ok(String::new());
        }
        // A word in two fonts looks odd, so the other letters of a script go along. A script is about one block of 256.
        let blocks: BTreeSet<u32> = need.iter().filter(|c| c.is_alphabetic()).map(|c| *c as u32 >> 8).filter(|b| *b > 2).collect();
        need.extend(tex.chars().filter(|c| c.is_alphabetic() && blocks.contains(&(*c as u32 >> 8))));
        let any = |from: u32, to: u32| tex.chars().any(|c| (from..=to).contains(&(c as u32)));
        let region = if any(0x3040, 0x30ff) { "JP" } else if any(0xac00, 0xd7a3) { "KR" } else { "SC" };
        let cjk = any(0x2e80, 0x9fff) || any(0xac00, 0xd7a3) || any(0x20000, 0x3ffff);

        let mut out = String::from("\\XeTeXinterchartokenstate=1\n");
        let mut classes = 0;
        while let Some(&c) = need.first() {
            let mut fonts = vec![];
            // Fonts in colour can't go into a PDF this way.
            for more in [":slant=0:weight=80", ""] {
                if fonts.is_empty() && classes < 20 {
                    fonts = self.fonts("fc-list", &[&format!(":charset={:x}:color=false{more}", c as u32)])?;
                    // Above that they are variants of one font, which LaTeX can't name.
                    fonts.retain(|f| f.index < 0x10000 && !f.file.contains(['{', '}', '%', '#', '\\', '~']));
                }
            }
            // LaTeX's own text is in a serif font, and lines are mostly drawn in code.
            let style = if (0x2500..0x2600).contains(&(c as u32)) { "Mono" } else { "Serif" };
            let score = |f: &Font| {
                let good = f.family.starts_with("Noto") || f.family.starts_with("DejaVu");
                let last = f.family.contains("Unifont") || f.family.contains("Last");
                (!last, good, f.family.contains(region), f.family.contains(style), need.iter().filter(|c| f.has(**c)).count())
            };
            let Some(font) = fonts.iter().max_by_key(|f| score(f)) else {
                need.remove(&c);
                continue;
            };
            let name = (b'A' + classes) as char;
            classes += 1;
            let path = Path::new(&font.file);
            let (dir, file) = (path.parent().unwrap_or(Path::new("/")).display(), path.file_name().unwrap_or_default().to_string_lossy());
            let _ = write!(out, "\\newXeTeXintercharclass\\dewim{name}\n\\newfontface\\dewimfont{name}{{{file}}}[Path={dir}/,FontIndex={}]\n", font.index);
            for c in need.iter().filter(|c| font.has(**c)) {
                let _ = writeln!(out, "\\XeTeXcharclass\"{:X}=\\dewim{name}", *c as u32);
            }
            need.retain(|c| !font.has(*c));
        }
        // 0 is ordinary characters, 4095 is the edge of the text.
        for a in (0..classes).map(|n| (b'A' + n) as char) {
            for other in [0, 4095] {
                let _ = writeln!(out, "\\XeTeXinterchartoks {other} \\dewim{a}={{\\begingroup\\dewimfont{a}}}\\XeTeXinterchartoks \\dewim{a} {other}={{\\endgroup}}");
            }
            for b in (0..classes).map(|n| (b'A' + n) as char).filter(|b| *b != a) {
                let _ = writeln!(out, "\\XeTeXinterchartoks \\dewim{a} \\dewim{b}={{\\endgroup\\begingroup\\dewimfont{b}}}");
            }
        }
        if cjk {
            // These scripts have no spaces to break lines at.
            out += "\\XeTeXlinebreaklocale \"zh\"\n\\XeTeXlinebreakskip=0pt plus 1pt\n";
        }
        Ok(out)
    }
}
