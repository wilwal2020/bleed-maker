//! The bar on the right, with every logo from every file whose bleed looks bad.
//! Each can be moved around and zoomed by itself, and has its own sliders.

use std::sync::Arc;

use eframe::egui::{
    self, Align, Button, CursorIcon, Frame, Label, Layout, Margin, RichText, ScrollArea, Spinner, Stroke, Ui, Vec2, vec2,
};

use crate::{
    App, Item, SIDE, Shown, Tool, WHOLE_SHEET, auto_button,
    bleed::Fix,
    fix_controls, fix_for, is_found,
    look::{self, bold, look, number},
    parts::{Canvas, Status, View, file_name},
    picture::Picture,
    set_fix,
    settings::{BadBar, Settings},
    sheet::DPI,
    stamp,
    worker::{Command, CutOut, ForLogo, Suspect},
};

/// What the rest of the window needs at least.
const OTHERS: f32 = SIDE + 608.0;
/// From how many pixels of streaks in one spot it is clear that the bleed is bad.
const CLEAR: f32 = 75.0;
/// How many pixels the pictures of logos that are out of view may have.
const KEEP: f32 = 40e6;
/// Height of the buttons for a logo that cover the bottom of the sheet, in points.
const BUTTONS: f32 = 135.0;
/// How far the list scrolls for what is one line elsewhere: for a notch of the mouse
/// wheel, and on a touchpad.
const FAST: f32 = 3.5;
const FAST_TOUCHPAD: f32 = 1.5;
/// How much of the sheet to show around a bad spot, in pixels.
const AROUND_SPOT: f32 = 320.0;

/// A logo in the bar.
pub struct Card {
    suspect: Arc<Suspect>,
    shown: Option<Alone>,
    view: View,
    /// Whether the user finds its bleed fine.
    hidden: bool,
    in_view: bool,
    #[cfg(test)]
    place: Option<egui::Rect>,
    /// When it was last in view.
    seen: u64,
}

/// The logo by itself, with this much bleed and this fix.
struct Alone {
    bleed: f32,
    fix: Fix,
    corner: Vec2,
    picture: Picture,
}

impl Card {
    pub fn new(suspect: Suspect) -> Self {
        Self {
            suspect: Arc::new(suspect),
            shown: None,
            view: WHOLE_SHEET,
            hidden: false,
            in_view: false,
            #[cfg(test)]
            place: None,
            seen: 0,
        }
    }

    /// Where it was drawn.
    #[cfg(test)]
    pub fn place(&self) -> egui::Rect {
        self.place.expect("it was drawn")
    }

    #[cfg(test)]
    pub fn zoom(&self) -> Option<f32> {
        self.view.zoom
    }

    /// How far the bleed above the logo, at this many pixels from the left of
    /// the sheet, is from the colour 60 pixels to the left of there.
    #[cfg(test)]
    pub fn colours_above(&self, x: usize) -> i32 {
        let shown = self.shown.as_ref().expect("it was made");
        let preview = shown.picture.preview();
        let sheet = preview.sheet();
        let (left, top) = (x - shown.corner.x as usize, 97 - shown.corner.y as usize);
        let [one, other] = [left, left - 60].map(|x| sheet.pixels[top * sheet.width + x]);
        (0..4).map(|i| (i32::from(one[i]) - i32::from(other[i])).abs()).sum()
    }

    pub fn logo(&self) -> usize {
        self.suspect.bad.logo
    }

    pub fn suspect(&self) -> Arc<Suspect> {
        self.suspect.clone()
    }

    pub fn show_now(&mut self, bleed: f32, fix: Fix, new: CutOut) {
        let corner = vec2(new.corner[0] as f32, new.corner[1] as f32);
        if let Some(old) = &self.shown {
            // More bleed needs more room, which moves the logo.
            self.view.middle += old.corner - corner;
        }
        self.shown = Some(Alone { bleed, fix, corner, picture: Picture::new(new.preview) });
    }

    fn is_listed(&self, limit: f32) -> bool {
        !self.hidden && self.suspect.bad.score >= limit
    }

    fn is_clear(&self) -> bool {
        self.suspect.bad.score >= CLEAR
    }

    fn is_current(&self, bleed: f32, fixes: &[Fix]) -> bool {
        let fix = fix_for(fixes, self.logo());
        self.shown.as_ref().is_some_and(|shown| shown.bleed == bleed && shown.fix == fix)
    }

    /// Height for each point of width.
    fn shape(&self) -> f32 {
        let [left, top, right, bottom] = self.suspect.bad.area.map(|v| v as f32);
        ((bottom - top) / (right - left)).clamp(0.4, 1.1)
    }
}

/// What was pressed at a logo.
enum Pressed {
    ShowOnSheet,
    AutoFix,
    Hide,
}

impl App {
    /// How many logos the bar has.
    pub fn count_cards(&self) -> usize {
        self.cards().filter(|card| card.is_listed(self.limit())).count()
    }

    fn cards(&self) -> impl Iterator<Item = &Card> {
        self.items.iter().flat_map(|item| item.cards.iter().flatten())
    }

    pub fn limit(&self) -> f32 {
        if self.less_clear { 0.0 } else { CLEAR }
    }

    /// Makes the picture of a logo in view that looks different by now.
    pub fn make_card(&mut self) {
        if !self.settings.bad.shown || self.cutting {
            return;
        }
        for item in &self.items {
            let cards = item.cards.iter().flatten().filter(|card| card.in_view && !card.hidden);
            for card in cards.filter(|card| !card.is_current(self.wanted, &item.fixes)) {
                let fix = fix_for(&item.fixes, card.logo());
                let (file, suspect) = (item.path.clone(), card.suspect.clone());
                self.cutting = true;
                let _ = self.cuts.send(ForLogo::CutOut { file, bleed: self.wanted, suspect, fix });
                return;
            }
        }
    }

    /// Looks for bad bleed in a file there is no room for, and makes its picture for
    /// the list. It is closed again.
    pub fn look_at_next(&mut self) {
        let next = self.items.iter_mut().find(|item| item.is_unknown());
        if let Some(item) = next {
            item.stamp = stamp(&item.path);
            self.opening = Some(item.path.clone());
            let _ = self.commands.send(Command::Look { file: item.path.clone() });
        }
    }

    pub fn show_bad_bar(&mut self, ui: &mut Ui) {
        self.on_bar = false;
        if !self.settings.bad.shown {
            return;
        }
        let widest = (ui.ctx().content_rect().width() - OTHERS).max(BadBar::NARROWEST);
        let panel = egui::Panel::right("bad bleed")
            .resizable(true)
            .default_size(self.settings.bad.width)
            .size_range(BadBar::NARROWEST..=widest)
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin { left: 16, right: 6, top: 14, bottom: 0 }));
        let bar = panel.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            self.bar_header(ui);
            self.bar_list(ui);
        });
        let place = bar.response.rect;
        self.on_bar = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pointer| place.contains(pointer));
        // A small window only makes it narrower for now.
        if place.width() < widest - 1.0 || place.width() > self.settings.bad.width {
            self.settings.bad.width = place.width();
        }
    }

    fn bar_header(&mut self, ui: &mut Ui) {
        let count = self.count_cards();
        let size = vec2(ui.available_width(), 28.0);
        ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
            ui.label(bold("Bad bleed", 14.0));
            let text = match count {
                0 => String::new(),
                1 => "1 logo".into(),
                n => format!("{n} logos"),
            };
            let hidden = self.cards().filter(|card| card.hidden).count();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                ui.label(number(text).color(look(ui).streak));
                if hidden > 0 && ui.button(format!("Show {hidden} hidden")).clicked() {
                    for card in self.items.iter_mut().flat_map(|item| item.cards.iter_mut().flatten()) {
                        card.hidden = false;
                    }
                }
            });
        });
        let unknown = self.items.iter().filter(|item| item.is_unknown()).count();
        if unknown > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                let files = if unknown == 1 { "1 more file…".into() } else { format!("{unknown} more files…") };
                ui.label(RichText::new(format!("Checking {files}")).weak());
            });
        } else if count == 0 {
            ui.add_space(12.0);
            ui.add(Label::new(RichText::new(if self.cards().any(|card| !card.hidden) { "No clear streaks were found." } else { "No streaks were found in the bleed." }).weak()).wrap());
        }
        if count > 0 {
            let text = match &self.card {
                Some((.., tool)) => format!("Scroll to change {}, Escape when done", tool.name()),
                None if self.over_card => self.keys_for_a_logo(),
                None if self.focus.is_some() => "The wheel zooms the chosen logo".into(),
                None => "Click a logo to zoom it with the wheel".into(),
            };
            ui.add(Label::new(RichText::new(text).weak().small()).truncate());
        }
        ui.add_space(4.0);
        look::divider(ui);
    }

    fn bar_list(&mut self, ui: &mut Ui) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) && self.card.take().is_none() {
            self.focus = None;
        }
        ui.input(|i| {
            if i.pointer.delta() != Vec2::ZERO && i.smooth_scroll_delta == Vec2::ZERO {
                self.focus_ready = true;
            }
            for event in &i.events {
                if let egui::Event::MouseWheel { unit, .. } = event {
                    self.notched = *unit != egui::MouseWheelUnit::Point;
                }
            }
        });
        let limit = self.limit();
        let mut pressed = None;
        let was_over = std::mem::take(&mut self.over_card);
        let fast = if self.notched { FAST } else { FAST_TOUCHPAD };
        let area = ScrollArea::vertical().id_salt("bad bleed list").wheel_scroll_multiplier(vec2(1.0, fast));
        let list = area.auto_shrink([false, false]).show(ui, |ui| {
            let count = |app: &Self, at: usize| app.items[at].cards.as_ref().map_or(0, Vec::len);
            for at in 0..self.items.len() {
                for card in 0..count(self, at) {
                    if !self.items[at].cards.as_ref().is_some_and(|cards| cards[card].is_listed(limit)) {
                        self.leave_view(at, card);
                    }
                }
            }
            // The clear ones of every file first, then the rest.
            for clear in [true, false] {
                if !clear && !self.unclear_button(ui) {
                    break;
                }
                for at in 0..self.items.len() {
                    let mut first = true;
                    for card in 0..count(self, at) {
                        let fits = |card: &Card| card.is_listed(limit) && card.is_clear() == clear;
                        if !self.items[at].cards.as_ref().is_some_and(|cards| fits(&cards[card])) {
                            continue;
                        }
                        if std::mem::take(&mut first) {
                            ui.add_space(4.0);
                            let path = &self.items[at].path;
                            ui.add(Label::new(file_name(path)).truncate()).on_hover_text(path.display().to_string());
                            ui.add_space(1.0);
                        }
                        let id = (self.items[at].path.clone(), card);
                        if let Some(what) = ui.push_id(id, |ui| self.show_card(ui, at, card)).inner {
                            pressed = Some((at, card, what));
                        }
                        ui.add_space(6.0);
                        look::divider(ui);
                        ui.add_space(6.0);
                    }
                }
            }
        });
        let offset = list.state.clamped_offset().y;
        if self.bar_offset != offset {
            // Another logo can be under the pointer now. The wheel is not for that one.
            (self.bar_offset, self.card, self.focus_ready) = (offset, None, false);
        }
        if self.over_card != was_over {
            // The line above the list was already drawn.
            ui.ctx().request_repaint();
        }
        self.forget_old_cards();
        match pressed {
            Some((at, card, Pressed::ShowOnSheet)) => self.show_on_sheet(at, card, ui.ctx().pixels_per_point()),
            Some((at, card, Pressed::AutoFix)) => {
                if let Some(cards) = &self.items[at].cards {
                    self.start_auto_fix(at, cards[card].logo());
                }
            }
            Some((at, card, Pressed::Hide)) => {
                if let Some(cards) = &mut self.items[at].cards {
                    cards[card].hidden = true;
                }
                self.leave_view(at, card);
                (self.card, self.focus) = (None, None);
            }
            None => {}
        }
    }

    fn keys_for_a_logo(&self) -> String {
        let Settings { clean, smooth, auto, .. } = &self.settings;
        format!("{} cleans, {} smooths, {} fixes it", clean.name(), smooth.name(), auto.name())
    }

    /// The button between the clear ones and the rest. Gives whether to show those.
    fn unclear_button(&mut self, ui: &mut Ui) -> bool {
        let unclear = self.cards().filter(|card| !card.hidden && !card.is_clear()).count();
        if unclear == 0 {
            return false;
        }
        let text = match (self.less_clear, unclear) {
            (true, 1) => "Hide the less clear one".into(),
            (true, n) => format!("Hide the {n} less clear ones"),
            (false, 1) => "Show 1 less clear one".into(),
            (false, n) => format!("Show {n} less clear ones"),
        };
        ui.add_space(4.0);
        if ui.button(text).on_hover_text("Logos with a few small spots that may well be fine").clicked() {
            self.less_clear = !self.less_clear;
        }
        ui.add_space(8.0);
        self.less_clear
    }

    fn leave_view(&mut self, at: usize, card: usize) {
        if let Some(card) = self.items[at].cards.as_mut().and_then(|cards| cards.get_mut(card))
            && std::mem::take(&mut card.in_view)
            && let Some(shown) = &mut card.shown
        {
            shown.picture.leave_screen();
        }
    }

    /// Draws one logo with everything that belongs to it.
    fn show_card(&mut self, ui: &mut Ui, at: usize, number: usize) -> Option<Pressed> {
        let Item { path, status, fixes, found, cards: Some(cards), before, .. } = &mut self.items[at] else { return None };
        let card = &mut cards[number];
        let logo = card.logo();
        let mut pressed = None;

        let width = ui.available_width() - 10.0;
        let canvas = Canvas::sized(ui, vec2(width, (width * card.shape()).max(130.0)));
        let wheel = match &self.card {
            Some((file, of, tool)) if file == path && *of == logo => Some(*tool),
            _ => None,
        };
        let focused = self.focus.as_ref().is_some_and(|(file, of)| file == path && *of == logo);
        let mut switch = None;
        card.in_view = ui.is_rect_visible(canvas.space);
        #[cfg(test)]
        card.place.replace(canvas.space);
        if card.in_view {
            card.seen = ui.ctx().cumulative_frame_nr();
            ui.painter().rect_filled(canvas.space, 0.0, look::flat_backdrop(self.settings.backdrop));
            let current = card.is_current(self.wanted, fixes);
            if let Some(shown) = &mut card.shown {
                let size = shown.picture.size();
                // The wheel scrolls the list, unless this logo was clicked. With Ctrl it
                // always zooms.
                let zooms = focused && self.focus_ready && wheel.is_none() && canvas.response.contains_pointer();
                let spot = canvas.look(ui, &mut card.view, size, 16.0, zooms);
                if zooms {
                    ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
                }
                let painter = ui.painter().with_clip_rect(canvas.space);
                match before {
                    // The original is only there while the file is open.
                    Some(before) if canvas.response.contains_pointer() && canvas.held(ui, self.settings.original) => {
                        before.draw(&painter, spot.centre, spot.middle + shown.corner, spot.zoom);
                    }
                    _ => shown.picture.draw(&painter, spot.centre, spot.middle, spot.zoom),
                }
            }
            // Only if it takes a while, so that it doesn't flicker with a slider.
            let late = ui.ctx().animate_bool_with_time(ui.unique_id().with("late"), !current, 0.3);
            if card.shown.is_none() || !current && late == 1.0 {
                let corner = canvas.space.left_top() + vec2(8.0, 8.0);
                let [colour, _] = look::on_backdrop(ui, self.settings.backdrop);
                Spinner::new().color(colour).paint_at(ui, egui::Rect::from_min_size(corner, vec2(18.0, 18.0)));
            }
            let [colour, _] = look::on_backdrop(ui, self.settings.backdrop);
            if canvas.response.contains_pointer() && !self.saving {
                // The keys work here now.
                self.over_card = true;
                let line = Stroke::new(1.5, colour);
                ui.painter().rect_stroke(canvas.space, 0.0, line, egui::StrokeKind::Inside);
            }
            if wheel.is_some() || focused {
                look::corners(ui.painter(), canvas.space.shrink(1.5), Stroke::new(3.0, colour));
            }
            if canvas.response.clicked() {
                // Once more lets it go again.
                self.focus = (!focused).then(|| (path.clone(), logo));
                (self.focus_ready, self.card) = (true, None);
            }
            let corner = egui::Rect::from_min_size(canvas.space.right_top() + vec2(-32.0, 6.0), vec2(26.0, 26.0));
            if look::open_button(ui, corner, "Show it on its sheet").clicked() {
                pressed = Some(Pressed::ShowOnSheet);
            }
            // The same keys as on the sheet.
            let over = canvas.response.contains_pointer() || wheel.is_some() && !self.on_bar;
            if over
                && !self.saving
                && let Some(tool) = Tool::ALL.into_iter().find(|tool| canvas.pressed(ui, tool.key(&self.settings)))
            {
                let on = wheel != Some(tool);
                switch = Some((tool, on));
                self.card = on.then(|| (path.clone(), logo, tool));
                (self.wheel, self.notches) = (None, 0.0);
            }
            if over && canvas.pressed(ui, self.settings.auto) {
                (self.card, self.wheel) = (None, None);
                pressed = Some(Pressed::AutoFix);
            }
            let taken = self.card.as_ref().is_some_and(|(file, of, _)| file == path && *of == logo);
            if taken && canvas.response.contains_pointer() {
                // The wheel is for the slider, so the list stays where it is.
                ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        } else if let Some(shown) = &mut card.shown {
            shown.picture.leave_screen();
        }

        let old = fix_for(fixes, logo);
        let mut new = old;
        if let Some((tool, on)) = switch
            && tool.is_on(&new) != on
        {
            tool.switch(&mut new, on);
        }
        if let Some(tool) = wheel.filter(|_| switch.is_none()) {
            self.notches += canvas.notches(ui);
            tool.turn(&mut new, &mut self.notches);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let fixing = App::is_fixing(&self.fixing, path, logo);
            let found = is_found(fixes, found, logo);
            if ui.add_enabled_ui(!self.saving, |ui| auto_button(ui, fixing, found, &self.settings)).inner {
                pressed = Some(Pressed::AutoFix);
            }
            let whole = card.view.zoom.is_none();
            let (text, about) = match whole {
                true => ("Zoom to streak", "Shows the worst spot up close"),
                false => ("Whole logo", "Shows all of it again"),
            };
            if ui.button(text).on_hover_text(about).clicked() {
                card.view = match &card.shown {
                    Some(shown) if whole => {
                        let zoom = canvas.space.width() * ui.ctx().pixels_per_point() / AROUND_SPOT;
                        View { zoom: Some(zoom), middle: Vec2::from(card.suspect.bad.spot) - shown.corner }
                    }
                    _ => WHOLE_SHEET,
                };
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(10.0);
                if ui.add(Button::new(RichText::new("Hide").weak()).frame(false)).on_hover_text("Takes it off this list").clicked() {
                    pressed = Some(Pressed::Hide);
                }
            });
        });
        let tool = self.card.as_ref().filter(|(file, of, _)| file == path && *of == logo).map(|(.., tool)| *tool);
        let room = ui.available_width() - 10.0;
        let new = ui
            .add_enabled_ui(!self.saving, |ui| fix_controls(ui, new, &self.settings, tool, Some(room)))
            .inner;
        if tool.is_some_and(|tool| !tool.is_on(&new)) {
            self.card = None;
        }
        if new != old {
            set_fix(fixes, new);
            if self.settings.saving.bleed.bleed {
                status.save_again();
            }
            ui.ctx().request_repaint();
        }
        canvas.show_cursor(CursorIcon::Grab);
        pressed
    }

    /// Selects the logo in its own file.
    fn show_on_sheet(&mut self, at: usize, card: usize, scale: f32) {
        let path = self.items[at].path.clone();
        let Some(card) = self.items[at].cards.as_ref().and_then(|cards| cards.get(card)) else { return };
        let (logo, [left, top, right, bottom]) = (card.logo(), card.suspect.bad.area.map(|v| v as f32));
        self.select(path);
        (self.shown, self.logo, self.wheel) = (Shown::Bleed, Some(logo), None);
        let room = 2.0 * self.wanted / 25.4 * DPI as f32;
        let size = vec2(right - left + room, bottom - top + room);
        // Above the bar with its buttons.
        let below = BUTTONS * scale;
        let zoom = (self.space.x / size.x).min((self.space.y - below) / size.y) * 0.8;
        let zoom = zoom.clamp(0.05, 4.0);
        self.view = View { zoom: Some(zoom), middle: (vec2(left + right, top + bottom) + vec2(0.0, below / zoom)) / 2.0 };
    }

    /// Drops the pictures that were out of view longest, if there are many.
    fn forget_old_cards(&mut self) {
        let cards = self.items.iter_mut().flat_map(|item| item.cards.iter_mut().flatten());
        let mut away: Vec<&mut Card> = cards.filter(|card| !card.in_view && card.shown.is_some()).collect();
        away.sort_by_key(|card| std::cmp::Reverse(card.seen));
        let mut total = 0.0;
        for card in away {
            let size = card.shown.as_ref().map_or(Vec2::ZERO, |shown| shown.picture.size());
            total += size.x * size.y;
            if total > KEEP {
                card.shown = None;
            }
        }
    }
}

impl Item {
    /// Whether it still has to be looked at for bad bleed.
    fn is_unknown(&self) -> bool {
        self.cards.is_none() && !matches!(self.status, Status::Unreadable(_))
    }
}
