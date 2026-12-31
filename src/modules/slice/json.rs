//! Lower the resolved, owned serde_json data model, never a look-alike
//! path. The source schema comes from checked declaration and derive paths.
//! All generated Rust uses only the standard library.
use super::{Diagnostic, Index, ModuleId, Result, root_depth};
use crate::forward;

pub(in crate::modules) const SUPPORT: &str = include_str!("json/runtime.rs");
pub(in crate::modules) const SERIALIZE: &str = include_str!("json/serialize.rs");

pub(super) mod owned;
mod schema;

// Keep parsing inside the original control flow. A caller function pointer
// works in closures and composes with the process host without capturing state.
pub(super) fn bind_parser(
    index: &Index<'_>,
    closure: &mut super::Closure,
    selected: &super::Id,
    imports: &mut super::serde_derive::Imports,
) -> Result<()> {
    use quote::ToTokens;
    if closure.json_operations.contains("from_slice_owned") && closure.parameters.len() != 1 {
        return Err(invalid());
    }
    if !closure.json_operations.contains("from_slice_option") {
        if closure.json_operations.contains("take") {
            return Err(invalid());
        }
        return Ok(());
    }
    index.check_json_parser_scope(&selected.0, closure, imports)?;
    if closure.items.len() != 1
        || index.graph.main.harness
        || !closure.cargo.fields.is_empty()
        || closure.filesystem
        || closure.compression
        || closure.png
        || !closure.parameters.is_empty()
        || !closure.sha256.is_empty()
        || index
            .item(selected)
            .to_token_stream()
            .to_string()
            .contains("__crabsden_parse_json")
    {
        return Err(invalid());
    }
    let Some(syn::Item::Fn(f)) = closure.items.get_mut(selected) else {
        return Err(invalid());
    };
    if f.sig.ident == "main"
        || f.sig.asyncness.is_some()
        || f.sig.constness.is_some()
        || f.sig.abi.is_some()
        || f.sig.variadic.is_some()
        || !f.sig.generics.params.is_empty()
        || f.sig.generics.where_clause.is_some()
        || f.sig.unsafety.is_some()
    {
        return Err(invalid());
    }
    let mut names = std::collections::BTreeSet::new();
    super::host_calls::identifiers(&f.block, &mut names);
    struct LocalItems(bool);
    impl syn::visit::Visit<'_> for LocalItems {
        fn visit_item(&mut self, _: &syn::Item) {
            self.0 = true;
        }
    }
    let mut items = LocalItems(false);
    syn::visit::Visit::visit_block(&mut items, &f.block);
    if items.0 || names.contains(&forward::name(&f.sig.ident)) {
        return Err(invalid());
    }
    f.sig.inputs.push(syn::parse_quote!(__crabsden_parse_json: fn(&[u8]) -> ::core::result::Result<crate::CrabsdenJsonValue, ()>));
    Ok(())
}

pub(super) fn append_operations(
    index: &Index<'_>,
    closure: &super::Closure,
    source: &mut String,
) -> Result<()> {
    if closure.json_operations.contains("from_slice_option")
        || closure.json_operations.contains("take")
    {
        source.push_str(include_str!("json/optional.rs"));
    }
    if closure.json_operations.contains("from_value") {
        schema::append(index, closure, source)?;
    }
    if closure
        .json_operations
        .iter()
        .any(|op| matches!(op.as_str(), "to_vec" | "to_string" | "value_debug"))
    {
        source.push_str(include_str!("json/compact.rs"));
    }
    if closure.json_operations.contains("value_debug") {
        source.push_str(include_str!("json/debug.rs"));
    }
    Ok(())
}

pub(super) fn operation(parts: &[String]) -> Option<&str> {
    match parts {
        [root, key]
            if root == "serde_json"
                && matches!(
                    key.as_str(),
                    "from_value" | "from_slice" | "to_vec" | "to_string"
                ) =>
        {
            Some(key)
        }
        _ => None,
    }
}

pub(super) fn path(parts: &[String]) -> bool {
    operation(parts).is_some()
        || parts == ["serde_json", "Map"]
        || matches!(parts, [root, ty, rest @ ..] if root=="serde_json" && ty=="Value"
        && (rest.is_empty() || matches!(rest, [method] if matches!(method.as_str(),
        "Null"|"Bool"|"Number"|"String"|"Array"|"Object"|"is_null"|"is_number"|"is_string"|
        "is_boolean"|"is_object"|"is_array"|"is_u64"|"is_i64"|"is_f64"|"as_str"|"as_bool"|
        "as_number"|"as_array"|"as_object"|"as_f64"|"as_u64"|"as_i64"|"get"|"pointer"|"take"))))
}

pub(in crate::modules) fn invalid() -> Diagnostic {
    Diagnostic::new(
        "json-value",
        "expected the reviewed serde_json::Value data model with unshadowed paths and default dependency features",
    )
}

pub(super) fn rewrite(
    index: &Index<'_>,
    module: &ModuleId,
    path: &mut syn::Path,
    expanded: &[syn::Ident],
) -> Result<()> {
    for origin in [module, &module[..root_depth(module)].to_vec()] {
        if index.bound(origin, "serde_json") || index.shadowed_macro(origin, "serde_json") {
            return Err(invalid());
        }
    }
    if expanded[1] == "Map" && expanded.len() == 2 {
        let last = path.segments.last().ok_or_else(invalid)?;
        if last.arguments
            != syn::PathArguments::AngleBracketed(
                syn::parse_quote!(<String, crate::CrabsdenJsonValue>),
            )
            || path
                .segments
                .iter()
                .take(path.segments.len() - 1)
                .any(|s| !s.arguments.is_none())
        {
            return Err(invalid());
        }
        *path = syn::parse_quote!(::std::collections::BTreeMap<String, crate::CrabsdenJsonValue>);
        return Ok(());
    }
    if expanded[1] != "Value" || path.segments.iter().any(|s| !s.arguments.is_none()) {
        return Err(invalid());
    }
    *path = match &expanded[2..] {
        [] => syn::parse_quote!(crate::CrabsdenJsonValue),
        [item] => syn::parse_quote!(crate::CrabsdenJsonValue::#item),
        _ => return Err(invalid()),
    };
    Ok(())
}

pub(super) fn append(source: &mut String, closure: &super::Closure) -> Result<()> {
    for item in &forward::parse(source)?.items {
        if forward::defined_names(item).iter().any(|label| {
            label.starts_with("CrabsdenJson")
                || label.starts_with("crabsden_json_")
                || matches!(
                    label.as_str(),
                    "Some"
                        | "Ok"
                        | "Err"
                        | "Result"
                        | "TryFrom"
                        | "Sized"
                        | "format"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "isize"
                        | "None"
                        | "Option"
                        | "String"
                        | "Vec"
                        | "Clone"
                        | "Copy"
                        | "Eq"
                        | "PartialEq"
                        | "From"
                        | "u64"
                        | "i64"
                        | "f64"
                        | "str"
                        | "bool"
                        | "usize"
                        | "std"
                )
        }) {
            return Err(invalid());
        }
    }
    if closure.json_operations.contains("serialize_argument") {
        if closure.json_operations.len() != 1 || source.contains("CrabsdenJsonValue") {
            return Err(invalid());
        }
        source.push_str(SERIALIZE);
    } else {
        source.push_str(SUPPORT);
    }
    Ok(())
}
