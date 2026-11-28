use forgebraid_core::args::{ArgsError, join, split};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }
}

const ALPHABET: &[char] = &[
    'a',
    'Z',
    '0',
    ' ',
    ' ',
    '\t',
    '\n',
    '\r',
    '\'',
    '\'',
    '"',
    '"',
    '\\',
    '\\',
    '$',
    '`',
    '!',
    '*',
    '?',
    '#',
    ';',
    '|',
    '&',
    '(',
    ')',
    '<',
    '>',
    '{',
    '}',
    '~',
    '=',
    ',',
    '-',
    '/',
    ':',
    'é',
    '日',
    '\u{a0}',
    '\u{2003}',
    '\u{1f600}',
];

fn random_word(rng: &mut Rng) -> String {
    let length = rng.below(7);
    (0..length)
        .map(|_| ALPHABET[rng.below(ALPHABET.len())])
        .collect()
}

fn random_words(rng: &mut Rng) -> Vec<String> {
    let count = rng.below(6);
    (0..count).map(|_| random_word(rng)).collect()
}

#[test]
fn join_then_split_returns_the_same_words() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..20_000 {
        let words = random_words(&mut rng);
        let line = join(&words);
        assert_eq!(split(&line).unwrap(), words, "line {line:?}");
    }
}

#[test]
fn split_is_stable_after_one_join() {
    let mut rng = Rng(0x1234_5678_9abc_def1);
    let mut checked = 0;
    for _ in 0..20_000 {
        let line = random_word(&mut rng) + &random_word(&mut rng);
        let Ok(words) = split(&line) else { continue };
        checked += 1;
        assert_eq!(split(&join(&words)).unwrap(), words, "line {line:?}");
    }
    assert!(checked > 1000, "{checked}");
}

#[test]
fn empty_words_quotes_and_backslashes() {
    assert_eq!(join(&["a", "", "b"]), "a '' b");
    assert_eq!(split("a '' b").unwrap(), ["a", "", "b"]);
    assert_eq!(split(r#""" ''"#).unwrap(), ["", ""]);
    assert_eq!(split(r#"a""b"#).unwrap(), ["ab"]);
    assert_eq!(split(r#"'a'"b"c"#).unwrap(), ["abc"]);
    assert_eq!(split(r"'a\b'").unwrap(), [r"a\b"]);
    assert_eq!(split(r#""\\""#).unwrap(), [r"\"]);
    assert_eq!(split(r"\'\ \\").unwrap(), [r"' \"]);
    assert_eq!(split(r#"'"'"#).unwrap(), ["\""]);
    assert_eq!(split(r#""'""#).unwrap(), ["'"]);
    assert_eq!(join(&["it's"]), r"'it'\''s'");
    assert_eq!(join(&[r"a\b"]), r"'a\b'");
    assert_eq!(join::<&str>(&[]), "");
    assert_eq!(
        split(r#""unterminated \""#).unwrap_err(),
        ArgsError::UnterminatedQuote('"')
    );
    assert_eq!(
        split(r#""\"#).unwrap_err(),
        ArgsError::UnterminatedQuote('"')
    );
}

#[test]
fn tabs_newlines_and_unicode_spaces_separate_words() {
    assert_eq!(split("a\tb\nc\r\nd").unwrap(), ["a", "b", "c", "d"]);
    assert_eq!(split("  \t\n ").unwrap(), Vec::<String>::new());
    assert_eq!(split("a\u{a0}b").unwrap(), ["a", "b"]);
    assert_eq!(split("'a\tb\nc'").unwrap(), ["a\tb\nc"]);
    assert_eq!(split("a\\\tb").unwrap(), ["a\tb"]);
    for word in ["a\tb", "a\nb", "a\u{a0}b", " "] {
        let line = join(&[word]);
        assert!(line.starts_with('\''), "{line:?}");
        assert_eq!(split(&line).unwrap(), [word]);
    }
}

// Needs a POSIX sh on PATH.
#[cfg(unix)]
#[test]
fn joined_words_survive_a_real_shell() {
    let words = [
        "it's",
        "two words",
        "$HOME",
        "`id`",
        "a\"b",
        r"back\slash",
        "",
        "tab\there",
        "semi;colon",
        "--flag=x,y",
        "a{b}c",
    ];
    let line = join(&words);
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("printf '%s\\0' {line}"))
        .output()
        .expect("sh runs");
    assert!(output.status.success());
    let printed: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .split_terminator('\0')
        .map(str::to_owned)
        .collect();
    assert_eq!(printed, words, "line {line:?}");
}
