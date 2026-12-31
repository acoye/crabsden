//! An individual function can depend on a data declaration without depending
//! on its serialization API. Record the original declaration and each edit
//! before rewriting paths. This module never generates serialization code.
use super::{BTreeSet, Diagnostic, Index, Item, ModuleId, Result, Target, Type, forward, name};
use crate::modules::{AttributeEdit, SerdeOmission, digest, label, source_root};
use quote::ToTokens;
use syn::visit::{self, Visit};
use syn::{Attribute, Fields, Meta, Path, Token, punctuated::Punctuated, spanned::Spanned};

mod defaults;
mod dispatch;
mod imports;
pub(in crate::modules) use imports::Imports;

fn unsupported() -> Diagnostic {
    Diagnostic::new(
        "unsupported-derive",
        "expected unambiguous Serde 1 derives and supported attributes on a concrete data type",
    )
}

pub(in crate::modules) fn check_manifest(
    base: &std::path::Path,
    manifest: &toml::Value,
    omissions: &[SerdeOmission],
) -> Result<()> {
    let invalid = || {
        Diagnostic::new(
            "unsupported-derive",
            "requires a direct, unpatched serde = { version = \"1\", features = [\"derive\"] } dependency",
        )
    };
    let package = manifest.get("package").ok_or_else(invalid)?;
    let dependency = manifest
        .get("dependencies")
        .and_then(|d| d.get("serde"))
        .and_then(toml::Value::as_table)
        .ok_or_else(invalid)?;
    let features = dependency
        .get("features")
        .and_then(toml::Value::as_array)
        .map(Vec::as_slice);
    let edition = package.get("edition").and_then(toml::Value::as_str);
    let package_name = package.get("name").and_then(toml::Value::as_str);
    let lib = manifest.get("lib");
    let cargo_names = ["dependencies", "dev-dependencies", "dev_dependencies"]
        .into_iter()
        .filter_map(|key| manifest.get(key).and_then(toml::Value::as_table))
        .flat_map(|table| table.keys().map(String::as_str))
        .chain(package_name)
        .chain(
            lib.and_then(|t| t.get("name"))
                .and_then(toml::Value::as_str),
        )
        .map(|s| s.replace('-', "_"))
        .collect::<BTreeSet<_>>();
    if omissions
        .iter()
        .flat_map(|edit| &edit.derive_aliases)
        .any(|key| cargo_names.contains(key) || matches!(key.as_str(), "core" | "alloc" | "std"))
    {
        return Err(unsupported());
    }
    let target_editions = ["bin", "test", "example", "bench"]
        .iter()
        .filter_map(|key| manifest.get(key).and_then(toml::Value::as_array))
        .flatten()
        .any(|target| target.get("edition").is_some());
    let dev_serde = ["dev-dependencies", "dev_dependencies"]
        .iter()
        .any(|key| manifest.get(key).and_then(|d| d.get("serde")).is_some());
    if dependency.len() != 2
        || dependency.get("version").and_then(toml::Value::as_str) != Some("1")
        || !matches!(features, Some([feature]) if feature.as_str() == Some("derive"))
        || !matches!(edition, Some("2018" | "2021" | "2024"))
        || package.get("workspace").is_some()
        || matches!(package_name, None | Some("" | "serde"))
        || lib.and_then(|t| t.get("name")).and_then(toml::Value::as_str) == Some("serde")
        || lib.and_then(|t| t.get("edition")).is_some()
        || target_editions || dev_serde
        || ["patch", "replace", "target", "workspace"].iter().any(|key| manifest.get(key).is_some())
        // An enclosing Cargo workspace could replace serde. Do not read
        // unrelated manifests or speculate about workspace membership.
        || base.ancestors().skip(1).any(|p| match std::fs::symlink_metadata(p.join("Cargo.toml")) {
            Ok(_) => true,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        })
    {
        return Err(invalid());
    }
    Ok(())
}

// The ordinary resolver deliberately does not admit external crates. Follow
// only explicit same-module aliases here. Never register serde as a legal
// type, trait or value path in the executable closure.
fn derive(index: &Index<'_>, owner: &ModuleId, path: &Path) -> Option<(String, Vec<String>)> {
    if path.segments.len() > 2 || path.segments.iter().any(|s| !s.arguments.is_none()) {
        return None;
    }
    let mut parts = path
        .segments
        .iter()
        .map(|s| name(&s.ident))
        .collect::<Vec<_>>();
    let mut absolute = path.leading_colon.is_some();
    let mut aliases = Vec::new();
    for _ in 0..64 {
        let first = parts.first()?;
        if first == "serde" {
            return match parts.as_slice() {
                [_, key] if matches!(key.as_str(), "Serialize" | "Deserialize") => {
                    Some((format!("serde::{key}"), aliases))
                }
                _ => None,
            };
        }
        if absolute {
            break;
        }
        let import = index.derive_import(owner, first)?;
        aliases.push(first.clone());
        if import.path.len() > 2 {
            break;
        }
        parts.splice(..1, import.path.iter().map(name));
        if parts.len() > 2 {
            break;
        }
        absolute = import.absolute;
    }
    None
}

fn parenthesized(attr: &Attribute) -> bool {
    matches!(&attr.meta, Meta::List(list) if matches!(list.delimiter, syn::MacroDelimiter::Paren(_)))
}

// Only passive container metadata. No hooks, string paths to functions,
// field/variant transformations or injected bounds.
fn helper(attr: &Attribute, item: &Item, derives: &BTreeSet<String>) -> bool {
    if !parenthesized(attr) {
        return false;
    }
    match (attr.parse_args::<Meta>(), item) {
        (Ok(Meta::Path(p)), Item::Struct(s)) if p.is_ident("transparent") => s.fields.len() == 1,
        (Ok(Meta::Path(p)), Item::Struct(s)) if p.is_ident("deny_unknown_fields") => {
            derives.contains("serde::Deserialize") && matches!(s.fields, Fields::Named(_))
        }
        (Ok(Meta::NameValue(meta)), Item::Enum(en)) if meta.path.is_ident("rename_all") => {
            let syn::Expr::Lit(syn::ExprLit {
                attrs,
                lit: syn::Lit::Str(rule),
            }) = meta.value
            else {
                return false;
            };
            en.variants.iter().all(|v| matches!(v.fields, Fields::Unit))
                && attrs.is_empty()
                && rule.suffix().is_empty()
                && matches!(
                    rule.value().as_str(),
                    "lowercase"
                        | "UPPERCASE"
                        | "PascalCase"
                        | "camelCase"
                        | "snake_case"
                        | "SCREAMING_SNAKE_CASE"
                        | "kebab-case"
                        | "SCREAMING-KEBAB-CASE"
                )
        }
        _ => false,
    }
}

pub(super) fn prepare(
    index: &Index<'_>,
    owner: &ModuleId,
    item: &mut Item,
) -> Result<Option<SerdeOmission>> {
    let (ident, generics, attrs) = match &*item {
        Item::Impl(i) => return manual(index, owner, i),
        Item::Struct(s) => (&s.ident, &s.generics, &s.attrs),
        Item::Enum(e) => (&e.ident, &e.generics, &e.attrs),
        _ => return Ok(None),
    };
    let mut derives = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    let mut edits = Vec::new();
    let mut saw_helper = false;
    let mut unusual_derive = false;
    for (n, attr) in attrs.iter().enumerate() {
        if attr.path().is_ident("serde") {
            if derives.is_empty() || saw_helper || !helper(attr, item, &derives) {
                return Err(unsupported());
            }
            saw_helper = true;
            edits.push((n, None));
            continue;
        }
        if !attr.path().is_ident("derive") {
            continue;
        }
        unusual_derive |= !parenthesized(attr);
        let Ok(paths) = attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
        else {
            continue; // the regular validator will reject these
        };
        let mut keep = Vec::new();
        for path in &paths {
            if let Some((key, bindings)) = derive(index, owner, path) {
                aliases.extend(bindings);
                if !derives.insert(key) || saw_helper {
                    return Err(unsupported());
                }
            } else {
                keep.push(path);
            }
        }
        if keep.len() != paths.len() {
            let retained: Option<Attribute> =
                (!keep.is_empty()).then(|| syn::parse_quote!(#[derive(#(#keep),*)]));
            if retained
                .as_ref()
                .is_some_and(|attr| forward::validate::standard_derives(attr).is_none())
            {
                return Err(unsupported());
            }
            edits.push((n, retained));
        } else {
            unusual_derive |= forward::validate::standard_derives(attr).is_none();
        }
    }
    if derives.is_empty() {
        return Ok(None);
    }
    if !generics.params.is_empty()
        || generics.where_clause.is_some()
        || index.shadowed_attribute(owner, "derive")
        || index.shadowed_macro(owner, "serde")
        || index.shadowed_macro(&owner[..super::root_depth(owner)].to_vec(), "serde")
        || unusual_derive
    {
        return Err(unsupported());
    }
    let file = &index.graph.module(owner)?.file;
    let text = &index.graph.origin(owner).sources[file];
    let span = item.span().byte_range();
    let mut evidence = SerdeOmission {
        type_path: format!("{}::{}", label(owner), name(ident)),
        source: file
            .strip_prefix(source_root(&index.graph.main.root)?)
            .map_err(|_| unsupported())?
            .to_owned(),
        start: span.start,
        end: span.end,
        item_sha256: digest(text.get(span).ok_or_else(unsupported)?),
        implementation: None,
        derives: derives.into_iter().collect(),
        derive_aliases: aliases.into_iter().collect(),
        attributes: Vec::new(),
    };
    let attrs = match item {
        Item::Struct(s) => &mut s.attrs,
        Item::Enum(e) => &mut e.attrs,
        _ => unreachable!(),
    };
    for (n, replacement) in edits.into_iter().rev() {
        let range = attrs[n].span().byte_range();
        let original = text.get(range.clone()).ok_or_else(unsupported)?;
        evidence.attributes.push(AttributeEdit {
            start: range.start,
            end: range.end,
            original: original.to_owned(),
            sha256: digest(original),
            replacement: replacement
                .as_ref()
                .map(|attr: &Attribute| attr.to_token_stream().to_string()),
        });
        if let Some(attr) = replacement {
            attrs[n] = attr;
        } else {
            attrs.remove(n);
        }
    }
    evidence.attributes.reverse();
    if !saw_helper
        && evidence.derives.iter().any(|d| d == "serde::Deserialize")
        && let Item::Struct(s) = item
        && let Fields::Named(fields) = &mut s.fields
    {
        defaults::omit(index, owner, fields, text, &mut evidence)?;
    }
    Ok(Some(evidence))
}

// A concrete, unconditional Serialize impl can be omitted on the same
// terms as a derive. Never erase nested items, macros, configuration,
// specialization or a blanket implementation along with a method body.
fn manual(
    index: &Index<'_>,
    owner: &ModuleId,
    item: &syn::ItemImpl,
) -> Result<Option<SerdeOmission>> {
    let Some((None, path, _)) = &item.trait_ else {
        return Ok(None);
    };
    let Some((key, aliases)) = derive(index, owner, path) else {
        return Ok(None);
    };
    if key != "serde::Serialize" {
        return Ok(None);
    }
    let mut declarations = super::MayDeclareItems::default();
    declarations.visit_item_impl(item);
    let [syn::ImplItem::Fn(method)] = item.items.as_slice() else {
        return Err(unsupported());
    };
    if declarations.0
        || item.defaultness.is_some()
        || item.unsafety.is_some()
        || !item.generics.params.is_empty()
        || item.generics.where_clause.is_some()
        || method.defaultness.is_some()
        || method.sig.ident != "serialize"
        || method.sig.unsafety.is_some()
        || method.sig.inputs.len() != 2
        || !method
            .sig
            .receiver()
            .is_some_and(|r| r.reference.is_some() && r.mutability.is_none())
        || index.shadowed_macro(owner, "serde")
        || index.shadowed_macro(&owner[..super::root_depth(owner)].to_vec(), "serde")
    {
        return Err(unsupported());
    }
    let Type::Path(ty) = &*item.self_ty else {
        return Err(unsupported());
    };
    if ty.qself.is_some() || ty.path.segments.iter().any(|s| !s.arguments.is_none()) {
        return Err(unsupported());
    }
    let parts: Vec<_> = ty.path.segments.iter().map(|s| s.ident.clone()).collect();
    let found = index.find(
        owner,
        &parts,
        ty.path.leading_colon.is_some(),
        &mut BTreeSet::new(),
    )?;
    let Target::Item(subject) = found.target else {
        return Err(unsupported());
    };
    let (ident, generics) = match index.item(&subject) {
        Item::Struct(s) => (&s.ident, &s.generics),
        Item::Enum(e) => (&e.ident, &e.generics),
        _ => return Err(unsupported()),
    };
    if found.path.len() != 1 || !generics.params.is_empty() || generics.where_clause.is_some() {
        return Err(unsupported());
    }
    let file = &index.graph.module(owner)?.file;
    let text = &index.graph.origin(owner).sources[file];
    let span = item.span().byte_range();
    Ok(Some(SerdeOmission {
        type_path: format!("{}::{}", label(&subject.0), name(ident)),
        source: file
            .strip_prefix(source_root(&index.graph.main.root)?)
            .map_err(|_| unsupported())?
            .to_owned(),
        start: span.start,
        end: span.end,
        item_sha256: digest(text.get(span).ok_or_else(unsupported)?),
        implementation: Some(key),
        derives: vec![],
        derive_aliases: aliases,
        attributes: vec![],
    }))
}

pub(super) fn check_dispatch(index: &Index<'_>, closure: &super::Closure) -> Result<Imports> {
    // Includes associated-function references and expressions inside macros.
    // Even a same-named inherent member is not proof of receiver dispatch.
    if ["serialize", "deserialize", "deserialize_in_place"]
        .iter()
        .any(|name| closure.members.contains(*name))
    {
        return Err(Diagnostic::new(
            "unsupported-derive",
            "a selected member may dispatch through a Serde implementation",
        ));
    }
    // Unknown imports, including `as _`, can introduce extension traits
    // implemented for all serializable values. Check actual caller scopes.
    let mut imports = Imports::default();
    for owner in closure
        .callers
        .values()
        .flat_map(|callers| callers.keys())
        .collect::<BTreeSet<_>>()
    {
        if dispatch::independent(closure, owner) {
            continue;
        }
        for item in &index.graph.module(owner)?.items {
            if !matches!(item, Item::Use(_)) {
                continue;
            }
            for key in forward::defined_names(item) {
                let Some(import) = index.derive_import(owner, &key) else {
                    return Err(unsupported());
                };
                let path = &import.path;
                let root = path.first().map(name).ok_or_else(unsupported)?;
                if (matches!(root.as_str(), "std" | "core" | "alloc")
                    && (import.absolute || !index.bound(owner, &root)))
                    || (!index.shadowed_macro(owner, "serde")
                        && syn::parse_str::<Path>(&key)
                            .is_ok_and(|p| derive(index, owner, &p).is_some()))
                    || (root == "serde"
                        && (import.absolute || !index.bound(owner, &root))
                        && (path.len() == 1
                            || (path.len() == 2
                                && matches!(name(&path[1]).as_str(), "Serialize" | "Deserialize"))))
                    // A parent alias can resolve to a standard namespace
                    // such as std::fs. It need not be a callable path.
                    || index.known_import(owner, import)
                    || index.find(owner, path, import.absolute, &mut BTreeSet::new()).is_ok()
                {
                    continue;
                }
                if imports.passive(index, closure, owner, path) {
                    continue;
                }
                return Err(Diagnostic::new(
                    "unsupported-derive",
                    "a caller may import a serialization-dependent extension trait",
                ));
            }
        }
    }
    // Supertraits can impose bounds even on nongeneric implementations.
    // Impls inside anonymous consts and unused functions affect dispatch
    // throughout the crate and are invisible to nominal impl retention.
    let mut nested = NestedImpl(false);
    for (owner, module) in &index.graph.modules {
        for item in &module.items {
            if let Item::Impl(i) = item {
                nested.0 |= i.trait_.is_some() && !nominal_subject(index, owner, i);
                visit::visit_item_impl(&mut nested, i);
            } else {
                nested.visit_item(item);
            }
            if nested.0 {
                return Err(Diagnostic::new(
                    "unsupported-derive",
                    "an untracked implementation could depend on omitted serialization traits",
                ));
            }
        }
    }
    Ok(imports)
}

struct NestedImpl(bool);

impl Visit<'_> for NestedImpl {
    fn visit_item_impl(&mut self, item: &syn::ItemImpl) {
        self.0 |= item.trait_.is_some();
        visit::visit_item_impl(self, item);
    }

    fn visit_block(&mut self, block: &syn::Block) {
        let locals = block
            .stmts
            .iter()
            .filter_map(|s| match s {
                syn::Stmt::Item(Item::Struct(t)) if t.attrs.is_empty() => Some(&t.ident),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        for stmt in &block.stmts {
            // A block-local visitor type cannot be the original receiver
            // of a call outside that block. Still check its nested bodies.
            if let syn::Stmt::Item(Item::Impl(i)) = stmt
                && let Type::Path(ty) = &*i.self_ty
                && ty.qself.is_none()
                && let Some(id) = ty.path.get_ident()
                && !i.generics.type_params().any(|p| p.ident == *id)
                && locals.contains(id)
            {
                visit::visit_item_impl(self, i);
            } else {
                self.visit_stmt(stmt);
            }
        }
    }
}

fn nominal_subject(index: &Index<'_>, owner: &ModuleId, item: &syn::ItemImpl) -> bool {
    let Type::Path(ty) = &*item.self_ty else {
        return false;
    };
    let path: Vec<_> = ty.path.segments.iter().map(|s| s.ident.clone()).collect();
    if ty.qself.is_some()
        || item
            .generics
            .type_params()
            .any(|p| path.first() == Some(&p.ident))
    {
        return false;
    }
    let Ok(found) = index.find(
        owner,
        &path,
        ty.path.leading_colon.is_some(),
        &mut BTreeSet::new(),
    ) else {
        return false;
    };
    found.path.len() == 1
        && matches!(found.target, Target::Item(id) if matches!(index.item(&id), Item::Struct(_) | Item::Enum(_)))
}
