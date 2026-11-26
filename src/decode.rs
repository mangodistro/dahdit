//! From recorded audio to text.
//!
//! 1. Find the keyed tone, unless the caller names it.
//! 2. Shift it to 0 Hz once.
//! 3. For each filter width on a ladder: take the envelope, cut it into keyed intervals, sort
//!    the intervals into dits and dahs and the gaps into three kinds, read off the letters, and
//!    score how tightly the lengths fit Morse timing. Keep the best-scoring width among those
//!    narrow enough to trust.
//! 4. Now that the dit length is known, decode again with a filter one dit long.

use crate::cluster::{median, two_means, Split};
use crate::dsp;
use crate::morse;
use crate::wav::Audio;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Filter widths tried in the first pass, in seconds, each about 1.45 times the last. They
/// only have to measure the dit well enough to size the final filter.
const WINDOWS: [f64; 9] = [
    0.003, 0.0045, 0.0065, 0.0095, 0.014, 0.020, 0.030, 0.045, 0.065,
];

/// A width counts as trustworthy only if it is at most this fraction of the dit it measured.
/// A filter wider than about 2.4 dits fills in the gaps inside letters, so the "dits" it
/// measures are merged elements at least 3 dits long. Since 0.75 x 3 is less than 2.4, such a
/// filter can never vouch for itself.
const MAX_WINDOW_PER_DIT: f64 = 0.75;
/// The final pass uses a filter this many dits long, once the dit length is known.
const FINAL_WINDOW_PER_DIT: f64 = 1.0;

/// Envelope levels are measured over windows this long and this far apart, so a signal that
/// fades is followed.
const LEVEL_WINDOW: f64 = 2.0;
const LEVEL_HOP: f64 = 0.5;
/// A level window is used only if splitting it in two explains this share of its variance...
const MIN_LEVEL_ETA: f64 = 0.8;
/// ...and its two levels are at least this fraction of the whole recording's spread apart.
const MIN_LEVEL_SPAN: f64 = 0.1;
/// Below this the envelope as a whole does not look like two levels.
const MIN_GLOBAL_ETA: f64 = 0.5;
/// Hysteresis either side of the threshold, as a fraction of the distance from floor to tone.
const HYSTERESIS: f64 = 0.05;

/// Marks either side that contribute to the local dit length.
const LOCAL_MARKS: usize = 12;
/// Two groups of mark lengths count as distinct when their centres differ by at least this ratio...
const MIN_DAH_RATIO: f64 = 2.0;
/// ...and by at least this many within-group standard deviations.
const MIN_SEPARATION: f64 = 3.0;

/// Halfway, on a log scale, between 1 dit and 3 (the square root of 3). It separates gaps
/// inside a letter from gaps between letters, and dits from dahs when the speed is given.
const CUT_1_3: f64 = 1.732_050_807_568_877_2;
/// Word gaps are this many times as long as letter gaps: 7 dits to 3, in any timing.
const WORD_PER_LETTER: f64 = 7.0 / 3.0;
/// A gap this far from both letter-gap and word-gap length (as a log ratio, about 40%) is an
/// outlier, and costs the same however much further off it is.
const GAP_CAP: f64 = 0.35;
/// Letter gaps shorter than this, in dits, are not considered (sloppy hand-sent code gets close).
const MIN_LETTER_GAP: f64 = 2.0;
/// Only gaps at least this long (in dits) are candidates for splitting a run-together letter.
const MIN_SPLIT_GAP: f64 = 1.25;
/// Letter gaps this much longer than 3 dits are reported as Farnsworth spacing.
const FARNSWORTH_STRETCH: f64 = 1.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    Intra,
    Letter,
    Word,
}

/// One decoded character with the timing evidence behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct Char {
    /// Seconds from the start of the recording.
    pub start: f64,
    pub code: String,
    /// The symbol, or the code in brackets if it is not in the table.
    pub text: String,
    pub known: bool,
    /// Produced by splitting a code that was not in the table at a long internal gap.
    pub split: bool,
    /// Mark lengths, in local dits.
    pub marks: Vec<f64>,
    /// Gaps between this character's marks, in local dits.
    pub gaps: Vec<f64>,
    /// The gap that ends this character, in local dits.
    pub gap_after: Option<f64>,
    pub word_after: bool,
}

#[derive(Debug, Clone)]
pub struct Analysis {
    pub chars: Vec<Char>,
    pub text: String,
    /// Character speed in words per minute (PARIS standard: one dit lasts 1.2/wpm seconds).
    pub wpm: f64,
    /// Overall speed when the gaps are stretched beyond standard timing (Farnsworth).
    pub effective_wpm: Option<f64>,
    /// Typical dit length in seconds.
    pub dit: f64,
    /// Lower is better: spread of the lengths around their classes, plus a penalty for unknown codes.
    pub score: f64,
    pub marks: usize,
}

impl Analysis {
    pub fn unknown(&self) -> usize {
        self.chars.iter().filter(|c| !c.known).count()
    }
    pub fn split(&self) -> usize {
        self.chars.iter().filter(|c| c.split).count()
    }
}

fn separated(s: &Split, min_ratio: f64) -> bool {
    let gap = s.high - s.low;
    gap >= min_ratio.ln() && gap >= MIN_SEPARATION * s.within_sd
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

fn local_median(samples: &[f64], k: usize) -> Vec<f64> {
    (0..samples.len())
        .map(|i| {
            let a = i.saturating_sub(k);
            let b = (i + k + 1).min(samples.len());
            median(&samples[a..b])
        })
        .collect()
}

/// Dit length around each mark, the dah-to-dit ratio, and which marks are dahs.
///
/// Mark lengths are clustered on a log scale because "are these two kinds of length?" is a
/// question about ratios: a dah is three dits whether the dit is 40 ms or 120 ms. The dit
/// length is then taken as a running median over nearby marks, so code that speeds up or
/// slows down is still split correctly, and the classification is repeated until it stops changing.
fn dit_lengths(d: &[f64], g: &[f64]) -> (Vec<f64>, f64, Vec<bool>) {
    let logs: Vec<f64> = d.iter().map(|x| x.ln()).collect();
    if let Some(s) = two_means(&logs).filter(|s| separated(s, MIN_DAH_RATIO)) {
        let ratio = (s.high - s.low).exp();
        let units_for = |dah: &[bool]| {
            let samples: Vec<f64> = d
                .iter()
                .zip(dah)
                .map(|(&x, &h)| if h { x / ratio } else { x })
                .collect();
            local_median(&samples, LOCAL_MARKS)
        };
        let mut dah: Vec<bool> = logs.iter().map(|&l| l > s.boundary()).collect();
        for _ in 0..10 {
            let unit = units_for(&dah);
            let next: Vec<bool> = d
                .iter()
                .zip(&unit)
                .map(|(&x, &u)| x > u * ratio.sqrt())
                .collect();
            if next == dah {
                break;
            }
            dah = next;
        }
        return (units_for(&dah), ratio, dah);
    }
    // Only one length of mark: all dits or all dahs. The gaps inside letters are one dit
    // long, so marks at least twice the shortest gaps are dahs.
    let m = mean(&logs).exp();
    let shortest_gap = if g.is_empty() {
        None
    } else {
        let lg: Vec<f64> = g.iter().map(|x| x.ln()).collect();
        Some(
            match two_means(&lg).filter(|s| separated(s, MIN_DAH_RATIO)) {
                Some(s) => s.low.exp(),
                None => mean(&lg).exp(),
            },
        )
    };
    let all_dahs = shortest_gap.is_some_and(|sg| m >= 2.0 * sg);
    let samples: Vec<f64> = d
        .iter()
        .map(|&x| if all_dahs { x / 3.0 } else { x })
        .collect();
    (
        local_median(&samples, LOCAL_MARKS),
        3.0,
        vec![all_dahs; d.len()],
    )
}

/// How long a letter gap is, in dits, judging by every gap longer than CUT_1_3.
///
/// Standard timing puts letter gaps at 3 dits and word gaps at 7. Farnsworth timing stretches
/// both but keeps their ratio, so the whole question is one number L: letter gaps near L, word
/// gaps near 7L/3. Each candidate L is scored by how far (on a log scale) every gap is from the
/// nearer of the two, with a cap, so that a long pause or a stray gap costs a fixed amount
/// however far off it is and cannot drag the fit. When two values of L explain the gaps equally
/// well (a lone word in Farnsworth timing looks exactly like single-letter words in standard
/// timing) the one closer to standard timing wins.
fn letter_gap(long_gaps: &[f64]) -> f64 {
    let logs: Vec<f64> = long_gaps.iter().map(|g| g.ln()).collect();
    let word = (7.0f64 / 3.0).ln();
    let cost = |l: f64| -> f64 {
        let ll = l.ln();
        logs.iter()
            .map(|&x| {
                (x - ll)
                    .powi(2)
                    .min((x - ll - word).powi(2))
                    .min(GAP_CAP * GAP_CAP)
            })
            .sum()
    };
    let mut sorted = long_gaps.to_vec();
    sorted.sort_by(f64::total_cmp);
    let step = (sorted.len() / 200).max(1);
    let mut candidates = vec![3.0];
    for g in sorted.iter().step_by(step) {
        candidates.push(*g);
        candidates.push(g * 3.0 / 7.0);
    }
    let mut best = (cost(3.0), 3.0f64);
    for l in candidates.into_iter().filter(|&l| l >= MIN_LETTER_GAP) {
        let c = cost(l);
        let closer = (l / 3.0).ln().abs() < (best.1 / 3.0).ln().abs();
        if c < best.0 - 1e-9 || (c <= best.0 + 1e-9 && closer) {
            best = (c, l);
        }
    }
    best.1
}

/// Splits a code that is not in the table at its longest internal gaps until every piece is
/// a known symbol. Returns the positions of the gaps it split at.
fn repair(code: &str, gaps: &[f64], depth: usize) -> Option<Vec<usize>> {
    if morse::symbol_for(code).is_some() {
        return Some(Vec::new());
    }
    if depth == 0 {
        return None;
    }
    let mut order: Vec<usize> = (0..gaps.len())
        .filter(|&j| gaps[j] >= MIN_SPLIT_GAP)
        .collect();
    order.sort_by(|&a, &b| gaps[b].total_cmp(&gaps[a]));
    for j in order {
        let (left, right) = code.split_at(j + 1);
        let l = repair(left, &gaps[..j], depth - 1);
        let r = repair(right, &gaps[j + 1..], depth - 1);
        if let (Some(mut l), Some(r)) = (l, r) {
            l.push(j);
            l.extend(r.iter().map(|k| k + j + 1));
            return Some(l);
        }
    }
    None
}

struct Pending {
    start: f64,
    code: String,
    marks: Vec<f64>,
    gaps: Vec<f64>,
    starts: Vec<f64>,
}

fn finish(p: Pending, gap_after: Option<f64>, word_after: bool, out: &mut Vec<Char>) {
    let whole = |code: String, text: String, known: bool| Char {
        start: p.start,
        code,
        text,
        known,
        split: false,
        marks: p.marks.clone(),
        gaps: p.gaps.clone(),
        gap_after,
        word_after,
    };
    if let Some(sym) = morse::symbol_for(&p.code) {
        out.push(whole(p.code.clone(), sym.to_string(), true));
        return;
    }
    let Some(cuts) = repair(&p.code, &p.gaps, 2) else {
        out.push(whole(p.code.clone(), morse::unknown(&p.code), false));
        return;
    };
    let mut bounds = vec![0];
    bounds.extend(cuts.iter().map(|c| c + 1));
    bounds.push(p.code.len());
    for (k, w) in bounds.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let code = p.code[a..b].to_string();
        let last = k + 2 == bounds.len();
        out.push(Char {
            start: p.starts[a],
            text: morse::symbol_for(&code).unwrap_or_default().to_string(),
            code,
            known: true,
            split: true,
            marks: p.marks[a..b].to_vec(),
            gaps: p.gaps[a..b - 1].to_vec(),
            gap_after: if last { gap_after } else { Some(p.gaps[b - 1]) },
            word_after: last && word_after,
        });
    }
}

/// Turns keyed intervals (start and end times in seconds) into text.
///
/// `forced_dit` fixes the dit length instead of measuring it.
pub fn analyse(marks: &[(f64, f64)], forced_dit: Option<f64>) -> Option<Analysis> {
    if marks.is_empty() {
        return None;
    }
    let d: Vec<f64> = marks.iter().map(|m| (m.1 - m.0).max(1e-6)).collect();
    let g: Vec<f64> = marks
        .windows(2)
        .map(|w| (w[1].0 - w[0].1).max(1e-6))
        .collect();
    let n = d.len();
    let (unit, dah) = match forced_dit {
        Some(u) => (vec![u; n], d.iter().map(|&x| x > u * CUT_1_3).collect()),
        None => {
            let (unit, _, dah) = dit_lengths(&d, &g);
            (unit, dah)
        }
    };
    let norm: Vec<f64> = (0..g.len())
        .map(|i| g[i] / (unit[i] * unit[i + 1]).sqrt())
        .collect();
    let long: Vec<f64> = norm.iter().copied().filter(|&x| x >= CUT_1_3).collect();
    let letter = letter_gap(&long);
    let cut = letter * WORD_PER_LETTER.sqrt();
    let kinds: Vec<Gap> = norm
        .iter()
        .map(|&x| {
            if x < CUT_1_3 {
                Gap::Intra
            } else if x < cut {
                Gap::Letter
            } else {
                Gap::Word
            }
        })
        .collect();

    // Speed. Averaging a dit with the gap inside a letter cancels "weight", the habit (or
    // transmitter quirk) of lengthening marks at the expense of the spaces between them.
    let dits: Vec<f64> = (0..n).filter(|&i| !dah[i]).map(|i| d[i]).collect();
    let intra: Vec<f64> = (0..g.len())
        .filter(|&i| kinds[i] == Gap::Intra)
        .map(|i| g[i])
        .collect();
    let dit = if !dits.is_empty() && !intra.is_empty() {
        (median(&dits) + median(&intra)) / 2.0
    } else {
        median(&unit)
    };
    let wpm = 1.2 / dit;
    // Farnsworth: letter gaps of 3*ta/19 seconds, where ta = (60c - 37.2s)/(sc).
    let effective_wpm = (letter > 3.0 * FARNSWORTH_STRETCH).then(|| {
        let ta = 19.0 * letter * dit / 3.0;
        60.0 * wpm / (ta * wpm + 37.2)
    });

    // Letters.
    let mut chars = Vec::new();
    let mut text = String::new();
    let new_pending = |i: usize| Pending {
        start: marks[i].0,
        code: String::new(),
        marks: Vec::new(),
        gaps: Vec::new(),
        starts: Vec::new(),
    };
    let mut p = new_pending(0);
    for i in 0..n {
        p.code.push(if dah[i] { '-' } else { '.' });
        p.marks.push(d[i] / unit[i]);
        p.starts.push(marks[i].0);
        if i + 1 == n {
            finish(p, None, false, &mut chars);
            break;
        }
        if kinds[i] == Gap::Intra {
            p.gaps.push(norm[i]);
        } else {
            finish(p, Some(norm[i]), kinds[i] == Gap::Word, &mut chars);
            p = new_pending(i + 1);
        }
    }
    for c in &chars {
        text.push_str(&c.text);
        if c.word_after {
            text.push(' ');
        }
    }

    // Fit: pooled spread of log lengths around their own class (dits, dahs, gaps inside
    // letters), with a small prior so a handful of elements cannot look perfect by luck.
    let mut classes: [Vec<f64>; 3] = Default::default();
    for i in 0..n {
        classes[dah[i] as usize].push((d[i] / unit[i]).ln());
    }
    for i in 0..g.len() {
        if kinds[i] == Gap::Intra {
            classes[2].push(norm[i].ln());
        }
    }
    let (mut ss, mut count) = (0.0, 0usize);
    for c in classes.iter().filter(|c| !c.is_empty()) {
        let m = mean(c);
        ss += c.iter().map(|x| (x - m).powi(2)).sum::<f64>();
        count += c.len();
    }
    let spread = ((ss + 2.0 * 0.1f64.powi(2)) / (count as f64 + 2.0)).sqrt();
    let unknown = chars.iter().filter(|c| !c.known).count();
    let score = spread + 0.5 * unknown as f64 / chars.len() as f64;

    Some(Analysis {
        chars,
        text,
        wpm,
        effective_wpm,
        dit,
        score,
        marks: n,
    })
}

/// Removes keyed intervals and gaps shorter than `min_len` seconds, shortest first.
///
/// The shortest piece is the least trustworthy, and removing it can make its neighbours long
/// enough to keep. A dah with two 2 ms dropouts around 6 ms of surviving tone is mended by
/// closing the dropouts; deleting the 6 ms piece first would leave a 10 ms hole that splits it.
pub fn remove_glitches(marks: &[(f64, f64)], min_len: f64) -> Vec<(f64, f64)> {
    const NONE: usize = usize::MAX;
    const MARK: u8 = 0;
    const GAP: u8 = 1;
    let n = marks.len();
    let start: Vec<f64> = marks.iter().map(|m| m.0).collect();
    let mut end: Vec<f64> = marks.iter().map(|m| m.1).collect();
    let mut alive = vec![true; n];
    let mut next: Vec<usize> = (0..n)
        .map(|i| if i + 1 < n { i + 1 } else { NONE })
        .collect();
    let mut prev: Vec<usize> = (0..n).map(|i| if i > 0 { i - 1 } else { NONE }).collect();
    // Lengths are non-negative, so their bit patterns sort in the same order as their values.
    let mut heap: BinaryHeap<Reverse<(u64, u8, usize)>> = BinaryHeap::new();
    let len_of = |a: f64, b: f64| (b - a).max(0.0);
    for i in 0..n {
        let l = len_of(start[i], end[i]);
        if l < min_len {
            heap.push(Reverse((l.to_bits(), MARK, i)));
        }
        if i + 1 < n {
            let l = len_of(end[i], start[i + 1]);
            if l < min_len {
                heap.push(Reverse((l.to_bits(), GAP, i)));
            }
        }
    }
    while let Some(Reverse((bits, kind, i))) = heap.pop() {
        if !alive[i] {
            continue;
        }
        if kind == MARK {
            if len_of(start[i], end[i]).to_bits() != bits {
                continue; // stale entry
            }
            alive[i] = false;
            let (p, q) = (prev[i], next[i]);
            if p != NONE {
                next[p] = q;
            }
            if q != NONE {
                prev[q] = p;
            }
            if p != NONE && q != NONE {
                let l = len_of(end[p], start[q]);
                if l < min_len {
                    heap.push(Reverse((l.to_bits(), GAP, p)));
                }
            }
        } else {
            let q = next[i];
            if q == NONE || len_of(end[i], start[q]).to_bits() != bits {
                continue;
            }
            end[i] = end[q];
            alive[q] = false;
            next[i] = next[q];
            if next[q] != NONE {
                prev[next[q]] = i;
            }
            let l = len_of(start[i], end[i]);
            if l < min_len {
                heap.push(Reverse((l.to_bits(), MARK, i)));
            }
            if next[i] != NONE {
                let l = len_of(end[i], start[next[i]]);
                if l < min_len {
                    heap.push(Reverse((l.to_bits(), GAP, i)));
                }
            }
        }
    }
    (0..n)
        .filter(|&i| alive[i])
        .map(|i| (start[i], end[i]))
        .collect()
}

/// Keyed intervals found in an envelope, and how far the tone stood above the floor.
#[derive(Debug, Clone)]
pub struct Keyed {
    pub marks: Vec<(f64, f64)>,
    pub contrast_db: f64,
}

/// Cuts an envelope into keyed intervals.
///
/// The threshold sits halfway between the floor and the tone level, both found by an exact
/// two-group split of the envelope samples. They are measured in overlapping 2-second windows
/// and interpolated, so a fading signal keeps a fitting threshold; windows that hold only
/// noise or only tone borrow from their neighbours. Hysteresis stops noise near the threshold
/// from chattering, but each edge is timed where the envelope crossed the threshold itself,
/// interpolated between samples, so hysteresis does not shorten the marks.
pub fn key_intervals(env: &[f32], dt: f64) -> Option<Keyed> {
    let values: Vec<f64> = env.iter().map(|&v| v as f64).collect();
    let global = two_means(&values)?;
    if global.eta < MIN_GLOBAL_ETA || global.high <= 0.0 {
        return None;
    }
    let span = global.high - global.low;
    let win = ((LEVEL_WINDOW / dt).round() as usize).max(16);
    let hop = ((LEVEL_HOP / dt).round() as usize).max(1);
    // (centre sample, threshold, hysteresis)
    let mut anchors: Vec<(f64, f64, f64)> = Vec::new();
    let mut from = 0;
    loop {
        let to = (from + win).min(values.len());
        if let Some(s) = two_means(&values[from..to]) {
            if s.eta >= MIN_LEVEL_ETA && s.high - s.low >= MIN_LEVEL_SPAN * span {
                anchors.push((
                    (from + to) as f64 / 2.0,
                    s.boundary(),
                    HYSTERESIS * (s.high - s.low),
                ));
            }
        }
        if to == values.len() {
            break;
        }
        from += hop;
    }
    if anchors.is_empty() {
        anchors.push((
            values.len() as f64 / 2.0,
            global.boundary(),
            HYSTERESIS * span,
        ));
    }
    let mut a = 0;
    let level = |k: usize, a: &mut usize| -> (f64, f64) {
        let x = k as f64;
        while *a + 1 < anchors.len() && anchors[*a + 1].0 <= x {
            *a += 1;
        }
        let (c0, t0, h0) = anchors[*a];
        if x <= c0 || *a + 1 == anchors.len() {
            return (t0, h0);
        }
        let (c1, t1, h1) = anchors[*a + 1];
        let f = (x - c0) / (c1 - c0);
        (t0 + f * (t1 - t0), h0 + f * (h1 - h0))
    };
    let time = |k: f64| (k + 0.5) * dt;
    let mut marks = Vec::new();
    let mut on = false;
    let (mut up_at, mut down_at, mut start) = (time(0.0), time(0.0), 0.0);
    // Each sample is compared with its own threshold. (Comparing the previous sample with the
    // current threshold misses a crossing whenever the threshold moves past an envelope that
    // is sitting on it, and the interval then ends at a stale time.)
    let mut prev = values[0] - level(0, &mut a).0;
    for (k, &v) in values.iter().enumerate().skip(1) {
        let (t, h) = level(k, &mut a);
        let d = v - t;
        if prev < 0.0 && d >= 0.0 {
            up_at = time(k as f64 - 1.0 + (-prev / (d - prev)));
        } else if prev >= 0.0 && d < 0.0 {
            down_at = time(k as f64 - 1.0 + (prev / (prev - d)));
        }
        if !on && d > h {
            on = true;
            start = up_at;
        } else if on && d < -h {
            on = false;
            marks.push((start, down_at));
        }
        prev = d;
    }
    if on {
        marks.push((start, time((values.len() - 1) as f64)));
    }
    let floor = global.low.max(global.high * 1e-5);
    Some(Keyed {
        marks,
        contrast_db: 20.0 * (global.high / floor).log10(),
    })
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Demodulate at this frequency instead of searching for the tone.
    pub tone_hz: Option<f64>,
    /// Assume this character speed instead of measuring it.
    pub wpm: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub analysis: Analysis,
    pub tone_hz: f64,
    /// Width of the envelope filter that was used, in seconds.
    pub window: f64,
    pub contrast_db: f64,
}

/// Decodes the Morse code in a recording.
pub fn decode_audio(audio: &Audio, opts: &Options) -> Result<Report, String> {
    if audio.samples.is_empty() {
        return Err("the recording is empty".to_string());
    }
    let tone_hz = match opts.tone_hz {
        Some(f) => f,
        None => {
            dsp::find_tone(&audio.samples, audio.rate)
                .ok_or("no keyed tone found (if you know its frequency, pass --tone HZ)")?
                .hz
        }
    };
    let bb = dsp::mix_down(&audio.samples, audio.rate, tone_hz);
    let forced_dit = opts.wpm.map(|w| 1.2 / w);
    let run = |w: f64| -> Option<Report> {
        let env = dsp::envelope(&bb, w);
        let keyed = key_intervals(&env, bb.dt)?;
        let marks = remove_glitches(&keyed.marks, w / 2.0);
        let analysis = analyse(&marks, forced_dit)?;
        Some(Report {
            analysis,
            tone_hz,
            window: w,
            contrast_db: keyed.contrast_db,
        })
    };
    if let Some(u) = forced_dit {
        return run(FINAL_WINDOW_PER_DIT * u).ok_or_else(|| no_keying(tone_hz));
    }
    // First pass: the dit length is unknown, and the right filter depends on it.
    let mut best: Option<(bool, Report)> = None;
    for w in WINDOWS {
        let Some(r) = run(w) else { continue };
        // A filter that is long next to the dit it measured is not trusted, however neat its
        // measurements look (see MAX_WINDOW_PER_DIT).
        let trusted = w <= MAX_WINDOW_PER_DIT * r.analysis.dit;
        let better = match &best {
            None => true,
            Some((t, b)) => {
                (trusted && !t) || (trusted == *t && r.analysis.score < b.analysis.score)
            }
        };
        if better {
            best = Some((trusted, r));
        }
    }
    let (trusted, first) = best.ok_or_else(|| no_keying(tone_hz))?;
    if !trusted {
        return Ok(first);
    }
    // Second pass: with the dit length known, use the widest filter that still keeps every
    // element's length, which is about one dit. Each doubling of the filter length halves the
    // noise it lets through. Keep it only if its timing fits at least as well.
    match run(FINAL_WINDOW_PER_DIT * first.analysis.dit) {
        Some(second) if second.analysis.score <= first.analysis.score => Ok(second),
        _ => Ok(first),
    }
}

fn no_keying(tone_hz: f64) -> String {
    format!("found a tone at {tone_hz:.0} Hz but could not see it switching on and off")
}

/// A table of every character with its element lengths, for seeing why something decoded as it did.
pub fn trace(chars: &[Char]) -> String {
    let fmt = |v: &[f64]| {
        v.iter()
            .map(|x| format!("{x:.1}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let rows: Vec<[String; 6]> = chars
        .iter()
        .map(|c| {
            let after = match c.gap_after {
                None => String::new(),
                Some(g) if c.word_after => format!("{g:.1} word"),
                Some(g) => format!("{g:.1}"),
            };
            let text = if c.split {
                format!("{}*", c.text)
            } else {
                c.text.clone()
            };
            [
                format!("{:.3}", c.start),
                text,
                c.code.clone(),
                fmt(&c.marks),
                fmt(&c.gaps),
                after,
            ]
        })
        .collect();
    let head = ["time", "char", "code", "marks", "gaps inside", "gap after"];
    let mut width = head.map(str::len);
    for r in &rows {
        for (w, cell) in width.iter_mut().zip(r) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: [&str; 6]| {
        let mut s = format!("{:>w$}", cells[0], w = width[0]);
        for (i, cell) in cells.iter().enumerate().skip(1) {
            s.push_str("  ");
            s.push_str(cell);
            if i < 5 {
                s.push_str(&" ".repeat(width[i] - cell.chars().count()));
            }
        }
        s.trim_end().to_string()
    };
    let mut out = line(head);
    out.push('\n');
    for r in &rows {
        out.push_str(&line([&r[0], &r[1], &r[2], &r[3], &r[4], &r[5]]));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lays out keyed intervals for dots-and-dashes notation (space between letters, " / "
    /// between words). `dit(k)` is the dit length at element k; gaps are in dits.
    fn layout_with(
        morse: &str,
        dit: impl Fn(usize) -> f64,
        letter: f64,
        word: f64,
    ) -> Vec<(f64, f64)> {
        let mut t = 1.0;
        let mut out = Vec::new();
        let words: Vec<&str> = morse.split(" / ").collect();
        for (wi, w) in words.iter().enumerate() {
            let letters: Vec<&str> = w.split(' ').collect();
            for (li, l) in letters.iter().enumerate() {
                for (ei, e) in l.chars().enumerate() {
                    let u = dit(out.len());
                    let len = if e == '.' { u } else { 3.0 * u };
                    out.push((t, t + len));
                    t += len;
                    if ei + 1 < l.len() {
                        t += u;
                    }
                }
                if li + 1 < letters.len() {
                    t += letter * dit(out.len());
                }
            }
            if wi + 1 < words.len() {
                t += word * dit(out.len());
            }
        }
        out
    }

    fn layout(morse: &str, dit: f64, letter: f64, word: f64) -> Vec<(f64, f64)> {
        layout_with(morse, |_| dit, letter, word)
    }

    fn morse(text: &str) -> String {
        morse::to_morse_text(&morse::parse_text(text).unwrap())
    }

    #[test]
    fn layout_helper_spaces_letters_and_words() {
        let m = layout(".. / -", 0.1, 3.0, 7.0);
        assert_eq!(m.len(), 3);
        assert!((m[1].0 - m[0].1 - 0.1).abs() < 1e-9);
        assert!((m[2].0 - m[1].1 - 0.7).abs() < 1e-9);
    }

    #[test]
    fn decodes_standard_timing_at_any_speed() {
        let code = morse("THE QUICK BROWN FOX 1234");
        for wpm in [5.0, 13.0, 20.0, 35.0, 60.0] {
            let a = analyse(&layout(&code, 1.2 / wpm, 3.0, 7.0), None).unwrap();
            assert_eq!(a.text, "THE QUICK BROWN FOX 1234", "at {wpm} wpm");
            assert!((a.wpm - wpm).abs() < 0.01, "measured {} wpm", a.wpm);
            assert_eq!(a.effective_wpm, None);
        }
    }

    #[test]
    fn farnsworth_gaps_are_letter_and_word_gaps_not_all_words() {
        // 18 wpm characters at 8 wpm overall: letter gaps 3*ta/19 s, word gaps 7*ta/19 s.
        let (c, s) = (18.0, 8.0);
        let dit = 1.2 / c;
        let ta = (60.0 * c - 37.2 * s) / (s * c);
        let letter = 3.0 * ta / 19.0 / dit;
        let word = 7.0 * ta / 19.0 / dit;
        assert!(letter > 10.0, "letter gap {letter} dits");
        let a = analyse(&layout(&morse("SLOW AND STEADY"), dit, letter, word), None).unwrap();
        assert_eq!(a.text, "SLOW AND STEADY");
        let eff = a.effective_wpm.unwrap();
        assert!((eff - s).abs() < 0.05, "effective {eff}");
    }

    #[test]
    fn long_pauses_do_not_swallow_word_gaps() {
        let mut marks = layout(&morse("SOS SOS"), 0.06, 3.0, 7.0);
        let shift = marks.last().unwrap().1 + 3.0;
        let again = layout(&morse("SOS SOS"), 0.06, 3.0, 7.0);
        marks.extend(again.iter().map(|(a, b)| (a + shift, b + shift)));
        assert_eq!(analyse(&marks, None).unwrap().text, "SOS SOS SOS SOS");
    }

    #[test]
    fn messages_with_one_kind_of_mark() {
        let read = |text: &str| {
            analyse(&layout(&morse(text), 0.05, 3.0, 7.0), None)
                .unwrap()
                .text
        };
        assert_eq!(read("SHE IS HIS"), "SHE IS HIS");
        assert_eq!(read("TOM MOT 0"), "TOM MOT 0");
        assert_eq!(read("E E E"), "E E E");
        assert_eq!(read("EEE"), "EEE");
        // A lone dah has nothing to be measured against; with --wpm it can be.
        assert_eq!(analyse(&[(0.0, 0.18)], None).unwrap().text, "E");
        assert_eq!(analyse(&[(0.0, 0.18)], Some(0.06)).unwrap().text, "T");
    }

    #[test]
    fn follows_a_speed_change_from_12_to_36_wpm() {
        let text = "NOW IS THE TIME FOR ALL GOOD MEN TO COME TO THE AID OF THE PARTY";
        let code = morse(text);
        let elements = code.chars().filter(|c| *c == '.' || *c == '-').count() as f64;
        let dit = |k: usize| 1.2 / (12.0 + 24.0 * k as f64 / elements);
        // No single dit/dah boundary works here: early dits are as long as late dahs.
        assert!(dit(0) >= 3.0 * dit(elements as usize) - 1e-9);
        let a = analyse(&layout_with(&code, dit, 3.0, 7.0), None).unwrap();
        assert_eq!(a.text, text);
    }

    #[test]
    fn splits_letters_that_were_run_together() {
        // Q then E with the letter gap cut to 1.6 dits reads as "--.-.", which is not in the
        // table; the one long gap inside it shows where to cut.
        let dit = 0.06;
        let mut marks = layout(&morse("QE"), dit, 3.0, 7.0);
        let shift = (3.0 - 1.6) * dit;
        let last = marks.len() - 1;
        marks[last].0 -= shift;
        marks[last].1 -= shift;
        let a = analyse(&marks, None).unwrap();
        assert_eq!(a.text, "QE");
        assert!(a.chars.iter().all(|c| c.split));
        assert_eq!(
            a.chars[0].gap_after.map(|g| (g * 10.0).round() / 10.0),
            Some(1.6)
        );
    }

    #[test]
    fn leaves_unknown_codes_visible_when_no_split_works() {
        // "..--" has no symbol and no gap long enough to split at.
        let a = analyse(&layout("..-- ...", 0.06, 3.0, 7.0), None).unwrap();
        assert_eq!(a.text, "[..--]S");
        assert_eq!(a.unknown(), 1);
    }

    #[test]
    fn repair_prefers_the_longest_gap() {
        // Q and L run together, with the longest gap between them.
        let cuts = repair("--.-.-..", &[1.0, 1.0, 1.0, 2.0, 1.0, 1.4, 1.0], 2).unwrap();
        assert_eq!(cuts, vec![3]);
        // Gaps no longer than a normal gap inside a letter give no evidence: no split.
        assert_eq!(repair("--.-.-..", &[1.0; 7], 2), None);
    }

    #[test]
    fn glitches_are_removed_shortest_first() {
        // A dah with two 2 ms dropouts around 6 ms of surviving tone, then a 1 ms blip.
        // Closing the dropouts first mends the dah; deleting the 6 ms piece first would
        // leave a 10 ms hole and split it.
        let marks = vec![
            (0.0, 0.050),
            (0.052, 0.058),
            (0.060, 0.180),
            (0.40, 0.401),
            (0.5, 0.56),
        ];
        assert_eq!(
            remove_glitches(&marks, 0.01),
            vec![(0.0, 0.180), (0.5, 0.56)]
        );
        let ok = vec![(0.0, 0.06), (0.12, 0.30)];
        assert_eq!(remove_glitches(&ok, 0.01), ok);
        assert_eq!(remove_glitches(&[], 0.01), vec![]);
    }

    #[test]
    fn key_intervals_times_edges_at_the_threshold_crossing() {
        // A trapezoid at 1 ms per sample: ramps of 10 samples, symmetric about half height,
        // so the threshold lands at exactly 0.5.
        let mut env = vec![0.0f32; 25];
        env.extend((0..10).map(|i| 0.05 + 0.1 * i as f32));
        env.extend(vec![1.0; 50]);
        env.extend((0..10).map(|i| 0.95 - 0.1 * i as f32));
        env.extend(vec![0.0; 25]);
        let k = key_intervals(&env, 0.001).unwrap();
        assert_eq!(k.marks.len(), 1);
        let (a, b) = k.marks[0];
        // Half height is crossed midway between samples 29 and 30, and 89 and 90; each
        // sample stands for the middle of its millisecond.
        assert!(
            (a - 0.030).abs() < 1e-6 && (b - 0.090).abs() < 1e-6,
            "{a} {b}"
        );
    }

    #[test]
    fn key_intervals_follows_a_fading_signal() {
        // 100 pulses fading from 1.0 to 0.2 over 20 s on a 0.02 floor (14 dB of fade).
        let pulses = |fade_to: f32| {
            let mut env = Vec::new();
            for p in 0..100 {
                let h = 1.0 - (1.0 - fade_to) * p as f32 / 99.0;
                env.extend(vec![0.02f32; 100]);
                env.extend(vec![h; 100]);
            }
            env
        };
        let k = key_intervals(&pulses(0.2), 0.001).unwrap();
        assert_eq!(k.marks.len(), 100);
        // One threshold for the whole recording would sit too high for the faded end.
        let values: Vec<f64> = pulses(0.2).iter().map(|&v| v as f64).collect();
        let global = two_means(&values).unwrap();
        assert!(global.boundary() + HYSTERESIS * (global.high - global.low) > 0.25);
    }

    #[test]
    fn key_intervals_are_ordered_and_never_inverted() {
        // Noisy, fading, keyed envelopes: the threshold moves from sample to sample, and the
        // envelope often sits right on it. Every interval must still start before it ends,
        // and end before the next one starts.
        let mut rng = crate::rng::Rng::new(77);
        for trial in 0..40 {
            let mut env = Vec::new();
            let mut on = false;
            while env.len() < 30_000 {
                let len = 40 + (rng.uniform() * 400.0) as usize;
                for _ in 0..len {
                    let fade = 1.0 - 0.8 * env.len() as f64 / 30_000.0;
                    let level = if on { fade } else { 0.0 };
                    let noise = 0.15 * (rng.gaussian().powi(2) + rng.gaussian().powi(2)).sqrt();
                    env.push((level + noise) as f32);
                }
                on = !on;
            }
            // Smooth a little, as the real envelope filter does.
            let smooth: Vec<f32> = (0..env.len())
                .map(|i| {
                    env[i.saturating_sub(3)..(i + 4).min(env.len())]
                        .iter()
                        .sum::<f32>()
                        / 7.0
                })
                .collect();
            let k = key_intervals(&smooth, 0.0005).unwrap();
            for (i, m) in k.marks.iter().enumerate() {
                assert!(
                    m.0 <= m.1,
                    "trial {trial}: interval {i} runs backwards: {m:?}"
                );
                if let Some(n) = k.marks.get(i + 1) {
                    assert!(
                        m.1 <= n.0,
                        "trial {trial}: intervals {i} and {} overlap",
                        i + 1
                    );
                }
            }
        }
    }

    #[test]
    fn trace_lines_up_columns() {
        let a = analyse(&layout(&morse("HI"), 0.06, 3.0, 7.0), None).unwrap();
        let t = trace(&a.chars);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(
            lines[0],
            " time  char  code  marks            gaps inside  gap after"
        );
        assert_eq!(
            lines[1],
            "1.000  H     ....  1.0 1.0 1.0 1.0  1.0 1.0 1.0  3.0"
        );
        assert_eq!(lines[2], "1.600  I     ..    1.0 1.0          1.0");
    }
}
