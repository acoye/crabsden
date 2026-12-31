//! Native Display has a generic writer method. Collapse a checked forwarding
//! pair to Rust's writer-independent fmt. Keep the write expression in place,
//! including its error return and the original order of field evaluations.
use crate::{Diagnostic, Result, forward};
use std::collections::BTreeSet;
use syn::{
    Expr, FnArg, Ident, ImplItem, ImplItemFn, Item, Lit, Pat, Stmt, Token, UseTree, parse_quote,
    punctuated::Punctuated, spanned::Spanned, visit::Visit,
};

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "display",
        "expected an unambiguous Display::fmt_to field write and an exact fmt forwarder",
    )
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Glob(_) => true,
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        _ => false,
    }
}

fn standard(items: &[Item]) -> bool {
    let mut found = false;
    for item in items {
        if let Item::Use(u) = item {
            if u.attrs.is_empty()
                && let UseTree::Path(root) = &u.tree
                && root.ident == "std"
                && let UseTree::Path(fmt) = &*root.tree
                && fmt.ident == "fmt"
                && let UseTree::Group(g) = &*fmt.tree
                && g.items.len() == 4
                && ["self", "Write", "Formatter", "Display"].iter().all(|id| {
                    g.items
                        .iter()
                        .any(|t| matches!(t, UseTree::Name(n) if n.ident == *id))
                })
            {
                if found {
                    return false;
                }
                found = true;
                continue;
            }
            if glob(&u.tree) {
                return false;
            }
        }
        if matches!(item, Item::Macro(_) | Item::ForeignMod(_))
            || forward::defined_names(item).iter().any(|id| {
                matches!(
                    id.as_str(),
                    "std" | "fmt" | "Formatter" | "Display" | "Write" | "write"
                )
            })
        {
            return false;
        }
    }
    found
}

fn writer(method: &ImplItemFn) -> Option<&Ident> {
    let FnArg::Typed(arg) = method.sig.inputs.last()? else {
        return None;
    };
    let Pat::Ident(binding) = &*arg.pat else {
        return None;
    };
    Some(&binding.ident)
}

fn field(expr: &Expr) -> bool {
    matches!(expr,Expr::Field(f) if f.attrs.is_empty() &&
        matches!(&*f.base,Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() && p.path.is_ident("self")))
}

// Check the token tree too. A generic-dependent expression, a hidden call or
// a named capture could change meaning when its method loses a type parameter.
fn field_write(method: &ImplItemFn, out: &Ident) -> bool {
    let [Stmt::Expr(Expr::Macro(m), None)] = method.block.stmts.as_slice() else {
        return false;
    };
    if !m.attrs.is_empty() || !m.mac.path.is_ident("write") {
        return false;
    }
    let Ok(args) = m
        .mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
    else {
        return false;
    };
    let mut args = args.iter();
    if args.next() != Some(&parse_quote!(#out)) {
        return false;
    }
    let Some(Expr::Lit(literal)) = args.next() else {
        return false;
    };
    let Lit::Str(template) = &literal.lit else {
        return false;
    };
    let text = template.value();
    let fields = text.matches("{}").count();
    literal.attrs.is_empty()
        && template.suffix().is_empty()
        && !text.replace("{}", "").contains(['{', '}'])
        && fields == args.len()
        && args.all(field)
}

#[derive(Default)]
struct Mentions(usize);

impl Visit<'_> for Mentions {
    fn visit_ident(&mut self, id: &Ident) {
        self.0 += usize::from(forward::name(id) == "fmt_to");
    }
    fn visit_macro(&mut self, mac: &syn::Macro) {
        if mac.tokens.to_string().contains("fmt_to") {
            self.0 += 1;
        }
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("fmt_to") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    if !standard(&file.items)
        || file
            .attrs
            .iter()
            .any(|a| a.path().is_ident("no_implicit_prelude"))
    {
        return Ok(0);
    }
    let structs: BTreeSet<_> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) if s.generics == syn::Generics::default() => {
                Some(forward::name(&s.ident))
            }
            _ => None,
        })
        .collect();
    let mut edits = Vec::new();
    for item in &file.items {
        let Item::Impl(i) = item else { continue };
        if !matches!(&i.trait_, Some((None, path, _)) if path.is_ident("Display"))
            || !i
                .items
                .iter()
                .any(|m| matches!(m, ImplItem::Fn(f) if f.sig.ident == "fmt_to"))
        {
            continue;
        }
        let syn::Type::Path(p) = &*i.self_ty else {
            return Err(invalid());
        };
        if !i.attrs.is_empty()
            || i.generics != syn::Generics::default()
            || p.qself.is_some()
            || !p
                .path
                .get_ident()
                .is_some_and(|id| structs.contains(&forward::name(id)))
        {
            return Err(invalid());
        }
        let [ImplItem::Fn(generic), ImplItem::Fn(forwarder)] = i.items.as_slice() else {
            return Err(invalid());
        };
        let out = writer(generic).ok_or_else(invalid)?;
        let dest = writer(forwarder).ok_or_else(invalid)?;
        let Some(param) = generic.sig.generics.type_params().next() else {
            return Err(invalid());
        };
        let w = &param.ident;
        if !generic.attrs.is_empty()
            || generic.sig
                != parse_quote!(fn fmt_to<#w: Write>(&self, #out: &mut Formatter<'_, #w>) -> fmt::Result)
            || matches!(
                forward::name(w).as_str(),
                "Write" | "Formatter" | "fmt" | "Display"
            )
            || *forwarder
                != parse_quote!(fn fmt(&self, #dest: &mut Formatter<'_>) -> fmt::Result { self.fmt_to(#dest) })
            || !field_write(generic, out)
        {
            return Err(invalid());
        }
        edits.push((
            generic.sig.span().byte_range(),
            format!("fn fmt(&self, {out}: &mut Formatter<'_>) -> fmt::Result"),
        ));
        // Formatter has an inherent write_fmt in Rust. Keep the checked
        // Write import live under deny(unused_imports) without performing IO.
        let at = generic.block.brace_token.span.open().byte_range().end;
        edits.push((
            at..at,
            " let _ = <Formatter<'_> as Write>::write_str; ".into(),
        ));
        edits.push((forwarder.span().byte_range(), String::new()));
    }
    let count = edits.len() / 3;
    if count == 0 {
        return Ok(0);
    }
    let mut mentions = Mentions::default();
    mentions.visit_file(&file);
    if mentions.0 != 2 * count {
        return Err(invalid());
    }
    for (range, mut replacement) in edits.into_iter().rev() {
        replacement.extend(
            rust[range.clone()]
                .chars()
                .filter(|c| matches!(c, '\n' | '\r')),
        );
        rust.replace_range(range, &replacement);
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_adapts_shadowed_formatting() {
        let template = r#"use std::fmt::{self, Display, Write, Formatter};
struct Count(u8);
impl Display for Count {
    fn fmt_to<W:Write>(&self, out:&mut Formatter<'_,W>) -> fmt::Result {write!(out, "{}", self.0)}
    fn fmt(&self, out:&mut Formatter<'_>) -> fmt::Result {self.fmt_to(out)}
}"#;
        for extra in [
            "use local as std;",
            "use custom::Display;",
            "use custom::write;",
            "macro_rules! write { () => {} }",
            "use custom::*;",
            "struct Formatter;",
        ] {
            let original = format!("{extra} {template}");
            let mut rust = original.clone();
            assert_eq!(adapt(&mut rust).unwrap(), 0);
            assert_eq!(rust, original);
        }
    }
}
