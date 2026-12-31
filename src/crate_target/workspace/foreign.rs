//! Eliminate supported foreign calls in a workspace snapshot. This is a
//! translation of local definitions, never permission to execute a C build,
//! trust a foreign axiom, or substitute a body on the basis of its name.
mod c;
mod declarations;
mod host;

use super::path;
use crate::{Diagnostic, Erasure, Result, anneal, forward, package::digest, reverse};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::Path,
};
use syn::{Item, spanned::Spanned};

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "crate-foreign",
        "expected closed local C definitions with matching safe declarations or a supported standard binding",
    )
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "operation", content = "operands", rename_all = "snake_case")]
pub enum Operation {
    Identity(&'static str),
    Binary(&'static str, &'static str),
    Last(&'static str),
    Swap(&'static str),
    HostToNetwork16,
    StringNew,
    HostCallback,
    HostType,
    HostForwarder,
}

#[derive(Debug, Serialize)]
pub struct Binding {
    pub name: String,
    pub symbol: String,
    pub definition: Operation,
}

#[derive(Debug, Serialize)]
pub struct ForeignReport {
    pub original_sha256: String,
    pub prepared_sha256: String,
    pub c_sources: BTreeMap<String, String>,
    pub replaced: Vec<Range<usize>>,
    pub bindings: Vec<Binding>,
}

fn ordinary(item: &Item) -> bool {
    !matches!(
        item,
        Item::Macro(_) | Item::Verbatim(_) | Item::ExternCrate(_)
    ) && !matches!(item, Item::Use(u) if forward::has_glob(&u.tree))
        && !forward::defined_names(item)
            .iter()
            .any(|id| matches!(id.as_str(), "core" | "std" | "u16" | "u32" | "u64" | "Drop"))
}

pub(super) fn prepare(
    source: &mut String,
    workspace: &Path,
    package: &str,
    files: &BTreeSet<String>,
    remaining: &mut usize,
    isolated_library: bool,
) -> Result<Option<ForeignReport>> {
    if files.is_empty() && !source.contains("extern") {
        return Ok(None);
    }
    let (preview, mut clauses) = reverse::preview_with_ranges(source)?;
    clauses.sort_by_key(|e| e.start);
    let Ok(file) = syn::parse_file(&preview) else {
        return if files.is_empty() {
            Ok(None)
        } else {
            Err(invalid())
        };
    };
    if files.is_empty()
        && !file.items.iter().any(|i| {
            matches!(i, Item::ForeignMod(_))
                || matches!(i, Item::Mod(m) if m.content.as_ref().is_some_and(|(_,items)|
            items.iter().any(|i| matches!(i, Item::ForeignMod(_)))))
        })
    {
        return Ok(None);
    }
    if !file.items.iter().all(ordinary)
        || file.attrs.iter().any(|a| {
            !a.path().is_ident("doc")
                && !matches!(&a.meta, syn::Meta::Path(p) if p.is_ident("total"))
        })
    {
        return Err(invalid());
    }
    let mut report = ForeignReport {
        original_sha256: digest(source.as_str()),
        prepared_sha256: String::new(),
        c_sources: BTreeMap::new(),
        replaced: Vec::new(),
        bindings: Vec::new(),
    };
    if isolated_library
        && files.is_empty()
        && clauses.is_empty()
        && let Some(emitted) = host::translate(&file, &mut report)?
    {
        return finish(source, report, &emitted).map(Some);
    }
    let mut symbols = BTreeMap::new();
    anneal::validate_set(files.iter().map(String::as_str)).map_err(|_| invalid())?;
    for name in files {
        let local = path(package, name)?;
        let text = anneal::read_file(workspace, &local).map_err(|_| invalid())?;
        *remaining = remaining.checked_sub(text.len()).ok_or_else(invalid)?;
        c::definitions(&text, &mut symbols)?;
        report.c_sources.insert(local, digest(&text));
    }
    let mut emitted = String::new();
    let mut used = BTreeSet::new();
    for item in &file.items {
        let replacement = match item {
            Item::ForeignMod(block) => {
                declarations::c_block(block, &mut symbols, &mut report.bindings)?
            }
            Item::Mod(m)
                if m.content.as_ref().is_some_and(|(_, items)| {
                    items.iter().any(|i| matches!(i, Item::ForeignMod(_)))
                }) =>
            {
                declarations::string_module(m, &mut report.bindings)?
            }
            _ => continue,
        };
        if report.bindings.len() > 256 {
            return Err(invalid());
        }
        let span = item.span().byte_range();
        let start = clauses
            .partition_point(|e| e.start < span.start)
            .saturating_sub(1);
        if clauses[start..]
            .iter()
            .take_while(|e| e.start < span.end)
            .any(|edit| {
                overlaps(edit, &span)
                    && (edit.start < span.start
                        || edit.end > span.end
                        || !matches!(edit.kind.as_str(), "requires" | "ensures"))
            })
        {
            return Err(invalid());
        }
        report.replaced.push(span);
        emitted.push('\n');
        let parsed = syn::parse2::<syn::File>(replacement).map_err(|_| invalid())?;
        emitted.push_str(&prettyplease::unparse(&parsed));
    }
    if !symbols.is_empty()
        || report.bindings.is_empty()
        || report.bindings.iter().any(|b| !used.insert(&b.name))
    {
        return Err(invalid());
    }
    finish(source, report, &emitted).map(Some)
}

fn finish(source: &mut String, mut report: ForeignReport, emitted: &str) -> Result<ForeignReport> {
    // Preserve all offsets and lines in the caller, including proof erasures
    // after a replaced block. No untrusted source is added to the helpers.
    let mut prepared = source.as_bytes().to_owned();
    for span in &report.replaced {
        for byte in &mut prepared[span.clone()] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }
    *source = String::from_utf8(prepared).map_err(|_| invalid())?;
    source.push_str(emitted);
    source.push('\n');
    report.prepared_sha256 = digest(source.as_str());
    Ok(report)
}

fn overlaps(edit: &Erasure, span: &Range<usize>) -> bool {
    edit.start < span.end && span.start < edit.end
}

/// C linkage has one external namespace across the entire program. Repeated
/// imports of a standard symbol are references, not competing definitions.
pub(super) fn check_symbols<'a>(reports: impl Iterator<Item = &'a ForeignReport>) -> Result<()> {
    let mut symbols = BTreeSet::new();
    for binding in reports.flat_map(|r| &r.bindings) {
        if !matches!(
            binding.definition,
            Operation::HostToNetwork16 | Operation::StringNew | Operation::HostForwarder
        ) && !symbols.insert(&binding.symbol)
        {
            return Err(Diagnostic::new(
                "crate-foreign",
                "duplicate C definition across workspace packages",
            ));
        }
    }
    Ok(())
}
