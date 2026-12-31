//! A separately compiled Rust companion. Only reviewed record derives are
//! reinstated, without copying external build scripts or source manifests.
use super::{Result, invalid};
use crate::{modules::Resolution, package::Package};
use quote::quote;
use syn::{FnArg, Ident, Item, Pat, ReturnType, parse::Parser, parse_quote};

impl Resolution {
    pub(crate) fn owned_parser_package(
        &self,
        package: &mut Package,
        name: &str,
        selected: &str,
    ) -> Result<()> {
        let rt = package.file("src/lib.rt").ok_or_else(invalid)?;
        let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
        let mut file = syn::parse_file(projection.file("src/lib.rs").ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        for omission in &self.serde_omissions {
            let key = omission.type_path.rsplit("::").next().ok_or_else(invalid)?;
            let record = file
                .items
                .iter_mut()
                .find_map(|it| match it {
                    Item::Struct(s) if crate::forward::name(&s.ident) == key => Some(s),
                    _ => None,
                })
                .ok_or_else(invalid)?;
            record
                .attrs
                .push(parse_quote!(#[derive(::serde::Deserialize)]));
            for edit in &omission.attributes {
                let attrs = syn::Attribute::parse_outer
                    .parse_str(&edit.original)
                    .map_err(|_| invalid())?;
                if matches!(attrs.as_slice(), [a] if a.path().is_ident("serde") &&
                    a.parse_args::<syn::Path>().is_ok_and(|p|p.is_ident("deny_unknown_fields")))
                {
                    record
                        .attrs
                        .push(parse_quote!(#[serde(deny_unknown_fields)]));
                }
            }
        }
        let selected: Ident = syn::parse_str(selected).map_err(|_| invalid())?;
        let mut sig = file
            .items
            .iter()
            .find_map(|i| match i {
                Item::Fn(f) if f.sig.ident == selected => Some(f.sig.clone()),
                _ => None,
            })
            .ok_or_else(invalid)?;
        let ReturnType::Type(_, destination) = &sig.output else {
            return Err(invalid());
        };
        sig.generics = Default::default();
        sig.inputs.pop().ok_or_else(invalid)?;
        let mut args = Vec::new();
        let mut trees = false;
        for arg in &mut sig.inputs {
            let FnArg::Typed(arg) = arg else {
                return Err(invalid());
            };
            let Pat::Ident(i) = &*arg.pat else {
                return Err(invalid());
            };
            let id = &i.ident;
            if super::tree_argument(&arg.ty) {
                *arg.ty = parse_quote!(Vec<::serde_json::Value>);
                trees = true;
                args.push(quote!(#id.iter().map(|value| super::from_serde_json(value).expect("default serde_json features")).collect()));
            } else if *arg.ty == parse_quote!(&[u8])
                || *arg.ty == parse_quote!(&str)
                || *arg.ty == parse_quote!(&::std::path::Path)
            {
                args.push(quote!(#id));
            } else {
                return Err(invalid());
            }
        }
        let p = self.error_parameter.as_ref().ok_or_else(invalid)?;
        let error: Ident = syn::parse_str(p.type_path.rsplit("::").next().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let variant: Ident = syn::parse_str(&p.variant).map_err(|_| invalid())?;
        let wrapper = quote! {
            pub mod original {
                ::core::include!("bridge.rs");
                pub type #error = crate::#error<::serde_json::Error>;
                impl ::core::convert::From<::serde_json::Error> for #error {
                    fn from(cause: ::serde_json::Error) -> Self { Self::#variant(cause) }
                }
                pub #sig {
                    crate::#selected(#(#args,)*parse_owned::<#destination>)
                }
            }
        };
        let mut source = prettyplease::unparse(&file);
        if trees {
            source.push_str(include_str!("../bridge.rs"));
        }
        let wrapper = syn::parse2(wrapper).map_err(|_| invalid())?;
        source.push_str(&prettyplease::unparse(&wrapper));
        package.add(
            "adapters/serde_json_owned/Cargo.toml",
            include_str!("../../../../../runtime/json_owned/Cargo.toml").into(),
        );
        package.add(
            "adapters/serde_json_owned/Cargo.lock",
            include_str!("../../../../../runtime/json_owned/Cargo.lock").into(),
        );
        package.add(
            "adapters/serde_json_owned/src/bridge.rs",
            include_str!("../../../../../runtime/json_owned/src/bridge.rs").into(),
        );
        package.add("adapters/serde_json_owned/src/lib.rs", source);
        package.report.obligations.push(format!("Pass a typed byte parser as the final argument to {selected}. The projection maps its error directly to the original variant. The separate adapters/serde_json_owned crate binds original::{selected} to patched serde_json 1.0.157, reinstates reviewed Deserialize derives and field checks, and restores the concrete JSON error conversion. Only the generic projection was compiled during migration. The companion uses Serde 1.0.230 even for sources locked to the yanked 1.0.229. Review the pins and dependency features before separately building it with cargo build --locked."));
        Ok(())
    }
}
