//! Checked native TLS declarations and original-source coordinates.
//! No upstream macro, raw pointer, or initializer is executed by Crabsden.
mod access;
mod plain;
mod raw;

use crate::{Diagnostic, Erasure, Result, reverse};
use quote::quote;
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    ops::Range,
};
use syn::{Item, Path, Token, punctuated::Punctuated, spanned::Spanned};

pub(super) const CRATE: &str = "crabsden_tls";
pub(super) const SUPPORT: &str = concat!(
    include_str!("tls_runtime/support.rs"),
    "\n",
    include_str!("tls_runtime/access_support.rs")
);

type Edit = (Range<usize>, String);

fn invalid(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new("thread-local", message)
}

// Resolve names with rustc, including privacy, imports and re-exports.
// Constant evaluation rejects dependency cycles.
fn stage(paths: &[Path]) -> Result<String> {
    let mut seen = HashSet::new();
    if paths.iter().any(|p| {
        p.leading_colon.is_some()
            || !seen.insert(p)
            || p.segments
                .iter()
                .any(|s| !s.arguments.is_none() || s.ident == "Self")
    }) {
        return Err(invalid("expected distinct ordinary stage dependency paths"));
    }
    Ok(quote!(crate::__rr_tls::after(&[#(#paths::__RR_STAGE),*])).to_string())
}

pub(crate) struct Prepared<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(super) origins: BTreeSet<&'static str>,
    pub(super) plain: String,
    edits: Vec<(Range<usize>, Range<usize>)>,
}

impl Prepared<'_> {
    pub(super) fn needs_registry(&self) -> bool {
        !self.edits.is_empty() && self.plain.is_empty()
    }

    /// Convert proof erasures back to offsets in the original .rt file.
    /// No syntax from a replacement may be silently erased as proof.
    pub(super) fn remap(&self, erasures: &mut [Erasure]) -> Result<Vec<Range<usize>>> {
        for erasure in erasures {
            let at = self
                .edits
                .partition_point(|(_, new)| new.end <= erasure.start);
            if self
                .edits
                .get(at)
                .is_some_and(|(_, new)| new.start < erasure.end)
            {
                return Err(invalid(
                    "proof erasure overlaps a generated thread-local item",
                ));
            }
            if at > 0 {
                let (old, new) = &self.edits[at - 1];
                erasure.start = erasure.start - new.end + old.end;
                erasure.end = erasure.end - new.end + old.end;
            }
        }
        Ok(self.edits.iter().map(|(old, _)| old.clone()).collect())
    }
}

fn type_stages(file: &syn::File, edits: &mut Vec<Edit>) -> Result<()> {
    for item in &file.items {
        let (id, params, attrs) = match item {
            Item::Struct(t) => (&t.ident, &t.generics, &t.attrs),
            Item::Enum(t) => (&t.ident, &t.generics, &t.attrs),
            _ => continue,
        };
        let mut paths = Vec::new();
        for attr in attrs.iter().filter(|a| a.path().is_ident("uses")) {
            let args = attr
                .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                .map_err(|_| invalid("expected stage paths on the declaring type"))?;
            paths.extend(args);
        }
        if !paths.is_empty() {
            if !params.params.is_empty()
                || attrs
                    .iter()
                    .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
            {
                return Err(invalid(
                    "a staged type must be unconditional and non-generic",
                ));
            }
            let at = item.span().byte_range().end;
            edits.push((
                at..at,
                format!(
                    " impl {id} {{ #[doc(hidden)] pub const __RR_STAGE:u64 = {}; }}",
                    stage(&paths)?
                ),
            ));
        }
    }
    Ok(())
}

pub(crate) fn prepare(source: &str, rust_dialect: bool) -> Result<Prepared<'_>> {
    prepare_in_graph(source, rust_dialect, false)
}

// Discovery only counts actual keys. Once a key exists anywhere in the
// graph, another file or crate can carry a stage through a type alone.
pub(super) fn prepare_in_graph(
    source: &str,
    rust_dialect: bool,
    tls: bool,
) -> Result<Prepared<'_>> {
    let unchanged = || Prepared {
        text: Cow::Borrowed(source),
        origins: BTreeSet::new(),
        plain: String::new(),
        edits: vec![],
    };
    if rust_dialect || !(source.contains("thread_local") || tls && source.contains("uses")) {
        return Ok(unchanged());
    }
    let shadow = reverse::preview(source)?;
    let Ok(file) = syn::parse_file(&shadow) else {
        return Ok(unchanged());
    };
    if file.attrs.iter().any(|a| a.path().is_ident("dialect")) {
        return Ok(unchanged());
    }
    let mut edits = raw::adapt(source)?;
    let mut origins = BTreeSet::new();
    if !edits.is_empty() {
        origins.extend(raw::origins(&file));
    }
    if access::macros(&file, source, &mut edits)? {
        origins.insert("access");
    }
    let plain = if edits.is_empty() {
        plain::adapt(&file, source, &shadow, &mut edits)?
    } else {
        String::new()
    };
    if !plain.is_empty() {
        return prepare_edits(source, edits, origins, plain);
    }
    if tls || !edits.is_empty() {
        type_stages(&file, &mut edits)?;
    }
    if edits.is_empty() {
        return Ok(unchanged());
    }
    if ["__rr_tls", "__rr_stage_", "__RR_STAGE", CRATE]
        .iter()
        .any(|reserved| source.contains(reserved))
    {
        return Err(invalid("reserved thread-local support name in the input"));
    }
    for item in &file.items {
        if let Item::Use(u) = item
            && *u
                == syn::parse_quote!(
                    use std::alloc::Global;
                )
        {
            origins.insert("std");
            edits.push((u.span().byte_range(), "use crate::__rr_tls::Global;".into()));
        }
    }
    prepare_edits(source, edits, origins, plain)
}

fn prepare_edits<'a>(
    source: &'a str,
    mut edits: Vec<Edit>,
    origins: BTreeSet<&'static str>,
    plain: String,
) -> Result<Prepared<'a>> {
    edits.sort_by_key(|(span, _)| (span.start, span.end));
    let mut text = String::new();
    let mut offsets = vec![];
    let mut cursor = 0;
    for (old, replacement) in edits {
        text.push_str(
            source
                .get(cursor..old.start)
                .ok_or_else(|| invalid("overlapping edits"))?,
        );
        let start = text.len();
        text.push_str(&replacement);
        let previous = source
            .get(old.clone())
            .ok_or_else(|| invalid("invalid edit"))?;
        let missing = previous
            .matches('\n')
            .count()
            .saturating_sub(replacement.matches('\n').count());
        text.extend(std::iter::repeat_n('\n', missing));
        offsets.push((old.clone(), start..text.len()));
        cursor = old.end;
    }
    text.push_str(&source[cursor..]);
    Ok(Prepared {
        text: Cow::Owned(text),
        origins,
        plain,
        edits: offsets,
    })
}
