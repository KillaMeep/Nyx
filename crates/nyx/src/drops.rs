//! Files dropped from Explorer while Nyx runs as administrator. Windows does not let a normal
//! window drag-and-drop into an elevated one (OLE drag-and-drop crosses no integrity levels), but
//! it lets the older WM_DROPFILES message through when the window allows it. So, elevated, Nyx
//! drops its OLE target, accepts WM_DROPFILES, and lets that message in; the frame loop picks up
//! the dropped path like any other drop.

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    type SubclassProc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(h: isize, f: SubclassProc, id: usize, data: usize) -> i32;
        fn DefSubclassProc(h: isize, msg: u32, wp: usize, lp: isize) -> isize;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragAcceptFiles(h: isize, accept: i32);
        fn DragQueryFileW(drop: usize, index: u32, file: *mut u16, len: u32) -> u32;
        fn DragFinish(drop: usize);
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn RevokeDragDrop(h: isize) -> i32;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn ChangeWindowMessageFilterEx(h: isize, msg: u32, action: u32, info: *mut core::ffi::c_void) -> i32;
    }

    const WM_DROPFILES: u32 = 0x0233;
    const WM_COPYDATA: u32 = 0x004A;
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    const MSGFLT_ALLOW: u32 = 1;

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static DROPPED: Mutex<Option<PathBuf>> = Mutex::new(None);

    pub fn install(window: &slint::Window) {
        if INSTALLED.load(Ordering::Relaxed) || !nyx_core::clean::is_elevated() {
            return;
        }
        let Some(h) = crate::glass::hwnd(window) else { return };
        unsafe {
            if SetWindowSubclass(h, proc, 2, 0) == 0 {
                return;
            }
            RevokeDragDrop(h);
            DragAcceptFiles(h, 1);
            for m in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
                ChangeWindowMessageFilterEx(h, m, MSGFLT_ALLOW, std::ptr::null_mut());
            }
        }
        INSTALLED.store(true, Ordering::Relaxed);
    }

    /// the last file or folder dropped, once
    pub fn take() -> Option<PathBuf> {
        DROPPED.lock().ok()?.take()
    }

    unsafe extern "system" fn proc(h: isize, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> isize {
        if msg == WM_DROPFILES {
            unsafe {
                let mut buf = [0u16; 1024];
                let n = DragQueryFileW(wp, 0, buf.as_mut_ptr(), buf.len() as u32) as usize;
                if n > 0
                    && let Ok(mut d) = DROPPED.lock()
                {
                    *d = Some(PathBuf::from(String::from_utf16_lossy(&buf[..n.min(buf.len())])));
                }
                DragFinish(wp);
            }
            return 0;
        }
        unsafe { DefSubclassProc(h, msg, wp, lp) }
    }
}

#[cfg(windows)]
pub use imp::{install, take};

#[cfg(not(windows))]
pub fn install(_window: &slint::Window) {}

#[cfg(not(windows))]
pub fn take() -> Option<std::path::PathBuf> {
    None
}
