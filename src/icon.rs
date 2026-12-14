//! The icon of the window, from the program file. That one is drawn for each size, where
//! eframe would shrink a large one.

use std::ptr::null;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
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
