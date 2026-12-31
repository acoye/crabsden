//! A local integer, written and read through one private pointer. An
//! address round trip is an identity only if it uses that very pointer
//! and its unmodified address. No computed addresses or other operations.
use super::{Edit, binding, edit, integer, local};
use crate::forward::name;
use std::collections::BTreeSet;
use syn::{Expr, Ident, Item, ItemFn, Pat, Stmt, parse_quote};

fn operand(expr: &Expr, parameters: &BTreeSet<String>) -> bool {
    match expr {
        Expr::Lit(e) => e.attrs.is_empty() && matches!(e.lit, syn::Lit::Int(_)),
        Expr::Path(p) => {
            p.attrs.is_empty()
                && p.qself.is_none()
                && p.path
                    .get_ident()
                    .is_some_and(|id| parameters.contains(&name(id)))
        }
        _ => false,
    }
}

fn reserved(id: &Ident) -> bool {
    matches!(
        name(id).as_str(),
        "core" | "addr" | "with_addr" | "store" | "load"
    )
}

fn rewrite(f: &ItemFn, address: bool) -> Option<Edit> {
    let syn::ReturnType::Type(_, ty) = &f.sig.output else {
        return None;
    };
    if !integer(ty) {
        return None;
    }
    let mut parameters = BTreeSet::new();
    let mut arguments = vec![];
    for arg in &f.sig.inputs {
        let id = binding(arg)?;
        if reserved(id) || !parameters.insert(name(id)) {
            return None;
        }
        arguments.push(id);
    }
    let function = &f.sig.ident;
    if f.sig != parse_quote!(fn #function(#(#arguments: #ty),*) -> #ty) {
        return None;
    }
    let [
        Stmt::Local(slot),
        base,
        Stmt::Expr(Expr::Unsafe(body), None),
    ] = f.block.stmts.as_slice()
    else {
        return None;
    };
    let Pat::Type(t) = &slot.pat else { return None };
    let Pat::Ident(i) = &*t.pat else { return None };
    let target = &i.ident;
    let pointer = local(base)?;
    let initial = &*slot.init.as_ref()?.expr;
    let statements = &body.block.stmts;
    let Stmt::Expr(Expr::Call(call), Some(_)) = statements.get(usize::from(address))? else {
        return None;
    };
    let value = call.args.last()?;
    if !operand(initial, &parameters) || !operand(value, &parameters) {
        return None;
    }
    let mut names = parameters;
    for id in [target, pointer] {
        if reserved(id) || !names.insert(name(id)) {
            return None;
        }
    }
    let action: syn::Block = if address {
        let saved = local(statements.first()?)?;
        if reserved(saved) || !names.insert(name(saved)) {
            return None;
        }
        parse_quote!({
            let #saved = addr(#pointer);
            store(with_addr(#pointer, #saved), #value);
            load(#pointer)
        })
    } else {
        parse_quote!({store(#pointer,#value); load(#pointer)})
    };
    if *f.block
        != parse_quote!({
            let mut #target: #ty = #initial;
            let #pointer = &raw mut #target;
            unsafe #action
        })
    {
        return None;
    }
    let safe = quote::quote!({
        let mut #target: #ty = #initial;
        let #pointer = &mut #target;
        *#pointer = #value;
        *#pointer
    });
    Some(edit(&f.block, "local-store-load", safe.to_string()))
}

pub(super) fn adapt(items: &[Item]) -> Option<Vec<Edit>> {
    let mut edits = Vec::new();
    let mut address = None;
    for item in items {
        match item {
            Item::Use(import) if address.is_none() => {
                address = Some(
                    if *import
                        == parse_quote!(
                            use core::operations::{addr, load, store, with_addr};
                        )
                    {
                        true
                    } else if *import
                        == parse_quote!(
                            use core::operations::{load, store};
                        )
                    {
                        false
                    } else {
                        return None;
                    },
                );
                edits.push(edit(import, "operations-import", String::new()));
            }
            Item::Fn(f) if !reserved(&f.sig.ident) => {}
            _ => return None,
        }
    }
    let address = address?;
    for item in items {
        if let Item::Fn(f) = item {
            edits.push(rewrite(f, address)?);
        }
    }
    (edits.len() > 1).then_some(edits)
}
