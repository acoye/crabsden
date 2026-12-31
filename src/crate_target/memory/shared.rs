//! Check empty native auto-trait impls against the projected representation.
//! The proof-only Owns model identifies an owner but gives no trait evidence.
mod protocol;
use super::{Edit, edit, integer};
use crate::forward::name;
use std::collections::BTreeSet;
use syn::{Item, ItemStruct, Type, Visibility, parse_quote};

const BRAND: &str = "
type __RrBrand<T> = ::core::marker::PhantomData<::core::cell::Cell<fn(T) -> T>>;
";

// A private, invariant brand has no payload and owns no T. Cell prevents
// Sync, while the function type preserves invariance without requiring T: Send.
fn brand(data: &ItemStruct, changes: &mut Vec<Edit>) -> Option<()> {
    let owner = &data.ident;
    let param = &data.generics.type_params().next()?.ident;
    if data.generics != parse_quote!(<#param>)
        || matches!(name(param).as_str(), "Send" | "Sync" | "PhantomData")
        || name(param) == name(owner)
    {
        return None;
    }
    let mut found = false;
    for field in &data.fields {
        if field.ty == parse_quote!(PhantomData<*mut #param>) {
            changes.push(edit(
                &field.ty,
                "invariant-send-brand",
                format!("__RrBrand<{param}>"),
            ));
            found = true;
        } else if !integer(&field.ty) {
            return None;
        }
    }
    found.then_some(())
}

fn atomic(data: &ItemStruct, file: &syn::File) -> Option<()> {
    let Type::Path(path) = &data.fields.iter().next()?.ty else {
        return None;
    };
    let id = path.path.get_ident()?;
    if data.fields.len() != 1
        || path.qself.is_some()
        || !matches!(
            id.to_string().as_str(),
            "AtomicU8" | "AtomicU16" | "AtomicU32" | "AtomicU64" | "AtomicUsize" | "AtomicBool"
        )
    {
        return None;
    }
    file.items
        .iter()
        .any(|i| {
            *i == parse_quote!(use std::sync::atomic::{#id, Ordering};)
                || *i == parse_quote!(use std::sync::atomic::#id;)
        })
        .then_some(())
}

pub(super) fn adapt(
    source: &str,
    preview: &str,
    file: &syn::File,
    models: &[&ItemStruct],
) -> Option<(Vec<Edit>, String)> {
    if source.contains("__RrBrand")
        || source.contains("__rr_check")
        || file
            .attrs
            .iter()
            .any(|a| !a.path().is_ident("doc") && *a != parse_quote!(#![total]))
        || file
            .items
            .iter()
            .flat_map(crate::forward::defined_names)
            .any(|s| matches!(s.as_str(), "Send" | "Sync") || super::integer_name(&s))
    {
        return None;
    }
    let mut changes = vec![];
    let mut support = String::new();
    let mut checked = BTreeSet::new();
    for item in &file.items {
        let Item::Impl(i) = item else { continue };
        let Some((None, path, _)) = &i.trait_ else {
            continue;
        };
        if !path.is_ident("Send") && !path.is_ident("Sync") {
            continue;
        }
        let marker = path.get_ident()?;
        let Type::Path(ty) = &*i.self_ty else {
            return None;
        };
        let owner = &ty.path.segments.first()?.ident;
        let data = models.iter().copied().find(|s| s.ident == *owner)?;
        let (params, args, _) = data.generics.split_for_impl();
        if !checked.insert(name(owner))
            || data.attrs.iter().any(|a| !a.path().is_ident("doc"))
            || data
                .fields
                .iter()
                .any(|f| f.vis != Visibility::Inherited || !f.attrs.is_empty())
            || *i != parse_quote!(unsafe impl #params #marker for #owner #args {})
        {
            return None;
        }
        if !data.generics.params.is_empty() {
            if marker != "Send"
                || !file.items.iter().any(|u| {
                    *u == parse_quote!(
                        use std::marker::{Owns, PhantomData};
                    ) || *u
                        == parse_quote!(
                            use core::marker::{Owns, PhantomData};
                        )
                        || *u
                            == parse_quote!(
                                use std::marker::PhantomData;
                            )
                        || *u
                            == parse_quote!(
                                use core::marker::PhantomData;
                            )
                })
            {
                return None;
            }
            brand(data, &mut changes)?;
        } else if !data.fields.is_empty() {
            if marker == "Sync" && data.fields.iter().next()?.ty == parse_quote!(UnsafeCell<u8>) {
                protocol::adapt(source, file, models, data, &mut changes, &mut support)?;
            } else {
                atomic(data, file)?;
            }
        }
        let assertion = quote::quote! {
            const _: () = {
                fn __rr_check #params() {
                    fn __rr_check_bound<V: ::core::marker::#marker>() {}
                    __rr_check_bound::<#owner #args>();
                }
            };
        };
        support.push('\n');
        support.push_str(&assertion.to_string());
        changes.push(edit(i, "checked-auto-trait", String::new()));
    }
    if changes.is_empty() {
        return None;
    }
    if changes
        .iter()
        .any(|(e, _)| e.operation == "invariant-send-brand")
    {
        support.push_str(BRAND);
    }
    // Keep all original proof coordinates. Only append generated helpers.
    for (change, replacement) in &changes {
        let original = source.get(change.range.clone())?;
        if original != preview.get(change.range.clone())?
            || replacement.len() > original.len()
            || original.get(..replacement.len())?.contains(['\n', '\r'])
        {
            return None;
        }
    }
    Some((changes, support))
}

#[cfg(test)]
mod tests;
