//! An unconstructed private pointer slot can use pointer-sized, Send-only
//! storage. Never turn a live pointer into an integer or invent a pointee.
use super::super::{Edit, edit};
use crate::forward::{defined_names, name};
use syn::{Item, Type, UseTree, parse_quote, spanned::Spanned, visit::Visit};

struct Access {
    owner: String,
    possible: bool,
}

impl Visit<'_> for Access {
    fn visit_ident(&mut self, id: &syn::Ident) {
        self.possible |= name(id) == self.owner;
    }

    fn visit_item_mod(&mut self, _: &syn::ItemMod) {
        // Descendants could reach the constructor even in another file.
        self.possible = true;
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        self.possible |= !matches!(&item.tree, UseTree::Path(p)
            if p.ident == "std" || p.ident == "core");
        syn::visit::visit_item_use(self, item);
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.possible = true;
    }

    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.possible |= !a.path().is_ident("doc");
    }
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<(Vec<Edit>, String)> {
    if source.contains("__RrP")
        || source.contains("__rr_check")
        || file.attrs.iter().any(|a| !a.path().is_ident("doc"))
        || file
            .items
            .iter()
            .flat_map(defined_names)
            .any(|s| matches!(s.as_str(), "Send" | "Vec" | "u8"))
    {
        return None;
    }
    let send = file.items.iter().find_map(|item| match item {
        Item::Impl(i) if matches!(&i.trait_, Some((None, path, _)) if path.is_ident("Send")) => {
            Some(i)
        }
        _ => None,
    })?;
    let Type::Path(ty) = &*send.self_ty else {
        return None;
    };
    let owner = &ty.path.segments.first()?.ident;
    let data = file.items.iter().find_map(|item| match item {
        Item::Struct(s) if s.ident == *owner => Some(s),
        _ => None,
    })?;
    let param = &data.generics.type_params().next()?.ident;
    let vis = &data.vis;
    if name(param) == name(owner)
        || matches!(name(param).as_str(), "Vec" | "Send" | "u8" | "__RrP")
        || *data != parse_quote!(#vis struct #owner<#param>(Vec<#param>, *mut u8);)
        || *send
            != parse_quote!(unsafe impl<#param> Send for #owner<#param> where Vec<#param>: Send {})
    {
        return None;
    }
    let mut access = Access {
        owner: name(owner),
        possible: false,
    };
    for item in &file.items {
        match item {
            Item::Struct(s) if s == data => {}
            Item::Impl(i) if i == send => {}
            // Every Owns impl was separately checked to be proof-only.
            Item::Impl(i) if matches!(&i.trait_, Some((None, path, _)) if path.is_ident("Owns")) => {
            }
            _ => access.visit_item(item),
        }
    }
    let slot = &data.fields.iter().nth(1)?.ty;
    let alias = "__RrP";
    if access.possible
        || source
            .get(slot.span().byte_range())?
            .get(..alias.len())?
            .contains(['\n', '\r'])
    {
        return None;
    }
    for range in [data.span().byte_range(), send.span().byte_range()] {
        if source.get(range.clone())? != preview.get(range)? {
            return None;
        }
    }
    let assertion = quote::quote! {
        type __RrP = ::core::cell::Cell<::core::sync::atomic::AtomicPtr<::core::primitive::u8>>;
        const _: () = {
            fn __rr_check<#param>() where ::std::vec::Vec<#param>: ::core::marker::Send {
                fn __rr_bound<A: ::core::marker::Send>() {}
                __rr_bound::<#owner<#param>>();
            }
        };
    };
    Some((
        vec![
            edit(slot, "unused-pointer-slot", alias.into()),
            edit(send, "checked-auto-trait", String::new()),
        ],
        format!("\n{assertion}\n"),
    ))
}
