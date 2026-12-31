use super::*;
use crate::{modules::Resolution, package::Package};
use quote::quote;
use syn::{FnArg, GenericArgument, Pat, PathArguments, ReturnType, Type};

pub(crate) fn contract() -> Diagnostic {
    Diagnostic::new(
        "totality-zip",
        "an external ZIP reader cannot carry a totality or Anneal claim",
    )
}

// Specialize the generic projection only in the companion. Restore each
// omitted From implementation for the original concrete tuple payload.
fn wrapper(
    source: &str,
    selected: &str,
    evidence: &ErrorParameter,
    filesystem: bool,
    features: &mut Vec<&'static str>,
) -> Result<String> {
    let file = syn::parse_file(source).map_err(|_| invalid())?;
    if file
        .items
        .iter()
        .any(|i| forward::defined_names(i).iter().any(|id| id == "original"))
    {
        return Err(invalid());
    }
    let mut sig = file
        .items
        .iter()
        .find_map(|i| match i {
            Item::Fn(f) if name(&f.sig.ident) == selected => Some(f.sig.clone()),
            _ => None,
        })
        .ok_or_else(invalid)?;
    let function = sig.ident.clone();
    let error =
        syn::parse_str::<Ident>(evidence.type_path.rsplit("::").next().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
    let mut types = Vec::<Type>::new();
    let mut conversions = Vec::new();
    for (argument, variant) in std::iter::once((&evidence.argument, &evidence.variant)).chain(
        evidence
            .additional
            .iter()
            .map(|p| (&p.argument, &p.variant)),
    ) {
        let ty: Type = match argument.as_str() {
            "zip::result::ZipError" => parse_quote!(::zip::result::ZipError),
            "serde_json::Error" => {
                features.push("\"serde_json\"");
                parse_quote!(::serde_json::Error)
            }
            "png::DecodingError" => {
                features.push("\"png\"");
                parse_quote!(::png::DecodingError)
            }
            _ => return Err(invalid()),
        };
        if evidence.omitted_from.contains(variant) {
            let variant = syn::parse_str::<Ident>(variant).map_err(|_| invalid())?;
            conversions.push(quote! {
                impl ::core::convert::From<#ty> for #error {
                    fn from(cause: #ty) -> Self { Self::#variant(cause) }
                }
            });
        }
        types.push(ty);
    }
    if sig.generics.type_params().count() != types.len() {
        return Err(invalid());
    }
    sig.generics.params = sig
        .generics
        .params
        .into_iter()
        .filter(|p| matches!(p, syn::GenericParam::Lifetime(_)))
        .collect();
    let mut args = Vec::<Expr>::new();
    let mut inputs = syn::punctuated::Punctuated::new();
    for arg in sig.inputs {
        let FnArg::Typed(a) = &arg else {
            return Err(invalid());
        };
        let Pat::Ident(i) = &*a.pat else {
            return Err(invalid());
        };
        if i.subpat.is_some() || i.by_ref.is_some() {
            return Err(invalid());
        }
        let id = &i.ident;
        if id == "__crabsden_zip" {
            args.push(parse_quote!(crate::CrabsdenZip905));
        } else if filesystem && id == "__crabsden_fs" {
            args.push(parse_quote!(crate::CrabsdenRustix));
        } else {
            args.push(parse_quote!(#id));
            inputs.push(arg);
        }
    }
    sig.inputs = inputs;
    let ReturnType::Type(_, output) = &sig.output else {
        return Err(invalid());
    };
    let Type::Path(p) = &**output else {
        return Err(invalid());
    };
    let PathArguments::AngleBracketed(out) = &p.path.segments.last().ok_or_else(invalid)?.arguments
    else {
        return Err(invalid());
    };
    let Some(GenericArgument::Type(value)) = out.args.first() else {
        return Err(invalid());
    };
    sig.output = parse_quote!(-> ::core::result::Result<#value, self::#error>);
    Ok(quote! {
        pub mod original {
            pub type #error = crate::#error<#(#types),*>;
            #(#conversions)*
            pub #sig { crate::#function::<#(#types),*>(#(#args),*) }
        }
    }
    .to_string())
}

impl Resolution {
    pub(crate) fn zip_package(
        &self,
        package: &mut Package,
        name: &str,
        selected: &str,
    ) -> Result<()> {
        let rt = package.file("src/lib.rt").ok_or_else(invalid)?;
        let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
        let mut source = projection
            .file("src/lib.rs")
            .ok_or_else(invalid)?
            .to_owned();
        let error = self.error_parameter.as_ref().ok_or_else(invalid)?;
        let mut features = Vec::new();
        if self.zip_flate2_defaults {
            features.push("\"flate2\"");
            source.push_str("\nuse ::flate2 as _;\n");
        }
        let concrete = wrapper(
            &source,
            selected,
            error,
            self.filesystem_host.is_some(),
            &mut features,
        )?;
        if let Some(fs) = &self.filesystem_host {
            features.push("\"rustix\"");
            source.push_str("\n::core::include!(\"filesystem.rs\");\n");
            package.add(
                "adapters/zip/src/filesystem.rs",
                fs.filesystem_bridge().into(),
            );
            package.report.obligations.push("The ZIP companion also binds CrabsdenRustix. Review the Unix target, native open flags, file descriptor ownership, symlink checks and allowed paths before use.".into());
        }
        source.push_str("\n::core::include!(\"bridge.rs\");\n");
        source.push_str(&concrete);
        source.push('\n');
        let manifest = include_str!("../../../../runtime/zip/Cargo.toml").replace(
            "default = []",
            &format!("default = [{}]", features.join(", ")),
        );
        package.add("adapters/zip/Cargo.toml", manifest);
        package.add(
            "adapters/zip/Cargo.lock",
            include_str!("../../../../runtime/zip/Cargo.lock").into(),
        );
        package.add("adapters/zip/src/bridge.rs", Reader::BRIDGE.into());
        package.add("adapters/zip/src/lib.rs", source);
        package.report.obligations.push(format!("Pass a trusted CrabsdenZip as the final argument to resolution.zip_host.functions, after any filesystem host. The locked adapters/zip companion binds original::{selected} to patched zip 9.0.5 with deflate and zlib-rs, uses that version's native ZipError and restores concrete From conversions. Only the generic projection was compiled by the converter. Review dependency features and the optional JSON error binding, whose companion lock uses Serde 1.0.230 even for sources locked to the yanked 1.0.229. Check data integrity, size limits, raw names, links and entry lifetimes before use. No proof transfers."));
        Ok(())
    }
}
