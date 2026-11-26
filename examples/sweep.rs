//! Measures character error rate against signal-to-noise ratio.
//!
//! For each speed and SNR, renders a number of random five-character groups (the way Morse
//! practice is usually sent: no words to guess from) with different noise seeds, decodes
//! them, and compares the text with what was sent.
//!
//!     cargo run --release --example sweep
//!     cargo run --release --example sweep -- 12,20,30 0,-4,-8,-12 20

use dahdit::decode::{decode_audio, Options};
use dahdit::rng::Rng;
use dahdit::synth::{render, Params};
use dahdit::wav::Audio;

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

fn groups(rng: &mut Rng, count: usize) -> String {
    (0..count)
        .map(|_| {
            (0..5)
                .map(|_| ALPHABET[(rng.uniform() * ALPHABET.len() as f64) as usize] as char)
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let sub = prev[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            cur[j] = sub.min(prev[j] + 1).min(cur[j - 1] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn list(arg: Option<&String>, default: &[f64]) -> Vec<f64> {
    match arg {
        Some(s) => s
            .split(',')
            .map(|x| x.trim().parse().expect("a number"))
            .collect(),
        None => default.to_vec(),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let speeds = list(args.first(), &[12.0, 20.0, 30.0]);
    let snrs = list(args.get(1), &[0.0, -3.0, -6.0, -8.0, -10.0, -12.0, -14.0]);
    let trials: u64 = args.get(2).map_or(10, |s| s.parse().expect("a count"));

    print!("| SNR (dB) |");
    for s in &speeds {
        print!(" {s} wpm |");
    }
    println!();
    print!("|---:|");
    for _ in &speeds {
        print!("---:|");
    }
    println!();
    for &snr in &snrs {
        print!("| {snr} |");
        for &wpm in &speeds {
            let (mut errors, mut sent) = (0usize, 0usize);
            for t in 0..trials {
                let mut rng = Rng::new(1000 + t);
                let text = groups(&mut rng, 10);
                let p = Params {
                    wpm,
                    snr_db: Some(snr),
                    seed: 7 + t,
                    ..Params::default()
                };
                let audio = Audio {
                    rate: p.rate,
                    samples: render(&text, &p).unwrap().samples,
                };
                let got = decode_audio(&audio, &Options::default())
                    .map(|r| r.analysis.text)
                    .unwrap_or_default();
                let e = levenshtein(&text, got.trim());
                if e > 0 && std::env::var("SWEEP_SHOW").is_ok() {
                    eprintln!(
                        "{wpm} wpm {snr} dB seed {}:\n  sent {text}\n  got  {}",
                        7 + t,
                        got.trim()
                    );
                }
                errors += e;
                sent += text.chars().count();
            }
            print!(" {:.1}% |", 100.0 * errors as f64 / sent as f64);
        }
        println!();
    }
}
