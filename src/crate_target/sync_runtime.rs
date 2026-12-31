//! Translate native Rattle lock types at their standard paths. The original
//! expressions, guard bindings and scopes stay intact. The Rust dialect
//! already returns LockResult and is handled separately by the caller.
use crate::{Diagnostic, Result, forward};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;
use syn::{
    Item, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

const MODULE: &str = "crate::__rr_sync";
// Use one nominal type across the entire crate, including std reexports.
// Avoid introducing unrelated locks when only the core token is requested.
pub(crate) const BRAND_MODULE: &str = "#[doc(hidden)]
pub mod __rr_sync {
    #[derive(Clone, Copy)]
    pub struct Brand;
}
";

#[derive(Default)]
pub(super) struct Runtime {
    pub keyed: bool,
    core_support: bool,
    std_support: bool,
}

impl Runtime {
    pub fn brand_only(&self) -> bool {
        self.keyed && !self.std_support
    }
}

const NAMES: &[&str] = &[
    "Mutex",
    "MutexGuard",
    "Leveled",
    "Unleveled",
    "RwLock",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "TryLockError",
];

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "sync-runtime",
        "native locks and proof tokens require unambiguous standard paths",
    )
}

pub(super) fn install(
    root: &mut String,
    sources: &BTreeMap<PathBuf, String>,
    runtime: &Runtime,
) -> Result<()> {
    if sources.values().any(|text| text.contains("__rr_sync")) {
        return Err(Diagnostic::new(
            "sync-runtime",
            "reserved lock support module name",
        ));
    }
    // At crate scope an extern alias also enters the extern prelude of
    // every child, including files visited before the root. An ordinary
    // module or use binding does not. Check only roots we actually rewrote.
    if root.contains("extern")
        && forward::parse(root)?.items.iter().any(|item| {
            let Item::ExternCrate(ext) = item else {
                return false;
            };
            ext.rename
                .as_ref()
                .is_some_and(|(_, alias)| match forward::name(alias).as_str() {
                    "core" => runtime.core_support,
                    "std" => runtime.std_support,
                    _ => false,
                })
        })
    {
        return Err(invalid());
    }
    root.push('\n');
    if runtime.brand_only() {
        root.push_str(BRAND_MODULE);
        return Ok(());
    }
    let extra = if runtime.keyed {
        include_str!("sync_runtime/keyed.rs")
    } else {
        ""
    };
    root.push_str(&include_str!("sync_runtime/support.rs").replace("// KEYED_HOOK", extra));
    Ok(())
}

#[derive(Default)]
struct Scan {
    shadowed: bool,
    core_shadowed: bool,
    core_tokens: Vec<Range<usize>>,
    opaque: bool,
    edits: Vec<(Range<usize>, String)>,
    paths: usize,
    keyed: bool,
}

fn head(tree: &UseTree) -> Option<String> {
    match tree {
        UseTree::Name(n) => Some(forward::name(&n.ident)),
        UseTree::Rename(r) => Some(forward::name(&r.ident)),
        UseTree::Path(p) => Some(forward::name(&p.ident)),
        _ => None,
    }
}

fn supported(module: &str, item: &str) -> bool {
    (module == "sync" && NAMES.contains(&item))
        || matches!(
            (module, item),
            ("sync", "KeyedMutex" | "Condvar" | "Listener")
                | ("marker", "Brand" | "Model")
                | ("algebra", "Half")
                | ("cell", "HasKey")
        )
}

impl Scan {
    fn imports(&mut self, item: &syn::ItemUse) {
        let UseTree::Path(root) = &item.tree else {
            return;
        };
        let UseTree::Path(sync) = &*root.tree else {
            return;
        };
        if root.ident == "core" && sync.ident == "marker" {
            if matches!(sync.tree.as_ref(), UseTree::Name(n) if n.ident == "Brand")
                || matches!(sync.tree.as_ref(), UseTree::Rename(r) if r.ident == "Brand")
            {
                let first = item.leading_colon.map_or(root.ident.span(), |c| c.spans[0]);
                self.core_tokens
                    .push(first.byte_range().start..sync.ident.span().byte_range().end);
            }
            return;
        }
        if forward::name(&root.ident) != "std" {
            return;
        }
        let module = forward::name(&sync.ident);
        let adapted = |tree: &UseTree| head(tree).is_some_and(|s| supported(&module, &s));
        let keyed = |tree: &UseTree| {
            adapted(tree) && head(tree).is_some_and(|s| !NAMES.contains(&s.as_str()))
        };
        let start = item
            .leading_colon
            .map_or(root.ident.span(), |c| c.spans[0])
            .byte_range()
            .start;
        if let UseTree::Group(list) = &*sync.tree {
            let count = list.items.iter().filter(|t| adapted(t)).count();
            if count == 0 {
                return;
            }
            self.paths += count;
            self.keyed |= list.items.iter().any(keyed);
            if count != list.items.len() {
                // Keep siblings such as Arc, atomic::{...} and their aliases
                // bound to the standard library, even in a public re-export.
                if list
                    .items
                    .iter()
                    .any(|tree| head(tree).is_none_or(|s| s == "self"))
                {
                    self.opaque = true;
                    return;
                }
                // syn treats an absolute path inside a use group as
                // verbatim syntax. Split the groups so the forward pass
                // can inspect every imported name on the return trip.
                if item.leading_colon.is_some() {
                    let (local, host): (Vec<_>, Vec<_>) =
                        list.items.iter().partition(|tree| adapted(tree));
                    let attrs = &item.attrs;
                    let vis = &item.vis;
                    let module = &sync.ident;
                    let replacement = quote::quote! {
                        #(#attrs)* #vis use ::std::#module::{#(#host),*};
                        #(#attrs)* #vis use crate::__rr_sync::{#(#local),*};
                    };
                    self.edits
                        .push((item.span().byte_range(), replacement.to_string()));
                    return;
                }
                self.edits.push((
                    start..sync.colon2_token.spans[1].byte_range().end,
                    String::new(),
                ));
                for tree in &list.items {
                    let at = tree.span().byte_range().start;
                    let prefix = if adapted(tree) {
                        "crate::__rr_sync::".to_owned()
                    } else {
                        format!("std::{module}::")
                    };
                    self.edits.push((at..at, prefix));
                }
                return;
            }
        } else if adapted(&sync.tree) {
            self.keyed |= keyed(&sync.tree);
            self.paths += 1;
        } else {
            return;
        }
        self.edits
            .push((start..sync.ident.span().byte_range().end, MODULE.into()));
    }
}

impl Visit<'_> for Scan {
    fn visit_item(&mut self, item: &Item) {
        for name in forward::defined_names(item) {
            self.shadowed |= name == "std";
            self.core_shadowed |= name == "core";
        }
        self.opaque |= matches!(item, Item::Macro(_));
        visit::visit_item(self, item);
    }

    fn visit_stmt_macro(&mut self, _: &syn::StmtMacro) {
        self.opaque = true;
    }

    fn visit_type_param(&mut self, p: &syn::TypeParam) {
        self.shadowed |= forward::name(&p.ident) == "std";
        self.core_shadowed |= forward::name(&p.ident) == "core";
        visit::visit_type_param(self, p);
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.opaque = true;
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        self.opaque |=
            attr.path().is_ident("no_implicit_prelude") || attr.path().is_ident("cfg_attr");
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        self.imports(item);
        visit::visit_item_use(self, item);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        let parts = &path.segments;
        if parts.len() >= 3
            && parts[0].arguments.is_none()
            && parts[1].arguments.is_none()
            && parts[0].ident == "core"
            && parts[1].ident == "marker"
            && parts[2].ident == "Brand"
        {
            let first = path
                .leading_colon
                .map_or(parts[0].ident.span(), |c| c.spans[0]);
            self.core_tokens
                .push(first.byte_range().start..parts[1].ident.span().byte_range().end);
        }
        if parts.len() >= 3
            && parts[0].arguments.is_none()
            && parts[1].arguments.is_none()
            && forward::name(&parts[0].ident) == "std"
            && supported(
                &forward::name(&parts[1].ident),
                &forward::name(&parts[2].ident),
            )
        {
            self.keyed |= !NAMES.contains(&forward::name(&parts[2].ident).as_str());
            let first = path
                .leading_colon
                .map_or(parts[0].ident.span(), |c| c.spans[0]);
            self.edits.push((
                first.byte_range().start..parts[1].ident.span().byte_range().end,
                MODULE.into(),
            ));
            self.paths += 1;
        }
        visit::visit_path(self, path);
    }
}

pub(super) fn adapt(rust: &mut String, runtime: &mut Runtime) -> Result<usize> {
    if !(rust.contains("std") || (rust.contains("core") && rust.contains("Brand")))
        || !["sync", "marker", "algebra", "cell"]
            .iter()
            .any(|name| rust.contains(name))
    {
        return Ok(0);
    }
    let mut scan = Scan::default();
    scan.visit_file(&forward::parse(rust)?);
    // A user-defined core must not disable unrelated standard lock edits.
    let std_support = scan.paths > 0;
    let core_support = !scan.core_shadowed && !scan.core_tokens.is_empty();
    if core_support {
        scan.paths += scan.core_tokens.len();
        scan.keyed = true;
        scan.edits.extend(
            scan.core_tokens
                .into_iter()
                .map(|range| (range, MODULE.into())),
        );
    }
    if scan.paths == 0 || (std_support && scan.shadowed) {
        return Ok(0);
    }
    if scan.opaque {
        return Err(invalid());
    }
    scan.edits.sort_unstable_by_key(|(span, _)| span.start);
    let mut out = String::new();
    let mut cursor = 0;
    for (span, text) in scan.edits {
        out.push_str(rust.get(cursor..span.start).ok_or_else(invalid)?);
        out.push_str(&text);
        cursor = span.end;
    }
    out.push_str(&rust[cursor..]);
    *rust = out;
    runtime.keyed |= scan.keyed;
    runtime.core_support |= core_support;
    runtime.std_support |= std_support;
    Ok(scan.paths)
}
