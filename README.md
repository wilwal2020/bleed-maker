<p align="center">
  <img src="assets/icon.png" width="96" alt="Bleed Maker">
</p>

<h1 align="center">Bleed Maker</h1>

<p align="center">
  Adds bleed to artwork, makes the mask path, and turns images into vectors. No AI.
</p>

<p align="center">
  <a href="https://github.com/wilwal2020/bleed-maker/releases/latest/download/Bleed-Maker.exe">
    <img src="docs/download.svg" width="260" alt="Download for Windows">
  </a>
</p>

<p align="center">
  Press the button, then open the file. There is nothing to install.
</p>

![Bleed Maker with a neon logo, its bleed being smoothed](docs/screenshot.png)

> **The first time you open it,** Windows may say that it protected your PC, because the program
> isn't signed. Press **More info**, then **Run anyway**.

## What it does

**Add bleed.** Drop in PDFs or images, from a folder or straight from a mail, and press **Save**. Each one gets a file with bleed and a file
with the mask path, or both in one PDF with the mask as a layer on top. Right-click a file in the list
to save only that one, or tick **Close files when saved** to have them taken off the list. The bleed carries the colour of the artwork's own edge
outwards. Registration marks get none.

**Fix one logo.** Click a logo on the sheet, or point at it and press a key:
- **Clean edge** (C) repaints odd pixels left on its edge.
- **Smooth bleed** (S) takes the streaks out of its bleed.
- **Auto fix** (A) tries the settings of both. It cleans odd pixels off the edge, takes the streaks out
  of the bleed, and changes as little else as it can. The same key undoes it.
- **Solid colour outline** gives the bleed one colour instead: the one most of the edge has, or one you
  choose or pick from the artwork. **Choke** sets how far that colour goes in over the logo, to cover
  wrong pixels on its edge. The other fixes do nothing while it is on.

After C or S, the mouse wheel moves the slider. Escape gives the wheel back to zooming, and
the same key again turns the fix off. Hold B, or hold the **Before** button, to see the logo
without any fix.

**Find bad bleed.** The bar on the right shows the logos that have streaks in their bleed, from every
file. They come from a few leftover pixels on the edge, and each logo has its own sliders to fix it.
The mouse wheel scrolls the list. Click a logo to zoom it with the wheel instead, and drag to move it
around, until it is scrolled out of view. The button in its corner shows it on its sheet. Drag the side of the bar to make it wider.
Files that were added last come first. A logo that is on a sheet more than once is listed once, and
what you do to it there is done to all of them.

**Single logo.** For one logo that is printed in more than one size. Type how tall or wide it should be,
such as 15 cm, and press **Add second size** for the next one. Every size has its own bleed. See them in
separate pictures that move and zoom together, or in one picture with a line between them that you can
drag. The page can end right at the logo and its bleed, with no empty space around it. Each size is saved
as its own files: the bleed, the mask path and, if you like, the original without bleed. All in one PDF
they are layers, with the original at the bottom, or the original stays a separate file.

![One logo in two sizes with different bleed, divided by a line](docs/single-logo.png)

**Image to vector.** Choose how many colours, make some of them see-through, add bleed, and save it as
shapes or as an image.

## Good to know

- Opens PDF, PNG, JPG, TIFF, WebP, BMP and GIF. You can also paste an image with Ctrl+V. What comes
  from the clipboard or a mail is saved in the folder Bleed Maker in your pictures.
- Files are saved beside the original, which is never changed. The folder and the names can be
  changed under **Settings**.
- The mask can get tiny dots in two corners, an empty frame, or both, so that it is as large as the
  artwork and easy to line up. Choose that under **Settings**.
- Sheets are worked on at 300 pixels per inch. RGB artwork is converted to FOGRA39 inks, or keeps its
  own colours if you choose **Keep as RGB** under **Settings**.
- Everything happens on your own computer. Nothing is uploaded.
- The slider at the top changes how bright the see-through background is. It is never saved in a file.
- Choose between twelve colour themes under **Settings**, or make your own.
- Right-click shows the original for as long as you hold it, and Space shows the mask path.
  All keys can be changed under **Settings**.

## Build it yourself

Needs [Rust](https://rustup.rs) on Windows.

```
cargo build --release
```

The program ends up in `target/release/bleed-maker.exe`.
