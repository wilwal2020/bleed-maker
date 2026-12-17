//! A logo in the bar with bad bleed, or several that look the same, and the pictures
//! of it. Small ones are kept for as long as the file is in the list, so that they are
//! there at once when it is scrolled back into view.

use std::{cmp::Reverse, sync::Arc};

use eframe::egui::{Color32, Pos2, Rect, Ui, Vec2, pos2, vec2};

use crate::{
    App, Item, WHOLE_SHEET,
    bleed::Fix,
    fix_for,
    parts::{Spot, View},
    picture::Picture,
    thumb::Thumb,
    worker::{CutOut, ForLogo, Side, Suspect},
};

/// From how many pixels of streaks in one spot it is clear that the bleed is bad.
pub const CLEAR: f32 = 26.5;
/// How many pixels the logos that are out of view may have, apart from their small
/// pictures.
const KEEP: f32 = 20e6;
/// How many ways to show a logo stay ready while it is in view.
const READY: usize = 4;

/// How to show a logo: with how much bleed, and what was done to it.
pub type Way = (f32, Side);

pub struct Card {
    /// The worst one first.
    pub suspects: Vec<Arc<Suspect>>,
    /// Which of them is shown.
    pub front: usize,
    pub pictures: Vec<Alone>,
    /// The way it was drawn last, for until the one that is wanted is ready.
    pub drawn: Option<Way>,
    /// The one to draw that is being made.
    awaited: Option<Way>,
    /// What can't be made.
    broken: Vec<Way>,
    /// The settings that were found for each: the logo, for how much bleed, and nothing
    /// if it has no streaks.
    pub answers: Vec<(usize, f32, Option<Fix>)>,
    pub view: View,
    /// The logo that the view belongs to, and where its picture starts on the sheet.
    pub looks_at: Option<(usize, Vec2)>,
    /// Whether it is so close that the small picture isn't sharp.
    pub close: bool,
    /// Whether the user finds its bleed fine.
    pub hidden: bool,
    pub in_view: bool,
    /// Whether a little scrolling brings it into view.
    pub near: bool,
    /// Its top in the window.
    pub top: f32,
    /// How high the buttons and sliders below the picture are.
    pub below: f32,
    #[cfg(test)]
    pub place: Option<Rect>,
    /// When it was last in view.
    pub seen: u64,
}

/// One logo by itself, shown in one way.
pub struct Alone {
    way: Way,
    /// Where it starts on the sheet, and its size there.
    pub corner: Vec2,
    pub size: Vec2,
    small: Thumb,
    whole: Option<Picture>,
    /// When it was last drawn.
    pub used: u64,
}

/// Red, green and blue without the opacity, unless it is mostly see-through.
pub fn plain_colour([r, g, b, opacity]: [u8; 4]) -> Option<[u8; 3]> {
    let plain = |v: u8| (f32::from(v) * 255.0 / f32::from(opacity)).round().min(255.0) as u8;
    (opacity >= 128).then(|| [r, g, b].map(plain))
}

impl Alone {
    pub fn is(&self, (bleed, side): Way) -> bool {
        self.way.0 == bleed && self.way.1 == side
    }

    pub fn logo(&self) -> usize {
        self.way.1.logo()
    }

    /// Whether the small picture has fewer pixels than the screen at this zoom.
    pub fn is_too_small(&self, zoom: f32) -> bool {
        /// How much closer than its own size it still looks sharp.
        const SHARP: f32 = 1.15;
        zoom > SHARP * self.small.size().x / self.size.x
    }

    fn leave_screen(&mut self) {
        self.small.leave_screen();
        self.whole.iter_mut().for_each(Picture::leave_screen);
    }

    /// The colour on screen at a place in the picture, unless it is empty there.
    pub fn colour_at(&self, place: Vec2) -> Option<[u8; 3]> {
        let inside = place.x >= 0.0 && place.y >= 0.0 && place.x < self.size.x && place.y < self.size.y;
        let pixel = match &self.whole {
            _ if !inside => return None,
            Some(whole) => {
                let whole = whole.preview();
                whole.sheet().visible(place.y as usize * whole.sheet().width + place.x as usize)
            }
            None => {
                let spot = place * self.small.size() / self.size;
                self.small.pixel(spot.x as usize, spot.y as usize)
            }
        };
        plain_colour(pixel)
    }

    pub fn draw(&mut self, ui: &Ui, space: Rect, spot: Spot) {
        let painter = ui.painter().with_clip_rect(space);
        if let Some(whole) = &mut self.whole {
            return whole.draw(&painter, spot.centre, spot.middle, spot.zoom);
        }
        let scale = ui.ctx().pixels_per_point();
        let place = Rect::from_min_max(spot.in_window(Vec2::ZERO, scale), spot.in_window(self.size, scale));
        let all = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
        painter.image(self.small.texture(ui.ctx()).id(), place, all, Color32::WHITE);
    }
}

impl Card {
    /// Puts logos that look the same together.
    pub fn all(suspects: Vec<Suspect>) -> Vec<Self> {
        let mut cards: Vec<Self> = Vec::new();
        for suspect in suspects {
            let (twin, suspect) = (suspect.twin, Arc::new(suspect));
            match cards.iter_mut().find(|card| card.id() == twin) {
                Some(card) => card.suspects.push(suspect),
                None => cards.push(Self::new(suspect)),
            }
        }
        cards
    }

    fn new(suspect: Arc<Suspect>) -> Self {
        Self {
            suspects: vec![suspect],
            front: 0,
            pictures: Vec::new(),
            drawn: None,
            awaited: None,
            broken: Vec::new(),
            answers: Vec::new(),
            view: WHOLE_SHEET,
            looks_at: None,
            close: false,
            hidden: false,
            in_view: false,
            near: false,
            top: 0.0,
            below: 0.0,
            #[cfg(test)]
            place: None,
            seen: 0,
        }
    }

    /// Where it was drawn.
    #[cfg(test)]
    pub fn place(&self) -> Rect {
        self.place.expect("it was drawn")
    }

    /// How far the bleed above the logo, at this many pixels from the left of
    /// the sheet, is from the colour 60 pixels to the left of there. On screen.
    #[cfg(test)]
    pub fn colours_above(&self, x: usize) -> i32 {
        let drawn = self.drawn.expect("it was drawn");
        let shown = self.pictures.iter().find(|picture| picture.is(drawn)).expect("it was made");
        assert_eq!(shown.size, shown.small.size());
        let (left, top) = (x - shown.corner.x as usize, 97 - shown.corner.y as usize);
        let [one, other] = [left, left - 60].map(|x| shown.small.pixel(x, top));
        (0..4).map(|i| (i32::from(one[i]) - i32::from(other[i])).abs()).sum()
    }

    /// Always the same, whichever is shown.
    pub fn id(&self) -> usize {
        self.suspects[0].bad.logo
    }

    pub fn shown(&self) -> &Arc<Suspect> {
        &self.suspects[self.front]
    }

    /// The logo that is shown.
    pub fn logo(&self) -> usize {
        self.shown().bad.logo
    }

    /// All of them, with the one that is shown first.
    pub fn logos(&self) -> Vec<usize> {
        let rest = (0..self.suspects.len()).filter(|&at| at != self.front);
        std::iter::once(self.front).chain(rest).map(|at| self.suspects[at].bad.logo).collect()
    }

    pub fn has(&self, logo: usize) -> bool {
        self.suspects.iter().any(|suspect| suspect.bad.logo == logo)
    }

    pub fn suspect_of(&self, logo: usize) -> Option<Arc<Suspect>> {
        self.suspects.iter().find(|suspect| suspect.bad.logo == logo).cloned()
    }

    /// What was found for a logo with this much bleed.
    pub fn answer(&self, logo: usize, bleed: f32) -> Option<Option<Fix>> {
        self.answers.iter().find(|answer| answer.0 == logo && answer.1 == bleed).map(|answer| answer.2)
    }

    pub fn has_picture(&self, way: Way) -> bool {
        self.pictures.iter().any(|picture| picture.is(way))
    }

    /// A new picture of one of them, or nothing if it can't be made.
    pub fn take(&mut self, bleed: f32, side: Side, new: Option<CutOut>) {
        let way = (bleed, side);
        let Some(CutOut { corner, size, small, whole }) = new else { return self.broken.push(way) };
        if self.awaited == Some(way) {
            self.drawn = Some(way);
        }
        let [corner, size] = [corner, size].map(|v| vec2(v[0] as f32, v[1] as f32));
        self.pictures.retain(|picture| !picture.is(way));
        self.pictures.push(Alone { way, corner, size, small, whole: whole.map(Picture::new), used: self.seen });
        if self.pictures.len() >= READY + self.suspects.len() {
            let is_needed = |picture: &Alone| picture.is(way) || self.drawn.is_some_and(|drawn| picture.is(drawn));
            let others = self.pictures.iter().enumerate().filter(|(_, picture)| !is_needed(picture));
            if let Some((oldest, _)) = others.min_by_key(|(_, picture)| picture.used) {
                self.pictures.remove(oldest);
            }
        }
    }

    fn lacks(&self, way: Way, whole: bool) -> bool {
        let has = |picture: &Alone| picture.is(way) && (!whole || picture.whole.is_some());
        !self.pictures.iter().any(has) && !self.broken.contains(&way)
    }

    /// Hidden ones are not in the list, and unless they are asked for also not those that
    /// may well be fine.
    pub fn is_listed(&self, less_clear: bool) -> bool {
        !self.hidden && (less_clear || self.is_clear())
    }

    pub fn is_clear(&self) -> bool {
        self.suspects[0].bad.score >= CLEAR
    }

    /// Height for each point of width.
    pub fn shape(&self) -> f32 {
        let [left, top, right, bottom] = self.suspects[0].bad.area.map(|v| v as f32);
        ((bottom - top) / (right - left)).clamp(0.4, 1.1)
    }

    /// Frees the graphics card, and what can be made again. The small picture that was
    /// drawn last stays.
    pub fn leave_view(&mut self) {
        if std::mem::take(&mut self.in_view) {
            let drawn = self.drawn;
            self.pictures.retain(|picture| drawn.is_none_or(|drawn| picture.is(drawn)));
            self.pictures.iter_mut().for_each(Alone::leave_screen);
        }
    }
}

impl App {
    /// Makes the picture of a logo that is needed most: those in view first, then what
    /// they can be switched to, and then those further down, so that they are there
    /// before they come into view.
    pub fn make_card(&mut self) {
        if !self.bar_is_shown() || self.cutting {
            return;
        }
        let (bleed_of, idle) = (self.bleeds(), self.opening.is_none());
        let wants = |item: &Item, card: &Card, step: usize| {
            let bleed = bleed_of(&item.path);
            let logo = card.logo();
            let side = Side::Bleed(item.shown_fix(logo));
            let back = item.looking_back.contains(&logo);
            let other = if back { fix_for(&item.fixes, logo) } else { Fix::nothing(logo) };
            let (fits, side, whole) = match step {
                0 => (card.in_view, side, card.close),
                1 => (card.in_view, Side::Bleed(other), card.close),
                2 => (card.in_view, Side::Original(logo), card.close),
                3 => (card.near, side, false),
                _ => (idle, side, false),
            };
            (fits && card.lacks((bleed, side), whole)).then_some((side, whole))
        };
        let order = self.order();
        let next = (0..5).find_map(|step| {
            order.iter().find_map(|&(at, card)| {
                let item = &self.items[at];
                let (side, whole) = wants(item, &item.cards.as_ref()?[card], step)?;
                Some((at, card, side, whole, step))
            })
        });
        let Some((at, card, side, whole, step)) = next else { return };
        let item = &mut self.items[at];
        let Some(card) = item.cards.as_mut().and_then(|cards| cards.get_mut(card)) else { return };
        let bleed = bleed_of(&item.path);
        if ![1, 2].contains(&step) {
            card.awaited = Some((bleed, side));
        }
        let (file, suspect) = (item.path.clone(), card.shown().clone());
        let lassos = match side {
            Side::Bleed(fix) => item.lassos_on(fix),
            Side::Original(_) => Vec::new(),
        };
        self.cutting = true;
        let _ = self.cuts.send(ForLogo::CutOut { file, bleed, suspect, side, whole, lassos });
    }

    /// Drops every pixel of the logos that were out of view longest, if there are many.
    /// Their small pictures stay.
    pub fn forget_old_cards(&mut self) {
        let cards = self.items.iter_mut().flat_map(|item| item.cards.iter_mut().flatten());
        let is_large = |card: &&mut Card| !card.in_view && card.pictures.iter().any(|picture| picture.whole.is_some());
        let mut away: Vec<&mut Card> = cards.filter(is_large).collect();
        away.sort_by_key(|card| Reverse(card.seen));
        let mut total = 0.0;
        for picture in away.into_iter().flat_map(|card| &mut card.pictures) {
            total += picture.size.x * picture.size.y;
            if total > KEEP {
                picture.whole = None;
            }
        }
    }
}
