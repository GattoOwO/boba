//! Sets both large (`ICON_BIG`, `GCLP_HICON`) and small (`ICON_SMALL`, `GCLP_HICONSM`)
//! icons on the launcher window on Windows.
//!
//! Tauri 2 / `tauri-runtime-wry` only calls `tao`'s `set_window_icon` (`ICON_SMALL`) and
//! never `set_taskbar_icon` (`ICON_BIG`). `tao` registers its window class with null
//! `hIcon` / `hIconSm` and clears `ICON_BIG` to 0 during window creation, leaving the
//! window without a large icon for the taskbar.

use std::ffi::c_void;

/// Embedded icon resource ID written by `tauri-build` (`tauri_utils::platform::WINDOWS_APP_ICON_RESOURCE_ID`).
const APP_ICON_RESOURCE_ID: usize = 32512;

const IMAGE_ICON: u32 = 1;
const LR_DEFAULTCOLOR: u32 = 0x0000;
const LR_SHARED: u32 = 0x8000;
const SM_CXICON: i32 = 11;
const SM_CYICON: i32 = 12;
const SM_CXSMICON: i32 = 49;
const SM_CYSMICON: i32 = 50;
const WM_SETICON: u32 = 0x0080;
const ICON_SMALL: usize = 0;
const ICON_BIG: usize = 1;
const GCLP_HICON: i32 = -14;
const GCLP_HICONSM: i32 = -34;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetDpiForWindow(hwnd: *mut c_void) -> u32;
    fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
    fn LoadImageW(
        instance: *mut c_void,
        name: *const u16,
        kind: u32,
        cx: i32,
        cy: i32,
        load: u32,
    ) -> *mut c_void;
    fn IsWindow(hwnd: *mut c_void) -> i32;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn SetClassLongPtrW(hwnd: *mut c_void, index: i32, new_long: isize) -> usize;
}

/// Loads the embedded app icon at the DPI-scaled large and small system sizes and applies
/// both to `hwnd` and its window class. Returns `true` if at least one icon was applied.
pub(crate) fn apply(hwnd: *mut c_void) -> bool {
    if hwnd.is_null() {
        return false;
    }
    // SAFETY: standard Win32 calls on a valid window handle; `LR_SHARED` icons are owned
    // by the system and must not be destroyed.
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd).max(96);
        let metric = |index| GetSystemMetricsForDpi(index, dpi).max(16);
        let module = GetModuleHandleW(std::ptr::null());
        let load = |cx_idx, cy_idx| {
            LoadImageW(
                module,
                APP_ICON_RESOURCE_ID as *const u16,
                IMAGE_ICON,
                metric(cx_idx),
                metric(cy_idx),
                LR_DEFAULTCOLOR | LR_SHARED,
            )
        };
        let big = load(SM_CXICON, SM_CYICON);
        let small = load(SM_CXSMICON, SM_CYSMICON);
        set_window_icons(hwnd, big, small)
    }
}

/// Applies `big` and `small` HICON handles to both the window class and the window itself.
/// Call on the thread that owns `hwnd`.
fn set_window_icons(hwnd: *mut c_void, big: *mut c_void, small: *mut c_void) -> bool {
    if hwnd.is_null() || (big.is_null() && small.is_null()) {
        return false;
    }
    // SAFETY: caller ensures `hwnd` is valid on this thread and any non-null HICON outlives
    // the window (e.g. loaded with `LR_SHARED`).
    unsafe {
        if !big.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICON, big as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG, big as isize);
        }
        if !small.is_null() {
            SetClassLongPtrW(hwnd, GCLP_HICONSM, small as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL, small as isize);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const WM_GETICON: u32 = 0x007F;
    const WS_POPUP: u32 = 0x8000_0000;
    const IDI_APPLICATION: usize = 32512;

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: *mut c_void,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: *mut c_void,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn RegisterClassExW(class: *const WndClassExW) -> u16;
        fn UnregisterClassW(name: *const u16, instance: *mut c_void) -> i32;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: *mut c_void,
            menu: *mut c_void,
            instance: *mut c_void,
            param: *mut c_void,
        ) -> *mut c_void;
        fn DestroyWindow(hwnd: *mut c_void) -> i32;
        fn GetClassLongPtrW(hwnd: *mut c_void, index: i32) -> usize;
        fn LoadIconW(instance: *mut c_void, name: *const u16) -> *mut c_void;
    }

    fn with_test_window(name: &str, f: impl FnOnce(*mut c_void)) {
        let class_name: Vec<u16> = format!("tequila-launcher-icon-test-{name}-{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "test\0".encode_utf16().collect();
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: Some(DefWindowProcW),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: std::ptr::null_mut(),
                h_cursor: std::ptr::null_mut(),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: std::ptr::null_mut(),
            };
            assert_ne!(RegisterClassExW(&class), 0);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                16,
                16,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            assert!(!hwnd.is_null());
            f(hwnd);
            DestroyWindow(hwnd);
            UnregisterClassW(class_name.as_ptr(), instance);
        }
    }

    #[test]
    fn sets_big_and_small_window_and_class_icons() {
        with_test_window("both", |hwnd| unsafe {
            assert_eq!(SendMessageW(hwnd, WM_GETICON, ICON_BIG, 0), 0);
            assert_eq!(SendMessageW(hwnd, WM_GETICON, ICON_SMALL, 0), 0);
            assert_eq!(GetClassLongPtrW(hwnd, GCLP_HICON), 0);
            assert_eq!(GetClassLongPtrW(hwnd, GCLP_HICONSM), 0);

            let icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16);
            assert!(!icon.is_null());
            assert!(set_window_icons(hwnd, icon, icon));

            assert_eq!(SendMessageW(hwnd, WM_GETICON, ICON_BIG, 0), icon as isize);
            assert_eq!(SendMessageW(hwnd, WM_GETICON, ICON_SMALL, 0), icon as isize);
            assert_eq!(GetClassLongPtrW(hwnd, GCLP_HICON), icon as usize);
            assert_eq!(GetClassLongPtrW(hwnd, GCLP_HICONSM), icon as usize);
        });
    }

    #[test]
    fn rejects_null_hwnd_or_all_null_icons() {
        assert!(!apply(std::ptr::null_mut()));
        assert!(!set_window_icons(std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()));
        with_test_window("null-icons", |hwnd| {
            assert!(!set_window_icons(hwnd, std::ptr::null_mut(), std::ptr::null_mut()));
        });
    }
}
