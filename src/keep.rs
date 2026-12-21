//! Vector artwork that stays vector when it is saved with bleed: the page of the PDF is
//! copied into the new file as a form, which lies on top of the bleed. A copy without any
//! colours of its own can be the mask, painted in the spot colour.

use std::{collections::HashMap, path::Path};

use lopdf::{
    Dictionary, Document, Object, ObjectId, Stream,
    content::{Content, Operation},
};

use crate::{
    edit,
    read::{get, inherited, number, numbers},
};

/// A page of a PDF as a form, with everything it needs.
pub struct Kept {
    /// What the form uses, numbered from 1 among themselves.
    objects: Vec<Object>,
    form: Stream,
    /// Height of the page, in points.
    pub high: f64,
}

impl Kept {
    /// The objects as they go in a file, numbered from `after` + 1 on, the form last.
    /// Gives them with the number of the form.
    pub fn numbered(&self, after: usize) -> (Vec<Vec<u8>>, usize) {
        let mut all: Vec<Vec<u8>> = self
            .objects
            .iter()
            .map(|object| bytes(&renumbered(object.clone(), after)))
            .collect();
        all.push(bytes(&renumbered(Object::Stream(self.form.clone()), after)));
        let form = after + all.len();
        (all, form)
    }
}

fn bytes(object: &Object) -> Vec<u8> {
    let mut out = Vec::new();
    // Writing to memory doesn't fail.
    let _ = lopdf::Writer::write_object(&mut out, object);
    out
}

fn renumbered(object: Object, after: usize) -> Object {
    match object {
        Object::Reference((number, _)) => Object::Reference((number + after as u32, 0)),
        Object::Array(all) => Object::Array(all.into_iter().map(|o| renumbered(o, after)).collect()),
        Object::Dictionary(dict) => Object::Dictionary(renumbered_dict(dict, after)),
        Object::Stream(stream) => Object::Stream(Stream { dict: renumbered_dict(stream.dict, after), ..stream }),
        other => other,
    }
}

fn renumbered_dict(dict: Dictionary, after: usize) -> Dictionary {
    let mut new = Dictionary::new();
    for (key, value) in dict {
        new.set(key, renumbered(value, after));
    }
    new
}

/// What isn't wanted in the mask: colours of its own, see-through parts and pictures.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    AsItIs,
    Mask,
}

/// The page of this PDF as it is, if it can be kept as vector: nothing in it was changed
/// here, apart from leaving out the alignment marks or areas without bleed.
pub fn artwork(file: &Path) -> Option<Kept> {
    page(file, Way::AsItIs)
}

/// The same with everything in one colour, set before it is drawn, for the mask. Not if it
/// has pictures, whose edges aren't known as shapes.
pub fn mask(file: &Path) -> Option<Kept> {
    page(file, Way::Mask)
}

fn page(file: &Path, way: Way) -> Option<Kept> {
    if !crate::image_file::is_pdf(file) {
        return None;
    }
    let edits = edit::of(file);
    let changed = edit::Edits { no_marks: false, no_bleed: Vec::new(), ..edits };
    if !changed.is_empty() {
        return None;
    }
    let doc = crate::pdf::open(file).ok()?;
    let pages = doc.get_pages();
    let [(_, &page_id)] = pages.iter().collect::<Vec<_>>()[..] else { return None };
    let page = doc.get_dictionary(page_id).ok()?;
    let turned = inherited(&doc, page, b"Rotate").and_then(number).is_some_and(|r| r % 360.0 != 0.0);
    if turned || page.get(b"UserUnit").is_ok() || has_hidden_layers(&doc) {
        return None;
    }
    let edges = inherited(&doc, page, b"MediaBox").map(|o| numbers(&doc, o)).unwrap_or_default();
    let [a, b, c, d] = edges[..] else { return None };
    let (left, bottom, right, top) = (a.min(c), b.min(d), a.max(c), b.max(d));

    let mut copy = Copy { doc: &doc, objects: Vec::new(), seen: HashMap::new(), way, rgb: false };
    let resources = match page.get(b"Resources").ok().or_else(|| inherited(&doc, page, b"Resources")) {
        Some(resources) => copy.object(resources)?,
        None => Object::Dictionary(Dictionary::new()),
    };
    let content = doc.get_page_content(page_id);
    // Red, green and blue become other inks in the picture with bleed, which would show
    // next to the artwork.
    if copy.rgb || way == Way::AsItIs && has_rgb(&content) {
        return None;
    }
    let content = match way {
        Way::AsItIs => content,
        Way::Mask => without_colours(&content)?,
    };
    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"XObject".to_vec()));
    dict.set("Subtype", Object::Name(b"Form".to_vec()));
    dict.set("BBox", Object::Array([left, bottom, right, top].map(|v| Object::Real(v)).to_vec()));
    let matrix = [1.0, 0.0, 0.0, 1.0, -left, -bottom];
    dict.set("Matrix", Object::Array(matrix.map(|v| Object::Real(v)).to_vec()));
    dict.set("Resources", resources);
    if way == Way::AsItIs
        && let Some(group) = page.get(b"Group").ok()
    {
        let group = copy.object(group)?;
        dict.set("Group", group);
    }
    if copy.rgb {
        return None;
    }
    let mut form = Stream::new(dict, content);
    let _ = form.compress();
    Some(Kept { objects: copy.objects, form, high: top - bottom })
}

/// Layers that are hidden would show up in the new file.
fn has_hidden_layers(doc: &Document) -> bool {
    let find = || -> Option<bool> {
        let all = get(doc, doc.catalog().ok()?, b"OCProperties")?.as_dict().ok()?;
        let default = get(doc, all, b"D")?.as_dict().ok()?;
        let off = get(doc, default, b"OFF").and_then(|o| o.as_array().ok()).is_some_and(|off| !off.is_empty());
        let base_off = get(doc, default, b"BaseState").and_then(|o| o.as_name().ok()) == Some(b"OFF");
        Some(off || base_off)
    };
    find().unwrap_or(false)
}

/// Copies objects of a PDF, and what they refer to, numbering them anew.
struct Copy<'a> {
    doc: &'a Document,
    objects: Vec<Object>,
    seen: HashMap<ObjectId, u32>,
    way: Way,
    /// Something in it is in red, green and blue, or Lab.
    rgb: bool,
}

/// Whether a drawing chooses colours in red, green and blue.
fn has_rgb(content: &[u8]) -> bool {
    Content::decode(content).map_or(true, |content| content.operations.iter().any(|o| o.operator == "rg" || o.operator == "RG"))
}

/// Keys of a graphics state that would make the mask see-through or mix it.
const NOT_IN_MASK: [&[u8]; 8] = [b"SMask", b"CA", b"ca", b"BM", b"OP", b"op", b"OPM", b"AIS"];

impl Copy<'_> {
    fn object(&mut self, object: &Object) -> Option<Object> {
        Some(match object {
            Object::Reference(id) => {
                if let Some(&number) = self.seen.get(id) {
                    return Some(Object::Reference((number, 0)));
                }
                self.objects.push(Object::Null);
                let number = self.objects.len() as u32;
                self.seen.insert(*id, number);
                let target = self.doc.get_object(*id).ok()?;
                let copied = self.object(target)?;
                self.objects[number as usize - 1] = copied;
                Object::Reference((number, 0))
            }
            Object::Array(all) => Object::Array(all.iter().map(|o| self.object(o)).collect::<Option<_>>()?),
            Object::Dictionary(dict) => Object::Dictionary(self.dict(dict)?),
            Object::Name(name) if [&b"DeviceRGB"[..], b"CalRGB", b"Lab"].contains(&name.as_slice()) => {
                self.rgb = true;
                object.clone()
            }
            Object::Stream(stream) => {
                let dict = self.dict(&stream.dict)?;
                let kind = stream.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok());
                // A colour profile with three colours.
                if stream.dict.get(b"N").ok().and_then(number) == Some(3.0) && stream.dict.get(b"Subtype").is_err() {
                    self.rgb = true;
                }
                if self.way == Way::AsItIs
                    && kind == Some(b"Form")
                    && has_rgb(&stream.decompressed_content().unwrap_or_else(|_| stream.content.clone()))
                {
                    self.rgb = true;
                }
                match (self.way, kind) {
                    // Pictures have no edges that the mask could follow.
                    (Way::Mask, Some(b"Image")) => return None,
                    (Way::Mask, Some(b"Form")) => {
                        let content = without_colours(&stream.decompressed_content().ok()?)?;
                        let mut dict = dict;
                        dict.remove(b"Filter");
                        dict.remove(b"DecodeParms");
                        let mut form = Stream::new(dict, content);
                        let _ = form.compress();
                        Object::Stream(form)
                    }
                    _ => Object::Stream(Stream { dict, ..stream.clone() }),
                }
            }
            other => other.clone(),
        })
    }

    fn dict(&mut self, dict: &Dictionary) -> Option<Dictionary> {
        let mut new = Dictionary::new();
        for (key, value) in dict {
            // Back up to the pages, which aren't wanted.
            if key == b"Parent" || self.way == Way::Mask && NOT_IN_MASK.contains(&key.as_slice()) {
                continue;
            }
            new.set(key.clone(), self.object(value)?);
        }
        Some(new)
    }
}

/// Operators that choose a colour, which are left out of the mask so that everything is
/// painted in the colour that was chosen before.
const COLOURS: [&str; 12] = ["g", "G", "rg", "RG", "k", "K", "cs", "CS", "sc", "SC", "scn", "SCN"];

/// The same drawing in the colour it starts with. Gradients fill what they cover.
fn without_colours(content: &[u8]) -> Option<Vec<u8>> {
    let content = Content::decode(content).ok()?;
    let mut operations = Vec::with_capacity(content.operations.len());
    for operation in content.operations {
        match operation.operator.as_str() {
            colour if COLOURS.contains(&colour) => {}
            // A picture in the middle of the drawing.
            "BI" | "ID" | "EI" => return None,
            "sh" => {
                let huge = [-100_000.0, -100_000.0, 200_000.0, 200_000.0].map(Object::Real).to_vec();
                operations.push(Operation::new("re", huge));
                operations.push(Operation::new("f", Vec::new()));
            }
            _ => operations.push(operation),
        }
    }
    Content { operations }.encode().ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use lopdf::dictionary;

    /// A PDF with one page of shapes, and maybe a picture.
    pub fn shapes_pdf(file: &Path, picture: bool) {
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut content = b"1 1 0 0 k 20 20 60 40 re f 1 0 0 0 k 30 30 m 70 30 l 50 55 l h f".to_vec();
        let mut resources = dictionary! {};
        if picture {
            let image = Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 1, "Height" => 1, "ColorSpace" => "DeviceGray", "BitsPerComponent" => 8 },
                vec![128],
            );
            let image = doc.add_object(image);
            resources.set("XObject", dictionary! { "Im0" => image });
            content.extend(b" q 10 0 0 10 5 5 cm /Im0 Do Q");
        }
        let contents = doc.add_object(Stream::new(dictionary! {}, content));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => contents, "Resources" => resources,
            "MediaBox" => vec![10.into(), 5.into(), 110.into(), 85.into()],
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        doc.save(file).unwrap();
    }

    #[test]
    fn a_page_of_shapes_is_kept_and_its_mask_has_no_colours() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-keep-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("shapes.pdf");
        shapes_pdf(&file, false);
        let kept = artwork(&file).unwrap();
        let (objects, form) = kept.numbered(10);
        assert_eq!(form, 10 + objects.len());
        let text = String::from_utf8_lossy(objects.last().unwrap()).to_string();
        assert!(text.contains("/Subtype/Form") || text.contains("/Subtype /Form"));
        // The page starts at its own corner.
        assert!(text.contains("-10") && text.contains("-5"));
        let content = kept.form.decompressed_content().unwrap();
        assert!(String::from_utf8_lossy(&content).contains(" k"));

        let mask = mask(&file).unwrap();
        let content = String::from_utf8_lossy(&mask.form.decompressed_content().unwrap()).to_string();
        assert!(!content.contains("rg") && !content.contains(" k") && content.contains("re"));

        // Pictures can't be a mask, but they stay in the artwork.
        let with_picture = folder.join("picture.pdf");
        shapes_pdf(&with_picture, true);
        assert!(super::mask(&with_picture).is_none());
        assert!(artwork(&with_picture).is_some());
        // Nor what was changed here.
        edit::set(&with_picture, edit::Edits { hidden: vec![0], ..Default::default() });
        assert!(artwork(&with_picture).is_none());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn saved_artwork_lies_on_top_of_the_bleed_and_is_the_mask() {
        use crate::write::{Art, Vector, save_together};
        let folder = std::env::temp_dir().join(format!("bleed-maker-keep-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("shapes.pdf");
        shapes_pdf(&file, false);
        let sheet = crate::read::read_sheet(&file, false).unwrap();
        let (art, mask) = (artwork(&file).unwrap(), mask(&file).unwrap());
        let everything = [0, 0, sheet.width, sheet.height];
        let pieces = [everything];
        let place = crate::write::OWN_PLACE;
        let on_top = Vector { kept: &art, clip: &pieces, area: everything, place };
        let as_mask = Vector { kept: &mask, clip: &pieces, area: everything, place };
        let saved = folder.join("saved.pdf");
        let line_up = crate::settings::LineUp::NOTHING;
        save_together(&[("Artwork", Art::WithVector(&Art::Picture(&sheet), on_top))], None, Some((&[], line_up)), Some(as_mask), &saved).unwrap();
        let doc = Document::load(&saved).unwrap();
        let page = *doc.get_pages().values().next().unwrap();
        let content = String::from_utf8_lossy(&doc.get_page_content(page)).to_string();
        assert!(content.contains("/Fv0 Do") && content.contains("/Fm Do"), "{content}");
        // Drawn again, the shapes are where they were.
        let again = crate::read::read_sheet(&saved, false).unwrap();
        assert_eq!((again.width, again.height), (sheet.width, sheet.height));
        let blue = |sheet: &crate::sheet::Sheet| sheet.pixels[(sheet.height / 2) * sheet.width + sheet.width / 4];
        assert_eq!(blue(&again)[4], 255);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
