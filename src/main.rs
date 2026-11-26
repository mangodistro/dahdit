use dahdit::{decode, morse, synth, wav};
use std::collections::HashMap;
use std::io::{IsTerminal, Read, Write};
use std::process::ExitCode;

const HELP: &str = "\
dahdit - decode Morse code from a WAV recording, or encode text as Morse audio

Usage:
  dahdit decode [options] [FILE]     read a WAV file ('-' or nothing: standard input), print the text
  dahdit encode [options] [TEXT...]  print TEXT as dots and dashes, or write it as audio with -o
  dahdit table                       list every symbol dahdit can send and recognise

Decode options:
  --tone HZ        demodulate at HZ instead of searching for the keyed tone
  --wpm N          assume a character speed of N words per minute instead of measuring it
  --text           the input is dots and dashes ('.-- ..'), not audio
  --trace          also print every character with its element lengths, measured in dits
  -v, --verbose    report the tone, speed, filter width and contrast on standard error

Encode options:
  -o, --output FILE  write 16-bit mono WAV to FILE ('-' for standard output)
  --wpm N            character speed, default 20
  --farnsworth N     stretch the gaps so the overall speed is N wpm (N no more than --wpm)
  --tone HZ          tone frequency, default 600
  --rate HZ          sample rate, default 8000
  --rise MS          edge rise and fall time in milliseconds, default 5
  --snr DB           add white noise: signal-to-noise ratio in a 2500 Hz bandwidth
  --jitter PCT       vary each element's length at random, PCT percent standard deviation
  --drift N          change the character speed steadily to N wpm by the end of the message
  --seed N           seed for --snr and --jitter, default 1

Text can include prosigns in angle brackets, sent without letter gaps: <SK>, <AR>, <BT>.

Exit status: 0 success, 1 unreadable input or no Morse found, 2 usage error.
";

enum Failure {
    /// The command line is wrong: exit status 2.
    Usage(String),
    /// The input could not be read or decoded: exit status 1.
    Input(String),
}

use Failure::{Input, Usage};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Usage(m)) => {
            eprintln!("dahdit: {m}");
            eprintln!("Try 'dahdit --help' for more information.");
            ExitCode::from(2)
        }
        Err(Input(m)) => {
            eprintln!("dahdit: {m}");
            ExitCode::from(1)
        }
    }
}

fn run(args: &[String]) -> Result<(), Failure> {
    let Some(cmd) = args.first() else {
        return Err(Usage(
            "missing command: decode, encode or table".to_string(),
        ));
    };
    let rest = &args[1..];
    match cmd.as_str() {
        "decode" => decode_cmd(rest),
        "encode" => encode_cmd(rest),
        "table" => {
            parse(rest, &[], &[])?.expect_no_positional("table")?;
            emit(table().as_bytes())
        }
        "-h" | "--help" | "help" => emit(HELP.as_bytes()),
        "-V" | "--version" => emit(format!("dahdit {}\n", env!("CARGO_PKG_VERSION")).as_bytes()),
        other => Err(Usage(format!("unknown command '{other}'"))),
    }
}

/// Writes to standard output. A closed pipe (`dahdit ... | head`) is not an error.
fn emit(bytes: &[u8]) -> Result<(), Failure> {
    let mut out = std::io::stdout().lock();
    match out.write_all(bytes).and_then(|_| out.flush()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
            Err(Input(format!("cannot write output: {e}")))
        }
        _ => Ok(()),
    }
}

struct Parsed {
    positional: Vec<String>,
    values: HashMap<&'static str, String>,
    flags: Vec<&'static str>,
}

impl Parsed {
    fn flag(&self, name: &str) -> bool {
        self.flags.contains(&name)
    }

    fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>, Failure> {
        match self.values.get(name) {
            None => Ok(None),
            Some(v) => v
                .parse::<T>()
                .map(Some)
                .map_err(|_| Usage(format!("{name} needs a number, not '{v}'"))),
        }
    }

    fn expect_no_positional(&self, cmd: &str) -> Result<(), Failure> {
        match self.positional.first() {
            Some(p) => Err(Usage(format!("{cmd} takes no arguments, got '{p}'"))),
            None => Ok(()),
        }
    }
}

/// Splits arguments into positionals, options with values and flags. Each option is listed as
/// its canonical name followed by any aliases. `--name=value` and `--name value` both work,
/// and `--` ends option parsing.
fn parse(
    args: &[String],
    with_value: &[&[&'static str]],
    flags: &[&[&'static str]],
) -> Result<Parsed, Failure> {
    let canonical = |table: &[&[&'static str]], name: &str| {
        table
            .iter()
            .find(|names| names.contains(&name))
            .map(|names| names[0])
    };
    let mut p = Parsed {
        positional: Vec::new(),
        values: HashMap::new(),
        flags: Vec::new(),
    };
    let mut i = 0;
    let mut options_done = false;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if options_done || arg == "-" || !arg.starts_with('-') {
            p.positional.push(arg.clone());
            continue;
        }
        if arg == "--" {
            options_done = true;
            continue;
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (arg.as_str(), None),
        };
        if let Some(key) = canonical(with_value, name) {
            let value = match inline {
                Some(v) => v,
                None => {
                    let v = args
                        .get(i)
                        .ok_or_else(|| Usage(format!("{name} needs a value")))?;
                    i += 1;
                    v.clone()
                }
            };
            p.values.insert(key, value);
        } else if let Some(key) = canonical(flags, name) {
            if inline.is_some() {
                return Err(Usage(format!("{name} does not take a value")));
            }
            p.flags.push(key);
        } else {
            return Err(Usage(format!("unknown option '{name}'")));
        }
    }
    Ok(p)
}

/// Reads a named file, or standard input for `-` or no name at all.
fn read_input(path: Option<&str>, what: &str) -> Result<(String, Vec<u8>), Failure> {
    match path {
        Some(p) if p != "-" => std::fs::read(p)
            .map(|b| (p.to_string(), b))
            .map_err(|e| Input(format!("cannot read {p}: {e}"))),
        _ => {
            let stdin = std::io::stdin();
            if path.is_none() && stdin.is_terminal() {
                return Err(Usage(format!("no input: give {what}, or pipe it in")));
            }
            let mut buf = Vec::new();
            stdin
                .lock()
                .read_to_end(&mut buf)
                .map_err(|e| Input(format!("cannot read standard input: {e}")))?;
            Ok(("standard input".to_string(), buf))
        }
    }
}

fn decode_cmd(args: &[String]) -> Result<(), Failure> {
    let p = parse(
        args,
        &[&["--tone"], &["--wpm"]],
        &[&["--text"], &["--trace"], &["--verbose", "-v"]],
    )?;
    if p.positional.len() > 1 {
        return Err(Usage("decode reads one file at a time".to_string()));
    }
    // Check the options before reading anything, so a typo is reported as a typo.
    let tone_hz: Option<f64> = p.number("--tone")?;
    let wpm: Option<f64> = p.number("--wpm")?;
    if let Some(w) = wpm {
        if !(1.0..=100.0).contains(&w) {
            return Err(Usage("--wpm must be between 1 and 100".to_string()));
        }
    }
    if p.flag("--text") {
        for opt in ["--tone", "--wpm"] {
            if p.values.contains_key(opt) {
                return Err(Usage(format!(
                    "{opt} applies to audio, not to --text input"
                )));
            }
        }
    }
    let (name, bytes) = read_input(p.positional.first().map(String::as_str), "a WAV file")?;

    if p.flag("--text") {
        let text =
            String::from_utf8(bytes).map_err(|_| Input(format!("{name} is not UTF-8 text")))?;
        let out = morse::decode_text(&text).map_err(|e| Input(format!("{name}: {e}")))?;
        return emit(format!("{out}\n").as_bytes());
    }

    let audio = wav::parse(&bytes).map_err(|e| Input(format!("{name}: {e}")))?;
    if let Some(t) = tone_hz {
        let nyquist = audio.rate as f64 / 2.0;
        if !(t > 0.0 && t < nyquist) {
            return Err(Usage(format!(
                "--tone must be between 0 and {nyquist:.0} Hz for this file"
            )));
        }
    }
    let report = decode::decode_audio(&audio, &decode::Options { tone_hz, wpm })
        .map_err(|e| Input(format!("{name}: {e}")))?;
    let a = &report.analysis;
    if p.flag("--verbose") {
        eprintln!("{}", summary(&report));
    }
    let mut out = String::new();
    if p.flag("--trace") {
        out.push_str(&decode::trace(&a.chars));
        out.push('\n');
    }
    out.push_str(a.text.trim_end());
    out.push('\n');
    emit(out.as_bytes())
}

fn summary(r: &decode::Report) -> String {
    let a = &r.analysis;
    let speed = match a.effective_wpm {
        Some(e) => format!(
            "{:.1} wpm characters, {:.1} wpm overall (Farnsworth spacing)",
            a.wpm, e
        ),
        None => format!("{:.1} wpm", a.wpm),
    };
    let mut notes = Vec::new();
    match a.unknown() {
        0 => {}
        1 => notes.push("1 code not in the table".to_string()),
        n => notes.push(format!("{n} codes not in the table")),
    }
    match a.split() {
        0 => {}
        n => notes.push(format!("{n} characters split from run-together codes")),
    }
    let chars = a.chars.len();
    let mut s = format!(
        "tone      {:.1} Hz\nspeed     {}\nfilter    {:.1} ms\ncontrast  {:.0} dB\nread      {} marks as {} character{}",
        r.tone_hz,
        speed,
        r.window * 1000.0,
        r.contrast_db,
        a.marks,
        chars,
        if chars == 1 { "" } else { "s" }
    );
    if !notes.is_empty() {
        s.push_str("; ");
        s.push_str(&notes.join(", "));
    }
    s
}

fn encode_cmd(args: &[String]) -> Result<(), Failure> {
    let audio_opts: &[&[&'static str]] = &[
        &["--wpm"],
        &["--farnsworth"],
        &["--tone"],
        &["--rate"],
        &["--rise"],
        &["--snr"],
        &["--jitter"],
        &["--drift"],
        &["--seed"],
    ];
    let mut with_value: Vec<&[&'static str]> = vec![&["--output", "-o"]];
    with_value.extend_from_slice(audio_opts);
    let p = parse(args, &with_value, &[])?;
    // Options first, so a typo is reported as a typo whatever the text says.
    let output = p.values.get("--output");
    let params = match output {
        None => {
            if let Some(opt) = audio_opts
                .iter()
                .map(|o| o[0])
                .find(|o| p.values.contains_key(o))
            {
                return Err(Usage(format!(
                    "{opt} only applies when writing audio with -o FILE"
                )));
            }
            None
        }
        Some(_) => {
            let defaults = synth::Params::default();
            let params = synth::Params {
                wpm: p.number("--wpm")?.unwrap_or(defaults.wpm),
                farnsworth: p.number("--farnsworth")?,
                tone_hz: p.number("--tone")?.unwrap_or(defaults.tone_hz),
                rate: p.number("--rate")?.unwrap_or(defaults.rate),
                rise_ms: p.number("--rise")?.unwrap_or(defaults.rise_ms),
                snr_db: p.number("--snr")?,
                jitter: p.number::<f64>("--jitter")?.map_or(0.0, |j| j / 100.0),
                end_wpm: p.number("--drift")?,
                seed: p.number("--seed")?.unwrap_or(defaults.seed),
                ..defaults
            };
            params.validate().map_err(Usage)?;
            Some(params)
        }
    };
    let text = if p.positional.is_empty() {
        let (_, bytes) = read_input(None, "the text to encode")?;
        String::from_utf8(bytes)
            .map_err(|_| Input("standard input is not UTF-8 text".to_string()))?
    } else {
        p.positional.join(" ")
    };
    let words = morse::parse_text(&text).map_err(Input)?;
    if words.is_empty() {
        return Err(Input("nothing to encode".to_string()));
    }
    let (Some(path), Some(params)) = (output, params) else {
        return emit(format!("{}\n", morse::to_morse_text(&words)).as_bytes());
    };
    let rendered = synth::render(&text, &params).map_err(Input)?;
    let bytes = wav::write_pcm16(params.rate, &rendered.samples);
    if path == "-" {
        emit(&bytes)
    } else {
        std::fs::write(path, &bytes).map_err(|e| Input(format!("cannot write {path}: {e}")))
    }
}

fn table() -> String {
    let cells: Vec<String> = morse::TABLE
        .iter()
        .map(|(s, c)| format!("{s:<5} {c:<9}"))
        .collect();
    let mut out = String::new();
    for row in cells.chunks(5) {
        out.push_str(row.join("  ").trim_end());
        out.push('\n');
    }
    out
}
