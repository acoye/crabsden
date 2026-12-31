//! Unicode scalar contracts. The supported operations depend exclusively
//! on their argument. A neighboring lookup table never supplies a premise.
use super::{Contract, typed_inputs, words};
use syn::{Expr, Item, ItemFn, Lit, Type, parse_quote, spanned::Spanned};

pub(super) fn parse(
    target: &ItemFn,
    source: &str,
    clauses: &[crate::Erasure],
    total: bool,
) -> Option<Contract> {
    let [post] = clauses else { return None };
    if post.kind != "ensures"
        || post.start < target.sig.output.span().byte_range().end
        || post.end > target.block.brace_token.span.open().byte_range().start
    {
        return None;
    }
    let tokens = words(&source[post.start..post.end]);
    let ["ensures", "{", "result", "≡", rhs, "}"] = tokens.as_slice() else {
        return None;
    };
    if target.sig.output == parse_quote!(-> char) {
        let names = typed_inputs(target, total, false, "u8").ok()?;
        if matches!(names.as_slice(), [name] if name == rhs) {
            return Some(Contract::ByteToChar);
        }
    } else if target.sig.output == parse_quote!(-> bool)
        && *rhs == "true"
        && typed_inputs(target, total, false, "char").ok()?.len() == 1
    {
        return Some(Contract::CharBound);
    }
    None
}

// Only passive, immutable literal arrays and records may coexist with a
// selected body. Reject initializer code, references, paths and attributes.
// The planner also compares the declarations with their generated ASTs.
pub(super) fn literal(item: &Item) -> bool {
    let (ty, expr) = match item {
        Item::Static(s)
            if s.attrs.is_empty() && matches!(s.mutability, syn::StaticMutability::None) =>
        {
            (&*s.ty, &*s.expr)
        }
        Item::Const(c) if c.attrs.is_empty() && c.generics == syn::Generics::default() => {
            (&*c.ty, &*c.expr)
        }
        _ => return false,
    };
    let scalar = |e: &Expr| matches!(e, Expr::Lit(x) if x.attrs.is_empty() && matches!(x.lit, Lit::Char(_) | Lit::Int(_) | Lit::Bool(_)));
    match (ty, expr) {
        (Type::Array(ty), Expr::Array(a)) => {
            matches!(&*ty.elem, Type::Path(p) if p.qself.is_none() && p.path.get_ident().is_some())
                && matches!(&ty.len, Expr::Lit(l) if l.attrs.is_empty() && matches!(&l.lit, Lit::Int(i) if i.base10_parse::<usize>().ok() == Some(a.elems.len())))
                && a.attrs.is_empty()
                && a.elems.iter().all(scalar)
        }
        (Type::Path(p), Expr::Struct(s)) => {
            p.qself.is_none()
                && p.path.get_ident().is_some()
                && s.qself.is_none()
                && s.path == p.path
                && s.attrs.is_empty()
                && s.rest.is_none()
                && s.fields
                    .iter()
                    .all(|f| f.attrs.is_empty() && scalar(&f.expr))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{super::select, Contract};

    #[test]
    fn only_a_total_byte_cast_preserves_the_input_code_point() {
        let cast = "#[total] fn widen(n: u8) -> char ensures { result ≡ n } { n as char }";
        assert_eq!(select(cast, None, "widen"), Ok(Contract::ByteToChar));
        for bad in [
            cast.replace("#[total]", ""),
            cast.replace("#[total]", "#[partial]"),
            cast.replace("widen(", "widen<T>("),
            cast.replace("n: u8", "n: u32"),
            cast.replace("n: u8", "mut n: u8"),
            cast.replace("n: u8", "n: u8, m: u8"),
            cast.replace("-> char", "-> u32"),
            cast.replace("ensures", "requires { n < 128 } ensures"),
            cast.replace("result ≡ n", "result ≡ n + 1"),
            cast.replace("result ≡ n", "result ≡ result"),
            cast.replace("result ≡ n", "result ≡ n } ensures { ⊥"),
            cast.replace("n as char", "n as u32"),
            cast.replace("n as char", "'x'"),
            cast.replace("n as char", "let n = 23; n as char"),
            cast.replace("n as char", "(n & 127) as char"),
            format!("struct char; {cast}"),
        ] {
            assert!(select(&bad, None, "widen").is_err(), "{bad}");
        }
    }

    #[test]
    fn scalar_comparison_includes_the_last_legal_character() {
        let cmp = r#"#![total]
            fn fits(c: char) -> bool ensures { result ≡ true } { c <= '\u{10_FFFF}' }"#;
        assert_eq!(select(cmp, None, "fits"), Ok(Contract::CharBound));
        for bad in [
            cmp.replace("#![total]", ""),
            cmp.replace("char", "u32"),
            cmp.replace("bool", "char"),
            cmp.replace("true", "false"),
            cmp.replace("result ≡ true", "result ≡ c"),
            cmp.replace("ensures", "requires { c ≢ 1 } ensures"),
            cmp.replace("10_FFFF", "10_FFFE"),
            cmp.replace("<=", "<"),
            cmp.replace("<=", ">="),
            cmp.replace("c <=", "'a' <="),
            cmp.replace("c <=", "let c = 'a'; c <="),
            cmp.replace("10_FFFF}'", "10_FFFF}'suffix"),
        ] {
            assert!(select(&bad, None, "fits").is_err(), "{bad}");
        }
    }
}
