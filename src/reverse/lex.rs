use crate::{Diagnostic, Result};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    String,
    Literal,
    Punct,
}

#[derive(Clone, Copy)]
pub(super) struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Lexer<'a> {
    pub source: &'a str,
    pub pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn next(&mut self) -> Result<Option<Token<'a>>> {
        self.trivia()?;
        let start = self.pos;
        let rest = &self.source[start..];
        let Some(first) = rest.chars().next() else {
            return Ok(None);
        };

        let (kind, len) = if let Some((prefix, hashes)) = raw_string_prefix(rest) {
            (
                Kind::String,
                raw_string_len(rest, prefix, hashes)
                    .ok_or_else(|| self.error("unclosed Rust raw string", start))?,
            )
        } else if let Some(prefix) = ["b\"", "c\"", "\""]
            .into_iter()
            .find(|p| rest.starts_with(p))
        {
            let quote = prefix.len() - 1;
            (
                Kind::String,
                quoted_len(rest, quote, b'"')
                    .ok_or_else(|| self.error("unclosed Rust string", start))?,
            )
        } else if rest.starts_with("b'") || first == '\'' {
            let quote = usize::from(rest.starts_with("b'"));
            let inner = &rest[quote + 1..];
            let literal_end = char_literal_end(rest, quote);
            if let Some(end) = literal_end {
                (Kind::Literal, end)
            } else if quote == 0 && inner.chars().next().is_some_and(ident_start) {
                (Kind::Literal, 1 + ident_len(inner))
            } else if quote == 0 {
                (Kind::Punct, 1)
            } else {
                return Err(self.error("invalid Rust character literal or lifetime", start));
            }
        } else if ident_start(first) {
            let raw = rest
                .strip_prefix("r#")
                .filter(|tail| tail.chars().next().is_some_and(ident_start));
            (
                Kind::Word,
                raw.map_or_else(|| ident_len(rest), |tail| 2 + ident_len(tail)),
            )
        } else if rest.starts_with("::") {
            (Kind::Punct, 2)
        } else {
            (Kind::Punct, first.len_utf8())
        };

        self.pos += len;
        Ok(Some(Token {
            kind,
            text: &self.source[start..self.pos],
            start,
            end: self.pos,
        }))
    }

    pub fn peek(self) -> Result<Option<Token<'a>>> {
        let mut copy = self;
        copy.next()
    }

    pub fn at(self, text: &str) -> Result<bool> {
        Ok(self.peek()?.is_some_and(|tok| tok.text == text))
    }

    pub fn eat(&mut self, text: &str) -> Result<bool> {
        if let Some(token) = self.peek()?.filter(|tok| tok.text == text) {
            self.pos = token.end;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn trivia(&mut self) -> Result<()> {
        loop {
            let rest = &self.source[self.pos..];
            if rest.starts_with("//") {
                self.pos += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                self.pos += comment_len(rest, b"/*", b"*/")
                    .ok_or_else(|| self.error("unclosed Rust block comment", self.pos))?;
            } else {
                let whitespace = rest
                    .chars()
                    .take_while(|ch| ch.is_whitespace())
                    .map(char::len_utf8)
                    .sum::<usize>();
                if whitespace == 0 {
                    return Ok(());
                }
                self.pos += whitespace;
            }
        }
    }

    fn error(self, message: &'static str, offset: usize) -> Diagnostic {
        Diagnostic::at("invalid-token", message, self.source, offset)
    }
}

fn ident_start(ch: char) -> bool {
    ch == '_' || unicode_ident::is_xid_start(ch)
}

fn ident_len(text: &str) -> usize {
    text.chars()
        .take_while(|ch| *ch == '_' || unicode_ident::is_xid_continue(*ch))
        .map(char::len_utf8)
        .sum()
}

fn raw_string_prefix(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let prefix = ["br", "cr", "r"]
        .into_iter()
        .find(|prefix| text.starts_with(prefix))?
        .len();
    let hashes = bytes[prefix..]
        .iter()
        .take_while(|byte| **byte == b'#')
        .count();
    (bytes.get(prefix + hashes) == Some(&b'"')).then_some((prefix + hashes + 1, hashes))
}

fn raw_string_len(text: &str, content: usize, hashes: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    for (delta, _) in bytes[content..]
        .iter()
        .enumerate()
        .filter(|(_, byte)| **byte == b'"')
    {
        let end = content + delta + 1;
        if bytes
            .get(end..end + hashes)
            .is_some_and(|suffix| suffix.iter().all(|byte| *byte == b'#'))
        {
            return Some(end + hashes);
        }
    }
    None
}

fn quoted_len(text: &str, start: usize, delimiter: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == delimiter {
            return Some(at + 1);
        }
        at += if byte == b'\\' { 2 } else { 1 };
    }
    None
}

fn char_literal_end(text: &str, quote: usize) -> Option<usize> {
    let first = text[quote + 1..].chars().next()?;
    if first == '\\' {
        return quoted_len(text, quote, b'\'');
    }
    let close = quote + 1 + first.len_utf8();
    (text.as_bytes().get(close) == Some(&b'\'')).then_some(close + 1)
}

fn comment_len(text: &str, open: &[u8; 2], close: &[u8; 2]) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 1;
    let mut at = 2;
    while let Some(pair) = bytes.get(at..at + 2) {
        if pair == open {
            depth += 1;
            at += 2;
        } else if pair == close {
            at += 2;
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        } else {
            at += 1;
        }
    }
    None
}

/// A Rust struct literal named `ghost` can also be a standalone statement.
/// Require an import keyword and the start of a module name before erasure.
pub(super) fn import_start(mut text: &str) -> bool {
    loop {
        text = text.trim_start();
        if text.starts_with("{-") {
            let Some(len) = comment_len(text, b"{-", b"-}") else {
                return false;
            };
            text = &text[len..];
        } else if text.starts_with("--") {
            let Some((_, rest)) = text.split_once('\n') else {
                return false;
            };
            text = rest;
        } else {
            let Some(rest) = text
                .strip_prefix("from")
                .or_else(|| text.strip_prefix("use"))
            else {
                return false;
            };
            return rest.starts_with(char::is_whitespace)
                && rest
                    .trim_start()
                    .chars()
                    .next()
                    .is_some_and(|c| ident_start(c) || c == '«');
        }
    }
}

/// Locate an opaque AnTT payload using AnTT's lexical delimiters.
pub(super) fn antt_end(source: &str, open: usize) -> Result<usize> {
    let invalid = |message, offset| Diagnostic::at("invalid-antt", message, source, offset);
    let mut at = open + 1;
    let mut depth = 1;
    let mut word_boundary = true;
    while let Some(ch) = source[at..].chars().next() {
        let rest = &source[at..];
        if rest.starts_with("{-") {
            at += comment_len(rest, b"{-", b"-}")
                .ok_or_else(|| invalid("unclosed AnTT block comment", at))?;
            word_boundary = true;
            continue;
        }
        if word_boundary && rest.starts_with("--") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if ch == '"' {
            at += antt_string_len(rest).ok_or_else(|| invalid("unclosed AnTT string", at))?;
            word_boundary = true;
            continue;
        }
        if ch == '«' {
            let before_newline = rest.split('\n').next().unwrap_or_default();
            let close = before_newline
                .find('»')
                .ok_or_else(|| invalid("unclosed AnTT escaped name", at))?;
            at += close + '»'.len_utf8();
            word_boundary = true;
            continue;
        }
        if word_boundary && let Some(len) = antt_byte_len(rest) {
            at += len;
            word_boundary = false;
            continue;
        }

        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let content = &source[open + 1..at];
                    if !content.starts_with(['\n', '\r']) && content.contains('\n') {
                        return Err(invalid(
                            "a multiline AnTT island must start below its opening brace",
                            open,
                        ));
                    }
                    if content.trim().is_empty() {
                        return Err(invalid("empty AnTT island", open));
                    }
                    return Ok(at + 1);
                }
            }
            _ => {}
        }
        word_boundary = match ch {
            '.' if rest.starts_with(".b'") => false,
            ' ' | '\n' | '(' | ')' | '{' | '}' | '.' | ';' | ',' | '@' | '⦃' | '⦄' => true,
            _ => false,
        };
        at += ch.len_utf8();
    }
    Err(invalid("unclosed AnTT island", open))
}

fn antt_string_len(text: &str) -> Option<usize> {
    let line = text.split('\n').next()?;
    quoted_len(line, 0, b'"')
}

fn antt_byte_len(text: &str) -> Option<usize> {
    let bytes = text.strip_prefix("b'")?.as_bytes();
    let contents = match bytes {
        [
            b'\\',
            b'\\' | b'"' | b'\'' | b'n' | b'r' | b't' | b'0',
            b'\'',
            ..,
        ] => 2,
        [byte, b'\'', ..] if matches!(byte, b' '..=b'~') && !matches!(byte, b'\\' | b'\'') => 1,
        _ => return None,
    };
    let end = 2 + contents + 1;
    matches!(
        text[end..].chars().next(),
        Some(
            ' ' | '\n'
                | '('
                | ')'
                | '{'
                | '}'
                | '.'
                | ';'
                | ','
                | '@'
                | '"'
                | '«'
                | '»'
                | '⦃'
                | '⦄'
        )
    )
    .then_some(end)
}

/// Rattle first locates an executable body with its Rust-style brace scanner.
/// A proof island inside such a body has to balance under that scanner as well.
pub(super) fn check_body_braces(source: &str, open: usize, end: usize) -> Result<()> {
    let text = &source[..end];
    let mut lexer = Lexer {
        source: text,
        pos: open + 1,
    };
    let mut depth = 1;
    let incompatible = || {
        Diagnostic::at(
            "antt-in-body",
            "the AnTT island does not balance under Rattle's executable-body brace rules",
            source,
            open,
        )
    };
    while let Some(token) = lexer.next().map_err(|_| incompatible())? {
        match token.text {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return if token.end == end {
                        Ok(())
                    } else {
                        Err(incompatible())
                    };
                }
            }
            _ => {}
        }
    }
    Err(incompatible())
}
