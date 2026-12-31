//! Owns has three required ghost definitions and optional proof metadata.
//! Never derive Send, Sync or any runtime behavior from it.
mod borrowed;
mod private_ptr;
use super::MemoryEdit;
use crate::{forward, reverse};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use syn::{GenericParam, Item, ItemImpl, ItemStruct, Type, UseTree, parse_quote, spanned::Spanned};

pub(super) fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Glob(_) => true,
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        _ => false,
    }
}

// The reverse parser already checked the member boundaries and the AnTT
// delimiters. Proof parameters are validated separately from definitions.
fn definitions(text: &str, edits: &[crate::Erasure]) -> Option<()> {
    let mut names = BTreeSet::new();
    for edit in edits {
        if edit.kind != "ghost-member" {
            return None;
        }
        let (key, rest) = text[edit.start..edit.end]
            .strip_prefix("ghost")?
            .split_once('=')?;
        let value = rest
            .trim()
            .strip_suffix(';')?
            .trim_end()
            .strip_prefix('{')?
            .strip_suffix('}')?
            .trim();
        let name = key.trim();
        if value.is_empty() || !names.insert(name) {
            return None;
        }
        match name {
            "Value" | "decode" | "definition" | "facts" => {}
            "agrees" | "is_elastic" | "keeps_invariants" | "reads_ends" if value == "true" => {}
            _ => return None,
        }
    }
    ["Value", "decode", "definition"]
        .iter()
        .all(|n| names.contains(n))
        .then_some(())
}

// A level-only struct can bind a typed proof parameter at the beginning
// of its Owns impl. Check it as a declaration in isolation and require the
// entire placeholder span, including the semicolon, to be one such member.
fn parameter(text: &str) -> Option<&str> {
    let (key, ty) = text.strip_prefix("ghost")?.split_once(':')?;
    let name = key.trim();
    let ident = syn::parse_str::<syn::Ident>(name).ok()?;
    let ty = ty
        .trim()
        .strip_suffix(';')?
        .trim_end()
        .strip_prefix('{')?
        .strip_suffix('}')?
        .trim();
    if ident != name
        || name.starts_with("r#")
        || matches!(
            name,
            "Value"
                | "decode"
                | "definition"
                | "facts"
                | "agrees"
                | "is_elastic"
                | "keeps_invariants"
                | "reads_ends"
        )
        || ty.is_empty()
        || ty.contains(['{', '}'])
    {
        return None;
    }
    let prefix = "trait Marker { ";
    let projected = reverse::project(&format!("{prefix}{text} }}")).ok()?;
    let [edit] = projected.erasures.as_slice() else {
        return None;
    };
    (edit.kind == "ghost-member"
        && edit.start == prefix.len()
        && edit.end == prefix.len() + text.len())
    .then_some(name)
}

fn levels(source: &str, item: &ItemImpl, data: &ItemStruct) -> Option<()> {
    if !data.generics.params.is_empty() || !data.fields.is_empty() {
        return None;
    }
    let mut text =
        source[data.struct_token.span.byte_range().start..data.span().byte_range().end].to_owned();
    text.push('\n');
    let start = item.impl_token.span.byte_range().start;
    let end = item.brace_token.span.close().byte_range().end;
    let first = item.items.first().and_then(|member| {
        let syn::ImplItem::Macro(first) = member else {
            return None;
        };
        let semi = first.semi_token?;
        first
            .attrs
            .is_empty()
            .then_some(first.mac.path.span().byte_range().start..semi.span.byte_range().end)
    });
    if let Some(range) = first
        && source[range.clone()]
            .split_once(':')
            .is_some_and(|(key, _)| !key.contains('='))
    {
        parameter(&source[range.clone()])?;
        text.push_str(&source[start..range.start]);
        text.push(' ');
        text.push_str(&source[range.end..end]);
    } else {
        text.push_str(&source[start..end]);
    }
    // Include the actual declaration, so the common level checker resolves
    // the impl arguments with the right arity, scope, and logic position.
    let projected = reverse::project(&text).ok()?;
    let [decl, bound, params, args, constraint, members @ ..] = projected.erasures.as_slice()
    else {
        return None;
    };
    let slice = |e: &crate::Erasure| &text[e.start..e.end];
    if decl.kind != "level"
        || bound.kind != "logic"
        || params.kind != "level"
        || args.kind != "level-argument"
        || constraint.kind != "logic"
        || slice(decl) != slice(params)
        || slice(bound) != slice(constraint)
    {
        return None;
    }
    let params = slice(params)
        .strip_prefix('<')?
        .strip_suffix('>')?
        .split(',')
        .map(|p| p.trim().strip_prefix("level").map(str::trim))
        .collect::<Option<Vec<_>>>()?;
    if !slice(args)
        .strip_prefix('<')?
        .strip_suffix('>')?
        .split(',')
        .map(str::trim)
        .eq(params)
    {
        return None;
    }
    let file = syn::parse_file(&projected.rust).ok()?;
    let [Item::Struct(s), Item::Impl(i)] = file.items.as_slice() else {
        return None;
    };
    let name = &data.ident;
    if s.ident != *name || *i != parse_quote!(impl Owns for #name {}) {
        return None;
    }
    definitions(&text, members)
}

fn marker(source: &str, preview: &str, item: &ItemImpl, data: &ItemStruct) -> Option<MemoryEdit> {
    let range = item.span().byte_range();
    let start = item.impl_token.span.byte_range().start;
    let header = range.start..item.brace_token.span.open().byte_range().end;
    if item.unsafety.is_none()
        || item.defaultness.is_some()
        || !item.attrs.is_empty()
        || source[range.start..start] != preview[range.start..start]
        || data
            .attrs
            .iter()
            .any(|a| !(a.path().is_ident("doc") || a.path().is_ident("derive")))
        || data.generics.where_clause.is_some()
    {
        return None;
    }
    let declaration = data.ident.span().byte_range().end..match &data.fields {
        syn::Fields::Named(fields) => fields.brace_token.span.open().byte_range().start,
        syn::Fields::Unnamed(fields) => fields.paren_token.span.open().byte_range().start,
        syn::Fields::Unit => data.semi_token?.span.byte_range().start,
    };
    if data.generics.lifetimes().next().is_some() {
        if source[declaration.clone()] != preview[declaration] {
            return None;
        }
        borrowed::validate(source, item, data)?;
        return Some(MemoryEdit {
            range,
            operation: "owns-impl",
        });
    }
    if !data.generics.params.iter().all(|p| {
        matches!(p, GenericParam::Type(t)
            if t.attrs.is_empty() && t.default.is_none() && forward::name(&t.ident) != "Owns")
    }) {
        return None;
    }
    if source[header.clone()] != preview[header]
        || source[declaration.clone()] != preview[declaration]
    {
        levels(source, item, data)?;
        return Some(MemoryEdit {
            range,
            operation: "owns-impl",
        });
    }
    // Parse the implementation independently, leaving out only the unsafe
    // keyword. This reuses the native guard checks for ghost definitions in
    // impl scope. Literal X!() placeholders cannot impersonate proof members.
    let text = &source[start..range.end];
    let projected = reverse::project(text).ok()?;
    let name = &data.ident;
    let (params, args, _) = data.generics.split_for_impl();
    let clean = syn::parse_str::<ItemImpl>(&projected.rust).ok()?;
    let expected: ItemImpl =
        syn::parse2(quote::quote!(impl #params Owns for #name #args {})).ok()?;
    if clean != expected {
        return None;
    }
    definitions(text, &projected.erasures)?;
    Some(MemoryEdit {
        range,
        operation: "owns-impl",
    })
}

// Resolve only an unaliased pair of standard marker imports. An unknown
// sibling or an ambiguous Owns binding still blocks the projection.
fn pair(u: &syn::ItemUse) -> Option<(&syn::UseGroup, &syn::Ident)> {
    let UseTree::Path(root) = &u.tree else {
        return None;
    };
    let UseTree::Path(marker) = &*root.tree else {
        return None;
    };
    let UseTree::Group(group) = &*marker.tree else {
        return None;
    };
    if !u.attrs.is_empty()
        || u.leading_colon.is_some()
        || u.vis != syn::Visibility::Inherited
        || !(root.ident == "std" || root.ident == "core")
        || marker.ident != "marker"
        || group.items.len() != 2
    {
        return None;
    }
    let UseTree::Name(a) = group.items.first()? else {
        return None;
    };
    let UseTree::Name(b) = group.items.last()? else {
        return None;
    };
    let other = if a.ident == "Owns" {
        &b.ident
    } else if b.ident == "Owns" {
        &a.ident
    } else {
        return None;
    };
    (other == "Model" || other == "PhantomData").then_some((group, other))
}

pub(super) fn prepare<'a>(
    source: &'a str,
    preview: &str,
    file: &syn::File,
) -> Option<(Cow<'a, str>, Vec<MemoryEdit>)> {
    if !source.contains("Owns") && !source.contains("Send") {
        return None;
    }
    let mut import = false;
    let mut models = Vec::new();
    let mut structs = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Struct(s) => Some((&s.ident, s)),
            _ => None,
        })
        .collect::<BTreeMap<_, _>>();
    let mut names = BTreeSet::new();
    let mut edits = Vec::new();
    for item in &file.items {
        match item {
            Item::Use(u)
                if *u
                    == parse_quote!(
                        use core::marker::Owns;
                    )
                    || *u
                        == parse_quote!(
                            use std::marker::Owns;
                        ) =>
            {
                let range = u.span().byte_range();
                if import || source[range.clone()] != preview[range.clone()] {
                    return None;
                }
                import = true;
                edits.push(MemoryEdit {
                    range,
                    operation: "owns-import",
                });
            }
            Item::Use(u) if pair(u).is_some() => {
                let (group, sibling) = pair(u)?;
                let full = u.span().byte_range();
                if import
                    || source[full.clone()] != preview[full]
                    || !names.insert(sibling.to_string())
                {
                    return None;
                }
                import = true;
                let kept = sibling.span().byte_range();
                let begin = group.brace_token.span.open().byte_range().start;
                let end = group.brace_token.span.close().byte_range().end;
                let first = kept.start == group.items.first()?.span().byte_range().start;
                // Leave a normal Model import for reverse::model, which
                // independently checks every model and any field drops.
                if sibling == "Model" {
                    edits.push(MemoryEdit {
                        range: begin..kept.start,
                        operation: if first { "owns-group" } else { "owns-import" },
                    });
                    edits.push(MemoryEdit {
                        range: kept.end..end,
                        operation: if first { "owns-import" } else { "owns-group" },
                    });
                } else {
                    let range = if first {
                        kept.end..end - 1
                    } else {
                        begin + 1..kept.start
                    };
                    edits.push(MemoryEdit {
                        range,
                        operation: "owns-import",
                    });
                }
            }
            Item::Impl(i) if matches!(&i.trait_, Some((None, path, _)) if path.is_ident("Owns")) => {
                let Type::Path(path) = &*i.self_ty else {
                    return None;
                };
                let name = &path.path.segments.first()?.ident;
                let data = structs.remove(name)?;
                edits.push(marker(source, preview, i, data)?);
                models.push(data);
            }
            Item::Use(u) if glob(&u.tree) => return None,
            Item::Macro(_) | Item::ExternCrate(_) => return None,
            _ => {
                for name in forward::defined_names(item) {
                    if matches!(name.as_str(), "core" | "std" | "Owns") || !names.insert(name) {
                        return None;
                    }
                }
            }
        }
    }
    // A standalone Send declaration needs no Owns import. If either
    // half of a proof is present we still require the other half.
    if import == models.is_empty() {
        return None;
    }
    // Preserve all offsets for later proof erasures and diagnostics.
    let mut bytes = source.as_bytes().to_vec();
    let mut mask = |change: &MemoryEdit, replacement: &str| {
        let at = change.range.start;
        for byte in &mut bytes[change.range.clone()] {
            if !matches!(*byte, b'\n' | b'\r') {
                *byte = b' ';
            }
        }
        bytes[at..at + replacement.len()].copy_from_slice(replacement.as_bytes());
    };
    for edit in &edits {
        mask(edit, "");
    }
    if let Some((changes, support)) = super::shared::adapt(source, preview, file, &models)
        .or_else(|| private_ptr::adapt(source, preview, file))
    {
        for (change, replacement) in changes {
            mask(&change, &replacement);
            edits.push(change);
        }
        bytes.extend_from_slice(support.as_bytes());
        edits.sort_by_key(|e| e.range.start);
    } else if models.is_empty() {
        return None;
    }
    Some((Cow::Owned(String::from_utf8(bytes).ok()?), edits))
}

#[cfg(test)]
mod tests {
    use crate::{crate_target::memory, reverse};

    const SOURCE: &str = "use std::marker::Owns;
        pub struct Gauge(u16);
        unsafe impl Owns for Gauge {
            ghost Value = { ℕ };
            ghost decode = { λ _ n. n };
            ghost definition = { specs.gauge };
        }
        impl Gauge { pub fn read(&self) -> u16 ensures { result ≡ 9 } { self.0 } }";

    #[test]
    fn keeps_offsets_and_runtime_code() {
        let source = SOURCE.replace('\n', "\r\n");
        let (body, changes) = memory::prepare(&source, false).unwrap();
        assert_eq!(body.len(), source.len());
        assert_eq!(body.lines().count(), source.lines().count());
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].operation, "owns-import");
        assert_eq!(changes[1].operation, "owns-impl");
        assert!(source[changes[1].range.clone()].starts_with("unsafe impl"));
        let projection = reverse::project(&body).unwrap();
        assert_eq!(projection.erasures.len(), 1);
        assert_eq!(
            projection.erasures[0].start,
            source.find("ensures").unwrap()
        );
        assert!(projection.rust.contains("self.0"));
        assert!(!projection.rust.contains("Owns"));
        assert!(memory::prepare(&source, true).unwrap().1.is_empty());
    }

    #[test]
    fn multiple_generic_structs_and_optional_proofs() {
        let source = SOURCE.replace("std::", "core::")
            + "
        pub struct Sample<X: Copy>(X);
        unsafe impl<X: Copy> Owns for Sample<X> {
            ghost Value = { Unit };
            ghost decode = { specs.read };
            ghost agrees = { true };
            ghost definition = { specs.model };
        }";
        let (body, edits) = memory::prepare(&source, false).unwrap();
        assert_eq!(edits.len(), 3);
        assert!(
            reverse::project(&body)
                .unwrap()
                .rust
                .contains("struct Sample<X: Copy>(X)")
        );
    }

    #[test]
    fn requires_exact_import_impl_and_proof_members() {
        for source in [
            SOURCE.replace("std::", "local::"),
            SOURCE.replace("use std", "pub use std"),
            SOURCE.replace("unsafe impl", "#[cfg(unix)] unsafe impl"),
            SOURCE.replace("Owns for", "Send for"),
            SOURCE.replace("for Gauge", "for Other"),
            SOURCE.replace("ghost Value = { ℕ };", "X!();"),
            SOURCE.replace("ghost Value = { ℕ };", "ghost Value: { ℕ };"),
            SOURCE.replace("ghost decode", "ghost Value"),
            SOURCE.replace("ghost definition", "ghost other"),
            SOURCE.replace("ghost decode", "ghost agrees = { false }; ghost decode"),
            SOURCE.replace("ghost decode", "fn opaque() {} ghost decode"),
            SOURCE.replace("ghost decode", "const N: u8 = 0; ghost decode"),
            SOURCE.replace(
                "ghost decode",
                "fn bad() { unsafe { fire() } } ghost decode",
            ),
            format!("mod r#std {{}} {SOURCE}"),
            format!("use elsewhere::*; {SOURCE}"),
            format!("use elsewhere::Alias as Owns; {SOURCE}"),
        ] {
            assert!(reverse::module_syntax(&source, false).is_err(), "{source}");
        }
    }

    #[test]
    fn validates_matching_level_headers_and_one_proof_parameter() {
        let source = "use core::marker::Owns;
            pub struct Evidence<level h, level i> where h >= i + 2, logic h {}
            unsafe impl<level h, level i> Owns for Evidence<h, i> where h >= i + 2, logic h {
                ghost valid: { Type i };
                ghost Value = { Unit };
                ghost decode = { specs.project };
                ghost definition = { specs.describes valid };
            }
            pub fn retain<level h, level i>(x: Evidence<h, i>) -> Evidence<h, i>
                where h >= i + 2, logic h { x }";
        let (body, edits) = memory::prepare(source, false).unwrap();
        assert_eq!(edits.len(), 2);
        let projection = reverse::project(&body).unwrap();
        assert_eq!(
            projection
                .erasures
                .iter()
                .filter(|e| e.kind == "level-argument")
                .count(),
            2
        );
        assert!(!projection.rust.contains("valid"));
        assert!(projection.rust.contains("retain"));
        for bad in [
            source.replace("for Evidence<h, i>", "for Evidence<h, h>"),
            source.replace("for Evidence<h, i>", "for Evidence<h, { run() }>"),
            source.replace("for Evidence<h, i>", "for Evidence<h, 0>"),
            source.replacen("i + 2", "i + 3", 1),
            source.replace("ghost valid:", "ghost Value:"),
            source.replace("ghost valid:", "ghost other: { Type h }; ghost valid:"),
            source.replace("{ Type i }", "{ Type i } = { Unit }"),
            source.replace("ghost decode", "unsafe fn raw() {} ghost decode"),
            source.replace("ghost decode", "X!(); ghost decode"),
        ] {
            assert!(reverse::module_syntax(&bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn residual_unsafe_and_foreign_items_are_never_authorized() {
        for (extra, code) in [
            ("unsafe impl Send for Gauge {}", "unsafe-runtime"),
            ("unsafe fn hidden() {}", "unsafe-runtime"),
            ("fn hidden() { unsafe { run() } }", "unsafe-runtime"),
            ("extern \"C\" { fn hidden(); }", "foreign-runtime"),
        ] {
            let source = format!("{SOURCE}\n{extra}");
            let diagnostic = reverse::module_syntax(&source, false).unwrap_err();
            assert_eq!(diagnostic.code, code);
            assert_eq!(diagnostic.line, Some(SOURCE.lines().count() + 1));
        }
    }
}
