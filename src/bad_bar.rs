//! The bar on the right, with every logo from every file whose bleed looks bad.
//! Each can be moved around and zoomed by itself, and has its own sliders.

use std::{cmp::Reverse, time::Instant};

use eframe::egui::{
    self, Align, Button, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText, ScrollArea, Spinner, Stroke, StrokeKind,
    Sense, Ui, UiBuilder, Vec2, pos2, vec2,
};

use crate::{
    App, Item, Held, PICK_A_COLOUR, SOLID_IS_ON, Shown, Tool, WHOLE_SHEET, auto_button, before_button,
    bleed::Fix,
    card::{Alone, Card, Way},
    fix_controls, fix_for,
    lasso::{self, new_lasso},
    look::{self, bold, look, number},
    outline::Solid,
    parts::{Canvas, Checkers, Progress, Spot, Status, View, file_name},
    settings::{AutoFix, Backdrop, BadBar, Settings},
    sheet::DPI,
    stamp,
    worker::{Command, Side},
};

/// What the rest of the window needs at least.
const OTHERS: f32 = 608.0;
/// Height of the buttons for a logo that cover the bottom of the sheet, in points.
const BUTTONS: f32 = 165.0;
/// How far the list scrolls for what is one line elsewhere: for a notch of the mouse
/// wheel, and on a touchpad.
const FAST: f32 = 3.5;
const FAST_TOUCHPAD: f32 = 1.5;
/// How much of the sheet to show around a bad spot, in pixels.
const AROUND_SPOT: f32 = 320.0;
/// Room between close-ups.
const GAP: f32 = 6.0;
/// How much of a picture stays free at least when its sliders are on top of it.
const FREE: f32 = 70.0;
/// The button in the corner of a picture, and how far it is from the edges.
const CORNER: [f32; 2] = [40.0, 10.0];

/// What was pressed at a logo.
enum Pressed {
    ShowOnSheet,
    AutoFix,
    /// Shows it without any fix for as long as this is held.
    LookBack(Held),
    Hide,
}

impl App {
    /// How many logos the bar has.
    pub fn count_cards(&self) -> usize {
        self.cards().filter(|card| card.is_listed(self.less_clear)).map(|card| card.suspects.len()).sum()
    }

    /// Those of files that are still being opened can't be used yet.
    fn cards(&self) -> impl Iterator<Item = &Card> {
        self.items.iter().filter(|item| item.loaded).flat_map(|item| item.cards.iter().flatten())
    }

    /// The files and their cards the way they are listed: the clear ones first, and
    /// among those the files that were added last.
    pub fn order(&self) -> Vec<(usize, usize)> {
        let mut files: Vec<usize> = (0..self.items.len()).filter(|&at| self.items[at].loaded).collect();
        files.sort_by_key(|&at| Reverse(self.items[at].batch));
        let mut order = Vec::new();
        // The files that were added last come first, with their less clear ones.
        let mut batches: Vec<u64> = files.iter().map(|&at| self.items[at].batch).collect();
        batches.dedup();
        for batch in batches {
            for clear in [true, false] {
                for &at in files.iter().filter(|&&at| self.items[at].batch == batch) {
                    let cards = self.items[at].cards.iter().flatten().enumerate();
                    let fits = |card: &Card| card.is_listed(self.less_clear) && card.is_clear() == clear;
                    order.extend(cards.filter(|(_, card)| fits(card)).map(|(card, _)| (at, card)));
                }
            }
        }
        order
    }

    pub fn in_order(&self) -> impl Iterator<Item = (&Item, &Card)> {
        let card = |(at, card): (usize, usize)| Some((&self.items[at], self.items[at].cards.as_ref()?.get(card)?));
        self.order().into_iter().filter_map(card)
    }

    /// Looks for bad bleed in a file there is no room for, and makes its picture for
    /// the list. It is closed again.
    pub fn look_at_next(&mut self) {
        if let Some(at) = self.next_in_line(Item::is_unknown) {
            let item = &mut self.items[at];
            item.stamp = stamp(&item.path);
            item.progress = Progress::new("Checking…", 0.0, 1.0, 2.5);
            self.opening = Some(item.path.clone());
            let keep_rgb = self.settings.saving.keep_rgb;
            let _ = self.commands.send(Command::Look { file: item.path.clone(), keep_rgb });
        }
    }

    pub fn show_bad_bar(&mut self, ui: &mut Ui) {
        self.on_bar = false;
        if !self.bar_is_shown() {
            return;
        }
        let widest = (ui.ctx().content_rect().width() - OTHERS - self.settings.files_width).max(BadBar::NARROWEST);
        let panel = egui::Panel::right("bad bleed")
            .resizable(true)
            .default_size(self.settings.bad.width)
            .size_range(BadBar::NARROWEST..=widest)
            .frame(Frame::new().fill(ui.visuals().panel_fill).inner_margin(Margin { left: 16, right: 2, top: 14, bottom: 0 }));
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
                ui.add_space(14.0);
                ui.label(number(text).color(look(ui).streak));
                if hidden > 0 && ui.button(format!("Show {hidden} hidden")).clicked() {
                    for card in self.items.iter_mut().flat_map(|item| item.cards.iter_mut().flatten()) {
                        card.hidden = false;
                    }
                }
            });
        });
        self.auto_fix_choice(ui);
        let is_waiting = |item: &&Item| !item.loaded && !matches!(item.status, Status::Unreadable(_));
        let unknown = self.items.iter().filter(is_waiting).count();
        if unknown > 0 {
            ui.horizontal(|ui| {
                ui.spinner();
                let files = if unknown == 1 { "1 more file…".into() } else { format!("{unknown} more files…") };
                ui.label(RichText::new(format!("Checking {files}")).weak());
            });
        } else if count == 0 {
            ui.add_space(12.0);
            let some = self.cards().any(|card| !card.hidden);
            let text = if some { "No clear streaks were found." } else { "No streaks were found in the bleed." };
            ui.add(Label::new(RichText::new(text).weak()).wrap());
        }
        // A background joins everything on the sheet into one logo.
        let joined = self.items.iter().filter(|item| item.loaded && crate::edit::background_of(&item.path).is_some());
        for item in joined.filter(|item| !crate::edit::is_without_background(&item.path)) {
            ui.add_space(8.0);
            let text = format!(
                "{} has a background, which makes the whole sheet one logo. Press Remove background on the sheet to check each logo.",
                crate::parts::file_name(&item.path)
            );
            ui.add(Label::new(RichText::new(text).color(look(ui).streak)).wrap());
        }
        if count > 0 {
            let text = match &self.card {
                _ if self.picking.is_some() => PICK_A_COLOUR.into(),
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

    /// When the settings of bad logos are found, and whether they are used at once.
    fn auto_fix_choice(&mut self, ui: &mut Ui) {
        let ways = [
            (AutoFix::Pressed, "When pressed", "Only looks for the settings of a logo once Auto fix is pressed"),
            (AutoFix::Ahead, "In advance", "Looks for the settings of every bad logo, so that Auto fix is instant"),
            (AutoFix::All, "Fix all", "Fixes every bad logo at once. Hold for before to compare"),
        ];
        ui.add_space(6.0);
        ui.label(RichText::new("Auto fix").weak());
        ui.add_space(2.0);
        // Side by side across the bar, at any width.
        let room = ui.available_width() - 14.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let wide = (room - 12.0) / 3.0;
            for (way, text, about) in ways {
                let chosen = self.settings.bad.auto == way;
                let button = ui.scope(|ui| {
                    // Like the other choices.
                    if chosen {
                        let accent = egui::Stroke::new(1.0, look(ui).accent);
                        let widgets = &mut ui.visuals_mut().widgets;
                        (widgets.inactive.bg_stroke, widgets.hovered.bg_stroke) = (accent, accent);
                    }
                    ui.add_sized([wide, 28.0], egui::Button::selectable(chosen, text).frame_when_inactive(true))
                });
                let button = button.inner;
                if button.on_hover_text(about).clicked() && !chosen {
                    self.settings.bad.auto = way;
                    self.keep_settings();
                }
            }
        });
        // How far it is.
        let all = self.in_order().map(|(item, card)| (item, card.logo(), card)).collect::<Vec<_>>();
        let bleed_of = self.bleeds();
        let known = all.iter().filter(|(item, logo, card)| card.answer(*logo, bleed_of(&item.path)).is_some()).count();
        let text = match self.settings.bad.auto {
            _ if all.is_empty() => String::new(),
            AutoFix::Pressed => String::new(),
            AutoFix::Ahead if known < all.len() => format!("Finding fixes: {known} of {} ready…", all.len()),
            AutoFix::Ahead => "Every fix is ready.".into(),
            AutoFix::All => {
                let fixed = all.iter().filter(|(item, logo, _)| item.is_found(*logo)).count();
                match known < all.len() {
                    true => format!("{fixed} of {} fixed, the others are being looked at…", all.len()),
                    false => format!("{fixed} of {} fixed. Hold for before to compare.", all.len()),
                }
            }
        };
        if !text.is_empty() {
            ui.add(Label::new(RichText::new(text).weak().small()).wrap());
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new("Close-ups").weak());
            for (count, text) in [(0, "None"), (3, "3"), (5, "5")] {
                let about = "How many of the worst spots of each logo are shown up close, beside it";
                if ui.selectable_label(self.settings.bad.close_ups == count, text).on_hover_text(about).clicked() {
                    self.settings.bad.close_ups = count;
                    self.keep_settings();
                }
            }
        });
    }

    fn keys_for_a_logo(&self) -> String {
        let Settings { clean, skip, smooth, auto, before, .. } = &self.settings;
        let [clean, skip, smooth, auto, before] = [clean, skip, smooth, auto, before].map(|key| key.name());
        format!("{clean} cleans, {skip} skips, {smooth} smooths, {auto} fixes, {before} shows before")
    }

    fn bar_list(&mut self, ui: &mut Ui) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.card_lasso.take().is_some() {
                (self.drawing, self.card_pick) = (None, None);
            } else if self.card.take().is_none() {
                self.focus = None;
            }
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
        let order = self.order();
        for at in 0..self.items.len() {
            for (number, card) in self.items[at].cards.iter_mut().flatten().enumerate() {
                if !order.contains(&(at, number)) {
                    card.leave_view();
                    card.near = false;
                }
            }
        }
        let mut pressed = None;
        let was_over = std::mem::take(&mut self.over_card);
        let fast = if self.notched { FAST } else { FAST_TOUCHPAD };
        let mut area = ScrollArea::vertical().id_salt("bad bleed list").wheel_scroll_multiplier(vec2(1.0, fast));
        if let Some(offset) = self.move_to.take() {
            area = area.vertical_scroll_offset(offset);
            self.bar_offset = offset;
        }
        let visuals = look::wide_scroll_bar(ui);
        // Also without a scroll bar, so that nothing moves once there is one.
        let width = ui.available_width() - ui.spacing().scroll.allocated_width();
        let list = area.auto_shrink([false, false]).show(ui, |ui| {
            *ui.visuals_mut() = visuals;
            ui.set_max_width(width);
            // Of the files that were added together, the clear ones first, then the rest.
            let mut batches: Vec<u64> = Vec::new();
            for &(at, _) in &order {
                if !batches.contains(&self.items[at].batch) {
                    batches.push(self.items[at].batch);
                }
            }
            let mut sections = Vec::new();
            for &batch in &batches {
                let of_batch = |is_clear: bool| -> Vec<(usize, usize)> {
                    let is = |&&(at, card): &&(usize, usize)| {
                        self.items[at].batch == batch && self.items[at].cards.as_ref().is_some_and(|cards| cards[card].is_clear() == is_clear)
                    };
                    order.iter().filter(is).copied().collect()
                };
                sections.push((batch, true, of_batch(true)));
                sections.push((batch, false, of_batch(false)));
            }
            // A batch whose clear ones are all hidden still has its button.
            let mut older: Vec<u64> = (0..self.items.len()).filter(|&at| self.items[at].loaded).map(|at| self.items[at].batch).collect();
            older.sort_by_key(|batch| Reverse(*batch));
            older.dedup();
            for batch in older.into_iter().filter(|batch| !batches.contains(batch)) {
                sections.push((batch, false, Vec::new()));
            }
            sections.sort_by_key(|(batch, is_clear, _)| (Reverse(*batch), !*is_clear));
            for (batch, is_clear, part) in sections {
                if !is_clear && !self.unclear_button(ui, batch) {
                    continue;
                }
                let mut file = None;
                for &(at, card) in &part {
                    if file.replace(at) != Some(at) {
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
        });
        let offset = list.state.clamped_offset().y;
        if self.bar_offset != offset {
            // Another logo can be under the pointer now. The wheel is not for that one.
            (self.bar_offset, self.card, self.focus_ready, self.anchor) = (offset, None, false, None);
        }
        self.keep_place(ui, &order, list.inner_rect.top());
        if self.over_card != was_over {
            // The line above the list was already drawn.
            ui.ctx().request_repaint();
        }
        self.forget_old_cards();
        let Some((at, card, what)) = pressed else { return };
        let Some(logos) = self.items[at].cards.as_ref().map(|cards| cards[card].logos()) else { return };
        match what {
            Pressed::ShowOnSheet => self.show_on_sheet(at, card, ui.ctx().pixels_per_point()),
            Pressed::AutoFix => self.start_auto_fix(at, &logos),
            Pressed::LookBack(held) => self.start_looking_back(ui.ctx(), at, logos, held),
            Pressed::Hide => {
                if let Some(cards) = &mut self.items[at].cards {
                    cards[card].hidden = true;
                    cards[card].leave_view();
                }
                (self.card, self.focus) = (None, None);
            }
        }
    }

    /// Scrolls along when something changed above the logos in view, so that those
    /// stay where they are. At the top of the list the new ones show up instead.
    fn keep_place(&mut self, ui: &Ui, order: &[(usize, usize)], top: f32) {
        /// How much of a logo can be out of view.
        const PART: f32 = 120.0;
        let card = |&(at, card): &(usize, usize)| Some((&self.items[at].path, self.items[at].cards.as_ref()?.get(card)?));
        let mut cards = order.iter().filter_map(card);
        if self.bar_offset > 0.0
            && let Some((file, id, was)) = &self.anchor
            && let Some((_, card)) = cards.clone().find(|(path, card)| *path == file && card.id() == *id)
        {
            let moved = card.top - was;
            if moved.abs() > 0.5 {
                self.move_to = Some((self.bar_offset + moved).max(0.0));
                ui.ctx().request_discard("the list of logos changed");
            }
            return;
        }
        let first = cards.find(|(_, card)| card.top > top - PART);
        self.anchor = first.map(|(path, card)| (path.clone(), card.id(), card.top));
    }

    /// The button between the clear ones and the rest. Gives whether to show those.
    fn unclear_button(&mut self, ui: &mut Ui, batch: u64) -> bool {
        let of_batch = self.items.iter().filter(|item| item.batch == batch && item.loaded);
        let cards = of_batch.flat_map(|item| item.cards.iter().flatten()).filter(|card| !card.hidden && !card.is_clear());
        let unclear: usize = cards.map(|card| card.suspects.len()).sum();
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
        let button = ui.push_id(batch, |ui| ui.button(text)).inner;
        if button.on_hover_text("Logos with a few small spots that may well be fine").clicked() {
            self.less_clear = !self.less_clear;
            ui.ctx().request_repaint();
        }
        ui.add_space(8.0);
        self.less_clear
    }

    /// Draws one logo with everything that belongs to it.
    fn show_card(&mut self, ui: &mut Ui, at: usize, number: usize) -> Option<Pressed> {
        let bleed = self.bleed_of(&self.items[at].path);
        let item = &mut self.items[at];
        let (logo, logos) = item.cards.as_ref().map(|cards| (cards[number].logo(), cards[number].logos()))?;
        let (back, fixed, found) = (item.looking_back.contains(&logo), item.is_fixed(logo), item.is_found(logo));
        let wanted = (bleed, Side::Bleed(item.shown_fix(logo)));
        let old = fix_for(&item.fixes, logo);
        let outline = item.outline_of(logo);
        let path = &item.path;
        let picking = self.picking.as_ref().is_some_and(|(file, of)| file == path && of.contains(&logo));
        let mut picked = None;
        // The artwork, if the file is open, for the colour of a new lasso.
        let opened = item.original();
        let card = item.cards.as_mut()?.get_mut(number)?;
        let sheet_logos = card.shown().logos.clone();
        let whole_sheet = item.thumb.as_ref();
        let id = card.id();
        let mut pressed = None;
        let lassoing = self.card_lasso.as_ref().is_some_and(|(file, of)| file == path && *of == id) && !picking;
        let (mut drawn, mut lassos_changed) = (None, false);
        let lassos_were: Vec<usize> = item.lassos.iter().flat_map(|lasso| lasso.logos.clone()).collect();

        let width = ui.available_width();
        // Close-ups of the worst spots on the left, if they are wanted.
        let close_ups = card.suspect_of(logo).map_or(0, |suspect| suspect.bad.spots.len()).min(self.settings.bad.close_ups);
        // They lie on top of the big picture, along its left side.
        let side = self.settings.bad.close_up.min(width * 0.45);
        let tall = close_ups as f32 * (side + GAP) - GAP;
        let height = (width * card.shape()).max(150.0).max(if close_ups > 0 { tall + 2.0 * CORNER[1] } else { 0.0 });
        let mut canvas = Canvas::sized(ui, vec2(width, height));
        // Dragging draws a lasso then.
        canvas.drags = !lassoing;
        let wheel = match &self.card {
            Some((file, of, tool)) if file == path && *of == id => Some(*tool),
            _ => None,
        };
        let focused = self.focus.as_ref().is_some_and(|(file, of)| file == path && *of == id);
        let mut switch = None;
        card.top = canvas.space.top();
        // The sliders belong below the picture. If that is out of view they are on it.
        let (view, usual) = (ui.clip_rect(), canvas.space.bottom() + ui.spacing().item_spacing.y);
        let (mut corners, mut sliders) = (canvas.space.top(), usual);
        if self.settings.bad.follow {
            sliders = (view.bottom() - card.below).max(canvas.space.top() + FREE).min(usual);
            let last = sliders.min(canvas.space.bottom()) - CORNER[0] - 2.0 * CORNER[1];
            corners = view.top().min(last).max(corners);
        }
        let column = (close_ups > 0).then(|| {
            let top = (corners + CORNER[1]).min(canvas.space.bottom() - CORNER[1] - tall).max(canvas.space.top() + CORNER[1]);
            Rect::from_min_size(pos2(canvas.space.left() + CORNER[1], top), vec2(side, tall))
        });
        let (left, lowest) = (canvas.space.left(), canvas.space.bottom());
        let on_picture = (sliders < lowest).then(|| Rect::from_min_size(pos2(left, sliders), vec2(width, card.below)));
        card.near = ui.clip_rect().expand(1.5 * ui.clip_rect().height()).intersects(canvas.space);
        // What the big picture shows, for the small ones.
        let mut main_spot = None;
        let mut keep_settings = false;
        #[cfg(test)]
        card.place.replace(canvas.space);
        if ui.is_rect_visible(canvas.space) {
            (card.in_view, card.seen) = (true, ui.ctx().cumulative_frame_nr());
            self.checkers.fill(ui, canvas.space);
            let pointer = ui.input(|i| i.pointer.hover_pos());
            let on_sliders = on_picture.is_some_and(|place| pointer.is_some_and(|pointer| place.contains(pointer)));
            let on_close_ups = column.is_some_and(|column| pointer.is_some_and(|pointer| column.contains(pointer)));
            let over = canvas.response.contains_pointer() && !on_sliders && !on_close_ups;
            if card.has_picture(wanted) {
                card.drawn = Some(wanted);
            }
            // Until the right one is ready the last one stays.
            let original = (bleed, Side::Original(logo));
            // A held mouse button stays on this logo while it moves it, also past its edge.
            let held_here = over || canvas.response.is_pointer_button_down_on() || canvas.response.dragged();
            let wants_original = picking || held_here && canvas.held(ui, self.settings.original);
            let current = card.has_picture(if wants_original { original } else { wanted });
            let way = if wants_original && current { Some(original) } else { card.drawn };
            let drawn_way = way;
            let shown = card.pictures.iter_mut().find(|shown| shown.logo() == logo && way.is_some_and(|way| shown.is(way)));
            let is_empty = shown.is_none();
            if let Some(shown) = shown {
                if let Some((_, corner)) = card.looks_at.filter(|(of, _)| *of == logo) {
                    // More bleed needs more room, which moves the logo.
                    card.view.middle += corner - shown.corner;
                }
                card.looks_at = Some((logo, shown.corner));
                // The wheel scrolls the list, unless this logo was clicked. With Ctrl it
                // always zooms.
                let zooms = focused && self.focus_ready && wheel.is_none() && over;
                // The close-ups lie along the left, so the logo fits beside them.
                let beside = column.map_or(canvas.space, |column| {
                    Rect::from_min_max(pos2(column.right(), canvas.space.top()), canvas.space.max)
                });
                let spot = canvas.part(beside).look(ui, &mut card.view, shown.size, 16.0, zooms);
                if zooms {
                    ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
                }
                if picking
                    && current
                    && canvas.response.clicked()
                    && let Some(pointer) = canvas.response.interact_pointer_pos()
                {
                    picked = shown.colour_at(spot.on_sheet(pointer, ui.ctx().pixels_per_point()));
                }
                card.close = shown.is_too_small(spot.zoom);
                shown.used = card.seen;
                shown.draw(ui, canvas.space, spot);
                main_spot = Some(spot);
                // The lassos, in pixels of the sheet.
                let (scale, corner) = (ui.ctx().pixels_per_point(), shown.corner);
                let to_window = |[x, y]: [f32; 2]| spot.in_window(vec2(x, y) - corner, scale);
                let painter = ui.painter().with_clip_rect(canvas.space);
                for lasso in &item.lassos {
                    lasso::draw(ui, &painter, &lasso.points.iter().copied().map(to_window).collect::<Vec<_>>(), lassoing);
                }
                if lassoing {
                    let to_sheet = |at: egui::Pos2| {
                        let on = spot.on_sheet(at, scale) + corner;
                        Some([on.x, on.y])
                    };
                    drawn = lasso::track(&mut self.drawing, &canvas.response, canvas.is_moving(ui), to_sheet, to_window);
                    if let Some(points) = &self.drawing {
                        lasso::draw_unfinished(ui, &painter, points.iter().copied().map(to_window).collect());
                    } else {
                        // A colour clicked in the picture, for a lasso that waits for one.
                        let clicked = canvas.response.clicked().then(|| canvas.response.interact_pointer_pos()).flatten();
                        let clicked = clicked.map(|pointer| shown.colour_at(spot.on_sheet(pointer, scale)));
                        lassos_changed = lasso::pick_colour(ui, &mut self.card_pick, &mut item.lassos, clicked);
                        // The settings of each, beside it.
                        let edge = |lasso: &lasso::Lasso| opened.as_ref().and_then(|opened| lasso::edge_colour(opened.preview.sheet(), &lasso.points));
                        let space = canvas.space.intersect(ui.clip_rect());
                        let in_window = |lasso: &lasso::Lasso| lasso.points.iter().copied().map(to_window).collect();
                        lassos_changed |= lasso::settings(ui, ("card", id), space, &mut item.lassos, &mut self.card_pick, in_window, edge);
                    }
                }
            }
            let [chosen, pointed_at] = look::on_backdrop(ui, self.settings.backdrop);
            // Only if it takes a while, so that it doesn't flicker with a slider.
            let late = ui.ctx().animate_bool_with_time(ui.unique_id().with("late"), !current, 0.3);
            if is_empty || !current && late == 1.0 {
                let corner = canvas.space.left_bottom() + vec2(10.0, -28.0);
                Spinner::new().color(pointed_at).paint_at(ui, Rect::from_min_size(corner, vec2(18.0, 18.0)));
            }
            // The keys work for the logo under the pointer.
            self.over_card |= over && !self.saving;
            if focused || wheel.is_some() {
                ui.painter().rect_stroke(canvas.space, 0.0, Stroke::new(4.0, chosen), StrokeKind::Inside);
            } else if over && !self.saving {
                look::corners(ui.painter(), canvas.space.shrink(2.0), 34.0, Stroke::new(4.0, chosen));
            }
            if canvas.response.clicked() && !picking && !lassoing {
                // Once more lets it go again.
                self.focus = (!focused).then(|| (path.clone(), id));
                (self.focus_ready, self.card) = (true, None);
            }
            // A small picture of the whole sheet the logo is on, with the logo in a box.
            let sheet = card.shown().logos.sheet_size().map(|v| v.max(1) as f32);
            let long = self.settings.bad.whole.min(canvas.space.width() / 2.0) * 1.3;
            let fit = long / sheet[0].max(sheet[1]);
            let size = vec2(sheet[0], sheet[1]) * fit;
            let corner = pos2(canvas.space.right() - CORNER[1] - size.x, corners + CORNER[1]);
            let mini = Rect::from_min_size(corner, size);
            let response = ui.interact(mini, ui.scope_id().with("whole logo"), Sense::click());
            self.checkers.fill(ui, mini);
            let scale = ui.ctx().pixels_per_point();
            let on_mini = |x: f32, y: f32| mini.min + vec2(x, y) * fit;
            if let Some(thumb) = whole_sheet {
                let whole = Rect::from_min_max(egui::Pos2::ZERO, pos2(1.0, 1.0));
                ui.painter().image(thumb.texture(ui.ctx()).id(), mini, whole, egui::Color32::WHITE);
            }
            let painter = ui.painter().with_clip_rect(mini);
            let [l, t, r, b] = card.shown().logos.area(logo).map(|v| v as f32);
            let around = Rect::from_min_max(on_mini(l, t), on_mini(r, b)).expand(2.0);
            painter.rect_stroke(around, 0.0, Stroke::new(1.0, look(ui).edge), StrokeKind::Outside);
            // The part that the big picture shows.
            match (main_spot, card.looks_at) {
                (Some(main), Some((_, at))) if card.view.zoom.is_some() => {
                    let half = canvas.space.size() * scale / main.zoom / 2.0;
                    let [a, b] = [main.middle - half + at, main.middle + half + at];
                    let part = Rect::from_min_max(on_mini(a.x, a.y), on_mini(b.x, b.y)).intersect(around.expand(40.0));
                    painter.rect_stroke(part, 0.0, Stroke::new(1.5, chosen), StrokeKind::Outside);
                }
                _ => {
                    painter.rect_stroke(around, 0.0, Stroke::new(1.5, chosen), StrokeKind::Outside);
                }
            }
            let edge = if response.hovered() { Stroke::new(2.0, chosen) } else { Stroke::new(1.0, look(ui).edge) };
            ui.painter().rect_stroke(mini, 0.0, edge, StrokeKind::Inside);
            let about = "The whole sheet, with this logo in a box. Click to show it there. Drag its lower left corner to change its size";
            if response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(about).clicked() {
                pressed = Some(Pressed::ShowOnSheet);
            }
            let grip = Rect::from_center_size(mini.left_bottom(), Vec2::splat(14.0));
            let grip = ui.interact(grip, ui.scope_id().with("whole logo size"), Sense::drag()).on_hover_cursor(CursorIcon::ResizeNeSw);
            if grip.dragged() {
                let moved = grip.drag_delta();
                let (least, most) = (*BadBar::WHOLE.start(), *BadBar::WHOLE.end());
                self.settings.bad.whole = (self.settings.bad.whole + (moved.y - moved.x) / 2.0).clamp(least, most);
            }
            keep_settings |= grip.drag_stopped();
            if let Some(column) = column {
                let backdrop = self.settings.backdrop;
                let (clicked, resized) = show_close_ups(ui, card, logo, drawn_way, column, &mut self.settings.bad, backdrop, &mut self.checkers);
                keep_settings |= resized;
                if let Some(view) = clicked {
                    let zoom = canvas.space.width() * ui.ctx().pixels_per_point() / AROUND_SPOT;
                    card.view = View { zoom: Some(zoom), middle: view };
                }
            }
            // The same keys as on the sheet.
            let keys_work = (over || wheel.is_some() && !self.on_bar) && !self.saving;
            if keys_work && let Some(tool) = Tool::ALL.into_iter().find(|tool| canvas.pressed(ui, tool.key(&self.settings))) {
                if old.solid.is_some() {
                    self.message = Some((SOLID_IS_ON.into(), Instant::now()));
                } else {
                    let on = wheel != Some(tool);
                    switch = Some((tool, on));
                    self.card = on.then(|| (path.clone(), id, tool));
                    (self.wheel, self.notches) = (None, 0.0);
                }
            }
            if keys_work && canvas.pressed(ui, self.settings.auto) {
                (self.card, self.wheel) = (None, None);
                pressed = Some(Pressed::AutoFix);
            }
            if keys_work && canvas.pressed(ui, self.settings.before) {
                pressed = Some(Pressed::LookBack(Held::Key));
            }
            let taken = self.card.as_ref().is_some_and(|(file, of, _)| file == path && *of == id);
            if taken && over {
                // The wheel is for the slider, so the list stays where it is.
                ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        } else {
            card.leave_view();
            if focused {
                // Out of sight, so the next one to be clicked starts afresh.
                (self.focus, self.focus_ready) = (None, false);
            }
        }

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
        let place = Rect::from_min_size(pos2(left, sliders), vec2(width, f32::INFINITY));
        let outer = ui;
        // Whether Auto fix has its settings ready, or has used them, in the corner of the picture.
        let ready = card.answer(logo, bleed).flatten().is_some_and(|fix| fix != Fix::nothing(logo));
        let tag = match () {
            () if found => "Fixed",
            () if ready && self.settings.bad.auto != AutoFix::Pressed => "Fix ready",
            () => "",
        };
        if !tag.is_empty() {
            let painter = outer.painter().with_clip_rect(canvas.space);
            let text = painter.layout_no_wrap(tag.into(), egui::FontId::proportional(12.0), look(outer).on_accent);
            // Beside the close-ups, if they are there.
            let at = canvas.space.left_top() + vec2(8.0 + column.map_or(0.0, |column| column.width() + CORNER[1]), 8.0);
            painter.rect_filled(Rect::from_min_size(at, text.size() + vec2(12.0, 6.0)), 0.0, look(outer).accent);
            painter.galley(at + vec2(6.0, 3.0), text, look(outer).on_accent);
        }
        let ui = &mut outer.new_child(UiBuilder::new().id_salt("below").max_rect(place));
        if let Some(place) = on_picture {
            // What is behind it can't be clicked.
            ui.interact(place, ui.scope_id().with("behind"), Sense::click_and_drag());
            ui.painter().rect_filled(place, 0.0, ui.visuals().panel_fill);
        }
        ui.add_space(4.0);
        if logos.len() > 1 {
            choose_twin(ui, card);
        }
        ui.horizontal(|ui| {
            // So that all of them fit in the narrowest bar.
            (ui.spacing_mut().item_spacing.x, ui.spacing_mut().button_padding.x) = (6.0, 9.0);
            let fixing = App::is_fixing(&self.fixing, path, logo);
            if ui.add_enabled_ui(!self.saving, |ui| auto_button(ui, fixing, found, old.solid.is_some(), &self.settings)).inner {
                pressed = Some(Pressed::AutoFix);
            }

            let whole = card.view.zoom.is_none();
            let (text, about) = match whole {
                true => ("Zoom to streak", "Shows the worst spot up close"),
                false => ("Whole logo", "Shows all of it again"),
            };
            if ui.button(text).on_hover_text(about).clicked() {
                card.view = match card.looks_at {
                    Some((_, corner)) if whole => {
                        let zoom = canvas.space.width() * ui.ctx().pixels_per_point() / AROUND_SPOT;
                        View { zoom: Some(zoom), middle: Vec2::from(card.shown().bad.spot) - corner }
                    }
                    _ => WHOLE_SHEET,
                };
            }
            if before_button(ui, "Before", fixed, back, &self.settings) {
                pressed = Some(Pressed::LookBack(Held::Button));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding.x = 4.0;
                if ui.add(Button::new(RichText::new("Hide").weak()).frame(false)).on_hover_text("Takes it off this list").clicked() {
                    pressed = Some(Pressed::Hide);
                }
            });
        });
        let tool = self.card.as_ref().filter(|(file, of, _)| file == path && *of == id).map(|(.., tool)| *tool);
        let room = ui.available_width();
        let (mut pick, mut lasso_on) = (false, lassoing);
        let mut new = ui
            .add_enabled_ui(!self.saving, |ui| fix_controls(ui, new, &self.settings, tool, Some(room), outline, &mut pick, Some(&mut lasso_on)))
            .inner;
        if lasso_on != lassoing {
            self.card_lasso = lasso_on.then(|| (path.clone(), id));
            (self.drawing, self.card_pick) = (None, None);
            if lasso_on {
                // So that the wheel zooms it.
                (self.focus, self.focus_ready, self.card) = (Some((path.clone(), id)), true, None);
            }
        }
        if pick {
            self.picking = Some((path.clone(), logos.clone()));
        }
        if let (Some(solid), Some(_)) = (&mut new.solid, picked) {
            *solid = Solid { colour: picked, ..*solid };
            self.picking = None;
        }
        let height = ui.min_rect().height();
        let ui = outer;
        ui.allocate_space(vec2(width, height));
        if (card.below - height).abs() > 0.5 {
            card.below = height;
            ui.ctx().request_repaint();
        }
        if tool.is_some_and(|tool| !tool.is_on(&new) || new.solid.is_some()) {
            self.card = None;
        }
        if new != old {
            logos.iter().for_each(|&logo| item.change(Fix { logo, ..new }));
            if self.settings.saving.bleed.bleed {
                item.status.save_again();
            }
            ui.ctx().request_repaint();
        }
        // A new lasso, on the logos whose bleed it reaches.
        if let Some(points) = drawn.filter(|points| lasso::is_drawn(points, 16.0)) {
            let on = Item::logos_under(&sheet_logos, &points, bleed);
            let colour = opened.as_ref().and_then(|opened| lasso::edge_colour(opened.preview.sheet(), &points));
            item.lassos.push(new_lasso(points, colour, on));
            lassos_changed = true;
        }
        if lassos_changed {
            let now = item.lassos.iter().flat_map(|lasso| lasso.logos.clone());
            item.lassos_changed(lassos_were.into_iter().chain(now).collect::<std::collections::BTreeSet<_>>());
            if self.settings.saving.bleed.bleed {
                item.status.save_again();
            }
            ui.ctx().request_repaint();
        }
        canvas.show_cursor(if picking || lassoing { CursorIcon::Crosshair } else { CursorIcon::Grab });
        if keep_settings {
            self.keep_settings();
        }
        pressed
    }

    /// Selects the logo in its own file.
    fn show_on_sheet(&mut self, at: usize, card: usize, scale: f32) {
        let path = self.items[at].path.clone();
        let Some(card) = self.items[at].cards.as_ref().and_then(|cards| cards.get(card)) else { return };
        if self.is_single_bar {
            return self.show_in_single(card.shown().bad.area, scale);
        }
        let (logo, [left, top, right, bottom]) = (card.logo(), card.shown().bad.area.map(|v| v as f32));
        self.select(path.clone());
        (self.shown, self.logo, self.wheel) = (Shown::Bleed, Some(logo), None);
        let room = 2.0 * self.bleed_of(&path) / 25.4 * DPI as f32;
        let size = vec2(right - left + room, bottom - top + room);
        // Above the bar with its buttons.
        let below = BUTTONS * scale;
        let zoom = (self.space.x / size.x).min((self.space.y - below) / size.y) * 0.8;
        let zoom = zoom.clamp(0.05, 4.0);
        self.view = View { zoom: Some(zoom), middle: (vec2(left + right, top + bottom) + vec2(0.0, below / zoom)) / 2.0 };
    }
}

/// For a logo that is on the sheet more than once: which of them to show.
fn choose_twin(ui: &mut Ui, card: &mut Card) {
    const ABOUT: &str = "This logo is on the sheet more than once. What you do here is done to all of them. \
                         To change only one, click it on its sheet";
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let count = card.suspects.len();
        for (text, step, about) in [("‹", count - 1, "The one before"), ("›", 1, "The next one")] {
            if ui.add(Button::new(text).min_size(vec2(28.0, 0.0))).on_hover_text(about).clicked() {
                card.front = (card.front + step) % count;
                ui.ctx().request_repaint();
            }
        }
        let text = format!("{} of {count}, changed together", card.front + 1);
        ui.add(Label::new(text).truncate()).on_hover_text(ABOUT);
    });
}

impl Item {
    /// Whether it still has to be looked at for bad bleed.
    fn is_unknown(&self) -> bool {
        !self.loaded && self.before.is_none() && !matches!(self.status, Status::Unreadable(_))
    }
}

/// The picture of a logo that is shown in this way, if it is there.
fn picture_of(card: &mut Card, logo: usize, way: Option<Way>) -> Option<&mut Alone> {
    card.pictures.iter_mut().find(|shown| shown.logo() == logo && way.is_some_and(|way| shown.is(way)))
}

/// Close-ups of the worst spots of a logo, side by side. Gives the spot of the one that
/// was clicked, to show it in the big picture, and whether their size was changed.
#[allow(clippy::too_many_arguments)]
fn show_close_ups(
    ui: &mut Ui,
    card: &mut Card,
    logo: usize,
    way: Option<Way>,
    column: Rect,
    bar: &mut BadBar,
    backdrop: Backdrop,
    checkers: &mut Checkers,
) -> (Option<Vec2>, bool) {
    let spots = card.suspect_of(logo).map(|suspect| suspect.bad.spots.clone()).unwrap_or_default();
    let count = bar.close_ups.min(spots.len());
    let Some((_, corner)) = card.looks_at.filter(|(of, _)| *of == logo) else { return (None, false) };
    let side = column.width();
    let scale = ui.ctx().pixels_per_point();
    // About a third of what Zoom to streak shows.
    let zoom = side * scale / (AROUND_SPOT / 3.0);
    let (mut clicked, mut grown, mut resized, mut too_small) = (None, 0.0, false, false);
    for (n, spot) in spots.iter().take(count).enumerate() {
        let place = Rect::from_min_size(column.min + vec2(0.0, n as f32 * (side + GAP)), Vec2::splat(side));
        if !ui.is_rect_visible(place) {
            continue;
        }
        checkers.fill(ui, place);
        let middle = Vec2::from(*spot) - corner;
        if let Some(shown) = picture_of(card, logo, way) {
            too_small |= shown.is_too_small(zoom);
            shown.draw(ui, place, Spot { centre: place.center(), middle, zoom });
        }
        let response = ui.interact(place, ui.scope_id().with(("close-up", n)), Sense::click());
        let edge = if response.hovered() { look::on_backdrop(ui, backdrop)[0] } else { look(ui).edge };
        ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, edge), StrokeKind::Inside);
        let about = "One of the worst spots. Click to see it in the big picture. Drag its lower right corner to change the size of all of them";
        if response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(about).clicked() {
            clicked = Some(middle);
        }
        let grip = Rect::from_center_size(place.right_bottom(), Vec2::splat(14.0));
        let grip = ui.interact(grip, ui.scope_id().with(("close-up size", n)), Sense::drag()).on_hover_cursor(CursorIcon::ResizeNwSe);
        if grip.dragged() {
            grown = (grip.drag_delta().x + grip.drag_delta().y) / 2.0;
        }
        resized |= grip.drag_stopped();
    }
    if grown != 0.0 {
        let (least, most) = (*BadBar::CLOSE_UP.start(), *BadBar::CLOSE_UP.end());
        bar.close_up = (bar.close_up + grown).clamp(least, most);
    }
    card.close |= too_small;
    (clicked, resized)
}
