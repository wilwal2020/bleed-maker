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
        version: "1.18.2",
        hero: "Plastic Man",
        date: "31 December 2026",
        changes: &[
            change(
                "Use what you asked the AI for again",
                "Recent, above the box for the AI in Touch-up, has the last eight things you asked for. Click one, and it \
                 is written for the file on the screen, where you can change it. Own instructions and Anything else have a \
                 list each. Forget these empties it.",
            ),
            change(
                "Each file has its own reference picture",
                "A reference picture went along with every file that was sent. Now it only goes with the file that is on \
                 the screen when you choose it. Right-click another file in the list to use that one.",
            ),
            plain("The files in Add bleed's two lists are no longer tall, with a few letters on each line"),
            plain("A folder can be dropped on the program's icon too"),
        ],
    },
    Release {
        version: "1.18.1",
        hero: "Hourman",
        date: "31 December 2026",
        changes: &[
            change(
                "Large sheets can be made without a mail",
                "The date in the names was only filled in from a mail, and without one the sheets couldn't be made until \
                 a date was typed. Now it is taken from the name of the files, the zip file or the folder they are in, \
                 and else it is the date of today. The window says where it is from, so change it if the order has \
                 another. It can also be left empty, for names without a date.",
            ),
            change(
                "Each file has its own words for the AI",
                "What you write for the AI in Touch-up, and what the text should read, now belong to the file on the \
                 screen. Before, the same words went along with every file. With Own instructions, Send all sends the \
                 files that have some, each with its own. A file the AI made starts with the words it was made with.",
            ),
            plain("A folder can be dropped on the window, or pasted, to add the files in it"),
            plain("The window for the Google key also tells what is sent for the summary of a mail"),
        ],
    },
    Release {
        version: "1.18.0",
        hero: "Giant-Man",
        date: "30 December 2026",
        changes: &[
            change(
                "Small sheets go on large ones by themselves",
                "Drop in the zip file, or the files, with sheets of 45 x 31.7 cm that say how many are needed, such as \
                 15 ark. A window shows them two and two on sheets of 70 x 50 cm: those that are needed as often go \
                 together, and one that is left over goes on twice, with half as many sheets. Click two small sheets to \
                 swap them, and use - and + to change how many. The small marks and the background are taken away, and \
                 the marks of the large sheet are added in IHT BLACK. The artwork keeps its full quality. The new \
                 sheets are called something like 23122026 - Ark 1 - 15 stk, are saved next to the zip file or the \
                 files, and go into Add bleed. Large sheets in one colour that came with them are left as they are.",
            ),
            change(
                "Mails with a WeTransfer link",
                "Drop in the mail and click Open download page. Download the files in your browser, and they come in by \
                 themselves once they are in your Downloads folder. A date written in the mail, such as 23122026, is \
                 filled in for the large sheets.",
            ),
            plain("How many are needed, such as 15 ark, stays thin on those sheets: it gets no bleed, but it is in the mask"),
            plain("A zip file held over the window is shown as one that can be added, and can be dragged straight out of a mail"),
            plain("Large zip files no longer hold up the window, and take less memory"),
        ],
    },
    Release {
        version: "1.17.4",
        hero: "Elongated Man",
        date: "23 December 2026",
        changes: &[change(
            "Logos saved as separate files are named after their own size",
            "In Single logo, when a file with several logos is saved with each logo as its own file, the names used to \
             give the size of all of them together. Now each file is called by the width or height of its own logo, \
             without the bleed. The logos themselves were always the right size. Files saved before keep their old \
             names, so saving again makes new ones beside them.",
        )],
    },
    Release {
        version: "1.17.3",
        hero: "The Atom",
        date: "22 December 2026",
        changes: &[change(
            "Each file from a mail gets its own sizes",
            "When a mail asks for different sizes for different files, Bring in as single logo gives each file its \
             own. Before, it used the sizes in the settings for all of them. Hold the pointer over the button to see \
             which file gets what. A size the mail gives without saying which file it is for goes to the files it says \
             nothing else about, and files without any size get those in the settings.",
        )],
    },
    Release {
        version: "1.17.2",
        hero: "Doorman",
        date: "22 December 2026",
        changes: &[
            change(
                "Backgrounds are removed from PDFs with more pages too",
                "With Remove backgrounds on, each page of a PDF from a mail loses its background layer on the way in, \
                 as PDFs of one page already did. The window where you choose the pages has the same tick, and shows \
                 the pages as they will come in.",
            ),
            plain("Bring in as single logo always shows the new file, also when the files with marks were open"),
            plain("The button that empties one of the two lists looks the same on both"),
        ],
    },
    Release {
        version: "1.17.1",
        hero: "Quicksilver",
        date: "22 December 2026",
        changes: &[
            change(
                "Faster, with the same results",
                "On the files it was tested with, Make vector draws 2 to 5 times as fast, PDFs with large shapes open \
                 up to 4 times as fast, making a picture larger takes about an eighth of the time, and a logo is \
                 saved in two sizes in about 60 % of the time. PDFs that are mostly pictures open about as fast as before.",
            ),
            change(
                "Clean up with AI doesn't hold up the window",
                "In Single logo, the logo is now cut out next to everything else, so the rest can be used meanwhile. \
                 It says that it is getting ready from the moment the button is clicked.",
            ),
            plain("AI clean-up uses less memory with large pictures"),
            plain("The smallest pictures of a mail show first, so a large file doesn't keep the others waiting"),
        ],
    },
    Release {
        version: "1.17.0",
        hero: "Wolverine",
        date: "21 December 2026",
        changes: &[
            change(
                "Touch-up: AI clean-up and vectors in one place",
                "Image to vector and AI clean-up are now one tab, Touch-up, with one list of files. AI clean-up is in \
                 the sidebar at the right edge, and left of it is a sidebar for the outline and the vector: Make \
                 vector traces the image on the screen, and then shows its colours, details and how it is saved. Picture and Vector switch \
                 between the two. Without a Google key, the vector and the outline still work.",
            ),
            change(
                "An outline around a logo",
                "In Touch-up, tick Outline to give the file on the screen an outline, white unless you pick another \
                 colour. Its width is a share of the logo's shorter side, 2 % to start with, so it grows with each \
                 size in Add bleed: thin at 10 cm and thicker at 30 cm. It can be given in millimetres instead, to \
                 be as wide at every size. In Add bleed the size includes the outline, and the bleed and mask path go \
                 around it.",
            ),
            change(
                "Sizes from the mail beside Separate image",
                "When a mail has one file with two logos and two sizes, the sizes show beside Separate image. Pick \
                 one, select a logo and separate it, and that logo gets that size, measured without empty space \
                 around it. The next time, the size that isn't used yet is picked by itself.",
            ),
            change(
                "Each logo in a group of its own, the same at every size",
                "The logos of a file used to be grouped differently at 10 cm than at 30 cm, such as a ring with a dot \
                 in it. Every size now falls apart into the same files.",
            ),
            change(
                "The mask path of one small size",
                "With only one size, such as 10 cm, the mask path is now made at the size the logo has in its file, \
                 when that is larger, and made smaller from there. So it follows the artwork as closely as when a \
                 larger size is chosen too.",
            ),
            change(
                "EPS files with text open",
                "Illustrator EPS files with live text used to stop with an error (\"dict\"). The fonts that come inside \
                 the file are now read, and the text is drawn as sharp shapes. If a font can't be read, that text is \
                 taken from the small preview picture inside the file, so it still looks as it should, only less \
                 sharp. Spot colours and dashed lines in EPS files are read too.",
            ),
            change(
                "Give a file another name",
                "Double-click a file in the list and type the name its saved files should get. The box grows past \
                 the list when the name is long, so all of it shows. Enter keeps it, Escape doesn't, and an empty \
                 name goes back to the file's own. The file itself keeps its name.",
            ),
            change(
                "Sharper vectors from AI clean-up",
                "A vector from AI clean-up, or any SVG, is now opened with three times as many pixels at the same \
                 size on paper. A 10 cm logo stays 10 cm, but larger sizes made of it, such as 30 cm, stay sharp.",
            ),
            change(
                "A bar while AI cleans up a logo",
                "In Single logo, a bar under Clean up with AI shows what is happening: getting it ready, Google \
                 cleaning it up, and putting it back. Google doesn't say how far it is, so that part goes by how long \
                 it usually takes.",
            ),
            change(
                "Save presets",
                "Under Save for files without marks, + New preset keeps the settings for saving that are chosen now, \
                 under a name you type. Clicking a preset saves only the file on the screen that way, whatever is \
                 chosen then. Right-click one to rename it, give it the settings chosen now, or delete it. There can \
                 be as many as you like.",
            ),
            change(
                "Keep vector artwork as vector in Single logo",
                "Single logo has the tick too now, remembered on its own. A PDF of shapes stays sharp at every size, \
                 with the bleed below it.",
            ),
            plain("Arrows beside the size in Single logo make it 0.1 cm larger or smaller"),
            plain("The Lasso button in Bad bleed is a lasso picture instead of the word"),
            plain("Each list in Add bleed has a Clear of its own, beside its name, as well as Clear files for both"),
            plain("A greyed-out file in the other list shows as it is while the pointer is on it"),
            plain("Why a file can't be opened gets the whole width of the list, below its picture"),
        ],
    },
    Release {
        version: "1.16.1",
        hero: "Black Widow",
        date: "20 December 2026",
        changes: &[
            change(
                "The Reference window is a window of its own",
                "It can be moved outside the program, such as beside it on a wide screen. A picture from a mail \
                 shows at once, then goes with the files brought in from that mail, and is only there while one of \
                 them, or a file made from one, is on screen. If the mail is closed without bringing anything in, the \
                 picture stays until you close the window.",
            ),
            change(
                "PMS 100 in the mail",
                "When a mail says PMS 100 is white, the mail window has a PMS 100 is white tick right under the \
                 subject, the same as the one in Settings.",
            ),
            change(
                "Small letters keep their path",
                "Small round letters, such as the C and S in a line of small text, could be taken for holes and left \
                 out of the path. And a detail too faint at a small size to get bleed, but with a path, now gets bleed \
                 like the largest size has it.",
            ),
            change(
                "Each logo in a movable group",
                "Every size is grouped the same as the smallest one, as a larger size could fall apart into more \
                 groups. The boxes of the groups could show up in the wrong place after a file came back from AI \
                 clean-up or got a bleed fix. Holding Shift shows another pointer, and a box drawn with Shift marks \
                 the logos that will be joined.",
            ),
            change(
                "Turn and Flip on the picture",
                "Turn left, Turn right and Flip are now in the lower right corner of the picture in AI clean-up.",
            ),
            change(
                "Name endings for AI files",
                "What is added to the names of files from AI clean-up, of a logo cleaned up with AI and of turned \
                 pictures can be changed in Settings, under Files from AI clean-up.",
            ),
        ],
    },
    Release {
        version: "1.16.0",
        hero: "Hulk",
        date: "19 December 2026",
        changes: &[
            change(
                "Clean up one logo with AI and put it back",
                "Click a logo in a single logo, even one of many in a file, and click Clean up with AI. Only that \
                 logo is sent, cleaned up with its background taken away, and put back exactly where it was. The \
                 other logos stay as they are. The result is a new file, named (AI cleaned logo), which takes the \
                 place of the old one in the list with the same sizes; the customer's file isn't changed. Clicking \
                 the whole logo cleans up all of it. Your API key, the daily limit and Ask before each file is sent \
                 still count.",
            ),
            change(
                "Turn, flip and a reference picture in AI clean-up",
                "Turn left, Turn right and Flip are at the top of AI clean-up and when you right-click a file, for \
                 photos that came in sideways or mirrored. A reference picture, such as a font or a look the \
                 customer wants, can be chosen or pasted under Anything else?, or picked by right-clicking a picture \
                 in the list. It goes along with each picture you send. Files can also be dragged from AI clean-up \
                 to the Add bleed or Image to vector tab at the top.",
            ),
            change(
                "A Reference window",
                "Right-click a picture in a mail, or a file in AI clean-up, and choose Show as a reference. It opens \
                 in a window you can move and resize, which stays on every tab, so you can look at it while you \
                 work.",
            ),
            change(
                "Mails",
                "In Add bleed, the mail chooser's main button is now Bring in as single logo, with the sizes the \
                 mail asks for. Pictures in a mail's text that you leave out, such as logos in signatures, are \
                 remembered and start unticked next time. Mails with PDFs of many pages bring them in again.",
            ),
            change(
                "PMS 100 can be white",
                "Some customers use PMS 100 for white. Tick PMS 100 is white in Settings, under Pantone colours, and \
                 it comes out white. When a mail says so and the tick is off, a note tells you.",
            ),
            change(
                "More files open",
                "Zip files open straight away, with the files in them. EPS files open. PDFs and Illustrator files \
                 that failed or came in empty now open, among them ones with embedded fonts of other kinds \
                 and see-through masks.",
            ),
            change(
                "Alignment marks",
                "Registration marks no longer get bleed. Some shapes were taken for alignment marks when they were \
                 not, and a black stripe along the top is now counted as a mark.",
            ),
            change(
                "Single logos",
                "Auto fix shows when one part of a logo is clicked, and fixes only that part. The smaller sizes get \
                 the outline of the largest, so small letters are no longer lost. With Each logo in a movable group, \
                 Shift and click, or Shift and drag a box, puts logos in one group, also in files without marks, \
                 and each logo keeps its outline in its own group.",
            ),
            change(
                "Image to vector",
                "Smallest detail starts at 0,1 mm and remembers the last one you chose.",
            ),
        ],
    },
    Release {
        version: "1.15.2",
        hero: "Nightcrawler",
        date: "18 December 2026",
        changes: &[change(
            "Square ends on thin lines in Image to vector",
            "The ends of thin lines, such as rules, underlines and the feet of thin letters, came out round, as \
             their two corners are so close together. Image to vector now tells them apart, so the ends are square \
             again, while round ends and small dots stay round. Small dots are also rounder, and the edge follows \
             tight bends more closely, such as where a straight side goes round the end of a line.",
        )],
    },
    Release {
        version: "1.15.1",
        hero: "Cyclops",
        date: "18 December 2026",
        changes: &[change(
            "Sharper corners in Image to vector",
            "Small pictures are enlarged before they are traced, which rounded their corners off a little: boxes, \
             triangles, stars and arrows came out with soft tips. Image to vector now finds where the sides of each \
             corner would meet, also in small and blurry pictures, and puts a sharp corner there. Sharp tips like \
             those of a star stay sharp too. Shapes also need fewer points than before.",
        )],
    },
    Release {
        version: "1.15.0",
        hero: "Mister Fantastic",
        date: "17 December 2026",
        changes: &[
            change(
                "Add bleed and Single logo are one",
                "Add bleed now has two lists side by side, each scrolling by itself: files with alignment marks on \
                 the left, and single logos without them on the right. A new file starts on the left and moves to \
                 the right once it turns out to have no marks; pictures go there at once. Right-click a file to move \
                 it to the other list yourself, and it stays there. \
                 The settings above Save follow the file you are on. Files with marks share them, with the bleed \
                 width now down there too, and it is kept until you change it. Single logos have their own, and \
                 their sizes beside the logo as before. Each list hides its settings by itself, and Close files when \
                 saved stays when they are hidden. Own settings for files with alignment marks is gone, as those \
                 settings are now simply the ones of the left list; what you had set there is used. \
                 Bad bleed shows the logos of every file with marks when you are on one of those, and only the logo \
                 on screen when you are on a single logo. The list you are not on is greyed out, as Save doesn't save \
                 its files. Remove alignment marks moves a file to the list without marks, and Bring alignment marks \
                 back moves it back.",
            ),
            change(
                "Parts of a single logo",
                "A single logo with more than one part, such as a sheet without marks, can be fixed part by part \
                 like a sheet in Add bleed. Click a part on any size to give it its own Clean edge, Skip edge, Smooth \
                 bleed or outline, at every size; click beside the parts to fix the whole logo again. Same as the \
                 whole logo takes a part's own settings away.",
            ),
            change(
                "Lasso for a solid colour outline in one place",
                "Press Lasso on the line of Solid colour outline and draw around a part of a logo. Only that part \
                 gets an outline of one colour, the most common colour of its outer edge, whatever the other settings \
                 are. Specks and holes inside the logo keep what they had, and the outline fades in from the lasso's \
                 line, so it meets the bleed around it without a step. \
                 It is there on each logo in Bad bleed, on the sheet in Add bleed, and on single logos, where a lasso \
                 belongs to every size. Only the left mouse button draws; the other buttons move the view as usual. \
                 Its colour and choke are beside it while Lasso is on, never over the part you drew around. Click the \
                 colour to choose one, or then click the logo to pick the colour that is there. When Lasso is off, a \
                 dashed line shows the parts that the other settings leave alone. Escape stops drawing, and Ctrl+Z \
                 undoes a lasso.",
            ),
            change(
                "Bad bleed for single logos",
                "Bad bleed in the top bar shows, on a single logo, the same bar as in Add bleed, for the logo on screen: \
                 each part of the logo with bad bleed by itself, with its own sliders, Auto fix, Before and Lasso. \
                 What you change there is done to that part only, at every size. The rest keeps the settings of the \
                 whole logo. Click the small picture of the whole sheet to zoom to that part.",
            ),
            change(
                "Every size has the same bleed",
                "A small size could have a much rougher edge than a large size of the same logo, as Clean edge, \
                 Skip edge and Choke counted the same number of pixels at every size. Now they count in pixels of \
                 the largest size and are made smaller with the logo, so every size looks like the largest. Auto fix \
                 looks for its settings on the largest size too.",
            ),
            change(
                "Groups have only the logos you join",
                "With Each logo in a movable group, joining two logos could take in every logo between them, as the \
                 group was the box around the two. Now a group has only the logos you shift-click, and the others \
                 stay groups of their own. A group whose box goes around another logo shows a box on each of its \
                 logos, with a line between them.",
            ),
            change(
                "Make all white makes all of it white",
                "Make all white in Colours now also turns colour blends and pictures inside the file white, and the \
                 smallest shapes too. A logo made white no longer disappears with a white background that was taken \
                 away: what is background is told by the colours the file really has. It stays white with every \
                 tool, not only with Move.",
            ),
            change(
                "Upscaled pictures keep their size",
                "A picture that the AI makes larger gets more pixels in the same space, so it prints as large as the \
                 original instead of larger.",
            ),
            change(
                "A removed file starts afresh",
                "A file you remove and add again no longer keeps what was done to it. To keep that, turn on Remember \
                 what was done to them in Settings, under Files that are removed.",
            ),
            change(
                "Smaller things",
                "Colours can be open with any tool, not only Move. In Remove background and Remove object, hold the \
                 key or button for the original to see the file as it was before anything was taken out. Remove background remembers Also inside the \
                 artwork. In Image to vector, the menu of a file says Move original, as the vector is sent with Send \
                 vector.",
            ),
        ],
    },
    Release {
        version: "1.14.3",
        hero: "Rocket Raccoon",
        date: "17 December 2026",
        changes: &[change(
            "No more specks in the mask",
            "Pictures with thin see-through gaps between their parts gave the mask hundreds of small holes and slivers, \
             so the underbase got specks and small fields inside the logo. Holes narrower than 0.5 mm are now filled \
             in the mask, as they can't be printed anyway. Wider holes, like the inside of a letter, stay as they are.",
        )],
    },
    Release {
        version: "1.14.2",
        hero: "Jubilee",
        date: "17 December 2026",
        changes: &[change(
            "The mask has the same alignment marks as the artwork",
            "The alignment marks are in the mask exactly when they are in the artwork with bleed. Before, the mask \
             could miss them with Keep vector, and the artwork missed them with each logo in a group, so the print \
             machine couldn't line the two up. Marks that are taken off stay off both, as they did before 1.14.1.",
        )],
    },
    Release {
        version: "1.14.1",
        hero: "Wasp",
        date: "17 December 2026",
        changes: &[
            change(
                "The mask keeps the alignment marks",
                "When the alignment marks are taken off the artwork, the mask still has them, in their own place on \
                 the sheet. The print machine lines the mask up with the print by them, so without them the mask could \
                 end up crooked. Without empty space, the page is still large enough for the marks.",
            ),
            change(
                "Text in TrueType fonts",
                "Artwork with live text in a TrueType font could not be opened, and asked to be saved again from \
                 Photoshop. Now that text is drawn like any other.",
            ),
        ],
    },
    Release {
        version: "1.14.0",
        hero: "Doctor Strange",
        date: "16 December 2026",
        changes: &[
            change(
                "A summary of each mail",
                "When a mail is dropped on the window, Gemini reads its text and tells in a few seconds what was ordered: the customer, how \
                 many, the size, the print, delivery, marking and other notes. Choose under What to show which of them you \
                 want, and Copy puts the summary on the clipboard.\n\n\
                 Bleed Maker also suggests what to do with the files. A logo with a size goes to Single logo in that size, \
                 or in two sizes when two are asked for, and a sheet that is ready goes to Add bleed. The mail stays open \
                 until every suggestion was used, so each file can go its own way. It uses the same Google API key as the \
                 AI tab, and can be turned off under What to show.",
            ),
            change(
                "Backgrounds go before the files come in",
                "With Remove backgrounds ticked in the mail window, the background layer of each PDF in a mail is taken \
                 away at once, and the small pictures show them without it. Pictures are left as they are. Under each such file, Bring background back puts \
                 it back, or Remove background takes it away when the tick is off.\n\n\
                 The tabs are at the top of the mail window too, to choose where Bring in puts the files.",
            ),
            change(
                "Own settings for files with alignment marks",
                "Tick Own settings for files with alignment marks, below Save in Add bleed. The settings as they are now \
                 are kept for every file with alignment marks, also the bleed, while other files keep the other settings. \
                 The tick is greyed out when the file you are on has no marks.",
            ),
            change(
                "Vector artwork stays vector",
                "Tick Keep vector artwork as vector, and a PDF made of shapes is saved as it is, sharp at any size, with \
                 the bleed below it as a picture. When there are no pictures in it, the mask is the shapes themselves, \
                 not a traced path. Files with parts changed here, or with red, green and blue or Lab colours, are still \
                 saved as pictures.",
            ),
            change(
                "Join logos into one group",
                "With Each logo in a movable group ticked, a box shows each group. Click one, then Shift and click another \
                 to join them. Shift and a click on a joined group splits it again.",
            ),
            change(
                "Drag files in the list",
                "Drag a file up or down to move it in the list, or onto another tab to move it there. Let go, and that tab \
                 is shown.",
            ),
            change(
                "Every size of a single logo has the same bleed",
                "The bleed of the smaller sizes is now made like that of the largest, so it looks the same on all of them.",
            ),
            change(
                "Ctrl+Z undoes more",
                "Also changes to settings, removed files, background and other changes to a file, joined groups, and sizes \
                 and colours in Single logo and Image to vector. Ctrl+Z undoes the latest change, wherever it was made.",
            ),
            change(
                "A colour square in Image to vector",
                "Click a colour, and choose the new one in a colour square, or type its hex code, instead of typing CMYK \
                 numbers.",
            ),
            change(
                "Make all white",
                "A button at the top of Colours turns every colour in the file white, for a file with many logos that \
                 should all be white. All as in the file brings the colours back, and so does Ctrl+Z.",
            ),
            change(
                "Hide the save settings",
                "Click Hide on the Make line, and only Save and Show in folder are left. Each tab remembers it.",
            ),
            change(
                "Last size left keeps original size",
                "A setting at the top of Sizes in Single logo. When all sizes but one are removed, that one becomes the size \
                 in the file.",
            ),
            plain("The background tool keeps the selection, so only what is selected loses its background"),
            plain("Unticking Keep original size brings back the size it had before"),
            plain("The close-ups in Bad bleeds no longer cover the logo"),
        ],
    },
    Release {
        version: "1.13.2",
        hero: "Bouncing Boy",
        date: "16 December 2026",
        changes: &[
            change(
                "Pantone colours no longer turn white",
                "Illustrator can keep the Lab of a Pantone colour in a colour profile. Bleed Maker read that as red, green \
                 and blue, so a Pantone yellow became white. It is now read as Lab, and keeps its colour.",
            ),
            plain("Alignment marks in plain black in the corners of the sheet are found, and taken away with the others"),
        ],
    },
    Release {
        version: "1.13.1",
        hero: "Color Kid",
        date: "16 December 2026",
        changes: &[
            change(
                "Lab colours become CMYK",
                "Lab colour, like Pantone colours from Illustrator and pictures in Photoshop's Lab mode, is now turned \
                 straight into CMYK, the same way everywhere in the file. It also becomes CMYK when Keep as RGB is chosen \
                 in Settings, as Lab is meant for print.",
            ),
            plain("Lab pictures in a PDF that leave out their own levels have the right colours"),
            plain("Lab TIFF files from Photoshop can be opened"),
        ],
    },
    Release {
        version: "1.13.0",
        hero: "Storm",
        date: "16 December 2026",
        changes: &[
            change(
                "Updates from GitHub",
                "When Bleed Maker starts, it asks GitHub whether there is a newer version. If there is, an Update button \
                 appears at the top, next to What's new. Click it, and the new version is downloaded and put in place of \
                 this one. Then click Restart, or just keep working: the new version starts the next time.\n\n\
                 Only the newest version number is asked for, nothing about you or your files. Turn it off in Settings, \
                 under Updates.",
            ),
            change(
                "Less memory in use",
                "Memory that a closed file used is now handed back to Windows straight away, instead of being kept by \
                 Bleed Maker. On a PC with little memory, Photoshop and the other programs get it back, and more files can \
                 be got ready ahead.",
            ),
            change(
                "The next file is ready sooner",
                "Files are opened and checked ahead in the background, as before, but now starting with the one right \
                 after the file on the screen, as that is the one you go to next.",
            ),
            change(
                "Parts that look alike are one logo",
                "Large letters of a word, or a ball beside a logo, that have the same colour along their edge now count \
                 as one logo, with one Bad bleed card, as they can have the same bleed. Pictures close together that look \
                 different at their edges stay logos of their own.",
            ),
            plain("The bar at the top of a merged file also shows while another tool than Move is chosen"),
        ],
    },
    Release {
        version: "1.12.0",
        hero: "Iron Man",
        date: "16 December 2026",
        changes: &[
            change(
                "Bring in what is in a mail",
                "Drag a mail straight out of Outlook, or out of another mail program, and drop it on the window. Saved \
                 mails work too: drop an .eml or .msg file, or choose one with Add files.\n\n\
                 A window shows everything in the mail: the attachments, and the pictures in the text, each with a small \
                 picture of it and its size. Pictures, PDFs and Illustrator files can be ticked; other files are shown but \
                 can't be brought in. Attachments are ticked to begin with. Pictures in the text, which are mostly \
                 signatures and logos in the footer, are not, unless the mail has nothing else.\n\n\
                 Press Bring in, and the ticked files are added like any other file. A PDF with more pages asks which \
                 pages, as before. A mail inside a mail is looked into as well.",
            ),
            change(
                "Merge from the right-click menu",
                "Select several files in the list with Ctrl+click or Shift+click, right-click one of them and choose \
                 Merge these into one. The box under the list is gone.\n\n\
                 They are fitted together as tightly as can be, for the smallest sheet: the app tries many widths and \
                 orders and keeps the one with the least area.\n\n\
                 While the merged file is on the screen, a bar at the top of the picture shows what it was made from. \
                 Change Space between, or choose Smallest sheet, In a row, Grid or Tallest first, and it is merged again \
                 right away, into the same file. Your choice is kept for the next merge.",
            ),
            change(
                "Each logo in a movable group",
                "The tick under Save, in Add bleed and now also in Single logo. The logos of a sheet are saved in one \
                 file, each in a group of its own, inside one group of all of them, without the alignment marks.\n\n\
                 Placed in Illustrator or InDesign, the whole sheet moves as one at first. Ungroup it, and each logo can be \
                 moved by itself. Tick As separate files instead for a file for each logo, numbered logo 1, logo 2 and \
                 so on.",
            ),
            change(
                "The options above Save are sorted",
                "Make has three buttons: Bleed, Mask and Original. The ones that are lit are made. Under Options are the \
                 rest: All in one PDF, Each logo in a movable group, Path around the bleed and No empty space around it. \
                 Ticks that only matter with another one, like Original as separate file, sit indented below it, and \
                 only show when they do something. Close files when saved moved below the Save button.",
            ),
            change(
                "Bad bleed cards",
                "The close-ups of the worst streaks lie on top of the left side of the big picture, instead of in a column \
                 beside it, so the picture has more room. Clicking one still zooms there.\n\n\
                 The small picture in the top right corner shows the whole file the logo is from, with a box around the \
                 logo, and a second box for the part the big picture shows when zoomed in.",
            ),
            change(
                "Logos close together are split",
                "Large logos that stood only a couple of millimetres apart could be taken as one logo, with one Bad bleed \
                 card for all of them. Now the space a logo may reach across to the next depends on its size: small bits, \
                 like the dot of an i, still join their logo, while large logos close together each get their own card.",
            ),
            change(
                "Selecting",
                "Ctrl+Z takes back the last selection, one at a time, while you select several logos. A corner of a \
                 Lasso drawn by clicks is taken back first.\n\n\
                 Hold Shift while drawing a rectangle, and dashed lines go out from its four sides across the picture, \
                 so you can see what it will touch. Before you start, the lines go through the pointer.\n\n\
                 Drag inside a selection to move it. A click inside it, without moving, selects the logo there instead.",
            ),
            change(
                "The pointer shows what will happen",
                "A plus beside the pointer when Shift or Ctrl adds to a selection, also over the list of files. A move \
                 cross over a selection, and arrows over its handles. A closing mark next to the first corner of a Lasso. \
                 A wand when removing a background.",
            ),
            change(
                "Every page of a PDF gets a picture",
                "When a PDF with more pages is added, some pages showed Can't be shown, because they use things the app \
                 can't draw exactly, like some kinds of text or a rotated page. Those pages are now drawn by Windows' own \
                 PDF reader, only for the picture to choose by. What you add is still drawn exactly, or tells you why it \
                 can't be.",
            ),
            change(
                "Alignment marks in Illustrator files",
                "Some Illustrator files draw their registration marks in a special black colour of their own, instead of \
                 in plain black. Those marks are now found, near the edge of the sheet, so they can be left out like any \
                 other alignment marks.",
            ),
            change(
                "A separated part goes below its file",
                "Separate and Separate all put the new files right below the file they came from in the list, instead of \
                 at the bottom, in every tab.",
            ),
            change(
                "What's new is in the top bar",
                "Press What's new, next to Settings, to open this list at any time. The text is larger, and the window \
                 is as tall as the app window allows.",
            ),
            change(
                "Holding Original while panning",
                "With the Original button held down, dragging the picture kept panning when the pointer left the picture, \
                 but the original stopped showing. Now it keeps showing until you let go.",
            ),
        ],
    },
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
        ui.set_width((room.x - 120.0).clamp(420.0, 900.0));
        // Larger than the rest of the app, to read comfortably.
        let style = ui.style_mut();
        for (kind, size) in [(egui::TextStyle::Body, 16.5), (egui::TextStyle::Button, 16.5), (egui::TextStyle::Small, 13.5)] {
            style.text_styles.insert(kind, egui::FontId::proportional(size));
        }
        style.spacing.item_spacing.y = 7.0;
        style.spacing.icon_width = 16.0;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.label(bold("What's new", 28.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                close = ui.add(crate::parts::primary(ui, "Close").min_size(egui::vec2(110.0, 38.0))).clicked();
            });
        });
        let about = "Every version gets a superhero. The bigger the change, the bigger the hero.";
        ui.label(RichText::new(about).color(look.soft));
        ui.add_space(12.0);
        // As tall as the window allows, also when little is unfolded.
        let high = (room.y - 190.0).max(240.0);
        ScrollArea::vertical().max_height(high).min_scrolled_height(high).auto_shrink([false, false]).show(ui, |ui| {
            for (at, release) in ALL.iter().enumerate() {
                // The version, with its date beside it.
                let mut title = egui::text::LayoutJob::default();
                let (style, font, middle) = (ui.style().as_ref(), egui::FontSelection::Default, egui::Align::Center);
                RichText::new(release.version).strong().size(21.0).append_to(&mut title, style, font.clone(), middle);
                RichText::new(format!("  {}", release.hero)).strong().size(21.0).color(look.accent).append_to(&mut title, style, font.clone(), middle);
                RichText::new(format!("    {}", release.date)).size(15.0).color(look.soft).append_to(&mut title, style, font, middle);
                let header = CollapsingHeader::new(title).id_salt(release.version).default_open(at < new);
                header.show(ui, |ui| {
                    for (number, one) in release.changes.iter().enumerate() {
                        show_change(ui, release.version, number, one);
                    }
                });
                ui.add_space(10.0);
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
