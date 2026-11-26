//! The Morse code table, and conversions between text and dots-and-dashes notation.

/// Every symbol dahdit can send or recognise. Letters, digits and the punctuation of
/// ITU-R M.1677-1 come first, then widely used non-ITU punctuation, then prosigns that have
/// no punctuation equivalent. Prosigns that share a code with punctuation (AR is `+`, BT is `=`,
/// KN is `(`, AS is `&`) are decoded as the punctuation, which is what ITU specifies.
pub const TABLE: &[(&str, &str)] = &[
    ("A", ".-"),
    ("B", "-..."),
    ("C", "-.-."),
    ("D", "-.."),
    ("E", "."),
    ("F", "..-."),
    ("G", "--."),
    ("H", "...."),
    ("I", ".."),
    ("J", ".---"),
    ("K", "-.-"),
    ("L", ".-.."),
    ("M", "--"),
    ("N", "-."),
    ("O", "---"),
    ("P", ".--."),
    ("Q", "--.-"),
    ("R", ".-."),
    ("S", "..."),
    ("T", "-"),
    ("U", "..-"),
    ("V", "...-"),
    ("W", ".--"),
    ("X", "-..-"),
    ("Y", "-.--"),
    ("Z", "--.."),
    ("0", "-----"),
    ("1", ".----"),
    ("2", "..---"),
    ("3", "...--"),
    ("4", "....-"),
    ("5", "....."),
    ("6", "-...."),
    ("7", "--..."),
    ("8", "---.."),
    ("9", "----."),
    (".", ".-.-.-"),
    (",", "--..--"),
    (":", "---..."),
    ("?", "..--.."),
    ("'", ".----."),
    ("-", "-....-"),
    ("/", "-..-."),
    ("(", "-.--."),
    (")", "-.--.-"),
    ("\"", ".-..-."),
    ("=", "-...-"),
    ("+", ".-.-."),
    ("@", ".--.-."),
    ("É", "..-.."),
    ("!", "-.-.--"),
    ("&", ".-..."),
    (";", "-.-.-."),
    ("_", "..--.-"),
    ("$", "...-..-"),
    ("<SK>", "...-.-"),
    ("<SOS>", "...---..."),
    ("<HH>", "........"),
    ("<VE>", "...-."),
    ("<KA>", "-.-.-"),
];

/// The symbol for a code such as `".-"`, if there is one.
pub fn symbol_for(code: &str) -> Option<&'static str> {
    TABLE.iter().find(|(_, c)| *c == code).map(|(s, _)| *s)
}

/// The code for a symbol such as `"A"` or `"<SK>"`, if there is one.
pub fn code_for(symbol: &str) -> Option<&'static str> {
    TABLE.iter().find(|(s, _)| *s == symbol).map(|(_, c)| *c)
}

/// One thing to send: a character, or a prosign whose letters run together without gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub text: String,
    pub code: String,
}

/// Splits text into words of symbols. Case is ignored, any run of whitespace is one word gap,
/// and `<AR>`-style brackets send the letters inside as a single run-together prosign.
pub fn parse_text(text: &str) -> Result<Vec<Vec<Symbol>>, String> {
    let mut words: Vec<Vec<Symbol>> = Vec::new();
    let mut word: Vec<Symbol> = Vec::new();
    let mut bad: Vec<char> = Vec::new();
    let upper: String = text.to_uppercase();
    let mut chars = upper.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            continue;
        }
        if c == '<' {
            let mut inner = String::new();
            let mut closed = false;
            for d in chars.by_ref() {
                if d == '>' {
                    closed = true;
                    break;
                }
                inner.push(d);
            }
            if !closed {
                return Err(format!("unclosed prosign '<{inner}'"));
            }
            word.push(prosign(&inner)?);
            continue;
        }
        let s = c.to_string();
        match code_for(&s) {
            Some(code) => word.push(Symbol {
                text: s,
                code: code.to_string(),
            }),
            None => {
                if !bad.contains(&c) {
                    bad.push(c);
                }
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    if !bad.is_empty() {
        let list: Vec<String> = bad.iter().map(|c| format!("'{c}'")).collect();
        return Err(format!("no Morse code for {}", list.join(", ")));
    }
    Ok(words)
}

fn prosign(inner: &str) -> Result<Symbol, String> {
    let text = format!("<{inner}>");
    if let Some(code) = code_for(&text) {
        return Ok(Symbol {
            text,
            code: code.to_string(),
        });
    }
    if inner.is_empty() {
        return Err("empty prosign '<>'".to_string());
    }
    let mut code = String::new();
    for c in inner.chars() {
        match code_for(&c.to_string()) {
            Some(part) if c.is_ascii_alphanumeric() => code.push_str(part),
            _ => {
                return Err(format!(
                    "prosign '{text}' may only contain letters and digits"
                ))
            }
        }
    }
    Ok(Symbol { text, code })
}

/// Dots-and-dashes notation: symbols separated by spaces, words by ` / `.
pub fn to_morse_text(words: &[Vec<Symbol>]) -> String {
    words
        .iter()
        .map(|w| {
            w.iter()
                .map(|s| s.code.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

/// How an unrecognised code is shown in decoded text.
pub fn unknown(code: &str) -> String {
    format!("[{code}]")
}

/// Reads dots-and-dashes notation back into text.
///
/// Accepts `.` `·` `•` for dots and `-` `_` `−` `–` `—` for dashes. Symbols are separated by
/// whitespace. Words are separated by `/` or `|`; if neither appears anywhere in the input, a run
/// of two or more spaces (or a tab) separates words instead. Line breaks are kept.
pub fn decode_text(input: &str) -> Result<String, String> {
    let explicit = input.contains('/') || input.contains('|');
    let mut out_lines: Vec<String> = Vec::new();
    for (lineno, line) in input.lines().enumerate() {
        let mut words: Vec<Vec<String>> = vec![Vec::new()];
        let mut code = String::new();
        let mut spaces = 0usize;
        let flush = |code: &mut String, words: &mut Vec<Vec<String>>| {
            if !code.is_empty() {
                words.last_mut().unwrap().push(std::mem::take(code));
            }
        };
        let new_word = |words: &mut Vec<Vec<String>>| {
            if !words.last().unwrap().is_empty() {
                words.push(Vec::new());
            }
        };
        for (col, c) in line.chars().enumerate() {
            match c {
                '.' | '·' | '•' | '∙' | '⋅' => {
                    if spaces >= 2 && !explicit {
                        new_word(&mut words);
                    }
                    spaces = 0;
                    code.push('.');
                }
                '-' | '_' | '−' | '–' | '—' => {
                    if spaces >= 2 && !explicit {
                        new_word(&mut words);
                    }
                    spaces = 0;
                    code.push('-');
                }
                ' ' => {
                    flush(&mut code, &mut words);
                    spaces += 1;
                }
                '\t' => {
                    flush(&mut code, &mut words);
                    spaces += 2;
                }
                '/' | '|' => {
                    flush(&mut code, &mut words);
                    new_word(&mut words);
                    spaces = 0;
                }
                '\r' => {}
                other => {
                    return Err(format!(
                        "line {}, column {}: '{}' is not a dot, dash or separator",
                        lineno + 1,
                        col + 1,
                        other
                    ))
                }
            }
        }
        flush(&mut code, &mut words);
        let text: Vec<String> = words
            .iter()
            .filter(|w| !w.is_empty())
            .map(|w| {
                w.iter()
                    .map(|c| {
                        symbol_for(c)
                            .map(str::to_string)
                            .unwrap_or_else(|| unknown(c))
                    })
                    .collect::<String>()
            })
            .collect();
        out_lines.push(text.join(" "));
    }
    Ok(out_lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_no_duplicate_codes_or_symbols() {
        for (i, (s1, c1)) in TABLE.iter().enumerate() {
            for (s2, c2) in &TABLE[i + 1..] {
                assert_ne!(c1, c2, "{s1} and {s2} share a code");
                assert_ne!(s1, s2, "{s1} listed twice");
            }
            assert!(
                c1.chars().all(|c| c == '.' || c == '-'),
                "{s1} has a bad code {c1}"
            );
        }
    }

    #[test]
    fn lookups_go_both_ways() {
        assert_eq!(symbol_for("...---..."), Some("<SOS>"));
        assert_eq!(code_for("Q"), Some("--.-"));
        assert_eq!(symbol_for(".-.-"), None);
        for (s, c) in TABLE {
            assert_eq!(symbol_for(c), Some(*s));
        }
    }

    #[test]
    fn parses_words_case_insensitively() {
        let words = parse_text("  cq  de\tTEST ").unwrap();
        let text: Vec<Vec<&str>> = words
            .iter()
            .map(|w| w.iter().map(|s| s.text.as_str()).collect())
            .collect();
        assert_eq!(
            text,
            vec![vec!["C", "Q"], vec!["D", "E"], vec!["T", "E", "S", "T"]]
        );
    }

    #[test]
    fn prosigns_run_letters_together() {
        let words = parse_text("<AR> <sk> <BT>").unwrap();
        assert_eq!(words[0][0].code, ".-.-.");
        assert_eq!(words[1][0].code, "...-.-");
        assert_eq!(words[1][0].text, "<SK>");
        assert_eq!(words[2][0].code, "-...-");
        assert!(parse_text("<AR").unwrap_err().contains("unclosed"));
        assert!(parse_text("<A.>").is_err());
        assert!(parse_text("<>").is_err());
    }

    #[test]
    fn unsendable_characters_are_all_reported_once() {
        let err = parse_text("A~B#C~").unwrap_err();
        assert_eq!(err, "no Morse code for '~', '#'");
    }

    #[test]
    fn morse_text_round_trip() {
        let words = parse_text("Hello, world? 73").unwrap();
        let morse = to_morse_text(&words);
        assert_eq!(
            morse,
            ".... . .-.. .-.. --- --..-- / .-- --- .-. .-.. -.. ..--.. / --... ...--"
        );
        assert_eq!(decode_text(&morse).unwrap(), "HELLO, WORLD? 73");
    }

    #[test]
    fn decode_text_word_separators() {
        assert_eq!(decode_text("... --- ...").unwrap(), "SOS");
        assert_eq!(decode_text("... ---  ...").unwrap(), "SO S");
        assert_eq!(decode_text("...|---").unwrap(), "S O");
        // With an explicit separator present, double spaces are just spacing.
        assert_eq!(decode_text("...  ---  / ...").unwrap(), "SO S");
        assert_eq!(decode_text(".-\n-...").unwrap(), "A\nB");
    }

    #[test]
    fn decode_text_accepts_typographic_dots_and_dashes() {
        assert_eq!(decode_text("·−  −···").unwrap(), "A B");
        assert_eq!(decode_text("._ _...").unwrap(), "AB");
    }

    #[test]
    fn decode_text_marks_unknown_codes_and_rejects_junk() {
        assert_eq!(decode_text(".-.- ...").unwrap(), "[.-.-]S");
        let err = decode_text("... x").unwrap_err();
        assert!(err.contains("column 5"), "{err}");
    }
}
