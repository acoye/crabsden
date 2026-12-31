//! Generate a typed conversion from an owned JSON value. Resolve derives and
//! field types in the declaring module before choosing a decoder. Never
//! reconstruct a schema from a type's unqualified spelling alone.
use super::super::{Closure, Index, name};
use super::{Result, invalid};
use proc_macro2::TokenStream;
use quote::quote;
use std::collections::BTreeSet;
use syn::{Fields, GenericArgument, Item, PathArguments, Type};

fn arguments(ty: &Type) -> Option<(Vec<String>, &PathArguments)> {
    let Type::Path(p) = ty else { return None };
    let last = p.path.segments.last()?;
    if p.qself.is_some()
        || p.path
            .segments
            .iter()
            .take(p.path.segments.len() - 1)
            .any(|s| !s.arguments.is_none())
    {
        return None;
    }
    Some((
        p.path.segments.iter().map(|s| name(&s.ident)).collect(),
        &last.arguments,
    ))
}

fn optional(ty: &Type) -> bool {
    arguments(ty).is_some_and(|(path, _)| {
        path == ["Option"]
            || path == ["std", "option", "Option"]
            || path == ["core", "option", "Option"]
    })
}

// Read the field into a fresh binding before matching. Nested Vec and
// Option decoders consume each value once and propagate the first error.
pub(super) fn decode(
    ty: &Type,
    input: TokenStream,
    known: &BTreeSet<String>,
    depth: u8,
) -> Option<TokenStream> {
    if depth > 32 {
        return None;
    }
    let (parts, args) = arguments(ty)?;
    let names = parts.iter().map(String::as_str).collect::<Vec<_>>();
    if let PathArguments::AngleBracketed(args) = args {
        if args.args.len() != 1 {
            return None;
        }
        let GenericArgument::Type(inner) = args.args.first()? else {
            return None;
        };
        let child = decode(inner, quote!(crabsden_json_item), known, depth + 1)?;
        if optional(ty) {
            return Some(quote! {match #input {
                CrabsdenJsonValue::Null => None,
                crabsden_json_item => Some(#child),
            }});
        }
        if matches!(names.as_slice(), ["Vec"] | ["std", "vec", "Vec"]) {
            return Some(quote! {{
                let crabsden_json_field = #input;
                let CrabsdenJsonValue::Array(crabsden_json_items) = crabsden_json_field else { return Err("expected JSON array") };
                // Serde receives an exact array length and caps its initial
                // allocation at one MiB, observable through Vec::capacity.
                let crabsden_json_limit = 1048576usize.checked_div(::std::mem::size_of::<#inner>()).unwrap_or(0);
                let mut crabsden_json_out = Vec::with_capacity(crabsden_json_items.len().min(crabsden_json_limit));
                for crabsden_json_item in crabsden_json_items {
                    crabsden_json_out.push(#child);
                }
                crabsden_json_out
            }});
        }
        return None;
    }
    if !args.is_none() {
        return None;
    }
    Some(match names.as_slice() {
        ["bool"] => quote! { (#input).as_bool().ok_or("expected JSON boolean")? },
        ["String"] | ["std", "string", "String"] => quote! { match #input {
            CrabsdenJsonValue::String(s) => s, _ => return Err("expected JSON string"),
        }},
        ["std", "path", "PathBuf"] => quote! {match #input {
            CrabsdenJsonValue::String(s) => ::std::path::PathBuf::from(s),
            _ => return Err("expected JSON path"),
        }},
        ["u8" | "u16" | "u32" | "u64" | "usize"] => quote! {
            #ty::try_from((#input).as_u64().ok_or("expected unsigned integer")?).map_err(|_| "integer out of range")?
        },
        ["i8" | "i16" | "i32" | "i64" | "isize"] => quote! {
            #ty::try_from((#input).as_i64().ok_or("expected integer")?).map_err(|_| "integer out of range")?
        },
        ["crate", "CrabsdenJsonValue"] => input,
        ["crate", key] if known.contains(*key) => {
            quote! { <#ty as CrabsdenJsonRead>::crabsden_read_json(#input)? }
        }
        _ => return None,
    })
}

pub(super) fn declarations<'a>(
    index: &Index<'_>,
    closure: &'a Closure,
) -> Result<Vec<(&'a syn::Ident, &'a syn::FieldsNamed, bool)>> {
    // Field validation order can change which nested records are destroyed
    // on failure. Resolve the implementing type independently of trait aliases.
    let mut destructors = BTreeSet::new();
    for (owner, module) in &index.graph.modules {
        for item in &module.items {
            if let Item::Impl(i) = item
                && i.trait_.is_some()
                && i.items
                    .iter()
                    .any(|m| matches!(m, syn::ImplItem::Fn(f) if f.sig.ident == "drop"))
            {
                destructors
                    .insert(super::super::nominal(index, owner, &i.self_ty).ok_or_else(invalid)?);
            }
        }
    }
    let mut schemas = Vec::new();
    let mut resolved = BTreeSet::new();
    for (id, item) in &closure.items {
        let (Item::Struct(original), Item::Struct(current)) = (index.item(id), item) else {
            continue;
        };
        let path = format!(
            "{}::{}",
            crate::modules::label(&id.0),
            name(&original.ident)
        );
        if !closure
            .serde_omissions
            .iter()
            .any(|e| e.type_path == path && e.derives.iter().any(|d| d == "serde::Deserialize"))
        {
            continue;
        }
        let Fields::Named(fields) = &current.fields else {
            return Err(invalid());
        };
        if destructors.contains(id)
            || !current.generics.params.is_empty()
            || original
                .fields
                .iter()
                .any(|f| f.attrs.iter().any(|a| a.path().is_ident("serde")))
        {
            return Err(invalid());
        }
        let mut strict = false;
        for a in original.attrs.iter().filter(|a| a.path().is_ident("serde")) {
            if !a
                .parse_args::<syn::Path>()
                .is_ok_and(|p| p.is_ident("deny_unknown_fields"))
            {
                return Err(invalid());
            }
            strict = true;
        }
        resolved.insert(id.clone());
        schemas.push((&current.ident, fields, strict));
    }
    if closure.json_destinations.is_empty() || !closure.json_destinations.is_subset(&resolved) {
        return Err(invalid());
    }
    Ok(schemas)
}

pub(super) fn append(index: &Index<'_>, closure: &Closure, source: &mut String) -> Result<()> {
    let schemas = declarations(index, closure)?;
    let known = schemas
        .iter()
        .map(|(key, _, _)| name(key))
        .collect::<BTreeSet<_>>();
    let mut runtime = quote! {
        trait CrabsdenJsonRead: Sized {
            fn crabsden_read_json(input: CrabsdenJsonValue) -> Result<Self, &'static str>;
        }
        fn crabsden_json_from_value<T:CrabsdenJsonRead>(input:CrabsdenJsonValue) -> Result<T,&'static str>{
            T::crabsden_read_json(input)
        }
    };
    for (ident, fields, strict) in schemas {
        let mut entries = Vec::new();
        let mut sequential = Vec::new();
        for field in &fields.named {
            let key = field.ident.as_ref().ok_or_else(invalid)?;
            let wire = name(key);
            let default = if optional(&field.ty) {
                quote!(CrabsdenJsonValue::Null)
            } else {
                quote!(return Err("missing required JSON field"))
            };
            let input = quote! { match crabsden_json_object.remove(#wire) {
                Some(v) => v, None => #default,
            }};
            let item = decode(&field.ty, input, &known, 0).ok_or_else(invalid)?;
            entries.push(quote!(#key: #item));
            let seq = decode(
                &field.ty,
                quote!(crabsden_json_seq.next().ok_or("short JSON array")?),
                &known,
                0,
            )
            .ok_or_else(invalid)?;
            sequential.push(quote!(#key: #seq));
        }
        let arity = fields.named.len();
        let check = strict.then(|| {
            quote! {
                if !crabsden_json_object.is_empty() {return Err("unknown JSON field");}
            }
        });
        runtime.extend(quote! {
            impl CrabsdenJsonRead for #ident {
                fn crabsden_read_json(input:CrabsdenJsonValue) -> Result<Self,&'static str> {
                    match input {
                        CrabsdenJsonValue::Object(mut crabsden_json_object) => {
                            let crabsden_json_result = Self { #(#entries),* };
                            #check
                            Ok(crabsden_json_result)
                        }
                        CrabsdenJsonValue::Array(crabsden_json_values) => {
                            if crabsden_json_values.len() != #arity {return Err("wrong JSON array length");}
                            let mut crabsden_json_seq = crabsden_json_values.into_iter();
                            Ok(Self { #(#sequential),* })
                        }
                        _ => Err("expected JSON object or array"),
                    }
                }
            }
        });
    }
    // Print the synthesized declarations independently. A comment or macro
    // in the caller may prevent whole-slice formatting from round-tripping.
    let generated = syn::parse2::<syn::File>(runtime).map_err(|_| invalid())?;
    source.push_str(&prettyplease::unparse(&generated));
    Ok(())
}
