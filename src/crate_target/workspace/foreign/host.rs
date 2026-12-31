//! An isolated native library can leave a zero-argument foreign callback
//! and an opaque type abstract. Requiring a host at each use makes it
//! impossible to run an unbound callback or manufacture a foreign value.
use super::{Binding, ForeignReport, Operation, invalid};
use crate::{Result, forward::name};
use quote::quote;
use syn::{Item, parse_quote, spanned::Spanned};

pub(super) fn translate(file: &syn::File, report: &mut ForeignReport) -> Result<Option<String>> {
    let Some(block) = file.items.iter().find_map(|i| match i {
        Item::ForeignMod(b) if b.abi == parse_quote!(extern "Rattle") => Some(b),
        _ => None,
    }) else {
        return Ok(None);
    };
    let [decl] = block.items.as_slice() else {
        return Err(invalid());
    };
    let signature = super::declarations::declaration(decl)?;
    let hook = &signature.sig.ident;
    if block.unsafety.is_none()
        || !block.attrs.is_empty()
        || file.shebang.is_some()
        || !signature.attrs.is_empty()
        || signature.vis != parse_quote!(pub)
        || signature.sig != parse_quote!(fn #hook())
    {
        return Err(invalid());
    }
    let mut names = std::collections::BTreeSet::from([
        "CrabsdenHost".to_owned(),
        "__CrabsdenHost".to_owned(),
        name(hook),
    ]);
    if names.len() != 3 {
        return Err(invalid());
    }
    let mut calls = Vec::new();
    let mut opaque = None;
    report.bindings.push(Binding {
        name: name(hook),
        symbol: name(hook),
        definition: Operation::HostCallback,
    });
    for item in &file.items {
        match item {
            Item::ForeignMod(b) if std::ptr::eq(block, b) => (),
            Item::Fn(f) => {
                let id = &f.sig.ident;
                if !names.insert(name(id))
                    || calls.len() >= 128
                    || (*item != parse_quote!(pub fn #id() { #hook() })
                        && *item != parse_quote!(pub fn #id() { #hook(); }))
                {
                    return Err(invalid());
                }
                calls.push(id);
                report.bindings.push(Binding {
                    name: name(id),
                    symbol: name(hook),
                    definition: Operation::HostForwarder,
                });
            }
            Item::Mod(m) => {
                let module = &m.ident;
                let Some((_, entries)) = &m.content else {
                    return Err(invalid());
                };
                let [Item::ForeignMod(b)] = entries.as_slice() else {
                    return Err(invalid());
                };
                let [syn::ForeignItem::Type(t)] = b.items.as_slice() else {
                    return Err(invalid());
                };
                let ty = &t.ident;
                if !names.insert(name(module))
                    || !names.insert(name(ty))
                    || opaque.replace((module, ty)).is_some()
                    || *item
                        != parse_quote!(pub mod #module { unsafe extern "Rattle" { pub type #ty; } })
                {
                    return Err(invalid());
                }
                report.bindings.push(Binding {
                    name: format!("{module}::{ty}"),
                    symbol: name(ty),
                    definition: Operation::HostType,
                });
            }
            _ => return Err(invalid()),
        }
        report.replaced.push(item.span().byte_range());
    }
    if calls.is_empty() {
        return Err(invalid());
    }
    let associated = opaque.map(|(_, ty)| quote!(type #ty: ?Sized;));
    let alias = opaque.map(|(module, ty)| {
        quote!(
            pub mod #module {
                pub type #ty<__CrabsdenHost> = <__CrabsdenHost as super::CrabsdenHost>::#ty;
            }
        )
    });
    let generated = syn::parse2(quote! {
        pub trait CrabsdenHost {
            #associated
            fn #hook();
        }
        pub fn #hook<__CrabsdenHost: CrabsdenHost>() { __CrabsdenHost::#hook() }
        #(pub fn #calls<__CrabsdenHost: CrabsdenHost>() { #hook::<__CrabsdenHost>() })*
        #alias
    })
    .map_err(|_| invalid())?;
    Ok(Some(format!("\n{}", prettyplease::unparse(&generated))))
}
