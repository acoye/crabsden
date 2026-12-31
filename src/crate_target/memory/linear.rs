//! Explicit destruction of a single-vector owner. Only a proven sequence
//! of extracting the vector, forgetting the empty shell and consuming the
//! allocation qualifies. All ordinary Drop code remains in the projection.
use super::{Edit, edit, local};
use crate::forward::{defined_names, name};
use syn::{ImplItem, Item, ItemImpl, parse_quote};

fn cleanup(items: &[Item], block: &ItemImpl) -> Option<Edit> {
    let syn::Type::Path(subject) = &*block.self_ty else {
        return None;
    };
    let owner = &subject.path.segments.first()?.ident;
    let param = &block.generics.type_params().next()?.ident;
    if block.trait_.is_some()
        || subject.path.segments.len() != 1
        || subject.path.leading_colon.is_some()
        || subject.qself.is_some()
        || syn::parse2::<syn::Ident>(quote::quote!(#owner)).is_err()
        || block.unsafety.is_some()
        || block.defaultness.is_some()
        || block.generics != parse_quote!(<#param>)
        || *block.self_ty != parse_quote!(#owner<#param>)
        || matches!(
            name(param).as_str(),
            "Vec" | "mem" | "std" | "core" | "Drop"
        )
    {
        return None;
    }
    let field = items.iter().find_map(|i| {
        let Item::Struct(s) = i else { return None };
        if s.ident != *owner || s.generics != block.generics || s.fields.len() != 1 {
            return None;
        }
        let field = s.fields.iter().next()?;
        if field.ty != parse_quote!(Vec<#param>) || !field.attrs.is_empty() {
            return None;
        }
        field.ident.as_ref()
    })?;
    let [ImplItem::Fn(method)] = block.items.as_slice() else {
        return None;
    };
    let id = &method.sig.ident;
    if method.sig != parse_quote!(fn #id(mut self)) || method.defaultness.is_some() {
        return None;
    }
    let body = &method.block;
    let value = local(body.stmts.first()?)?;
    let expected: syn::Block = parse_quote!({
        let #value = mem::replace(&mut self.#field, Vec::new());
        unsafe { mem::forget_linear(self) };
        #value.destroy_empty();
    });
    if *body != expected || matches!(name(value).as_str(), "mem" | "std" | "core" | "Vec") {
        return None;
    }
    // A standard Vec::default allocates no storage. The new, empty shell
    // must not run the owner's normal destructor. The extracted Vec drops
    // at block exit and therefore releases its original allocation exactly once.
    Some(edit(
        body,
        "linear-empty-vector",
        format!(
            "{{let {value}=mem::take(&mut self.{field});mem::forget(self);if !{value}.is_empty(){{::std::process::abort()}}}}"
        ),
    ))
}

pub(super) fn adapt(items: &[Item]) -> Option<Vec<Edit>> {
    let mut imported = false;
    for item in items {
        match item {
            Item::Use(_)
                if !imported
                    && (*item
                        == parse_quote!(
                            use core::mem;
                        )
                        || *item
                            == parse_quote!(
                                use std::mem;
                            )) =>
            {
                imported = true
            }
            Item::Struct(_) | Item::Fn(_) | Item::Impl(_) => {
                if defined_names(item)
                    .iter()
                    .any(|id| matches!(id.as_str(), "mem" | "std" | "core" | "Drop" | "Vec"))
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    if !imported {
        return None;
    }
    let changes = items
        .iter()
        .filter_map(|i| match i {
            Item::Impl(block) => cleanup(items, block),
            _ => None,
        })
        .collect::<Vec<_>>();
    (!changes.is_empty()).then_some(changes)
}
