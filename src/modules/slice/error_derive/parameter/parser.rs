//! A checked parser boundary for an owned result. Remove only the final
//! parse while resolving the slice. Validate its prefix as ordinary code
//! and reconnect the exact #[from] edge once the enum has been resolved.
use super::{
    Closure, Diagnostic, ErrorParameter, Id, Ident, Index, Item, Result, Visit, name, reserved,
};
use quote::quote;
use syn::{FnArg, Pat, Stmt, parse_quote};

pub(in crate::modules::slice) struct Parser {
    data: Ident,
    output: Ident,
}

pub(in crate::modules::slice) fn invalid_parser() -> Diagnostic {
    Diagnostic::new(
        "unsupported-derive",
        "a terminal JSON parse requires an unshadowed owned output and a verified serde_json::Error conversion",
    )
}

const CALLBACK: &str = "__crabsden_parse";

impl Parser {
    pub(in crate::modules::slice) fn prepare(
        index: &Index<'_>,
        id: &Id,
        item: &mut Item,
    ) -> Result<Option<Self>> {
        let Item::Fn(f) = item else { return Ok(None) };
        let sig = &f.sig;
        let Some(FnArg::Typed(arg)) = sig.inputs.first() else {
            return Ok(None);
        };
        let Pat::Ident(binding) = &*arg.pat else {
            return Ok(None);
        };
        let Some(generic) = sig.generics.type_params().next() else {
            return Ok(None);
        };
        let data = &binding.ident;
        let output = &generic.ident;
        let function = &sig.ident;
        let result = &sig.output;
        let tail: syn::Expr = parse_quote!(Ok(serde_json::from_slice(#data)?));
        if !matches!(f.block.stmts.last(), Some(Stmt::Expr(expr, None)) if expr == &tail)
            || *sig
                != parse_quote!(fn #function<#output: serde::de::DeserializeOwned>(#data: &[u8]) #result)
        {
            return Ok(None);
        }
        let root = Vec::new();
        if index.graph.main.harness
            || index.imports_package_glob(&id.0)
            || [function, data, output].iter().any(|id| reserved(id))
            || name(function) == "__crabsden_from_slice"
            || ["serde", "serde_json", "Result", "Ok", "Err", "u8", CALLBACK]
                .iter()
                .any(|key| {
                    name(output) == *key
                        || name(data) == *key
                        || index.shadowed_macro(&id.0, key)
                        || (matches!(*key, "serde" | "serde_json")
                            && index.shadowed_macro(&root, key))
                })
        {
            return Err(invalid_parser());
        }
        let plan = Self {
            data: data.clone(),
            output: output.clone(),
        };
        f.block.stmts.pop();
        f.sig.generics = parse_quote!(<#output>);
        let mut prefix = Prefix {
            plan: &plan,
            invalid: false,
        };
        prefix.visit_block(&f.block);
        if prefix.invalid {
            return Err(invalid_parser());
        }
        Ok(Some(plan))
    }

    pub(super) fn check(&self, closure: &Closure, selected: &Id) -> Result<()> {
        let [(subject, _)] = closure.parameters.as_slice() else {
            return Err(invalid_parser());
        };
        let Some(Item::Enum(en)) = closure.items.get(subject) else {
            return Err(invalid_parser());
        };
        let Some(Item::Fn(f)) = closure.items.get(selected) else {
            return Err(invalid_parser());
        };
        let error = &en.ident;
        let value = &self.output;
        if f.sig.output != parse_quote!(-> Result<#value,crate::#error>)
            || !matches!(en.vis, syn::Visibility::Public(_))
            || name(error) == "original"
            || name(error) == name(value)
            || !closure.renames.is_empty()
            || closure.process
            || closure.filesystem
            || closure.compression
            || closure.json
            || !closure.cargo.fields.is_empty()
            || !closure.sha256.is_empty()
            || closure.items.iter().any(|(id, item)| {
                id != selected && id != subject && !matches!(item, Item::Const(_))
            })
        {
            return Err(invalid_parser());
        }
        Ok(())
    }

    pub(super) fn attach(
        &self,
        sig: &mut syn::Signature,
        block: &mut syn::Block,
        error: &Ident,
        evidence: &mut ErrorParameter,
    ) -> Result<()> {
        let (variant, parameter, _) = payloads(evidence)
            .find(|(_, _, ty)| *ty == "serde_json::Error")
            .ok_or_else(invalid_parser)?;
        let variant = ident(variant)?;
        let parameter = ident(parameter)?;
        let value = &self.output;
        let data = &self.data;
        sig.inputs.push(
            parse_quote!(__crabsden_parse: fn(&[u8]) -> ::core::result::Result<#value, #parameter>),
        );
        block.stmts.push(Stmt::Expr(
            parse_quote!(__crabsden_parse(#data).map_err(crate::#error::#variant)),
            None,
        ));
        evidence.json_from_slice = true;
        Ok(())
    }
}

// Removing the bound is sound only when the output type is used by the
// terminal parse alone. A shadowing pattern could change the input type.
struct Prefix<'a> {
    plan: &'a Parser,
    invalid: bool,
}

impl<'ast> Visit<'ast> for Prefix<'_> {
    fn visit_ident(&mut self, ident: &Ident) {
        self.invalid |= name(ident) == name(&self.plan.output) || name(ident) == CALLBACK;
    }
    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.invalid |= name(&pat.ident) == name(&self.plan.data);
        syn::visit::visit_pat_ident(self, pat);
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.invalid = true;
    }
    fn visit_item(&mut self, _: &Item) {
        self.invalid = true;
    }
}

fn ident(value: &str) -> Result<Ident> {
    syn::parse_str(value).map_err(|_| invalid_parser())
}

fn payloads(p: &ErrorParameter) -> impl Iterator<Item = (&str, &str, &str)> {
    std::iter::once((
        p.variant.as_str(),
        p.parameter.as_str(),
        p.argument.as_str(),
    ))
    .chain(p.additional.iter().map(|a| {
        (
            a.variant.as_str(),
            a.parameter.as_str(),
            a.argument.as_str(),
        )
    }))
}

impl ErrorParameter {
    // Generate only reviewed crate names and versions, never a customer's
    // dependency declarations, paths, build scripts or feature expressions.
    pub(crate) fn parser_adapter(&self, selected: &str) -> Result<(String, String)> {
        let function = ident(selected)?;
        let error = ident(
            self.type_path
                .rsplit("::")
                .next()
                .ok_or_else(invalid_parser)?,
        )?;
        let mut features = Vec::new();
        let mut arguments = Vec::new();
        let mut conversions = Vec::new();
        for (variant, _, ty) in payloads(self) {
            match ty {
                "serde_json::Error" => (),
                "png::DecodingError" => features.push("\"png\""),
                "zip::result::ZipError" => features.push("\"zip\""),
                _ => return Err(invalid_parser()),
            }
            let ty: syn::Type = syn::parse_str(&format!("::{ty}")).map_err(|_| invalid_parser())?;
            if self.omitted_from.iter().any(|v| v == variant) {
                let variant = ident(variant)?;
                conversions.push(quote! {
                    impl ::core::convert::From<#ty> for #error {
                        fn from(cause:#ty) -> Self { Self::#variant(cause) }
                    }
                });
            }
            arguments.push(ty);
        }
        let adapter = quote! {
            pub mod original {
                ::core::include!("bridge.rs");
                pub type #error = crate::#error<#(#arguments),*>;
                #(#conversions)*
                pub fn #function<T: ::serde::de::DeserializeOwned>(bytes:&[u8])-> ::core::result::Result<T,self::#error> {
                    crate::#function(bytes, __crabsden_from_slice::<T>)
                }
            }
        };
        Ok((features.join(", "), adapter.to_string()))
    }
}
