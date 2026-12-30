<p align="center">
  <img src="assets/icon.png" width="96" alt="Bleed Maker">
</p>

<h1 align="center">Bleed Maker</h1>

<p align="center">
  Adds bleed to print artwork, makes the mask path, and turns images into vectors.<br>
  It works on your own computer. With a Google key of your own, it can also clean up logos and sum up mails with Google's AI.
</p>

<p align="center">
  <a href="https://github.com/wilwal2020/bleed-maker/releases/latest/download/Bleed-Maker.exe">
    <img src="docs/download.svg" width="260" alt="Download for Windows">
  </a>
</p>

<p align="center">
  Press the button, then open the file. There is nothing to install.
</p>

![Bleed Maker with a sheet of logos, and the bad bleed bar on the right](docs/screenshot.png)

<sub>The pictures on this page are from an earlier version, so some tabs and buttons have moved.</sub>

> **The first time you open it,** Windows may say that it protected your PC, because the program
> isn't signed. Press **More info**, then **Run anyway**.

## Two tabs

| Tab | For |
|---|---|
| **Add bleed** | Sheets and logos that need bleed and a mask path. Sheets with alignment marks are in the list on the left. Single logos, which can be printed in more than one size, are in the list on the right. |
| **Touch-up** | Turning an image into shapes with a few colours, and giving a logo an outline. With your own Google key also removing a background, upscaling or cleaning up a poor logo with AI. |

Files go to the right list by themselves. Right-click one to move it to the other list or tab, or drag it onto a tab.

## Add bleed

Drop in PDFs, images, folders, zip files or whole mails, and press **Save**. Each file gets a
copy with bleed and a file with the mask path, or both in one PDF with the mask as a layer on top.
The bleed carries the colour of the artwork's own edge outwards, and registration marks get none.
If a PDF has more pages, you choose which of them to add.

Sheets of 45 x 31.7 cm that say how many are needed, such as "15 ark", can go on sheets of 70 x 50 cm.
Drop them in, or the zip file they came in: a window shows them two and two, where they can be swapped
and counted, and **Make sheets** makes the large ones, without the small marks and background and with
marks of their own. A mail with a WeTransfer link opens the download page, and the files come in once
they are downloaded.

Right-click a file in the list to save only that one, to move it to another tab, or to remove its background.
Tick **Close files when saved** to have saved files taken off the list.

### Mails

Drag a mail out of Outlook or another mail program, or drop in a saved .eml or .msg file. A window shows
the attachments and the pictures in it, and you tick what to bring in, with background layers of PDFs
taken away if you like.

With a Google key, Gemini also sums up the order: the customer, sizes, print, delivery and so on, and
suggests what to do with each file. See [what is sent to Google](#what-is-sent-to-google).

### Fix a logo

Click a logo on the sheet, or point at it and press a key:

- **Clean edge** (C) repaints odd pixels left on its edge.
- **Skip edge** (E) starts the bleed a few pixels further in, for logos whose whole edge has something
  of an old background in it. The bleed covers those pixels too, so the logo keeps its size.
- **Smooth bleed** (S) takes the streaks out of its bleed, with a colour that is really on the edge.
- **Auto fix** (A) tries all three and picks a bleed without streaks that looks like it belongs to
  the logo. It leaves thin outlines alone and changes as little else as it can. Press A again to undo it.
- **Solid colour outline** gives the bleed one colour: the one most of the edge has, or one you
  choose or pick from the artwork. **Choke** sets how far that colour reaches in over the logo, to cover
  wrong pixels on its edge. The other fixes are off while it is on.

After C, E or S the mouse wheel moves the slider. Escape gives the wheel back to zooming, and the same
key again turns the fix off. Hold B, or the **Before** button, to see the logo without any fix.

### Find bad bleed

The bar on the right lists the logos, from every file, that have streaks in their bleed. They come from a
few leftover pixels on the edge, and each logo has its own sliders to fix it. Click a logo to zoom it with
the wheel and drag it around. The button in its corner shows it on its sheet. The newest files come
first, and a logo that is on a sheet more than once is listed once: what you do to it is done to all of them.

### Tools

The tool bar left of the sheet has these tools:

- **Remove background.** Choose the wand and click the background of an image. Change the tolerance
  until only that is gone. **Remove fringe** takes away what is left on the edge by giving the edge the
  colour from a few pixels further in, so the logo keeps its size. **Smooth** and **Feather** soften
  the edge. A PDF with its background as a separate object loses it with one button, and you can click
  any other shape, text or picture in it to leave that out.
- **Separate image.** Select a part with the rectangle, the lasso or the polygonal lasso, and it
  becomes its own file in the list.

![A logo on white paper, with the white removed](docs/background.png)

### Single logos in more sizes

For one logo printed in more than one size. Type how tall or wide it should be, such as 15 cm, and press
**Add second size** for the next one. Every size has its own bleed. Compare them in separate pictures
that move and zoom together, or in one picture divided by a line you can drag. Click a size to fix its
bleed.

A logo with more than one part can be fixed part by part: click a part to give it its own bleed fix at
every size, or click beside the parts to fix all of it.

Each size is saved as its own files: the bleed, the mask path and, if you like, the original without
bleed. All in one PDF they are layers, with the original at the bottom, or the original stays a separate
file. Which sizes a new logo starts with is under **Settings**.

![One logo in two sizes with different bleed, divided by a line](docs/single-logo.png)

## Touch-up

**Make vector** traces the image on the screen. Choose how many colours, make some of them see-through,
and save it as shapes or as an image. **Outline** puts an outline around a logo, white unless you pick
another colour, that grows with the size it is printed in. Neither needs a key or the internet.

### AI clean-up (optional)

This sends the images you choose to **Nano Banana 3**, Google's image model, and puts what comes back
next to the original as a new file. No image is sent until you have added a key and pressed **Send**. In
Add bleed, **Clean up with AI** does the same for one logo you clicked, and puts it back where it was.

| Task | What you get | Saved as |
|---|---|---|
| **Remove background** | The logo on a see-through background, with soft glows kept. | `Logo (AI no background).png` |
| **Clean up, no background** | Both at once: a poor logo redrawn cleanly, on a see-through background. | `Logo (AI clean, no background).png` |
| **Upscale** | The same picture drawn again larger, with sharp detail, up to 8K. | `Logo (AI upscaled).png` |
| **Clean up** | A blurry or blocky logo redrawn cleanly, with the same shapes and text. | `Logo (AI clean-up).png` |
| **Ready for vector** | Drawn again larger and sharp, in flat colours, with no background, then traced into shapes by Bleed Maker itself and shown. The picture it was traced from is kept beside it. | `Logo (AI for vector).svg` |
| **Own instructions** | Whatever you write, such as "make the black outline smooth and the same thickness all the way round". | `Logo (AI edit).png` |

Every task also has a box for **anything else** you want, added to what it asks for. Clean up already
asks for smooth, even outlines, as a messy outline makes messy bleed.

**Send this file** sends only the one you are looking at, and **Send all** the ones that haven't had
that task done yet. The result is shown when it comes back: hold B, or the **Hold for before** button, to
see the original. The AI
sometimes changes more than it should, such as a letter or a shape. Bleed Maker compares the result
with the original and warns you when too much of it is different. The original is never changed.

The tool bar is here too. Remove a part the AI shouldn't touch, take away a background, or separate a
logo into its own file before you send it. What goes to Google is the picture as it is after that.

### Getting a key

**Touch-up** shows you how:

1. Open [Google AI Studio](https://aistudio.google.com/apikey) and sign in with a Google account.
2. Press **Create API key**.
3. Set up billing for that project. Nano Banana 3 has no free use, and Google asks you to pay at least
   $5 (about 50 kr) in advance.
4. Paste the key into Bleed Maker, press **Test key** (free), then **Save key**.

If PhotoCraft is on the same PC, Bleed Maker can use its key. The key is kept in Windows Credential
Manager on your PC, not in a file, and you can forget it again from the **API key** button.

### What it costs

Google charges for each image, and Bleed Maker shows the price in kroner before you send. The price comes
from what Google really charged, with the day's dollar rate from Norges Bank.

- Any task at 2K: about **0,60 kr** an image.
- Any task at 4K, such as upscaling: about **1,25 kr** an image.

It stops for the day at a limit you choose (20 kr to start with).

### What is sent to Google

- The images you send, to Google's servers in the USA, without their file names.
- With a key saved, the text of each mail you drop in, with its subject, sender, date and the names of
  its attachments, for the summary. The attachments themselves are not sent. To turn it off, untick
  **Summarise every mail** under **What to show** in the mail window.
- Bleed Maker asks Google not to keep the images. On a paid key, Google says it doesn't use them to
  improve its products.
- An image that comes back carries Google's invisible SynthID watermark.
- By default Bleed Maker asks before each image is sent. Only send artwork the customer is happy for you
  to send.

## Saving

Sheets with marks and single logos each remember their own choices: the bleed, the mask, the original, all in one
PDF, a path around the bleed that cuts off everything outside it, and no empty space around the artwork.
Files are saved next to the original, which is never changed. The folder and the names can be changed
under **Settings**.

## Good to know

- Opens PDF, Illustrator (AI), EPS, SVG, PNG, JPG, TIFF, WebP, HEIC, BMP and GIF, and zip files and mails with those in them. Paste an image with Ctrl+V.
  What comes from the clipboard or a mail is saved in the folder Bleed Maker in your Pictures.
- Gradients, spot colours and other kinds of colour, and blend modes such as Multiply are drawn the
  way they print. An Illustrator file needs to be saved with **Create PDF Compatible File** ticked.
- Sheets are worked on at 300 pixels per inch. RGB artwork is converted to FOGRA39 inks, or keeps its
  own colours if you choose **Keep as RGB** under **Settings**.
- The mask can get tiny dots in two corners, an empty frame, or both, so that it is as large as the
  artwork and easy to line up. That is for **Add bleed** only, and can be limited to artwork with
  registration marks.
- Apart from AI clean-up and mail summaries, which need your own Google key, your files and mails stay
  on your own computer.
- When it starts, it asks GitHub whether there is a newer version, and an **Update** button shows if there
  is. Nothing about you or your files is sent, and it can be turned off under **Settings**.
- The slider at the top sets how bright the see-through background is, or tick the box beside it for
  one colour. It is never saved in a file.
- Choose between twelve colour themes under **Settings**, or make your own.
- Hold the right mouse button to see the original, and Space to see the mask path. All keys can be
  changed under **Settings**.

## Build it yourself

Needs [Rust](https://rustup.rs) on Windows.

```
cargo build --release
```

The program ends up in `target/release/bleed-maker.exe`.
