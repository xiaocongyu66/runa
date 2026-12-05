use crate::{Error, Position};

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Ident(String),
    Number(i128),
    String(String),
    Let,
    Var,
    If,
    Else,
    While,
    Break,
    Continue,
    Print,
    Fn,
    Import,
    Export,
    From,
    As,
    Return,
    Match,
    For,
    Trait,
    Impl,
    Question,
    True,
    False,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Equal,
    EqualEqual,
    Bang,
    BangEqual,
    AndAnd,
    OrOr,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    Dot,
    DotDot,
    Comma,
    Colon,
    Arrow,
    LeftBrace,
    RightBrace,
    Semicolon,
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: Kind,
    pub position: Position,
    pub start: usize,
    pub end: usize,
}

fn lexical_error(
    position: Position,
    start: usize,
    end: usize,
    message: impl Into<String>,
) -> Error {
    Error::at_span(
        crate::ErrorKind::Lexical,
        crate::Span {
            start,
            end,
            position,
        },
        message,
    )
}

pub fn scan(source: &str) -> Result<Vec<Token>, Error> {
    let mut tokens = Vec::new();
    let mut chars = source.char_indices().peekable();
    let (mut line, mut column) = (1, 1);
    while let Some((start, ch)) = chars.next() {
        let pos = Position { line, column };
        let mut end = start + ch.len_utf8();
        match ch {
            ' ' | '\t' | '\r' => column += 1,
            '\n' => {
                tokens.push(Token {
                    kind: Kind::Newline,
                    position: pos,
                    start,
                    end,
                });
                line += 1;
                column = 1;
            }
            '/' if chars.peek().is_some_and(|(_, c)| *c == '/') => {
                column += 1;
                for (offset, c) in chars.by_ref() {
                    end = offset + c.len_utf8();
                    if c == '\n' {
                        tokens.push(Token {
                            kind: Kind::Newline,
                            position: Position { line, column },
                            start: offset,
                            end,
                        });
                        line += 1;
                        column = 1;
                        break;
                    }
                    column += 1;
                }
            }
            '0'..='9' => {
                let mut text = ch.to_string();
                column += 1;
                while let Some((offset, c)) = chars.peek().copied() {
                    if c.is_ascii_digit() || c == '_' {
                        chars.next();
                        end = offset + c.len_utf8();
                        text.push(c);
                        column += 1;
                    } else {
                        break;
                    }
                }
                if text.starts_with('_') || text.ends_with('_') || text.contains("__") {
                    return Err(lexical_error(
                        pos,
                        start,
                        end,
                        "numeric separators must occur between digits",
                    ));
                }
                let value = text
                    .replace('_', "")
                    .parse::<i128>()
                    .map_err(|_| lexical_error(pos, start, end, "integer literal out of range"))?;
                tokens.push(Token {
                    kind: Kind::Number(value),
                    position: pos,
                    start,
                    end,
                });
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let mut text = ch.to_string();
                column += 1;
                while let Some((offset, c)) = chars.peek().copied() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        chars.next();
                        end = offset + c.len_utf8();
                        text.push(c);
                        column += 1;
                    } else {
                        break;
                    }
                }
                let kind = match text.as_str() {
                    "let" => Kind::Let,
                    "var" => Kind::Var,
                    "if" => Kind::If,
                    "else" => Kind::Else,
                    "while" => Kind::While,
                    "break" => Kind::Break,
                    "continue" => Kind::Continue,
                    "print" => Kind::Print,
                    "fn" => Kind::Fn,
                    "import" => Kind::Import,
                    "export" => Kind::Export,
                    "from" => Kind::From,
                    "as" => Kind::As,
                    "return" => Kind::Return,
                    "match" => Kind::Match,
                    "for" => Kind::For,
                    "trait" => Kind::Trait,
                    "impl" => Kind::Impl,
                    "true" => Kind::True,
                    "false" => Kind::False,
                    _ => Kind::Ident(text),
                };
                tokens.push(Token {
                    kind,
                    position: pos,
                    start,
                    end,
                });
            }
            '"' => {
                column += 1;
                let mut text = String::new();
                let mut closed = false;
                while let Some((offset, c)) = chars.next() {
                    end = offset + c.len_utf8();
                    column += 1;
                    match c {
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\n' => {
                            return Err(lexical_error(
                                pos,
                                start,
                                end,
                                "newline in string literal",
                            ));
                        }
                        '\\' => {
                            let Some((escape_offset, escaped)) = chars.next() else {
                                break;
                            };
                            end = escape_offset + escaped.len_utf8();
                            column += 1;
                            match escaped {
                                'n' => text.push('\n'),
                                'r' => text.push('\r'),
                                't' => text.push('\t'),
                                '"' => text.push('"'),
                                '\\' => text.push('\\'),
                                _ => {
                                    return Err(lexical_error(
                                        pos,
                                        start,
                                        end,
                                        "unsupported string escape",
                                    ));
                                }
                            }
                        }
                        _ => text.push(c),
                    }
                }
                if !closed {
                    return Err(lexical_error(
                        pos,
                        start,
                        end,
                        "unterminated string literal",
                    ));
                }
                tokens.push(Token {
                    kind: Kind::String(text),
                    position: pos,
                    start,
                    end,
                });
            }
            '+' | '-' | '*' | '/' | '%' | '(' | ')' | ',' | ':' | '{' | '}' | ';' | '=' | '!'
            | '<' | '>' | '&' | '|' | '[' | ']' | '.' | '?' => {
                column += 1;
                let next = chars.peek().map(|(_, c)| *c);
                let next_eq = next == Some('=') && matches!(ch, '=' | '!' | '<' | '>');
                let next_same = next == Some(ch) && matches!(ch, '&' | '|' | '.');
                let arrow = ch == '-' && next == Some('>');
                if next_eq || next_same || arrow {
                    let (offset, c) = chars.next().unwrap();
                    end = offset + c.len_utf8();
                    column += 1;
                }
                let kind = match (ch, next_eq, next_same) {
                    ('+', _, _) => Kind::Plus,
                    ('-', _, _) if arrow => Kind::Arrow,
                    ('-', _, _) => Kind::Minus,
                    ('*', _, _) => Kind::Star,
                    ('/', _, _) => Kind::Slash,
                    ('%', _, _) => Kind::Percent,
                    ('(', _, _) => Kind::LeftParen,
                    (')', _, _) => Kind::RightParen,
                    ('[', _, _) => Kind::LeftBracket,
                    (']', _, _) => Kind::RightBracket,
                    ('.', _, true) => Kind::DotDot,
                    ('.', _, _) => Kind::Dot,
                    ('?', _, _) => Kind::Question,
                    (',', _, _) => Kind::Comma,
                    (':', _, _) => Kind::Colon,
                    ('{', _, _) => Kind::LeftBrace,
                    ('}', _, _) => Kind::RightBrace,
                    (';', _, _) => Kind::Semicolon,
                    ('=', false, false) => Kind::Equal,
                    ('=', true, false) => Kind::EqualEqual,
                    ('!', false, false) => Kind::Bang,
                    ('!', true, false) => Kind::BangEqual,
                    ('<', false, false) => Kind::Less,
                    ('<', true, false) => Kind::LessEqual,
                    ('>', false, false) => Kind::Greater,
                    ('>', true, false) => Kind::GreaterEqual,
                    ('&', false, true) => Kind::AndAnd,
                    ('|', false, true) => Kind::OrOr,
                    _ => {
                        return Err(lexical_error(
                            pos,
                            start,
                            end,
                            format!("unexpected character `{ch}`"),
                        ));
                    }
                };
                tokens.push(Token {
                    kind,
                    position: pos,
                    start,
                    end,
                });
            }
            _ => {
                return Err(lexical_error(
                    pos,
                    start,
                    end,
                    format!("unexpected character `{ch}`"),
                ));
            }
        }
    }
    tokens.push(Token {
        kind: Kind::Eof,
        position: Position { line, column },
        start: source.len(),
        end: source.len(),
    });
    Ok(tokens)
}
