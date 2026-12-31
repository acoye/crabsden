//! Rattle tests with a byte result report failure on any nonzero value.
//! Keep the original body in a byte-returning closure so explicit returns
//! and tail expressions have identical types. Rust's harness calls the
//! outer function through Termination, including in binary crates.
use crate::{Diagnostic, Result};
use std::ops::Range;
use syn::{Item, Meta, ReturnType, Type, spanned::Spanned};

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "test-status",
        "expected a direct synchronous #[test] function with no arguments, an unshadowed u8 result and no panic expectation",
    )
}

fn collect(items: &[Item], edits: &mut Vec<(Range<usize>, Range<usize>)>) -> Result<()> {
    for item in items {
        if let Item::Mod(m) = item
            && let Some((_, nested)) = &m.content
        {
            collect(nested, edits)?;
        }
        let Item::Fn(f) = item else { continue };
        let ReturnType::Type(_, ty) = &f.sig.output else {
            continue;
        };
        let Type::Path(p) = ty.as_ref() else { continue };
        if !p.path.is_ident("u8") || !f.attrs.iter().any(|a| a.path().is_ident("test")) {
            continue;
        }
        if p.qself.is_some()
            || f.sig.asyncness.is_some()
            || f.sig.unsafety.is_some()
            || f.sig.constness.is_some()
            || f.sig.variadic.is_some()
            || f.sig.abi.is_some()
            || !f.sig.inputs.is_empty()
            || !f.sig.generics.params.is_empty()
            || f.sig.generics.where_clause.is_some()
            || f.attrs.iter().filter(|a| a.path().is_ident("test")).count() != 1
            || f.attrs.iter().any(|a| {
                let key = a.path();
                !(matches!(&a.meta, Meta::Path(p) if p.is_ident("test"))
                    || key.is_ident("ignore")
                    || key.is_ident("doc")
                    || key.is_ident("cfg")
                    || key.is_ident("allow")
                    || key.is_ident("warn")
                    || key.is_ident("deny")
                    || key.is_ident("forbid"))
            })
            || items
                .iter()
                .any(|it| crate::forward::defined_names(it).contains(&"u8".to_string()))
        {
            return Err(invalid());
        }
        edits.push((
            ty.span().byte_range(),
            f.block.brace_token.span.join().byte_range(),
        ));
    }
    Ok(())
}

pub(crate) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("test") || !rust.contains("u8") {
        return Ok(0);
    }
    let file = syn::parse_file(rust).map_err(|_| invalid())?;
    let mut edits = Vec::new();
    collect(&file.items, &mut edits)?;
    let count = edits.len();
    for (ty, block) in edits.into_iter().rev() {
        let body = rust.get(block.clone()).ok_or_else(invalid)?;
        if ty.end > block.start || !body.starts_with('{') || !body.ends_with('}') {
            return Err(invalid());
        }
        let replacement = format!(
            "{{ <::std::process::ExitCode as ::core::convert::From<::core::primitive::u8>>::from((|| -> ::core::primitive::u8 {body})()) }}"
        );
        rust.replace_range(block, &replacement);
        rust.replace_range(ty, "::std::process::ExitCode");
    }
    Ok(count)
}
