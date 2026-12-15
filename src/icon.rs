//! The icon of the window, from the program file. That one is drawn for each size, where
//! eframe would shrink a large one.

use std::{
    num::NonZeroIsize,
    ptr::null,
    sync::atomic::{AtomicIsize, Ordering},
};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
};
use windows_sys::Win32::{
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        WindowsAndMessaging::{
            ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW,
            WM_SETICON,
        },
    },
};

/// What the build script calls it.
const ICON: *const u16 = 1 as _;

pub fn show_on(window: &impl HasWindowHandle) {
    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|handle| handle.as_raw()) else {
        return;
    };
    WINDOW.store(handle.hwnd.get(), Ordering::Relaxed);
    let window = handle.hwnd.get() as _;
    for (kind, size) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
        // SAFETY: the window is open, and the icon stays loaded for as long as it is.
        unsafe {
            let size = GetSystemMetricsForDpi(size, GetDpiForWindow(window));
            let icon = LoadImageW(GetModuleHandleW(null()), ICON, IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
            if !icon.is_null() {
                SendMessageW(window, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

/// The program's window, once it is open.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

/// The program's window, for a file dialog to stay in front of it.
pub struct Owner;

impl HasWindowHandle for Owner {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let hwnd = NonZeroIsize::new(WINDOW.load(Ordering::Relaxed)).ok_or(HandleError::Unavailable)?;
        // SAFETY: the window stays open for as long as the program runs.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(hwnd))) })
    }
}

impl HasDisplayHandle for Owner {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(DisplayHandle::windows())
    }
}

/// A file dialog that stays in front of the program.
pub fn dialog() -> rfd::FileDialog {
    let dialog = rfd::FileDialog::new();
    if WINDOW.load(Ordering::Relaxed) != 0 { dialog.set_parent(&Owner) } else { dialog }
}
