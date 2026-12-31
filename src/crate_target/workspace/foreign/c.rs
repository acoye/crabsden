//! Parse complete local translation units. There is deliberately no C
//! compiler, preprocessor, header lookup or fallback to a symbol-name guess.
use super::{Operation, invalid};
use crate::Result;
use std::collections::BTreeMap;

const MAX_TOKENS: usize = 32768;

pub(super) fn definitions(source: &str, symbols: &mut BTreeMap<String, Operation>) -> Result<()> {
    // Translation phases before tokenization can splice a directive or
    // comment. Reject such text even inside apparent trivia.
    if source.contains(['\\', '\0'])
        || source.contains("??")
        || source.replace("\r\n", "").contains('\r')
    {
        return Err(invalid());
    }
    let mut have_sizes = false;
    let mut have_ints = false;
    let mut tokens = Vec::new();
    for line in source.lines() {
        let line = line
            .split_once("//")
            .map_or(line, |(before, _)| before)
            .trim_matches([' ', '\t']);
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') && tokens.is_empty() {
            match line {
                "#include <stdint.h>" if !have_ints => have_ints = true,
                "#include <stddef.h>" if !have_sizes => have_sizes = true,
                _ => return Err(invalid()),
            }
            continue;
        }
        if !have_ints || !line.is_ascii() {
            return Err(invalid());
        }
        let mut rest = line;
        while !rest.is_empty() {
            let bytes = rest.as_bytes();
            let size = match bytes[0] {
                b'(' | b')' | b'{' | b'}' | b',' | b';' | b'=' | b'[' | b']' | b'*' | b'/'
                | b'%' | b'+' | b'-' | b'^' | b'&' | b'|' => 1,
                c if c.is_ascii_alphanumeric() || c == b'_' => bytes
                    .iter()
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .count(),
                _ => return Err(invalid()),
            };
            tokens.push(&rest[..size]);
            if tokens.len() > MAX_TOKENS {
                return Err(invalid());
            }
            rest = rest[size..].trim_start_matches([' ', '\t']);
        }
    }
    if tokens.is_empty() {
        return Err(invalid());
    }
    let mut rest = tokens.as_slice();
    while !rest.is_empty() {
        let end = rest.iter().position(|t| *t == "}").ok_or_else(invalid)?;
        let decl = &rest[..end];
        let name = *decl.get(1).ok_or_else(invalid)?;
        if !identifier(name) || symbols.len() == 256 {
            return Err(invalid());
        }
        let operation = definition(decl, have_sizes).ok_or_else(invalid)?;
        if symbols.insert(name.to_owned(), operation).is_some() {
            return Err(invalid());
        }
        rest = &rest[end + 1..];
    }
    Ok(())
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.len() <= 63
        && !matches!(
            s,
            "uint32_t"
                | "uint64_t"
                | "size_t"
                | "htons"
                | "main"
                | "auto"
                | "break"
                | "case"
                | "char"
                | "const"
                | "continue"
                | "default"
                | "do"
                | "double"
                | "else"
                | "enum"
                | "extern"
                | "float"
                | "for"
                | "goto"
                | "if"
                | "inline"
                | "int"
                | "long"
                | "register"
                | "restrict"
                | "return"
                | "short"
                | "signed"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "typedef"
                | "union"
                | "unsigned"
                | "void"
                | "volatile"
                | "while"
        )
}

fn integer(s: &str) -> Option<&'static str> {
    match s {
        "uint32_t" => Some("u32"),
        "uint64_t" => Some("u64"),
        _ => None,
    }
}

// Compare every use against its binder. Pointers are only accepted for
// disjoint exclusive borrows or a slice paired with its actual length.
fn definition(t: &[&str], sizes: bool) -> Option<Operation> {
    match t {
        [
            ty,
            _,
            "(",
            a,
            x,
            ",",
            b,
            y,
            ")",
            "{",
            "return",
            lhs,
            op,
            rhs,
            ";",
        ] if ty == a
            && ty == b
            && x != y
            && identifier(x)
            && identifier(y)
            && x == lhs
            && y == rhs =>
        {
            let operation = match *op {
                "+" => "wrapping_add",
                "-" => "wrapping_sub",
                "*" => "wrapping_mul",
                "/" => "div",
                "%" => "rem",
                "^" => "xor",
                "&" => "and",
                "|" => "or",
                _ => return None,
            };
            Some(Operation::Binary(integer(ty)?, operation))
        }
        [ty, _, "(", arg, x, ")", "{", "return", val, ";"]
            if ty == arg && x == val && identifier(x) =>
        {
            Some(Operation::Identity(integer(ty)?))
        }
        [
            "void",
            _,
            "(",
            a,
            "*",
            x,
            ",",
            b,
            "*",
            y,
            ")",
            "{",
            ty,
            old,
            "=",
            "*",
            left,
            ";",
            "*",
            dst,
            "=",
            "*",
            right,
            ";",
            "*",
            tail,
            "=",
            temp,
            ";",
        ] if a == b
            && a == ty
            && x != y
            && x != old
            && y != old
            && identifier(x)
            && identifier(y)
            && identifier(old)
            && x == left
            && x == dst
            && y == right
            && y == tail
            && old == temp =>
        {
            Some(Operation::Swap(integer(ty)?))
        }
        [
            ty,
            _,
            "(",
            "const",
            arg,
            "*",
            data,
            ",",
            "size_t",
            len,
            ")",
            "{",
            "return",
            path,
            "[",
            count,
            "-",
            "1",
            "]",
            ";",
        ] if sizes
            && ty == arg
            && data != len
            && identifier(data)
            && identifier(len)
            && data == path
            && len == count =>
        {
            Some(Operation::Last(integer(ty)?))
        }
        _ => None,
    }
}
