//! Takes files that are dragged over the window, also those that aren't files yet.
//!
//! The window library only knows files that are in a folder. A mail program hands over
//! names and contents instead, and a browser starts a download once it is let go. Those
//! are kept in the folder for temporary files while the app is open, like what is pasted.

use std::{
    cell::Cell,
    ffi::c_void,
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::{
    Win32::{
        Foundation::{HGLOBAL, HWND, POINTL, S_OK},
        Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY,
        System::{
            Com::{
                COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize, DVASPECT_CONTENT, FORMATETC, IDataObject,
                STGMEDIUM, STREAM_SEEK_SET, StructuredStorage::IStorage, TYMED, TYMED_HGLOBAL, TYMED_ISTORAGE, TYMED_ISTREAM,
            },
            DataExchange::RegisterClipboardFormatW,
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
            Ole::{
                CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
                OleGetClipboard, OleInitialize, RegisterDragDrop, ReleaseStgMedium,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
        UI::Shell::{
            CFSTR_FILECONTENTS, CFSTR_FILEDESCRIPTORW, DragQueryFileW, FD_ATTRIBUTES, FD_FILESIZE, FILEDESCRIPTORW,
            HDROP, IDataObjectAsyncCapability,
        },
    },
    core::{AgileReference, Interface, PCWSTR, Ref, Result, implement},
};

use crate::{
    image_file::is_usable,
    paste::keep_file,
};

pub enum News {
    /// These are held over the window. Nothing in the list if the names aren't known yet.
    Over(Vec<PathBuf>),
    /// Where they are held, in pixels on the screen.
    At([i32; 2]),
    Left,
    /// They were let go, and are on their way.
    Fetching,
    /// They are here, or there are none if that didn't work.
    Here(Vec<PathBuf>),
}

/// Has Windows send what is dragged over the window here.
pub fn listen(window: &impl HasWindowHandle, ctx: &egui::Context) -> Receiver<News> {
    let (news, events) = channel();
    if let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw()) {
        let target: IDropTarget = Target::new(news, ctx.clone()).into();
        // SAFETY: the window is open, and belongs to this thread.
        unsafe {
            let _ = OleInitialize(None);
            let _ = RegisterDragDrop(HWND(handle.hwnd.get() as *mut c_void), &target);
        }
    }
    events
}

/// Files that were copied in a mail, which aren't in a folder either.
pub fn from_clipboard() -> Vec<PathBuf> {
    // SAFETY: only asks for what is there.
    let object = unsafe { OleGetClipboard() };
    object.map_or(Vec::new(), |object| if promised(&object).is_empty() { Vec::new() } else { fetch(&object) })
}

#[implement(IDropTarget)]
struct Target {
    news: Sender<News>,
    ctx: egui::Context,
    /// Whether what is held over the window can be used.
    fits: Cell<bool>,
    /// Where it was held last.
    at: Cell<[i32; 2]>,
}

impl Target {
    fn new(news: Sender<News>, ctx: egui::Context) -> Self {
        Self { news, ctx, fits: Cell::new(false), at: Cell::new([0, 0]) }
    }

    fn tell(&self, news: News) {
        let _ = self.news.send(news);
        self.ctx.request_repaint();
    }

    /// What the program it comes from allows. Never to move, as it could then delete
    /// its own.
    fn effect(&self, allowed: DROPEFFECT) -> DROPEFFECT {
        let both = [DROPEFFECT_COPY, DROPEFFECT_LINK];
        both.into_iter().find(|&one| self.fits.get() && allowed.contains(one)).unwrap_or(DROPEFFECT_NONE)
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, object: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let names = object.as_ref().and_then(names);
        self.fits.set(names.is_some());
        if let Some(names) = names {
            self.tell(News::Over(names));
            self.tell(News::At([at.x, at.y]));
        }
        // SAFETY: Windows gives a place for the answer, with what is allowed in it.
        unsafe { *effect = self.effect(*effect) };
        Ok(())
    }

    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        if self.fits.get() && self.at.replace([at.x, at.y]) != [at.x, at.y] {
            self.tell(News::At([at.x, at.y]));
        }
        // SAFETY: the same.
        unsafe { *effect = self.effect(*effect) };
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.tell(News::Left);
        Ok(())
    }

    fn Drop(&self, object: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, at: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.tell(News::At([at.x, at.y]));
        // SAFETY: the same.
        let effect = unsafe {
            *effect = self.effect(*effect);
            *effect
        };
        self.tell(News::Left);
        let Some(object) = object.as_ref().filter(|_| self.fits.get()) else { return Ok(()) };
        self.tell(News::Fetching);
        if let Some(later) = Later::new(object) {
            let (news, ctx) = (self.news.clone(), self.ctx.clone());
            thread::spawn(move || {
                let _ = news.send(News::Here(later.fetch(effect)));
                ctx.request_repaint();
            });
        } else {
            self.tell(News::Here(fetch(object)));
        }
        Ok(())
    }
}

/// Something that takes a while, such as a download. Both programs go on meanwhile.
struct Later(AgileReference<IDataObject>);

impl Later {
    /// Nothing if the other program wants it to be taken right away.
    fn new(object: &IDataObject) -> Option<Self> {
        let slow: IDataObjectAsyncCapability = object.cast().ok()?;
        // SAFETY: the object is held on to by the reference.
        unsafe {
            if !slow.GetAsyncMode().ok()?.as_bool() || !files_in(object).is_empty() {
                return None;
            }
            let reference = AgileReference::new(object).ok()?;
            slow.StartOperation(None).ok()?;
            Some(Self(reference))
        }
    }

    fn fetch(self, effect: DROPEFFECT) -> Vec<PathBuf> {
        // SAFETY: this thread is new, and done with everything before it lets go.
        unsafe {
            let ready = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let files = self.0.resolve().map_or(Vec::new(), |object| {
                let files = fetch(&object);
                if let Ok(slow) = object.cast::<IDataObjectAsyncCapability>() {
                    let _ = slow.EndOperation(S_OK, None, effect.0);
                }
                files
            });
            drop(self);
            if ready {
                CoUninitialize();
            }
            files
        }
    }
}

/// What is held over the window, or nothing if there are no files in it. The names may
/// not be known until it is let go.
fn names(object: &IDataObject) -> Option<Vec<PathBuf>> {
    let files = files_in(object);
    if !files.is_empty() {
        return Some(files);
    }
    let promised = promised(object);
    if !promised.is_empty() {
        return Some(promised.into_iter().map(|file| file.name.into()).collect());
    }
    // SAFETY: only asks.
    let later = unsafe { object.QueryGetData(&wanted(CF_HDROP.0, -1, TYMED_HGLOBAL)) } == S_OK;
    later.then(Vec::new)
}

/// The files themselves. Those that can't be used only come with their name.
fn fetch(object: &IDataObject) -> Vec<PathBuf> {
    let files = files_in(object);
    if !files.is_empty() {
        return files.into_iter().flat_map(in_folder).map(hold_on_to).collect();
    }
    let promised = promised(object);
    let count = promised.len();
    let keep = |file: Promised| {
        let name = PathBuf::from(&file.name);
        if !can_be_used(&name) {
            return Some(name);
        }
        let contents = contents(object, file.index, file.size)
            .or_else(|| (count == 1).then(|| contents(object, -1, file.size)).flatten())?;
        keep_file(&file.name, &contents).ok()
    };
    promised.into_iter().filter_map(keep).collect()
}

/// What can be used in a folder, or else in the folders in it, as when a zip file was unzipped
/// into one of its own. A file is given as it is, and so is a folder with nothing to use.
pub fn in_folder(file: PathBuf) -> Vec<PathBuf> {
    /// Folders in folders that are looked into.
    const DEEP: usize = 3;
    fn look(folder: &Path, deep: usize) -> Vec<PathBuf> {
        let Ok(all) = std::fs::read_dir(folder) else { return Vec::new() };
        let mut all: Vec<PathBuf> = all.flatten().map(|entry| entry.path()).collect();
        all.sort();
        let (folders, files): (Vec<_>, Vec<_>) = all.into_iter().partition(|path| path.is_dir());
        let files: Vec<PathBuf> = files.into_iter().filter(|file| can_be_used(file)).collect();
        match files.is_empty() && deep > 0 {
            true => folders.iter().flat_map(|folder| look(folder, deep - 1)).collect(),
            false => files,
        }
    }
    let found = if file.is_dir() { look(&file, DEEP) } else { Vec::new() };
    if found.is_empty() { vec![file] } else { found }
}

fn can_be_used(file: &Path) -> bool {
    is_usable(file) || crate::zip::is_zip(file)
}

/// Other programs clean up their temporary files, so it takes a copy of those.
fn hold_on_to(file: PathBuf) -> PathBuf {
    if !can_be_used(&file) || !file.starts_with(std::env::temp_dir()) || crate::paste::is_pasted(&file) {
        return file;
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let copy = std::fs::read(&file).ok().and_then(|contents| keep_file(&name, &contents).ok());
    copy.unwrap_or(file)
}

fn wanted(kind: u16, index: i32, medium: TYMED) -> FORMATETC {
    FORMATETC {
        cfFormat: kind,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: index,
        tymed: medium.0 as u32,
    }
}

/// The number Windows has for a kind of contents.
fn kind(name: PCWSTR) -> u16 {
    // SAFETY: the name is one that Windows comes with.
    unsafe { RegisterClipboardFormatW(name) as u16 }
}

/// Something another program handed over, which is freed after use.
struct Medium(STGMEDIUM);

impl Medium {
    fn get(object: &IDataObject, what: &FORMATETC) -> Option<Self> {
        // SAFETY: the object fills in all of it, or fails.
        unsafe { object.GetData(what) }.ok().map(Self)
    }

    fn memory(&self) -> Option<HGLOBAL> {
        // SAFETY: what is in it goes by its kind.
        (self.0.tymed == TYMED_HGLOBAL.0 as u32).then(|| unsafe { self.0.u.hGlobal })
    }

    /// Looks at the memory.
    fn read<T>(&self, look: impl FnOnce(&[u8]) -> T) -> Option<T> {
        let memory = self.memory()?;
        // SAFETY: it stays where it is until it is unlocked.
        unsafe {
            let start = GlobalLock(memory).cast::<u8>();
            if start.is_null() {
                return None;
            }
            let found = look(std::slice::from_raw_parts(start, GlobalSize(memory)));
            let _ = GlobalUnlock(memory);
            Some(found)
        }
    }
}

impl Drop for Medium {
    fn drop(&mut self) {
        // SAFETY: it isn't used after this.
        unsafe { ReleaseStgMedium(&mut self.0) };
    }
}

/// Files that are already in a folder.
fn files_in(object: &IDataObject) -> Vec<PathBuf> {
    let Some(medium) = Medium::get(object, &wanted(CF_HDROP.0, -1, TYMED_HGLOBAL)) else { return Vec::new() };
    let Some(memory) = medium.memory() else { return Vec::new() };
    let list = HDROP(memory.0);
    // SAFETY: the list is what was asked for, and the length is given along.
    unsafe {
        let count = DragQueryFileW(list, u32::MAX, None);
        let name = |at: u32| {
            let mut text = vec![0; DragQueryFileW(list, at, None) as usize + 1];
            let length = DragQueryFileW(list, at, Some(&mut text)) as usize;
            PathBuf::from(String::from_utf16_lossy(&text[..length]))
        };
        (0..count).map(name).collect()
    }
}

/// A file that another program has the contents of.
struct Promised {
    name: String,
    index: i32,
    size: Option<usize>,
}

fn promised(object: &IDataObject) -> Vec<Promised> {
    const ONE: usize = size_of::<FILEDESCRIPTORW>();
    let Some(medium) = Medium::get(object, &wanted(kind(CFSTR_FILEDESCRIPTORW), -1, TYMED_HGLOBAL)) else {
        return Vec::new();
    };
    let list = |bytes: &[u8]| {
        let (count, files) = bytes.split_first_chunk().map_or((0, &[][..]), |(count, files)| (u32::from_ne_bytes(*count), files));
        let file = |(at, bytes): (usize, &[u8])| {
            // SAFETY: there are enough bytes, and any of them make sense.
            let file: FILEDESCRIPTORW = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast()) };
            let (flags, name) = (file.dwFlags, file.cFileName);
            let has = |flag: i32| flags & flag as u32 != 0;
            if has(FD_ATTRIBUTES.0) && file.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                return None;
            }
            let length = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            let size = (file.nFileSizeHigh as usize) << 32 | file.nFileSizeLow as usize;
            Some(Promised {
                name: plain_name(&String::from_utf16_lossy(&name[..length])),
                index: at as i32,
                size: has(FD_FILESIZE.0).then_some(size),
            })
        };
        files.chunks_exact(ONE).take(count as usize).enumerate().filter_map(file).collect()
    };
    medium.read(list).unwrap_or_default()
}

/// Only the name itself, without any folders or anything Windows doesn't allow.
fn plain_name(name: &str) -> String {
    let name = name.rsplit(['\\', '/']).next().unwrap_or_default();
    let name: String = name.chars().filter(|&c| crate::settings::fits_in_name(c)).collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() { "File".into() } else { name.into() }
}

fn contents(object: &IDataObject, index: i32, size: Option<usize>) -> Option<Vec<u8>> {
    let either = TYMED(TYMED_ISTREAM.0 | TYMED_HGLOBAL.0 | TYMED_ISTORAGE.0);
    let medium = Medium::get(object, &wanted(kind(CFSTR_FILECONTENTS), index, either))?;
    let found = if medium.0.tymed == TYMED_ISTORAGE.0 as u32 {
        // Outlook hands over a mail like this.
        // SAFETY: it says that it is one of these.
        let storage = unsafe { (*medium.0.u.pstg).as_ref()? };
        storage_bytes(storage)?
    } else if medium.0.tymed == TYMED_ISTREAM.0 as u32 {
        // SAFETY: it says that it is one of these, and the length is given along.
        unsafe {
            let stream = (*medium.0.u.pstm).as_ref()?;
            // It can be left at its end.
            let _ = stream.Seek(0, STREAM_SEEK_SET, None);
            let (mut all, mut part) = (Vec::new(), vec![0_u8; 1 << 18]);
            loop {
                let mut read = 0;
                stream.Read(part.as_mut_ptr().cast(), part.len() as u32, Some(&mut read)).ok().ok()?;
                if read == 0 {
                    break all;
                }
                all.extend_from_slice(&part[..read as usize]);
            }
        }
    } else {
        // The memory can be larger than what is in it.
        medium.read(|bytes| bytes[..size.unwrap_or(bytes.len()).min(bytes.len())].to_vec())?
    };
    (!found.is_empty()).then_some(found)
}

/// A storage as a file of its own, the way Outlook keeps mails.
fn storage_bytes(storage: &IStorage) -> Option<Vec<u8>> {
    use windows::Win32::System::Com::{STGM_CREATE, STGM_READWRITE, STGM_SHARE_EXCLUSIVE, StructuredStorage::StgCreateDocfile};
    let file = std::env::temp_dir().join(format!("bleed maker mail {} {:?}.msg", std::process::id(), thread::current().id()));
    // SAFETY: plain calls, with what they need. The new file is closed before it is read.
    let made = unsafe {
        StgCreateDocfile(&windows::core::HSTRING::from(file.as_os_str()), STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE, None)
            .and_then(|copy| {
                storage.CopyTo(None, None, &copy)?;
                copy.Commit(0)
            })
    };
    let bytes = made.ok().and_then(|()| std::fs::read(&file).ok());
    let _ = std::fs::remove_file(&file);
    bytes
}

/// Stands in for what a mail program or a browser hands over.
#[cfg(test)]
pub mod fake {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

    use windows::{
        Win32::{
            Foundation::{DV_E_FORMATETC, E_NOTIMPL},
            System::{
                Com::{IAdviseSink, IBindCtx, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM_0},
                Memory::{GMEM_MOVEABLE, GlobalAlloc},
            },
            UI::Shell::{DROPFILES, IDataObjectAsyncCapability_Impl, SHCreateMemStream},
        },
        core::{BOOL, HRESULT},
    };

    use super::*;

    #[implement(IDataObject, IDataObjectAsyncCapability)]
    pub struct Fake {
        /// In a mail: the names and contents.
        pub mail: Vec<(&'static str, Vec<u8>)>,
        /// In a browser: the file that is there once the download has started.
        pub download: Option<PathBuf>,
        pub started: AtomicBool,
    }

    fn memory(bytes: &[u8]) -> STGMEDIUM {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).unwrap();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast(), bytes.len());
            let _ = GlobalUnlock(memory);
            let u = STGMEDIUM_0 { hGlobal: memory };
            STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u, ..Default::default() }
        }
    }

    fn bytes_of<T>(value: &T) -> &[u8] {
        unsafe { std::slice::from_raw_parts((value as *const T).cast(), size_of::<T>()) }
    }

    impl IDataObject_Impl for Fake_Impl {
        fn GetData(&self, what: *const FORMATETC) -> Result<STGMEDIUM> {
            let what = unsafe { &*what };
            match (what.cfFormat, &self.download) {
                (format, Some(file)) if format == CF_HDROP.0 && self.started.load(SeqCst) => {
                    let start = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: true.into(), ..Default::default() };
                    let name = file.to_str().unwrap().encode_utf16().chain([0, 0]).flat_map(u16::to_ne_bytes);
                    Ok(memory(&bytes_of(&start).iter().copied().chain(name).collect::<Vec<_>>()))
                }
                (format, None) if format == kind(CFSTR_FILEDESCRIPTORW) => {
                    let mut bytes = (self.mail.len() as u32).to_ne_bytes().to_vec();
                    for (name, contents) in &self.mail {
                        let mut file = FILEDESCRIPTORW { dwFlags: FD_FILESIZE.0 as u32, ..Default::default() };
                        file.nFileSizeLow = contents.len() as u32;
                        let mut text = [0; 260];
                        text.iter_mut().zip(name.encode_utf16()).for_each(|(to, c)| *to = c);
                        file.cFileName = text;
                        bytes.extend(bytes_of(&file));
                    }
                    Ok(memory(&bytes))
                }
                (format, None) if format == kind(CFSTR_FILECONTENTS) && what.lindex >= 0 => {
                    let (_, contents) = &self.mail[what.lindex as usize];
                    if what.lindex % 2 == 1 {
                        // More room than is needed.
                        return Ok(memory(&[&contents[..], &[0; 40]].concat()));
                    }
                    let stream = unsafe { SHCreateMemStream(Some(contents)) };
                    let u = STGMEDIUM_0 { pstm: std::mem::ManuallyDrop::new(stream) };
                    Ok(STGMEDIUM { tymed: TYMED_ISTREAM.0 as u32, u, ..Default::default() })
                }
                _ => Err(DV_E_FORMATETC.into()),
            }
        }

        fn QueryGetData(&self, what: *const FORMATETC) -> HRESULT {
            let is_files = unsafe { (*what).cfFormat } == CF_HDROP.0;
            if is_files && self.download.is_some() { S_OK } else { DV_E_FORMATETC }
        }

        fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
            E_NOTIMPL
        }

        fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumFormatEtc(&self, _: u32) -> Result<IEnumFORMATETC> {
            Err(E_NOTIMPL.into())
        }

        fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Ref<IAdviseSink>) -> Result<u32> {
            Err(E_NOTIMPL.into())
        }

        fn DUnadvise(&self, _: u32) -> Result<()> {
            Err(E_NOTIMPL.into())
        }

        fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
            Err(E_NOTIMPL.into())
        }
    }

    impl IDataObjectAsyncCapability_Impl for Fake_Impl {
        fn SetAsyncMode(&self, _: BOOL) -> Result<()> {
            Ok(())
        }

        fn GetAsyncMode(&self) -> Result<BOOL> {
            Ok(self.download.is_some().into())
        }

        fn StartOperation(&self, _: Ref<IBindCtx>) -> Result<()> {
            self.started.store(true, SeqCst);
            Ok(())
        }

        fn InOperation(&self) -> Result<BOOL> {
            Ok(self.started.load(SeqCst).into())
        }

        fn EndOperation(&self, _: HRESULT, _: Ref<IBindCtx>, _: u32) -> Result<()> {
            self.started.store(false, SeqCst);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{sync::atomic::AtomicBool, time::Duration};

    use windows::Win32::System::Ole::DROPEFFECT_MOVE;

    use super::{fake::Fake, *};
    use crate::paste::is_pasted;

    /// Drags this over the window and lets it go. Gives the names that were shown, and
    /// the files.
    fn drag(object: &IDataObject) -> (Option<Vec<PathBuf>>, Vec<PathBuf>) {
        let (news, events) = channel();
        let target: IDropTarget = Target::new(news, egui::Context::default()).into();
        let (none, at) = (MODIFIERKEYS_FLAGS(0), POINTL::default());
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        unsafe { target.DragEnter(object, none, at, &mut effect).unwrap() };
        let Ok(News::Over(names)) = events.try_recv() else {
            assert_eq!(effect, DROPEFFECT_NONE);
            return (None, Vec::new());
        };
        assert_eq!(effect, DROPEFFECT_COPY);
        unsafe { target.Drop(object, none, at, &mut effect).unwrap() };
        let next = || events.recv_timeout(Duration::from_secs(5)).unwrap();
        // Where it is held is told first, and again where it is let go.
        assert!(matches!(next(), News::At([0, 0])) && matches!(next(), News::At([0, 0])));
        assert!(matches!(next(), News::Left) && matches!(next(), News::Fetching));
        let News::Here(files) = next() else { panic!("no files") };
        (Some(names), files)
    }

    #[test]
    fn a_folder_gives_what_is_in_it() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-folder-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("inside/deeper")).unwrap();
        let put = |name: &str| std::fs::write(folder.join(name), b"x").unwrap();
        put("notes.txt");
        assert_eq!(in_folder(folder.clone()), [folder.clone()], "nothing to use");
        put("inside/deeper/c.png");
        assert_eq!(in_folder(folder.clone()), [folder.join("inside").join("deeper").join("c.png")]);
        ["b.pdf", "a.ai", "d.zip"].into_iter().for_each(put);
        assert_eq!(in_folder(folder.clone()), ["a.ai", "b.pdf", "d.zip"].map(|name| folder.join(name)));
        assert_eq!(in_folder(folder.join("a.ai")), [folder.join("a.ai")]);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn files_come_out_of_a_mail() {
        let marker = std::process::id();
        let contents = |what: &str| format!("{what} {marker}").repeat(40_000).into_bytes();
        let mail = vec![("logo: new?.png", contents("a")), ("in\\folder\\print.pdf", contents("b")), ("Logos.ZIP", contents("e")), ("notes.docx", contents("c"))];
        let object: IDataObject = Fake { mail: mail.clone(), download: None, started: AtomicBool::new(false) }.into();
        let (names, files) = drag(&object);
        assert_eq!(names.unwrap(), ["logo new.png", "print.pdf", "Logos.ZIP", "notes.docx"].map(PathBuf::from));
        assert_eq!(files.len(), 4);
        for (file, (_, contents)) in files.iter().zip(&mail).take(3) {
            assert!(is_pasted(file) && std::fs::read(file).unwrap() == *contents, "{file:?}");
        }
        assert_eq!(files[0].file_name().unwrap(), "logo new.png");
        // Nothing is kept of what can't be used anyway.
        assert_eq!(files[3], Path::new("notes.docx"));
        // Once more it is the same file.
        assert_eq!(drag(&object).1, files);
        // Another one with the same name leaves the first alone.
        let other: IDataObject =
            Fake { mail: vec![("print.pdf", contents("d"))], download: None, started: AtomicBool::new(false) }.into();
        let (_, others) = drag(&other);
        assert_ne!(others[0], files[1]);
        assert_eq!(others[0].file_name(), files[1].file_name());
        assert!(std::fs::read(&files[1]).unwrap() == mail[1].1);
        for file in files[..3].iter().chain(&others) {
            crate::paste::throw_away(file);
            assert!(!file.exists());
        }
    }

    #[test]
    fn a_download_from_a_browser_is_waited_for() {
        let file = std::env::temp_dir().join(format!("bleed-maker-download-{}.png", std::process::id()));
        std::fs::write(&file, b"picture").unwrap();
        let object: IDataObject =
            Fake { mail: Vec::new(), download: Some(file.clone()), started: AtomicBool::new(false) }.into();
        let (names, files) = drag(&object);
        std::fs::remove_file(&file).unwrap();
        // The name isn't known at first.
        assert_eq!(names, Some(Vec::new()));
        assert!(files.len() == 1 && is_pasted(&files[0]) && std::fs::read(&files[0]).unwrap() == b"picture");
        crate::paste::throw_away(&files[0]);
    }

    #[test]
    fn words_are_not_files() {
        let object: IDataObject = Fake { mail: Vec::new(), download: None, started: AtomicBool::new(false) }.into();
        assert_eq!(drag(&object), (None, Vec::new()));
    }
}
