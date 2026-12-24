//! The numbers and the speed curve of a transfer, ported from rynas's transfers.js: the
//! figures the window shows (`stats`), the percentage as text, and the curve the chart draws
//! from the cumulative samples (`speed_curve`, the monotone cubic's tangents, the round scale).
//!
//! A sample is `[t, bytes_done, files_done, verify_bytes, bytes_free]`: `t` in ms since the
//! job started (pauses included: nothing is sampled while paused, so a pause is a hole).

use crate::i18n::{self, trf};
use crate::jobs::{Op, Progress, Status};

pub type Sample = [u64; 5];

/// Everything the views show, worked out once per frame (rynas's `stats(job)`).
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub pct: f64,
    /// bytes (or items) per second over the last 2.5 s, 0 unless running
    pub now: f64,
    pub avg: f64,
    pub peak: f64,
    /// ms left, only while running and not counting
    pub eta: Option<f64>,
    /// active ms (pauses and questions left out)
    pub elapsed: f64,
    pub by_bytes: bool,
    pub verify: bool,
    pub verified: f64,
    pub total_work: f64,
    pub done_work: f64,
}

/// Running in rynas's sense: neither paused, nor waiting for an answer or its turn, nor over.
pub fn running(p: &Progress) -> bool {
    !p.paused && matches!(p.status, Status::Scanning | Status::Running | Status::Verifying)
}

/// How long (ms) no sample has come: a job takes one with each block it moves.
pub fn still_ms(p: &Progress) -> f64 {
    match (p.started, p.samples.last()) {
        (Some(start), Some(last)) => (start.elapsed().as_secs_f64() * 1000.0 - last[0] as f64).max(0.0),
        _ => 0.0,
    }
}

/// Past this a speed is not shown any more (a slow disk may take a few seconds for a block).
const STILL: f64 = 5000.0;

/// The work a sample counts: bytes moved plus bytes verified (never the bytes done without
/// moving data), or items.
pub fn work_of(by_bytes: bool) -> fn(&Sample) -> f64 {
    if by_bytes { |x| x[1].saturating_sub(x[4]) as f64 + x[3] as f64 } else { |x| x[2] as f64 }
}

/// Where a sample is on the progress axis: all that is done, free bytes included.
pub fn done_of(by_bytes: bool) -> fn(&Sample) -> f64 {
    if by_bytes { |x| (x[1] + x[3]) as f64 } else { |x| x[2] as f64 }
}

pub fn free_of(by_bytes: bool) -> fn(&Sample) -> f64 {
    if by_bytes { |x| x[4] as f64 } else { |_| 0.0 }
}

pub fn stats(p: &Progress, op: &Op, verify: bool) -> Stats {
    let verify = verify && !matches!(op, Op::Delete | Op::Trash);
    let by_bytes = p.total_bytes > 0 && !matches!(op, Op::Delete | Op::Trash);
    // bytes that no verification will read (skipped, renamed, failed) count as verified
    let verified = if verify { (p.verify_bytes + p.verify_skip) as f64 } else { 0.0 };
    let total_work = if by_bytes { p.total_bytes as f64 * if verify { 2.0 } else { 1.0 } } else { p.total_files as f64 };
    let done_work = if by_bytes { p.done_bytes as f64 + verified } else { p.done_files as f64 };
    let done = p.status == Status::Done;
    let mut pct = if total_work > 0.0 {
        (done_work / total_work).min(1.0)
    } else if done {
        1.0
    } else {
        0.0
    };
    if done {
        pct = 1.0;
    }
    let s = &p.samples;
    let elapsed = p.active_ms();
    let work = work_of(by_bytes);
    // over the last `ms`, never across a pause (a gap in the samples)
    let window_speed = |ms: f64| -> f64 {
        if s.len() < 2 {
            return 0.0;
        }
        let last = &s[s.len() - 1];
        let mut k = s.len() - 2;
        while k > 0 && ((last[0] - s[k][0]) as f64) < ms && s[k][0] - s[k - 1][0] < 2500 {
            k -= 1;
        }
        let dt = (last[0] - s[k][0]) as f64 / 1000.0;
        if dt > 0.0 { ((work(last) - work(&s[k])) / dt).max(0.0) } else { 0.0 }
    };
    // with nothing coming the last speed is no longer true, nor the time left worked out of it
    let run = running(p) && still_ms(p) < STILL;
    let now = if run { window_speed(2500.0) } else { 0.0 };
    let smooth = window_speed(10000.0);
    // the average leaves the free bytes out too; the percentage and the time left keep them
    let free = if by_bytes { p.free_bytes as f64 } else { 0.0 };
    let avg = if elapsed > 500.0 { (done_work - free).max(0.0) / elapsed * 1000.0 } else { 0.0 };
    // over about a second, however close together the samples are
    let mut peak: f64 = 0.0;
    let mut j = 0;
    for i in 1..s.len() {
        while j + 1 < i && s[i][0] - s[j + 1][0] >= 1000 {
            j += 1;
        }
        let dt = (s[i][0] - s[j][0]) as f64 / 1000.0;
        if dt >= 0.5 {
            peak = peak.max((work(&s[i]) - work(&s[j])) / dt);
        }
    }
    let rate = if smooth != 0.0 { smooth } else { avg };
    let remaining = (total_work - done_work).max(0.0);
    let eta = (run && rate > 0.0 && p.status != Status::Scanning).then_some(remaining / rate * 1000.0);
    Stats { pct, now, avg, peak, eta, elapsed, by_bytes, verify, verified, total_work, done_work }
}

/// A number with `max` decimals at most (none forced), in the interface's language.
pub fn num(v: f64, max: usize) -> String {
    let mut s = format!("{v:.max$}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if i18n::current() == i18n::Lang::It { s.replace('.', ",") } else { s }
}

/// The percentage on screen: never reaches 100 early nor goes back; one decimal below 10;
/// 100 only once finished.
pub fn pct_text(pct: f64, done: bool) -> String {
    if done && pct >= 1.0 {
        return "100".into();
    }
    let n = (pct * 100.0).min(99.9);
    let one = n > 0.0 && n < 10.0;
    let v = if one { (n * 10.0).floor() / 10.0 } else { n.floor() };
    let s = format!("{v:.prec$}", prec = if one { 1 } else { 0 });
    if i18n::current() == i18n::Lang::It { s.replace('.', ",") } else { s }
}

/// A count per second (items): two decimals below 1, one below 10, whole above.
pub fn per_second(n: f64) -> String {
    num(
        n,
        if n < 1.0 {
            2
        } else if n < 10.0 {
            1
        } else {
            0
        },
    )
}

/// "1:05", "1:02:03": a moment of the chart.
pub fn fmt_time(ms: f64) -> String {
    let s = (ms / 1000.0).round().max(0.0) as u64;
    let m = s / 60;
    if m >= 60 { format!("{}:{:02}:{:02}", m / 60, m % 60, s % 60) } else { format!("{m}:{:02}", s % 60) }
}

/// "42 s", "5 min 03 s", "2 h 05 min" (rynas's `duration`).
pub fn duration(ms: f64) -> String {
    if !ms.is_finite() {
        return "—".into();
    }
    let mut s = (ms / 1000.0).round().max(0.0) as u64;
    let h = s / 3600;
    s -= h * 3600;
    let m = s / 60;
    s -= m * 60;
    if h > 0 {
        trf("{} h {} min", &[&crate::fsx::human_count(h), &format!("{m:02}")])
    } else if m > 0 {
        trf("{} min {} s", &[&m, &format!("{s:02}")])
    } else {
        trf("{} s", &[&s])
    }
}

/// A speed: "101 MiB/s".
pub fn speed(bps: f64) -> String {
    format!("{}/s", crate::fsx::human(bps.max(0.0) as u64))
}

/// Holes in the samples: a pause (nothing is sampled while paused), not thinned samples
/// (those are just farther apart, evenly). [start, end] in ms.
pub fn pauses(s: &[Sample]) -> Vec<(f64, f64)> {
    let mut out = Vec::new();
    let t = |i: usize| s[i][0] as f64;
    for i in 1..s.len() {
        let dt = t(i) - t(i - 1);
        // the first gap has none before it: the one after it gives the pace
        let before = if i > 1 {
            t(i - 1) - t(i - 2)
        } else if s.len() > 2 {
            t(2) - t(1)
        } else {
            500.0
        };
        // a pause moves nothing: a gap with progress across it is only a thinned stretch
        let still = s[i][1] == s[i - 1][1] && s[i][2] == s[i - 1][2] && s[i][3] == s[i - 1][3];
        if still && dt > 2500.0 && dt > 3.0 * before {
            out.push((t(i - 1), t(i) - before.min(1000.0)));
        }
    }
    out
}

/// The pace of the samples: the median of the last gaps (forced samples sit a few ms apart).
pub fn sample_period(s: &[Sample]) -> f64 {
    let mut gaps: Vec<u64> = (s.len().saturating_sub(9).max(1)..s.len()).map(|i| s[i][0] - s[i - 1][0]).collect();
    gaps.sort_unstable();
    let g = gaps.get(gaps.len() / 2).copied().filter(|&g| g > 0).unwrap_or(250) as f64;
    g.clamp(100.0, 1000.0)
}

/// A point of the curve: its time, where it is on the progress axis (`w`), the free bytes
/// so far, the speed, and whether it is in a verification or a free stretch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub t: f64,
    pub w: f64,
    pub f: f64,
    pub v: f64,
    pub verifying: bool,
    pub free: bool,
}

/// A counter read at any time, interpolated between the samples, flat across a pause.
struct Reader<'a> {
    s: &'a [Sample],
    holes: &'a [(f64, f64)],
    get: fn(&Sample) -> f64,
    k: usize,
}

impl Reader<'_> {
    fn at(&mut self, tm: f64) -> f64 {
        let s = self.s;
        let (t0, t_end) = (s[0][0] as f64, s[s.len() - 1][0] as f64);
        if tm <= t0 {
            return (self.get)(&s[0]);
        }
        if tm >= t_end {
            return (self.get)(&s[s.len() - 1]);
        }
        while self.k > 0 && s[self.k][0] as f64 > tm {
            self.k -= 1;
        }
        while self.k < s.len() - 2 && (s[self.k + 1][0] as f64) < tm {
            self.k += 1;
        }
        let k = self.k;
        let (mut a, b) = (s[k][0] as f64, s[k + 1][0] as f64);
        if let Some(h) = self.holes.iter().find(|h| h.0 == a) {
            if tm <= h.1 {
                return (self.get)(&s[k]);
            }
            a = h.1;
        }
        let f = if b > a { (tm - a) / (b - a) } else { 1.0 };
        (self.get)(&s[k]) + ((self.get)(&s[k + 1]) - (self.get)(&s[k])) * f
    }
}

/// The speed at each sample: the work done in the `win` ms before it, divided by `win`. The
/// cumulative work is read between samples by linear interpolation, flat across a pause;
/// before the first sample it is the first sample's, so the curve rises from 0 over the first
/// window instead of starting with the spike of a first short interval. A sample less than
/// 100 ms after the one before it adds no point, and a new sample leaves the earlier points as
/// they were.
pub fn speed_curve(s: &[Sample], work: fn(&Sample) -> f64, win: f64, done: fn(&Sample) -> f64, free: fn(&Sample) -> f64) -> Vec<Pt> {
    if s.len() < 2 {
        return Vec::new();
    }
    let holes = pauses(s);
    let t_end = s[s.len() - 1][0] as f64;
    let mut at = Reader { s, holes: &holes, get: work, k: 0 };
    let mut at_done = Reader { s, holes: &holes, get: done, k: 0 };
    let mut at_free = Reader { s, holes: &holes, get: free, k: 0 };
    let mut v = 1;
    // verifying: the verify counter grew around this point (tm only grows)
    let mut ver = |tm: f64| {
        while v < s.len() - 1 && (s[v][0] as f64) < tm {
            v += 1;
        }
        s[v][3] > s[v - 1][3]
    };
    let mut times: Vec<f64> = Vec::new();
    for x in s {
        let t = x[0] as f64;
        if times.last().is_none_or(|&l| t - l >= 100.0) {
            times.push(t);
        }
    }
    // a job over within 100 ms still has a start and an end
    if times.len() < 2 && t_end > times[0] {
        times.push(t_end);
    }
    // across a pause there is no sample: the speed reaches zero and stays there until it ends
    for &(a, b) in &holes {
        if a + win < b {
            times.push(a + win);
        }
        times.push(b);
    }
    times.sort_by(f64::total_cmp);
    let mut out: Vec<Pt> = Vec::with_capacity(times.len());
    for i in 0..times.len() {
        if i > 0 && times[i] == times[i - 1] {
            continue;
        }
        let tm = times[i];
        // read in time order: the readers only walk forward and back a step
        let late = at.at(tm);
        let early = at.at(tm - win);
        let speed = ((late - early) / (win / 1000.0)).max(0.0);
        out.push(Pt { t: tm, w: at_done.at(tm), f: at_free.at(tm), v: speed, verifying: ver(tm), free: false });
    }
    // free spans: where at least half of the progress was done without moving data
    for i in 1..out.len() {
        let dw = out[i].w - out[i - 1].w;
        out[i].free = dw > 0.0 && out[i].f - out[i - 1].f >= dw / 2.0;
    }
    out
}

/// Fritsch–Carlson tangents of the monotone cubic through (x, y) points (x increasing).
pub fn monotone_tangents(xy: &[(f32, f32)]) -> Vec<f32> {
    let n = xy.len();
    let mut m = vec![0.0; n];
    if n < 2 {
        return m;
    }
    let d: Vec<f32> = (0..n - 1)
        .map(|k| {
            let hx = xy[k + 1].0 - xy[k].0;
            if hx > 0.0 { (xy[k + 1].1 - xy[k].1) / hx } else { 0.0 }
        })
        .collect();
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for k in 1..n - 1 {
        if d[k - 1] * d[k] <= 0.0 {
            continue;
        }
        let h0 = xy[k].0 - xy[k - 1].0;
        let h1 = xy[k + 1].0 - xy[k].0;
        let w1 = 2.0 * h1 + h0;
        let w2 = h1 + 2.0 * h0;
        m[k] = (w1 + w2) / (w1 / d[k - 1] + w2 / d[k]);
    }
    m
}

/// The height at `u` (0..1) of the cubic piece from (x0, y0) to (x1, y1) with tangents m0, m1
/// (the Bézier the chart draws; x is linear in `u`).
pub fn piece_y(y0: f32, y1: f32, m0: f32, m1: f32, dx: f32, u: f32) -> f32 {
    let (c0, c1, v) = (y0 + m0 * dx / 3.0, y1 - m1 * dx / 3.0, 1.0 - u);
    v * v * v * y0 + 3.0 * v * v * u * c0 + 3.0 * v * u * u * c1 + u * u * u * y1
}

/// A round step: 1, 2, 2.5, 5 or 10 × 10ⁿ.
pub fn nice_step(x: f64) -> f64 {
    if x <= 0.0 {
        return 1.0;
    }
    let e = 10f64.powf(x.log10().floor());
    let f = x / e;
    let k = if f <= 1.0 {
        1.0
    } else if f <= 2.0 {
        2.0
    } else if f <= 2.5 {
        2.5
    } else if f <= 5.0 {
        5.0
    } else {
        10.0
    };
    k * e
}

/// The unit index a size is shown in (B, KiB, MiB… as `fsx::human`).
fn unit_index(bps: f64) -> usize {
    let mut v = bps.max(0.0);
    let mut u = 0;
    if v < 1024.0 {
        return 0;
    }
    v /= 1024.0;
    u += 1;
    while v >= 1024.0 && u < 5 {
        v /= 1024.0;
        u += 1;
    }
    u
}

/// The unit a speed is shown in (1024ⁿ B/s, as the sizes).
pub fn speed_unit(bps: f64) -> f64 {
    1024f64.powi(unit_index(bps) as i32)
}

/// A round scale over `v`: 3–5 ticks of 1, 2, 2.5 or 5 × 10ⁿ in the unit the labels use
/// (bytes per second in 1024ⁿ, items per second as they are). (top, step)
pub fn round_top(v: f64, bytes: bool) -> (f64, f64) {
    let unit = if bytes { speed_unit(v / 3.0) } else { 1.0 };
    let step = nice_step(v / unit / 4.0) * unit;
    (step * (v / step - 1e-9).ceil(), step)
}

/// A tick label: "100 MiB/s", "2.5 GiB/s" (no forced decimal).
pub fn tick_speed(bps: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let v = bps / speed_unit(bps);
    format!("{} {}/s", num(v, 2), UNITS[unit_index(bps)])
}

/// A tick of the items-per-second scale.
pub fn tick_count(n: f64) -> String {
    trf("{}/s", &[&num(n, 2)])
}

/// The window the curve's speeds are taken over: 2 s, wider in √2 steps when a pixel covers
/// more than half a second.
pub fn window(span_ms: f64, w: f64) -> f64 {
    let raw = span_ms / w.max(1.0) * 4.0;
    if raw <= 2000.0 { 2000.0 } else { 2000.0 * std::f64::consts::SQRT_2.powf(((raw / 2000.0).log2() * 2.0).ceil()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 MB/s for 10 s, a 10 s pause (two forced samples, nothing between), 2 MB/s for 10 s.
    fn with_pause() -> Vec<Sample> {
        let mut s = Vec::new();
        let mut bytes = 0u64;
        let mut t = 0u64;
        while t <= 10_000 {
            s.push([t, bytes, 0, 0, 0]);
            t += 250;
            bytes += 250_000;
        }
        bytes -= 250_000;
        // the forced sample where the pause starts, then where it ends
        s.push([10_010, bytes, 0, 0, 0]);
        let resume = 20_000;
        s.push([resume, bytes, 0, 0, 0]);
        let mut t = resume + 250;
        while t <= resume + 10_000 {
            bytes += 500_000;
            s.push([t, bytes, 0, 0, 0]);
            t += 250;
        }
        s
    }

    #[test]
    fn pauses_are_found_and_thinned_gaps_are_not() {
        let s = with_pause();
        let p = pauses(&s);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].0, 10_010.0);
        assert!(p[0].1 > 19_000.0 && p[0].1 < 20_000.0, "{:?}", p);
        // evenly spaced thinned samples with progress across them: no pause
        let thin: Vec<Sample> = (0..20).map(|i| [i * 4000, i * 1_000_000, 0, 0, 0]).collect();
        assert!(pauses(&thin).is_empty());
    }

    #[test]
    fn speed_curve_drops_to_zero_across_a_pause() {
        let s = with_pause();
        let work = work_of(true);
        let c = speed_curve(&s, work, 2000.0, done_of(true), free_of(true));
        let at = |t: f64| c.iter().min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs())).unwrap();
        // steady stretches read their speed
        assert!((at(8000.0).v - 1_000_000.0).abs() < 1.0, "{}", at(8000.0).v);
        assert!((at(29_000.0).v - 2_000_000.0).abs() < 1.0, "{}", at(29_000.0).v);
        // a point a window after the pause began, at zero, and none in the hole but its ends
        assert!(c.iter().any(|p| (p.t - 12_010.0).abs() < 1e-6 && p.v == 0.0));
        assert!(c.iter().filter(|p| p.t > 12_011.0 && p.t < 19_000.0).count() == 0);
        // the start rises from 0 over the first window instead of spiking
        assert_eq!(c[0].v, 0.0);
        assert!(c[1].v < 200_000.0);
        // times only grow and no speed is negative
        assert!(c.windows(2).all(|w| w[1].t > w[0].t));
        assert!(c.iter().all(|p| p.v >= 0.0));
    }

    #[test]
    fn free_stretches_and_verification_are_marked() {
        // 5 s of skipped bytes, then 5 s copied, then 5 s verified
        let mut s = Vec::new();
        for i in 0..=20u64 {
            s.push([i * 250, i * 1_000_000, 0, 0, i * 1_000_000]);
        }
        for i in 1..=20u64 {
            s.push([5000 + i * 250, 20_000_000 + i * 500_000, 0, 0, 20_000_000]);
        }
        for i in 1..=20u64 {
            s.push([10_000 + i * 250, 30_000_000, 0, i * 500_000, 20_000_000]);
        }
        let c = speed_curve(&s, work_of(true), 2000.0, done_of(true), free_of(true));
        let at = |t: f64| *c.iter().find(|p| p.t == t).unwrap();
        assert!(at(2000.0).free);
        assert_eq!(at(2000.0).v, 0.0, "free bytes are no speed");
        assert!(!at(8000.0).free && !at(8000.0).verifying);
        assert!((at(8000.0).v - 2_000_000.0).abs() < 1.0);
        assert!(at(13_000.0).verifying);
        assert!((at(13_000.0).v - 2_000_000.0).abs() < 1.0);
    }

    #[test]
    fn monotone_tangents_never_overshoot() {
        let xy: Vec<(f32, f32)> = vec![(0.0, 50.0), (10.0, 10.0), (20.0, 10.0), (30.0, 80.0), (35.0, 81.0), (60.0, 0.0), (70.0, 40.0)];
        let m = monotone_tangents(&xy);
        // flat and turning points have a flat tangent
        assert_eq!(m[1], 0.0);
        assert_eq!(m[2], 0.0);
        for k in 0..xy.len() - 1 {
            let (lo, hi) = (xy[k].1.min(xy[k + 1].1), xy[k].1.max(xy[k + 1].1));
            let dx = xy[k + 1].0 - xy[k].0;
            for i in 0..=100 {
                let y = piece_y(xy[k].1, xy[k + 1].1, m[k], m[k + 1], dx, i as f32 / 100.0);
                assert!(y >= lo - 1e-3 && y <= hi + 1e-3, "piece {k} at {i}: {y} outside {lo}..{hi}");
            }
        }
    }

    #[test]
    fn round_tops() {
        let mib = 1024.0 * 1024.0;
        assert_eq!(round_top(112.0 * mib * 1.1, true), (150.0 * mib, 50.0 * mib));
        assert_eq!(round_top(100.0 * mib, true), (100.0 * mib, 25.0 * mib));
        assert_eq!(round_top(3.0 * mib, true), (3.0 * mib, 1.0 * mib));
        assert_eq!(round_top(900.0 * mib, true), (1000.0 * mib, 250.0 * mib));
        assert_eq!(round_top(7.0, false), (8.0, 2.0));
        assert_eq!(round_top(1.0, false), (1.0, 0.25));
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(0.0), 1.0);
        assert_eq!(tick_speed(25.0 * mib), "25 MiB/s");
        assert_eq!(tick_speed(2.5 * 1024.0 * mib), "2.5 GiB/s");
    }

    #[test]
    fn windows_widen_in_steps() {
        assert_eq!(window(60_000.0, 424.0), 2000.0);
        let w = window(3_600_000.0, 424.0);
        assert!(w > 2000.0);
        // a power of √2 times 2 s
        let k = (w / 2000.0).log2() * 2.0;
        assert!((k - k.round()).abs() < 1e-9);
        assert!(w >= 3_600_000.0 / 424.0 * 4.0);
    }

    #[test]
    fn percentages_and_times() {
        assert_eq!(pct_text(0.0345, false), "3.4");
        assert_eq!(pct_text(0.999, false), "99");
        assert_eq!(pct_text(1.0, false), "99");
        assert_eq!(pct_text(1.0, true), "100");
        assert_eq!(pct_text(0.31, false), "31");
        assert_eq!(fmt_time(65_000.0), "1:05");
        assert_eq!(fmt_time(3_723_000.0), "1:02:03");
        assert_eq!(sample_period(&[[0, 0, 0, 0, 0], [250, 0, 0, 0, 0], [500, 0, 0, 0, 0], [503, 0, 0, 0, 0], [750, 0, 0, 0, 0]]), 250.0);
    }

    fn progress(samples: Vec<Sample>) -> Progress {
        let last = *samples.last().unwrap();
        Progress { status: Status::Running, total_bytes: 100_000_000, done_bytes: last[1], free_bytes: last[4], total_files: 1, samples, ..Default::default() }
    }

    #[test]
    fn stats_speed_peak_and_time_left() {
        // 10 MB/s for 4 s, then 20 MB/s for 2 s
        let mut s = Vec::new();
        for i in 0..=16u64 {
            s.push([i * 250, i * 2_500_000, 0, 0, 0]);
        }
        for i in 1..=8u64 {
            s.push([4000 + i * 250, 40_000_000 + i * 5_000_000, 0, 0, 0]);
        }
        let mut p = progress(s);
        p.started = Some(std::time::Instant::now() - std::time::Duration::from_millis(6000));
        let st = stats(&p, &Op::Copy, false);
        assert!(st.by_bytes);
        assert!((st.pct - 0.8).abs() < 1e-9);
        // the last 2.5 s: 2 s at 20 MB/s and 0.5 s at 10 MB/s
        assert!((st.now - 18_000_000.0).abs() < 1.0, "{}", st.now);
        assert!((st.peak - 20_000_000.0).abs() < 1.0, "{}", st.peak);
        assert!((st.avg - 80_000_000.0 / 6.0).abs() / st.avg < 0.01, "{}", st.avg);
        // the time left from the 10 s window: 80 MB over 6 s
        let smooth = 80_000_000.0 / 6.0;
        let eta = st.eta.unwrap();
        assert!((eta - 20_000_000.0 / smooth * 1000.0).abs() < 1.0, "{eta}");
        // paused: no speed now, no time left
        p.paused = true;
        let st = stats(&p, &Op::Copy, false);
        assert_eq!(st.now, 0.0);
        assert!(st.eta.is_none());
    }

    #[test]
    fn stats_count_verification_and_free_bytes() {
        let mut p = progress(vec![[0, 0, 0, 0, 0], [1000, 50_000_000, 0, 0, 50_000_000], [2000, 100_000_000, 0, 30_000_000, 50_000_000]]);
        p.verify_skip = 20_000_000;
        p.verify_bytes = 30_000_000;
        p.started = Some(std::time::Instant::now() - std::time::Duration::from_millis(2000));
        let st = stats(&p, &Op::Copy, true);
        assert_eq!(st.total_work, 200_000_000.0);
        assert_eq!(st.done_work, 150_000_000.0);
        assert!((st.pct - 0.75).abs() < 1e-9);
        // the average leaves the 50 MB skipped out
        assert!((st.avg - 50_000_000.0).abs() / st.avg < 0.01, "{}", st.avg);
        // a deletion counts items
        let st = stats(&p, &Op::Delete, true);
        assert!(!st.by_bytes && !st.verify);
    }
}
