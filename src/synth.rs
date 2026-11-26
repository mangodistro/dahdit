//! Text to Morse audio.
//!
//! Besides clean code, this can produce the kinds of trouble the decoder has to cope with:
//! white noise at a stated signal-to-noise ratio, random timing error, a speed that changes
//! through the message, and a signal that fades. All of it is seeded, so a given set of
//! parameters always produces the same file.

use crate::morse::{self, Symbol};
use crate::rng::Rng;
use std::f64::consts::PI;

#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// Character speed in words per minute; a dit lasts 1.2/wpm seconds.
    pub wpm: f64,
    /// Overall speed with Farnsworth spacing: characters at `wpm`, gaps stretched to slow
    /// the whole message down to this.
    pub farnsworth: Option<f64>,
    pub tone_hz: f64,
    pub rate: u32,
    /// Time for each edge to rise or fall, in milliseconds. Hard edges click.
    pub rise_ms: f64,
    /// Peak amplitude of the tone, before any noise.
    pub amplitude: f64,
    /// Signal-to-noise ratio in a 2500 Hz bandwidth, in dB.
    pub snr_db: Option<f64>,
    /// Standard deviation of each element's length, as a fraction of its nominal length.
    pub jitter: f64,
    /// Character speed at the end of the message; it changes linearly from `wpm`.
    pub end_wpm: Option<f64>,
    /// Amplitude at the end of the message as a fraction of the start; changes linearly.
    pub fade_to: Option<f64>,
    pub seed: u64,
    /// Silence before and after the message, in seconds.
    pub lead: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            wpm: 20.0,
            farnsworth: None,
            tone_hz: 600.0,
            rate: 8000,
            rise_ms: 5.0,
            amplitude: 0.5,
            snr_db: None,
            jitter: 0.0,
            end_wpm: None,
            fade_to: None,
            seed: 1,
            lead: 0.3,
        }
    }
}

impl Params {
    pub fn validate(&self) -> Result<(), String> {
        let speed = |name: &str, v: f64| {
            if (1.0..=100.0).contains(&v) {
                Ok(())
            } else {
                Err(format!("{name} must be between 1 and 100 wpm, not {v}"))
            }
        };
        speed("speed", self.wpm)?;
        if let Some(s) = self.farnsworth {
            speed("Farnsworth speed", s)?;
            if s > self.wpm {
                return Err(format!(
                    "Farnsworth speed ({s}) must not be faster than the character speed ({})",
                    self.wpm
                ));
            }
        }
        if let Some(e) = self.end_wpm {
            speed("drift speed", e)?;
        }
        if !(1000..=384_000).contains(&self.rate) {
            return Err(format!(
                "sample rate must be between 1000 and 384000 Hz, not {}",
                self.rate
            ));
        }
        let top = 0.45 * self.rate as f64;
        if !(100.0..=top).contains(&self.tone_hz) {
            return Err(format!(
                "tone must be between 100 Hz and 45% of the sample rate ({top:.0} Hz), not {}",
                self.tone_hz
            ));
        }
        if !(0.0..=50.0).contains(&self.rise_ms) {
            return Err(format!(
                "rise time must be between 0 and 50 ms, not {}",
                self.rise_ms
            ));
        }
        if !(0.0..=0.5).contains(&self.jitter) {
            return Err(format!(
                "jitter must be between 0 and 50%, not {}%",
                self.jitter * 100.0
            ));
        }
        if !(self.amplitude > 0.0 && self.amplitude <= 1.0) {
            return Err("amplitude must be above 0 and at most 1".to_string());
        }
        if let Some(f) = self.fade_to {
            if !(0.0..=1.0).contains(&f) {
                return Err("fade must be between 0 and 1".to_string());
            }
        }
        if let Some(snr) = self.snr_db {
            if !(-60.0..=100.0).contains(&snr) {
                return Err(format!("SNR must be between -60 and 100 dB, not {snr}"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Element {
    Dit,
    Dah,
    /// Between the elements of one character.
    Intra,
    /// Between characters.
    Letter,
    /// Between words.
    Word,
}

impl Element {
    fn units(self) -> f64 {
        match self {
            Element::Dit | Element::Intra => 1.0,
            Element::Dah | Element::Letter => 3.0,
            Element::Word => 7.0,
        }
    }

    pub fn is_mark(self) -> bool {
        matches!(self, Element::Dit | Element::Dah)
    }
}

/// The marks and gaps that send `words`, in order.
pub fn elements(words: &[Vec<Symbol>]) -> Vec<Element> {
    let mut out = Vec::new();
    for (wi, word) in words.iter().enumerate() {
        if wi > 0 {
            out.push(Element::Word);
        }
        for (si, sym) in word.iter().enumerate() {
            if si > 0 {
                out.push(Element::Letter);
            }
            for (ci, c) in sym.code.chars().enumerate() {
                if ci > 0 {
                    out.push(Element::Intra);
                }
                out.push(if c == '.' { Element::Dit } else { Element::Dah });
            }
        }
    }
    out
}

/// Length in seconds of each element.
///
/// Farnsworth spacing follows the ARRL definition: with character speed c and overall speed s,
/// the extra time per standard word is ta = (60c - 37.2s) / (sc) seconds, split 3/19 to each
/// letter gap and 7/19 to each word gap.
pub fn durations(elements: &[Element], p: &Params, rng: &mut Rng) -> Vec<f64> {
    let n = elements.len();
    elements
        .iter()
        .enumerate()
        .map(|(i, &e)| {
            let progress = if n > 1 {
                i as f64 / (n - 1) as f64
            } else {
                0.0
            };
            let c = match p.end_wpm {
                Some(end) => p.wpm + (end - p.wpm) * progress,
                None => p.wpm,
            };
            let nominal = match (e, p.farnsworth) {
                (Element::Letter | Element::Word, Some(s)) if s < p.wpm => {
                    let s = s * c / p.wpm; // a drifting sender drifts in both speeds
                    let ta = (60.0 * c - 37.2 * s) / (s * c);
                    ta * e.units() / 19.0
                }
                _ => 1.2 / c * e.units(),
            };
            if p.jitter > 0.0 {
                nominal * (1.0 + p.jitter * rng.gaussian()).max(0.25)
            } else {
                nominal
            }
        })
        .collect()
}

/// Rises from 0 to 1 over `rise` seconds, centred on x = 0: the integral of a Hann window.
/// Centring it keeps the half-amplitude point on the nominal edge, so element lengths
/// measured at half height are the nominal ones.
fn edge(x: f64, rise: f64) -> f64 {
    if rise <= 0.0 {
        return if x >= 0.0 { 1.0 } else { 0.0 };
    }
    if x <= -rise / 2.0 {
        0.0
    } else if x >= rise / 2.0 {
        1.0
    } else {
        let p = (x + rise / 2.0) / rise;
        p - (2.0 * PI * p).sin() / (2.0 * PI)
    }
}

#[derive(Debug, Clone)]
pub struct Rendered {
    pub samples: Vec<f32>,
    /// Start and end of each mark in seconds, at half amplitude.
    pub marks: Vec<(f64, f64)>,
}

/// Renders text as Morse audio.
pub fn render(text: &str, p: &Params) -> Result<Rendered, String> {
    p.validate()?;
    let words = morse::parse_text(text)?;
    if words.is_empty() {
        return Err("nothing to send".to_string());
    }
    let els = elements(&words);
    let mut rng = Rng::new(p.seed);
    let lengths = durations(&els, p, &mut rng);
    let mut t = p.lead;
    let mut marks = Vec::new();
    for (e, len) in els.iter().zip(&lengths) {
        if e.is_mark() {
            marks.push((t, t + len));
        }
        t += len;
    }
    let fs = p.rate as f64;
    let n = ((t + p.lead) * fs).ceil() as usize;
    let rise = p.rise_ms / 1000.0;
    let mut env = vec![0.0f64; n];
    for &(a, b) in &marks {
        let from = ((a - rise / 2.0) * fs).floor().max(0.0) as usize;
        let to = (((b + rise / 2.0) * fs).ceil() as usize + 1).min(n);
        for (i, v) in env.iter_mut().enumerate().take(to).skip(from) {
            let x = i as f64 / fs;
            *v += edge(x - a, rise) - edge(x - b, rise);
        }
    }
    let (first, last) = (marks[0].0, marks[marks.len() - 1].1);
    let fade = |x: f64| match p.fade_to {
        Some(f) if last > first => 1.0 + (f - 1.0) * ((x - first) / (last - first)).clamp(0.0, 1.0),
        _ => 1.0,
    };
    let w = 2.0 * PI * p.tone_hz / fs;
    let mut out: Vec<f64> = (0..n)
        .map(|i| p.amplitude * fade(i as f64 / fs) * env[i] * (w * i as f64).sin())
        .collect();
    if let Some(snr) = p.snr_db {
        // Noise power in 2500 Hz is the reference used by weak-signal amateur software. White
        // noise spreads its power evenly up to fs/2, so the sample variance is scaled by
        // (fs/2)/2500. Defining it this way makes --snr mean the same thing at any sample rate.
        let signal = p.amplitude * p.amplitude / 2.0;
        let sigma = (signal * (fs / 2.0) / (2500.0 * 10f64.powf(snr / 10.0))).sqrt();
        let mut noise = Rng::new(p.seed ^ 0x6E6F_6973_6521);
        for v in out.iter_mut() {
            *v += sigma * noise.gaussian();
        }
    }
    let peak = out.iter().fold(0.0f64, |m, v| m.max(v.abs()));
    let scale = if peak > 0.99 { 0.99 / peak } else { 1.0 };
    Ok(Rendered {
        samples: out.iter().map(|v| (v * scale) as f32).collect(),
        marks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<Vec<Symbol>> {
        morse::parse_text(text).unwrap()
    }

    #[test]
    fn paris_is_fifty_units() {
        // The standard word: PARIS plus its word gap is 50 dits, which defines wpm.
        let els = elements(&words("PARIS PARIS"));
        let mut rng = Rng::new(1);
        let p = Params {
            wpm: 12.0,
            ..Params::default()
        };
        let total: f64 = durations(&els, &p, &mut rng).iter().sum();
        // Two words and one word gap: 2 * 43 + 7 = 93 units.
        assert!((total - 93.0 * 0.1).abs() < 1e-9, "{total}");
    }

    #[test]
    fn farnsworth_stretches_only_the_gaps() {
        let els = elements(&words("PARIS PARIS"));
        let p = Params {
            wpm: 18.0,
            farnsworth: Some(5.0),
            ..Params::default()
        };
        let d = durations(&els, &p, &mut Rng::new(1));
        let dit = 1.2 / 18.0;
        let ta = (60.0 * 18.0 - 37.2 * 5.0) / (5.0 * 18.0);
        for (e, len) in els.iter().zip(&d) {
            let want = match e {
                Element::Dit | Element::Intra => dit,
                Element::Dah => 3.0 * dit,
                Element::Letter => 3.0 * ta / 19.0,
                Element::Word => 7.0 * ta / 19.0,
            };
            assert!((len - want).abs() < 1e-12);
        }
        // One PARIS plus its word gap takes 60/5 = 12 s at 5 wpm overall.
        let first_word: f64 = els
            .iter()
            .zip(&d)
            .take_while(|(e, _)| **e != Element::Word)
            .map(|(_, l)| l)
            .sum();
        let word_gap = d[els.iter().position(|e| *e == Element::Word).unwrap()];
        assert!(
            (first_word + word_gap - 12.0).abs() < 1e-9,
            "{}",
            first_word + word_gap
        );
    }

    #[test]
    fn drift_changes_speed_linearly() {
        let els = elements(&words("EEEEEEEEEE"));
        let p = Params {
            wpm: 10.0,
            end_wpm: Some(30.0),
            ..Params::default()
        };
        let d = durations(&els, &p, &mut Rng::new(1));
        assert!((d[0] - 0.12).abs() < 1e-12);
        assert!((d[d.len() - 1] - 0.04).abs() < 1e-12);
    }

    #[test]
    fn jitter_is_seeded_and_bounded() {
        let els = elements(&words("JITTER TEST"));
        let p = Params {
            jitter: 0.5,
            ..Params::default()
        };
        let a = durations(&els, &p, &mut Rng::new(5));
        let b = durations(&els, &p, &mut Rng::new(5));
        assert_eq!(a, b);
        let nominal = durations(&els, &Params::default(), &mut Rng::new(5));
        assert!(a.iter().zip(&nominal).all(|(x, n)| *x >= 0.25 * n - 1e-12));
        assert!(a.iter().zip(&nominal).any(|(x, n)| (x - n).abs() > 0.1 * n));
    }

    #[test]
    fn edges_are_centred_on_the_nominal_time() {
        assert_eq!(edge(0.0, 0.005), 0.5);
        assert_eq!(edge(-0.003, 0.005), 0.0);
        assert_eq!(edge(0.003, 0.005), 1.0);
        assert!((edge(0.001, 0.005) + edge(-0.001, 0.005) - 1.0).abs() < 1e-12);
        assert_eq!(edge(-1e-9, 0.0), 0.0);
        assert_eq!(edge(0.0, 0.0), 1.0);
    }

    #[test]
    fn rendered_audio_has_the_right_shape() {
        let p = Params {
            wpm: 20.0,
            rate: 8000,
            lead: 0.5,
            ..Params::default()
        };
        let r = render("E", &p).unwrap();
        assert_eq!(r.marks.len(), 1);
        assert!((r.marks[0].0 - 0.5).abs() < 1e-12 && (r.marks[0].1 - 0.56).abs() < 1e-12);
        assert!(
            (r.samples.len() as i64 - 8480).abs() <= 1,
            "{}",
            r.samples.len()
        );
        // Silent before the edge starts, full amplitude in the middle of the dit.
        assert!(r.samples[..3980].iter().all(|v| *v == 0.0));
        let mid: f32 = r.samples[4200..4300]
            .iter()
            .fold(0.0, |m, v| m.max(v.abs()));
        assert!((mid - 0.5).abs() < 0.01, "{mid}");
    }

    #[test]
    fn noise_matches_the_requested_snr() {
        // Quiet enough that the noise never needs scaling down to avoid clipping.
        let p = Params {
            snr_db: Some(0.0),
            rate: 16000,
            amplitude: 0.05,
            ..Params::default()
        };
        let r = render("E", &p).unwrap();
        // Before the dit there is only noise. The part of it in 2500 Hz of the file's 8 kHz
        // band should have the tone's power, 0.05^2 / 2.
        let noise: Vec<f64> = r.samples[..4000].iter().map(|&v| v as f64).collect();
        let var = noise.iter().map(|v| v * v).sum::<f64>() / noise.len() as f64;
        let in_band = var * 2500.0 / 8000.0;
        assert!((in_band / 0.00125 - 1.0).abs() < 0.08, "{in_band}");
    }

    #[test]
    fn loud_noise_is_scaled_down_not_clipped() {
        let p = Params {
            snr_db: Some(-20.0),
            ..Params::default()
        };
        let r = render("TEST", &p).unwrap();
        let peak = r.samples.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak <= 0.99 + 1e-6 && peak > 0.9);
    }

    #[test]
    fn fade_reduces_amplitude_towards_the_end() {
        let p = Params {
            fade_to: Some(0.25),
            ..Params::default()
        };
        let r = render("TTTTT", &p).unwrap();
        let peak_in = |(a, b): (f64, f64)| {
            let (i, j) = ((a * 8000.0) as usize, (b * 8000.0) as usize);
            r.samples[i..j].iter().fold(0.0f32, |m, v| m.max(v.abs()))
        };
        let first = peak_in(r.marks[0]);
        let last = peak_in(r.marks[4]);
        assert!((first - 0.5).abs() < 0.03, "{first}");
        assert!((last / first - 0.3).abs() < 0.08, "{last} vs {first}");
    }

    #[test]
    fn rejects_bad_parameters() {
        let bad = [
            Params {
                wpm: 0.5,
                ..Params::default()
            },
            Params {
                farnsworth: Some(25.0),
                ..Params::default()
            },
            Params {
                tone_hz: 3700.0,
                ..Params::default()
            },
            Params {
                tone_hz: 50.0,
                ..Params::default()
            },
            Params {
                rate: 500,
                ..Params::default()
            },
            Params {
                jitter: 0.6,
                ..Params::default()
            },
            Params {
                rise_ms: -1.0,
                ..Params::default()
            },
        ];
        for p in bad {
            assert!(render("E", &p).is_err(), "{p:?}");
        }
        assert!(render("   ", &Params::default()).is_err());
        assert!(render("A~", &Params::default()).is_err());
    }
}
