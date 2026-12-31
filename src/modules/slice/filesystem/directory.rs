//! Bind both conversions of the native Errno at their original try sites.
//! A directory entry cannot escape the loop or be interpreted as a path.
use super::*;
use syn::{ExprForLoop, Ident, Pat, Stmt, visit_mut};

pub(super) const OP: &str = "rustix::fs::Dir::read_from";

// A by-value trait method can win before rustix's borrowed accessor.
// Check the source scope before relying on an explicit native method.
pub(super) fn check_dispatch(
    index: &Index<'_>,
    closure: &mut Closure,
    imports: &mut serde_derive::Imports,
) -> Result<()> {
    #[derive(Default)]
    struct Scope {
        accessor: bool,
        conflict: bool,
    }
    impl Visit<'_> for Scope {
        fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
            self.accessor |= matches!(
                name(&call.method).as_str(),
                "crabsden_file_name" | "crabsden_is_directory"
            );
            syn::visit::visit_expr_method_call(self, call);
        }
        fn visit_item_trait(&mut self, item: &syn::ItemTrait) {
            self.conflict |= item.items.iter().any(|member| match member {
                syn::TraitItem::Fn(f) => matches!(
                    name(&f.sig.ident).as_str(),
                    "file_type" | "file_name" | "to_bytes"
                ),
                syn::TraitItem::Macro(_) | syn::TraitItem::Verbatim(_) => true,
                _ => false,
            });
        }
        fn visit_item_trait_alias(&mut self, _: &syn::ItemTraitAlias) {
            self.conflict = true;
        }
        fn visit_item_use(&mut self, item: &syn::ItemUse) {
            // Block directory imports have already been resolved. Only
            // ordinary standard imports can still occur here.
            self.conflict |= !matches!(&item.tree, syn::UseTree::Path(p)
                if matches!(name(&p.ident).as_str(), "std" | "core" | "alloc"));
        }
    }
    let mut owners = BTreeSet::new();
    for ((owner, _), item) in &closure.items {
        let Item::Fn(f) = item else { continue };
        let mut scope = Scope::default();
        scope.visit_block(&f.block);
        if scope.accessor {
            if scope.conflict {
                return Err(invalid());
            }
            owners.insert(owner.clone());
        }
    }
    let mut used = BTreeSet::new();
    for owner in &owners {
        let mut scope = Scope::default();
        for item in &index.graph.module(owner)?.items {
            if matches!(item, Item::Trait(_) | Item::TraitAlias(_)) {
                scope.visit_item(item);
            }
        }
        if scope.conflict {
            return Err(invalid());
        }
        index.check_directory_imports(owner, &mut used, |path| {
            imports.passive(index, closure, owner, path)
        })?;
    }
    closure.modules.extend(used);
    Ok(())
}

fn binding(pat: &Pat) -> Option<&Ident> {
    let Pat::Ident(p) = pat else { return None };
    (p.attrs.is_empty() && p.by_ref.is_none() && p.mutability.is_none() && p.subpat.is_none())
        .then_some(&p.ident)
}

fn mapped(expr: &Expr) -> Option<&Expr> {
    let Expr::Try(t) = expr else { return None };
    let Expr::MethodCall(m) = &*t.expr else {
        return None;
    };
    (t.attrs.is_empty()
        && m.attrs.is_empty()
        && m.method == "map_err"
        && m.turbofish.is_none()
        && m.args.len() == 1
        && m.args[0] == parse_quote!(::std::io::Error::from))
    .then_some(&m.receiver)
}

pub(super) fn lower(node: &ExprForLoop, ops: &mut BTreeSet<String>) -> Result<Option<Expr>> {
    let Some(Expr::Call(call)) = mapped(&node.expr) else {
        return Ok(None);
    };
    if !direct(call)
        .and_then(|p| member(p, "fs", "Dir"))
        .is_some_and(|id| id == "read_from")
    {
        return Ok(None);
    }
    if !call.attrs.is_empty()
        || call.args.len() != 1
        || !node.attrs.is_empty()
        || node.label.is_some()
    {
        return Err(invalid());
    }
    let dir = &call.args[0];
    let input = binding(&node.pat).ok_or_else(invalid)?;
    let mut out = node.clone();
    let Some((Stmt::Local(local), rest)) = out.body.stmts.split_first_mut() else {
        return Err(invalid());
    };
    let entry = binding(&local.pat).ok_or_else(invalid)?;
    let init = local.init.as_mut().ok_or_else(invalid)?;
    if !local.attrs.is_empty()
        || init.diverge.is_some()
        || !mapped(&init.expr)
            .and_then(plain)
            .is_some_and(|p| p.is_ident(input))
    {
        return Err(invalid());
    }
    out.expr = Box::new(parse_quote!(__crabsden_fs.crabsden_read_from(#dir)?));
    *init.expr = parse_quote!(#input?);
    ops.insert(OP.into());
    let mut uses = EntryUses {
        input,
        entry,
        ops,
        invalid: false,
    };
    for stmt in rest {
        uses.visit_stmt_mut(stmt);
    }
    if uses.invalid {
        return Err(invalid());
    }
    Ok(Some(Expr::ForLoop(out)))
}

struct EntryUses<'a> {
    input: &'a Ident,
    entry: &'a Ident,
    ops: &'a mut BTreeSet<String>,
    invalid: bool,
}

impl VisitMut for EntryUses<'_> {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        let entry = self.entry;
        if matches!(expr, Expr::MethodCall(m) if m.method == "to_bytes")
            && *expr == parse_quote!(#entry.file_name().to_bytes())
        {
            self.ops.insert("rustix::fs::DirEntry::file_name".into());
            *expr =
                parse_quote!(::std::ffi::CStr::to_bytes(__crabsden_fs.crabsden_file_name(&#entry)));
            return;
        }
        if matches!(expr, Expr::MethodCall(m) if m.method == "file_name")
            && *expr == parse_quote!(#entry.file_name())
        {
            self.ops.insert("rustix::fs::DirEntry::file_name".into());
            *expr = parse_quote!(__crabsden_fs.crabsden_file_name(&#entry));
            return;
        }
        if matches!(expr, Expr::Binary(b) if matches!(b.op, syn::BinOp::Eq(_)))
            && *expr == parse_quote!(#entry.file_type() == ::rustix::fs::FileType::Directory)
        {
            self.ops.insert("rustix::fs::DirEntry::file_type".into());
            self.ops.insert("rustix::fs::FileType::Directory".into());
            *expr = parse_quote!(__crabsden_fs.crabsden_is_directory(&#entry));
            return;
        }
        visit_mut::visit_expr_mut(self, expr);
    }

    fn visit_ident_mut(&mut self, id: &mut Ident) {
        if name(id) == name(self.entry) || name(id) == name(self.input) {
            self.invalid = true;
        }
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
        // A method name on another receiver is not a lexical use of the entry.
        self.visit_expr_mut(&mut call.receiver);
        for arg in &mut call.args {
            self.visit_expr_mut(arg);
        }
        if let Some(args) = &mut call.turbofish {
            self.visit_angle_bracketed_generic_arguments_mut(args);
        }
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        // Macro inputs are opaque to VisitMut, including format captures.
        let mut names = BTreeSet::new();
        host_calls::identifiers(mac, &mut names);
        if let Ok(Some(format)) = forward::validate::format_arguments(mac) {
            names.extend(format.captures);
        }
        self.invalid |= names.contains(&name(self.entry)) || names.contains(&name(self.input));
    }
}
