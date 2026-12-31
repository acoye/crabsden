//! An unreachable named writer can be type-checked on a private wrapper
//! without installing Write on the original type. Require the exact inert
//! implementation so the changed receiver is never inspected or exposed.
use crate::forward::{defined_names, name};
use proc_macro2::{TokenStream, TokenTree};
use syn::{
    FnArg, Ident, ImplItem, Item, Pat, Stmt, UseTree, parse_quote,
    visit::{self, Visit},
};

pub(super) fn isolated(
    file: &syn::File,
    tokens: TokenStream,
    subject: &Ident,
    witness: &Ident,
) -> bool {
    let mut import = false;
    let mut unit = false;
    let mut writer = false;
    for item in &file.items {
        if *item
            == parse_quote!(
                use std::fmt::Write;
            )
        {
            if import {
                return false;
            }
            import = true;
            continue;
        }
        if defined_names(item).iter().any(|id| {
            matches!(
                id.as_str(),
                "std" | "Write" | "Ok" | "str" | "write" | "matches" | "format" | "assert"
            )
        }) {
            return false;
        }
        match item {
            Item::Use(u) if !matches!(&u.tree, UseTree::Path(p) if p.ident == "std") => {
                return false;
            }
            Item::Use(_) | Item::Trait(_) | Item::Fn(_) => {}
            Item::Struct(s) => {
                if s.ident == *subject {
                    unit = *item == parse_quote!(struct #subject;)
                        || *item == parse_quote!(#[derive(Drop)] struct #subject;);
                }
            }
            Item::Impl(i) => {
                let [ImplItem::Fn(method)] = i.items.as_slice() else {
                    continue;
                };
                let Some(FnArg::Typed(arg)) = method.sig.inputs.last() else {
                    continue;
                };
                let param = &arg.pat;
                if !matches!(&**param, Pat::Wild(p) if p.attrs.is_empty())
                    && !matches!(&**param, Pat::Ident(p) if p.attrs.is_empty() && p.by_ref.is_none() && p.mutability.is_none() && p.subpat.is_none())
                {
                    continue;
                }
                writer |= *item
                    == parse_quote!(impl Write for #witness {
                        fn write_str(&mut self, #param: &str) -> std::fmt::Result { Ok(()) }
                    });
            }
            _ => return false,
        }
    }
    if !import || !unit || !writer {
        return false;
    }
    let mut check = Closed(true);
    check.visit_file(file);
    // Account for declarations as well as every token inside macro arguments.
    // Neither identity may escape into executable code, types or imports.
    check.0
        && occurrences(tokens.clone(), &name(witness)) == 1
        && occurrences(tokens, &name(subject)) == 2
}

fn occurrences(tokens: TokenStream, id: &str) -> usize {
    tokens
        .into_iter()
        .map(|t| match t {
            TokenTree::Group(g) => occurrences(g.stream(), id),
            TokenTree::Ident(i) if name(&i) == id => 1,
            _ => 0,
        })
        .sum()
}

struct Closed(bool);

impl<'a> Visit<'a> for Closed {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.0 &= !matches!(stmt, Stmt::Item(_));
        visit::visit_stmt(self, stmt);
    }
    fn visit_use_glob(&mut self, _: &'a syn::UseGlob) {
        self.0 = false;
    }
    fn visit_macro(&mut self, mac: &'a syn::Macro) {
        self.0 &= ["format", "assert", "write", "matches"]
            .iter()
            .any(|id| mac.path.is_ident(id));
    }
    fn visit_attribute(&mut self, attr: &'a syn::Attribute) {
        self.0 &= !attr.path().is_ident("cfg") && !attr.path().is_ident("cfg_attr");
    }
}
