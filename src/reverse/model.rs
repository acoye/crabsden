//! Erase standard Model implementations and declarations of ordinary field
//! destruction. Preserve executable implementations, including local traits.
use super::{Erasure, Result, erasure, fail};
use crate::forward::name;
use std::collections::{HashMap, HashSet};
use syn::{AttrStyle, File, ImplItem, Item, ItemUse, TraitItemFn, UseTree, Visibility};

// A local module or explicit alias can give these paths ordinary executable
// meanings. Keep its trait and impl intact, including their dispatch behavior.
fn binds(tree: &UseTree, parent: Option<&syn::Ident>, wanted: &str) -> bool {
    match tree {
        UseTree::Path(path) => binds(&path.tree, Some(&path.ident), wanted),
        UseTree::Name(item) if item.ident == "self" => parent.is_some_and(|id| name(id) == wanted),
        UseTree::Name(item) => name(&item.ident) == wanted,
        UseTree::Rename(item) => name(&item.rename) == wanted,
        UseTree::Group(group) => group.items.iter().any(|item| binds(item, parent, wanted)),
        UseTree::Glob(_) => false,
    }
}

fn shadowed(items: &[Item], wanted: &str) -> bool {
    items.iter().any(|item| match item {
        Item::Mod(module) => name(&module.ident) == wanted,
        Item::Use(import) => binds(&import.tree, None, wanted),
        Item::ExternCrate(krate) => {
            krate
                .rename
                .as_ref()
                .map_or_else(|| name(&krate.ident), |(_, alias)| name(alias))
                == wanted
        }
        _ => false,
    })
}

fn model_import(item: &ItemUse, standard: impl Fn(&syn::Ident) -> bool) -> bool {
    let UseTree::Path(root) = &item.tree else {
        return false;
    };
    let UseTree::Path(marker) = &*root.tree else {
        return false;
    };
    standard(&root.ident)
        && marker.ident == "marker"
        && matches!(&*marker.tree, UseTree::Name(name) if name.ident == "Model")
}

// Rattle's bodyless Drop member requests ordinary field destruction. An
// explicit body, including {}, is a real destructor and must remain in Rust.
// syn retains the non-Rust declaration verbatim. Reparse only this exact
// signature so its contract can go through the ordinary method validator.
#[derive(Default)]
pub(super) struct FieldDrops {
    pub declarations: HashMap<usize, TraitItemFn>,
    implementations: Vec<Erasure>,
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(path) => glob(&path.tree),
        UseTree::Group(group) => group.items.iter().any(glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

pub(super) fn field_drops(file: &File) -> FieldDrops {
    let mut drops = FieldDrops::default();
    let mut modules = vec![&file.items];
    if file
        .attrs
        .iter()
        .any(|a| a.path().is_ident("no_implicit_prelude"))
    {
        return drops;
    }
    let standard: TraitItemFn = syn::parse_quote!(
        fn drop(&mut self);
    );
    while let Some(items) = modules.pop() {
        let ambiguous = shadowed(items, "Drop")
            || items.iter().any(|item| match item {
                Item::Trait(t) => name(&t.ident) == "Drop",
                Item::TraitAlias(t) => name(&t.ident) == "Drop",
                Item::Type(t) => name(&t.ident) == "Drop",
                Item::Struct(t) => name(&t.ident) == "Drop",
                Item::Enum(t) => name(&t.ident) == "Drop",
                Item::Macro(call) => call.ident.is_none(),
                Item::Use(import) => glob(&import.tree),
                _ => false,
            });
        for item in items {
            if let Item::Mod(module) = item
                && !module
                    .attrs
                    .iter()
                    .any(|a| a.path().is_ident("no_implicit_prelude"))
                && let Some((_, nested)) = &module.content
            {
                modules.push(nested);
            }
            let Item::Impl(item) = item else { continue };
            if ambiguous
                || !item.attrs.is_empty()
                || item.unsafety.is_some()
                || item.defaultness.is_some()
                || item
                    .generics
                    .type_params()
                    .any(|t| name(&t.ident) == "Drop")
                || !matches!(&item.trait_, Some((None, path, _)) if path.is_ident("Drop"))
            {
                continue;
            }
            let [ImplItem::Verbatim(tokens)] = &item.items[..] else {
                continue;
            };
            let syn::Type::Path(ty) = item.self_ty.as_ref() else {
                continue;
            };
            if ty.qself.is_some()
                || ty.path.leading_colon.is_some()
                || ty.path.segments.len() != 1
                || !items.iter().any(|def| match def {
                    Item::Struct(t) => t.ident == ty.path.segments[0].ident,
                    Item::Enum(t) => t.ident == ty.path.segments[0].ident,
                    _ => false,
                })
            {
                continue;
            }
            let Ok(decl) = syn::parse2::<TraitItemFn>(tokens.clone()) else {
                continue;
            };
            if decl != standard {
                continue;
            }
            drops
                .declarations
                .insert(decl.sig.fn_token.span.byte_range().start, decl);
            drops.implementations.push(erasure(
                "field-drop-impl",
                item.impl_token.span.byte_range().start,
                item.brace_token.span.close().byte_range().end,
            ));
        }
    }
    drops
}

pub(super) fn erase(
    source: &str,
    file: &File,
    edits: &mut Vec<Erasure>,
    drops: FieldDrops,
) -> Result<()> {
    let members = edits
        .iter()
        .filter(|e| e.kind == "ghost-member")
        .map(|e| e.start)
        .collect::<HashSet<_>>();
    let mut modules = vec![&file.items];
    let mut implementations = drops.implementations;
    while let Some(items) = modules.pop() {
        let local_core = shadowed(items, "core");
        let local_std = shadowed(items, "std");
        let standard =
            |root: &syn::Ident| (*root == "core" && !local_core) || (*root == "std" && !local_std);
        let import = items.iter().find_map(|item| match item {
            Item::Use(item) if model_import(item, standard) => Some(item),
            _ => None,
        });
        let mut used = false;
        for item in items {
            if let Item::Mod(module) = item
                && let Some((_, nested)) = &module.content
            {
                modules.push(nested);
            }
            let Item::Impl(item) = item else { continue };
            let Some((None, path, _)) = &item.trait_ else {
                continue;
            };
            let bare = path.is_ident("Model") && import.is_some();
            let qualified = path.segments.len() == 3
                && standard(&path.segments[0].ident)
                && path.segments[1].ident == "marker"
                && path.segments[2].ident == "Model"
                && path.segments.iter().all(|seg| seg.arguments.is_none());
            if !bare && !qualified {
                continue;
            }
            let mut start = item.impl_token.span.byte_range().start;
            for attr in &item.attrs {
                if !attr.path().is_ident("doc") || !matches!(attr.style, AttrStyle::Outer) {
                    return Err(fail(
                        source,
                        "model-impl",
                        "a Model implementation may carry only documentation",
                        start,
                    ));
                }
                start = start.min(attr.pound_token.spans[0].byte_range().start);
            }
            let all_ghost = item.items.iter().all(|member| {
                let ImplItem::Macro(m) = member else {
                    return false;
                };
                m.mac
                    .path
                    .get_ident()
                    .is_some_and(|id| members.contains(&id.span().byte_range().start))
            });
            if item.defaultness.is_some() || item.items.is_empty() || !all_ghost {
                return Err(fail(
                    source,
                    "model-impl",
                    "a Model implementation must contain only ghost definitions",
                    start,
                ));
            }
            used |= bare;
            implementations.push(erasure(
                "model-impl",
                start,
                item.brace_token.span.close().byte_range().end,
            ));
        }
        if used && let Some(import) = import {
            let start = import.use_token.span.byte_range().start;
            if !matches!(import.vis, Visibility::Inherited) || !import.attrs.is_empty() {
                return Err(fail(
                    source,
                    "model-import",
                    "a Model import cannot be exported or attributed",
                    start,
                ));
            }
            edits.push(erasure(
                "model-import",
                start,
                import.semi_token.span.byte_range().end,
            ));
        }
    }
    // Report the entire implementation once, including its validated members.
    implementations.sort_unstable_by_key(|e| e.start);
    edits.retain(|edit| {
        let index = implementations.partition_point(|item| item.end <= edit.start);
        implementations
            .get(index)
            .is_none_or(|item| edit.start < item.start)
    });
    edits.extend(implementations);
    Ok(())
}
