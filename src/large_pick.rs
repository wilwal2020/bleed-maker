//! Asks how small sheets go on large ones, before those are made.

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use eframe::egui::{
    self, Align, Button, CursorIcon, DragValue, Frame, Layout, Margin, Modal, Rect, RichText, ScrollArea, Sense, Spinner, Stroke, StrokeKind,
    TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::{
    large::{self, LARGE, Pair, Small},
    look::{self, bold, look},
    pages::To,
    parts::{file_name, primary},
    paste,
    settings::{Backdrop, short_name},
    transfer, zip,
};

/// Small sheets that came in together.
pub struct Found {
    pub small: Vec<Small>,
    /// Large sheets in one colour that came with them, which are left as they are.
    pub ready: Vec<PathBuf>,
}

struct Sheet {
    pair: [usize; 2],
    /// How many there should be, if that was changed by hand.
    own: Option<u32>,
}

/// Where the date in the names is from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Mail,
    /// The name of a file, or of the zip file or folder it is in.
    Name,
    /// There was no other.
    Today,
    Typed,
}

struct Open {
    found: Found,
    to: To,
    counts: Vec<Option<u32>>,
    sheets: Vec<Sheet>,
    /// Can be empty, and is left out of the names then.
    date: String,
    source: Source,
    /// The small sheet that was clicked: its large sheet and the side.
    picked: Option<[usize; 2]>,
    making: bool,
    problem: Option<String>,
}

pub enum Done {
    Cancel,
    /// Adds the files as they came.
    Plain(Vec<PathBuf>, To),
    /// Makes the sheets in this folder.
    Make(Vec<Pair>, PathBuf, To),
}

#[derive(Default)]
pub struct LargePick {
    waiting: VecDeque<Open>,
}

/// Where the large sheets of these files go: next to them, or next to the zip file they came
/// in, and to Downloads if they are from a mail.
fn folder_for(file: &Path) -> PathBuf {
    let from = zip::taken_from(file).unwrap_or_else(|| file.to_owned());
    match from.parent() {
        Some(folder) if !paste::is_pasted(&from) => folder.to_owned(),
        _ => transfer::downloads(),
    }
}

impl Open {
    fn new(mut found: Found, to: To) -> Self {
        found.small.sort_by_key(|small| file_name(&small.file).to_lowercase());
        let counts: Vec<Option<u32>> = found.small.iter().map(|small| small.count).collect();
        let sheets = large::pairs(&counts).into_iter().map(|pair| Sheet { pair, own: None }).collect();
        let files: Vec<PathBuf> = found.small.iter().map(|small| small.file.clone()).collect();
        let (date, source) = transfer::date_in_names(&files).map_or_else(|| (transfer::today(), Source::Today), |date| (date, Source::Name));
        Self { found, to, counts, sheets, date, source, picked: None, making: false, problem: None }
    }

    fn count(&self, at: usize) -> Option<u32> {
        let sheet = &self.sheets[at];
        sheet.own.or_else(|| large::needed(sheet.pair, &self.counts))
    }

    fn name(&self, at: usize) -> String {
        let count = self.count(at).map_or("?".into(), |count| count.to_string());
        let date = match () {
            () if self.date.is_empty() => String::new(),
            () if transfer::is_date(&self.date) => format!("{} - ", self.date),
            () => "… - ".into(),
        };
        format!("{date}Ark {} - {count} stk", at + 1)
    }

    /// What is on a sheet, and whether something is odd about it.
    fn about(&self, at: usize) -> (String, bool) {
        let [a, b] = self.sheets[at].pair;
        let name = |at: usize| short_name(&self.found.small[at].file);
        let sheets = |count: u32| if count == 1 { "1 sheet".to_owned() } else { format!("{count} sheets") };
        match (self.counts[a], self.counts[b]) {
            (Some(count), _) if a == b => (format!("{} twice, for {}", name(a), sheets(count)), false),
            (None, _) if a == b => (format!("{} twice. How many isn't written on it", name(a)), true),
            (Some(one), Some(other)) if one == other => (format!("{} + {}, {} each", name(a), name(b), sheets(one)), false),
            (Some(one), Some(other)) => (format!("{} needs {one} and {} needs {other}", name(a), name(b)), true),
            _ => (format!("{} + {}. How many isn't written on both", name(a), name(b)), true),
        }
    }

    /// Clicks a small sheet. The second one that is clicked changes places with the first.
    fn click(&mut self, place: [usize; 2]) {
        let Some(first) = self.picked.take() else {
            self.picked = Some(place);
            return;
        };
        let [one, other] = [first, place].map(|[sheet, side]| self.sheets[sheet].pair[side]);
        self.sheets[first[0]].pair[first[1]] = other;
        self.sheets[place[0]].pair[place[1]] = one;
        if first[0] != place[0] && one != other {
            // They may be needed in other numbers now.
            [first, place].into_iter().for_each(|[sheet, _]| self.sheets[sheet].own = None);
        }
    }

    /// What has to be done before the sheets can be made.
    fn missing(&self) -> Option<&'static str> {
        match () {
            () if !self.date.is_empty() && !transfer::is_date(&self.date) => Some("Type a whole date, such as 23122026, or none"),
            () if (0..self.sheets.len()).any(|at| self.count(at).is_none()) => Some("Choose how many are needed of each sheet first"),
            () => None,
        }
    }

    fn make(&self) -> Done {
        let file = |at: usize| self.found.small[at].file.clone();
        let pairs = self.sheets.iter().enumerate().map(|(at, sheet)| Pair { files: sheet.pair.map(file), name: self.name(at) }).collect();
        Done::Make(pairs, folder_for(&file(0)), self.to.clone())
    }

    fn all(&self) -> Vec<PathBuf> {
        self.found.small.iter().map(|small| small.file.clone()).chain(self.found.ready.iter().cloned()).collect()
    }

    fn show(&mut self, ui: &mut Ui, high: f32, backdrop: Backdrop) -> Option<Done> {
        // The mail can be read after the files.
        if matches!(self.source, Source::Name | Source::Today)
            && let Some(date) = transfer::date_for(&self.all())
        {
            (self.date, self.source) = (date, Source::Mail);
        }
        let mut done = None;
        let look = look(ui);
        let (small, large) = (self.found.small.len(), self.sheets.len());
        ui.label(bold("Make large sheets", 19.0));
        let sheets = if small == 1 { "1 small sheet goes".to_owned() } else { format!("{small} small sheets go") };
        let hint = if small > 1 { ". Click two small sheets to swap them" } else { "" };
        ui.label(RichText::new(format!("{sheets} on {large} large {}{hint}", if large == 1 { "one" } else { "ones" })).weak());
        ui.add_space(12.0);
        ui.add_enabled_ui(!self.making, |ui| {
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::left_to_right(Align::Center), |ui| {
                let label = ui.label("Date in the names");
                let field = TextEdit::singleline(&mut self.date).char_limit(8).desired_width(90.0).hint_text("23122026");
                let changed = ui.add(field).labelled_by(label.id).changed();
                if changed {
                    self.date.retain(|c| c.is_ascii_digit());
                    self.source = Source::Typed;
                }
                match self.source {
                    Source::Mail => _ = ui.label(RichText::new("From the mail").weak()),
                    Source::Name => _ = ui.label(RichText::new("From the name of the files").weak()),
                    Source::Today => _ = ui.label("Today's date. Change it if the order has another"),
                    Source::Typed if self.date.is_empty() => _ = ui.label(RichText::new("The names get no date").weak()),
                    Source::Typed if self.date.len() == 8 && !transfer::is_date(&self.date) => _ = ui.label(RichText::new("This isn't a date").color(look.streak)),
                    Source::Typed => {}
                }
            });
            ui.add_space(12.0);
            ScrollArea::vertical().max_height(high.max(200.0)).auto_shrink([false, true]).show(ui, |ui| {
                const GAP: f32 = 14.0;
                let wide = ((ui.available_width() - 2.0 * GAP) / 3.0).floor();
                ui.spacing_mut().item_spacing = vec2(GAP, GAP);
                for row in (0..large).collect::<Vec<_>>().chunks(3) {
                    ui.horizontal_top(|ui| {
                        for &at in row {
                            ui.allocate_ui_with_layout(vec2(wide, 0.0), Layout::top_down(Align::Min), |ui| {
                                ui.set_width(wide);
                                ui.spacing_mut().item_spacing.y = 4.0;
                                self.sheet(ui, at, wide, backdrop);
                            });
                        }
                    });
                }
            });
        });
        if !self.found.ready.is_empty() {
            ui.add_space(10.0);
            // Only as wide as the window with the sheets.
            let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(line, 0.0, look.line);
            ui.add_space(8.0);
            let text = match self.found.ready.len() {
                1 => "1 file is a large sheet already and is left as it is".to_owned(),
                many => format!("{many} files are large sheets already and are left as they are"),
            };
            ui.label(text);
            let names: Vec<String> = self.found.ready.iter().map(|file| file_name(file)).collect();
            ui.add(egui::Label::new(RichText::new(names.join(", ")).weak()).wrap());
        }
        if let Some(problem) = &self.problem {
            ui.add_space(8.0);
            ui.add(egui::Label::new(RichText::new(problem).color(look.streak)).wrap());
        }
        ui.add_space(14.0);
        let row = vec2(ui.available_width(), 36.0);
        ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
            let plain = Button::new("Add the files without this").min_size(vec2(0.0, 36.0));
            if ui.add_enabled(!self.making, plain).on_hover_text("Adds all of the files to the list as they came").clicked() {
                done = Some(Done::Plain(self.all(), self.to.clone()));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let text = if large == 1 { "Make 1 sheet".to_owned() } else { format!("Make {large} sheets") };
                let missing = self.missing();
                let button = ui.add_enabled(!self.making && missing.is_none(), primary(ui, &text).min_size(vec2(130.0, 36.0)));
                let folder = self.found.small.first().map(|small| folder_for(&small.file)).unwrap_or_default();
                let button = button.on_hover_text(format!("Saves them in {} and adds them to the list", folder.display()));
                let button = button.on_disabled_hover_text(missing.unwrap_or("They are being made"));
                let enter = !self.making && missing.is_none() && !ui.ctx().text_edit_focused() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if button.clicked() || enter {
                    done = Some(self.make());
                }
                if ui.add_enabled(!self.making, Button::new("Cancel").min_size(vec2(90.0, 36.0))).clicked() {
                    done = Some(Done::Cancel);
                }
                match () {
                    () if self.making => _ = ui.add(Spinner::new().size(18.0)),
                    () if missing.is_some() => _ = ui.label(RichText::new(missing.unwrap_or_default()).weak()),
                    () => {}
                }
            });
        });
        done
    }

    /// One large sheet with its name, what is on it and how many there should be.
    fn sheet(&mut self, ui: &mut Ui, at: usize, wide: f32, backdrop: Backdrop) {
        let look = look(ui);
        let scale = wide / LARGE[0] as f32;
        let (place, _) = ui.allocate_exact_size(vec2(wide, LARGE[1] as f32 * scale), Sense::hover());
        let paper = look::flat_backdrop(backdrop);
        ui.painter().rect_filled(place, 0.0, paper);
        // The marks, as large as they have to be to be seen.
        let is_bright = paper.r() > 127;
        let ink = if is_bright { egui::Color32::BLACK } else { egui::Color32::WHITE };
        for [x, y, size_x, size_y] in large::marks_at() {
            let middle = place.min + vec2(x as f32, (LARGE[1] - y) as f32) * scale;
            let size = (vec2(size_x as f32, size_y as f32) * scale).max(Vec2::splat(2.0));
            ui.painter().rect_filled(Rect::from_center_size(middle, size), 0.0, ink);
        }
        for side in 0..2 {
            let small = &self.found.small[self.sheets[at].pair[side]];
            let thumb = &small.thumb;
            // As large as it is, in points: the pictures are all of a small sheet.
            let size = thumb.size() * (1275.59 / thumb.size().y) * scale;
            let [x, y] = large::middle_of(side);
            let spot = Rect::from_center_size(place.min + vec2(x as f32, (LARGE[1] - y) as f32) * scale, size);
            let response = ui.interact(spot, ui.scope_id().with(("small sheet", at, side)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            let chosen = self.picked == Some([at, side]);
            let name = file_name(&small.file);
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, format!("{name} on sheet {}", at + 1)));
            ui.painter().image(thumb.texture(ui.ctx()).id(), spot, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), egui::Color32::WHITE);
            let line = match () {
                () if chosen => Stroke::new(3.0, look.accent),
                () if response.hovered() || response.has_focus() => Stroke::new(1.0, look.accent),
                () => Stroke::NONE,
            };
            ui.painter().rect_stroke(spot, 0.0, line, StrokeKind::Inside);
            let hint = if self.picked.is_some() && !chosen { "Click to swap with this one" } else { &name };
            if response.on_hover_text(hint).clicked() {
                self.click([at, side]);
            }
        }
        ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, look.edge), StrokeKind::Outside);
        ui.add_space(4.0);
        ui.add(egui::Label::new(bold(&self.name(at), 13.5)).truncate());
        let (about, odd) = self.about(at);
        let about = RichText::new(about);
        ui.add(egui::Label::new(if odd { about.color(look.streak) } else { about.weak() }).wrap());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let now = self.count(at);
            let mut count = now.unwrap_or(0);
            let less = ui.add_enabled(count > 1, Button::new("−").min_size(vec2(28.0, 28.0))).on_hover_text("One less").clicked();
            let field = DragValue::new(&mut count).range(0..=9999).speed(0.1).suffix(" stk");
            let field = field.custom_formatter(|value, _| if value == 0.0 { "?".into() } else { format!("{value:.0}") });
            ui.add(field.update_while_editing(false)).on_hover_text("How many of this sheet are needed. It goes in the name");
            let more = ui.add(Button::new("+").min_size(vec2(28.0, 28.0))).on_hover_text("One more").clicked();
            count = count.saturating_sub(u32::from(less)) + u32::from(more);
            if count > 0 && Some(count) != now {
                self.sheets[at].own = Some(count);
            }
        });
    }
}

impl LargePick {
    pub fn ask(&mut self, found: Found, to: To) {
        self.waiting.push_back(Open::new(found, to));
    }

    pub fn is_asking(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// What came of making the sheets. Those that worked close the window.
    pub fn made(&mut self, problem: Option<String>) {
        match problem {
            None => _ = self.waiting.pop_front(),
            Some(why) => {
                if let Some(open) = self.waiting.front_mut() {
                    (open.making, open.problem) = (false, Some(why));
                }
            }
        }
    }

    pub fn show(&mut self, ui: &Ui, backdrop: Backdrop) -> Option<Done> {
        let open = self.waiting.front_mut()?;
        let room = ui.ctx().content_rect().size();
        let frame = Frame::new().fill(look(ui).panel).stroke(Stroke::new(1.0, look(ui).edge)).inner_margin(Margin::same(20));
        let shown = Modal::new(egui::Id::unique("large sheets")).frame(frame).show(ui.ctx(), |ui| {
            ui.set_width((room.x - 160.0).clamp(400.0, 860.0));
            open.show(ui, room.y - 330.0, backdrop)
        });
        let done = match shown.inner {
            None if shown.should_close() && !open.making => Some(Done::Cancel),
            done => done,
        }?;
        if let Done::Make(..) = done {
            (open.making, open.problem) = (true, None);
        } else {
            self.waiting.pop_front();
        }
        Some(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Mode, sheet::Sheet as Drawing, thumb::Thumb};

    fn open(all: &[(&str, Option<u32>)]) -> Open {
        let thumb = || Thumb::of_page(&Drawing::new(90, 128));
        let small = all.iter().map(|&(name, count)| Small { file: PathBuf::from(format!("C:/artwork/{name}.ai")), count, thumb: thumb() }).collect();
        Open::new(Found { small, ready: Vec::new() }, To { mode: Mode::Bleed, sizes: Vec::new(), from_mail: false })
    }

    fn names(open: &Open) -> Vec<String> {
        (0..open.sheets.len()).map(|at| open.name(at)).collect()
    }

    #[test]
    fn sheets_are_swapped_and_counted() {
        let mut all = open(&[("Torden", Some(15)), ("fjell", Some(15)), ("Havet", Some(15)), ("Kometen", Some(15)), ("Nordlys", Some(15))]);
        // Without a mail it is today, so that they can be made.
        assert_eq!((all.source, all.missing()), (Source::Today, None));
        assert_eq!(all.name(0), format!("{} - Ark 1 - 15 stk", transfer::today()));
        all.date = "2312".into();
        assert_eq!(all.missing(), Some("Type a whole date, such as 23122026, or none"));
        all.date.clear();
        assert_eq!((all.name(0).as_str(), all.missing()), ("Ark 1 - 15 stk", None));
        all.date = "23122026".into();
        assert_eq!(names(&all), ["23122026 - Ark 1 - 15 stk", "23122026 - Ark 2 - 15 stk", "23122026 - Ark 3 - 8 stk"]);
        assert_eq!(all.about(0), ("fjell + Havet, 15 sheets each".into(), false));
        assert_eq!(all.about(2), ("Torden twice, for 15 sheets".into(), false));
        // The left one of the first changes places with the right one of the second.
        all.sheets[0].own = Some(20);
        all.click([0, 0]);
        assert_eq!(all.count(0), Some(20));
        all.click([1, 1]);
        assert_eq!((all.about(0).0, all.about(1).0), ("Nordlys + Havet, 15 sheets each".into(), "Kometen + fjell, 15 sheets each".into()));
        assert_eq!((all.count(0), all.picked), (Some(15), None));
        // Clicking one twice changes nothing.
        all.click([1, 0]);
        all.click([1, 0]);
        assert_eq!(all.about(1).0, "Kometen + fjell, 15 sheets each");
        let Done::Make(pairs, folder, _) = all.make() else { panic!() };
        assert_eq!((pairs.len(), folder), (3, PathBuf::from("C:/artwork")));
        assert!(pairs[2].files[0] == pairs[2].files[1]);
    }

    #[test]
    fn other_counts_are_told() {
        let mut all = open(&[("a", Some(20)), ("b", Some(25)), ("c", Some(20)), ("d", None)]);
        all.date = "23122026".into();
        assert_eq!(names(&all), ["23122026 - Ark 1 - 20 stk", "23122026 - Ark 2 - 13 stk", "23122026 - Ark 3 - ? stk"]);
        assert_eq!(all.missing(), Some("Choose how many are needed of each sheet first"));
        all.sheets[2].own = Some(4);
        assert_eq!(all.missing(), None);
        all.click([0, 1]);
        all.click([1, 0]);
        assert_eq!(all.about(0), ("a needs 20 and b needs 25".into(), true));
        assert_eq!((all.count(0), all.count(1)), (Some(25), Some(25)));
    }
}
