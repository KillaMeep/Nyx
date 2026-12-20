//! Nyx draws its own title bar on Windows, so the top of the window has the same color and
//! translucency as the rest of it. The window keeps its system frame: only the caption is removed
//! (WM_NCCALCSIZE), and hit testing (WM_NCHITTEST) tells Windows where the caption, the top
//! resize edge and the maximize button are, so dragging, snapping, double-click to maximize and
//! the Snap Layouts flyout over the maximize button all still work. The minimize and close
//! buttons are ordinary Slint buttons; the maximize button is drawn by Slint but clicked through
//! Windows, which is what shows the flyout.

#[cfg(windows)]
mod imp {
    /// height of the title bar, and width of each caption button, in logical pixels (the same
    /// as in parts.slint, where the button width is rounded to whole pixels the same way)
    const HEIGHT: f32 = 32.0;
    const BUTTON: f32 = 46.0;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[repr(C)]
    struct Rect {
        l: i32,
        t: i32,
        r: i32,
        b: i32,
    }
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    struct TrackMouse {
        size: u32,
        flags: u32,
        hwnd: isize,
        hover: u32,
    }
    type SubclassProc = unsafe extern "system" fn(isize, u32, usize, isize, usize, usize) -> isize;
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn SetWindowSubclass(h: isize, f: SubclassProc, id: usize, data: usize) -> i32;
        fn DefSubclassProc(h: isize, msg: u32, wp: usize, lp: isize) -> isize;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn IsZoomed(h: isize) -> i32;
        fn GetDpiForWindow(h: isize) -> u32;
        fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
        fn GetClientRect(h: isize, r: *mut Rect) -> i32;
        fn ScreenToClient(h: isize, p: *mut Point) -> i32;
        fn SetWindowPos(h: isize, after: isize, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> i32;
        fn ShowWindow(h: isize, cmd: i32) -> i32;
        fn TrackMouseEvent(t: *mut TrackMouse) -> i32;
        fn SetTimer(h: isize, id: usize, ms: u32, f: usize) -> usize;
        fn KillTimer(h: isize, id: usize) -> i32;
    }

    const WM_NCCALCSIZE: u32 = 0x0083;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_NCMOUSEMOVE: u32 = 0x00A0;
    const WM_NCLBUTTONDOWN: u32 = 0x00A1;
    const WM_NCLBUTTONUP: u32 = 0x00A2;
    const WM_NCLBUTTONDBLCLK: u32 = 0x00A3;
    const WM_TIMER: u32 = 0x0113;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_ENTERMENULOOP: u32 = 0x0211;
    const WM_EXITMENULOOP: u32 = 0x0212;
    const WM_ENTERSIZEMOVE: u32 = 0x0231;
    const WM_EXITSIZEMOVE: u32 = 0x0232;
    const WM_NCMOUSELEAVE: u32 = 0x02A2;
    const HTCLIENT: isize = 1;
    const HTCAPTION: isize = 2;
    const HTMAXBUTTON: isize = 9;
    const HTTOP: isize = 12;
    const HTTOPLEFT: isize = 13;
    const HTTOPRIGHT: isize = 14;

    /// While the window is dragged or resized, or its system menu is open, Windows runs a message
    /// loop of its own and Slint's timers stop. This timer keeps them going until that loop ends.
    const KEEP_GOING: usize = 0x4e59;

    static INSTALLED: AtomicBool = AtomicBool::new(false);
    static MAX_HOVER: AtomicBool = AtomicBool::new(false);
    static MAX_DOWN: AtomicBool = AtomicBool::new(false);

    pub fn max_hover() -> bool {
        MAX_HOVER.load(Ordering::Relaxed)
    }
    pub fn max_pressed() -> bool {
        MAX_DOWN.load(Ordering::Relaxed)
    }

    /// Removes the system caption. Once per window; returns whether Nyx now draws the title bar.
    pub fn install(window: &slint::Window) -> bool {
        if INSTALLED.load(Ordering::Relaxed) {
            return true;
        }
        let Some(h) = crate::glass::hwnd(window) else { return false };
        if unsafe { SetWindowSubclass(h, proc, 1, 0) } == 0 {
            return false;
        }
        INSTALLED.store(true, Ordering::Relaxed);
        // SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE: recompute the frame now
        unsafe { SetWindowPos(h, 0, 0, 0, 0, 0, 0x0020 | 0x0002 | 0x0001 | 0x0004 | 0x0010) };
        true
    }

    fn scale(h: isize) -> f32 {
        unsafe { GetDpiForWindow(h) }.max(96) as f32 / 96.0
    }

    /// what is under a point in client coordinates, for the top strip Nyx draws itself
    fn hit(h: isize, x: i32, y: i32) -> Option<isize> {
        let s = scale(h);
        let mut rc = Rect { l: 0, t: 0, r: 0, b: 0 };
        unsafe { GetClientRect(h, &mut rc) };
        let zoomed = unsafe { IsZoomed(h) } != 0;
        let edge = (5.0 * s) as i32;
        if !zoomed && y >= 0 && y < edge {
            return Some(if x < edge * 2 {
                HTTOPLEFT
            } else if x >= rc.r - edge * 2 {
                HTTOPRIGHT
            } else {
                HTTOP
            });
        }
        if y < 0 || y >= (HEIGHT * s) as i32 {
            return None;
        }
        let b = (BUTTON * s).round() as i32;
        if x >= rc.r - 2 * b && x < rc.r - b {
            return Some(HTMAXBUTTON);
        }
        // minimize and close are Slint's
        if x >= rc.r - 3 * b {
            return Some(HTCLIENT);
        }
        Some(HTCAPTION)
    }

    unsafe extern "system" fn proc(h: isize, msg: u32, wp: usize, lp: isize, _id: usize, _data: usize) -> isize {
        unsafe {
            match msg {
                WM_NCCALCSIZE if wp != 0 => {
                    // keep the side and bottom borders, drop the caption
                    let r = lp as *mut Rect;
                    let top = (*r).t;
                    let res = DefSubclassProc(h, msg, wp, lp);
                    (*r).t = top;
                    // a maximized window hangs over the screen edge by its frame thickness
                    if IsZoomed(h) != 0 {
                        let dpi = GetDpiForWindow(h);
                        // SM_CYSIZEFRAME + SM_CXPADDEDBORDER
                        (*r).t += GetSystemMetricsForDpi(33, dpi) + GetSystemMetricsForDpi(92, dpi);
                    }
                    return res;
                }
                WM_NCHITTEST => {
                    let res = DefSubclassProc(h, msg, wp, lp);
                    // the side and bottom resize borders stay the system's
                    if res != HTCLIENT && res != HTCAPTION && res != HTTOP && res != HTTOPLEFT && res != HTTOPRIGHT {
                        return res;
                    }
                    let mut p = Point { x: (lp & 0xffff) as i16 as i32, y: ((lp >> 16) & 0xffff) as i16 as i32 };
                    ScreenToClient(h, &mut p);
                    return hit(h, p.x, p.y).unwrap_or(res);
                }
                WM_NCMOUSEMOVE => {
                    let over = wp as isize == HTMAXBUTTON;
                    MAX_HOVER.store(over, Ordering::Relaxed);
                    if !over {
                        MAX_DOWN.store(false, Ordering::Relaxed);
                    }
                    // TME_LEAVE | TME_NONCLIENT
                    let mut t = TrackMouse { size: std::mem::size_of::<TrackMouse>() as u32, flags: 0x2 | 0x10, hwnd: h, hover: 0 };
                    TrackMouseEvent(&mut t);
                }
                WM_NCMOUSELEAVE | WM_MOUSEMOVE => {
                    MAX_HOVER.store(false, Ordering::Relaxed);
                    MAX_DOWN.store(false, Ordering::Relaxed);
                }
                WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp as isize == HTMAXBUTTON => {
                    MAX_DOWN.store(true, Ordering::Relaxed);
                    return 0;
                }
                WM_NCLBUTTONUP if wp as isize == HTMAXBUTTON => {
                    if MAX_DOWN.swap(false, Ordering::Relaxed) {
                        // SW_RESTORE or SW_MAXIMIZE
                        ShowWindow(h, if IsZoomed(h) != 0 { 9 } else { 3 });
                    }
                    return 0;
                }
                WM_ENTERSIZEMOVE | WM_ENTERMENULOOP => {
                    SetTimer(h, KEEP_GOING, 10, 0);
                }
                WM_EXITSIZEMOVE | WM_EXITMENULOOP => {
                    KillTimer(h, KEEP_GOING);
                }
                WM_TIMER if wp == KEEP_GOING => {
                    // Slint runs its due timers after every call made this way
                    let _ = slint::invoke_from_event_loop(|| {});
                    return 0;
                }
                _ => {}
            }
            DefSubclassProc(h, msg, wp, lp)
        }
    }
}

#[cfg(windows)]
pub use imp::{install, max_hover, max_pressed};

#[cfg(not(windows))]
pub fn install(_window: &slint::Window) -> bool {
    false
}
#[cfg(not(windows))]
pub fn max_hover() -> bool {
    false
}
#[cfg(not(windows))]
pub fn max_pressed() -> bool {
    false
}
