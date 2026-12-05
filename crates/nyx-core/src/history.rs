use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Instant;

/// Seconds since the process started. Samples and frames share this clock, so charts can place
/// points by the time they were taken instead of by their index.
pub fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// A fixed-length ring of timestamped values.
#[derive(Clone, Debug)]
pub struct Series {
    pub t: VecDeque<f64>,
    pub v: VecDeque<f32>,
    cap: usize,
}

impl Series {
    pub fn new(cap: usize) -> Self {
        Self { t: VecDeque::with_capacity(cap + 1), v: VecDeque::with_capacity(cap + 1), cap }
    }

    pub fn push(&mut self, t: f64, v: f32) {
        self.t.push_back(t);
        self.v.push_back(v);
        if self.t.len() > self.cap {
            self.t.pop_front();
            self.v.pop_front();
        }
    }

    pub fn len(&self) -> usize {
        self.v.len()
    }

    pub fn is_empty(&self) -> bool {
        self.v.is_empty()
    }

    pub fn last(&self) -> f32 {
        self.v.back().copied().unwrap_or(0.0)
    }

    /// The value the graphs draw at time `t`: the samples eased the same way the graphs ease them
    /// (a time-weighted moving average over about half a second), so a figure beside a graph reads
    /// what the line shows instead of the raw sample, which swings far more.
    pub fn at(&self, t: f64) -> f32 {
        const TAU: f32 = 0.45;
        let n = self.len();
        if n < 2 {
            return self.raw_at(t);
        }
        // three time constants back is enough for the average to forget where it started
        let from = self.t.partition_point(|&x| x < t - 3.0).saturating_sub(1);
        let mut acc = self.v[from];
        let mut prev = (self.t[from], acc);
        for i in from + 1..n {
            let (ti, vi) = (self.t[i], self.v[i]);
            let k = 1.0 - (-((ti - prev.0) as f32) / TAU).exp();
            acc += (vi - acc) * k;
            if ti >= t {
                let u = ((t - prev.0) / (ti - prev.0).max(1e-6)).clamp(0.0, 1.0) as f32;
                return prev.1 + (acc - prev.1) * u;
            }
            prev = (ti, acc);
        }
        acc
    }

    /// Linear value at time `t` between the raw samples, clamped to the first and last samples.
    pub fn raw_at(&self, t: f64) -> f32 {
        let n = self.len();
        if n == 0 {
            return 0.0;
        }
        if t <= self.t[0] {
            return self.v[0];
        }
        let i = self.t.partition_point(|&x| x <= t);
        if i >= n {
            return self.v[n - 1];
        }
        let (t0, t1) = (self.t[i - 1], self.t[i]);
        let u = ((t - t0) / (t1 - t0).max(1e-6)) as f32;
        self.v[i - 1] + (self.v[i] - self.v[i - 1]) * u
    }
}
