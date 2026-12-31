use super::*;
use syn::{ExprMethodCall, Pat, Stmt, visit_mut};

#[derive(Default)]
struct Protocol {
    archives: BTreeSet<String>,
    entries: BTreeSet<String>,
    operations: BTreeSet<String>,
    invalid: bool,
}

impl Protocol {
    fn entry(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Path(p) if p.qself.is_none() && p.attrs.is_empty() &&
            p.path.get_ident().is_some_and(|id| self.entries.contains(&name(id))))
    }

    fn receiver(&self, expr: &Expr) -> bool {
        matches!(expr, Expr::Path(p) if p.qself.is_none() && p.attrs.is_empty() &&
            p.path.get_ident().is_some_and(|id| self.archives.contains(&name(id))))
    }

    fn constructor(&mut self, stmt: &mut Stmt) -> bool {
        let Stmt::Local(local) = stmt else {
            return false;
        };
        let Some(init) = &mut local.init else {
            return false;
        };
        let Expr::Try(t) = &mut *init.expr else {
            return false;
        };
        let Expr::Call(c) = &mut *t.expr else {
            return false;
        };
        if !direct(c).is_some_and(|path| *path == parse_quote!(::zip::ZipArchive::new)) {
            return false;
        }
        let Pat::Ident(i) = &local.pat else {
            return false;
        };
        if i.subpat.is_some()
            || i.by_ref.is_some()
            || !i.attrs.is_empty()
            || !local.attrs.is_empty()
            || init.diverge.is_some()
            || !t.attrs.is_empty()
            || !c.attrs.is_empty()
            || c.args.len() != 1
            || self.archives.contains(&name(&i.ident))
        {
            self.invalid = true;
            return true;
        }
        self.visit_expr_mut(&mut c.args[0]);
        self.archives.insert(name(&i.ident));
        // The resolver never admits this private marker as an input path.
        *c.func = parse_quote!(::zip::crabsden_checked_archive);
        true
    }
}

impl VisitMut for Protocol {
    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        let prior = self.archives.clone();
        let entries = self.entries.clone();
        for stmt in &mut block.stmts {
            if !self.constructor(stmt) {
                self.visit_stmt_mut(stmt);
                if let Stmt::Local(l) = stmt
                    && let Pat::Ident(i) = &l.pat
                    && i.by_ref.is_none()
                    && i.subpat.is_none()
                    && let Some(init) = &l.init
                    && let Expr::Try(t) = &*init.expr
                    && let Expr::MethodCall(call) = &*t.expr
                    && matches!(
                        name(&call.method).as_str(),
                        "crabsden_zip_raw" | "crabsden_zip_index"
                    )
                {
                    self.entries.insert(name(&i.ident));
                }
            }
        }
        self.archives = prior;
        self.entries = entries;
    }
    fn visit_pat_ident_mut(&mut self, p: &mut syn::PatIdent) {
        self.invalid |=
            self.archives.contains(&name(&p.ident)) || self.entries.contains(&name(&p.ident));
        visit_mut::visit_pat_ident_mut(self, p);
    }
    fn visit_expr_path_mut(&mut self, p: &mut syn::ExprPath) {
        self.invalid |= p
            .path
            .get_ident()
            .is_some_and(|id| self.archives.contains(&name(id)));
        visit_mut::visit_expr_path_mut(self, p);
    }
    fn visit_macro_mut(&mut self, m: &mut syn::Macro) {
        let mut keys = BTreeSet::new();
        host_calls::identifiers(m, &mut keys);
        self.invalid |= !self.archives.is_disjoint(&keys);
    }
    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        if let Some(p) = direct(call)
            && (p.is_ident("drop") || *p == parse_quote!(::std::mem::drop))
            && call.args.len() == 1
            && self.receiver(&call.args[0])
        {
            return;
        }
        visit_mut::visit_expr_call_mut(self, call);
    }
    fn visit_expr_method_call_mut(&mut self, call: &mut ExprMethodCall) {
        if self.entry(&call.receiver)
            && call.args.is_empty()
            && call.attrs.is_empty()
            && call.turbofish.is_none()
            && matches!(
                name(&call.method).as_str(),
                "size" | "compressed_size" | "name_raw" | "is_dir" | "is_symlink"
            )
        {
            self.operations
                .insert(format!("zip::read::ZipFile::{}", call.method));
            call.method = quote::format_ident!("crabsden_zip_{}", call.method);
            return;
        }
        if self.receiver(&call.receiver)
            && call.args.is_empty()
            && call.turbofish.is_none()
            && call.attrs.is_empty()
            && matches!(name(&call.method).as_str(), "len" | "is_empty")
        {
            self.operations
                .insert(format!("zip::ZipArchive::{}", call.method));
            return;
        }
        visit_mut::visit_expr_method_call_mut(self, call);
    }
    fn visit_expr_try_mut(&mut self, q: &mut syn::ExprTry) {
        if q.attrs.is_empty()
            && let Expr::MethodCall(m) = &mut *q.expr
            && m.method == "read_to_end"
            && m.args.len() == 1
            && m.turbofish.is_none()
            && m.attrs.is_empty()
            && (self.entry(&m.receiver)
                || matches!(&*m.receiver, Expr::MethodCall(take)
                    if take.method=="take" && take.args.len()==1 && take.attrs.is_empty()
                        && take.turbofish.is_none() && self.entry(&take.receiver)))
        {
            // Preserve std::io::Read dispatch. Only the matching checked
            // I/O residual will turn this marker back into read_to_end.
            m.method = parse_quote!(crabsden_zip_read_to_end);
            self.operations.insert("std::io::Read::read_to_end".into());
            visit_mut::visit_expr_method_call_mut(self, m);
            return;
        }
        if q.attrs.is_empty()
            && let Expr::MethodCall(m) = &mut *q.expr
            && self.receiver(&m.receiver)
            && m.args.len() == 1
            && m.turbofish.is_none()
            && m.attrs.is_empty()
        {
            self.operations
                .insert(format!("zip::ZipArchive::{}", m.method));
            m.method = match name(&m.method).as_str() {
                "by_index" => parse_quote!(crabsden_zip_index),
                "by_index_raw" => parse_quote!(crabsden_zip_raw),
                _ => {
                    self.invalid = true;
                    return;
                }
            };
            self.visit_expr_mut(&mut m.args[0]);
            return;
        }
        visit_mut::visit_expr_try_mut(self, q);
    }
}

pub(super) fn check(index: &Index<'_>, closure: &mut Closure) -> Result<BTreeSet<String>> {
    struct Conflicts(bool);
    impl Visit<'_> for Conflicts {
        fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
            self.0 |= matches!(
                name(&f.sig.ident).as_str(),
                "by_index"
                    | "by_index_raw"
                    | "name_raw"
                    | "size"
                    | "compressed_size"
                    | "is_dir"
                    | "is_symlink"
                    | "len"
                    | "is_empty"
            );
        }
    }
    let mut conflicts = Conflicts(false);
    for item in index.graph.modules.values().flat_map(|m| &m.items) {
        conflicts.visit_item(item);
    }
    let mut plan = Protocol::default();
    for item in closure.items.values_mut() {
        if let Item::Fn(f) = item {
            plan.visit_block_mut(&mut f.block);
        }
    }
    if conflicts.0 || plan.invalid {
        return Err(invalid());
    }
    Ok(plan.operations)
}
