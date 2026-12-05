//! What a person recognizes a process by: its icon, its product name, and whether it has a window.
//! Also the shell actions the process menu offers. Icons and names are read on a worker thread and
//! cached by executable path, so each file is read once.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

/// Icon pixels (premultiplied RGBA, `size`×`size`) and the product name of one executable.
#[derive(Clone, Debug, Default)]
pub struct ExeMeta {
    pub path: String,
    pub size: u32,
    pub icon: Option<Vec<u8>>,
    pub description: Option<String>,
}

/// Reads executable icons and names off the UI thread.
pub struct MetaWorker {
    tx: Sender<(String, u32)>,
    rx: Receiver<ExeMeta>,
}

impl MetaWorker {
    pub fn start() -> Self {
        let (tx, req) = channel::<(String, u32)>();
        let (out, rx) = channel();
        std::thread::Builder::new()
            .name("nyx-icons".into())
            .spawn(move || {
                imp::init_thread();
                while let Ok((path, size)) = req.recv() {
                    let m = ExeMeta { icon: imp::exe_icon(&path, size), description: imp::exe_description(&path), path, size };
                    if out.send(m).is_err() {
                        break;
                    }
                }
            })
            .expect("start the icon thread");
        Self { tx, rx }
    }

    pub fn request(&self, path: &str, size: u32) {
        let _ = self.tx.send((path.to_string(), size));
    }

    pub fn poll(&self) -> Vec<ExeMeta> {
        self.rx.try_iter().collect()
    }
}

/// Processes that own a visible, ordinary top-level window: what Task Manager lists as Apps.
/// Maps the process id to one of its windows.
pub fn windowed() -> HashMap<u32, isize> {
    imp::windowed()
}

/// Brings a process's window to the front.
pub fn switch_to(hwnd: isize) {
    imp::switch_to(hwnd)
}

/// Opens the system's Properties dialog for a file.
pub fn properties(path: &str) -> Result<(), String> {
    imp::properties(path)
}

/// Opens a web address in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    imp::open_url(url)
}

pub fn copy_text(text: &str) -> Result<(), String> {
    imp::copy_text(text)
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A web search for what a process is.
pub fn search_url(name: &str) -> String {
    format!("https://duckduckgo.com/?q={}", url_encode(name))
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;

    type Hwnd = *mut c_void;
    type Hicon = *mut c_void;
    type Hdc = *mut c_void;

    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_ppm: i32,
        y_ppm: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHDefExtractIconW(file: *const u16, index: i32, flags: u32, large: *mut Hicon, small: *mut Hicon, size: u32) -> i32;
        fn SHObjectProperties(hwnd: Hwnd, kind: u32, object: *const u16, page: *const u16) -> i32;
        fn ShellExecuteW(hwnd: Hwnd, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
        fn SHGetFileInfoW(path: *const u16, attrs: u32, info: *mut FileInfo, size: u32, flags: u32) -> usize;
    }
    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn ImageList_GetIcon(list: *mut c_void, index: i32, flags: u32) -> Hicon;
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetImageList(kind: i32, iid: *const [u8; 16], out: *mut *mut c_void) -> i32;
    }
    // {46EB5926-582E-4017-9FDF-E8998DAA0950}
    const IID_IMAGE_LIST: [u8; 16] = [0x26, 0x59, 0xEB, 0x46, 0x2E, 0x58, 0x17, 0x40, 0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50];
    const SHIL_EXTRALARGE: i32 = 2;
    const SHIL_JUMBO: i32 = 4;
    /// the size icons are read at before they are scaled down to what was asked for
    const SRC: u32 = 256;
    #[repr(C)]
    struct FileInfo {
        icon: Hicon,
        index: i32,
        attrs: u32,
        display: [u16; 260],
        type_name: [u16; 80],
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn DrawIconEx(hdc: Hdc, x: i32, y: i32, icon: Hicon, w: i32, h: i32, step: u32, brush: *mut c_void, flags: u32) -> i32;
        fn DestroyIcon(icon: Hicon) -> i32;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn GetWindow(hwnd: Hwnd, cmd: u32) -> Hwnd;
        fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn OpenClipboard(hwnd: Hwnd) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn CreateDIBSection(hdc: Hdc, info: *const BitmapInfoHeader, usage: u32, bits: *mut *mut c_void, section: *mut c_void, offset: u32) -> *mut c_void;
        fn SelectObject(hdc: Hdc, obj: *mut c_void) -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
        fn DeleteDC(hdc: Hdc) -> i32;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(hwnd: Hwnd, attr: u32, value: *mut c_void, size: u32) -> i32;
    }
    #[link(name = "version")]
    unsafe extern "system" {
        fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
        fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> i32;
        fn VerQueryValueW(block: *const c_void, sub: *const u16, buf: *mut *mut c_void, len: *mut u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(mem: *mut c_void) -> i32;
        fn GlobalFree(mem: *mut c_void) -> *mut c_void;
    }
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    pub fn init_thread() {
        // shell icon extraction may need COM on its thread
        unsafe { CoInitializeEx(std::ptr::null_mut(), 0x2) };
    }

    /// The file's icon at `size` pixels: its largest image (up to 256 px) scaled down with an area
    /// filter, so it stays sharp. Shortcuts get the icon of what they open, without the arrow.
    pub fn exe_icon(path: &str, size: u32) -> Option<Vec<u8>> {
        let w = wide(path);
        let lnk = path.to_lowercase().ends_with(".lnk");
        let mut src = None;
        if !lnk {
            let mut icon: Hicon = std::ptr::null_mut();
            // picks the image nearest 256 px; a file whose largest is 48 px comes back enlarged, which is fine
            if unsafe { SHDefExtractIconW(w.as_ptr(), 0, 0, &mut icon, std::ptr::null_mut(), SRC) } == 0 && !icon.is_null() {
                src = render(icon, SRC).map(|px| (px, SRC));
            }
        }
        if src.is_none() {
            let mut info: FileInfo = unsafe { std::mem::zeroed() };
            const SHGFI_SYSICONINDEX: u32 = 0x4000;
            if unsafe { SHGetFileInfoW(w.as_ptr(), 0, &mut info, std::mem::size_of::<FileInfo>() as u32, SHGFI_SYSICONINDEX) } == 0 {
                return None;
            }
            // the jumbo list draws a file that has no large image at its small size in the corner; use the 48 px list then
            src = from_list(SHIL_JUMBO, info.index, SRC).filter(|px| extent(px, SRC as usize) > 96).map(|px| (px, SRC));
            if src.is_none() {
                src = from_list(SHIL_EXTRALARGE, info.index, 48).map(|px| (px, 48));
            }
        }
        let (px, n) = src?;
        Some(shrink(&px, n as usize, size as usize))
    }

    fn from_list(kind: i32, index: i32, n: u32) -> Option<Vec<u8>> {
        let mut list: *mut c_void = std::ptr::null_mut();
        if unsafe { SHGetImageList(kind, &IID_IMAGE_LIST, &mut list) } != 0 || list.is_null() {
            return None;
        }
        // an IImageList is also an HIMAGELIST; ILD_TRANSPARENT, no overlay
        let icon = unsafe { ImageList_GetIcon(list, index, 1) };
        if icon.is_null() { None } else { render(icon, n) }
    }

    /// How far drawn pixels reach from the top-left corner.
    fn extent(px: &[u8], n: usize) -> usize {
        let mut m = 0;
        for (i, p) in px.chunks_exact(4).enumerate() {
            if p[3] > 8 {
                m = m.max(i % n + 1).max(i / n + 1);
            }
        }
        m
    }

    /// Area-average downscale of premultiplied RGBA from n×n to s×s.
    fn shrink(px: &[u8], n: usize, s: usize) -> Vec<u8> {
        if s >= n {
            return px.to_vec();
        }
        let mut out = vec![0u8; s * s * 4];
        let r = n as f32 / s as f32;
        for oy in 0..s {
            let (y0, y1) = (oy as f32 * r, (oy + 1) as f32 * r);
            for ox in 0..s {
                let (x0, x1) = (ox as f32 * r, (ox + 1) as f32 * r);
                let mut acc = [0f32; 4];
                let mut wsum = 0f32;
                for y in y0.floor() as usize..(y1.ceil() as usize).min(n) {
                    let wy = (y1.min(y as f32 + 1.0) - y0.max(y as f32)).max(0.0);
                    for x in x0.floor() as usize..(x1.ceil() as usize).min(n) {
                        let wx = (x1.min(x as f32 + 1.0) - x0.max(x as f32)).max(0.0);
                        let wgt = wx * wy;
                        let p = &px[(y * n + x) * 4..][..4];
                        for k in 0..4 {
                            acc[k] += p[k] as f32 * wgt;
                        }
                        wsum += wgt;
                    }
                }
                let o = &mut out[(oy * s + ox) * 4..][..4];
                for k in 0..4 {
                    o[k] = (acc[k] / wsum).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }

    /// Draws an icon into an n×n premultiplied RGBA buffer and frees it.
    fn render(icon: Hicon, size: u32) -> Option<Vec<u8>> {
        let n = size as usize;
        let mut out = None;
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen);
            let info = BitmapInfoHeader { size: 40, width: size as i32, height: -(size as i32), planes: 1, bit_count: 32, compression: 0, size_image: 0, x_ppm: 0, y_ppm: 0, clr_used: 0, clr_important: 0 };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(dc, &info, 0, &mut bits, std::ptr::null_mut(), 0);
            if !dib.is_null() && !bits.is_null() {
                let old = SelectObject(dc, dib);
                // DI_NORMAL
                if DrawIconEx(dc, 0, 0, icon, size as i32, size as i32, 0, std::ptr::null_mut(), 3) != 0 {
                    let px = std::slice::from_raw_parts(bits as *const u8, n * n * 4);
                    let has_alpha = px.chunks_exact(4).any(|p| p[3] != 0);
                    let mut rgba = Vec::with_capacity(n * n * 4);
                    for p in px.chunks_exact(4) {
                        // GDI writes premultiplied BGRA; old icons without alpha are opaque where drawn
                        let a = if has_alpha { p[3] } else if p[0] | p[1] | p[2] != 0 { 255 } else { 0 };
                        rgba.extend_from_slice(&[p[2], p[1], p[0], a]);
                    }
                    out = Some(rgba);
                }
                SelectObject(dc, old);
                DeleteObject(dib);
            }
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen);
            DestroyIcon(icon);
        }
        out
    }

    pub fn exe_description(path: &str) -> Option<String> {
        let w = wide(path);
        let mut h = 0u32;
        let len = unsafe { GetFileVersionInfoSizeW(w.as_ptr(), &mut h) };
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        if unsafe { GetFileVersionInfoW(w.as_ptr(), 0, len, buf.as_mut_ptr().cast()) } == 0 {
            return None;
        }
        let query = |sub: &str| -> Option<(*mut c_void, u32)> {
            let s = wide(sub);
            let (mut p, mut l) = (std::ptr::null_mut(), 0u32);
            (unsafe { VerQueryValueW(buf.as_ptr().cast(), s.as_ptr(), &mut p, &mut l) } != 0 && !p.is_null() && l > 0).then_some((p, l))
        };
        let mut langs = vec![(0x0409u16, 0x04B0u16), (0x0409, 0x04E4), (0x0000, 0x04B0)];
        if let Some((p, l)) = query("\\VarFileInfo\\Translation") {
            let pairs = unsafe { std::slice::from_raw_parts(p as *const u16, (l / 2) as usize) };
            langs = pairs.chunks_exact(2).map(|c| (c[0], c[1])).chain(langs).collect();
        }
        for key in ["FileDescription", "ProductName"] {
            for (lang, cp) in &langs {
                if let Some((p, l)) = query(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\{key}")) {
                    let s = unsafe { std::slice::from_raw_parts(p as *const u16, l as usize) };
                    // the length is not always in characters; the value ends at its first terminator
                    let end = s.iter().position(|&u| u == 0).unwrap_or(s.len());
                    let text = String::from_utf16_lossy(&s[..end]).trim().to_string();
                    if !text.is_empty() {
                        return Some(text);
                    }
                }
            }
        }
        None
    }

    unsafe extern "system" fn each_window(hwnd: Hwnd, lparam: isize) -> i32 {
        let out = unsafe { &mut *(lparam as *mut HashMap<u32, isize>) };
        unsafe {
            // GW_OWNER, GWL_EXSTYLE, WS_EX_TOOLWINDOW, DWMWA_CLOAKED
            if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, 4).is_null() || GetWindowTextLengthW(hwnd) == 0 {
                return 1;
            }
            if GetWindowLongPtrW(hwnd, -20) & 0x80 != 0 {
                return 1;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(hwnd, 14, (&mut cloaked as *mut u32).cast(), 4) == 0 && cloaked != 0 {
                return 1;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                out.entry(pid).or_insert(hwnd as isize);
            }
        }
        1
    }

    pub fn windowed() -> HashMap<u32, isize> {
        let mut out: HashMap<u32, isize> = HashMap::new();
        unsafe { EnumWindows(each_window, &mut out as *mut _ as isize) };
        out
    }

    pub fn switch_to(hwnd: isize) {
        let h = hwnd as Hwnd;
        unsafe {
            if IsIconic(h) != 0 {
                ShowWindow(h, 9); // SW_RESTORE
            }
            SetForegroundWindow(h);
        }
    }

    pub fn properties(path: &str) -> Result<(), String> {
        let w = wide(path);
        // SHOP_FILEPATH; the dialog runs on its own thread
        if unsafe { SHObjectProperties(std::ptr::null_mut(), 2, w.as_ptr(), std::ptr::null()) } != 0 {
            Ok(())
        } else {
            Err("Windows could not show the properties of this file.".into())
        }
    }

    pub fn open_url(url: &str) -> Result<(), String> {
        let (op, u) = (wide("open"), wide(url));
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
        if r > 32 { Ok(()) } else { Err("Could not open the browser.".into()) }
    }

    pub fn copy_text(text: &str) -> Result<(), String> {
        let w = wide(text);
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                return Err("The clipboard is busy.".into());
            }
            EmptyClipboard();
            // GMEM_MOVEABLE
            let mem = GlobalAlloc(0x2, w.len() * 2);
            let ok = !mem.is_null() && {
                let p = GlobalLock(mem) as *mut u16;
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(mem);
                // CF_UNICODETEXT; the clipboard owns the memory once this succeeds
                !SetClipboardData(13, mem).is_null()
            };
            if !ok && !mem.is_null() {
                GlobalFree(mem);
            }
            CloseClipboard();
            if ok { Ok(()) } else { Err("Could not copy.".into()) }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::collections::HashMap;
    use std::process::{Command, Stdio};

    pub fn init_thread() {}

    pub fn exe_icon(_path: &str, _size: u32) -> Option<Vec<u8>> {
        None
    }

    pub fn exe_description(_path: &str) -> Option<String> {
        None
    }

    pub fn windowed() -> HashMap<u32, isize> {
        HashMap::new()
    }

    pub fn switch_to(_hwnd: isize) {}

    pub fn properties(path: &str) -> Result<(), String> {
        super::open_url(&format!("file://{}", path.rsplit_once('/').map(|p| p.0).unwrap_or(path)))
    }

    pub fn open_url(url: &str) -> Result<(), String> {
        Command::new("xdg-open").arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn copy_text(text: &str) -> Result<(), String> {
        use std::io::Write;
        for (cmd, args) in [("wl-copy", &[][..]), ("xclip", &["-selection", "clipboard"][..]), ("xsel", &["--clipboard", "--input"][..])] {
            if let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
                return Ok(());
            }
        }
        Err("No clipboard tool found (install wl-clipboard or xclip).".into())
    }
}
