#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgsError {
    #[error("unterminated {0} quote")]
    UnterminatedQuote(char),
    #[error("a trailing backslash escapes nothing")]
    TrailingBackslash,
}

/// Splits a command line the way a POSIX shell splits words, without expansion:
/// single quotes are literal, inside double quotes a backslash escapes `"`, `\\`,
/// `$` and `` ` `` and joins lines, a backslash outside quotes escapes the next
/// character.
pub fn split(line: &str) -> Result<Vec<String>, ArgsError> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = line.chars();
    while let Some(character) = chars.next() {
        match character {
            '\'' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(inner) => word.push(inner),
                        None => return Err(ArgsError::UnterminatedQuote('\'')),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(escaped @ ('"' | '\\' | '$' | '`')) => word.push(escaped),
                            Some('\n') => {}
                            Some(other) => {
                                word.push('\\');
                                word.push(other);
                            }
                            None => return Err(ArgsError::UnterminatedQuote('"')),
                        },
                        Some(inner) => word.push(inner),
                        None => return Err(ArgsError::UnterminatedQuote('"')),
                    }
                }
            }
            '\\' => match chars.next().ok_or(ArgsError::TrailingBackslash)? {
                '\n' => {}
                escaped => {
                    in_word = true;
                    word.push(escaped);
                }
            },
            space if space.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

const RESERVED: &[&str] = &[
    "!", "{", "}", "[[", "]]", "case", "do", "done", "elif", "else", "esac", "fi", "for",
    "function", "if", "in", "select", "then", "time", "until", "while", "coproc",
];

/// Quotes words so a POSIX shell reads them back unchanged; a first word with `=` or
/// one that is a shell keyword is quoted too, or the shell would take it for a
/// variable assignment or syntax.
pub fn join<S: AsRef<str>>(words: &[S]) -> String {
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let word = word.as_ref();
            if index == 0 && (word.contains('=') || RESERVED.contains(&word)) {
                format!("'{}'", word.replace('\'', r"'\''"))
            } else {
                quote(word)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(word: &str) -> String {
    let brace_expansion = word.contains('{') && (word.contains(',') || word.contains(".."));
    let plain = !word.is_empty()
        && !word.starts_with('~')
        && !brace_expansion
        && word
            .chars()
            .all(|character| character.is_alphanumeric() || "-_./:=@%+,{}~".contains(character));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// Quotes a word as a PowerShell single-quoted string, which expands nothing; PowerShell
/// also reads the typographic single quotes as quotes, so they are doubled too.
pub fn powershell_quote(word: &str) -> String {
    let mut quoted = String::with_capacity(word.len() + 2);
    quoted.push('\'');
    for character in word.chars() {
        if matches!(
            character,
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}'
        ) {
            quoted.push(character);
        }
        quoted.push(character);
    }
    quoted.push('\'');
    quoted
}

/// A PowerShell line that changes to `dir` and runs `words` with the call operator.
pub fn powershell_command<S: AsRef<str>>(dir: &str, words: &[S]) -> String {
    let mut line = format!("Set-Location -LiteralPath {}; &", powershell_quote(dir));
    for word in words {
        line.push(' ');
        line.push_str(&powershell_quote(word.as_ref()));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell() {
        assert_eq!(
            split(r#"code --new-window  "my dir" 'it''s' a\ b"#).unwrap(),
            ["code", "--new-window", "my dir", "its", "a b"]
        );
        assert_eq!(split(r#""a \"q\" \n""#).unwrap(), [r#"a "q" \n"#]);
        assert_eq!(split("\"\\$HOME \\`x\\`\"").unwrap(), ["$HOME `x`"]);
        assert_eq!(split("a\\\nb \"c\\\nd\"").unwrap(), ["ab", "cd"]);
        assert_eq!(split("''").unwrap(), [""]);
        assert!(split("").unwrap().is_empty());
        assert_eq!(
            split("'open").unwrap_err(),
            ArgsError::UnterminatedQuote('\'')
        );
        assert_eq!(split(r"a\").unwrap_err(), ArgsError::TrailingBackslash);
    }

    #[test]
    fn join_round_trips() {
        for words in [
            vec!["kitty", "--class", "{class}", "-d", "{dir}"],
            vec!["emacsclient", "-c", "-a", ""],
            vec!["it's", "two words", "$HOME", "a\"b"],
        ] {
            assert_eq!(split(&join(&words)).unwrap(), words);
        }
        assert_eq!(join(&["tool=editor", "a=b"]), "'tool=editor' a=b");
        assert_eq!(join(&["if", "if"]), "'if' if");
        assert_eq!(join(&["{path}", "~/x", "a{b,c}"]), "{path} '~/x' 'a{b,c}'");
    }

    #[test]
    fn powershell_words_are_single_quoted() {
        assert_eq!(powershell_quote("it's"), "'it''s'");
        assert_eq!(
            powershell_quote("a\u{2019}b $x;y"),
            "'a\u{2019}\u{2019}b $x;y'"
        );
        assert_eq!(
            powershell_command(r"C:\p q", &["code", "-n"]),
            r"Set-Location -LiteralPath 'C:\p q'; & 'code' '-n'"
        );
    }
}
