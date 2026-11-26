//! End-to-end tests: render text as audio, decode the audio, compare. The decoder never sees
//! the timing the synthesiser used, only samples.

use dahdit::decode::{decode_audio, Options, Report};
use dahdit::synth::{render, Params};
use dahdit::wav::{self, Audio};
use std::path::PathBuf;
use std::process::{Command, Output};

const PANGRAM: &str = "PACK MY BOX WITH FIVE DOZEN LIQUOR JUGS";

fn audio(text: &str, p: &Params) -> Audio {
    Audio {
        rate: p.rate,
        samples: render(text, p).unwrap().samples,
    }
}

fn decode(a: &Audio) -> Report {
    decode_audio(a, &Options::default()).unwrap()
}

fn text(text: &str, p: Params) -> String {
    decode(&audio(text, &p)).analysis.text
}

#[test]
fn clean_code_at_5_to_60_wpm() {
    for wpm in [5.0, 10.0, 20.0, 35.0, 50.0, 60.0] {
        let r = decode(&audio(
            PANGRAM,
            &Params {
                wpm,
                ..Params::default()
            },
        ));
        assert_eq!(r.analysis.text, PANGRAM, "{wpm} wpm");
        assert!(
            (r.analysis.wpm - wpm).abs() < 0.02 * wpm,
            "{wpm} wpm measured as {}",
            r.analysis.wpm
        );
    }
}

#[test]
fn any_sample_rate_and_tone() {
    for (rate, tone_hz) in [
        (8000, 600.0),
        (11025, 440.0),
        (16000, 1200.0),
        (44100, 700.0),
        (48000, 2900.0),
    ] {
        let r = decode(&audio(
            PANGRAM,
            &Params {
                rate,
                tone_hz,
                ..Params::default()
            },
        ));
        assert_eq!(r.analysis.text, PANGRAM, "{tone_hz} Hz at {rate}");
        assert!(
            (r.tone_hz - tone_hz).abs() < 3.0,
            "found {} Hz, sent {tone_hz}",
            r.tone_hz
        );
    }
}

#[test]
fn hard_keyed_edges_still_decode() {
    assert_eq!(
        text(
            PANGRAM,
            Params {
                rise_ms: 0.0,
                ..Params::default()
            }
        ),
        PANGRAM
    );
}

#[test]
fn farnsworth_spacing_is_read_as_letters_and_words() {
    let r = decode(&audio(
        PANGRAM,
        &Params {
            wpm: 18.0,
            farnsworth: Some(6.0),
            ..Params::default()
        },
    ));
    assert_eq!(r.analysis.text, PANGRAM);
    let eff = r
        .analysis
        .effective_wpm
        .expect("Farnsworth spacing should be noticed");
    assert!((eff - 6.0).abs() < 0.3, "overall speed {eff}");
    assert!((r.analysis.wpm - 18.0).abs() < 0.4);
}

#[test]
fn noise_at_minus_4_db() {
    for seed in 1..=5 {
        let p = Params {
            snr_db: Some(-4.0),
            seed,
            ..Params::default()
        };
        assert_eq!(text(PANGRAM, p), PANGRAM, "seed {seed}");
    }
}

#[test]
fn slow_code_survives_more_noise() {
    // Longer elements carry more energy: 12 wpm copies at an SNR where 20 wpm starts to fail.
    for seed in 1..=3 {
        let p = Params {
            wpm: 12.0,
            snr_db: Some(-7.0),
            seed,
            ..Params::default()
        };
        assert_eq!(text(PANGRAM, p), PANGRAM, "seed {seed}");
    }
}

#[test]
fn uneven_hand_sent_timing() {
    for seed in 1..=5 {
        let p = Params {
            jitter: 0.12,
            seed,
            ..Params::default()
        };
        assert_eq!(text(PANGRAM, p), PANGRAM, "seed {seed}");
    }
}

#[test]
fn speed_that_changes_through_the_message() {
    let t = "NOW IS THE TIME FOR ALL GOOD MEN TO COME TO THE AID OF THE PARTY";
    for (from, to) in [(10.0, 40.0), (40.0, 10.0)] {
        let p = Params {
            wpm: from,
            end_wpm: Some(to),
            ..Params::default()
        };
        assert_eq!(text(t, p), t, "{from} to {to} wpm");
    }
}

#[test]
fn signal_that_fades_by_16_db() {
    let p = Params {
        fade_to: Some(0.16),
        snr_db: Some(10.0),
        ..Params::default()
    };
    assert_eq!(text(PANGRAM, p), PANGRAM);
}

#[test]
fn a_louder_steady_carrier_does_not_capture_the_decoder() {
    let rate = 8000;
    let morse = audio(
        PANGRAM,
        &Params {
            tone_hz: 700.0,
            amplitude: 0.2,
            ..Params::default()
        },
    );
    let samples: Vec<f32> = morse
        .samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            v + 0.6 * (2.0 * std::f64::consts::PI * 1500.0 * i as f64 / rate as f64).sin() as f32
        })
        .collect();
    let r = decode(&Audio { rate, samples });
    assert!(
        (r.tone_hz - 700.0).abs() < 3.0,
        "locked on to {} Hz",
        r.tone_hz
    );
    assert_eq!(r.analysis.text, PANGRAM);
}

#[test]
fn two_signals_tone_picks_which_one() {
    let a = audio(
        "FIRST SIGNAL",
        &Params {
            tone_hz: 500.0,
            ..Params::default()
        },
    );
    let b = audio(
        "SECOND ONE HERE",
        &Params {
            tone_hz: 1300.0,
            wpm: 25.0,
            ..Params::default()
        },
    );
    let n = a.samples.len().max(b.samples.len());
    let get = |v: &Vec<f32>, i: usize| v.get(i).copied().unwrap_or(0.0);
    let mix = Audio {
        rate: 8000,
        samples: (0..n)
            .map(|i| 0.5 * (get(&a.samples, i) + get(&b.samples, i)))
            .collect(),
    };
    let pick = |hz: f64| {
        decode_audio(
            &mix,
            &Options {
                tone_hz: Some(hz),
                wpm: None,
            },
        )
        .unwrap()
        .analysis
        .text
    };
    assert_eq!(pick(500.0), "FIRST SIGNAL");
    assert_eq!(pick(1300.0), "SECOND ONE HERE");
}

#[test]
fn long_pause_between_transmissions() {
    let p = Params::default();
    let mut samples = audio("CQ CQ", &p).samples;
    samples.extend(vec![0.0; 8000 * 4]);
    samples.extend(audio("CQ CQ", &p).samples);
    assert_eq!(
        decode(&Audio {
            rate: 8000,
            samples
        })
        .analysis
        .text,
        "CQ CQ CQ CQ"
    );
}

#[test]
fn prosigns_and_punctuation() {
    let t = "QTH? 73, <SK>";
    assert_eq!(text(t, Params::default()), "QTH? 73, <SK>");
}

#[test]
fn stereo_float_wav_with_the_signal_in_one_channel() {
    let mono = audio(
        PANGRAM,
        &Params {
            rate: 44100,
            ..Params::default()
        },
    );
    let mut data = Vec::new();
    for s in &mono.samples {
        data.extend_from_slice(&s.to_le_bytes());
        data.extend_from_slice(&0.0f32.to_le_bytes());
    }
    let mut bytes = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&44100u32.to_le_bytes());
    bytes.extend_from_slice(&(44100u32 * 8).to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&data);
    let parsed = wav::parse(&bytes).unwrap();
    assert_eq!(parsed.rate, 44100);
    assert_eq!(decode(&parsed).analysis.text, PANGRAM);
}

#[test]
fn forced_speed_settles_what_timing_alone_cannot() {
    // Three dahs with letter gaps between them are three equal marks separated by gaps as long
    // as the marks: by timing alone, that is an S sent three times slower.
    let a = audio("TTT", &Params::default());
    assert_eq!(decode(&a).analysis.text, "S");
    let r = decode_audio(
        &a,
        &Options {
            tone_hz: None,
            wpm: Some(20.0),
        },
    )
    .unwrap();
    assert_eq!(r.analysis.text, "TTT");
}

#[test]
fn nothing_to_decode() {
    let silence = Audio {
        rate: 8000,
        samples: vec![0.0; 24000],
    };
    assert!(decode_audio(&silence, &Options::default())
        .unwrap_err()
        .contains("no keyed tone"));
    // Computed in single precision on purpose: the phase wobbles a little, which leaves tiny
    // spurs that flicker from frame to frame, exactly the kind of thing that must not count.
    let steady: Vec<f32> = (0..24000).map(|i| 0.5 * (i as f32 * 0.4).sin()).collect();
    let steady = Audio {
        rate: 8000,
        samples: steady,
    };
    assert!(decode_audio(&steady, &Options::default()).is_err());
    let empty = Audio {
        rate: 8000,
        samples: vec![],
    };
    assert!(decode_audio(&empty, &Options::default())
        .unwrap_err()
        .contains("empty"));
}

// ---- the command-line program ----

fn dahdit(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dahdit"))
        .args(args)
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A scratch directory unique to one test, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dahdit-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn path(&self, file: &str) -> String {
        self.0.join(file).to_string_lossy().into_owned()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn cli_encode_then_decode() {
    let dir = Scratch::new("roundtrip");
    let wav = dir.path("cq.wav");
    let o = dahdit(&[
        "encode",
        "CQ CQ DE TEST",
        "--wpm",
        "25",
        "--snr",
        "6",
        "-o",
        &wav,
    ]);
    assert!(o.status.success(), "{}", stderr(&o));
    let o = dahdit(&["decode", "-v", &wav]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(&o), "CQ CQ DE TEST\n");
    let report = stderr(&o);
    assert!(report.contains("tone      600."), "{report}");
    assert!(report.contains("speed     25."), "{report}");
}

#[test]
fn cli_trace_lists_every_character() {
    let dir = Scratch::new("trace");
    let wav = dir.path("hi.wav");
    assert!(dahdit(&["encode", "HI", "-o", &wav]).status.success());
    let out = stdout(&dahdit(&["decode", "--trace", &wav]));
    let lines: Vec<&str> = out.lines().collect();
    assert!(
        lines[0].contains("time") && lines[0].contains("gap after"),
        "{out}"
    );
    assert!(
        lines[1].contains("  H  ") && lines[1].contains("...."),
        "{out}"
    );
    assert!(
        lines[2].contains("  I  ") && lines[2].contains(".."),
        "{out}"
    );
    assert_eq!(lines.last(), Some(&"HI"));
}

#[test]
fn cli_writes_wav_to_stdout() {
    let o = dahdit(&["encode", "-o", "-", "E"]);
    assert!(o.status.success());
    let a = wav::parse(&o.stdout).unwrap();
    assert_eq!(a.rate, 8000);
    // 0.3 s lead, a 60 ms dit, 0.3 s tail.
    assert!((a.samples.len() as i64 - 5280).abs() <= 1);
}

#[test]
fn cli_text_mode_and_dots() {
    let o = dahdit(&["encode", "SOS", "73"]);
    assert_eq!(stdout(&o), "... --- ... / --... ...--\n");
    let dir = Scratch::new("text");
    let f = dir.path("msg.txt");
    std::fs::write(&f, "-- --- .-. ... . / -.-. --- -.. .\n").unwrap();
    let o = dahdit(&["decode", "--text", &f]);
    assert_eq!(stdout(&o), "MORSE CODE\n");
}

#[test]
fn cli_table_lists_prosigns() {
    let out = stdout(&dahdit(&["table"]));
    assert!(out.contains("<SOS> ...---..."));
    assert!(out.lines().next().unwrap().starts_with("A     .-"));
}

#[test]
fn cli_exit_codes() {
    assert_eq!(dahdit(&["--help"]).status.code(), Some(0));
    assert!(stdout(&dahdit(&["--help"])).contains("Usage:"));
    assert_eq!(dahdit(&["--version"]).status.code(), Some(0));
    // Usage errors: 2.
    assert_eq!(dahdit(&[]).status.code(), Some(2));
    assert_eq!(dahdit(&["transmogrify"]).status.code(), Some(2));
    assert_eq!(
        dahdit(&["decode", "--bogus", "x.wav"]).status.code(),
        Some(2)
    );
    assert_eq!(
        dahdit(&["decode", "--wpm", "fast", "x.wav"]).status.code(),
        Some(2)
    );
    assert_eq!(
        dahdit(&["encode", "--wpm", "25", "HI"]).status.code(),
        Some(2),
        "--wpm needs -o"
    );
    assert_eq!(
        dahdit(&["encode", "--farnsworth", "30", "-o", "-", "HI"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(dahdit(&["table", "extra"]).status.code(), Some(2));
    // Input errors: 1.
    let dir = Scratch::new("exit");
    let missing = dir.path("missing.wav");
    let o = dahdit(&["decode", &missing]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("cannot read"));
    let junk = dir.path("junk.wav");
    std::fs::write(&junk, b"definitely not audio").unwrap();
    let o = dahdit(&["decode", &junk]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("not a WAV file"));
    let silent = dir.path("silent.wav");
    std::fs::write(&silent, wav::write_pcm16(8000, &vec![0.0; 16000])).unwrap();
    let o = dahdit(&["decode", &silent]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("no keyed tone"));
    assert_eq!(dahdit(&["encode", "50%"]).status.code(), Some(1));
    // A bad option is a usage error even when the text is unsendable too.
    assert_eq!(
        dahdit(&["encode", "--wpm", "fast", "-o", "-", "50%"])
            .status
            .code(),
        Some(2)
    );
}
