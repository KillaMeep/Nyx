//! Time-series chart drawn with tiny-skia into an image Slint shows.
//!
//! Smoothness rules (same as the design mocks):
//! 1. Points sit at the time they were sampled and the view scrolls with the frame clock, so uneven
//!    sampling never shows as a stutter.
//! 2. The view runs 2.25 sample periods behind live. The end of each line is interpolated between two
//!    real samples, and the curve segment under it is already final when the next sample lands.
//! 3. Curves are monotone cubic (they never overshoot a sample), and automatic axes ease to new ranges.

use nyx_core::Series;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

#[derive(Clone, Copy)]
pub enum Bound {
    Fixed(f32),
    /// Eased automatic bound. For a maximum, `floor` is the smallest allowed top; for a minimum,
    /// `floor` is extra headroom below the data.
    Auto { floor: f32 },
    /// Like Auto, but the top fits every line in the chart, so lines that share an axis share a scale.
    AutoAll { floor: f32 },
    /// Use whatever the first line of the chart resolved to.
    First,
}

pub struct Line<'a> {
    pub s: &'a Series,
    pub color: [u8; 4],
    pub fill: Option<[u8; 4]>,
    pub width: f32,
    pub lo: Bound,
    pub hi: Bound,
    pub dot: bool,
}

pub struct Opts {
    /// Seconds of history across the full width.
    pub window: f64,
    /// Seconds the view runs behind live; 2.25 sample periods.
    pub delay: f64,
    pub grid: &'static [f32],
    /// Time constant in seconds of the exponential smoothing applied before drawing; 0 draws raw samples.
    pub smooth: f32,
    pub bare: bool,
    pub top: f32,
}

#[derive(Default)]
pub struct Chart {
    pixmap: Option<Pixmap>,
    bounds: Vec<(Option<f32>, Option<f32>)>,
    last: f64,
    /// when the image was last drawn, and with which hover position
    drawn_at: f64,
    drawn_hover: Option<f64>,
    /// Display unit for automatic scales, in raw units (1 MiB for MB/s, 0.125 for bits). Automatic
    /// scales round up to 1, 2, 2.5 or 5 times a power of ten of this unit, so the axis labels read cleanly.
    pub unit: f32,
    /// The value at the top of the graph the scale is heading to, for the axis labels.
    pub scale: f32,
}

/// The smallest of 1, 2, 2.5, 5 and 10 times a power of ten at or above x.
fn nice_ceil(x: f32) -> f32 {
    if !(x > 0.0) {
        return 1.0;
    }
    let p = 10f32.powf(x.log10().floor());
    let m = x / p;
    let n = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().find(|&k| k >= m * 0.9999).unwrap_or(10.0);
    n * p
}

/// Whether a chart px_wide physical pixels wide showing window seconds has scrolled at least one
/// physical pixel since it was drawn. Redrawing more often than that changes nothing visible.
fn moved(drawn_at: f64, now: f64, px_wide: f32, window: f64) -> bool {
    (now - drawn_at) * px_wide as f64 / window >= STEP.with(|s| s.get()) as f64
}

/// Default smoothing. Raw quarter-second CPU samples swing by tens of percent, which reads as jitter;
/// about half a second of smoothing gives the calm line Task Manager's one-second averages give,
/// without its lag.
pub const SMOOTH: f32 = 0.45;

/// Exponential moving average by time, so uneven sample spacing weighs correctly. Every value depends
/// only on earlier samples, so the drawn line never changes once it is on screen.
fn smoothed(s: &Series, tau: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(s.len());
    let mut acc: Option<f32> = None;
    let mut prev_t = 0.0;
    for (&t, &v) in s.t.iter().zip(&s.v) {
        let next = match acc {
            None => v,
            Some(a) => {
                let k = 1.0 - (-((t - prev_t) as f32) / tau).exp();
                a + (v - a) * k
            }
        };
        acc = Some(next);
        prev_t = t;
        out.push(next);
    }
    out
}

thread_local! {
    static STEP: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

/// Physical pixels a graph must scroll before it is drawn again: 0 for Smooth (every frame, scrolling by
/// fractions of a pixel), 2 for Light.
pub fn set_step(px: f32) {
    STEP.with(|s| s.set(px));
}

/// Light graph motion: half the frames and whole-pixel steps.
pub fn light() -> bool {
    STEP.with(|s| s.get()) >= 1.0
}

fn tangents(v: &[f32]) -> Vec<f32> {
    let n = v.len();
    let mut m = vec![0.0; n];
    if n < 2 {
        return m;
    }
    let d: Vec<f32> = (0..n - 1).map(|k| v[k + 1] - v[k]).collect();
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for k in 1..n - 1 {
        m[k] = if d[k - 1] * d[k] <= 0.0 { 0.0 } else { (d[k - 1] + d[k]) / 2.0 };
    }
    for k in 0..n - 1 {
        if d[k] == 0.0 {
            m[k] = 0.0;
            m[k + 1] = 0.0;
            continue;
        }
        let (a, b) = (m[k] / d[k], m[k + 1] / d[k]);
        let s = a * a + b * b;
        if s > 9.0 {
            let t = 3.0 / s.sqrt();
            m[k] = t * a * d[k];
            m[k + 1] = t * b * d[k];
        }
    }
    m
}

fn herm(v0: f32, v1: f32, m0: f32, m1: f32, u: f32) -> f32 {
    let (u2, u3) = (u * u, u * u * u);
    (2.0 * u3 - 3.0 * u2 + 1.0) * v0 + (u3 - 2.0 * u2 + u) * m0 + (-2.0 * u3 + 3.0 * u2) * v1 + (u3 - u2) * m1
}

/// Fractional sample index of time `t` (clamped to the series).
fn frac_index(s: &Series, t: f64) -> f64 {
    let n = s.len();
    if n == 0 || t <= s.t[0] {
        return 0.0;
    }
    let i = s.t.partition_point(|&x| x <= t);
    if i >= n {
        return (n - 1) as f64;
    }
    let (t0, t1) = (s.t[i - 1], s.t[i]);
    (i - 1) as f64 + (t - t0) / (t1 - t0).max(1e-6)
}

fn paint(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(c[0], c[1], c[2], c[3]));
    p.anti_alias = true;
    p
}

impl Chart {
    /// Renders at physical size `w`×`h` and returns the image, or `None` while the size is unknown.
    pub fn render(&mut self, w: u32, h: u32, dpr: f32, now: f64, o: &Opts, lines: &[Line], hover_age: Option<f64>) -> Option<Image> {
        if w < 2 || h < 2 {
            return None;
        }
        let resized = self.pixmap.as_ref().is_none_or(|p| p.width() != w || p.height() != h);
        if !resized && hover_age == self.drawn_hover && !moved(self.drawn_at, now, w as f32, o.window) {
            return None;
        }
        self.drawn_at = now;
        self.drawn_hover = hover_age;
        if resized {
            self.pixmap = Pixmap::new(w, h);
        }
        let mut px = self.pixmap.take()?;
        px.fill(Color::TRANSPARENT);
        self.draw(&mut px, dpr, now, o, lines, hover_age);
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(px.data(), w, h);
        self.pixmap = Some(px);
        Some(Image::from_rgba8_premultiplied(buf))
    }

    /// Draws the chart onto px, which must already be cleared.
    fn draw(&mut self, px: &mut Pixmap, dpr: f32, now: f64, o: &Opts, lines: &[Line], hover_age: Option<f64>) {
        let dt = if self.last == 0.0 { 0.0 } else { (now - self.last).clamp(0.0, 0.5) };
        self.last = now;
        self.bounds.resize(lines.len(), (None, None));
        let ease = 1.0 - (-(dt as f32) / 0.22).exp();
        let (wf, hf) = (px.width() as f32, px.height() as f32);
        let top = o.top * dpr;
        let ih = hf - top - 1.0;
        if !o.bare {
            let g = paint(crate::themes::grid(15));
            for f in o.grid {
                let y = (top + ih * (1.0 - f)).round();
                if let Some(r) = Rect::from_xywh(0.0, y, wf, dpr.max(1.0)) {
                    px.fill_rect(r, &g, Transform::identity(), None);
                }
            }
            if let Some(r) = Rect::from_xywh(0.0, (top + ih).round(), wf, dpr.max(1.0)) {
                px.fill_rect(r, &paint(crate::themes::grid(26)), Transform::identity(), None);
            }
        }

        let r = now - o.delay;
        // leave room on the right so the live dot sits centered on the end of its line
        let inset = if lines.iter().any(|l| l.dot) { 4.0 * dpr } else { 0.0 };
        let span_x = (wf - inset) as f64;
        let x_of = |t: f64| -> f32 { (span_x - (r - t) / o.window * span_x) as f32 };

        // the largest value of any line inside the window, for AutoAll
        let all_max = lines
            .iter()
            .flat_map(|l| {
                let from = l.s.t.partition_point(|&t| t < r - o.window - 2.0);
                l.s.v.iter().skip(from).copied()
            })
            .fold(0.0f32, f32::max);
        let mut first: Option<(f32, f32)> = None;
        for (li, l) in lines.iter().enumerate() {
            let s = l.s;
            let n = s.len();
            if n < 2 {
                continue;
            }
            let vals: Vec<f32> = if o.smooth > 0.0 { smoothed(s, o.smooth) } else { s.v.iter().copied().collect() };
            let m = tangents(&vals);
            let jr = frac_index(s, r);
            let jl = frac_index(s, r - o.window);
            let j0 = (jl.floor() as usize).saturating_sub(1);
            let jend = (jr.floor() as usize).min(n - 1);

            // bounds, eased when automatic
            let (mut vmin, mut vmax) = (f32::INFINITY, f32::NEG_INFINITY);
            for &v in &vals[j0..=(jend + 1).min(n - 1)] {
                vmin = vmin.min(v);
                vmax = vmax.max(v);
            }
            let ease_to = |cur: &mut Option<f32>, target: f32| -> f32 {
                let next = match *cur {
                    Some(c) if c.is_finite() => c + (target - c) * ease,
                    _ => target,
                };
                *cur = Some(next);
                next
            };
            let unit = if self.unit > 0.0 { self.unit } else { 1.0 };
            let nice = |x: f32| nice_ceil(x / unit) * unit;
            let target = match l.hi {
                Bound::Fixed(v) => v,
                Bound::Auto { floor } => nice((vmax * 1.1).max(floor)),
                Bound::AutoAll { floor } => nice((all_max * 1.1).max(floor)),
                Bound::First => self.scale,
            };
            if li == 0 {
                self.scale = target;
            }
            let b = &mut self.bounds[li];
            let hi = match l.hi {
                Bound::Fixed(v) => v,
                Bound::Auto { .. } | Bound::AutoAll { .. } => ease_to(&mut b.1, target),
                Bound::First => first.map(|f| f.1).unwrap_or(vmax.max(1e-6)),
            };
            let lo = match l.lo {
                Bound::Fixed(v) => v,
                Bound::Auto { floor } | Bound::AutoAll { floor } => ease_to(&mut b.0, (vmin - (vmax - vmin) * 0.25 - floor).max(0.0)),
                Bound::First => first.map(|f| f.0).unwrap_or(0.0),
            };
            if first.is_none() {
                first = Some((lo, hi));
            }
            let span = (hi - lo).max(1e-6);
            let y_of = |v: f32| top + ih * (1.0 - ((v - lo) / span).clamp(0.0, 1.0));

            // sample the curve into a polyline roughly every 2 physical px, ending exactly at `r`
            let mut pts: Vec<(f32, f32)> = Vec::with_capacity(512);
            let mut j = j0;
            while j <= jend {
                let (t0, v0) = (s.t[j], vals[j]);
                pts.push((x_of(t0), y_of(v0)));
                if j + 1 >= n {
                    break;
                }
                let t1 = s.t[j + 1];
                let u_end = if j == jend { (jr - j as f64) as f32 } else { 1.0 };
                if u_end <= 0.0 {
                    break;
                }
                let steps = (((x_of(t1) - x_of(t0)) / 2.0).ceil() as usize).max(2);
                for q in 1..=steps {
                    let u = q as f32 / steps as f32 * u_end;
                    pts.push((x_of(t0 + (t1 - t0) * u as f64), y_of(herm(v0, vals[j + 1], m[j], m[j + 1], u))));
                }
                if j == jend {
                    break;
                }
                j += 1;
            }
            if pts.len() < 2 {
                continue;
            }
            let mut pb = PathBuilder::new();
            pb.move_to(pts[0].0, pts[0].1);
            for &(x, y) in &pts[1..] {
                pb.line_to(x, y);
            }
            let line_path = pb.clone().finish();
            if let Some(fill) = l.fill {
                pb.line_to(pts[pts.len() - 1].0, top + ih);
                pb.line_to(pts[0].0, top + ih);
                pb.close();
                if let Some(p) = pb.finish() {
                    px.fill_path(&p, &paint(fill), FillRule::Winding, Transform::identity(), None);
                }
            }
            if let Some(p) = line_path {
                let stroke = Stroke { width: l.width * dpr, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
                px.stroke_path(&p, &paint(l.color), &stroke, Transform::identity(), None);
            }
            let (ex, ey) = pts[pts.len() - 1];
            if l.dot && hover_age.is_none() {
                if let Some(c) = PathBuilder::from_circle(ex, ey, 3.0 * dpr) {
                    px.fill_path(&c, &paint(l.color), FillRule::Winding, Transform::identity(), None);
                }
            }
            if let Some(age) = hover_age {
                let f = frac_index(s, r - age);
                let i = (f.floor() as usize).min(n - 2);
                let v = herm(vals[i], vals[i + 1], m[i], m[i + 1], (f - i as f64).clamp(0.0, 1.0) as f32);
                let hx = x_of(r - age);
                if let Some(c) = PathBuilder::from_circle(hx, y_of(v), 3.5 * dpr) {
                    px.fill_path(&c, &paint([21, 24, 32, 255]), FillRule::Winding, Transform::identity(), None);
                    let st = Stroke { width: 2.0 * dpr, ..Default::default() };
                    px.stroke_path(&c, &paint(l.color), &st, Transform::identity(), None);
                }
            }
        }

        if let Some(age) = hover_age {
            let hx = x_of(r - age).round();
            if let Some(rc) = Rect::from_xywh(hx, top, dpr.max(1.0), ih) {
                px.fill_rect(rc, &paint([255, 255, 255, 90]), Transform::identity(), None);
            }
        }

    }
}
