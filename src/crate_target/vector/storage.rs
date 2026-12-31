//! Native vector allocation and destruction. The generated bound lives only
//! in the function-expression block. It has no methods, is never in scope for
//! the arguments, and cannot be implemented for a caller's element type.
use super::{Edit, Scan, forward};
use crate::reverse;
use std::{collections::BTreeMap, path::PathBuf};
use syn::{Expr, ExprCall, Item, PathArguments, Type, spanned::Spanned, visit::Visit};

pub(super) const PRIMITIVES: &[&str] = &[
    "bool", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
    "f32", "f64",
];

pub(super) fn reserved(name: &str) -> bool {
    matches!(name, "Vec" | "vec" | "String" | "Ok" | "Result") || PRIMITIVES.contains(&name)
}

// A crate-local import could bring an extension trait or a substitute vec!
// into scope. Permit only small, closed trees of ordinary declarations and
// local imports, with no trait definitions, macro providers or re-exports.
// Reuse the already bounded snapshot, never reopen user paths.
pub(super) fn closed(sources: &BTreeMap<PathBuf, String>) -> bool {
    if sources.len() > 32 || sources.values().map(String::len).sum::<usize>() > 512 * 1024 {
        return false;
    }
    sources.iter().all(|(path, text)| {
        if path.extension().is_none_or(|s| s != "rt") {
            return false;
        }
        let Ok(file) = reverse::module_syntax(text, false) else {
            return false;
        };
        let mut scan = Scan::default();
        for attr in &file.attrs {
            scan.visit_attribute(attr);
        }
        for item in &file.items {
            match item {
                Item::Mod(m)
                    if m.content.is_none() && m.attrs.iter().all(|a| a.path().is_ident("doc")) =>
                {
                    let name = forward::name(&m.ident);
                    if reserved(&name) || name == "std" {
                        return false;
                    }
                }
                Item::Use(u)
                    if u.leading_colon.is_none()
                        && matches!(u.vis, syn::Visibility::Inherited)
                        && u.attrs.is_empty()
                        && !super::glob(&u.tree)
                        && matches!(&u.tree, syn::UseTree::Path(p) if file
                            .items
                            .iter()
                            .any(|i| matches!(i, Item::Mod(m) if m.ident == p.ident)))
                        && forward::defined_names(item)
                            .iter()
                            .all(|n| !reserved(n) && n != "std") => {}
                _ => scan.visit_item(item),
            }
        }
        !scan.opaque && !scan.hidden_std
    })
}

pub(super) fn zero(ty: &str) -> &'static str {
    match ty {
        "bool" => "false",
        "f32" | "f64" => "0.0",
        _ => "0",
    }
}

fn zeros() -> String {
    let mut support = String::from("trait RrZero: ::std::marker::Copy { const ZERO: Self; }\n");
    for &ty in PRIMITIVES {
        let value = zero(ty);
        support.push_str(&format!(
            "impl RrZero for ::std::primitive::{ty} {{ const ZERO: Self = {value}; }}\n"
        ));
    }
    support
}

// Distinguish inferred element types from explicit primitive arguments.
// A concrete, unimplementable local bound makes rustc check both forms.
fn constructor(call: &ExprCall) -> Option<(&syn::ExprPath, String)> {
    let Expr::Path(p) = &*call.func else {
        return None;
    };
    let path = &p.path;
    if call.args.len() != 1
        || p.qself.is_some()
        || !p.attrs.is_empty()
        || path.leading_colon.is_some()
        || path.segments.len() != 2
        || path.segments[0].ident != "Vec"
        || path.segments[1].ident != "zeroed"
        || !path.segments[1].arguments.is_none()
    {
        return None;
    }
    match &path.segments[0].arguments {
        PathArguments::None => Some((p, String::new())),
        PathArguments::AngleBracketed(a) if a.args.len() == 1 => {
            let syn::GenericArgument::Type(Type::Path(t)) = a.args.first()? else {
                return None;
            };
            let id = t.path.get_ident()?;
            (t.qself.is_none() && PRIMITIVES.contains(&forward::name(id).as_str()))
                .then(|| (p, format!("::<::std::primitive::{id}>")))
        }
        _ => None,
    }
}

pub(super) fn vector(expr: &Expr) -> bool {
    matches!(expr, Expr::Call(call) if constructor(call).is_some())
        || matches!(expr, Expr::Macro(m) if m.mac.path.is_ident("vec"))
}

pub(super) fn allocate(call: &ExprCall, checked_graph: bool) -> Option<Edit> {
    let (path, args) = constructor(call)?;
    let helper = if checked_graph {
        "__rr_checked_zeroed"
    } else {
        "__rr_zeroed"
    };
    Some((
        path.span().byte_range(),
        format!(
            "({{ {}
            fn {helper}<T: RrZero>(len: usize) -> ::std::vec::Vec<T> {{
                let mut v = ::std::vec::Vec::new();
                if v.try_reserve_exact(len).is_err() {{ ::std::process::abort(); }}
                v.resize(len, T::ZERO);
                v
            }}
            {helper}{args}
        }})",
            zeros()
        ),
    ))
}

pub(super) fn extend(id: &syn::Ident, borrowed: bool) -> String {
    let deref = if borrowed { "*" } else { "" };
    format!("({{ {}
        fn __rr_extend<T: RrZero>(v: &mut ::std::vec::Vec<T>, n: usize) {{
            let ::std::option::Option::Some(len) = v.len().checked_add(n) else {{ ::std::process::abort(); }};
            if v.try_reserve_exact(n).is_err() {{ ::std::process::abort(); }}
            v.resize(len, T::ZERO);
        }}
        __rr_extend
    }})(&mut {deref}{id}, ", zeros())
}

pub(super) fn destroy(id: &syn::Ident) -> String {
    format!(
        "({{
        fn __rr_destroy<T>(v: ::std::vec::Vec<T>) {{
            if !v.is_empty() {{ ::std::process::abort(); }}
            ::std::mem::drop(v);
        }}
        __rr_destroy
    }})({id}"
    )
}
