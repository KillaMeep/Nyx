//! The seven themes. Each one sets every color and shape token the UI and the graphs use.

use std::cell::Cell;

use slint::{Color, ComponentHandle};

use crate::{AppWindow, Theme, ThemeCard};

pub struct Palette {
    pub name: &'static str,
    pub light: bool,
    pub bg: u32,
    pub card: u32,
    pub card2: u32,
    pub raised: u32,
    /// Lines and borders: RGB plus alpha for stroke, stroke2 and hover.
    pub line: u32,
    pub line_a: [u8; 3],
    pub t1: u32,
    pub t2: u32,
    pub t3: u32,
    pub accent: u32,
    pub ink: u32,
    pub cached: u32,
    pub violet: u32,
    pub warn: u32,
    pub danger: u32,
    pub cpu: [u8; 3],
    pub mem: [u8; 3],
    pub gpu: [u8; 3],
    pub disk: [u8; 3],
    pub net: [u8; 3],
    pub disk2: [u8; 3],
    pub net2: [u8; 3],
    pub r_card: f32,
    pub r_ctl: f32,
    /// How much of the window shows through when the window is translucent.
    pub glass: f32,
}

pub const fn rgb(c: u32) -> [u8; 3] {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

pub const THEMES: [Palette; 7] = [
    Palette {
        name: "Graphite",
        light: false,
        bg: 0x0a0a0b, card: 0x111113, card2: 0x161618, raised: 0x1e1e21,
        line: 0xffffff, line_a: [0x12, 0x22, 0x0a],
        t1: 0xededee, t2: 0xa9a9ae, t3: 0x76767d,
        accent: 0xe8e8ea, ink: 0x0a0a0b, cached: 0x8a8f9c, violet: 0xb6a6e8, warn: 0xe8c56a, danger: 0xf0857a,
        cpu: rgb(0x7fd4a8), mem: rgb(0xc3a2f5), gpu: rgb(0x7fb4f0), disk: rgb(0xe9b26e), net: rgb(0xd9cf7a), disk2: rgb(0xe8828f), net2: rgb(0x7fc9dc),
        r_card: 6.0, r_ctl: 5.0, glass: 0.6,
    },
    Palette {
        name: "Slate",
        light: false,
        bg: 0x1c1d21, card: 0x25272c, card2: 0x2b2d33, raised: 0x33363d,
        line: 0xffffff, line_a: [0x10, 0x1e, 0x0b],
        t1: 0xf1f2f4, t2: 0xbcc0c7, t3: 0x8b9099,
        accent: 0x6cb6ff, ink: 0x06213d, cached: 0x7f93b5, violet: 0xb9a3ff, warn: 0xf0cf6e, danger: 0xff8f8f,
        cpu: rgb(0x6cd4a8), mem: rgb(0xd48cf0), gpu: rgb(0x6cb6ff), disk: rgb(0xf5b26b), net: rgb(0xe8d877), disk2: rgb(0xff8597), net2: rgb(0x6fd0e8),
        r_card: 8.0, r_ctl: 6.0, glass: 0.6,
    },
    Palette {
        name: "Eclipse",
        light: false,
        bg: 0x0c0b13, card: 0x13121d, card2: 0x1a1828, raised: 0x23203a,
        line: 0xd8d0ff, line_a: [0x12, 0x22, 0x0e],
        t1: 0xeeecf6, t2: 0xb6b2c9, t3: 0x7f7a96,
        accent: 0xb39dff, ink: 0x170c3a, cached: 0x7d86b8, violet: 0xc9b8ff, warn: 0xf0cf6e, danger: 0xff8f9a,
        cpu: rgb(0x7fd6c2), mem: rgb(0xe59ad8), gpu: rgb(0xb39dff), disk: rgb(0xf3b27a), net: rgb(0xe7d98a), disk2: rgb(0xff8fa3), net2: rgb(0x7fc8f0),
        r_card: 9.0, r_ctl: 6.0, glass: 0.55,
    },
    Palette {
        name: "Copper",
        light: false,
        bg: 0x151312, card: 0x1d1a18, card2: 0x24201d, raised: 0x2e2925,
        line: 0xffe0cc, line_a: [0x12, 0x22, 0x0e],
        t1: 0xf4efeb, t2: 0xc4b8ae, t3: 0x8f8379,
        accent: 0xe38b5c, ink: 0x2e1205, cached: 0x948a82, violet: 0xd4a0e6, warn: 0xe8c36a, danger: 0xf07a6e,
        cpu: rgb(0x8fd1a8), mem: rgb(0xd4a0e6), gpu: rgb(0x89b8f0), disk: rgb(0xe38b5c), net: rgb(0xe3cf7a), disk2: rgb(0xf08a8a), net2: rgb(0x7fcad0),
        r_card: 7.0, r_ctl: 5.0, glass: 0.6,
    },
    Palette {
        name: "Crimson",
        light: false,
        bg: 0x120c0d, card: 0x1a1213, card2: 0x22181a, raised: 0x2c1f21,
        line: 0xffd6d9, line_a: [0x12, 0x22, 0x0e],
        t1: 0xf7eeee, t2: 0xc9b5b6, t3: 0x947f81,
        accent: 0xff4f5e, ink: 0xffffff, cached: 0x9a8a9c, violet: 0xd39af0, warn: 0xf0c96a, danger: 0xff8a70,
        cpu: rgb(0x78d6b0), mem: rgb(0xd39af0), gpu: rgb(0x86b6ff), disk: rgb(0xff4f5e), net: rgb(0xefd27a), disk2: rgb(0xffa36b), net2: rgb(0x7fcde0),
        r_card: 6.0, r_ctl: 4.0, glass: 0.6,
    },
    Palette {
        name: "Olive",
        light: false,
        bg: 0x14140f, card: 0x1c1c15, card2: 0x23231b, raised: 0x2d2d23,
        line: 0xf0ecc8, line_a: [0x12, 0x22, 0x0e],
        t1: 0xf1f0e6, t2: 0xc3c1ad, t3: 0x8d8b76,
        accent: 0xd6c25a, ink: 0x262105, cached: 0x8f9480, violet: 0xd2a3d8, warn: 0xe8b860, danger: 0xf08070,
        cpu: rgb(0x9cd08a), mem: rgb(0xd2a3d8), gpu: rgb(0x8fb6e6), disk: rgb(0xe8a868), net: rgb(0xd6c25a), disk2: rgb(0xef8a80), net2: rgb(0x8fd0c4),
        r_card: 6.0, r_ctl: 4.0, glass: 0.6,
    },
    Palette {
        name: "Sand",
        light: true,
        bg: 0xf3f0ea, card: 0xfbfaf7, card2: 0xece8e0, raised: 0xe3ded4,
        line: 0x2b2518, line_a: [0x1c, 0x30, 0x0e],
        t1: 0x1d1b18, t2: 0x55514a, t3: 0x77726a,
        accent: 0x2f6fdc, ink: 0xffffff, cached: 0x5a74a8, violet: 0x7a4fc7, warn: 0x9a6700, danger: 0xc0392b,
        cpu: rgb(0x1f9d70), mem: rgb(0xa14fc7), gpu: rgb(0x2f63d6), disk: rgb(0xd2741c), net: rgb(0xa88a0c), disk2: rgb(0xd1345b), net2: rgb(0x0e84a6),
        r_card: 8.0, r_ctl: 6.0, glass: 0.7,
    },
];

thread_local! {
    static CUR: Cell<usize> = const { Cell::new(0) };
}

/// The theme index for a saved name. Older settings saved the position in the old order, where 0
/// was simply the default, so a 0 maps to today's default.
pub fn by_name(v: &str) -> usize {
    if let Some(i) = THEMES.iter().position(|p| p.name.eq_ignore_ascii_case(v)) {
        return i;
    }
    // themes that were replaced, by name, then by their position in the oldest order
    let renamed = match v.to_ascii_lowercase().as_str() {
        "nyx" => Some("Eclipse"),
        "ember" => Some("Copper"),
        "paper" => Some("Sand"),
        _ => None,
    };
    const OLD: [&str; 6] = ["Graphite", "Graphite", "Copper", "Slate", "Sand", "Graphite"];
    let old = renamed.or_else(|| v.parse::<usize>().ok().and_then(|n| OLD.get(n).copied())).unwrap_or("Graphite");
    THEMES.iter().position(|p| p.name == old).unwrap_or(0)
}

/// The theme in use.
pub fn pal() -> &'static Palette {
    &THEMES[CUR.with(|c| c.get())]
}

fn col(c: u32) -> Color {
    Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn col3(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn line(c: u32, a: u8) -> Color {
    Color::from_argb_u8(a, (c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Grid lines in the graphs, in the theme's line color.
pub fn grid(a: u8) -> [u8; 4] {
    let c = rgb(pal().line);
    // light themes need a little more to read
    [c[0], c[1], c[2], if pal().light { a.saturating_mul(2) } else { a }]
}

pub fn apply(ui: &AppWindow, i: usize) {
    let i = i.min(THEMES.len() - 1);
    CUR.with(|c| c.set(i));
    let p = &THEMES[i];
    let t = ui.global::<Theme>();
    t.set_light(p.light);
    t.set_bg(col(p.bg));
    t.set_card(col(p.card));
    t.set_card2(col(p.card2));
    t.set_raised(col(p.raised));
    t.set_stroke(line(p.line, p.line_a[0]));
    t.set_stroke2(line(p.line, p.line_a[1]));
    t.set_hover(line(p.line, p.line_a[2]));
    t.set_t1(col(p.t1));
    t.set_t2(col(p.t2));
    t.set_t3(col(p.t3));
    t.set_accent(col(p.accent));
    t.set_accent_ink(col(p.ink));
    t.set_cached(col(p.cached));
    t.set_violet(col(p.violet));
    t.set_warn(col(p.warn));
    t.set_danger(col(p.danger));
    t.set_c_cpu(col3(p.cpu));
    t.set_c_mem(col3(p.mem));
    t.set_c_gpu(col3(p.gpu));
    t.set_c_disk(col3(p.disk));
    t.set_c_net(col3(p.net));
    t.set_c_disk2(col3(p.disk2));
    t.set_c_net2(col3(p.net2));
    t.set_r_card(p.r_card);
    t.set_r_ctl(p.r_ctl);
    t.set_glass_alpha(p.glass);
}

/// What the theme picker shows for each theme.
pub fn cards() -> Vec<ThemeCard> {
    THEMES
        .iter()
        .map(|p| ThemeCard {
            name: p.name.into(),
            bg: col(p.bg),
            card: col(p.card),
            stroke: line(p.line, p.line_a[1]),
            text: col(p.t1),
            muted: col(p.t3),
            accent: col(p.accent),
            c1: col3(p.cpu),
            c2: col3(p.mem),
            c3: col3(p.gpu),
            c4: col3(p.disk),
            c5: col3(p.net),
            radius: p.r_card.min(10.0),
        })
        .collect()
}
