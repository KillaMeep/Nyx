//! What fills a disk: walks a volume's folders on background threads and adds file sizes into
//! categories. It reads directory listings only (no file contents) and needs no administrator
//! rights; folders it may not open are counted and skipped. Games, apps and developer files are
//! recognized by the folders they live in, the rest by file extension.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    Games,
    Apps,
    System,
    Videos,
    Images,
    Music,
    Documents,
    Archives,
    Developer,
    RecycleBin,
    Other,
}

impl Cat {
    pub const ALL: [Cat; 11] = [
        Cat::Games,
        Cat::Apps,
        Cat::System,
        Cat::Videos,
        Cat::Images,
        Cat::Music,
        Cat::Documents,
        Cat::Archives,
        Cat::Developer,
        Cat::RecycleBin,
        Cat::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Cat::Games => "Games",
            Cat::Apps => "Apps",
            Cat::System => "Windows and system",
            Cat::Videos => "Videos",
            Cat::Images => "Images",
            Cat::Music => "Music",
            Cat::Documents => "Documents",
            Cat::Archives => "Archives and disk images",
            Cat::Developer => "Developer files",
            Cat::RecycleBin => "Recycle bin",
            Cat::Other => "Other",
        }
    }
}

/// Progress and results, shared with the threads doing the walk.
#[derive(Default)]
pub struct Scan {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    /// folders that could not be opened (no permission, or gone)
    pub skipped: AtomicU64,
    pub done: AtomicBool,
    pub cancel: AtomicBool,
    pub cats: [AtomicU64; 11],
    /// size of each folder directly under the root
    pub top: Mutex<Vec<(String, u64)>>,
}

impl Scan {
    pub fn cat_bytes(&self, c: Cat) -> u64 {
        self.cats[Cat::ALL.iter().position(|&x| x == c).unwrap_or(10)].load(Ordering::Relaxed)
    }
}

/// Starts walking `root` (such as "C:\") and returns the shared progress at once.
pub fn start(root: &str) -> Arc<Scan> {
    let scan = Arc::new(Scan::default());
    let root = PathBuf::from(root);
    let s = scan.clone();
    std::thread::Builder::new()
        .name("nyx-scan".into())
        .spawn(move || run(&s, &root))
        .ok();
    scan
}

fn run(scan: &Arc<Scan>, root: &Path) {
    // files in the root itself (pagefile.sys and the like) on this thread; each folder under the
    // root is one job for the workers, which take the next job as they finish
    let mut jobs = Vec::new();
    match std::fs::read_dir(root) {
        Ok(rd) => {
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_symlink() {
                    continue;
                }
                if ft.is_dir() {
                    jobs.push(e.path());
                } else if let Ok(m) = e.metadata() {
                    add(scan, &e.path(), m.len(), Ctx::default());
                }
            }
        }
        Err(_) => {
            scan.skipped.fetch_add(1, Ordering::Relaxed);
        }
    }
    let jobs = Arc::new(Mutex::new(jobs));
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 6);
    let workers: Vec<_> = (0..threads)
        .map(|_| {
            let (scan, jobs) = (scan.clone(), jobs.clone());
            std::thread::spawn(move || {
                loop {
                    let Some(dir) = jobs.lock().unwrap().pop() else { break };
                    let ctx = Ctx::for_path(&dir);
                    let size = walk(&scan, &dir, ctx);
                    let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    scan.top.lock().unwrap().push((name, size));
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    scan.top.lock().unwrap().sort_by(|a, b| b.1.cmp(&a.1));
    scan.done.store(true, Ordering::Relaxed);
}

/// What the folders above a file say about it.
#[derive(Clone, Copy, Default)]
struct Ctx {
    folder: Option<Cat>,
}

impl Ctx {
    fn for_path(p: &Path) -> Ctx {
        Ctx::default().enter(p)
    }

    /// The context inside folder `p`. The first folder that says what its contents are wins, except
    /// that games and developer folders inside an apps folder (Steam's library under Program Files)
    /// still count as games and developer files.
    fn enter(self, p: &Path) -> Ctx {
        if !matches!(self.folder, None | Some(Cat::Apps)) {
            return self;
        }
        let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let folder = match name.as_str() {
            "steamapps" | "epic games" | "gog games" | "gog galaxy" | "xboxgames" | "riot games" | "ea games" | "battle.net" | "ubisoft game launcher" | "rockstar games" => Some(Cat::Games),
            "windows" | "system volume information" | "windows.old" | "$windows.~bt" | "$windows.~ws" | "recovery" => Some(Cat::System),
            "$recycle.bin" => Some(Cat::RecycleBin),
            "program files" | "program files (x86)" | "programdata" | "programs" => Some(Cat::Apps),
            "node_modules" | ".git" | ".cargo" | ".rustup" | "target" | ".venv" | "venv" | "__pycache__" | ".gradle" | ".nuget" | "site-packages" => Some(Cat::Developer),
            _ => None,
        };
        match (self.folder, folder) {
            (Some(Cat::Apps), Some(Cat::Games | Cat::Developer)) | (None, _) => Ctx { folder },
            _ => self,
        }
    }
}

/// Adds up a folder and everything under it; returns its size.
fn walk(scan: &Scan, dir: &Path, ctx: Ctx) -> u64 {
    if scan.cancel.load(Ordering::Relaxed) {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        scan.skipped.fetch_add(1, Ordering::Relaxed);
        return 0;
    };
    let mut total = 0;
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        // junctions and links point at folders counted elsewhere
        if ft.is_symlink() {
            continue;
        }
        let p = e.path();
        if ft.is_dir() {
            total += walk(scan, &p, ctx.enter(&p));
        } else if let Ok(m) = e.metadata() {
            total += m.len();
            add(scan, &p, m.len(), ctx);
        }
    }
    total
}

fn add(scan: &Scan, p: &Path, len: u64, ctx: Ctx) {
    let c = ctx.folder.unwrap_or_else(|| by_extension(p));
    let i = Cat::ALL.iter().position(|&x| x == c).unwrap_or(10);
    scan.cats[i].fetch_add(len, Ordering::Relaxed);
    scan.files.fetch_add(1, Ordering::Relaxed);
    scan.bytes.fetch_add(len, Ordering::Relaxed);
}

fn by_extension(p: &Path) -> Cat {
    let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if matches!(name.as_str(), "pagefile.sys" | "hiberfil.sys" | "swapfile.sys" | "dumpstack.log") {
        return Cat::System;
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "ts" | "flv" | "mpg" | "mpeg" => Cat::Videos,
        "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "heic" | "heif" | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "tif" | "tiff" | "psd" | "svg" | "avif" => Cat::Images,
        "mp3" | "flac" | "wav" | "aac" | "ogg" | "m4a" | "opus" | "wma" | "aiff" => Cat::Music,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "odt" | "ods" | "rtf" | "csv" | "epub" => Cat::Documents,
        "zip" | "7z" | "rar" | "tar" | "gz" | "xz" | "bz2" | "zst" | "iso" | "img" | "vhd" | "vhdx" | "vmdk" | "qcow2" | "wim" | "esd" => Cat::Archives,
        "exe" | "dll" | "msi" | "msix" | "appx" | "sys" => Cat::Apps,
        _ => Cat::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat_of(path: &str) -> Option<Cat> {
        let mut ctx = Ctx::default();
        // split by hand: on Linux a backslash is not a separator
        for part in path.split('\\') {
            ctx = ctx.enter(Path::new(part));
        }
        ctx.folder
    }

    #[test]
    fn games_inside_program_files_are_games() {
        assert_eq!(cat_of(r"Program Files (x86)\Steam\steamapps\common\Game"), Some(Cat::Games));
        assert_eq!(cat_of(r"Program Files\App\bin"), Some(Cat::Apps));
        assert_eq!(cat_of(r"Windows\System32\steamapps"), Some(Cat::System));
        assert_eq!(cat_of(r"Users\me\code\node_modules\x"), Some(Cat::Developer));
    }
}
