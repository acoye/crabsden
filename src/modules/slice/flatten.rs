//! Allocate names for retained declarations before replaying path resolution.
//! A token spelling is not an identity. In particular, two imports of the
//! same item need one name, whereas two identical-looking items need two.
use super::*;
use proc_macro2::{Ident, TokenStream, TokenTree};

pub(super) type Names = BTreeMap<Id, Ident>;

// Keep nominal types (derive output and diagnostic names), statics, entry
// points and attributed items with externally observable names unchanged.
fn kind(item: &Item) -> Option<&'static str> {
    let (attrs, prefix) = match item {
        Item::Fn(f) if f.sig.ident != "main" && f.sig.abi.is_none() => {
            (&f.attrs, "crabsden_flat_fn_")
        }
        Item::Const(c) => (&c.attrs, "CRABSDEN_FLAT_CONST_"),
        Item::Type(t) if matches!(t.ty.as_ref(), Type::Path(p) if p.qself.is_none()) => {
            (&t.attrs, "CrabsdenFlatType")
        }
        _ => return None,
    };
    // Inherited lint levels (including forbid(unsafe_code)) stay attached
    // to the item. They do not give its identifier an external meaning.
    attrs
        .iter()
        .all(|a| {
            ["doc", "allow", "warn", "deny", "forbid"]
                .iter()
                .any(|name| a.path().is_ident(name))
        })
        .then_some(prefix)
}

fn reserve(tokens: TokenStream, used: &mut BTreeSet<String>) {
    let mut groups = vec![tokens];
    while let Some(stream) = groups.pop() {
        for token in stream {
            match token {
                TokenTree::Group(group) => groups.push(group.stream()),
                TokenTree::Ident(ident) => {
                    used.insert(name(&ident));
                }
                _ => {}
            }
        }
    }
}

pub(super) fn plan(closure: &Closure, selected: &Id) -> Names {
    let mut groups = BTreeMap::<String, Vec<&Id>>::new();
    for (id, item) in &closure.items {
        for binding in forward::defined_names(item) {
            if binding != "_" {
                groups.entry(binding).or_default().push(id);
            }
        }
    }
    let mut names = Names::new();
    let mut used = BTreeSet::new();
    let mut next = 0usize;
    for group in groups.values().filter(|g| g.len() > 1) {
        let mut modules = BTreeSet::new();
        if group
            .iter()
            .any(|id| !modules.insert(&id.0) || kind(&closure.items[*id]).is_none())
        {
            continue;
        }
        if used.is_empty() {
            for item in closure
                .items
                .values()
                .chain(closure.imports.values())
                .chain(&closure.error_impls)
            {
                reserve(item.to_token_stream(), &mut used);
            }
        }
        let keep = group
            .iter()
            .find(|id| id.0 == selected.0)
            .copied()
            .unwrap_or(group[0]);
        for &id in group {
            if id == keep {
                continue;
            }
            let prefix = kind(&closure.items[id]).expect("checked declaration");
            let fresh = loop {
                let candidate = format!("{prefix}{next}");
                next += 1;
                if used.insert(candidate.clone()) {
                    break candidate;
                }
            };
            names.insert(
                id.clone(),
                Ident::new(&fresh, proc_macro2::Span::call_site()),
            );
        }
    }
    names
}

pub(super) fn rename(item: &mut Item, replacement: &Ident) -> Result<()> {
    let ident = match item {
        Item::Fn(f) => &mut f.sig.ident,
        Item::Const(c) => &mut c.ident,
        Item::Type(t) => &mut t.ident,
        _ => {
            return Err(Diagnostic::new(
                "module-collision",
                "cannot rename this declaration",
            ));
        }
    };
    *ident = Ident::new(&replacement.to_string(), ident.span());
    Ok(())
}
