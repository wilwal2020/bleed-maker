//! The bar with bad bleed in Single logo. It is the bar of Add bleed, for the largest
//! size of the logo on screen: each part with bad bleed has its own card and settings.
//! While it is used, the list of Add bleed is put aside, and what is changed goes to
//! Single logo.

use std::path::PathBuf;

use eframe::egui::Ui;

use crate::{
    App, Held, Item, Mode, Tool,
    bleed::Fix,
    card::Card,
    fix_for,
    lasso::{Lasso, on_logo},
    parts::Status,
    set_fix,
    single::Size,
    worker::Event,
};

/// What belongs to one bar, and is put aside while the other one is used.
#[derive(Default)]
pub struct BarList {
    items: Vec<Item>,
    card: Option<(PathBuf, usize, Tool)>,
    focus: Option<(PathBuf, usize)>,
    focus_ready: bool,
    anchor: Option<(PathBuf, usize, f32)>,
    bar_offset: f32,
    move_to: Option<f32>,
    over_card: bool,
    less_clear: bool,
    picking: Option<(PathBuf, Vec<usize>)>,
    fixing: Option<(PathBuf, Vec<Fix>)>,
    looking_back: Option<(PathBuf, Vec<usize>, Held)>,
    wanted: f32,
    card_lasso: Option<(PathBuf, usize)>,
    drawing: Option<Vec<[f32; 2]>>,
    card_pick: Option<usize>,
    /// Whether it is the one of Single logo. The app has the other one then.
    single: bool,
}

impl BarList {
    pub fn of_single() -> Self {
        Self { single: true, ..Self::default() }
    }
}

/// What the bar of Single logo shows, apart from its list.
#[derive(Default)]
pub struct SingleBar {
    /// The file, and the size and room around it that the list is for.
    of: Option<(PathBuf, Size, bool)>,
    /// Where the logo is on that size.
    logo: [usize; 4],
    /// The fixes and lassos the list was given last, to notice what was changed in it.
    given: (Vec<Fix>, Vec<Lasso>),
}

impl App {
    /// Puts one list aside and takes the other.
    fn swap_bars(&mut self) {
        let other = &mut self.put_aside;
        std::mem::swap(&mut self.items, &mut other.items);
        std::mem::swap(&mut self.card, &mut other.card);
        std::mem::swap(&mut self.focus, &mut other.focus);
        std::mem::swap(&mut self.focus_ready, &mut other.focus_ready);
        std::mem::swap(&mut self.anchor, &mut other.anchor);
        std::mem::swap(&mut self.bar_offset, &mut other.bar_offset);
        std::mem::swap(&mut self.move_to, &mut other.move_to);
        std::mem::swap(&mut self.over_card, &mut other.over_card);
        std::mem::swap(&mut self.less_clear, &mut other.less_clear);
        std::mem::swap(&mut self.picking, &mut other.picking);
        std::mem::swap(&mut self.fixing, &mut other.fixing);
        std::mem::swap(&mut self.looking_back, &mut other.looking_back);
        std::mem::swap(&mut self.wanted, &mut other.wanted);
        std::mem::swap(&mut self.card_lasso, &mut other.card_lasso);
        std::mem::swap(&mut self.drawing, &mut other.drawing);
        std::mem::swap(&mut self.card_pick, &mut other.card_pick);
        std::mem::swap(&mut self.is_single_bar, &mut other.single);
    }

    /// Does this with the list of Single logo, and gives Single logo what was changed.
    fn with_single_bar<T>(&mut self, todo: impl FnOnce(&mut Self) -> T) -> T {
        self.swap_bars();
        let done = todo(self);
        self.swap_bars();
        self.single_bar_changed();
        done
    }

    /// Whether the bar that is used now is to be shown.
    pub fn bar_is_shown(&self) -> bool {
        match self.is_single_bar {
            true => self.settings.bad.single && self.mode == Mode::Single,
            false => self.settings.bad.shown,
        }
    }

    /// The mode the bar that is used now belongs to.
    pub fn bar_mode(&self) -> Mode {
        if self.is_single_bar { Mode::Single } else { Mode::Bleed }
    }

    /// News about a logo of the list of Single logo goes there.
    pub fn is_for_single_bar(&self, event: &Event) -> bool {
        let (Event::CutOut { file, .. } | Event::AutoFix { file, .. } | Event::Outline { file, .. }) = event else { return false };
        !self.is_single_bar && self.put_aside.items.iter().any(|item| item.path == *file)
    }

    pub fn take_for_single_bar(&mut self, event: Event) {
        self.with_single_bar(|app| app.take(event));
    }

    /// What the bar of Single logo does by itself each time.
    pub fn single_bar_work(&mut self, ui: &Ui) {
        if self.mode != Mode::Single || !self.settings.bad.single {
            return;
        }
        self.fill_single_bar();
        self.with_single_bar(|app| {
            app.stop_looking_back(ui);
            app.watch_picking(ui);
            app.make_card();
            app.find_next();
            app.fix_all(ui.ctx());
        });
    }

    pub fn show_single_bar(&mut self, ui: &mut Ui) {
        if self.settings.bad.single {
            self.with_single_bar(|app| app.show_bad_bar(ui));
        }
    }

    /// Shows a part of the logo up close in Single logo.
    pub fn show_in_single(&mut self, area: [usize; 4], scale: f32) {
        self.single.zoom_to(area, self.single_bar.logo, scale);
    }

    /// The list for the logo on screen, with its settings as they are in Single logo.
    fn fill_single_bar(&mut self) {
        let trim = self.settings.saving.single.trim;
        let wanted = self.single.for_bar(trim);
        let list = &mut self.put_aside;
        let of = wanted.as_ref().map(|wanted| (wanted.file.clone(), wanted.size, wanted.trim));
        if self.single_bar.of != of {
            // Another logo or size: it is looked into again.
            *list = BarList::of_single();
            self.single_bar.of = of;
        }
        let Some(wanted) = wanted else { return };
        list.wanted = wanted.size.bleed;
        if let Some((suspects, thumb, logo)) = self.single.take_found()
            && !wanted.checking
        {
            let name = format!("{} · {}", crate::parts::file_name(&wanted.file), wanted.size.name());
            list.items = vec![Item {
                path: wanted.file.with_file_name(name),
                status: Status::Waiting,
                stamp: None,
                before: None,
                logos: None,
                fixes: Vec::new(),
                found: Vec::new(),
                fixed_by_all: Vec::new(),
                looking_back: Vec::new(),
                outlines: Vec::new(),
                lassos: Vec::new(),
                after: None,
                area: None,
                mask: None,
                cards: Some(Card::all(suspects)),
                thumb: Some(thumb),
                progress: None,
                loaded: true,
                batch: 0,
                used: 0,
                pieces: None,
            }];
            self.single_bar.logo = logo;
        }
        let Some(item) = list.items.first_mut() else { return };
        let logos = item.cards.iter().flatten().next().map(|card| card.shown().logos.clone());
        let logo = self.single_bar.logo;
        item.lassos = wanted.extra.lassos.iter().map(|lasso| {
            let points = on_logo(&lasso.points, logo);
            let on = logos.as_ref().map_or(Vec::new(), |logos| Item::logos_under(logos, &points, wanted.size.bleed));
            Lasso { points, solid: lasso.solid, logos: on }
        }).collect();
        for part in 0..logos.map_or(0, |logos| logos.count()) {
            let own = wanted.extra.parts.iter().find(|fix| fix.logo == part).copied();
            let fix = own.unwrap_or(wanted.fix);
            let lasso = item.lasso_key(part);
            set_fix(&mut item.fixes, Fix { logo: part, lasso, ..fix });
        }
        self.single_bar.given = (item.fixes.clone(), item.lassos.clone());
    }

    /// Gives Single logo what was changed in its list: settings of their own for parts,
    /// and lassos.
    fn single_bar_changed(&mut self) {
        let Some(item) = self.put_aside.items.first() else { return };
        let (fixes, lassos) = &self.single_bar.given;
        if item.fixes == *fixes && item.lassos == *lassos {
            return;
        }
        let trim = self.settings.saving.single.trim;
        let Some(wanted) = self.single.for_bar(trim) else { return };
        let mut extra = wanted.extra.clone();
        if item.lassos != *lassos {
            let [left, top, right, bottom] = self.single_bar.logo.map(|v| v as f32);
            let (wide, high) = ((right - left).max(1.0), (bottom - top).max(1.0));
            let back = |lasso: &Lasso| Lasso {
                points: lasso.points.iter().map(|[x, y]| [(x - left) / wide, (y - top) / high]).collect(),
                solid: lasso.solid,
                logos: Vec::new(),
            };
            extra.lassos = item.lassos.iter().map(back).collect();
        }
        // Whatever lassos they have.
        let plain = |fix: Fix| Fix { lasso: 0, ..fix };
        let parts = item.fixes.iter().chain(fixes).map(|fix| fix.logo);
        for part in parts.collect::<std::collections::BTreeSet<_>>() {
            let (now, was) = (plain(fix_for(&item.fixes, part)), plain(fix_for(fixes, part)));
            if now == was {
                continue;
            }
            extra.parts.retain(|fix| fix.logo != part);
            // The same as the whole logo is no setting of its own.
            if now != (Fix { logo: part, ..plain(wanted.fix) }) {
                extra.parts.push(now);
            }
        }
        extra.parts.sort_by_key(|fix| fix.logo);
        self.single_bar.given = (item.fixes.clone(), item.lassos.clone());
        self.single.change_from_bar(&wanted.file, extra, &self.settings);
    }
}

impl App {
    /// How many logos the bar of Single logo has.
    pub fn single_bar_count(&self) -> usize {
        let list = if self.is_single_bar { &self.items } else { &self.put_aside.items };
        let less_clear = if self.is_single_bar { self.less_clear } else { self.put_aside.less_clear };
        let cards = list.iter().flat_map(|item| item.cards.iter().flatten());
        cards.filter(|card| card.is_listed(less_clear)).map(|card| card.suspects.len()).sum()
    }
}
