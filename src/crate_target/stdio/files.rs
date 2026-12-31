//! Rattle supplies inherent operations on File. Bring a private extension
//! into scope only around each proven call. Keep the original type or
//! receiver in the expression so rustc checks dispatch, ownership and arity.
use super::{Edit, Shadows, Support, name};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, ExprCall, FnArg, Item, Pat, Stmt, Type, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) fn install(root: &mut String, support: Support) {
    if !support.file_paths && !support.unix_close {
        return;
    }
    root.push_str("    pub(crate) mod file {\n        pub(crate) trait Logged {\n");
    if support.file_paths {
        root.push_str(
            r#"
            fn rename(from: impl AsRef<::std::path::Path>, to: impl AsRef<::std::path::Path>)
                -> ::std::io::Result<()> {
                ::std::fs::rename(from, to)
            }
            fn remove(path: impl AsRef<::std::path::Path>) -> ::std::io::Result<()> {
                ::std::fs::remove_file(path)
            }
"#,
        );
    }
    if support.unix_close {
        root.push_str("            fn close(self) -> ::std::io::Result<usize>;\n");
    }
    root.push_str("        }\n        impl Logged for ::std::fs::File {\n");
    if support.unix_close {
        root.push_str(
            r#"
            fn close(self) -> ::std::io::Result<usize> {
                ::crabsden_unix::close(self)
            }
"#,
        );
    }
    root.push_str("        }\n    }\n");
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Options,
}

impl Kind {
    fn of(id: &syn::Ident) -> Option<Self> {
        match name(id).as_str() {
            "File" => Some(Self::File),
            "OpenOptions" => Some(Self::Options),
            _ => None,
        }
    }
}

struct Imports<'a> {
    shadows: &'a Shadows,
    names: BTreeMap<String, Kind>,
}

impl Imports<'_> {
    fn member(&mut self, tree: &UseTree) {
        let (source, local) = match tree {
            UseTree::Group(g) => return g.items.iter().for_each(|item| self.member(item)),
            UseTree::Name(id) => (&id.ident, &id.ident),
            UseTree::Rename(id) => (&id.ident, &id.rename),
            _ => return,
        };
        if let Some(kind) = Kind::of(source) {
            self.names.insert(name(local), kind);
        }
    }

    fn resolve(&self, path: &syn::Path, member: bool) -> Option<Kind> {
        let parts = &path.segments;
        if parts.iter().any(|s| !s.arguments.is_none()) {
            return None;
        }
        let root = name(&parts.first()?.ident);
        if path.leading_colon.is_none() && self.shadows.names.contains(&root) {
            return None;
        }
        match parts.len().checked_sub(usize::from(member))? {
            1 if path.leading_colon.is_none() => self.names.get(&root).copied(),
            3 if root == "std" && parts[1].ident == "fs" => Kind::of(&parts[2].ident),
            _ => None,
        }
    }

    fn call<'a>(&self, call: &'a ExprCall) -> Option<(Kind, &'a syn::Path)> {
        let Expr::Path(p) = &*call.func else {
            return None;
        };
        if !call.attrs.is_empty() || p.qself.is_some() || !p.attrs.is_empty() {
            return None;
        }
        Some((self.resolve(&p.path, true)?, &p.path))
    }
}

fn variable(expr: &Expr) -> Option<String> {
    let Expr::Path(p) = expr else { return None };
    (p.attrs.is_empty() && p.qself.is_none()).then_some(name(p.path.get_ident()?))
}

// Accept uniquely named owned parameters and direct top-level bindings.
// Branch-local aliases, generic factories and user-defined conversions
// do not establish that a receiver owns a standard file.
#[derive(Default)]
struct Function<'a> {
    seen: BTreeSet<String>,
    repeated: BTreeSet<String>,
    bindings: BTreeMap<String, Kind>,
    opaque: bool,
    methods: Vec<&'a syn::ExprMethodCall>,
    paths: Vec<&'a syn::ExprCall>,
}

impl<'a> Visit<'a> for Function<'a> {
    fn visit_pat_ident(&mut self, id: &'a syn::PatIdent) {
        let key = name(&id.ident);
        // Avoid aliases introduced by Unicode identifier normalization.
        self.opaque |= !key.is_ascii();
        if !self.seen.insert(key.clone()) {
            self.repeated.insert(key);
        }
        visit::visit_pat_ident(self, id);
    }

    fn visit_pat(&mut self, pat: &'a Pat) {
        self.opaque |= matches!(pat, Pat::Macro(_) | Pat::Verbatim(_));
        visit::visit_pat(self, pat);
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        self.opaque |= matches!(stmt, Stmt::Item(_) | Stmt::Macro(_));
        visit::visit_stmt(self, stmt);
    }

    fn visit_expr_method_call(&mut self, call: &'a syn::ExprMethodCall) {
        if call.method == "close"
            && call.args.is_empty()
            && call.attrs.is_empty()
            && call.turbofish.is_none()
            && variable(&call.receiver).is_some()
        {
            self.methods.push(call);
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'a ExprCall) {
        if let Expr::Path(p) = &*call.func
            && let Some(last) = p.path.segments.last()
            && matches!(
                (name(&last.ident).as_str(), call.args.len()),
                ("rename", 2) | ("remove" | "close", 1)
            )
        {
            self.paths.push(call);
        }
        visit::visit_expr_call(self, call);
    }
}

impl<'a> Function<'a> {
    fn bind(&mut self, pat: &Pat, kind: Kind) {
        if let Pat::Ident(p) = pat
            && p.by_ref.is_none()
            && p.subpat.is_none()
            && !self.repeated.contains(&name(&p.ident))
        {
            self.bindings.insert(name(&p.ident), kind);
        }
    }

    fn kind(&self, expr: &Expr) -> Option<Kind> {
        self.bindings.get(&variable(expr)?).copied()
    }

    fn initializer(&self, expr: &Expr, imports: &Imports<'_>) -> Option<Kind> {
        if let Expr::Call(call) = expr
            && call.args.is_empty()
            && let Some((Kind::Options, path)) = imports.call(call)
            && path.segments.last()?.ident == "new"
        {
            return Some(Kind::Options);
        }
        let result = match expr {
            Expr::Try(t) => &*t.expr,
            Expr::MethodCall(m)
                if m.method == "unwrap" && m.turbofish.is_none() && m.args.is_empty() =>
            {
                &*m.receiver
            }
            _ => return None,
        };
        match result {
            Expr::Call(c) if c.args.len() == 1 => {
                let (Kind::File, path) = imports.call(c)? else {
                    return None;
                };
                matches!(
                    name(&path.segments.last()?.ident).as_str(),
                    "open" | "create"
                )
                .then_some(Kind::File)
            }
            Expr::MethodCall(c)
                if c.method == "open"
                    && c.turbofish.is_none()
                    && c.args.len() == 1
                    && self.kind(&c.receiver) == Some(Kind::Options) =>
            {
                Some(Kind::File)
            }
            _ => None,
        }
    }

    fn adapt(
        f: &'a syn::ItemFn,
        imports: &Imports<'_>,
        edits: &mut Vec<Edit>,
        support: &mut Support,
    ) {
        let mut scan = Self::default();
        scan.visit_block(&f.block);
        for arg in &f.sig.inputs {
            scan.visit_fn_arg(arg);
        }
        if scan.opaque || (scan.methods.is_empty() && scan.paths.is_empty()) {
            return;
        }
        for arg in &f.sig.inputs {
            if let FnArg::Typed(arg) = arg
                && let Type::Path(ty) = &*arg.ty
                && ty.qself.is_none()
                && let Some(kind) = imports.resolve(&ty.path, false)
            {
                scan.bind(&arg.pat, kind);
            }
        }
        for stmt in &f.block.stmts {
            if let Stmt::Local(local) = stmt
                && local.attrs.is_empty()
                && let Some(init) = &local.init
                && init.diverge.is_none()
                && let Some(kind) = scan.initializer(&init.expr, imports)
            {
                scan.bind(&local.pat, kind);
            }
        }
        for method in &scan.methods {
            if scan.kind(&method.receiver) == Some(Kind::File) {
                scope(edits, method.span());
                support.unix_close = true;
            }
        }
        for call in &scan.paths {
            if let Some((Kind::File, path)) = imports.call(call) {
                if path.segments.last().unwrap().ident == "close" {
                    support.unix_close = true;
                } else {
                    support.file_paths = true;
                }
                scope(edits, path.span());
            }
        }
    }
}

fn scope(edits: &mut Vec<Edit>, span: proc_macro2::Span) {
    let span = span.byte_range();
    edits.push((
        span.start,
        span.start,
        "({ use crate::__rr_stdio::file::Logged as _; ".into(),
    ));
    edits.push((span.end, span.end, " })".into()));
}

pub(super) fn adapt(
    items: &[Item],
    shadows: &Shadows,
    edits: &mut Vec<Edit>,
    support: &mut Support,
) {
    if shadows.opaque {
        return;
    }
    let mut imports = Imports {
        shadows,
        names: BTreeMap::new(),
    };
    for item in items {
        match item {
            Item::Use(u) => {
                let UseTree::Path(root) = &u.tree else { return };
                if root.ident != "std"
                    || (u.leading_colon.is_none() && shadows.names.contains("std"))
                    || !u.attrs.is_empty()
                {
                    return;
                }
                if let UseTree::Path(fs) = &*root.tree
                    && fs.ident == "fs"
                {
                    imports.member(&fs.tree);
                }
            }
            // A custom trait or nonstandard import could already provide
            // one of these methods, including on a borrowed receiver.
            Item::Trait(_) | Item::TraitAlias(_) | Item::ExternCrate(_) => return,
            _ => {}
        }
    }
    for item in items {
        if let Item::Fn(f) = item {
            Function::adapt(f, &imports, edits, support);
        }
    }
}
