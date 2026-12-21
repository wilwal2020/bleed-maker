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
    single::{LARGEST, SMALLEST, WIDEST as WIDEST_OF_LOGO},
    theme::{Chosen, Own, READY, from_hex, to_hex},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub saving: Saving,
    /// Held down to show the original, or the mask path.
    pub original: Hold,
    pub path: Hold,
    /// Pressed on a logo to clean its edge, to start its bleed behind that, to smooth its
    /// bleed, or to find out which of those it needs.
    pub clean: Hold,
    pub skip: Hold,
    pub smooth: Hold,
    pub auto: Hold,
    /// Held on a logo to see it without any fix.
    pub before: Hold,
    pub behind_path: Behind,
    /// How bright the see-through background is, from 0 to 1.
    pub backdrop: Backdrop,
    pub theme: Chosen,
    pub own_themes: Vec<Own>,
    /// Ways of saving a single logo, kept under a name, that save the file on the screen.
    pub presets: Vec<Preset>,
    pub window: Window,
    pub bad: BadBar,
    /// Show the sizes of a single logo as one picture that is divided, instead of side by
    /// side.
    pub divided: bool,
    /// A change to the bleed of one size of a single logo is made to every size.
    pub every_size: bool,
    /// The smallest detail Image to vector keeps, in millimetres: the one used last.
    pub vector_smallest: f32,
    /// When all sizes of a single logo but one are removed, that one keeps the size of
    /// the logo in its file.
    pub last_size_original: bool,
    /// The settings for saving are hidden: when adding bleed, for single logos, and for
    /// vectors.
    pub hide_saving: [bool; 3],
    /// Mails that are dropped get a summary from Gemini, without these parts.
    pub mail_summary: bool,
    pub mail_leaves_out: Vec<crate::mail_sum::Field>,
    /// The background of files in a mail is taken away before they are brought in.
    pub mail_no_background: bool,
    /// Remove background takes the colour away inside the artwork too.
    pub background_inside: bool,
    /// A file that is added again after it was removed from every list keeps what was done
    /// to it before.
    pub remember_removed: bool,
    /// In millimetres, for files with alignment marks.
    pub bleed_width: f32,
    pub new_logos: NewLogos,
    /// How wide the list of files on the left is.
    pub files_width: f32,
    /// The newest version that was started, to tell what is new.
    pub seen_version: String,
    /// Whether to ask GitHub for a newer version at the start.
    pub look_for_updates: bool,
    /// How files are merged: millimetres between them, and how they are laid out.
    pub merge_gap: f64,
    pub merge_way: crate::merge::Arrange,
}

/// What is behind everything see-through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    /// How bright the squares are, from 0 to 1.
    pub brightness: f32,
    /// One colour instead of those, while that is on.
    pub solid: bool,
    pub colour: [u8; 3],
}

/// The sizes that a single logo starts with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NewLogos {
    /// How many of these are used.
    pub count: usize,
    pub sizes: [NewSize; MOST_SIZES],
}

/// How many sizes one logo can have.
pub const MOST_SIZES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NewSize {
    /// Or else the first is as large as in its file, and the others are half of the one
    /// before.
    pub fixed: bool,
    pub tall: bool,
    pub cm: f32,
    /// In millimetres.
    pub bleed: f32,
}

impl Default for NewLogos {
    fn default() -> Self {
        let size = |cm| NewSize { fixed: false, tall: true, cm, bleed: 0.6 };
        Self { count: 1, sizes: [20.0, 10.0, 5.0, 2.5].map(size) }
    }
}

impl NewSize {
    fn from_text(text: &str) -> Option<Self> {
        let [how, cm, bleed] = text.split(' ').collect::<Vec<_>>()[..] else { return None };
        let number = |text: &str, most: f32| text.parse().ok().filter(|v: &f32| v.is_finite()).map(|v| v.clamp(0.0, most));
        let (cm, bleed) = (number(cm, LARGEST)?.max(SMALLEST), number(bleed, WIDEST_OF_LOGO)?.max(0.0));
        Some(Self { fixed: how != "auto" && how != "auto-wide", tall: !how.ends_with("wide"), cm, bleed })
    }

    fn to_text(self) -> String {
        let how = match (self.fixed, self.tall) {
            (true, true) => "tall",
            (true, false) => "wide",
            (false, true) => "auto",
            (false, false) => "auto-wide",
        };
        format!("{how} {} {}", self.cm, self.bleed)
    }
}

/// The most bleed that can be chosen, in millimetres.
pub const WIDEST: f32 = 5.0;

/// The bar with the logos whose bleed looks bad.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BadBar {
    pub shown: bool,
    /// The same in Single logo, for the logo on screen.
    pub single: bool,
    pub width: f32,
    /// Whether the buttons and sliders of a logo stay in view while a part of it is.
    pub follow: bool,
    pub auto: AutoFix,
    /// How many close-ups of the worst spots each logo has, and how big they are.
    pub close_ups: usize,
    pub close_up: f32,
    /// How big the small picture of the whole logo is.
    pub whole: f32,
}

impl BadBar {
    pub const NARROWEST: f32 = 340.0;
    pub const MOST_CLOSE_UPS: usize = 5;
    pub const CLOSE_UP: std::ops::RangeInclusive<f32> = 60.0..=400.0;
    pub const WHOLE: std::ops::RangeInclusive<f32> = 40.0..=240.0;
    const STANDARD: Self = Self { shown: true, single: false, width: 340.0, follow: true, auto: AutoFix::Ahead, close_ups: 0, close_up: 100.0, whole: 64.0 };
}

/// When the settings of bad logos are found automatically.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AutoFix {
    /// Only once Auto fix is pressed.
    Pressed,
    /// For every bad logo, so that they are ready once Auto fix is pressed.
    Ahead,
    /// For every bad logo, and they are used at once.
    All,
}

impl AutoFix {
    fn name(self) -> &'static str {
        match self {
            Self::Pressed => "when pressed",
            Self::Ahead => "in advance",
            Self::All => "fix all",
        }
    }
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
    /// Where its top left corner was on the screen, if that is known.
    pub place: Option<[f32; 2]>,
}

pub const SMALLEST_WINDOW: [f32; 2] = [1160.0, 600.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Saving {
    /// What to make when adding bleed, for a single logo, and when turning images into
    /// vectors.
    pub bleed: Output,
    pub single: Output,
    pub vector: Output,
    /// Save vector artwork as an image after all.
    pub as_image: bool,
    /// When adding bleed, each logo of a sheet in a group of its own, all of them grouped
    /// together. Or in files of their own.
    pub apart: bool,
    pub apart_files: bool,
    /// The same for single logos.
    pub apart_single: bool,
    pub apart_single_files: bool,
    /// Keep the red, green and blue of RGB artwork that bleed is added to.
    pub keep_rgb: bool,
    /// The spot colour PMS 100, a pale yellow, is printed white. Customers often use it
    /// for what is to be white.
    pub pms_100_white: bool,
    /// When adding bleed, vector artwork stays vector, with the bleed below it.
    pub keep_vector: bool,
    /// The same for single logos, at every size.
    pub keep_vector_single: bool,
    /// When adding bleed, what files with alignment marks get instead, if they get
    /// something of their own.
    pub marked: Option<Marked>,
    /// Where to save, or nothing for next to the artwork.
    pub folder: Option<PathBuf>,
    /// A folder of its own for adding bleed, for single logos and for vectors, instead of
    /// `folder`.
    pub own_folders: [Option<PathBuf>; 3],
    /// Give every artwork a folder of its own.
    pub grouped: bool,
    /// What is added to the end of the names.
    pub bleed_ending: String,
    pub mask_ending: String,
    pub original_ending: String,
    pub together_ending: String,
    /// What is added to the names of the other files the app makes, in the order of
    /// `Made::ALL`.
    pub made_endings: [String; 8],
    /// What makes the mask as large as the artwork, to line the two up.
    pub line_up: LineUp,
}

/// The settings that files with alignment marks keep when adding bleed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marked {
    pub output: Output,
    pub apart: bool,
    pub apart_files: bool,
    /// In millimetres.
    pub bleed: f32,
    /// Leave the marks out.
    pub no_marks: bool,
    pub keep_vector: bool,
}

/// Ways to make the mask reach all the way to the corners of the sheet. Without one, a
/// program that goes by what is on the page sees something smaller than the artwork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineUp {
    /// A tiny dot in two corners.
    pub dots: bool,
    /// A frame that isn't printed, of the size of the sheet.
    pub frame: bool,
    /// Only for artwork that has registration marks.
    pub only_marked: bool,
}

impl LineUp {
    pub const NOTHING: Self = Self { dots: false, frame: false, only_marked: false };
}

/// What Single logo saves and how, under a name of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub output: Output,
    pub apart: bool,
    pub apart_files: bool,
    pub keep_vector: bool,
}

impl Preset {
    /// These settings in place of those of Single logo.
    pub fn apply(&self, saving: &mut Saving) {
        saving.single = self.output;
        (saving.apart_single, saving.apart_single_files, saving.keep_vector_single) = (self.apart, self.apart_files, self.keep_vector);
    }

    /// What it makes, in a few words.
    pub fn about(&self) -> String {
        let output = self.output;
        let made: Vec<&str> = [(output.bleed, "Bleed"), (output.mask, "Mask"), (output.original, "Original")]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect();
        let mut parts = vec![if made.is_empty() { "Nothing".to_owned() } else { made.join(", ") }];
        let options = [
            (output.one_file(), "all in one PDF"),
            (output.one_file() && output.original && output.original_apart, "original as separate file"),
            (self.apart && !self.apart_files, "each logo in a movable group"),
            (self.apart && self.apart_files, "each logo as a separate file"),
            (output.bleed && output.path, "path around the bleed"),
            (output.trim, "no empty space around it"),
            (self.keep_vector, "vector kept as vector"),
        ];
        parts.extend(options.into_iter().filter(|(on, _)| *on).map(|(_, name)| name.to_owned()));
        parts.join(", ")
    }

    /// The choices as y and n, then the name.
    fn to_text(&self) -> String {
        let mut output = self.output;
        let ons = output.options().map(|on| *on).into_iter().chain([self.apart, self.apart_files, self.keep_vector]);
        let flags: String = ons.map(|on| if on { 'y' } else { 'n' }).collect();
        format!("{flags} {}", self.name)
    }

    fn from_text(text: &str) -> Option<Self> {
        let (flags, name) = text.split_once(' ')?;
        let ons: Vec<bool> = flags.chars().map(|c| c == 'y').collect();
        let name = clean_preset_name(name);
        if ons.len() != 11 || name.is_empty() {
            return None;
        }
        let mut output = Output::BOTH;
        for (on, &value) in output.options().into_iter().zip(&ons) {
            *on = value;
        }
        Some(Self { name, output, apart: ons[8], apart_files: ons[9], keep_vector: ons[10] })
    }
}

/// A name for a preset: on one line, without space around it.
pub fn clean_preset_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

/// Which files to make for each artwork.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    pub bleed: bool,
    pub mask: bool,
    /// The artwork as it was.
    pub original: bool,
    /// Put all of those in one file.
    pub together: bool,
    /// Except the artwork as it was, which then still gets a file of its own.
    pub original_apart: bool,
    /// No empty space around the artwork.
    pub trim: bool,
    /// Put a path around the artwork with bleed, along the outside of that.
    pub path: bool,
    /// Take files off the list once they are saved.
    pub close: bool,
}

impl Output {
    pub const BOTH: Self = Self {
        bleed: true,
        mask: true,
        original: false,
        together: false,
        original_apart: false,
        trim: false,
        path: false,
        close: false,
    };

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
            skip: Hold::Key(Key::E),
            smooth: Hold::Key(Key::S),
            auto: Hold::Key(Key::A),
            before: Hold::Key(Key::B),
            behind_path: Behind::Bleed,
            backdrop: Backdrop { brightness: BACKDROP, solid: false, colour: [255; 3] },
            theme: Chosen::Windows,
            own_themes: Vec::new(),
            presets: Vec::new(),
            window: Window { size: [1240.0, 800.0], maximised: false, place: None },
            bad: BadBar::STANDARD,
            divided: false,
            every_size: false,
            vector_smallest: 0.1,
            last_size_original: false,
            mail_summary: true,
            mail_no_background: true,
            background_inside: false,
            remember_removed: false,
            bleed_width: crate::DEFAULT_BLEED,
            mail_leaves_out: Vec::new(),
            hide_saving: [false; 3],
            files_width: crate::SIDE,
            seen_version: String::new(),
            look_for_updates: true,
            merge_gap: 10.0,
            merge_way: crate::merge::Arrange::Packed,
            new_logos: NewLogos::default(),
        }
    }
}

impl Default for Saving {
    fn default() -> Self {
        Self {
            bleed: Output::BOTH,
            single: Output { trim: true, ..Output::BOTH },
            vector: Output::BOTH,
            as_image: false,
            apart: false,
            apart_files: false,
            apart_single: false,
            apart_single_files: false,
            folder: None,
            own_folders: [None, None, None],
            grouped: false,
            bleed_ending: " bleed".into(),
            mask_ending: " mask".into(),
            original_ending: " original".into(),
            together_ending: " bleed and mask".into(),
            made_endings: Made::ALL.map(|made| made.first_ending().to_owned()),
            keep_rgb: false,
            pms_100_white: false,
            keep_vector: false,
            keep_vector_single: false,
            marked: None,
            line_up: LineUp { dots: true, frame: false, only_marked: false },
        }
    }
}

/// What the settings file calls everything that can be chosen for each mode, and what goes
/// before that for the mode itself.
const OPTIONS: [&str; 8] = ["bleed", "mask", "together", "original", "original apart", "without space", "path around", "close saved"];
const MODES: [&str; 3] = ["add bleed ", "single ", "vector "];

impl Output {
    fn options(&mut self) -> [&mut bool; 8] {
        let Self { bleed, mask, original, together, original_apart, trim, path, close } = self;
        [bleed, mask, together, original, original_apart, trim, path, close]
    }
}

impl Saving {
    /// The place for an option with this name, if it is one of those that every mode has.
    fn output_option(&mut self, key: &str) -> Option<&mut bool> {
        // From before every mode had all of them.
        let old = ["bleed", "mask", "together"].contains(&key).then_some((0, key));
        let mut modes = MODES.iter().enumerate();
        let (mode, option) = old.or_else(|| modes.find_map(|(mode, name)| Some((mode, key.strip_prefix(name)?))))?;
        let at = OPTIONS.iter().position(|name| *name == option)?;
        let output = [&mut self.bleed, &mut self.single, &mut self.vector].into_iter().nth(mode)?;
        output.options().into_iter().nth(at)
    }

    fn output_options(&self) -> Vec<(String, bool)> {
        let mut outputs = [self.bleed, self.single, self.vector];
        let each = outputs.iter_mut().zip(MODES).flat_map(|(output, mode)| {
            output.options().into_iter().zip(OPTIONS).map(move |(on, name)| (format!("{mode}{name}"), *on))
        });
        each.collect()
    }

    /// These settings with the folder of one way of working: 0 for adding bleed, 1 for
    /// single logos, 2 for vectors.
    pub fn for_mode(&self, mode: usize) -> Self {
        let mut saving = self.clone();
        if let Some(folder) = &self.own_folders[mode] {
            saving.folder = Some(folder.clone());
        }
        saving
    }

    /// The folder the files for this artwork go in.
    pub fn folder_for(&self, artwork: &Path) -> PathBuf {
        let folder = match &self.folder {
            Some(folder) => folder.clone(),
            None if paste::is_pasted(artwork) => paste::home_of(artwork),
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

/// Names chosen for files in the lists, which what is saved of them is called by.
static SAVE_NAMES: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, String>>> = std::sync::Mutex::new(None);

/// The name chosen for what is saved of this file, if one was.
pub fn save_name(file: &Path) -> Option<String> {
    SAVE_NAMES.lock().unwrap_or_else(|broken| broken.into_inner()).as_ref()?.get(file).cloned()
}

/// Chooses the name of what is saved of this file. Nothing, or the name it has, takes it away.
pub fn set_save_name(file: &Path, name: &str) {
    let name: String = name.chars().filter(|&c| fits_in_name(c)).collect();
    let name = name.trim().trim_end_matches('.').trim_end();
    let own = file.file_stem().unwrap_or_default().to_string_lossy();
    let mut names = SAVE_NAMES.lock().unwrap_or_else(|broken| broken.into_inner());
    let names = names.get_or_insert_with(Default::default);
    if name.is_empty() || name == own {
        names.remove(file);
    } else {
        names.insert(file.to_owned(), name.to_owned());
    }
}

/// "Name - original.pdf" becomes "Name". A name chosen in the list comes first.
pub fn short_name(artwork: &Path) -> String {
    if let Some(name) = save_name(artwork) {
        return name;
    }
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

/// Files the app makes besides those it saves, beside the file they are made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Made {
    AiBackground,
    AiCleanCutout,
    AiUpscale,
    AiClean,
    AiFlat,
    AiOwn,
    CleanedLogo,
    Turned,
}

impl Made {
    pub const ALL: [Self; 8] =
        [Self::AiBackground, Self::AiCleanCutout, Self::AiUpscale, Self::AiClean, Self::AiFlat, Self::AiOwn, Self::CleanedLogo, Self::Turned];

    /// What it is, in Settings.
    pub fn name(self) -> &'static str {
        match self {
            Self::AiBackground => "Remove background",
            Self::AiCleanCutout => "Clean up, no background",
            Self::AiUpscale => "Upscale",
            Self::AiClean => "Clean up a bad logo",
            Self::AiFlat => "Ready for vector",
            Self::AiOwn => "Own instructions",
            Self::CleanedLogo => "One logo cleaned up",
            Self::Turned => "Turned or flipped",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::AiBackground => "ai no background ending",
            Self::AiCleanCutout => "ai clean cutout ending",
            Self::AiUpscale => "ai upscaled ending",
            Self::AiClean => "ai clean-up ending",
            Self::AiFlat => "ai for vector ending",
            Self::AiOwn => "ai edit ending",
            Self::CleanedLogo => "ai cleaned logo ending",
            Self::Turned => "turned ending",
        }
    }

    pub fn first_ending(self) -> &'static str {
        match self {
            Self::AiBackground => " (AI no background)",
            Self::AiCleanCutout => " (AI clean, no background)",
            Self::AiUpscale => " (AI upscaled)",
            Self::AiClean => " (AI clean-up)",
            Self::AiFlat => " (AI for vector)",
            Self::AiOwn => " (AI edit)",
            Self::CleanedLogo => " (AI cleaned logo)",
            Self::Turned => " (turned)",
        }
    }
}

/// The endings in use, for those that make the files.
static MADE_ENDINGS: std::sync::Mutex<Option<[String; 8]>> = std::sync::Mutex::new(None);

pub fn set_made_endings(saving: &Saving) {
    *MADE_ENDINGS.lock().unwrap_or_else(|broken| broken.into_inner()) = Some(saving.made_endings.clone());
}

/// The name of such a file, made from `file`: the second and later with a number after it.
pub fn made_name(file: &Path, made: Made, number: u32, extension: &str) -> PathBuf {
    let at = Made::ALL.iter().position(|&one| one == made).unwrap_or(0);
    let ending = MADE_ENDINGS.lock().unwrap_or_else(|broken| broken.into_inner()).as_ref().map(|all| all[at].clone());
    let ending = ending.unwrap_or_else(|| made.first_ending().to_owned());
    let stem = save_name(file).or_else(|| file.file_stem().map(|stem| stem.to_string_lossy().into_owned())).unwrap_or_else(|| "image".into());
    let folder = file.parent().map(Path::to_owned).unwrap_or_default();
    match number {
        1 => folder.join(format!("{stem}{ending}.{extension}")),
        n => folder.join(format!("{stem}{ending} {n}.{extension}")),
    }
}

fn file() -> PathBuf {
    let folder = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default());
    folder.join("Bleed Maker").join("settings.txt")
}

impl Settings {
    /// Whether settings were kept before, by this version or an older one.
    pub fn were_kept() -> bool {
        file().exists()
    }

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
        let (mut own_theme, mut new_sizes) = (None, 0);
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let ending = || value.chars().filter(|&c| fits_in_name(c)).collect();
            if let Some(on) = me.saving.output_option(key) {
                *on = value == "yes";
                continue;
            }
            match key {
                "sizes divided" => me.divided = value == "yes",
                "bleed for every size" => me.every_size = value == "yes",
                "vector smallest detail" => {
                    if let Some(smallest) = value.parse().ok().filter(|v: &f32| v.is_finite()) {
                        me.vector_smallest = smallest.clamp(0.0, 5.0);
                    }
                }
                "last size keeps original size" => me.last_size_original = value == "yes",
                "mail summary" => me.mail_summary = value == "yes",
                "mail removes background" => me.mail_no_background = value == "yes",
                "background inside too" => me.background_inside = value == "yes",
                "remember removed files" => me.remember_removed = value == "yes",
                "bleed width" => {
                    let width = value.parse().ok().filter(|width: &f32| width.is_finite());
                    me.bleed_width = width.unwrap_or(me.bleed_width).clamp(0.0, WIDEST);
                }
                "mail summary leaves out" => {
                    me.mail_leaves_out = value.split(' ').filter_map(crate::mail_sum::Field::from_key).collect();
                }
                "hide saving" => {
                    let hidden: Vec<bool> = value.split(' ').map(|on| on == "yes").collect();
                    for (on, hidden) in me.hide_saving.iter_mut().zip(hidden) {
                        *on = hidden;
                    }
                }
                "keep vector" => me.saving.keep_vector = value == "yes",
                "single keep vector" => me.saving.keep_vector_single = value == "yes",
                "marked" if value == "yes" => {
                    me.saving.marked.get_or_insert(Marked {
                        output: me.saving.bleed,
                        apart: false,
                        apart_files: false,
                        bleed: crate::DEFAULT_BLEED,
                        no_marks: false,
                        keep_vector: false,
                    });
                }
                marked if marked.starts_with("marked ") => {
                    if let Some(own) = &mut me.saving.marked {
                        let yes = value == "yes";
                        match &marked["marked ".len()..] {
                            "apart" => own.apart = yes,
                            "apart as files" => own.apart_files = yes,
                            "remove marks" => own.no_marks = yes,
                            "keep vector" => own.keep_vector = yes,
                            "bleed width" => {
                                let bleed = value.parse().ok().filter(|v: &f32| v.is_finite());
                                own.bleed = bleed.unwrap_or(own.bleed).clamp(0.0, WIDEST);
                            }
                            option => {
                                let at = OPTIONS.iter().position(|name| *name == option);
                                if let Some(on) = at.and_then(|at| own.output.options().into_iter().nth(at)) {
                                    *on = yes;
                                }
                            }
                        }
                    }
                }
                "merge spacing" => {
                    let gap = value.parse().ok().filter(|gap: &f64| gap.is_finite());
                    me.merge_gap = gap.unwrap_or(me.merge_gap).clamp(0.0, 200.0);
                }
                "merge way" => me.merge_way = crate::merge::Arrange::from_name(value).unwrap_or(me.merge_way),
                "version seen" => me.seen_version = value.trim().to_owned(),
                "look for updates" => me.look_for_updates = value != "no",
                "files width" => {
                    let width = value.parse().ok().filter(|width: &f32| width.is_finite());
                    me.files_width = width.unwrap_or(me.files_width).clamp(crate::SIDE, crate::WIDEST_SIDE);
                }
                // From when it was the same everywhere.
                "close saved" => {
                    let saving = &mut me.saving;
                    for output in [&mut saving.bleed, &mut saving.single, &mut saving.vector] {
                        output.close = value == "yes";
                    }
                }
                "new logo sizes" => me.new_logos.count = value.parse().unwrap_or(1).clamp(1, MOST_SIZES),
                "new logo size" => {
                    if let Some(size) = NewSize::from_text(value)
                        && let Some(place) = me.new_logos.sizes.get_mut(new_sizes)
                    {
                        *place = size;
                        new_sizes += 1;
                    }
                }
                "vector as image" => me.saving.as_image = value == "yes",
                "each logo apart" => me.saving.apart = value == "yes",
                "each logo apart as files" => me.saving.apart_files = value == "yes",
                "single each logo apart" => me.saving.apart_single = value == "yes",
                "single each logo apart as files" => me.saving.apart_single_files = value == "yes",
                "keep rgb" => me.saving.keep_rgb = value == "yes",
                "pms 100 is white" => me.saving.pms_100_white = value == "yes",
                "folder" => me.saving.folder = Some(value.into()),
                "folder for bleed" => me.saving.own_folders[0] = Some(value.into()),
                "folder for single logos" => me.saving.own_folders[1] = Some(value.into()),
                "folder for vectors" => me.saving.own_folders[2] = Some(value.into()),
                "grouped" => me.saving.grouped = value == "yes",
                "bleed ending" => me.saving.bleed_ending = ending(),
                "mask ending" => me.saving.mask_ending = ending(),
                "original ending" => me.saving.original_ending = ending(),
                "together ending" => me.saving.together_ending = ending(),
                key if let Some(at) = Made::ALL.iter().position(|made| made.key() == key) => me.saving.made_endings[at] = ending(),
                "mask dots" => me.saving.line_up.dots = value == "yes",
                "mask frame" => me.saving.line_up.frame = value == "yes",
                "mask only with marks" => me.saving.line_up.only_marked = value == "yes",
                "original" => me.original = Hold::from_name(value).unwrap_or(me.original),
                "path" => me.path = Hold::from_name(value).unwrap_or(me.path),
                "clean edge" => me.clean = Hold::from_name(value).unwrap_or(me.clean),
                "skip edge" => me.skip = Hold::from_name(value).unwrap_or(me.skip),
                "smooth bleed" => me.smooth = Hold::from_name(value).unwrap_or(me.smooth),
                "auto fix" => me.auto = Hold::from_name(value).unwrap_or(me.auto),
                "before fix" => me.before = Hold::from_name(value).unwrap_or(me.before),
                "behind path" => {
                    let known = Behind::ALL.iter().find(|(_, name)| *name == value);
                    me.behind_path = known.map_or(me.behind_path, |(behind, _)| *behind);
                }
                "background" => {
                    let brightness = value.parse().ok().filter(|v: &f32| v.is_finite());
                    me.backdrop.brightness = brightness.map_or(me.backdrop.brightness, |v| v.clamp(0.0, 1.0));
                }
                "background solid" => me.backdrop.solid = value == "yes",
                "background colour" => me.backdrop.colour = from_hex(value).unwrap_or(me.backdrop.colour),
                "theme" => {
                    let ready = READY.iter().position(|(name, _)| *name == value);
                    me.theme = ready.map_or(Chosen::Windows, Chosen::Ready);
                }
                // By its place, as two can have the same name.
                "chosen own theme" => own_theme = value.parse().ok(),
                "own theme" => me.own_themes.extend(Own::from_text(value)),
                "single preset" => me.presets.extend(Preset::from_text(value)),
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
                "window place" => {
                    let place: Vec<f32> = value.split('x').filter_map(|part| part.parse().ok()).collect();
                    // Not far off any screen.
                    if let &[x, y] = &place[..]
                        && (-200.0..20000.0).contains(&x)
                        && (-200.0..20000.0).contains(&y)
                    {
                        me.window.place = Some([x, y]);
                    }
                }
                "bad bleed shown" => me.bad.shown = value == "yes",
                "bad bleed in single logo" => me.bad.single = value == "yes",
                "bad bleed buttons stay" => me.bad.follow = value == "yes",
                "auto fix when" => {
                    let all = [AutoFix::Pressed, AutoFix::Ahead, AutoFix::All];
                    me.bad.auto = all.into_iter().find(|way| way.name() == value).unwrap_or(me.bad.auto);
                }
                "bad bleed width" => {
                    let width = value.parse().ok().filter(|width: &f32| width.is_finite());
                    me.bad.width = width.unwrap_or(me.bad.width).max(BadBar::NARROWEST);
                }
                "close-ups" => me.bad.close_ups = value.parse().unwrap_or(me.bad.close_ups).min(BadBar::MOST_CLOSE_UPS),
                "close-up size" => {
                    let size = value.parse().ok().filter(|size: &f32| size.is_finite());
                    me.bad.close_up = size.unwrap_or(me.bad.close_up).clamp(*BadBar::CLOSE_UP.start(), *BadBar::CLOSE_UP.end());
                }
                "whole logo size" => {
                    let size = value.parse().ok().filter(|size: &f32| size.is_finite());
                    me.bad.whole = size.unwrap_or(me.bad.whole).clamp(*BadBar::WHOLE.start(), *BadBar::WHOLE.end());
                }
                _ => {}
            }
        }
        if let Some(at) = own_theme.filter(|at| *at < me.own_themes.len()) {
            me.theme = Chosen::Own(at);
        }
        // Add bleed keeps only files with alignment marks now, so the settings that were their
        // own are its settings.
        if let Some(own) = me.saving.marked.take() {
            let saving = &mut me.saving;
            (saving.bleed, saving.apart, saving.apart_files, saving.keep_vector) = (own.output, own.apart, own.apart_files, own.keep_vector);
            me.bleed_width = own.bleed;
        }
        // Settings from before these had keys may already use them.
        let keys = [Key::C, Key::S, Key::E, Key::B, Key::A, Key::F, Key::K].map(Hold::Key);
        for at in 0..5 {
            let all = [me.original, me.path, me.clean, me.smooth, me.auto, me.before, me.skip];
            if all[..at + 2].contains(&all[at + 2]) {
                let free = keys.into_iter().find(|key| !all.contains(key)).unwrap_or(all[at + 2]);
                *[&mut me.clean, &mut me.smooth, &mut me.auto, &mut me.before, &mut me.skip][at] = free;
            }
        }
        me
    }

    fn to_text(&self) -> String {
        let yes_no = |on| if on { "yes" } else { "no" };
        let saving = &self.saving;
        let [width, height] = self.window.size;
        let lines = [
            ("sizes divided", yes_no(self.divided)),
            ("bleed for every size", yes_no(self.every_size)),
            ("vector smallest detail", &self.vector_smallest.to_string()),
            ("last size keeps original size", yes_no(self.last_size_original)),
            ("hide saving", &self.hide_saving.map(yes_no).join(" ")),
            ("mail summary", yes_no(self.mail_summary)),
            ("mail removes background", yes_no(self.mail_no_background)),
            ("background inside too", yes_no(self.background_inside)),
            ("remember removed files", yes_no(self.remember_removed)),
            ("bleed width", &self.bleed_width.to_string()),
            ("mail summary leaves out", &self.mail_leaves_out.iter().map(|field| field.key()).collect::<Vec<_>>().join(" ")),
            ("keep vector", yes_no(saving.keep_vector)),
            ("single keep vector", yes_no(saving.keep_vector_single)),
            ("files width", &self.files_width.to_string()),
            ("version seen", &self.seen_version),
            ("look for updates", yes_no(self.look_for_updates)),
            ("merge spacing", &self.merge_gap.to_string()),
            ("merge way", self.merge_way.name()),
            ("new logo sizes", &self.new_logos.count.to_string()),
            ("vector as image", yes_no(saving.as_image)),
            ("each logo apart", yes_no(saving.apart)),
            ("each logo apart as files", yes_no(saving.apart_files)),
            ("single each logo apart", yes_no(saving.apart_single)),
            ("single each logo apart as files", yes_no(saving.apart_single_files)),
            ("keep rgb", yes_no(saving.keep_rgb)),
            ("pms 100 is white", yes_no(saving.pms_100_white)),
            ("grouped", yes_no(saving.grouped)),
            ("bleed ending", &saving.bleed_ending),
            ("mask ending", &saving.mask_ending),
            ("original ending", &saving.original_ending),
            ("together ending", &saving.together_ending),
            ("mask dots", yes_no(saving.line_up.dots)),
            ("mask frame", yes_no(saving.line_up.frame)),
            ("mask only with marks", yes_no(saving.line_up.only_marked)),
            ("original", self.original.name()),
            ("path", self.path.name()),
            ("clean edge", self.clean.name()),
            ("skip edge", self.skip.name()),
            ("smooth bleed", self.smooth.name()),
            ("auto fix", self.auto.name()),
            ("before fix", self.before.name()),
            ("behind path", self.behind_path.name()),
            ("background", &self.backdrop.brightness.to_string()),
            ("background solid", yes_no(self.backdrop.solid)),
            ("background colour", &to_hex(self.backdrop.colour)),
            ("window", &format!("{width}x{height}")),
            ("maximised", yes_no(self.window.maximised)),
            ("window place", &self.window.place.map_or(String::new(), |[x, y]| format!("{x}x{y}"))),
            ("bad bleed shown", yes_no(self.bad.shown)),
            ("bad bleed in single logo", yes_no(self.bad.single)),
            ("bad bleed buttons stay", yes_no(self.bad.follow)),
            ("auto fix when", self.bad.auto.name()),
            ("bad bleed width", &self.bad.width.to_string()),
            ("close-ups", &self.bad.close_ups.to_string()),
            ("close-up size", &self.bad.close_up.to_string()),
            ("whole logo size", &self.bad.whole.to_string()),
        ];
        let mut text: String = lines.iter().map(|(key, value)| format!("{key}={value}\n")).collect();
        for (key, on) in saving.output_options() {
            text.push_str(&format!("{key}={}\n", yes_no(on)));
        }
        if let Some(mut own) = saving.marked {
            text.push_str("marked=yes\n");
            let more = [("apart", own.apart), ("apart as files", own.apart_files), ("remove marks", own.no_marks), ("keep vector", own.keep_vector)];
            for (name, on) in more {
                text.push_str(&format!("marked {name}={}\n", yes_no(on)));
            }
            text.push_str(&format!("marked bleed width={}\n", own.bleed));
            for (on, name) in own.output.options().into_iter().zip(OPTIONS) {
                text.push_str(&format!("marked {name}={}\n", yes_no(*on)));
            }
        }
        for size in self.new_logos.sizes {
            text.push_str(&format!("new logo size={}\n", size.to_text()));
        }
        for (made, ending) in Made::ALL.iter().zip(&saving.made_endings) {
            text.push_str(&format!("{}={ending}\n", made.key()));
        }
        for (name, folder) in ["folder for bleed", "folder for single logos", "folder for vectors"].iter().zip(&saving.own_folders) {
            if let Some(folder) = folder {
                text.push_str(&format!("{name}={}\n", folder.display()));
            }
        }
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
        for preset in &self.presets {
            text.push_str(&format!("single preset={}\n", preset.to_text()));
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
            every_size: true,
            vector_smallest: 0.15,
            files_width: 300.0,
            seen_version: "1.9.1".into(),
            look_for_updates: false,
            merge_gap: 2.5,
            last_size_original: true,
            hide_saving: [true, false, true],
            mail_summary: false,
            mail_no_background: false,
            background_inside: true,
            remember_removed: true,
            bleed_width: 1.5,
            mail_leaves_out: vec![crate::mail_sum::Field::Amount, crate::mail_sum::Field::Address],
            merge_way: crate::merge::Arrange::Tallest,
            new_logos: NewLogos {
                count: 3,
                sizes: [
                    NewSize { fixed: true, tall: false, cm: 10.5, bleed: 1.2 },
                    NewSize { fixed: true, tall: true, cm: 20.0, bleed: 0.6 },
                    NewSize { fixed: false, tall: false, cm: 5.0, bleed: 0.1 },
                    NewSize { fixed: false, tall: true, cm: 2.5, bleed: 10.0 },
                ],
            },
            saving: Saving {
                bleed: Output { bleed: false, original: true, together: true, trim: true, close: true, ..Output::BOTH },
                single: Output { mask: false, original: true, together: true, original_apart: true, path: true, ..Output::BOTH },
                original_ending: " first".into(),
                vector: Output { bleed: true, mask: false, together: true, ..Output::BOTH },
                as_image: true,
                apart: true,
                apart_files: true,
                apart_single: true,
                apart_single_files: false,
                keep_rgb: true,
                pms_100_white: true,
                keep_vector: true,
                keep_vector_single: true,
                marked: Some(Marked {
                    output: Output { mask: false, together: true, ..Output::BOTH },
                    apart: true,
                    apart_files: false,
                    bleed: 2.5,
                    no_marks: true,
                    keep_vector: false,
                }),
                folder: Some(r"D:\Trykk = klar\æøå".into()),
                own_folders: [None, Some(r"E:\En = logo".into()), None],
                grouped: true,
                bleed_ending: String::new(),
                mask_ending: " = maske ".into(),
                together_ending: "_alt".into(),
                made_endings: Made::ALL.map(|made| match made {
                    Made::Turned => " snudd".to_owned(),
                    made => made.first_ending().to_owned(),
                }),
                line_up: LineUp { dots: false, frame: true, only_marked: true },
            },
            original: Hold::Key(Key::Q),
            path: Hold::Mouse(PointerButton::Extra1),
            clean: Hold::Key(Key::S),
            skip: Hold::Key(Key::Z),
            smooth: Hold::Mouse(PointerButton::Middle),
            auto: Hold::Key(Key::F),
            before: Hold::Key(Key::V),
            behind_path: Behind::Nothing,
            backdrop: Backdrop { brightness: 0.25, solid: true, colour: [12, 200, 255] },
            theme: Chosen::Own(1),
            own_themes: ["Natt", "Dag = lys"]
                .map(|name| Own { name: name.into(), colours: [[1, 2, 3], [4, 5, 6], [7, 8, 9], [250; 3], [0; 3]] })
                .into(),
            presets: vec![
                Preset { name: "Sørhaug = 2 lag".into(), output: Output { together: true, path: true, ..Output::BOTH }, apart: false, apart_files: false, keep_vector: true },
                Preset { name: "Bare maske".into(), output: Output { bleed: false, trim: true, close: true, ..Output::BOTH }, apart: true, apart_files: true, keep_vector: false },
            ],
            window: Window { size: [1300.5, 900.0], maximised: true, place: Some([-8.0, 120.0]) },
            bad: BadBar { shown: false, single: true, width: 512.5, follow: false, auto: AutoFix::All, close_ups: 3, close_up: 150.0, whole: 90.0 },
        };
        // Settings of their own for files with alignment marks, from before Add bleed kept
        // only those, become its settings.
        let own = settings.saving.marked.expect("the test has them");
        let mut now = settings.clone();
        now.saving.marked = None;
        (now.saving.bleed, now.saving.apart, now.saving.apart_files, now.saving.keep_vector) = (own.output, own.apart, own.apart_files, own.keep_vector);
        now.bleed_width = own.bleed;
        assert_eq!(Settings::parse(&settings.to_text()), now);
        assert_eq!(Settings::parse(&now.to_text()), now);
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
        assert_eq!(Settings::parse("background=7").backdrop.brightness, 1.0);
        // Those from before every mode had the same choices.
        let old = Settings::parse("bleed=no\nsingle original=yes\nsingle without space=no\nvector together=yes\nclose saved=yes").saving;
        assert!(!old.bleed.bleed && old.bleed.close && old.vector.together && old.vector.close);
        assert_eq!(old.single, Output { original: true, close: true, ..Output::BOTH });
        assert_eq!(Settings::parse("new logo sizes=9\nnew logo size=tall x 2").new_logos, NewLogos { count: 4, ..Default::default() });
        // A preset that is broken is left out, and one puts its settings in place of those of Single logo.
        assert!(Settings::parse("single preset=yyn Kort\nsingle preset=yynnnnnnnnn  \nsingle preset=").presets.is_empty());
        let preset = &settings.presets[1];
        let mut saving = Saving::default();
        preset.apply(&mut saving);
        assert_eq!((saving.single, saving.apart_single, saving.apart_single_files, saving.keep_vector_single), (preset.output, true, true, false));
        assert_eq!(saving.bleed, Saving::default().bleed);
        assert_eq!(preset.about(), "Mask, each logo as a separate file, no empty space around it");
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
        set_save_name(Path::new(r"C:\jobb\IMG_2231.pdf"), "  Sørhaug: logo  ");
        assert_eq!(saving.place(Path::new(r"C:\jobb\IMG_2231.pdf"), " bleed", 1), Path::new(r"C:\jobb\Sørhaug logo bleed.pdf"));
        set_save_name(Path::new(r"C:\jobb\IMG_2231.pdf"), "IMG_2231");
        assert_eq!(save_name(Path::new(r"C:\jobb\IMG_2231.pdf")), None);
        saving.grouped = true;
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"C:\jobb\del 1\del 1 bleed.pdf"));
        saving.folder = Some(r"D:\ut".into());
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"D:\ut\del 1\del 1 bleed.pdf"));
        saving.grouped = false;
        assert_eq!(saving.place(art, " bleed", 1), Path::new(r"D:\ut\del 1 bleed.pdf"));
        saving.own_folders[1] = Some(r"E:\en".into());
        assert_eq!(saving.for_mode(1).place(art, " bleed", 1), Path::new(r"E:\en\del 1 bleed.pdf"));
        assert_eq!(saving.for_mode(2).place(art, " bleed", 1), Path::new(r"D:\ut\del 1 bleed.pdf"));
    }
}
