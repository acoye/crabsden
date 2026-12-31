//! An empty finish of a value without drop glue has no observable work.
//! Rust drops an awaited future after readiness. Keep the executable poll
//! body intact and require the destination compiler to check both facts.
use super::{Erasure, Lower};
use crate::{forward, reverse::erasure};
use std::collections::BTreeSet;
use syn::{File, ImplItem, Item, Type, UseTree, parse_quote, spanned::Spanned};

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Glob(_) => true,
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Path(p) => glob(&p.tree),
        _ => false,
    }
}

fn standard_future(file: &File) -> bool {
    let mut found = false;
    for item in &file.items {
        if let Item::Use(u) = item {
            if *u
                == parse_quote!(
                    use core::future::Future;
                )
                || *u
                    == parse_quote!(
                        use std::future::Future;
                    )
            {
                if found {
                    return false;
                }
                found = true;
                continue;
            }
            if glob(&u.tree) {
                return false;
            }
        }
        if matches!(item, Item::Macro(_) | Item::ForeignMod(_))
            || forward::defined_names(item)
                .iter()
                .any(|id| matches!(id.as_str(), "Future" | "core" | "std"))
        {
            return false;
        }
    }
    found
}

pub(super) fn lower(
    file: &File,
    finishes: &[usize],
    erasures: &mut Vec<Erasure>,
    lower: &mut Lower,
) -> bool {
    if !standard_future(file) {
        return false;
    }
    let mut remaining: BTreeSet<_> = finishes.iter().copied().collect();
    for item in &file.items {
        let Item::Impl(i) = item else { continue };
        let Some((None, path, _)) = &i.trait_ else {
            continue;
        };
        let Type::Path(ty) = &*i.self_ty else {
            continue;
        };
        let Some(id) = ty.path.get_ident() else {
            continue;
        };
        if !path.is_ident("Future")
            || !i.attrs.is_empty()
            || i.generics != syn::Generics::default()
            || ty.qself.is_some()
            || i.unsafety.is_some()
            || i.defaultness.is_some()
        {
            continue;
        }
        let [
            ImplItem::Type(output),
            ImplItem::Fn(poll),
            ImplItem::Fn(finish),
        ] = i.items.as_slice()
        else {
            continue;
        };
        if output.ident != "Output"
            || poll.sig.ident != "poll"
            || !poll.attrs.is_empty()
            || *finish
                != parse_quote!(
                    fn finish(self) {}
                )
        {
            continue;
        }
        let Some(receiver) = poll.sig.receiver() else {
            continue;
        };
        let Some((amp, None)) = receiver.reference else {
            continue;
        };
        if receiver.mutability.is_none()
            || receiver.colon_token.is_some()
            || !receiver.attrs.is_empty()
        {
            continue;
        }
        let at = amp.span.byte_range();
        let marker = finish
            .sig
            .receiver()
            .unwrap()
            .self_token
            .span
            .byte_range()
            .start;
        if !remaining.contains(&marker) || !lower.pending.contains(&at.start) {
            continue;
        }
        let range = finish.span().byte_range();
        if erasures
            .iter()
            .any(|e| e.start < range.end && e.end > range.start)
        {
            return false;
        }
        lower.pending.remove(&at.start);
        remaining.remove(&marker);
        lower.insertions.push((at.start, at.end, String::new()));
        let end = receiver.self_token.span.byte_range().end;
        lower
            .insertions
            .push((end, end, ": ::core::pin::Pin<&mut Self>".into()));
        let after = i.brace_token.span.close().byte_range().end;
        lower.insertions.push((
            after,
            after,
            format!(" const _: () = ::core::assert!(!::core::mem::needs_drop::<{id}>());"),
        ));
        erasures.push(erasure("future-finish", range.start, range.end));
    }
    remaining.is_empty()
}
