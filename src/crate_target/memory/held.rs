//! A closed module owning one allocation with a private integer payload.
//! Construction initializes exactly once. Extraction consumes the owner,
//! copies the payload and frees the allocation. There is no implicit release.
use super::{Edit, MemoryEdit, binding, edit, integer, integer_name, local};
use crate::forward::name;
use syn::{
    Expr, GenericArgument, Ident, ImplItem, ImplItemFn, Item, ItemImpl, Pat, PathArguments, Stmt,
    Type, parse_quote, spanned::Spanned,
};

// The normal projection will validate and record each ghost definition. Keep
// its exact source and offsets, changing only the enclosing impl header.
fn ownership(source: &str, owner: &Ident, proof: &ItemImpl) -> Option<Edit> {
    if *proof != parse_quote!(unsafe impl Owns for #owner { X!(); X!(); X!(); }) {
        return None;
    }
    for (item, expected) in proof.items.iter().zip(["Value", "decode", "definition"]) {
        let span = item.span().byte_range();
        let text = source.get(span)?;
        let (prefix, _) = text.split_once('=')?;
        if !prefix.split_whitespace().eq(["ghost", expected]) {
            return None;
        }
    }
    let start = proof.unsafety?.span.byte_range().start;
    let end = proof.self_ty.span().byte_range().start;
    Some((
        MemoryEdit {
            range: start..end,
            operation: "ownership-model",
        },
        "impl ".into(),
    ))
}

fn distinct(owner: &Ident, first: &Ident, second: &Ident) -> bool {
    name(first) != name(second)
        && [first, second].iter().all(|id| {
            name(id) != name(owner)
                && !matches!(name(id).as_str(), "allocate_one" | "deallocate_one")
        })
}

fn construct(owner: &Ident, ty: &Type, f: &ImplItemFn) -> Option<Edit> {
    let function = &f.sig.ident;
    let value = binding(f.sig.inputs.first()?)?;
    let slot = local(f.block.stmts.first()?)?;
    if !distinct(owner, value, slot)
        || *f
            != parse_quote! {
                pub fn #function(#value: #ty) -> #owner {
                    let #slot = allocate_one();
                    unsafe { *#slot.as_ptr() = #value };
                    #owner(#slot)
                }
            }
    {
        return None;
    }
    Some(edit(
        &f.block,
        "owned-allocation",
        format!("{{{owner}(Heap::new(Box::new(Cell::new({value}))))}}"),
    ))
}

fn consume(owner: &Ident, ty: &Type, f: &ImplItemFn) -> Option<Edit> {
    let function = &f.sig.ident;
    let [Stmt::Local(unpack), Stmt::Expr(Expr::Unsafe(body), None)] = f.block.stmts.as_slice()
    else {
        return None;
    };
    let Pat::TupleStruct(tuple) = &unpack.pat else {
        return None;
    };
    let Pat::Ident(p) = tuple.elems.first()? else {
        return None;
    };
    let slot = &p.ident;
    let value = local(body.block.stmts.first()?)?;
    if !distinct(owner, value, slot)
        || *f
            != parse_quote! {
                pub fn #function(self) -> #ty {
                    let #owner(#slot) = self;
                    unsafe {
                        let #value = *#slot.as_ptr();
                        deallocate_one(#slot);
                        #value
                    }
                }
            }
    {
        return None;
    }
    Some(edit(
        &f.block,
        "owned-release",
        "{Heap::into_inner(self.0).into_inner()}".into(),
    ))
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    let [
        imports @ ..,
        Item::Struct(holder),
        Item::Impl(proof),
        Item::Impl(send),
        Item::Impl(api),
    ] = file.items.as_slice()
    else {
        return None;
    };
    // No ambiguous bindings, extra access to the field, alternate destructor,
    // conditionally compiled declarations, exposed pointer or layout promise.
    if file.shebang.is_some()
        || !file
            .attrs
            .iter()
            .all(|a| a.path().is_ident("doc") || *a == parse_quote!(#![total]))
        || imports.len() != 3
        || !imports.contains(&parse_quote!(
            use std::alloc::{allocate_one, deallocate_one};
        ))
        || !imports.contains(&parse_quote!(
            use std::marker::Owns;
        ))
        || !imports.contains(&parse_quote!(
            use std::ptr::NonNull;
        ))
    {
        return None;
    }
    let owner = &holder.ident;
    let Type::Path(path) = &holder.fields.iter().next()?.ty else {
        return None;
    };
    let PathArguments::AngleBracketed(args) = &path.path.segments.first()?.arguments else {
        return None;
    };
    let GenericArgument::Type(ty) = args.args.first()? else {
        return None;
    };
    let [ImplItem::Fn(make), ImplItem::Fn(take)] = api.items.as_slice() else {
        return None;
    };
    // A masked ghost argument must never lose a runtime use due to a body
    // rewrite. Keep the existing guards in charge of all such functions.
    for f in [make, take] {
        let sig = f.sig.span().byte_range();
        let clauses = sig.end..f.block.span().byte_range().start;
        if source.get(sig.clone())? != preview.get(sig)? || source.get(clauses)?.contains("ghost") {
            return None;
        }
    }
    let mut header = api.clone();
    header.items.clear();
    if !integer(ty)
        || integer_name(&name(owner))
        || matches!(
            name(owner).as_str(),
            "std"
                | "Heap"
                | "Box"
                | "Cell"
                | "Send"
                | "NonNull"
                | "Owns"
                | "allocate_one"
                | "deallocate_one"
        )
        || *holder != parse_quote!(pub struct #owner(NonNull<#ty>);)
        || *send != parse_quote!(unsafe impl Send for #owner {})
        || header != parse_quote!(impl #owner {})
    {
        return None;
    }
    let range = imports.first()?.span().byte_range().start..imports.last()?.span().byte_range().end;
    // Cell preserves Send without granting Sync. ManuallyDrop prevents a
    // discarded value from implicitly freeing storage. Rust can warn about
    // unused values but cannot require linear consumption on every path.
    Some(vec![
        (
            MemoryEdit {
                range,
                operation: "ownership-storage",
            },
            "use std::cell::Cell; type Heap<T> = std::mem::ManuallyDrop<Box<Cell<T>>>; #[must_use]"
                .into(),
        ),
        edit(path, "owned-field", format!("Heap<{}>", quote::quote!(#ty))),
        ownership(source, owner, proof)?,
        edit(send, "owned-send", String::new()),
        construct(owner, ty, make)?,
        consume(owner, ty, take)?,
    ])
}
