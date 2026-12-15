//! What is new in each version. Shown once after an update, and when the version number
//! in Settings is clicked.

use eframe::egui::{self, CollapsingHeader, Frame, Label, Margin, Modal, RichText, ScrollArea, Stroke, Ui};

use crate::look::{bold, look};

/// One change. `more` tells how it works, for those that need it, and is folded away.
pub struct Change {
    pub what: &'static str,
    pub more: &'static str,
}

pub struct Release {
    pub version: &'static str,
    /// A superhero for each version: the bigger the change, the bigger the hero.
    pub hero: &'static str,
    pub date: &'static str,
    pub changes: &'static [Change],
}

const fn change(what: &'static str, more: &'static str) -> Change {
    Change { what, more }
}

const fn plain(what: &'static str) -> Change {
    Change { what, more: "" }
}

/// The newest first. The first is always this version.
pub const ALL: &[Release] = &[
    Release {
        version: "1.11.0",
        hero: "Arm-Fall-Off-Boy",
        date: "15 December 2026",
        changes: &[change(
            "What's new: this list",
            "It opens by itself the first time a new version is started, with what changed since the version you had. \
             Click the version number in Settings to see it again. The longer points can be unfolded, like this one.",
        )],
    },
    Release {
        version: "1.10.0",
        hero: "Superman",
        date: "15 December 2026",
        changes: &[
            change(
                "Drop files on a tab",
                "While you drag files over the window, a tile for each tab appears. Let go on a tile to add the files \
                 there, and that tab is opened. Let go anywhere else to add them to the tab you are in.",
            ),
            change(
                "Change the colours of a PDF",
                "The palette button in the tool strip on the left appears for PDFs with shapes in plain colours. It lists \
                 those colours, the most used first, with how much of the artwork each covers. Click a colour, then pick a \
                 new one in the colour square, or press White or Black. As in the file puts it back.\n\n\
                 Every shape in that colour changes, in the bleed and in the saved file. Pictures inside the PDF keep their \
                 colours. Useful when white was sent as yellow so that it can be seen on screen.",
            ),
            change(
                "Close-ups of the worst streaks in Bad bleed",
                "Under Auto fix, choose None, 3 or 5 close-ups. They show the worst spots of each logo up close, on the \
                 left of its card. Click one to zoom the big picture there. Drag the lower right corner of any of them to \
                 make all of them bigger or smaller.\n\n\
                 The small picture in the corner of the card shows the whole logo, with a box around the part the big \
                 picture shows. Click it to see the logo on its sheet. Drag its lower left corner to change its size.",
            ),
            change(
                "Merge files into one",
                "Ctrl+click or Shift+click several files in the list, in Add bleed or Single logo. A Merge box appears \
                 below the list. Choose the spacing between them, and In a row, Grid, or Tallest first (in rows, the \
                 tallest first, for the smallest sheet).\n\n\
                 The new PDF is saved next to the first file and added to the list. Shapes stay shapes. A file you already \
                 changed in the app goes in as a picture, so that your changes are kept.",
            ),
            change(
                "Select several logos, and Separate all",
                "With the Rectangle or Lasso tool, click a logo to select it. Hold Shift to select more, by clicking or \
                 by dragging. Separate all (or Enter) makes a file of each of them. Delete inside and No bleed here work \
                 on all of them at once.\n\n\
                 A selection can be changed after it is drawn: drag the white squares on its corners and sides.",
            ),
            change(
                "Remove alignment marks",
                "A button below Remove background, for files with registration marks. The marks are left out of the \
                 sheet, so they get no bleed and aren't saved. Bring alignment marks back undoes it.",
            ),
            change(
                "No bleed here",
                "Select an area with one of the selection tools and press No bleed here. What is inside gets no bleed, \
                 like an alignment mark, and the bleed of the logos around it goes under it. The areas show as dashed \
                 outlines. Bring bleed back takes them all away.",
            ),
            change(
                "Each logo as its own file",
                "A tick box above Save. Every logo on a sheet is saved as a file of its own, numbered logo 1, logo 2 and \
                 so on in reading order. Small specks stay with the logo nearest them.",
            ),
            plain("Bleed can be 0 mm"),
            change(
                "HEIC photos from phones open",
                "Windows opens them for Bleed Maker. That needs HEIF Image Extensions and HEVC Video Extensions from the \
                 Microsoft Store. If they are missing, Bleed Maker says so.",
            ),
            plain("Save this file, next to Save all"),
            plain("Single logo: Keep original size, and a change of bleed for every size works at once"),
            plain("A save folder for each tab, under Settings"),
            plain("Ctrl+Z undoes in Bad bleed and Single logo"),
            plain("The Delete key deletes what is inside a selection"),
            plain("The file list can be made wider by dragging its edge"),
            change(
                "Remove background: Remove fringe",
                "A new slider that shaves a few pixels off the edge where the background was, to take away a light or \
                 dark rim. The old slider of that name is now called Recolour edge.",
            ),
            plain("Bad bleed: logos of new files come first, and Fix all starts while files are still being checked"),
            plain("AI clean-up: an Original size choice, progress above Send, and the original shows when you click it"),
            plain("Image to vector: colours are picked in a colour square, and changing the size keeps the look"),
            plain("The version is in the title bar, the window opens where you left it, and Add files stays in front"),
        ],
    },
    Release {
        version: "1.9.1",
        hero: "Matter-Eater Lad",
        date: "15 December 2026",
        changes: &[change(
            "PDFs with see-through groups open",
            "A group that is see-through as a whole is drawn by itself first and then laid on the sheet, the way Acrobat \
             and Photoshop show it, so shapes that overlap inside it don't get darker.",
        )],
    },
    Release {
        version: "1.9.0",
        hero: "Thor",
        date: "15 December 2026",
        changes: &[
            plain("Gradients are drawn: straight, round and mesh gradients, also when they fill a shape"),
            plain("Spot colours and other kinds of colour work, in shapes and in pictures"),
            plain("Blend modes such as Multiply, Screen and Overlay mix the way inks mix"),
            plain("Pictures with fewer or more bits per colour, and with hard masks, are drawn"),
            plain("A picture whose data ends too soon is drawn as far as it goes"),
            plain("Illustrator files open, if they were saved with Create PDF Compatible File ticked"),
            plain("SVG files open, at 300 dpi and the size they say they are"),
        ],
    },
    Release {
        version: "1.8.2",
        hero: "Ant-Man",
        date: "15 December 2026",
        changes: &[
            change(
                "The tool bar in AI clean-up",
                "The same tools as in the other tabs: select and delete a part the AI shouldn't touch, take away a \
                 background, take objects out of a PDF, or separate a logo. What goes to Google is the picture after your \
                 edits. The original file is never changed.",
            ),
            change(
                "Ready for vector makes an SVG",
                "When the AI's picture comes back, Bleed Maker traces it, saves it as an SVG next to the original, and \
                 shows it. All letters become shapes. To fine-tune it, right-click it and choose Use in Image to vector.",
            ),
        ],
    },
    Release {
        version: "1.8.1",
        hero: "Hawkeye",
        date: "15 December 2026",
        changes: &[
            plain("AI clean-up: Send this file sends only the one on screen, and Send all is below it"),
            plain("A file can be sent again, and for another task"),
            plain("Hold for before shows the original, as in Add bleed"),
            plain("Upscale draws the picture again at the larger size, and Clean up asks for even outlines"),
            change(
                "New AI tasks",
                "Clean up, no background: both at once. Ready for vector: larger, sharp and in flat colours, with no \
                 background, and then on to Image to vector. Own instructions: write what the AI should do.",
            ),
        ],
    },
    Release {
        version: "1.8.0",
        hero: "Wonder Woman",
        date: "15 December 2026",
        changes: &[
            change(
                "AI clean-up (optional)",
                "A fourth tab sends the logos you choose to Google's image AI, to remove a background, upscale, clean up \
                 a poor logo, or make it ready for Image to vector. Results are new files next to the original. It needs \
                 your own Google API key, which is kept in Windows Credential Manager. Prices are shown before you send, \
                 with a daily limit, and it asks before each file. Nothing else in the app uses it.",
            ),
            plain("Better bleed cleaning, with fewer false alarms, and Skip edge (E)"),
            plain("A tool bar left of the sheet: remove a background, take objects out of a PDF, separate a part"),
            plain("Every tab has the same save options, and remembers its own"),
        ],
    },
    Release {
        version: "1.5.0",
        hero: "The Flash",
        date: "14 December 2026",
        changes: &[
            change(
                "Solid colour outline",
                "Gives the bleed of a logo one colour, the one most of its edge has, or one you choose or click in the \
                 picture. Choke sets how far the colour goes in over the logo, to cover wrong pixels on the edge.",
            ),
            plain("Drag files in, also straight out of a mail"),
            plain("Original as separate file, for a single logo"),
        ],
    },
    Release {
        version: "1.4.0",
        hero: "Spider-Man",
        date: "14 December 2026",
        changes: &[
            plain("Single logo: one logo in up to four sizes, each with its own bleed"),
            plain("No empty space, Original file, and Close files when saved"),
            plain("Before is a button you hold, or B"),
        ],
    },
    Release {
        version: "1.3.0",
        hero: "Black Panther",
        date: "14 December 2026",
        changes: &[
            plain("Before and after, with B"),
            plain("Files no longer stay at Waiting to open on computers with little free memory"),
            plain("PDFs with RGB pictures open, and RGB artwork can keep its colours"),
            plain("Lining up the mask: dots in two corners, a frame, or both"),
        ],
    },
    Release {
        version: "1.2.0",
        hero: "Squirrel Girl",
        date: "14 December 2026",
        changes: &[plain("Colour themes, and your own themes")],
    },
    Release {
        version: "1.1.0",
        hero: "Captain America",
        date: "14 December 2026",
        changes: &[
            plain("Bad bleed: the logos with streaks in their bleed, from every file, with sliders to fix each one"),
            plain("Auto fix (A), and keys for Clean edge (C) and Smooth bleed (S)"),
            plain("Small pictures in the file list, and a see-through background"),
        ],
    },
    Release { version: "1.0.0", hero: "Batman", date: "13 December 2026", changes: &[plain("The first version")] },
];

/// The numbers of a version, to compare them.
fn numbers(version: &str) -> [u32; 3] {
    let mut parts = version.split('.').map(|part| part.trim().parse().unwrap_or(0));
    [(); 3].map(|_| parts.next().unwrap_or(0))
}

/// Which versions are new to someone who had `seen`: those after it, or only this one.
pub fn new_since(seen: &str) -> usize {
    let after = ALL.iter().take_while(|release| numbers(release.version) > numbers(seen)).count();
    if seen.is_empty() { 1 } else { after.max(1) }
}

/// The list, over the window. `new` versions are unfolded. Gives true once it is closed.
pub fn show(ui: &Ui, new: usize) -> bool {
    let look = look(ui);
    let room = ui.ctx().content_rect().size();
    let frame = Frame::new().fill(look.panel).stroke(Stroke::new(1.0, look.edge)).inner_margin(Margin::same(20));
    let shown = Modal::new(egui::Id::unique("changelog")).frame(frame).show(ui.ctx(), |ui| {
        ui.set_width((room.x - 160.0).clamp(360.0, 620.0));
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(bold("What's new", 19.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.add(crate::parts::primary(ui, "Close")).clicked();
            });
        });
        let about = "Every version gets a superhero. The bigger the change, the bigger the hero.";
        ui.label(RichText::new(about).color(look.soft));
        ui.add_space(8.0);
        ScrollArea::vertical().max_height((room.y - 200.0).max(200.0)).auto_shrink([false, true]).show(ui, |ui| {
            for (at, release) in ALL.iter().enumerate() {
                // The version, with its date beside it.
                let mut title = egui::text::LayoutJob::default();
                let (style, font, middle) = (ui.style().as_ref(), egui::FontSelection::Default, egui::Align::Center);
                RichText::new(release.version).strong().size(15.0).append_to(&mut title, style, font.clone(), middle);
                RichText::new(format!("  {}", release.hero)).strong().size(15.0).color(look.accent).append_to(&mut title, style, font.clone(), middle);
                RichText::new(format!("    {}", release.date)).color(look.soft).append_to(&mut title, style, font, middle);
                let header = CollapsingHeader::new(title).id_salt(release.version).default_open(at < new);
                header.show(ui, |ui| {
                    for (number, one) in release.changes.iter().enumerate() {
                        show_change(ui, release.version, number, one);
                    }
                });
                ui.add_space(4.0);
            }
        });
        close
    });
    shown.inner || shown.should_close()
}

fn show_change(ui: &mut Ui, version: &str, number: usize, change: &Change) {
    if change.more.is_empty() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label("•");
            ui.add(Label::new(change.what).wrap());
        });
        return;
    }
    let header = CollapsingHeader::new(change.what).id_salt((version, number)).default_open(false);
    header.show(ui, |ui| {
        ui.add(Label::new(RichText::new(change.more).color(look(ui).soft)).wrap());
        ui.add_space(4.0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_is_this_version_and_they_are_in_order() {
        assert_eq!(ALL[0].version, env!("CARGO_PKG_VERSION"));
        assert!(ALL.windows(2).all(|two| numbers(two[0].version) > numbers(two[1].version)));
        assert!(ALL.iter().all(|release| !release.changes.is_empty() && !release.hero.is_empty()));
        // No hero is used twice.
        let mut heroes: Vec<&str> = ALL.iter().map(|release| release.hero).collect();
        heroes.sort_unstable();
        assert!(heroes.windows(2).all(|two| two[0] != two[1]));
    }

    #[test]
    fn what_is_new_depends_on_the_version_that_was_seen() {
        // From before this list there was nothing to go by.
        assert_eq!(new_since(""), 1);
        assert_eq!(new_since(ALL[2].version), 2);
        assert_eq!(new_since(ALL[0].version), 1);
        assert_eq!(numbers("1.10.0") > numbers("1.9.1"), true);
    }
}
