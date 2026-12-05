//! The process table: processes grouped by program, split into Apps (they own a window) and
//! Background processes, with real program icons and names, and the right-click menu's actions.

use std::collections::{HashMap, HashSet};

use nyx_core::appinfo::{self, MetaWorker};
use nyx_core::{ProcAction, ProcInfo, ProcStatus, State, proc_action};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, SharedString};

use crate::{GIB, MIB, ProcRow, hue_color, mem_text};

/// the size, in logical pixels, icons are drawn at in tables and lists
pub const ICON_SMALL: f32 = 20.0;
/// a cap on the icon cache; it is emptied (and refilled on demand) if it ever grows past this
const MAX_ICONS: usize = 600;

#[derive(Default)]
pub struct Procs {
    worker: Option<MetaWorker>,
    /// the window's scale factor; icons are read at exactly the physical size they are drawn at
    pub scale: f32,
    /// by lowercase executable path: None while the read is pending or when the file has no icon
    icons: HashMap<String, Option<Image>>,
    names: HashMap<String, String>,
    pub expanded: HashSet<String>,
    /// bumped whenever new icons or names arrive
    pub loaded: u64,
    /// the processes in each group of the last table, for the menu
    pub groups: HashMap<String, Vec<u32>>,
    group_order: Vec<String>,
    pid_order: Vec<u32>,
    /// the tree view's sibling order, kept while the list is held still
    tree_rank: HashMap<u32, usize>,
    /// per process: busiest engine percent and its name, across every GPU
    gpu: HashMap<u32, (f32, String)>,
    last_gpu_gen: u64,
}

struct Group<'a> {
    key: String,
    app: bool,
    members: Vec<&'a ProcInfo>,
    cpu: f32,
    mem: u64,
    disk: f64,
    net: f64,
    gpu: f32,
}

fn heat_rows(p: f32, scale: f32) -> f32 {
    (p / scale).clamp(0.0, 1.0)
}

impl Procs {
    /// The processes a menu acts on: a group of the process table, every process of a program
    /// ("p:<name>", from the other pages' program lists), or the one process.
    pub fn members(&self, st: &State, key: &str, pid: u32) -> Vec<u32> {
        if let Some(name) = key.strip_prefix("p:") {
            let v: Vec<u32> = st.procs.iter().filter(|p| p.name.to_lowercase() == name).map(|p| p.pid).collect();
            if !v.is_empty() {
                return v;
            }
        }
        self.groups.get(key).cloned().unwrap_or_else(|| vec![pid])
    }

    pub fn clear_order(&mut self) {
        self.group_order.clear();
        self.pid_order.clear();
        self.tree_rank.clear();
    }

    /// The tree view: each process under the one that started it, siblings in the sort order.
    /// A branch is open unless its key ("t:pid") is in `expanded`, which here records the closed
    /// ones. A search keeps the matches and the processes above them.
    pub fn tree_rows(&mut self, st: &State, query: &str, frozen: bool, sort_col: i32, desc: bool) -> Vec<ProcRow> {
        self.update_gpu(st);
        let q = query.to_lowercase();
        let by_pid: HashMap<u32, &ProcInfo> = st.procs.iter().map(|p| (p.pid, p)).collect();
        // a parent counts only if it is still running and started before the child (ids are reused)
        let parent_of = |p: &ProcInfo| p.parent.filter(|&pp| pp != p.pid).and_then(|pp| by_pid.get(&pp)).filter(|pp| pp.start_time <= p.start_time || p.start_time == 0).map(|pp| pp.pid);
        let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut roots = Vec::new();
        for p in &st.procs {
            match parent_of(p) {
                Some(pp) => kids.entry(pp).or_default().push(p.pid),
                None => roots.push(p.pid),
            }
        }
        if !frozen || self.tree_rank.is_empty() {
            let gpu_of = |pid: u32| self.gpu.get(&pid).map(|g| g.0).unwrap_or(0.0);
            let mut all: Vec<&ProcInfo> = st.procs.iter().collect();
            all.sort_by(|a, b| {
                let o = match sort_col {
                    0 => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                    3 => a.mem.cmp(&b.mem),
                    4 => a.disk.total_cmp(&b.disk),
                    5 => gpu_of(a.pid).total_cmp(&gpu_of(b.pid)),
                    6 => a.net.total_cmp(&b.net),
                    2 => a.cpu.total_cmp(&b.cpu),
                    _ => a.pid.cmp(&b.pid),
                };
                let o = if desc && sort_col >= 2 { o.reverse() } else { o };
                o.then(a.pid.cmp(&b.pid))
            });
            self.tree_rank = all.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
        }
        let rank = |pid: &u32| self.tree_rank.get(pid).copied().unwrap_or(usize::MAX);
        roots.sort_by_key(rank);
        for v in kids.values_mut() {
            v.sort_by_key(rank);
        }
        // with a search: the processes that match, and everything above them
        let mut keep: HashSet<u32> = HashSet::new();
        if !q.is_empty() {
            for p in &st.procs {
                if p.name.to_lowercase().contains(&q) || self.display_name(p).to_lowercase().contains(&q) || p.pid.to_string().starts_with(&q) {
                    let mut cur = Some(p.pid);
                    let mut guard = 0;
                    while let Some(c) = cur {
                        if !keep.insert(c) || guard > 64 {
                            break;
                        }
                        guard += 1;
                        cur = by_pid.get(&c).and_then(|cp| parent_of(cp));
                    }
                }
            }
        }
        let mut out = Vec::new();
        self.groups.clear();
        let mut stack: Vec<(u32, i32)> = roots.iter().rev().map(|&p| (p, 0)).collect();
        let mut seen = HashSet::new();
        while let Some((pid, depth)) = stack.pop() {
            if !seen.insert(pid) || (!q.is_empty() && !keep.contains(&pid)) {
                continue;
            }
            let Some(p) = by_pid.get(&pid) else { continue };
            let key = format!("t:{pid}");
            let children: Vec<u32> = kids.get(&pid).map(|v| v.iter().copied().filter(|c| q.is_empty() || keep.contains(c)).collect()).unwrap_or_default();
            let open = !q.is_empty() || !self.expanded.contains(&key);
            let (icon, _) = self.meta(&p.exe, ICON_SMALL);
            let mut row = row_for(p, icon, p.name.trim_end_matches(".exe").to_string(), self.gpu.get(&pid).cloned());
            row.key = key.clone().into();
            row.depth = depth;
            row.count = children.len() as i32 + 1;
            row.expanded = open;
            self.groups.insert(key, vec![pid]);
            out.push(row);
            if open {
                stack.extend(children.iter().rev().map(|&c| (c, depth + 1)));
            }
        }
        out
    }

    /// Takes in icons and names the worker has read since the last frame. True if any arrived.
    pub fn poll(&mut self) -> bool {
        let Some(w) = &self.worker else { return false };
        let got = w.poll();
        let any = !got.is_empty();
        if any {
            self.loaded += 1;
        }
        for m in got {
            let path = m.path.to_lowercase();
            let key = format!("{path}|{}", m.size);
            let img = m.icon.map(|px| {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&px, m.size, m.size);
                Image::from_rgba8_premultiplied(buf)
            });
            self.icons.insert(key, img);
            if let Some(d) = m.description {
                self.names.insert(path, d);
            }
        }
        any
    }

    fn meta(&mut self, exe: &str, logical: f32) -> (Option<Image>, Option<String>) {
        if exe.is_empty() {
            return (None, None);
        }
        let path = exe.to_lowercase();
        let px = (logical * if self.scale > 0.0 { self.scale } else { 1.0 }).round().max(8.0) as u32;
        let key = format!("{path}|{px}");
        if let Some(i) = self.icons.get(&key) {
            return (i.clone(), self.names.get(&path).cloned());
        }
        if self.icons.len() >= MAX_ICONS {
            self.icons.clear();
            self.names.clear();
        }
        self.icons.insert(key, None);
        if cfg!(windows) {
            self.worker.get_or_insert_with(MetaWorker::start).request(exe, px);
        }
        (None, self.names.get(&path).cloned())
    }

    /// The program's icon at `logical` pixels, if it has been read; asks for it otherwise.
    pub fn icon_at(&mut self, exe: &str, logical: f32) -> Option<Image> {
        self.meta(exe, logical).0
    }

    /// The program's icon at the table size.
    pub fn icon(&mut self, exe: &str) -> Option<Image> {
        self.meta(exe, ICON_SMALL).0
    }

    pub fn display_name(&self, p: &ProcInfo) -> String {
        self.names.get(&p.exe.to_lowercase()).cloned().unwrap_or_else(|| p.name.trim_end_matches(".exe").to_string())
    }

    fn update_gpu(&mut self, st: &State) {
        if st.gpu_gen == self.last_gpu_gen {
            return;
        }
        self.last_gpu_gen = st.gpu_gen;
        self.gpu.clear();
        let many = st.gpus.len() > 1;
        for (gi, g) in st.gpus.iter().enumerate() {
            for p in &g.procs {
                let (i, v) = p.engines.iter().copied().enumerate().fold((0, 0.0f32), |a, (i, v)| if v > a.1 { (i, v) } else { a });
                let e = self.gpu.entry(p.pid).or_insert((0.0, String::new()));
                if v > e.0 {
                    let name = g.info.engines.get(i).map(|e| e.0.clone()).unwrap_or_default();
                    *e = (v, if many { format!("GPU {gi} · {name}") } else { name });
                }
            }
        }
    }

    pub fn rows(&mut self, st: &State, query: &str, frozen: bool, sort_col: i32, desc: bool) -> Vec<ProcRow> {
        self.update_gpu(st);
        let q = query.to_lowercase();
        let gpu_of = |pid: u32| self.gpu.get(&pid).map(|g| g.0).unwrap_or(0.0);
        let windowed = &st.windowed;
        // a program with a window anywhere among its processes is an app; processes are grouped by program
        let apps: HashSet<String> = st.procs.iter().filter(|p| windowed.contains_key(&p.pid)).map(|p| p.name.to_lowercase()).collect();
        let sectioned = !apps.is_empty();
        let mut groups: HashMap<String, Group> = HashMap::new();
        for p in &st.procs {
            if !q.is_empty() && !p.name.to_lowercase().contains(&q) && !self.display_name(p).to_lowercase().contains(&q) && !p.pid.to_string().starts_with(&q) {
                continue;
            }
            let lname = p.name.to_lowercase();
            let app = apps.contains(&lname);
            let key = format!("{}:{lname}", if app { 'a' } else { 'b' });
            let g = groups.entry(key.clone()).or_insert_with(|| Group { key, app, members: Vec::new(), cpu: 0.0, mem: 0, disk: 0.0, net: 0.0, gpu: 0.0 });
            g.members.push(p);
            g.cpu += p.cpu;
            g.mem += p.mem;
            g.disk += p.disk;
            g.net += p.net;
            g.gpu = g.gpu.max(gpu_of(p.pid));
        }

        let cmp_names = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
        if !frozen || self.group_order.is_empty() {
            let mut list: Vec<&Group> = groups.values().collect();
            list.sort_by(|a, b| {
                let o = match sort_col {
                    0 => cmp_names(&a.key[2..], &b.key[2..]),
                    1 => a.members[0].pid.cmp(&b.members[0].pid),
                    3 => a.mem.cmp(&b.mem),
                    4 => a.disk.total_cmp(&b.disk),
                    5 => a.gpu.total_cmp(&b.gpu),
                    6 => a.net.total_cmp(&b.net),
                    _ => a.cpu.total_cmp(&b.cpu),
                };
                let o = if desc { o.reverse() } else { o };
                o.then_with(|| a.key.cmp(&b.key))
            });
            self.group_order = list.iter().map(|g| g.key.clone()).collect();
            let mut pids: Vec<&ProcInfo> = st.procs.iter().collect();
            pids.sort_by(|a, b| {
                let o = match sort_col {
                    3 => a.mem.cmp(&b.mem),
                    4 => a.disk.total_cmp(&b.disk),
                    5 => gpu_of(a.pid).total_cmp(&gpu_of(b.pid)),
                    6 => a.net.total_cmp(&b.net),
                    2 => a.cpu.total_cmp(&b.cpu),
                    _ => a.pid.cmp(&b.pid),
                };
                let o = if desc && sort_col >= 2 { o.reverse() } else { o };
                o.then(a.pid.cmp(&b.pid))
            });
            self.pid_order = pids.iter().map(|p| p.pid).collect();
        } else {
            // new groups and processes join at the end until the next re-sort
            let known: HashSet<&String> = self.group_order.iter().collect();
            let mut fresh: Vec<String> = groups.keys().filter(|k| !known.contains(k)).cloned().collect();
            fresh.sort();
            self.group_order.extend(fresh);
            let known: HashSet<u32> = self.pid_order.iter().copied().collect();
            self.pid_order.extend(st.procs.iter().filter(|p| !known.contains(&p.pid)).map(|p| p.pid));
        }
        let rank: HashMap<u32, usize> = self.pid_order.iter().enumerate().map(|(i, p)| (*p, i)).collect();

        let mut out = Vec::new();
        self.groups.clear();
        let order = self.group_order.clone();
        for app_section in [true, false] {
            let section: Vec<&Group> = order.iter().filter_map(|k| groups.get(k)).filter(|g| g.app == app_section).collect();
            if section.is_empty() {
                continue;
            }
            if sectioned {
                let n: usize = section.iter().map(|g| g.members.len()).sum();
                out.push(if app_section { heading("h:apps", format!("Apps  ({})", section.len())) } else { heading("h:background", format!("Background processes  ({n})")) });
            }
            for g in section {
                let mut members = g.members.clone();
                members.sort_by_key(|p| rank.get(&p.pid).copied().unwrap_or(usize::MAX));
                self.groups.insert(g.key.clone(), members.iter().map(|p| p.pid).collect());
                let lead = members[0];
                let (icon, desc) = self.meta(&lead.exe, ICON_SMALL);
                let open = members.len() > 1 && (self.expanded.contains(&g.key) || !q.is_empty());
                let gpu_info = self.gpu.get(&lead.pid).cloned();
                let busiest = members.iter().filter_map(|p| self.gpu.get(&p.pid)).fold(None::<&(f32, String)>, |a, x| if a.is_none_or(|a| x.0 > a.0) { Some(x) } else { a });
                let mut row = row_for(lead, icon.clone(), desc.unwrap_or_else(|| lead.name.trim_end_matches(".exe").to_string()), gpu_info);
                row.kind = 1;
                row.key = g.key.clone().into();
                row.count = members.len() as i32;
                row.expanded = open;
                if members.len() > 1 {
                    row.pid_text = SharedString::new();
                    row.cpu = heat_rows(g.cpu, 25.0);
                    row.cpu_text = pct(g.cpu);
                    row.mem = heat_rows(g.mem as f32, 2.0 * GIB as f32);
                    row.mem_text = mem_text(g.mem).into();
                    row.disk = heat_rows(g.disk as f32, 10.0 * MIB as f32);
                    row.disk_text = disk(g.disk);
                    row.net = heat_rows(g.net as f32, NET_SCALE);
                    row.net_text = net_text(g.net);
                    row.gpu = g.gpu / 100.0;
                    row.gpu_text = gpu_pct(g.gpu);
                    row.threads_text = members.iter().map(|p| p.threads).sum::<u32>().to_string().into();
                    row.uptime_text = running_for(members.iter().map(|p| p.start_time).filter(|&t| t > 0).min().unwrap_or(0)).into();
                    row.engine = busiest.filter(|b| b.0 >= 0.5).map(|b| b.1.clone()).unwrap_or_default().into();
                    let susp = members.iter().filter(|p| p.status == ProcStatus::Suspended).count();
                    row.suspended = susp == members.len();
                    row.status = if susp == members.len() { "Suspended".into() } else if susp > 0 { format!("{susp} suspended").into() } else { SharedString::new() };
                }
                out.push(row);
                if open {
                    for p in &members {
                        let mut r = row_for(p, icon.clone(), p.name.trim_end_matches(".exe").to_string(), self.gpu.get(&p.pid).cloned());
                        r.kind = 2;
                        r.key = format!("p:{}", p.pid).into();
                        out.push(r);
                    }
                }
            }
        }
        out
    }
}

fn pct(v: f32) -> SharedString {
    if v < 0.05 { "0%".into() } else { format!("{v:.1}%").into() }
}

fn gpu_pct(v: f32) -> SharedString {
    if v < 0.5 { "0%".into() } else { format!("{}%", v.round()).into() }
}

fn disk(b: f64) -> SharedString {
    format!("{:.1} MB/s", b / MIB).into()
}

/// bytes a second at which a network cell is fully tinted (about 80 Mbps)
const NET_SCALE: f32 = 10.0 * MIB as f32;

/// bytes a second as bits, the way network speeds are given: "0 Mbps", "340 Kbps", "12.5 Mbps",
/// "1.12 Gbps"
pub fn net_text(b: f64) -> SharedString {
    let bits = b * 8.0;
    if bits < 1.0 {
        "0 Mbps".into()
    } else if bits < 1e6 {
        format!("{:.0} Kbps", (bits / 1e3).max(1.0)).into()
    } else if bits < 1e9 {
        format!("{:.1} Mbps", bits / 1e6).into()
    } else {
        format!("{:.2} Gbps", bits / 1e9).into()
    }
}

fn heading(key: &str, text: String) -> ProcRow {
    ProcRow { kind: 0, pid: -1, key: key.into(), name: text.into(), ..Default::default() }
}

/// While the list is held still: the new rows in the order the old ones had, rows of processes
/// that ended kept in their place (dimmed, marked Ended), and rows that are new added at the end.
pub fn hold_order(old: &[ProcRow], new: Vec<ProcRow>) -> Vec<ProcRow> {
    let mut by_key: HashMap<SharedString, ProcRow> = new.iter().map(|r| (r.key.clone(), r.clone())).collect();
    let mut out: Vec<ProcRow> = old
        .iter()
        .map(|o| {
            by_key.remove(&o.key).unwrap_or_else(|| ProcRow {
                gone: o.kind != 0,
                status: if o.kind != 0 { "Ended".into() } else { o.status.clone() },
                cpu: 0.0,
                cpu_text: SharedString::new(),
                disk: 0.0,
                disk_text: SharedString::new(),
                net: 0.0,
                net_text: SharedString::new(),
                gpu: 0.0,
                gpu_text: SharedString::new(),
                engine: SharedString::new(),
                ..o.clone()
            })
        })
        .collect();
    out.extend(new.into_iter().filter(|r| by_key.contains_key(&r.key)));
    out
}

fn row_for(p: &ProcInfo, icon: Option<Image>, name: String, gpu: Option<(f32, String)>) -> ProcRow {
    let (g, engine) = gpu.unwrap_or((0.0, String::new()));
    ProcRow {
        kind: 1,
        key: SharedString::new(),
        pid: p.pid as i32,
        initial: p.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default().into(),
        tint: hue_color(&p.name),
        has_icon: icon.is_some(),
        icon: icon.unwrap_or_default(),
        name: name.into(),
        count: 1,
        expanded: false,
        status: if p.status == ProcStatus::Suspended { "Suspended".into() } else { SharedString::new() },
        pid_text: p.pid.to_string().into(),
        cpu: heat_rows(p.cpu, 25.0),
        cpu_text: pct(p.cpu),
        mem: heat_rows(p.mem as f32, 2.0 * GIB as f32),
        mem_text: mem_text(p.mem).into(),
        disk: heat_rows(p.disk as f32, 10.0 * MIB as f32),
        disk_text: disk(p.disk),
        net: heat_rows(p.net as f32, NET_SCALE),
        net_text: net_text(p.net),
        gpu: g / 100.0,
        gpu_text: gpu_pct(g),
        engine: if g >= 0.5 { engine.into() } else { SharedString::new() },
        suspended: p.status == ProcStatus::Suspended,
        threads_text: if p.threads > 0 { p.threads.to_string().into() } else { SharedString::new() },
        uptime_text: running_for(p.start_time).into(),
        path: p.exe.clone().into(),
        gone: false,
        depth: 0,
    }
}

/// How long a process has been running, compactly ("3 d 4 h", "2 h 13 min", "12 min").
fn running_for(start: u64) -> String {
    if start == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let s = now.saturating_sub(start);
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    if d > 0 { format!("{d} d {h} h") } else if h > 0 { format!("{h} h {m} min") } else if m > 0 { format!("{m} min") } else { "just now".into() }
}

/// Every process started by `root`, directly or further down, and `root` itself; children first.
pub fn tree(st: &State, root: u32) -> Vec<u32> {
    let start: HashMap<u32, u64> = st.procs.iter().map(|p| (p.pid, p.start_time)).collect();
    let mut out = Vec::new();
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        out.push(pid);
        let born = start.get(&pid).copied().unwrap_or(0);
        // a child must start after its parent; otherwise the parent id was reused
        stack.extend(st.procs.iter().filter(|c| c.parent == Some(pid) && c.pid != pid && c.start_time >= born).map(|c| c.pid));
    }
    out.reverse();
    out
}

/// Ends each process; returns how many ended and the first error.
pub fn end_all(pids: &[u32]) -> (usize, Option<String>) {
    let mut n = 0;
    let mut err = None;
    for &pid in pids {
        match proc_action(pid, ProcAction::End) {
            Ok(()) => n += 1,
            Err(e) => {
                err.get_or_insert(e);
            }
        }
    }
    (n, err)
}

pub fn search(name: &str) -> Result<(), String> {
    appinfo::open_url(&appinfo::search_url(&format!("{name} process")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: &str, cpu: f32) -> ProcRow {
        ProcRow { kind: 1, key: key.into(), cpu, cpu_text: format!("{cpu}%").into(), ..Default::default() }
    }

    #[test]
    fn held_rows_keep_their_places() {
        let old = vec![heading("h:apps", "Apps (3)".into()), row("a:x", 1.0), row("a:y", 2.0), row("a:z", 3.0)];
        // y ended, x and z changed and swapped, w is new
        let new = vec![heading("h:apps", "Apps (3)".into()), row("a:z", 9.0), row("a:x", 8.0), row("a:w", 7.0)];
        let out = hold_order(&old, new);
        let keys: Vec<&str> = out.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["h:apps", "a:x", "a:y", "a:z", "a:w"]);
        assert_eq!(out[1].cpu, 8.0);
        assert!(out[2].gone && out[2].status == "Ended" && out[2].cpu == 0.0);
        assert!(!out[1].gone && !out[4].gone);
    }
}
