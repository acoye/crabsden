//! Slice iterators with explicit, short-circuiting Result collection.
//! Only the direct map callback receives a new checked residual context.
use super::*;
use syn::{ExprMethodCall, Local, Pat, parse_quote};

pub(super) fn check_dispatch(index: &Index<'_>) -> Result<()> {
    #[derive(Default)]
    struct Conflict(bool);
    impl Visit<'_> for Conflict {
        fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
            self.0 |= matches!(
                name(&f.sig.ident).as_str(),
                "split_at" | "iter" | "chunks_exact" | "chunks" | "windows" | "map" | "collect"
            );
            visit::visit_trait_item_fn(self, f);
        }
    }
    let mut conflict = Conflict::default();
    for item in index.graph.modules.values().flat_map(|m| &m.items) {
        conflict.visit_item(item);
        if conflict.0 {
            return Err(unsupported());
        }
    }
    Ok(())
}

impl Uses<'_> {
    fn slice(&self, receiver: &Expr) -> bool {
        matches!(receiver, Expr::Path(p) if p.qself.is_none() &&
            p.path.get_ident().is_some_and(|id|self.slices.contains(&name(id))))
    }

    // Compute the evidence before visiting the pattern. In particular
    // `let (first, rest) = rest.split_at(n)` reads the previous binding.
    pub(super) fn split_bindings(&self, local: &Local) -> Vec<String> {
        if self.in_result
            && let Pat::Tuple(tuple) = &local.pat
            && tuple.elems.len() == 2
            && let Some(init) = &local.init
            && init.diverge.is_none()
            && let Expr::MethodCall(split) = &*init.expr
            && split.method == "split_at"
            && split.turbofish.is_none()
            && split.args.len() == 1
            && self.slice(&split.receiver)
        {
            return tuple
                .elems
                .iter()
                .filter_map(|p| match p {
                    Pat::Ident(i) if i.subpat.is_none() && i.by_ref.is_none() => {
                        Some(name(&i.ident))
                    }
                    _ => None,
                })
                .collect();
        }
        Vec::new()
    }

    pub(super) fn collection(&mut self, call: &ExprMethodCall) {
        let error = self.result_type().0;
        if self.in_result
            && call.args.is_empty()
            && call.attrs.is_empty()
            && let Some(fish) = &call.turbofish
            && *fish == parse_quote!(::<Result<Vec<_>, crate::#error>>)
            && let Expr::MethodCall(map) = &*call.receiver
            && map.method == "map"
            && map.attrs.is_empty()
            && map.turbofish.is_none()
            && map.args.len() == 1
            && let Expr::MethodCall(iter) = &*map.receiver
            && iter.turbofish.is_none()
            && matches!(
                (name(&iter.method).as_str(), iter.args.len()),
                ("iter", 0) | ("chunks" | "chunks_exact" | "windows", 1)
            )
            && self.slice(&iter.receiver)
            && let Expr::Closure(f) = &map.args[0]
            && f.attrs.is_empty()
            && f.lifetimes.is_none()
            && f.asyncness.is_none()
            && f.constness.is_none()
            && f.movability.is_none()
            && f.inputs.len() == 1
            && matches!(f.output, ReturnType::Default)
        {
            self.collects = true;
            self.visit_expr(&map.receiver);
            let prior = self.slices.clone();
            self.visit_pat(&f.inputs[0]);
            self.output(&f.body);
            self.slices = prior;
        } else {
            self.invalid = true;
        }
    }
}
