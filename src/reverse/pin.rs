//! Translate a pinned borrow of a mutable local by pinning its initializer
//! once. Moving the value into pin! at each use would invalidate later polls.
mod future;
use super::{Erasure, Lexer, Result, Token, fail};
use crate::forward::name;
use std::collections::{BTreeMap, BTreeSet};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Block, Expr, ExprReference, File, Ident, Pat, Stmt};

pub(super) fn marker(mut after: Lexer<'_>) -> Result<Option<Token<'_>>> {
    if let Some(pin) = after.next()?.filter(|tok| tok.text == "pin")
        && after.at("mut")?
    {
        return Ok(Some(pin));
    }
    Ok(None)
}

type Insertion = (usize, usize, String);

pub(super) fn insertions(
    source: &str,
    file: &File,
    pins: &[usize],
    finishes: &[usize],
    erasures: &mut Vec<Erasure>,
    rust_dialect: bool,
) -> Result<Vec<Insertion>> {
    if pins.is_empty() && finishes.is_empty() {
        return Ok(vec![]);
    }
    // The new absolute paths must denote Rust's core library.
    if file.items.iter().any(|item| {
        matches!(item,
            syn::Item::ExternCrate(krate) if krate.rename.as_ref()
                .is_some_and(|(_, alias)| name(alias) == "core")
        )
    }) {
        return Err(fail(
            source,
            "pin-borrow",
            "a crate alias shadows core",
            *pins.first().or_else(|| finishes.first()).unwrap(),
        ));
    }
    let mut lower = Lower {
        pending: pins.iter().copied().collect(),
        insertions: Vec::new(),
    };
    let native = !rust_dialect && !erasures.iter().any(|e| e.kind == "attribute:dialect");
    if native {
        lower.arguments(file);
    }
    if let Some(&offset) = finishes.first()
        && (!native || !future::lower(file, finishes, erasures, &mut lower))
    {
        return Err(fail(
            source,
            "pin-borrow",
            "expected an empty finish and pinned poll on a concrete standard Future without drop glue",
            offset,
        ));
    }
    lower.visit_file(file);
    if let Some(&offset) = lower.pending.first() {
        return Err(fail(
            source,
            "pin-borrow",
            "expected a mutable local used only through pinned borrows in its own block",
            offset,
        ));
    }
    Ok(lower.insertions)
}

struct Lower {
    pending: BTreeSet<usize>,
    insertions: Vec<Insertion>,
}

// Do not infer identity across shadowing, captured variables or macros
// (including implicit format-string captures).
#[derive(Default)]
struct Names {
    counts: BTreeMap<String, usize>,
    has_macro: bool,
}

impl Visit<'_> for Names {
    fn visit_ident(&mut self, ident: &Ident) {
        *self.counts.entry(name(ident)).or_default() += 1;
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.has_macro = true;
    }
}

struct Borrows<'a> {
    pending: &'a BTreeSet<usize>,
    uses: BTreeMap<String, Vec<(usize, usize)>>,
    loops: bool,
}

impl Visit<'_> for Borrows<'_> {
    fn visit_block(&mut self, _: &Block) {}
    fn visit_item(&mut self, _: &syn::Item) {}
    fn visit_expr_closure(&mut self, _: &syn::ExprClosure) {}
    fn visit_expr_loop(&mut self, e: &syn::ExprLoop) {
        if self.loops {
            visit::visit_block(self, &e.body);
        }
    }
    fn visit_expr_while(&mut self, e: &syn::ExprWhile) {
        self.visit_expr(&e.cond);
        if self.loops {
            visit::visit_block(self, &e.body);
        }
    }

    fn visit_expr_reference(&mut self, expr: &ExprReference) {
        let start = expr.and_token.span.byte_range().start;
        if self.pending.contains(&start)
            && expr.mutability.is_some()
            && let Expr::Path(path) = expr.expr.as_ref()
            && path.qself.is_none()
            && let Some(id) = path.path.get_ident()
        {
            self.uses
                .entry(name(id))
                .or_default()
                .push((start, id.span().byte_range().end));
        }
        visit::visit_expr_reference(self, expr);
    }
}

impl Lower {
    fn reborrow(&mut self, uses: &[(usize, usize)]) {
        for &(start, end) in uses {
            self.pending.remove(&start);
            self.insertions
                .push((start, start, "::core::pin::Pin::as_mut(".into()));
            self.insertions.push((end, end, ")".into()));
        }
    }

    fn arguments(&mut self, file: &File) {
        for item in &file.items {
            let syn::Item::Fn(f) = item else { continue };
            for arg in &f.sig.inputs {
                let syn::FnArg::Typed(arg) = arg else {
                    continue;
                };
                if let syn::Type::Reference(r) = &*arg.ty
                    && r.mutability.is_some()
                    && self.pending.remove(&r.and_token.span.byte_range().start)
                {
                    let span = r.span().byte_range();
                    self.insertions
                        .push((span.start, span.start, "::core::pin::Pin<".into()));
                    self.insertions.push((span.end, span.end, ">".into()));
                }
            }
            // A last by-value parameter drops just after all body locals
            // and before preceding parameters. Keep that order on every exit.
            let Some(syn::FnArg::Typed(arg)) = f.sig.inputs.last() else {
                continue;
            };
            let Pat::Ident(binding) = &*arg.pat else {
                continue;
            };
            let Some(mutable) = binding.mutability else {
                continue;
            };
            if binding.by_ref.is_some()
                || binding.subpat.is_some()
                || !binding.attrs.is_empty()
                || !arg.attrs.is_empty()
                || f.sig.asyncness.is_some()
                || f.sig.variadic.is_some()
            {
                continue;
            }
            let mut borrows = Borrows {
                pending: &self.pending,
                uses: BTreeMap::new(),
                loops: true,
            };
            visit::visit_block(&mut borrows, &f.block);
            let id = name(&binding.ident);
            let Some(uses) = borrows.uses.get(&id) else {
                continue;
            };
            let mut names = Names::default();
            names.visit_item_fn(f);
            if names.has_macro || names.counts.get(&id) != Some(&(uses.len() + 1)) {
                continue;
            }
            let at = f.block.brace_token.span.open().byte_range().end;
            let ident = &binding.ident;
            let remove = mutable.span.byte_range();
            self.insertions
                .push((remove.start, remove.end, String::new()));
            self.insertions.push((
                at,
                at,
                format!(" let mut {ident} = ::core::pin::pin!({ident}); "),
            ));
            let uses = borrows.uses.remove(&id).unwrap();
            self.reborrow(&uses);
        }
    }
}

impl Visit<'_> for Lower {
    fn visit_block(&mut self, block: &Block) {
        let mut borrows = Borrows {
            pending: &self.pending,
            uses: BTreeMap::new(),
            loops: false,
        };
        visit::visit_block(&mut borrows, block);
        let by_name = borrows.uses;
        if !by_name.is_empty() {
            let mut names = Names::default();
            names.visit_block(block);
            for stmt in &block.stmts {
                let Stmt::Local(local) = stmt else { continue };
                let Pat::Ident(binding) = &local.pat else {
                    continue;
                };
                let Some(init) = &local.init else { continue };
                let id = name(&binding.ident);
                let Some(uses) = by_name.get(&id) else {
                    continue;
                };
                let range = init.expr.span().byte_range();
                if names.has_macro
                    || names.counts.get(&id) != Some(&(uses.len() + 1))
                    || !local.attrs.is_empty()
                    || binding.mutability.is_none()
                    || binding.by_ref.is_some()
                    || binding.subpat.is_some()
                    || init.diverge.is_some()
                    || uses.iter().any(|&(start, _)| start < range.end)
                {
                    continue;
                }
                self.insertions
                    .push((range.start, range.start, "::core::pin::pin!(".into()));
                self.insertions.push((range.end, range.end, ")".into()));
                self.reborrow(uses);
            }
        }
        visit::visit_block(self, block);
    }
}
