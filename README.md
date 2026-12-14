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

**Add bleed.** Drop in PDFs or images and press **Save**. Each one gets a file with bleed and a file
with the mask path, or both in one PDF. The bleed carries the colour of the artwork's own edge
outwards. Registration marks get none.

**Fix one logo.** Click a logo on the sheet, or point at it and press a key:
- **Clean edge** (C) repaints odd pixels left on its edge.
- **Smooth bleed** (S) takes the streaks out of its bleed.
- **Auto fix** (A) tries the settings of both. It cleans odd pixels off the edge, takes the streaks out
  of the bleed, and changes as little else as it can. The same key undoes it.

After C or S, the mouse wheel moves the slider. Escape gives the wheel back to zooming, and
the same key again turns the fix off.

**Find bad bleed.** The bar on the right shows the logos that have streaks in their bleed, from every
file. They come from a few leftover pixels on the edge, and each logo has its own sliders to fix it.
The mouse wheel scrolls the list. Click a logo to zoom it with the wheel instead, and drag to move it
around. The button in its corner shows it on its sheet. Drag the side of the bar to make it wider.

**Image to vector.** Choose how many colours, make some of them see-through, add bleed, and save it as
shapes or as an image.

## Good to know

- Opens PDF, PNG, JPG, TIFF, WebP, BMP and GIF. You can also paste an image with Ctrl+V.
- Files are saved beside the original, which is never changed. The folder and the names can be
  changed under **Settings**.
- Sheets are worked on at 300 pixels per inch, and RGB images are converted to FOGRA39 inks.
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
