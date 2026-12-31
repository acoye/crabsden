//! An impl can introduce its own proof level independently of the owner's
//! runtime lifetime. Validate the two binders separately and keep the latter.
use super::{definitions, parameter};
use crate::reverse;
use std::collections::BTreeSet;
use syn::{ImplItem, ItemImpl, ItemStruct, parse_quote, spanned::Spanned};

pub(super) fn validate(source: &str, item: &ItemImpl, data: &ItemStruct) -> Option<()> {
    let owner = &data.ident;
    let life = &data.generics.lifetimes().next()?.lifetime;
    if data.generics != parse_quote!(<#life>) || life.ident == "static" || life.ident == "_" {
        return None;
    }

    // Only a prefix of plain typed declarations can introduce parameters.
    // Validate each declaration in isolation and leave every other token
    // for the ordinary projection, including any method or macro.
    let mut keys = BTreeSet::new();
    let mut start = item.impl_token.span.byte_range().start;
    let mut text = String::new();
    for m in &item.items {
        let ImplItem::Macro(m) = m else { return None };
        let end = m.semi_token?.span.byte_range().end;
        let declaration = &source[m.mac.path.span().byte_range().start..end];
        if !declaration
            .split_once(':')
            .is_some_and(|(key, _)| !key.contains('='))
        {
            break;
        }
        if !keys.insert(parameter(declaration)?)
            || m.attrs.iter().any(|a| {
                !a.path().is_ident("doc")
                    || !matches!(&a.meta,syn::Meta::NameValue(pair)
                        if matches!(&pair.value,syn::Expr::Lit(v) if matches!(v.lit,syn::Lit::Str(_))))
            })
        {
            return None;
        }
        text.push_str(&source[start..m.span().byte_range().start]);
        text.push(' ');
        start = end;
    }
    text.push_str(&source[start..item.brace_token.span.close().byte_range().end]);
    let projected = reverse::project(&text).ok()?;
    let [level, logic, members @ ..] = projected.erasures.as_slice() else {
        return None;
    };
    let binding = text[level.start..level.end]
        .strip_prefix(',')?
        .split_whitespace()
        .collect::<Vec<_>>();
    let ["level", id] = binding.as_slice() else {
        return None;
    };
    if keys.is_empty()
        || keys.contains(id)
        || level.kind != "level"
        || logic.kind != "logic"
        || !text[logic.start..logic.end]
            .split_whitespace()
            .eq(["logic", *id])
        || syn::parse_str::<ItemImpl>(&projected.rust).ok()?
            != parse_quote!(impl<#life> Owns for #owner<#life> {})
    {
        return None;
    }
    definitions(&text, members)
}

#[cfg(test)]
mod tests {
    use crate::{crate_target::memory, reverse};

    const SOURCE: &str = "
        use core::marker::{Owns, Model};
        struct Depth(u8);
        impl Model for Depth { ghost Value = { ℕ }; }
        pub struct Loan<'t>(&'t mut Depth);
        unsafe impl<'t, level h> Owns for Loan<'t> logic h {
            /// Proof inputs.
            ghost origin: { Type h };
            ghost valid: { origin → Type h };
            ghost Value = { Unit };
            ghost decode = { sample.read };
            ghost definition = { sample.loan valid };
        }
        impl<'t> Loan<'t> {
            fn get(self) -> &'t mut Depth ensures { valid result } { self.0 }
        }";

    #[test]
    fn keeps_mutable_borrow_and_independently_checks_the_model() {
        for input in [
            SOURCE.to_owned(),
            SOURCE
                .replace("Owns, Model", "Model, Owns,")
                .replace('\n', "\r\n"),
        ] {
            let (body, edits) = memory::prepare(&input, false).unwrap();
            assert_eq!(body.len(), input.len());
            assert_eq!(body.lines().count(), input.lines().count());
            let model = edits.iter().find(|e| e.operation == "owns-impl").unwrap();
            assert!(input[model.range.clone()].contains("ghost valid:"));
            let projected = reverse::project(&body).unwrap();
            assert!(projected.rust.contains("Loan<'t>(&'t mut Depth)"));
            assert!(projected.rust.contains("fn get(self) -> &'t mut Depth"));
            assert!(projected.rust.contains("{ self.0 }"));
            assert!(!projected.rust.contains("Model"));
            assert_eq!(
                projected.erasures.last().unwrap().start,
                input.find("ensures").unwrap()
            );
        }
    }

    #[test]
    fn rejects_bad_lifetime_or_level_and_nonproof_members() {
        for bad in [
            SOURCE.replace("for Loan<'t>", "for Loan<'static>"),
            SOURCE.replace("impl<'t, level h>", "impl<'z, level h>"),
            SOURCE.replace("logic h", "logic q"),
            SOURCE.replace("logic h", ""),
            SOURCE.replace("ghost valid:", "ghost origin:"),
            SOURCE.replace("ghost valid:", "ghost definition:"),
            SOURCE.replace("ghost valid:", "#[cfg(unix)] ghost valid:"),
            SOURCE.replace("ghost valid:", "fn extra() {} ghost valid:"),
            SOURCE.replace("ghost valid:", "unsafe fn extra() {} ghost valid:"),
            SOURCE.replace("ghost valid:", "X!(); ghost valid:"),
            SOURCE.replace(
                "ghost definition",
                "ghost late: { Type h }; ghost definition",
            ),
            SOURCE.replace("origin → Type h", "} = { Unit"),
            SOURCE.replace(
                "impl Model for Depth {",
                "impl Model for Depth { fn side_effect() {}",
            ),
            SOURCE.replace("core::marker", "local::marker"),
            SOURCE.replace("Owns, Model", "Owns, Model as Other"),
            format!("use another::Model; {SOURCE}"),
            format!("{SOURCE} unsafe impl<'t> Send for Loan<'t> {{}}"),
        ] {
            assert!(reverse::module_syntax(&bad, false).is_err(), "{bad}");
        }
    }
}
