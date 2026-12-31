//! Parse access::thread_local! as declarations without executing the macro.
use super::{Edit, invalid, stage};
use crate::{Result, forward};
use quote::quote;
use syn::{
    Attribute, Expr, Ident, Item, Path, Token, Type, Visibility,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
    spanned::Spanned,
};

struct Declaration {
    docs: Vec<Attribute>,
    paths: Vec<Path>,
    vis: Visibility,
    id: Ident,
    ty: Type,
    initial: Expr,
}

impl Parse for Declaration {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut docs = input.call(Attribute::parse_outer)?;
        let paths = if docs.last().is_some_and(|a| a.path().is_ident("uses")) {
            let attrs = docs.pop().unwrap();
            let paths = attrs.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)?;
            if paths.is_empty() {
                return Err(input.error("expected a nonempty uses clause"));
            }
            paths.into_iter().collect()
        } else {
            vec![]
        };
        if !docs.iter().all(|a| {
            a.path().is_ident("doc")
                && matches!(&a.meta,syn::Meta::NameValue(v) if matches!(v.value,Expr::Lit(_)))
        }) {
            return Err(input.error("expected only documentation and one uses clause"));
        }
        let vis = input.parse()?;
        input.parse::<Token![static]>()?;
        let id = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty = input.parse()?;
        input.parse::<Token![=]>()?;
        let initial = input.parse()?;
        Ok(Self {
            docs,
            paths,
            vis,
            id,
            ty,
            initial,
        })
    }
}

impl Declaration {
    fn emit(&self) -> Result<String> {
        let Self {
            docs,
            paths,
            vis,
            id,
            ty,
            initial,
        } = self;
        let constant = quote::format_ident!("__rr_stage_{}", forward::name(id));
        let level = stage(paths)?
            .parse::<proc_macro2::TokenStream>()
            .map_err(|_| invalid("invalid stage"))?;
        Ok(quote!(
            #[allow(non_upper_case_globals)]
            const #constant:u64 = #level;
            #[doc(hidden)]
            #[allow(non_snake_case)]
            #vis mod #id {
                #[derive(Clone, Copy)]
                pub struct LocalKey;
                // A reference to the key names its LocalKey type, which in
                // turn uses the storage slot. They occupy consecutive stages.
                pub const __RR_STAGE:u64 = super::#constant.saturating_add(1);
                impl LocalKey { pub const __RR_STAGE:u64 = self::__RR_STAGE; }
                pub mod SLOT { pub const __RR_STAGE:u64 = super::super::#constant; }
            }
            #(#docs)*
            #vis const #id: #id::LocalKey = #id::LocalKey;
            impl #id::LocalKey {
                pub fn replace(self, __rr_new:#ty) -> #ty {
                    static __RR_LOCAL_KEY: crate::__rr_tls::Key<#ty> = crate::__rr_tls::Key::new(#constant);
                    // Store first so recursive initialization sees the new value.
                    match __RR_LOCAL_KEY.replace(::std::option::Option::Some(__rr_new)) {
                        ::std::option::Option::Some(__rr_old) => __rr_old,
                        ::std::option::Option::None => #initial,
                    }
                }
            }
        ).to_string())
    }
}

fn glob(tree: &syn::UseTree) -> bool {
    match tree {
        syn::UseTree::Glob(_) => true,
        syn::UseTree::Group(g) => g.items.iter().any(glob),
        syn::UseTree::Path(p) => glob(&p.tree),
        _ => false,
    }
}

pub(super) fn macros(file: &syn::File, source: &str, edits: &mut Vec<Edit>) -> Result<bool> {
    let mut imported = None;
    let mut ambiguous = ["__RR_LOCAL_KEY", "__rr_new", "__rr_old"]
        .iter()
        .any(|id| source.contains(id));
    for item in &file.items {
        if let Item::Use(u) = item {
            if *u
                == syn::parse_quote!(
                    use access::thread_local;
                )
            {
                ambiguous |= imported.replace(u.span().byte_range()).is_some();
                continue;
            }
            ambiguous |= glob(&u.tree);
        }
        ambiguous |= forward::defined_names(item)
            .iter()
            .any(|n| matches!(n.as_str(), "std" | "access" | "thread_local"));
        ambiguous |= matches!(item,Item::Macro(m) if m.ident.is_some());
    }
    let mut matched = false;
    for item in &file.items {
        let Item::Macro(m) = item else { continue };
        if m.mac.path != syn::parse_quote!(access::thread_local)
            && !(imported.is_some() && m.mac.path.is_ident("thread_local"))
        {
            continue;
        }
        if ambiguous || m.ident.is_some() || !m.attrs.is_empty() {
            return Err(invalid("ambiguous or conditional thread-local declaration"));
        }
        let keys = m
            .mac
            .parse_body_with(Punctuated::<Declaration, Token![;]>::parse_terminated)
            .map_err(|e| invalid(format!("invalid access declaration: {e}")))?;
        if keys.is_empty() {
            return Err(invalid("no access declarations"));
        }
        let mut replacement = String::new();
        for key in keys {
            replacement.push_str(&key.emit()?);
            replacement.push(' ');
        }
        edits.push((item.span().byte_range(), replacement));
        matched = true;
    }
    if matched && let Some(range) = imported {
        edits.push((range, String::new()));
    }
    Ok(matched)
}
