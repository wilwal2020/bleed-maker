//! Zip files: what in them can be brought in is taken out, as if it was dropped.

use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
};

use crate::image_file::is_usable;

pub fn is_zip(file: &Path) -> bool {
    file.extension().is_some_and(|kind| kind.eq_ignore_ascii_case("zip"))
}

/// The files in a zip file that can be brought in, kept until the app closes. Folders in it
/// are left out of their names.
pub fn take_out(file: &Path) -> Result<Vec<PathBuf>, String> {
    let bytes = std::fs::read(file).map_err(|why| format!("Can't open this zip file ({why})"))?;
    let mut kept = Vec::new();
    // One at a time, as together they can be larger than the memory that is free.
    each_file(&bytes, |name, contents| {
        let to = crate::paste::keep_file(&name, &contents).map_err(|why| format!("Couldn't take {name} out of the zip file ({why})"))?;
        FROM.lock().unwrap_or_else(|broken| broken.into_inner()).insert(to.clone(), file.to_owned());
        kept.push(to);
        Ok(())
    })?;
    Ok(kept)
}

/// The zip files that files were taken out of.
static FROM: Mutex<BTreeMap<PathBuf, PathBuf>> = Mutex::new(BTreeMap::new());

/// The zip file this was taken out of, if it was.
pub fn taken_from(file: &Path) -> Option<PathBuf> {
    FROM.lock().unwrap_or_else(|broken| broken.into_inner()).get(file).cloned()
}

/// Gives the name and contents of every file in a zip file that can be brought in.
fn each_file(bytes: &[u8], mut give: impl FnMut(String, Vec<u8>) -> Result<(), String>) -> Result<(), String> {
    const BROKEN: &str = "This zip file is broken";
    let u16_at = |at: usize| bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize);
    let u32_at = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    // The end record is at the end, before a comment of at most 64 KB.
    let earliest = bytes.len().saturating_sub(22 + 0xFFFF);
    let end = (earliest..=bytes.len().saturating_sub(22)).rev().find(|&at| u32_at(at) == Some(0x0605_4b50)).ok_or(BROKEN)?;
    let count = u16_at(end + 10).ok_or(BROKEN)?;
    let mut at = u32_at(end + 16).ok_or(BROKEN)?;
    if count == 0xFFFF || at == 0xFFFF_FFFF {
        return Err("This zip file is too large to open here. Unzip it first".into());
    }
    let mut found = false;
    let mut locked = false;
    for _ in 0..count {
        if u32_at(at) != Some(0x0201_4b50) {
            return Err(BROKEN.into());
        }
        let field = |offset: usize| u16_at(at + offset).ok_or(BROKEN);
        let (flags, method) = (field(8)?, field(10)?);
        let size = u32_at(at + 20).ok_or(BROKEN)?;
        let (name_length, extra, comment) = (field(28)?, field(30)?, field(32)?);
        let local = u32_at(at + 42).ok_or(BROKEN)?;
        let raw = bytes.get(at + 46..at + 46 + name_length).ok_or(BROKEN)?;
        at += 46 + name_length + extra + comment;

        let name = if flags & 0x800 != 0 { String::from_utf8_lossy(raw).into_owned() } else { raw.iter().map(|&b| old_letter(b)).collect() };
        // Only the name of the file, without its folders.
        let Some(name) = name.rsplit(['/', '\\']).next().map(str::to_owned) else { continue };
        let hidden = name.starts_with('.') || raw.starts_with(b"__MACOSX");
        if name.is_empty() || hidden || !is_usable(Path::new(&name)) {
            continue;
        }
        if flags & 1 != 0 {
            locked = true;
            continue;
        }
        if u32_at(local) != Some(0x0403_4b50) {
            return Err(BROKEN.into());
        }
        let start = local + 30 + u16_at(local + 26).ok_or(BROKEN)? + u16_at(local + 28).ok_or(BROKEN)?;
        let packed = bytes.get(start..start + size).ok_or(BROKEN)?;
        let contents = match method {
            0 => packed.to_vec(),
            8 => {
                let mut contents = Vec::new();
                flate2::read::DeflateDecoder::new(packed).read_to_end(&mut contents).map_err(|_| BROKEN)?;
                contents
            }
            _ => return Err("This zip file is packed in a way that can't be opened here. Unzip it first".into()),
        };
        give(name, contents)?;
        found = true;
    }
    if !found {
        return Err(match locked {
            true => "This zip file has a password. Unzip it first".into(),
            false => "There are no images, PDFs, Illustrator files or mails in this zip file".into(),
        });
    }
    Ok(())
}

/// A letter of a name from a zip file made on Windows, which has the letters of old Western
/// European DOS.
fn old_letter(byte: u8) -> char {
    const UPPER: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{AD}±‗¾¶§÷¸°¨·¹³²■\u{A0}";
    match byte {
        0..0x80 => byte as char,
        _ => UPPER.chars().nth(usize::from(byte - 0x80)).unwrap_or('_'),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    /// A zip file with these files, packed or not.
    pub fn zipped(files: &[(&[u8], &[u8], bool, u16)]) -> Vec<u8> {
        let (mut out, mut central) = (Vec::new(), Vec::new());
        for &(name, contents, packed, flags) in files {
            let data = match packed {
                true => {
                    let mut packer = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                    packer.write_all(contents).unwrap();
                    packer.finish().unwrap()
                }
                false => contents.to_vec(),
            };
            let method: u16 = if packed { 8 } else { 0 };
            let local = out.len() as u32;
            out.extend(0x0403_4b50_u32.to_le_bytes());
            out.extend([20, 0]);
            out.extend(flags.to_le_bytes());
            out.extend(method.to_le_bytes());
            out.extend([0; 8]);
            out.extend((data.len() as u32).to_le_bytes());
            out.extend((contents.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend([0, 0]);
            out.extend(name);
            out.extend(&data);
            central.extend(0x0201_4b50_u32.to_le_bytes());
            central.extend([20, 0, 20, 0]);
            central.extend(flags.to_le_bytes());
            central.extend(method.to_le_bytes());
            central.extend([0; 8]);
            central.extend((data.len() as u32).to_le_bytes());
            central.extend((contents.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0; 12]);
            central.extend(local.to_le_bytes());
            central.extend(name);
        }
        let start = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50_u32.to_le_bytes());
        out.extend([0; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    fn files_in(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
        let mut found = Vec::new();
        each_file(bytes, |name, contents| {
            found.push((name, contents));
            Ok(())
        })?;
        Ok(found)
    }

    #[test]
    fn what_can_be_brought_in_is_taken_out_of_a_zip_file() {
        let logo = b"a made-up logo".repeat(50);
        let zip = zipped(&[
            (b"Kunde/logo.png", &logo, true, 0),
            (b"Kunde/notes.txt", b"not a logo", false, 0),
            (b"__MACOSX/Kunde/._logo.png", b"junk", false, 0),
            // A name from Windows, in old DOS letters: "bl\xe5" is "blå" there.
            (b"bl\x86 ark.pdf", b"%PDF-1.4", false, 0),
            (b"b\xc3\xb8t.ai", b"%PDF-1.5", false, 0x800),
        ]);
        let found = files_in(&zip).unwrap();
        let names: Vec<&str> = found.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["logo.png", "blå ark.pdf", "bøt.ai"]);
        assert_eq!(found[0].1, logo);
        assert_eq!(found[1].1, b"%PDF-1.4");

        assert!(files_in(&zipped(&[(b"readme.txt", b"hi", false, 0)])).unwrap_err().contains("no images"));
        assert!(files_in(&zipped(&[(b"logo.png", b"locked", false, 1)])).unwrap_err().contains("password"));
        assert!(files_in(b"not a zip at all").unwrap_err().contains("broken"));
    }
}
