//! Project only the explicit reference implementation of a free asm fn.
//! The processor term is AnTT data. Never evaluate or emit its instructions.
use super::{Lexer, MAX_NESTING, fail};
use crate::{Diagnostic, Result};
use std::collections::BTreeMap;
use syn::visit::Visit;
use syn::{FnArg, GenericParam, Item, ItemFn, ReturnType, Stmt, Type};

pub(super) fn invalid(source: &str, at: usize) -> Diagnostic {
    fail(
        source,
        "processor-clause",
        "expected a free asm fn with one supported processor clause and a portable body",
        at,
    )
}

// Link the exact fn and opening brace offsets to a direct file/module item.
// A method or a nested item can have identical tokens but is never eligible.
#[derive(Default)]
pub(super) struct Markers(BTreeMap<usize, Option<usize>>);

impl Markers {
    pub(super) fn mark(&mut self, start: usize) {
        self.0.insert(start, None);
    }

    pub(super) fn contains(&self, start: usize) -> bool {
        self.0.contains_key(&start)
    }

    pub(super) fn attach(&mut self, start: usize, body: usize) {
        self.0.insert(start, Some(body));
    }

    pub(super) fn validate(
        &mut self,
        source: &str,
        file: &syn::File,
        rust_dialect: bool,
    ) -> Result<()> {
        if self.0.is_empty() {
            return Ok(());
        }
        if !rust_dialect {
            let mut pending = vec![file.items.as_slice()];
            while let Some(items) = pending.pop() {
                for item in items {
                    match item {
                        Item::Mod(m) => {
                            if let Some((_, children)) = &m.content {
                                pending.push(children);
                            }
                        }
                        Item::Fn(f) => {
                            let start = f.sig.fn_token.span.byte_range().start;
                            if let Some(body) = self.0.remove(&start)
                                && (body
                                    != Some(f.block.brace_token.span.open().byte_range().start)
                                    || !plain(f))
                            {
                                return Err(invalid(source, start));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some((&start, _)) = self.0.first_key_value() {
            return Err(invalid(source, start));
        }
        Ok(())
    }
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none() && p.path.get_ident().is_some_and(|id|
        matches!(id.to_string().as_str(), "bool" | "u8" | "u16" | "u32" | "u64" | "usize"
         | "i8" | "i16" | "i32" | "i64" | "isize" | "f32" | "f64")))
}

fn argument(ty: &Type) -> bool {
    let Type::Reference(reference) = ty else {
        return scalar(ty);
    };
    if reference
        .lifetime
        .as_ref()
        .is_some_and(|l| l.ident == "static")
    {
        return false;
    }
    let mut ty = &*reference.elem;
    loop {
        match ty {
            Type::Slice(s) => ty = &s.elem,
            Type::Array(a) => ty = &a.elem,
            Type::Path(p) => {
                return p.qself.is_none()
                    && p.path.segments.iter().all(|s| s.arguments.is_none())
                    && !p.path.is_ident("u128")
                    && !p.path.is_ident("i128");
            }
            _ => return false,
        }
    }
}

// A macro invocation can hide a placeholder or replace the entire fallback.
// The proof scanner separately validates and removes standalone prove! forms.
#[derive(Default)]
struct MacroCheck(bool);

impl Visit<'_> for MacroCheck {
    fn visit_macro(&mut self, mac: &syn::Macro) {
        self.0 |= !mac.path.is_ident("prove");
    }
}

fn plain(f: &ItemFn) -> bool {
    let sig = &f.sig;
    let mut macros = MacroCheck::default();
    macros.visit_item_fn(f);
    !macros.0
        && sig.asyncness.is_none()
        && sig.constness.is_none()
        && sig.abi.is_none()
        && sig.unsafety.is_none()
        && sig.variadic.is_none()
        && sig.ident.to_string().trim_start_matches("r#") != "main"
        && sig.generics.where_clause.is_none()
        && sig
            .generics
            .params
            .iter()
            .all(|p| matches!(p, GenericParam::Lifetime(l) if l.bounds.is_empty()))
        && sig
            .inputs
            .iter()
            .all(|p| matches!(p, FnArg::Typed(a) if argument(&a.ty)))
        && match &sig.output {
            ReturnType::Default => true,
            ReturnType::Type(_, ty) => {
                scalar(ty) || matches!(&**ty, Type::Tuple(t) if t.elems.is_empty())
            }
        }
        && !f.attrs.iter().any(|a| {
            a.path().get_ident().is_some_and(|id| {
                matches!(
                    id.to_string().as_str(),
                    "inline" | "lang" | "linear" | "partial" | "test" | "unconfined"
                )
            })
        })
        && f.block.stmts.iter().any(|s| match s {
            Stmt::Local(_) => true,
            Stmt::Expr(e, _) => !matches!(e, syn::Expr::Verbatim(_) | syn::Expr::Macro(_)),
            _ => false,
        })
}

pub(super) fn processor(lexer: &mut Lexer<'_>, at: usize) -> Result<()> {
    if !lexer.eat(r#""x86-64-v3""#)? && !lexer.eat(r#""x86-64-v4+vbmi2+vnni+vpopcntdq""#)? {
        return Err(invalid(lexer.source, at));
    }
    Ok(())
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// Validate the supported expression shapes, not the meaning or encoding of
// an instruction. Simple named terms may take one named width argument.
pub(super) fn payload(text: &str) -> bool {
    let text = text.trim();
    let Some(list) = text.strip_prefix("machine_code") else {
        let mut words = text.split_whitespace();
        let Some(head) = words.next() else {
            return false;
        };
        return (head == "body" || (head.starts_with("specs.") && head.split('.').all(identifier)))
            && words
                .next()
                .is_none_or(|word| matches!(word, "width32" | "width64"))
            && words.next().is_none();
    };
    let Some(inner) = list
        .trim_start()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    else {
        return false;
    };
    let mut depth = 0;
    let mut head = true;
    let mut lines = inner.split('\n').peekable();
    while let Some(line) = lines.next() {
        let mut rest = line.trim();
        if rest.starts_with("--") {
            if lines.peek().is_none() {
                return false; // The closing bracket would be part of the comment.
            }
            continue;
        }
        while !rest.is_empty() {
            let byte = rest.as_bytes()[0];
            match byte {
                b',' if !head && depth == 0 => head = true,
                b'(' if !head && depth < MAX_NESTING => {
                    head = true;
                    depth += 1;
                }
                b')' if !head && depth > 0 => depth -= 1,
                c if c.is_ascii_alphanumeric() => {
                    let end = rest
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    let word = &rest[..end];
                    if !identifier(word) && (head || !number(word)) {
                        return false;
                    }
                    head = false;
                    rest = rest[end..].trim_start();
                    continue;
                }
                _ => return false,
            }
            rest = rest[1..].trim_start();
        }
    }
    !head && depth == 0
}

fn number(word: &str) -> bool {
    let (radix, digits) = word.strip_prefix("0x").map_or((10, word), |s| (16, s));
    !digits.is_empty()
        && digits.bytes().any(|d| d != b'_')
        && digits.chars().all(|d| d == '_' || d.is_digit(radix))
}
