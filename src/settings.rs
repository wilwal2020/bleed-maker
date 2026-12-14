//! Where and how files are saved, and which keys do what. Remembered between
//! runs in a small text file.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use eframe::egui::{InputState, Key, PointerButton};

use crate::{
    look::BACKDROP,
    paste,
    theme::{Chosen, Own, READY},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub saving: Saving,
    /// Held down to show the original, or the mask path.
    pub original: Hold,
    pub path: Hold,
    /// Pressed on a logo to clean its edge, to smooth its bleed, or to find out
    /// which of those it needs.
    pub clean: Hold,
    pub smooth: Hold,
    pub auto: Hold,
    /// Held on a logo to see it without any fix.
    pub before: Hold,
    pub behind_path: Behind,
    /// How bright the see-through background is, from 0 to 1.
    pub backdrop: f32,
    pub theme: Chosen,
    pub own_themes: Vec<Own>,
    pub window: Window,
    pub bad: BadBar,
    /// Show the sizes of a single logo as one picture that is divided, instead of side by
    /// side.
    pub divided: bool,
    /// Take files off the list once they are saved.
    pub close_saved: bool,
}

/// The most bleed that can be chosen, in millimetres.
pub const WIDEST: f32 = 5.0;

/// The bar with the logos whose bleed looks bad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadBar {
    pub shown: bool,
    pub width: f32,
    /// Whether the buttons and sliders of a logo stay in view while a part of it is.
    pub follow: bool,
}

impl BadBar {
    pub const NARROWEST: f32 = 340.0;
    const STANDARD: Self = Self { shown: true, width: 340.0, follow: true };
}

/// What to show behind the mask path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Behind {
    Bleed,
    Original,
    Nothing,
}

impl Behind {
    pub const ALL: [(Self, &str); 3] =
        [(Self::Bleed, "The artwork with bleed"), (Self::Original, "The original"), (Self::Nothing, "Nothing")];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|(behind, _)| *behind == self).map_or("", |(_, name)| name)
    }
}

/// How big the window was when it was closed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    /// Without counting a maximised window.
    pub size: [f32; 2],
    pub maximised: bool,
}

pub const SMALLEST_WINDOW: [f32; 2] = [1160.0, 600.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Saving {
    /// What to make when adding bleed, for a single logo, and when turning images into
    /// vectors.
    pub bleed: Output,
    pub single: Output,
    pub vector: Output,
    /// No empty space around a single logo.
    pub trim: bool,
    /// Save vector artwork as an image after all.
    pub as_image: bool,
    /// Keep the red, green and blue of RGB artwork that bleed is added to.
    pub keep_rgb: bool,
    /// Where to save, or nothing for next to the artwork.
    pub folder: Option<PathBuf>,
    /// Give every artwork a folder of its own.
    pub grouped: bool,
    /// What is added to the end of the names.
    pub bleed_ending: String,
    pub mask_ending: String,
    pub original_ending: String,
    pub together_ending: String,
    /// What makes the mask as large as the artwork, to line the two up.
    pub line_up: LineUp,
}

/// Ways to make the mask reach all the way to the corners of the sheet. Without one, a
/// program that goes by what is on the page sees something smaller than the artwork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineUp {
    /// A tiny dot in two corners.
    pub dots: bool,
    /// A frame that isn't printed, of the size of the sheet.
    pub frame: bool,
}

/// Which files to make for each artwork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    pub bleed: bool,
    pub mask: bool,
    /// The artwork as it was, only for a single logo.
    pub original: bool,
    /// Put all of those in one file.
    pub together: bool,
    /// Except the artwork as it was, which then still gets a file of its own.
    pub original_apart: bool,
}

impl Output {
    const BOTH: Self = Self { bleed: true, mask: true, original: false, together: false, original_apart: false };

    /// Whether there is anything to save.
    pub fn any(self) -> bool {
        self.bleed || self.mask || self.original
    }

    /// Whether files are put together at all.
    pub fn one_file(self) -> bool {
        let with_original = self.original && !self.original_apart;
        self.together && Self { original: with_original, ..self }.more_than_one()
    }

    /// Whether the artwork as it was is one of the layers of that.
    pub fn original_inside(self) -> bool {
        self.original && !self.original_apart && self.one_file()
    }

    pub fn more_than_one(self) -> bool {
        [self.bleed, self.mask, self.original].into_iter().filter(|&on| on).count() > 1
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            saving: Saving::default(),
            original: Hold::Mouse(PointerButton::Secondary),
            path: Hold::Key(Key::Space),
            clean: Hold::Key(Key::C),
            smooth: Hold::Key(Key::S),
            auto: Hold::Key(Key::A),
            before: Hold::Key(Key::B),
            behind_path: Behind::Bleed,
            backdrop: BACKDROP,
            theme: Chosen::Windows,
            own_themes: Vec::new(),
            window: Window { size: [1240.0, 800.0], maximised: false },
            bad: BadBar::STANDARD,
            divided: false,
            close_saved: false,
        }
    }
}

impl Default for Saving {
    fn default() -> Self {
        Self {
            bleed: Output::BOTH,
            single: Output::BOTH,
            vector: Output::BOTH,
            trim: true,
            as_image: false,
            folder: None,
            grouped: false,
            bleed_ending: " bleed".into(),
            mask_ending: " mask".into(),
            original_ending: " original".into(),
            together_ending: " bleed and mask".into(),
            keep_rgb: false,
            line_up: LineUp { dots: true, frame: false },
        }
    }
}

impl Saving {
    /// The folder the files for this artwork go in.
    pub fn folder_for(&self, artwork: &Path) -> PathBuf {
        let folder = match &self.folder {
            Some(folder) => folder.clone(),
            None if paste::is_pasted(artwork) => paste::folder_for_results(),
            None => artwork.parent().unwrap_or(Path::new("")).to_owned(),
        };
        if self.grouped { folder.join(short_name(artwork)) } else { folder }
    }

    /// Where a file would be saved. If that name is taken, a number is added.
    pub fn place(&self, artwork: &Path, ending: &str, number: u32) -> PathBuf {
        let name = format!("{}{ending}", short_name(artwork));
        let name = name.trim_end();
        self.folder_for(artwork).join(match number {
            1 => format!("{name}.pdf"),
            n => format!("{name} {n}.pdf"),
        })
    }
}

/// "Name - original.pdf" becomes "Name".
fn short_name(artwork: &Path) -> String {
    let stem = artwork.file_stem().unwrap_or_default().to_string_lossy();
    let mut name = stem.trim();
    for ending in ["original", "orginal"] {
        let cut = name.len().wrapping_sub(ending.len());
        if name.get(cut..).is_some_and(|end| end.eq_ignore_ascii_case(ending)) && cut > 0 {
            name = name[..cut].trim_end_matches([' ', '-', '_']);
        }
    }
    name.to_owned()
}

/// Whether Windows allows this in a file name.
pub fn fits_in_name(c: char) -> bool {
    !c.is_control() && !r#"<>:"/\|?*"#.contains(c)
}

/// A key or mouse button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    Key(Key),
    Mouse(PointerButton),
}

/// The left button is missing, as that one moves the sheet.
const BUTTONS: [(PointerButton, &str); 4] = [
    (PointerButton::Secondary, "Right mouse button"),
    (PointerButton::Middle, "Mouse wheel button"),
    (PointerButton::Extra1, "Mouse side button 1"),
    (PointerButton::Extra2, "Mouse side button 2"),
];

impl Hold {
    pub fn name(self) -> &'static str {
        match self {
            Self::Key(key) => key.name(),
            Self::Mouse(button) => BUTTONS.iter().find(|(b, _)| *b == button).map_or("", |(_, name)| name),
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        let button = BUTTONS.iter().find(|(_, n)| *n == name).map(|(button, _)| Self::Mouse(*button));
        button.or_else(|| Key::from_name(name).map(Self::Key))
    }

    pub fn is_held(self, input: &InputState) -> bool {
        match self {
            Self::Key(key) => input.key_down(key),
            Self::Mouse(button) => input.pointer.button_down(button),
        }
    }
}

fn file() -> PathBuf {
    let folder = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    folder.join("Bleed Maker").join("settings.txt")
}

impl Settings {
    pub fn load() -> Self {
        Self::parse(&fs::read_to_string(file()).unwrap_or_default())
    }

    pub fn save(&self) -> io::Result<()> {
        let file = file();
        fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
        fs::write(file, self.to_text())
    }

    fn parse(text: &str) -> Self {
        let mut me = Self::default();
        let mut own_theme = None;
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let ending = || value.chars().filter(|&c| fits_in_name(c)).collect();
            match key {
                "bleed" => me.saving.bleed.bleed = value == "yes",
                "mask" => me.saving.bleed.mask = value == "yes",
                "together" => me.saving.bleed.together = value == "yes",
                "single bleed" => me.saving.single.bleed = value == "yes",
                "single mask" => me.saving.single.mask = value == "yes",
                "single original" => me.saving.single.original = value == "yes",
                "single together" => me.saving.single.together = value == "yes",
                "single original apart" => me.saving.single.original_apart = value == "yes",
                "single without space" => me.saving.trim = value == "yes",
                "sizes divided" => me.divided = value == "yes",
                "close saved" => me.close_saved = value == "yes",
                "vector bleed" => me.saving.vector.bleed = value == "yes",
                "vector mask" => me.saving.vector.mask = value == "yes",
                "vector together" => me.saving.vector.together = value == "yes",
                "vector as image" => me.saving.as_image = value == "yes",
                "keep rgb" => me.saving.keep_rgb = value == "yes",
                "folder" => me.saving.folder = Some(value.into()),
                "grouped" => me.saving.grouped = value == "yes",
                "bleed ending" => me.saving.bleed_ending = ending(),
                "mask ending" => me.saving.mask_ending = ending(),
                "original ending" => me.saving.original_ending = ending(),
                "together ending" => me.saving.together_ending = ending(),
                "mask dots" => me.saving.line_up.dots = value == "yes",
                "mask frame" => me.saving.line_up.frame = value == "yes",
                "original" => me.original = Hold::from_name(value).unwrap_or(me.original),
                "path" => me.path = Hold::from_name(value).unwrap_or(me.path),
                "clean edge" => me.clean = Hold::from_name(value).unwrap_or(me.clean),
                "smooth bleed" => me.smooth = Hold::from_name(value).unwrap_or(me.smooth),
                "auto fix" => me.auto = Hold::from_name(value).unwrap_or(me.auto),
                "before fix" => me.before = Hold::from_name(value).unwrap_or(me.before),
                "behind path" => {
                    let known = Behind::ALL.iter().find(|(_, name)| *name == value);
                    me.behind_path = known.map_or(me.behind_path, |(behind, _)| *behind);
                }
                "background" => {
                    let brightness = value.parse().ok().filter(|v: &f32| v.is_finite());
                    me.backdrop = brightness.map_or(me.backdrop, |v| v.clamp(0.0, 1.0));
                }
                "theme" => {
                    let ready = READY.iter().position(|(name, _)| *name == value);
                    me.theme = ready.map_or(Chosen::Windows, Chosen::Ready);
                }
                // By its place, as two can have the same name.
                "chosen own theme" => own_theme = value.parse().ok(),
                "own theme" => me.own_themes.extend(Own::from_text(value)),
                "window" => {
                    let size: Vec<f32> = value.split('x').filter_map(|part| part.parse().ok()).collect();
                    if let &[width, height] = &size[..]
                        && width >= 400.0
                        && height >= 300.0
                    {
                        me.window.size = [width.max(SMALLEST_WINDOW[0]), height.max(SMALLEST_WINDOW[1])];
                    }
                }
                "maximised" => me.window.maximised = value == "yes",
                "bad bleed shown" => me.bad.shown = value == "yes",
                "bad bleed buttons stay" => me.bad.follow = value == "yes",
                "bad bleed width" => {
                    let width = value.parse().ok().filter(|width: &f32| width.is_finite());
                    me.bad.width = width.unwrap_or(me.bad.width).max(BadBar::NARROWEST);
                }
                _ => {}
            }
        }
        if let Some(at) = own_theme.filter(|at| *at < me.own_themes.len()) {
            me.theme = Chosen::Own(at);
        }
        // Settings from before these had keys may already use them.
        let free = |taken: [Hold; 5]| {
            let mut keys = [Key::C, Key::S, Key::E, Key::B, Key::A, Key::F].into_iter().map(Hold::Key);
            keys.find(|key| !taken.contains(key)).unwrap_or(Hold::Key(Key::C))
        };
        if [me.original, me.path].contains(&me.clean) {
            me.clean = free([me.original, me.path, me.smooth, me.auto, me.before]);
        }
        if [me.original, me.path, me.clean].contains(&me.smooth) {
            me.smooth = free([me.original, me.path, me.clean, me.auto, me.before]);
        }
        if [me.original, me.path, me.clean, me.smooth].contains(&me.auto) {
            me.auto = free([me.original, me.path, me.clean, me.smooth, me.before]);
        }
        if [me.original, me.path, me.clean, me.smooth, me.auto].contains(&me.before) {
            me.before = free([me.original, me.path, me.clean, me.smooth, me.auto]);
        }
        me
    }

    fn to_text(&self) -> String {
        let yes_no = |on| if on { "yes" } else { "no" };
        let saving = &self.saving;
        let [width, height] = self.window.size;
        let lines = [
            ("bleed", yes_no(saving.bleed.bleed)),
            ("mask", yes_no(saving.bleed.mask)),
            ("together", yes_no(saving.bleed.together)),
            ("single bleed", yes_no(saving.single.bleed)),
            ("single mask", yes_no(saving.single.mask)),
            ("single original", yes_no(saving.single.original)),
            ("single together", yes_no(saving.single.together)),
            ("single original apart", yes_no(saving.single.original_apart)),
            ("single without space", yes_no(saving.trim)),
            ("sizes divided", yes_no(self.divided)),
            ("close saved", yes_no(self.close_saved)),
            ("vector bleed", yes_no(saving.vector.bleed)),
            ("vector mask", yes_no(saving.vector.mask)),
            ("vector together", yes_no(saving.vector.together)),
            ("vector as image", yes_no(saving.as_image)),
            ("keep rgb", yes_no(saving.keep_rgb)),
            ("grouped", yes_no(saving.grouped)),
            ("bleed ending", &saving.bleed_ending),
            ("mask ending", &saving.mask_ending),
            ("original ending", &saving.original_ending),
            ("together ending", &saving.together_ending),
            ("mask dots", yes_no(saving.line_up.dots)),
            ("mask frame", yes_no(saving.line_up.frame)),
            ("original", self.original.name()),
            ("path", self.path.name()),
            ("clean edge", self.clean.name()),
            ("smooth bleed", self.smooth.name()),
            ("auto fix", self.auto.name()),
            ("before fix", self.before.name()),
            ("behind path", self.behind_path.name()),
            ("background", &self.backdrop.to_string()),
            ("window", &format!("{width}x{height}")),
            ("maximised", yes_no(self.window.maximised)),
            ("bad bleed shown", yes_no(self.bad.shown)),
            ("bad bleed buttons stay", yes_no(self.bad.follow)),
            ("bad bleed width", &self.bad.width.to_string()),
        ];
        let mut text: String = lines.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
        if let Some(folder) = &saving.folder {
            text.push_str(&format!("folder={}\n", folder.display()));
        }
        match self.theme {
            Chosen::Own(at) => text.push_str(&format!("chosen own theme={at}\n")),
            theme => text.push_str(&format!("theme={}\n", theme.name(&[]))),
        }
        for own in &self.own_themes {
            text.push_str(&format!("own theme={}\n", own.to_text()));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let settings = Settings {
            divided: true,
            close_saved: true,
            saving: Saving {
                bleed: Output { bleed: false, mask: true, together: true, ..Output::BOTH },
                single: Output { bleed: true, mask: false, original: true, together: true, original_apart: true },
                trim: false,
                original_ending: " first".into(),
                vector: Output { bleed: true, mask: false, together: true, ..Output::BOTH },
                as_image: true,
                keep_rgb: true,
                folder: Some(r"D:\Trykk = klar\æøå".into()),
                grouped: true,
                bleed_ending: String::new(),
                mask_ending: " = maske ".into(),
                together_ending: "_alt".into(),
                line_up: LineUp { dots: false, frame: true },
            },
            original: Hold::Key(Key::Q),
            path: Hold::Mouse(PointerButton::Extra1),
            clean: Hold::Key(Key::S),
            smooth: Hold::Mouse(PointerButton::Middle),
            auto: Hold::Key(Key::F),
            before: Hold::Key(Key::V),
            behind_path: Behind::Nothing,
            backdrop: 0.25,
            theme: Chosen::Own(1),
            own_themes: ["Natt", "Dag = lys"]
                .map(|name| Own { name: name.into(), colours: [[1, 2, 3], [4, 5, 6], [7, 8, 9], [250; 3], [0; 3]] })
                .into(),
            window: Window { size: [1300.5, 900.0], maximised: true },
            bad: BadBar { shown: false, width: 512.5, follow: false },
        };
        assert_eq!(Settings::parse(&settings.to_text()), settings);
        assert_eq!(Settings::parse(&Settings::default().to_text()), Settings::default());
        assert_eq!(Settings::parse(""), Settings::default());
        let ready = Settings { theme: Chosen::Ready(6), ..Default::default() };
        assert_eq!(Settings::parse(&ready.to_text()), ready);
        // A theme that isn't there.
        assert_eq!(Settings::parse("theme=Sand\nchosen own theme=0\nown theme=#12"), Settings::default());
        // No two do the same, also when an older choice is in the way.
        let old = Settings::parse("original=C\npath=E");
        assert_eq!([old.clean, old.smooth], [Hold::Key(Key::F), Hold::Key(Key::S)]);
        let old = Settings::parse("original=A\nsmooth bleed=E");
        assert_eq!([old.clean, old.smooth, old.auto], [Hold::Key(Key::C), Hold::Key(Key::E), Hold::Key(Key::S)]);
        // A window too small to use is left out.
        assert_eq!(Settings::parse("window=3x2\nwindow=NaNxinf"), Settings::default());
        assert_eq!(Settings::parse("bad bleed width=2").bad, BadBar { width: 340.0, ..BadBar::STANDARD });
        assert_eq!(Settings::parse("background=7").backdrop, 1.0);
        // One from before the window had to be larger grows a little.
        assert_eq!(Settings::parse("window=900x700").window.size, [SMALLEST_WINDOW[0], 700.0]);
    }

    #[test]
    fn names_and_folders_follow_the_settings() {
        let art = Path::new(r"C:\jobb\del 1 - orginal.pdf");
        let mut saving = Saving::default();
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"C:\jobb\del 1 bleed.pdf"));
        assert_eq!(saving.place(art, "", 1), Path::new(r"C:\jobb\del 1.pdf"));
        assert_eq!(saving.place(art, "_mask", 2), Path::new(r"C:\jobb\del 1_mask 2.pdf"));
        assert_eq!(saving.place(Path::new("original.pdf"), " bleed", 1), Path::new("original bleed.pdf"));
        saving.grouped = true;
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"C:\jobb\del 1\del 1 bleed.pdf"));
        saving.folder = Some(r"D:\ut".into());
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"D:\ut\del 1\del 1 bleed.pdf"));
        saving.grouped = false;
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"D:\ut\del 1 bleed.pdf"));
    }
}
