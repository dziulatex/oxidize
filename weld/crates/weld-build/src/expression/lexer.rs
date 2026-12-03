//! Tokenizer for the expression language (Symfony's `Lexer`).

use super::SyntaxError;

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Name(String),
    Int(i64),
    Float(f64),
    Str(String),
    /// Operators, including the word operators (`and`, `not in`, `matches`, ...).
    Operator(String),
    Punctuation(char),
    /// `?.`, `?:` are punctuation too, kept as strings.
    Punct2(&'static str),
    End,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: Kind,
    /// 1-based position of the first character.
    pub pos: usize,
}

impl Token {
    /// Symfony's description: `"punctuation" of value ")"`.
    pub fn describe(&self) -> String {
        match &self.kind {
            Kind::Name(n) => format!("\"name\" of value \"{n}\""),
            Kind::Int(n) => format!("\"number\" of value \"{n}\""),
            Kind::Float(f) => format!("\"number\" of value \"{f}\""),
            Kind::Str(s) => format!("\"string\" of value \"{s}\""),
            Kind::Operator(o) => format!("\"operator\" of value \"{o}\""),
            Kind::Punctuation(c) => format!("\"punctuation\" of value \"{c}\""),
            Kind::Punct2(p) => format!("\"punctuation\" of value \"{p}\""),
            Kind::End => "\"end of expression\"".into(),
        }
    }
}

/// Symbolic operators, longest first.
const SYMBOLS: &[&str] = &[
    "===", "!==", "**", "==", "!=", "<=", ">=", "&&", "||", "..", "??", "<", ">", "+", "-", "*",
    "/", "%", "~", "!", "|", "^", "&",
];

/// Word operators; two-word ones are matched with any whitespace in between.
const WORDS: &[&str] = &[
    "not in",
    "starts with",
    "ends with",
    "not",
    "and",
    "or",
    "in",
    "matches",
    "contains",
];

pub fn tokenize(src: &str) -> Result<Vec<Token>, SyntaxError> {
    let chars: Vec<char> = src.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    let err = |msg: String, pos: usize| SyntaxError { message: msg, pos };
    while i < chars.len() {
        let c = chars[i];
        let pos = i + 1;
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                i += 1;
            }
            let mut float = false;
            if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                float = true;
                i += 1;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '_') {
                    i += 1;
                }
            }
            if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                let mut j = i + 1;
                if j < chars.len() && matches!(chars[j], '+' | '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    float = true;
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().filter(|c| **c != '_').collect();
            let kind = if float {
                Kind::Float(
                    text.parse()
                        .map_err(|_| err(format!("Invalid number \"{text}\""), pos))?,
                )
            } else {
                Kind::Int(
                    text.parse()
                        .map_err(|_| err(format!("Number \"{text}\" is too large"), pos))?,
                )
            };
            tokens.push(Token { kind, pos });
            continue;
        }
        if c == '\'' || c == '"' {
            let mut s = String::new();
            i += 1;
            loop {
                let Some(&ch) = chars.get(i) else {
                    return Err(err("Unclosed string".into(), pos));
                };
                i += 1;
                match ch {
                    '\\' => {
                        let Some(&esc) = chars.get(i) else {
                            return Err(err("Unclosed string".into(), pos));
                        };
                        i += 1;
                        s.push(match esc {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            '0' => '\0',
                            other => other,
                        });
                    }
                    q if q == c => break,
                    other => s.push(other),
                }
            }
            tokens.push(Token {
                kind: Kind::Str(s),
                pos,
            });
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            // Two-word operators: `not in`, `starts with`, `ends with`.
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let next_start = j;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let next: String = chars[next_start..j].iter().collect();
            let pair = format!("{word} {next}");
            if next_start > i && WORDS.contains(&pair.as_str()) {
                tokens.push(Token {
                    kind: Kind::Operator(pair),
                    pos,
                });
                i = j;
                continue;
            }
            // Word operators are operators everywhere except after `.` / `?.` (as in Symfony).
            let preceded_by_dot = matches!(
                tokens.last(),
                Some(Token {
                    kind: Kind::Punctuation('.') | Kind::Punct2("?."),
                    ..
                })
            );
            let kind = if WORDS.contains(&word.as_str()) && !preceded_by_dot {
                Kind::Operator(word)
            } else {
                Kind::Name(word)
            };
            tokens.push(Token { kind, pos });
            continue;
        }
        if c == '?'
            && matches!(chars.get(i + 1), Some('.'))
            && !matches!(chars.get(i + 2), Some(d) if d.is_ascii_digit())
        {
            tokens.push(Token {
                kind: Kind::Punct2("?."),
                pos,
            });
            i += 2;
            continue;
        }
        if c == '?' && matches!(chars.get(i + 1), Some(':')) {
            tokens.push(Token {
                kind: Kind::Punct2("?:"),
                pos,
            });
            i += 2;
            continue;
        }
        if let Some(sym) = SYMBOLS
            .iter()
            .find(|s| chars[i..].iter().take(s.len()).copied().eq(s.chars()))
        {
            tokens.push(Token {
                kind: Kind::Operator((*sym).to_owned()),
                pos,
            });
            i += sym.len();
            continue;
        }
        if "()[]{}?:.,".contains(c) {
            tokens.push(Token {
                kind: Kind::Punctuation(c),
                pos,
            });
            i += 1;
            continue;
        }
        return Err(err(format!("Unexpected character \"{c}\""), pos));
    }
    tokens.push(Token {
        kind: Kind::End,
        pos: chars.len() + 1,
    });
    Ok(tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<Kind> {
        tokenize(src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    fn op(s: &str) -> Kind {
        Kind::Operator(s.into())
    }

    #[test]
    fn numbers_strings_names_and_operators() {
        assert_eq!(
            kinds("1_000 2.5 3e2 'a\\'b' \"c\" foo"),
            [
                Kind::Int(1000),
                Kind::Float(2.5),
                Kind::Float(300.0),
                Kind::Str("a'b".into()),
                Kind::Str("c".into()),
                Kind::Name("foo".into()),
                Kind::End
            ]
        );
        assert_eq!(
            kinds("a not  in b"),
            [
                Kind::Name("a".into()),
                op("not in"),
                Kind::Name("b".into()),
                Kind::End
            ]
        );
        assert_eq!(kinds("1..2")[1], op(".."));
        assert_eq!(kinds("a ?? b ?: c")[1], op("??"));
        assert_eq!(kinds("a ?? b ?: c")[3], Kind::Punct2("?:"));
        assert_eq!(kinds("a?.b")[1], Kind::Punct2("?."));
        assert_eq!(kinds("a === b")[1], op("==="));
        assert_eq!(kinds("x starts with 'a'")[1], op("starts with"));
        assert_eq!(kinds("x.contains(1)")[2], Kind::Name("contains".into()));
        assert_eq!(kinds("a or (b)")[1], op("or"));
        assert_eq!(kinds("not(a)")[0], op("not"));
    }

    #[test]
    fn errors_have_positions() {
        let e = tokenize("1 + #").unwrap_err();
        assert_eq!(
            (e.message.as_str(), e.pos),
            ("Unexpected character \"#\"", 5)
        );
        assert_eq!(tokenize("'open").unwrap_err().message, "Unclosed string");
        assert_eq!(tokenize("abc").unwrap().last().unwrap().pos, 4);
    }
}
