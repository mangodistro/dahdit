//! Signal processing: an FFT, the search for the keyed tone, and the amplitude envelope.

use crate::cluster::quantile;
use std::f64::consts::PI;

/// In-place iterative radix-2 FFT. Both slices must have the same power-of-two length.
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    assert!(
        n.is_power_of_two() && im.len() == n,
        "FFT length must be a power of two"
    );
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (wi, wr) = (-2.0 * PI / len as f64).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0, 0.0);
            for k in 0..len / 2 {
                let a = start + k;
                let b = a + len / 2;
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let next = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = next;
            }
        }
        len <<= 1;
    }
}

/// Lowest tone frequency searched, in Hz. Mains hum and its first harmonics sit below this.
pub const MIN_TONE_HZ: f64 = 100.0;

/// How many standard errors a frequency's average power must stand above its neighbours'.
const MIN_TONE_SIGNIFICANCE: f64 = 6.0;

/// How far a keyed tone's power must drop between its loud and quiet frames, as a fraction.
const MIN_KEYING_DEPTH: f64 = 0.5;

/// Neighbouring frequencies within this distance set the local noise level...
const NEIGHBOURHOOD_HZ: f64 = 250.0;
/// ...apart from the bins this close, which hold the tone's own keying sidebands.
const EXCLUDE_BINS: usize = 2;

/// A candidate more than this far below the strongest frequency (40 dB) is ignored. Without a
/// floor, a recording with no noise at all lets numerical dust from a steady tone stand far
/// above its silent neighbourhood.
const MIN_SHARE_OF_STRONGEST: f64 = 1e-4;

/// Frames examined by the tone search; long recordings are sampled evenly.
const MAX_FRAMES: usize = 3000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub hz: f64,
    /// Average power at the tone over the average power of nearby frequencies.
    pub contrast: f64,
}

/// FFT length for the tone search: the power of two closest to 50 ms of audio.
fn frame_len(rate: f64) -> usize {
    let target = rate * 0.05;
    let up = (target.max(16.0) as usize).next_power_of_two();
    if (up as f64 - target) > (target - (up / 2) as f64) {
        up / 2
    } else {
        up
    }
}

/// Finds the frequency of a tone that is being switched on and off.
///
/// Averaged over the whole recording, a keyed tone puts more power into its frequency than
/// noise does into nearby ones, even when it is buried in each individual frame. Comparing
/// against nearby frequencies rather than the whole spectrum copes with coloured noise, such as
/// a receiver's audio passband. Loudness alone would pick the wrong thing whenever something
/// steady is louder than the Morse (a carrier, a whistle), so a frequency also has to show
/// keying: its 10th-percentile frame power must be well below its 90th.
pub fn find_tone(samples: &[f32], rate: u32) -> Option<Tone> {
    let fs = rate as f64;
    let n = frame_len(fs);
    if samples.len() < 2 * n {
        return None;
    }
    let hop = n / 2;
    let frames = (samples.len() - n) / hop + 1;
    let stride = frames.div_ceil(MAX_FRAMES);
    let lo = ((MIN_TONE_HZ * n as f64 / fs).ceil() as usize).max(1);
    let hi = ((0.45 * fs) * n as f64 / fs).floor() as usize;
    if hi < lo + 2 {
        return None;
    }
    let bins = hi - lo + 1;
    let window: Vec<f64> = (0..n)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / n as f64).cos())
        .collect();
    let mut power: Vec<Vec<f64>> = vec![Vec::with_capacity(frames / stride + 1); bins];
    let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
    for f in (0..frames).step_by(stride) {
        let off = f * hop;
        for i in 0..n {
            re[i] = samples[off + i] as f64 * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        for (b, p) in power.iter_mut().enumerate() {
            let k = lo + b;
            p.push(re[k] * re[k] + im[k] * im[k]);
        }
    }
    let used = power[0].len();
    let mean: Vec<f64> = power
        .iter()
        .map(|p| p.iter().sum::<f64>() / used as f64)
        .collect();
    let depth: Vec<f64> = power
        .iter_mut()
        .map(|p| {
            let p90 = quantile(p, 0.9);
            let p10 = quantile(p, 0.1);
            if p90 > 0.0 {
                (p90 - p10) / p90
            } else {
                0.0
            }
        })
        .collect();
    let top = mean.iter().cloned().fold(0.0, f64::max);
    if !top.is_finite() || top <= 0.0 {
        return None;
    }
    // Hann-windowed frames overlapping by half are not independent; counting half of them is
    // a conservative effective sample size for the standard error of a mean.
    let standard_error = (2.0 / used as f64).sqrt();
    let reach = ((NEIGHBOURHOOD_HZ * n as f64 / fs).round() as usize).max(EXCLUDE_BINS + 2);
    let mut best: Option<(usize, f64)> = None;
    for b in 0..bins {
        let from = b.saturating_sub(reach);
        let to = (b + reach).min(bins - 1);
        let mut near: Vec<f64> = (from..=to)
            .filter(|&k| k.abs_diff(b) > EXCLUDE_BINS)
            .map(|k| mean[k])
            .collect();
        if near.is_empty() {
            continue;
        }
        let local = quantile(&mut near, 0.5).max(top * 1e-12);
        let excess = mean[b] - local;
        if depth[b] < MIN_KEYING_DEPTH
            || excess <= MIN_TONE_SIGNIFICANCE * standard_error * local
            || mean[b] < MIN_SHARE_OF_STRONGEST * top
        {
            continue;
        }
        let contrast = mean[b] / local;
        if best.is_none_or(|(_, c)| contrast > c) {
            best = Some((b, contrast));
        }
    }
    let (b, contrast) = best?;
    // Refine between bins by fitting a parabola through the log power of the peak and its
    // neighbours; with a Hann window this lands within a few percent of a bin.
    let mut hz = (lo + b) as f64 * fs / n as f64;
    if b > 0 && b + 1 < bins {
        let ln = |x: f64| x.max(1e-300).ln();
        let (l, c, r) = (ln(mean[b - 1]), ln(mean[b]), ln(mean[b + 1]));
        let denom = l - 2.0 * c + r;
        if denom < 0.0 {
            let delta = 0.5 * (l - r) / denom;
            if delta.abs() <= 0.5 {
                hz += delta * fs / n as f64;
            }
        }
    }
    Some(Tone { hz, contrast })
}

/// Rate of the complex baseband signal the envelope is computed from.
pub const BASEBAND_RATE: f64 = 2000.0;

/// The recording shifted down so the tone sits at 0 Hz, and decimated.
#[derive(Debug, Clone)]
pub struct Baseband {
    pub i: Vec<f32>,
    pub q: Vec<f32>,
    /// Seconds per baseband sample.
    pub dt: f64,
}

/// Multiplies the audio by a complex oscillator at `hz`, so the tone lands at 0 Hz, then
/// averages each block of samples down to about 2000 per second.
///
/// The block average is a boxcar filter whose nulls sit exactly at multiples of the new sample
/// rate, which are the frequencies that would otherwise fold onto 0 Hz when decimating. That
/// includes the mixing product at twice the tone frequency whenever it lines up with one.
pub fn mix_down(samples: &[f32], rate: u32, hz: f64) -> Baseband {
    let fs = rate as f64;
    let d = ((fs / BASEBAND_RATE).round() as usize).max(1);
    let (sw, cw) = (2.0 * PI * hz / fs).sin_cos();
    let (mut c, mut s) = (1.0f64, 0.0f64);
    let cap = samples.len() / d + 1;
    let (mut out_i, mut out_q) = (Vec::with_capacity(cap), Vec::with_capacity(cap));
    let (mut acc_i, mut acc_q, mut count) = (0.0f64, 0.0f64, 0usize);
    for (n, &x) in samples.iter().enumerate() {
        let x = x as f64;
        acc_i += x * c;
        acc_q -= x * s;
        let next = c * cw - s * sw;
        s = s * cw + c * sw;
        c = next;
        if n % 1024 == 1023 {
            let m = (c * c + s * s).sqrt();
            c /= m;
            s /= m;
        }
        count += 1;
        if count == d {
            out_i.push((acc_i / d as f64) as f32);
            out_q.push((acc_q / d as f64) as f32);
            acc_i = 0.0;
            acc_q = 0.0;
            count = 0;
        }
    }
    Baseband {
        i: out_i,
        q: out_q,
        dt: d as f64 / fs,
    }
}

/// Centred moving average of odd length `len`, treating samples outside the signal as zero.
fn moving_average(x: &[f32], len: usize) -> Vec<f32> {
    let half = len / 2;
    let mut prefix = vec![0.0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        prefix[i + 1] = prefix[i] + *v as f64;
    }
    (0..x.len())
        .map(|i| {
            let a = i.saturating_sub(half);
            let b = (i + half + 1).min(x.len());
            ((prefix[b] - prefix[a]) / len as f64) as f32
        })
        .collect()
}

/// Amplitude envelope of the baseband signal after a triangular low-pass filter about
/// `window` seconds long (two passes of a moving average half that length).
///
/// The filter is symmetric, so a keyed element crosses half its height at the same instants
/// it was keyed: its length survives filtering. A rectangular pulse comes out as a trapezoid
/// whose half-height width is the original width, as long as the pulse is longer than the window.
pub fn envelope(bb: &Baseband, window: f64) -> Vec<f32> {
    let steps = (window / bb.dt / 2.0).round() as usize;
    let len = (steps / 2) * 2 + 1;
    let i = moving_average(&moving_average(&bb.i, len), len);
    let q = moving_average(&moving_average(&bb.q, len), len);
    i.iter()
        .zip(&q)
        .map(|(a, b)| 2.0 * (a * a + b * b).sqrt())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: u32, secs: f64, amp: f64) -> Vec<f32> {
        let n = (secs * rate as f64) as usize;
        (0..n)
            .map(|i| (amp * (2.0 * PI * hz * i as f64 / rate as f64).sin()) as f32)
            .collect()
    }

    #[test]
    fn fft_matches_a_direct_dft() {
        let n = 64;
        let x: Vec<f64> = (0..n).map(|i| ((i * 7 % 13) as f64 - 6.0) / 3.0).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; n]);
        fft(&mut re, &mut im);
        for k in 0..n {
            let (mut dr, mut di) = (0.0, 0.0);
            for (t, v) in x.iter().enumerate() {
                let a = -2.0 * PI * (k * t) as f64 / n as f64;
                dr += v * a.cos();
                di += v * a.sin();
            }
            assert!(
                (re[k] - dr).abs() < 1e-9 && (im[k] - di).abs() < 1e-9,
                "bin {k}"
            );
        }
    }

    #[test]
    fn frame_length_is_about_50_ms() {
        assert_eq!(frame_len(8000.0), 512);
        assert_eq!(frame_len(16000.0), 1024);
        assert_eq!(frame_len(44100.0), 2048);
        assert_eq!(frame_len(48000.0), 2048);
    }

    /// A tone switched on and off every `period` seconds, starting off.
    fn keyed(hz: f64, rate: u32, secs: f64, period: f64) -> Vec<f32> {
        tone(hz, rate, secs, 0.5)
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                if ((i as f64 / rate as f64) / period) as u64 % 2 == 1 {
                    v
                } else {
                    0.0
                }
            })
            .collect()
    }

    #[test]
    fn finds_a_keyed_tone_between_bins() {
        for (hz, rate) in [
            (600.0, 8000),
            (731.0, 44100),
            (1234.5, 48000),
            (440.0, 11025),
        ] {
            let t = find_tone(&keyed(hz, rate, 3.0, 0.2), rate).unwrap();
            assert!(
                (t.hz - hz).abs() < 3.0,
                "wanted {hz} at {rate}, got {}",
                t.hz
            );
        }
    }

    #[test]
    fn prefers_a_keyed_tone_to_a_louder_steady_one() {
        let rate = 8000;
        let steady = tone(1500.0, rate, 3.0, 0.8);
        let morse = keyed(700.0, rate, 3.0, 0.15);
        let mix: Vec<f32> = steady
            .iter()
            .zip(&morse)
            .map(|(a, b)| a + b * 0.25)
            .collect();
        let t = find_tone(&mix, rate).unwrap();
        assert!((t.hz - 700.0).abs() < 3.0, "got {}", t.hz);
    }

    #[test]
    fn finds_nothing_in_silence_a_steady_tone_or_noise() {
        let rate = 8000;
        assert_eq!(find_tone(&vec![0.0; 24000], rate), None);
        assert_eq!(find_tone(&tone(900.0, rate, 3.0, 0.5), rate), None);
        let mut r = crate::rng::Rng::new(9);
        let noise: Vec<f32> = (0..24000).map(|_| (r.gaussian() * 0.1) as f32).collect();
        assert_eq!(find_tone(&noise, rate), None);
        assert_eq!(find_tone(&[0.5; 100], rate), None);
    }

    #[test]
    fn mixing_puts_the_tone_at_dc() {
        let bb = mix_down(&tone(600.0, 8000, 1.0, 0.5), 8000, 600.0);
        assert_eq!(bb.i.len(), 2000);
        assert!((bb.dt - 0.0005).abs() < 1e-12);
        // The mixing product at 1200 Hz survives decimation (folded to -800 Hz), so look
        // after the envelope filter: a steady sine becomes a flat line at its amplitude.
        let env = envelope(&bb, 0.01);
        for (k, v) in env.iter().enumerate().take(1980).skip(20) {
            assert!((v - 0.5).abs() < 0.01, "sample {k}: {v}");
        }
    }

    #[test]
    fn envelope_keeps_element_lengths() {
        // 60 ms on, 60 ms off, at 8 kHz; with a 30 ms filter the half-height crossings
        // should still be 60 ms apart.
        let rate = 8000;
        let audio = keyed(650.0, rate, 1.0, 0.06);
        let bb = mix_down(&audio, rate, 650.0);
        let env = envelope(&bb, 0.03);
        let peak = env.iter().cloned().fold(0.0f32, f32::max);
        let half = peak / 2.0;
        let mut ups = Vec::new();
        for k in 1..env.len() {
            if env[k - 1] < half && env[k] >= half {
                let frac = (half - env[k - 1]) / (env[k] - env[k - 1]);
                ups.push((k as f64 - 1.0 + frac as f64) * bb.dt);
            }
        }
        assert!(ups.len() >= 6, "{} rising edges", ups.len());
        for pair in ups.windows(2) {
            let period = pair[1] - pair[0];
            assert!((period - 0.12).abs() < 0.0015, "period {period}");
        }
        assert!((peak - 0.5).abs() < 0.03, "peak {peak}");
    }
}
