//! Where the window was: read, checked against the screens and saved.
//! Sizes are in logical pixels, and so are places, except on Windows: it lays its screens out
//! in real pixels, because each can have a scale of its own.

use dewim_core::{obj, Json};
use std::{fs, path::Path};

#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub width: f64,
    pub height: f64,
    /// The top left corner. Unknown on Wayland.
    pub corner: Option<(f64, f64)>,
    pub maximized: bool,
}

pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// How much of these a logical pixel takes: 1, except on Windows.
    pub scale: f64,
}

impl Placement {
    /// None when nothing useful was saved.
    pub fn load(file: &Path) -> Option<Placement> {
        let v = Json::parse(&fs::read_to_string(file).ok()?).ok()?;
        let number = |key, max: f64| v.get(key).as_f64().filter(|n| n.abs() <= max);
        Some(Placement {
            width: number("width", 20_000.0).filter(|n| *n >= 100.0)?,
            height: number("height", 20_000.0).filter(|n| *n >= 100.0)?,
            corner: number("x", 100_000.0).zip(number("y", 100_000.0)),
            maximized: v.get("maximized").as_bool().unwrap_or(false),
        })
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        let (x, y) = self.corner.unzip();
        let v = obj! { "width" => self.width, "height" => self.height, "x" => x, "y" => y, "maximized" => self.maximized };
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        dewim_core::files::write_atomic(file, format!("{v}\n").as_bytes())
    }

    /// Makes the window fit the screens there are now. Without a place where its
    /// title bar can be grabbed, the window manager chooses one.
    pub fn fit(&mut self, screens: &[Screen]) {
        let area = |s: &Screen| s.width * s.height / (s.scale * s.scale);
        let Some(largest) = screens.iter().max_by(|a, b| area(a).total_cmp(&area(b))) else { return };
        self.width = self.width.min(largest.width / largest.scale);
        self.height = self.height.min(largest.height / largest.scale);
        if self.screen(screens).is_none() {
            self.corner = None;
        }
    }

    /// The screen with the most of the title bar, if enough of it to grab is on one.
    pub fn screen<'a>(&self, screens: &'a [Screen]) -> Option<&'a Screen> {
        let (x, y) = self.corner?;
        let shown = |s: &Screen| ((x + self.width * s.scale).min(s.x + s.width) - x.max(s.x)) / s.scale;
        screens
            .iter()
            .filter(|s| shown(s) >= 100.0 && y >= s.y && y <= s.y + s.height - 50.0 * s.scale)
            .max_by(|a, b| shown(a).total_cmp(&shown(b)))
    }
}

/// What the window reports on top of the size it was given. Without server-side
/// decorations (GNOME on Wayland), GTK counts its title bar and shadow, and the
/// window would grow at every start. A bigger difference is the user's or a tiling desktop's.
pub fn title_bar(asked: (f64, f64), got: (f64, f64)) -> (f64, f64) {
    let extra = (got.0 - asked.0, got.1 - asked.1);
    let small = |n: f64| (0.0..=120.0).contains(&n);
    if small(extra.0) && small(extra.1) { extra } else { (0.0, 0.0) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAPTOP: Screen = Screen { x: 0.0, y: 0.0, width: 1920.0, height: 1080.0, scale: 1.0 };
    const MONITOR: Screen = Screen { x: 1920.0, y: -200.0, width: 2560.0, height: 1440.0, scale: 1.0 };

    fn at(x: f64, y: f64) -> Placement {
        Placement { width: 1200.0, height: 1300.0, corner: Some((x, y)), maximized: false }
    }

    fn fitted(mut place: Placement, screens: &[Screen]) -> Placement {
        place.fit(screens);
        place
    }

    #[test]
    fn survives_a_restart_and_a_broken_file() {
        let dir = std::env::temp_dir().join(format!("dewim-window-{}", std::process::id()));
        let file = dir.join("dewim/window.json");
        assert_eq!(Placement::load(&file), None);
        for place in [at(-5.0, 10.5), Placement { corner: None, maximized: true, ..at(0.0, 0.0) }] {
            place.save(&file).unwrap();
            assert_eq!(Placement::load(&file), Some(place));
        }
        for broken in ["", "[]", "{\"width\": 5, \"height\": 900}", "{\"width\": 1e300, \"height\": 900}", "{\"width\": \"9\"}"] {
            fs::write(&file, broken).unwrap();
            assert_eq!(Placement::load(&file), None, "{broken}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tells_a_title_bar_from_a_resize() {
        assert_eq!(title_bar((1280.0, 800.0), (1280.0, 800.0)), (0.0, 0.0));
        assert_eq!(title_bar((1280.0, 800.0), (1332.0, 889.0)), (52.0, 89.0));
        assert_eq!(title_bar((1280.0, 800.0), (640.0, 850.0)), (0.0, 0.0));
        assert_eq!(title_bar((1280.0, 800.0), (1900.0, 1000.0)), (0.0, 0.0));
    }

    #[test]
    fn comes_back_when_the_monitor_is_gone() {
        assert_eq!(fitted(at(2000.0, -150.0), &[LAPTOP, MONITOR]), at(2000.0, -150.0));
        let alone = fitted(at(2000.0, -150.0), &[LAPTOP]);
        assert_eq!((alone.width, alone.height, alone.corner), (1200.0, 1080.0, None));
        for lost in [(-1150.0, 10.0), (1850.0, 10.0), (100.0, 1050.0), (100.0, -30.0)] {
            assert_eq!(fitted(at(lost.0, lost.1), &[LAPTOP]).corner, None, "{lost:?}");
        }
        assert_eq!(fitted(at(-900.0, 10.0), &[LAPTOP]).corner, Some((-900.0, 10.0)));
        assert_eq!(fitted(at(5000.0, 0.0), &[]), at(5000.0, 0.0));
    }

    /// As on Windows: a laptop at 150% and a monitor at 100% to its right, in real pixels.
    #[test]
    fn screens_may_have_scales_of_their_own() {
        let screens = [Screen { width: 2880.0, height: 1800.0, scale: 1.5, ..LAPTOP }, Screen { x: 2880.0, y: 0.0, ..MONITOR }];
        let on = |x: f64, y: f64| {
            let p = fitted(at(x, y), &screens);
            (p.height, p.screen(&screens).map(|s| s.scale))
        };
        assert_eq!(on(1000.0, 30.0), (1300.0, Some(1.5)));
        assert_eq!(on(3000.0, 30.0), (1300.0, Some(1.0)));
        // 1200 logical pixels are 1800 on the laptop, so most of this one is on the monitor.
        assert_eq!(on(2200.0, 30.0), (1300.0, Some(1.0)));
        // At 150%, 140 real pixels aren't enough to grab, and 160 are.
        assert_eq!(on(-1660.0, 30.0).1, None);
        assert_eq!(on(-1640.0, 30.0).1, Some(1.5));
        // The monitor has more room in logical pixels, although the laptop has more real ones.
        assert_eq!(fitted(Placement { height: 3000.0, ..at(0.0, 0.0) }, &screens).height, 1440.0);
    }
}
