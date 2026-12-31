use super::{Binding, Operation, invalid};
use crate::Result;
use proc_macro2::{Ident, TokenStream};
use quote::{ToTokens, quote};
use std::collections::BTreeMap;
use syn::{
    Attribute, FnArg, Item, ItemForeignMod, ItemMod, Meta, Pat, Signature, Token, Visibility,
    ext::IdentExt,
    parse::{Parse, ParseStream},
    parse_quote,
};

// syn retains 'safe fn' in foreign blocks as verbatim tokens on some versions.
// Parse the complete declaration including the safety qualifier ourselves.
pub(super) struct Declaration {
    pub(super) attrs: Vec<Attribute>,
    pub(super) vis: Visibility,
    pub(super) sig: Signature,
}

impl Parse for Declaration {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        let vis = input.parse()?;
        if input.call(Ident::parse_any)? != "safe" {
            return Err(input.error("expected a safe declaration"));
        }
        let sig = input.parse()?;
        input.parse::<Token![;]>()?;
        Ok(Self { attrs, vis, sig })
    }
}

pub(super) fn declaration(item: &syn::ForeignItem) -> Result<Declaration> {
    syn::parse2(item.to_token_stream()).map_err(|_| invalid())
}

fn attribute(attr: &Attribute, key: &str) -> Option<String> {
    let Meta::NameValue(pair) = &attr.meta else {
        return None;
    };
    let syn::Expr::Lit(expr) = &pair.value else {
        return None;
    };
    let syn::Lit::Str(value) = &expr.lit else {
        return None;
    };
    (pair.path.is_ident(key) && expr.attrs.is_empty() && value.suffix().is_empty())
        .then(|| value.value())
}

fn ordinary(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|a| attribute(a, "doc").is_some())
}

fn parameter(arg: &FnArg) -> Result<&Ident> {
    if let FnArg::Typed(arg) = arg
        && let Pat::Ident(p) = &*arg.pat
    {
        return Ok(&p.ident);
    }
    Err(invalid())
}

fn body(op: Operation, sig: &Signature) -> Result<TokenStream> {
    let name = &sig.ident;
    let args = sig
        .inputs
        .iter()
        .map(parameter)
        .collect::<Result<Vec<_>>>()?;
    let ty = |s: &'static str| Ident::new(s, proc_macro2::Span::call_site());
    let (expected, expr): (Signature, _) = match (op, args.as_slice()) {
        (Operation::HostToNetwork16, [x]) => (
            parse_quote!(fn #name(#x: u16) -> u16),
            quote!(::core::primitive::u16::to_be(#x)),
        ),
        (Operation::Identity(width), [x]) => {
            let t = ty(width);
            (parse_quote!(fn #name(#x: #t) -> #t), quote!(#x))
        }
        (Operation::Last(width), [x]) => {
            let t = ty(width);
            (
                parse_quote!(fn #name(#x: &[#t]) -> #t),
                quote!(*#x.last().expect("nonempty slice required")),
            )
        }
        (Operation::Swap(width), [x, y]) if x != y => {
            let t = ty(width);
            (
                parse_quote!(fn #name(#x: &mut #t, #y: &mut #t)),
                quote!(::core::mem::swap(#x, #y)),
            )
        }
        (Operation::Binary(width, op), [x, y]) if x != y => {
            let t = ty(width);
            let expression = match op {
                "div" => quote!(#x / #y),
                "rem" => quote!(#x % #y),
                "and" => quote!(#x & #y),
                "or" => quote!(#x | #y),
                "xor" => quote!(#x ^ #y),
                "wrapping_add" | "wrapping_sub" | "wrapping_mul" => {
                    let method = ty(op);
                    quote!(::core::primitive::#t::#method(#x, #y))
                }
                _ => return Err(invalid()),
            };
            (parse_quote!(fn #name(#x: #t, #y: #t) -> #t), expression)
        }
        _ => return Err(invalid()),
    };
    if *sig != expected {
        return Err(invalid());
    }
    Ok(expr)
}

pub(super) fn c_block(
    block: &ItemForeignMod,
    symbols: &mut BTreeMap<String, Operation>,
    bindings: &mut Vec<Binding>,
) -> Result<TokenStream> {
    if block.unsafety.is_none()
        || block.abi != parse_quote!(extern "C")
        || block.items.is_empty()
        || block.items.len() > 256
        || !ordinary(&block.attrs)
    {
        return Err(invalid());
    }
    let mut result = TokenStream::new();
    for item in &block.items {
        let Declaration { attrs, vis, sig } = declaration(item)?;
        let mut total = false;
        let mut link = None;
        for attr in &attrs {
            if let Some(name) = attribute(attr, "link_name") {
                if link.replace(name).is_some() {
                    return Err(invalid());
                }
            } else if matches!(&attr.meta, Meta::Path(p) if p.is_ident("total")) && !total {
                total = true;
            } else if !ordinary(std::slice::from_ref(attr)) {
                return Err(invalid());
            }
        }
        let name = sig.ident.to_string();
        let symbol = link.unwrap_or_else(|| name.clone());
        let definition = if symbol == "htons" {
            Operation::HostToNetwork16
        } else {
            symbols.remove(&symbol).ok_or_else(invalid)?
        };
        let expr = body(definition, &sig)?;
        result.extend(quote!(#vis #sig { #expr }));
        bindings.push(Binding {
            name,
            symbol,
            definition,
        });
    }
    Ok(result)
}

// Only the standard, owned, zero-argument String constructor and its
// language destructor are represented. Never synthesize an opaque type.
pub(super) fn string_module(m: &ItemMod, bindings: &mut Vec<Binding>) -> Result<TokenStream> {
    let (_, items) = m.content.as_ref().ok_or_else(invalid)?;
    let [Item::ForeignMod(block), Item::Impl(drop)] = items.as_slice() else {
        return Err(invalid());
    };
    let [path] = block.attrs.as_slice() else {
        return Err(invalid());
    };
    let [syn::ForeignItem::Type(ty), ctor] = block.items.as_slice() else {
        return Err(invalid());
    };
    let [rename] = ty.attrs.as_slice() else {
        return Err(invalid());
    };
    let Declaration { attrs, vis, sig } = declaration(ctor)?;
    let [total, new] = attrs.as_slice() else {
        return Err(invalid());
    };
    let name = &sig.ident;
    let alias = &ty.ident;
    let module = &m.ident;
    let visibility = &m.vis;
    if m.unsafety.is_some()
        || crate::forward::name(alias) == "Drop"
        || !ordinary(&m.attrs)
        || block.unsafety.is_none()
        || block.abi != parse_quote!(extern "Rust")
        || attribute(path, "rust_path").as_deref() != Some("std::string")
        || attribute(rename, "rust_name").as_deref() != Some("String")
        || ty.vis != parse_quote!(pub)
        || ty.generics != syn::Generics::default()
        || vis != parse_quote!(pub)
        || sig != parse_quote!(fn #name() -> #alias)
        || !matches!(&total.meta, Meta::Path(p) if p.is_ident("total"))
        || attribute(new, "rust_name").as_deref() != Some("String::new")
        || *drop != parse_quote!(unsafe impl Drop for #alias { #[total] fn drop(&mut self); })
    {
        return Err(invalid());
    }
    bindings.push(Binding {
        name: format!("{module}::{name}"),
        symbol: "std::string::String::new".into(),
        definition: Operation::StringNew,
    });
    Ok(quote! {
        #visibility mod #module {
            pub type #alias = ::std::string::String;
            pub fn #name() -> #alias { ::std::string::String::new() }
        }
    })
}
