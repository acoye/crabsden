//! Translate Rattle thread operations at their call sites. Keep argument
//! expressions in the original call, including borrows and early returns.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use std::{collections::BTreeMap, path::PathBuf};
use syn::{
    Expr, ExprCall, Generics, Item, Stmt, UseTree,
    spanned::Spanned,
    visit::{self, Visit},
};

const MODULE: &str = "crate::__rr_threads";
const WORKERS: &[&str] = &[
    "join",
    "join_with_stack",
    "spawn",
    "spawn_with_stack",
    "spawn_detached",
    "spawn_detached_with_stack",
    "spawn_endless",
    "JoinHandle",
    "scope",
    "Scope",
    "ScopedJoinHandle",
];

pub(super) fn install(
    root: &mut String,
    sources: &BTreeMap<PathBuf, String>,
    tls: bool,
    signals: bool,
) -> Result<()> {
    if sources.values().any(|text| text.contains("__rr_threads")) {
        return Err(Diagnostic::new(
            "thread-join",
            "reserved thread support module name",
        ));
    }
    // The marker is part of the checked-in template, never supplied by a user.
    let support = include_str!("threads/support.rs");
    let (before, after) = support
        .split_once("// WORKER_HOOK")
        .ok_or_else(|| Diagnostic::new("thread-join", "missing worker hook in the runtime"))?;
    root.push('\n');
    root.push_str(before);
    root.push_str(if tls {
        "use crate::__rr_tls::worker;"
    } else {
        "fn worker<T>(work: impl FnOnce() -> T) -> T { work() }"
    });
    if signals {
        root.push_str(&after.replace("// BEFORE_SPAWN", "::crabsden_unix::before_spawn();"));
    } else {
        root.extend(
            after
                .split_inclusive('\n')
                .filter(|line| line.trim() != "// BEFORE_SPAWN"),
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Binding {
    Std,
    Thread,
    TestThread,
    // A module-relative import can reach an ancestor's private alias.
    // A single-file projection cannot establish that origin in general.
    Relative,
    Other,
}

#[derive(Clone, Default)]
struct Scope {
    names: BTreeMap<String, Binding>,
    opaque: bool,
}

impl Scope {
    fn bind(&mut self, ident: String, origin: Binding) {
        self.names
            .entry(ident)
            .and_modify(|b| *b = Binding::Other)
            .or_insert(origin);
    }

    fn import(
        &mut self,
        tree: &UseTree,
        root: Binding,
        parent: Option<&syn::Ident>,
        lookup: &impl Fn(&str) -> Binding,
    ) {
        let next = |id: &syn::Ident| match (parent, root, name(id).as_str()) {
            (None, _, id) => lookup(id),
            (Some(_), Binding::Std, "thread") => Binding::Thread,
            (_, _, "self") | (_, Binding::Relative, _) => root,
            _ => Binding::Other,
        };
        match tree {
            UseTree::Path(p) => self.import(&p.tree, next(&p.ident), Some(&p.ident), lookup),
            UseTree::Group(g) => {
                for child in &g.items {
                    self.import(child, root, parent, lookup);
                }
            }
            UseTree::Name(n) => {
                let id = if n.ident == "self" {
                    parent.unwrap_or(&n.ident)
                } else {
                    &n.ident
                };
                self.bind(name(id), next(&n.ident));
            }
            UseTree::Rename(r) => self.bind(name(&r.rename), next(&r.ident)),
            UseTree::Glob(_) => self.opaque = true,
        }
    }
}

#[derive(Default)]
struct Calls {
    test: bool,
    test_macros: std::collections::BTreeSet<String>,
    scopes: Vec<Scope>,
    edits: Vec<(usize, usize, String)>,
    count: usize,
    tls: bool,
    unsupported: bool,
}

impl Calls {
    fn worker(&self, id: &str) -> bool {
        WORKERS.contains(&id)
    }

    fn resolve(&self, ident: &str) -> Binding {
        for scope in self.scopes.iter().rev() {
            if scope.opaque {
                return Binding::Other;
            }
            if let Some(binding) = scope.names.get(ident) {
                return *binding;
            }
        }
        if ident == "std" {
            Binding::Std
        } else {
            Binding::Other
        }
    }

    fn enter<'a>(&mut self, items: impl Iterator<Item = &'a Item>) {
        let mut scope = Scope::default();
        // All item names shadow the outer scope even before their declaration.
        let mut imports = Vec::new();
        let mut names = BTreeMap::new();
        for item in items {
            match item {
                Item::Use(u) => {
                    imports.push(u);
                    for id in forward::defined_names(item) {
                        names.insert(id, Binding::Other);
                    }
                }
                Item::ExternCrate(e) if e.ident == "std" => {
                    let id = e.rename.as_ref().map_or(&e.ident, |(_, alias)| alias);
                    scope.bind(name(id), Binding::Std);
                    self.unsupported |=
                        !e.attrs.is_empty() || !matches!(e.vis, syn::Visibility::Inherited);
                }
                Item::Macro(mac) => match &mac.ident {
                    Some(id) => scope.bind(name(id), Binding::Other),
                    None => scope.opaque = true,
                },
                _ => {
                    for id in forward::defined_names(item) {
                        scope.bind(id, Binding::Other);
                    }
                }
            }
        }
        if imports.is_empty() {
            self.scopes.push(scope);
            return;
        }
        names.extend(scope.names.clone());
        let mut opaque = scope.opaque;
        // Resolve forward and chained aliases to a fixed point. Bound the
        // work even for adversarially long chains or cycles.
        for _ in 0..32 {
            let mut next = scope.clone();
            for u in &imports {
                if !self.tls
                    && self.scopes.is_empty()
                    && matches!(u.attrs.as_slice(), [a] if forward::test_cfg(a)==Some(true))
                    && matches!(&u.tree,UseTree::Path(p) if p.ident=="std" && matches!(&*p.tree,UseTree::Name(t) if t.ident=="thread"))
                    && !names.contains_key("std")
                {
                    next.bind("thread".into(), Binding::TestThread);
                    continue;
                }
                let lookup = |id: &str| {
                    if !u.attrs.is_empty() {
                        return Binding::Other;
                    }
                    if u.leading_colon.is_some() {
                        return if id == "std" {
                            Binding::Std
                        } else {
                            Binding::Other
                        };
                    }
                    if matches!(id, "super" | "self" | "crate") {
                        return Binding::Relative;
                    }
                    names.get(id).copied().unwrap_or_else(|| {
                        let origin = self.resolve(id);
                        if origin == Binding::Other
                            && (opaque || self.scopes.iter().any(|outer| outer.opaque))
                        {
                            Binding::Relative
                        } else {
                            origin
                        }
                    })
                };
                next.import(&u.tree, Binding::Other, None, &lookup);
            }
            if next.names == names && next.opaque == opaque {
                self.scopes.push(next);
                return;
            }
            opaque = next.opaque;
            names = next.names;
        }
        self.unsupported = true;
        scope.opaque = true;
        self.scopes.push(scope);
    }

    fn generics(&mut self, params: &Generics, visit: impl FnOnce(&mut Self)) {
        let mut scope = Scope::default();
        for ty in params.type_params() {
            scope.bind(name(&ty.ident), Binding::Other);
        }
        self.scopes.push(scope);
        visit(self);
        self.scopes.pop();
    }

    fn thread_prefix(&self, path: &syn::Path) -> Option<usize> {
        let head = &path.segments[0].ident;
        let root = name(head);
        let std_thread = match (path.leading_colon.is_some(), path.segments.len()) {
            (true, 3) => root == "std" && name(&path.segments[1].ident) == "thread",
            (false, 3) => {
                self.resolve(&root) == Binding::Std && name(&path.segments[1].ident) == "thread"
            }
            (false, 2) => {
                self.resolve(&root) == Binding::Thread
                    || (self.test
                        && self.resolve(&root) == Binding::TestThread
                        && path.segments[1].ident == "join")
            }
            _ => false,
        };
        if !std_thread
            || path
                .segments
                .iter()
                .take(path.segments.len() - 1)
                .any(|s| !s.arguments.is_none())
        {
            return None;
        }
        Some(
            path.leading_colon
                .map_or(head.span(), |colon| colon.spans[0])
                .byte_range()
                .start,
        )
    }

    // Opaque scopes can hide a standard worker. Do not silently leave a
    // seemingly successful native spawn outside the TLS drain.
    fn possible_standard(&self, root: &str, binding: Binding) -> bool {
        for scope in self.scopes.iter().rev() {
            if let Some(found) = scope.names.get(root) {
                return *found == binding || *found == Binding::Relative;
            }
            if scope.opaque {
                return true;
            }
        }
        (root == "std" && binding == Binding::Std)
            || (root == "thread" && binding == Binding::Thread)
    }

    fn check_path(&mut self, path: &syn::Path) {
        if !self.tls || path.segments.len() < 2 {
            return;
        }
        let root = name(&path.segments[0].ident);
        if matches!(root.as_str(), "self" | "super" | "crate")
            || self.resolve(&root) == Binding::Relative
        {
            // A private module alias may be visible through any ancestor.
            // Generated worker paths already go through the checked adapter.
            if root != "crate" || path.segments[1].ident != "__rr_threads" {
                self.unsupported |= path.segments.iter().skip(1).any(|s| {
                    let id = name(&s.ident);
                    id == "Builder" || WORKERS.contains(&id.as_str())
                });
            }
            return;
        }
        let prefix = if path.segments.len() >= 3
            && path.segments[1].ident == "thread"
            && (self.possible_standard(&root, Binding::Std)
                || (path.leading_colon.is_some() && root == "std"))
        {
            2
        } else if self.possible_standard(&root, Binding::Thread) {
            1
        } else {
            return;
        };
        let member = name(&path.segments[prefix].ident);
        self.unsupported |= member == "Builder"
            || (WORKERS.contains(&member.as_str()) && self.thread_prefix(path).is_none());
    }

    fn import_paths(
        &mut self,
        tree: &UseTree,
        prefix: &mut Vec<syn::Ident>,
        item: &syn::ItemUse,
        imports: &mut Vec<String>,
    ) {
        match tree {
            UseTree::Group(group) => {
                for child in &group.items {
                    self.import_paths(child, prefix, item, imports);
                }
                return;
            }
            UseTree::Path(p) => {
                prefix.push(p.ident.clone());
                self.import_paths(&p.tree, prefix, item, imports);
                prefix.pop();
                return;
            }
            _ => {}
        }
        let absolute = item.leading_colon.is_some();
        let (standard, possible) = match &prefix[..] {
            [root, module] if name(module) == "thread" => {
                let id = name(root);
                if absolute {
                    (id == "std", id == "std")
                } else {
                    (
                        self.resolve(&id) == Binding::Std,
                        self.possible_standard(&id, Binding::Std),
                    )
                }
            }
            [root] if !absolute => {
                let id = name(root);
                (
                    self.resolve(&id) == Binding::Thread,
                    self.possible_standard(&id, Binding::Thread),
                )
            }
            _ => (false, false),
        };
        let leaf = match tree {
            UseTree::Name(n) => name(&n.ident),
            UseTree::Rename(r) => name(&r.ident),
            _ => "*".to_owned(),
        };
        if !item.attrs.is_empty() || !matches!(item.vis, syn::Visibility::Inherited) {
            // Exporting an entire module leaves its workers available under
            // arbitrary paths, even from other files. Leaf imports below
            // are safe to re-export because they point at the adapter.
            let module = |id: &str| {
                if absolute {
                    id == "std"
                } else {
                    self.possible_standard(id, Binding::Std)
                        || self.possible_standard(id, Binding::Thread)
                }
            };
            self.unsupported |= match &prefix[..] {
                [] => module(&leaf),
                [root] if matches!(leaf.as_str(), "self" | "thread" | "*") => module(&name(root)),
                [_, _] if leaf == "self" => possible,
                _ => false,
            };
        }
        if let Some(root) = prefix.first()
            && matches!(name(root).as_str(), "self" | "super" | "crate")
            && !(root == "crate" && prefix.get(1).is_some_and(|id| id == "__rr_threads"))
        {
            self.unsupported |= leaf == "Builder" || WORKERS.contains(&leaf.as_str());
        }
        let adapt = standard && item.attrs.is_empty() && self.worker(&leaf);
        self.unsupported |= possible
            && (matches!(leaf.as_str(), "Builder" | "*")
                || (!adapt && WORKERS.contains(&leaf.as_str())));
        let vis = &item.vis;
        if adapt {
            imports.push(format!(
                "{} use {MODULE}::{};",
                quote::quote!(#vis),
                quote::quote!(#tree)
            ));
            self.count += 1;
        } else {
            let leading = &item.leading_colon;
            let path = &prefix[..];
            imports.push(quote::quote!(#vis use #leading #(#path::)* {#tree};).to_string());
        }
    }
}

impl<'a> Visit<'a> for Calls {
    fn visit_macro(&mut self, mac: &'a syn::Macro) {
        fn contains_worker(tokens: proc_macro2::TokenStream) -> bool {
            tokens.into_iter().any(|token| match token {
                proc_macro2::TokenTree::Group(g) => contains_worker(g.stream()),
                proc_macro2::TokenTree::Ident(id) => {
                    matches!(
                        name(&id).as_str(),
                        "spawn" | "scope" | "Builder" | "spawn_scoped"
                    )
                }
                _ => false,
            })
        }
        self.unsupported |= self.tls && contains_worker(mac.tokens.clone());
    }

    fn visit_path(&mut self, path: &'a syn::Path) {
        self.check_path(path);
        visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'a syn::ItemUse) {
        let before = self.count;
        let mut imports = Vec::new();
        self.import_paths(&item.tree, &mut Vec::new(), item, &mut imports);
        if self.count > before {
            let span = item.span().byte_range();
            self.edits.push((span.start, span.end, imports.join(" ")));
        }
    }

    fn visit_expr_path(&mut self, expr: &'a syn::ExprPath) {
        let path = &expr.path;
        if expr.qself.is_none()
            && let Some(last) = path.segments.last()
            && self.worker(&name(&last.ident))
            && let Some(start) = self.thread_prefix(path)
        {
            let end = path.segments[path.segments.len() - 2]
                .ident
                .span()
                .byte_range()
                .end;
            if path.leading_colon.is_none() {
                // Keep aliases live, even under deny(unused_imports).
                self.edits.push((start, start, "({ let _ = ".into()));
                self.edits.push((end, end, format!("::current; {MODULE}")));
                let at = last.span().byte_range().end;
                self.edits.push((at, at, " })".into()));
            } else {
                self.edits.push((start, end, MODULE.into()));
            }
            self.count += 1;
        }
        visit::visit_expr_path(self, expr);
    }

    fn visit_type_path(&mut self, ty: &'a syn::TypePath) {
        let path = &ty.path;
        if let Some(last) = path.segments.last()
            && matches!(
                name(&last.ident).as_str(),
                "JoinHandle" | "Scope" | "ScopedJoinHandle"
            )
            && self.worker(&name(&last.ident))
            && ty.qself.is_none()
            && let Some(start) = self.thread_prefix(path)
        {
            let end = path.segments[path.segments.len() - 2]
                .ident
                .span()
                .byte_range()
                .end;
            self.edits.push((start, end, MODULE.into()));
            self.count += 1;
        }
        visit::visit_type_path(self, ty);
    }

    fn visit_item_mod(&mut self, module: &'a syn::ItemMod) {
        if module
            .attrs
            .iter()
            .any(|a| a.path().is_ident("macro_use") || a.path().is_ident("cfg_attr"))
        {
            self.test_macros.clear();
        }
        if let Some((_, items)) = &module.content {
            // Inline modules do not inherit their parent's imports.
            let outer = std::mem::take(&mut self.scopes);
            let macros = std::mem::take(&mut self.test_macros);
            self.enter(items.iter());
            visit::visit_item_mod(self, module);
            self.scopes = outer;
            self.test_macros = macros;
        }
    }

    fn visit_block(&mut self, block: &'a syn::Block) {
        self.enter(block.stmts.iter().filter_map(|s| match s {
            Stmt::Item(item) => Some(item),
            _ => None,
        }));
        // An unexpanded statement macro may introduce a local module or use.
        // Ordinary unshadowed prelude assertions and prints supply no items.
        for stmt in &block.stmts {
            if let Stmt::Macro(mac) = stmt {
                let id = mac.mac.path.get_ident().map(name);
                if self.test
                    && self.scopes.len() == 3
                    && !block.stmts.iter().any(|stmt| matches!(stmt, Stmt::Item(_)))
                    && id.as_ref().is_some_and(|id| self.test_macros.contains(id))
                    && expression_tokens(mac.mac.tokens.clone())
                {
                    continue;
                }
                if !id.as_deref().is_some_and(|id| {
                    matches!(
                        id,
                        "assert"
                            | "assert_eq"
                            | "assert_ne"
                            | "debug_assert"
                            | "debug_assert_eq"
                            | "debug_assert_ne"
                            | "println"
                            | "print"
                            | "eprintln"
                            | "eprint"
                            | "dbg"
                    ) && !self.scopes.iter().any(|s| s.names.contains_key(id))
                }) {
                    self.scopes.last_mut().unwrap().opaque = true;
                    break;
                }
            }
        }
        visit::visit_block(self, block);
        self.scopes.pop();
    }

    fn visit_item(&mut self, item: &'a Item) {
        if let Item::Macro(m) = item
            && !self.tls
            && self.scopes.len() == 1
            && let Some(id) = &m.ident
        {
            // Textual shadowing replaces an earlier declaration, even
            // when the later definition is itself conditional.
            self.test_macros.remove(&name(id));
            if m.mac.path.is_ident("macro_rules")
                && m.attrs
                    .iter()
                    .all(|a| forward::test_cfg(a) == Some(true) || a.path().is_ident("doc"))
                && expression_tokens(m.mac.tokens.clone())
            {
                self.test_macros.insert(name(id));
            }
        }
        let params = match item {
            Item::Fn(f) => &f.sig.generics,
            Item::Impl(i) => &i.generics,
            Item::Trait(t) => &t.generics,
            Item::Struct(t) => &t.generics,
            Item::Type(t) => &t.generics,
            Item::Enum(t) => &t.generics,
            Item::Union(t) => &t.generics,
            _ => return visit::visit_item(self, item),
        };
        let prior = self.test;
        self.test = !self.tls
            && self.scopes.len() == 1
            && matches!(item, Item::Fn(f) if f.attrs.iter().any(|a|*a==syn::parse_quote!(#[test]) || forward::test_cfg(a)==Some(true)));
        self.generics(params, |this| visit::visit_item(this, item));
        self.test = prior;
    }

    fn visit_impl_item_fn(&mut self, f: &'a syn::ImplItemFn) {
        self.generics(&f.sig.generics, |this| visit::visit_impl_item_fn(this, f));
    }

    fn visit_trait_item_fn(&mut self, f: &'a syn::TraitItemFn) {
        self.generics(&f.sig.generics, |this| visit::visit_trait_item_fn(this, f));
    }

    fn visit_expr_call(&mut self, call: &'a ExprCall) {
        // A block returning a generic scope function loses the expected
        // closure argument type. Keep the call inside the block, where
        // the original module import also remains in use.
        if let Expr::Path(expr) = &*call.func
            && expr.qself.is_none()
            && let Some(last) = expr.path.segments.last()
            && name(&last.ident) == "scope"
            && last.arguments.is_none()
            && let Some(start) = self.thread_prefix(&expr.path)
        {
            let at = call.paren_token.span.close().byte_range().end;
            self.edits.push((start, start, "({ let _ = ".into()));
            let span = last.ident.span().byte_range();
            self.edits
                .push((span.start, span.end, format!("current; {MODULE}::scope")));
            self.edits.push((at, at, " })".into()));
            self.count += 1;
            for arg in &call.args {
                self.visit_expr(arg);
            }
            return;
        }
        visit::visit_expr_call(self, call);
    }
}

// Neither the local expression macro nor its arguments may emit a
// declaration, an import or a nested expansion changing name resolution.
fn expression_tokens(tokens: proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree;
    tokens.into_iter().all(|t| match t {
        TokenTree::Group(g) => expression_tokens(g.stream()),
        TokenTree::Punct(p) => !matches!(p.as_char(), '!' | '#'),
        TokenTree::Ident(id) => !matches!(
            name(&id).as_str(),
            "std"
                | "thread"
                | "mod"
                | "extern"
                | "use"
                | "enum"
                | "struct"
                | "union"
                | "type"
                | "trait"
                | "impl"
                | "macro_rules"
                | "macro"
                | "fn"
                | "const"
                | "static"
                | "let"
        ),
        TokenTree::Literal(_) => true,
    })
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    adapt_workers(rust, false)
}

pub(super) fn adapt_with_tls(rust: &mut String) -> Result<usize> {
    adapt_workers(rust, true)
}

fn adapt_workers(rust: &mut String, tls: bool) -> Result<usize> {
    if !tls && !WORKERS.iter().any(|id| rust.contains(id)) {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    if file
        .attrs
        .iter()
        .any(|a| a.path().is_ident("no_implicit_prelude") || a.path().is_ident("no_std"))
    {
        if tls && (rust.contains("spawn") || rust.contains("scope")) {
            return Err(Diagnostic::new(
                "thread-local",
                "cannot establish TLS cleanup without the standard prelude",
            ));
        }
        return Ok(0);
    }
    let mut calls = Calls {
        tls,
        ..Calls::default()
    };
    calls.enter(file.items.iter());
    calls.visit_file(&file);
    if tls && calls.unsupported {
        return Err(Diagnostic::new(
            "thread-local",
            "cannot establish TLS cleanup for an ambiguous thread path, builder or worker inside a macro",
        ));
    }
    if calls.count == 0 {
        return Ok(0);
    }
    if calls.count > 1024 {
        return Err(Diagnostic::new(
            "thread-join",
            "too many thread adapters in one source file",
        ));
    }
    let mut output = String::new();
    let mut previous = 0;
    calls.edits.sort_by_key(|edit| edit.0);
    for (start, end, replacement) in calls.edits {
        output.push_str(rust.get(previous..start).ok_or_else(|| {
            Diagnostic::new("thread-join", "overlapping thread join adaptations")
        })?);
        output.push_str(&replacement);
        previous = end;
    }
    output.push_str(&rust[previous..]);
    *rust = output;
    Ok(calls.count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chained_thread_aliases_resolve_independently_of_declaration_order() {
        for original in [
            "use std::thread as t; use t as jobs; fn f(){jobs::spawn(work);}",
            "use jobs::{self as pool}; use platform::thread as jobs; use std as platform; fn f(){pool::spawn(work);}",
            "use runtime::thread as t; use ::std as runtime; fn f(){use t as jobs; jobs::spawn(work);}",
            "use std as runtime; use runtime as platform; fn f(){platform::thread::spawn(work);}",
            "extern crate std as runtime; fn f(){runtime::thread::spawn(work);}",
            "use std::thread as t; use t as jobs; pub use jobs::spawn as start;",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(adapt_with_tls(&mut rust).unwrap(), 1, "{original}");
            assert!(rust.contains("crate::__rr_threads::spawn"), "{rust}");
            assert_eq!(adapt_with_tls(&mut rust).unwrap(), 0, "{rust}");
            forward::parse(&rust).unwrap();
        }
        let mut rust =
            "use other as std; use std::thread as t; use t as jobs; fn f(){jobs::spawn(work);}"
                .to_owned();
        assert_eq!(adapt_with_tls(&mut rust).unwrap(), 0);
    }

    #[test]
    fn rejects_thread_module_escapes_and_relative_worker_paths_with_tls() {
        for original in [
            "mod api { pub use std::thread as jobs; } fn f(){api::jobs::spawn(work);}",
            "use std as runtime; pub(crate) use runtime::thread::{self as jobs};",
            "use std::thread as t; pub use t as jobs;",
            "pub use ::std as platform;",
            "pub use std::*;",
            "use std::thread as jobs; mod inner { fn f(){super::jobs::spawn(work);} }",
            "use std::thread as jobs; mod inner { use super::jobs as pool; fn f(){pool::scope(work);} }",
            "use std::thread as t; mod inner { use super::*; fn f(){t::spawn(work);} }",
            "use std::thread as t; mod inner { use super::*; use t as x; fn f(){x::spawn(work);} }",
            "use std::thread as t; mod inner { use super::t::spawn as start; fn f(){start(work);} }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(
                adapt_with_tls(&mut rust).unwrap_err().code,
                "thread-local",
                "{original}"
            );
            assert_eq!(rust, original);
        }
    }

    #[test]
    fn workers_leave_shadowed_paths_macros_and_non_threads_alone() {
        for original in [
            "use other::thread; fn f(){ thread::spawn(work); }",
            "use std::thread; fn f<thread>(){ thread::spawn_detached(work); }",
            "use std::thread; fn f(){ thread::spawn(work); type thread = Local; }",
            "use local as std; use std::thread::{spawn, JoinHandle};",
            "fn f(){ queue.spawn(work); }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(adapt_with_tls(&mut rust).unwrap(), 0, "{original}");
            assert_eq!(rust, original);
        }
        let sources = BTreeMap::from([(PathBuf::from("m.rt"), "mod __rr_threads {}".into())]);
        assert!(install(&mut String::new(), &sources, false, false).is_err());
    }

    #[test]
    fn refuses_unguarded_workers_when_tls_is_active() {
        for original in [
            "use std::thread; fn f(){ install!(); thread::spawn_endless(work); }",
            "use glob::*; fn f(){ std::thread::spawn(work); }",
            "fn f(){ trace!(std::thread::spawn(work)); }",
            "use std::{thread::{Builder as Maker}}; fn f(){ Maker::new().spawn(work); }",
            "use std::thread::*; fn f(){ spawn(work); }",
            "#[cfg(unix)] use std::thread as pool; fn f(){ pool::spawn(work); }",
            "fn f(){ ::std::thread::Builder::new().spawn(work); }",
            "#![no_std] fn f(){ ::std::thread::spawn(work); }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(
                adapt_with_tls(&mut rust).unwrap_err().code,
                "thread-local",
                "{original}"
            );
            assert_eq!(rust, original);
        }
    }

    #[test]
    fn worker_cleanup_and_drop_ownership() {
        let mut rust = r#"#![deny(unused_imports)]
use std::thread as pool;
use std::{thread::{self, spawn as start, JoinHandle as Ticket, current, scope as group}};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
mod __rr_tls {
    std::thread_local!(pub static IN_WORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    std::thread_local!(pub static DONE: std::cell::RefCell<Option<std::sync::mpsc::Sender<()>>> = const { std::cell::RefCell::new(None) });
    std::thread_local!(pub static WAIT: std::cell::RefCell<Option<std::sync::mpsc::Receiver<()>>> = const { std::cell::RefCell::new(None) });
    pub fn worker<T>(work: impl FnOnce() -> T) -> T {
        assert!(!IN_WORK.replace(true));
        let output = work();
        IN_WORK.set(false);
        if let Some(gate) = WAIT.take() { gate.recv_timeout(std::time::Duration::from_secs(5)).unwrap(); }
        if let Some(done) = DONE.take() { done.send(()).unwrap(); }
        output
    }
}
struct Report(Sender<bool>);
impl Drop for Report {
    fn drop(&mut self) { self.0.send(__rr_tls::IN_WORK.get()).unwrap(); }
}
fn main() {
    let wait = Duration::from_secs(5);
    let parent = current().id();
    let mut borrowed = 3;
    let (release,gate) = channel();
    let (done,cleanup) = channel();
    group(|s| {
        let h: pool::ScopedJoinHandle<'_,_> = s.spawn_with_stack(2 << 20, move || {
            __rr_tls::WAIT.set(Some(gate));
            __rr_tls::DONE.set(Some(done));
            7
        });
        assert_eq!(h.join(), 7);
        assert!(cleanup.try_recv().is_err());
        release.send(()).unwrap();
        s.spawn(|| borrowed += 1);
    });
    cleanup.try_recv().unwrap();
    assert_eq!(borrowed, 4);
    group(|s| {
        let (tx,rx) = channel();
        let h = s.spawn(move || Report(tx));
        let start = std::time::Instant::now();
        while !h.is_finished() {
            assert!(start.elapsed() < wait);
            std::thread::yield_now();
        }
        drop(h);
        assert!(!rx.recv_timeout(wait).unwrap());
    });
    pool::scope(|s| { s.spawn(|| { assert!(__rr_tls::IN_WORK.get()); }); });
    assert_eq!(thread::current().id(), parent);
    let (a,b) = pool::join(|| __rr_tls::IN_WORK.get(), || __rr_tls::IN_WORK.get());
    assert_eq!((a,b), (true,false));
    let h: Ticket<_> = start(|| current().id());
    assert_ne!(h.join(), parent);
    let remote: pool::JoinHandle<_> = pool::spawn_with_stack::<usize,_>(2 << 20, || 32);
    assert_eq!(remote.join(), 32);
    let panic = std::panic::catch_unwind(|| pool::spawn(|| std::panic::panic_any(19u32)).join());
    assert_eq!(panic.unwrap_err().downcast_ref::<u32>(), Some(&19));
    let (tx,rx) = channel();
    let (go,gate) = channel();
    let early = pool::spawn(move || { gate.recv_timeout(wait).unwrap(); Report(tx) });
    drop(early);
    go.send(()).unwrap();
    assert!(rx.recv_timeout(wait).unwrap());
    let (tx,rx) = channel();
    let (done,cleanup) = channel();
    let late = ::std::thread::spawn(move || { __rr_tls::DONE.set(Some(done)); Report(tx) });
    cleanup.recv_timeout(wait).unwrap();
    drop(late);
    assert!(!rx.recv_timeout(wait).unwrap());
    let (tx,rx) = channel();
    let a = tx.clone();
    let b = tx.clone();
    pool::spawn_detached(move || a.send(__rr_tls::IN_WORK.get()).unwrap());
    pool::spawn_endless(move || b.send(__rr_tls::IN_WORK.get()).unwrap());
    pool::spawn_detached_with_stack(0, move || tx.send(__rr_tls::IN_WORK.get()).unwrap());
    for _ in 0..3 { assert!(rx.recv_timeout(wait).unwrap()); }
}"#.to_owned();
        assert_eq!(adapt_with_tls(&mut rust).unwrap(), 14);
        assert_eq!(adapt_with_tls(&mut rust).unwrap(), 0);
        install(&mut rust, &BTreeMap::new(), true, false).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main.rs");
        let app = dir.path().join("app");
        std::fs::write(&main, rust).unwrap();
        let build = std::process::Command::new("rustc")
            .arg("--edition=2024")
            .arg(main)
            .arg("-o")
            .arg(&app)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let run = std::process::Command::new(app).output().unwrap();
        assert!(run.status.success(), "{run:?}");
    }

    #[test]
    fn resolves_module_imports_in_their_lexical_scope() {
        let mut rust = r#"use std::thread::{self as tasks};
fn f() {
    tasks::join(|| 1, || 2);
    { use other as tasks; tasks::join(a, b); }
    { use ::std as runtime; runtime::thread::join(|| 3, || 4); }
}
mod inner {
    fn g() { tasks::join(a, b); }
    fn h() { use std::thread; thread::join_with_stack(0, || 1, || 2); }
}"#
        .to_owned();
        assert_eq!(adapt(&mut rust).unwrap(), 3);
        assert!(rust.contains("{ use other as tasks; tasks::join(a, b); }"));
        assert!(rust.contains("fn g() { tasks::join(a, b); }"));
        assert_eq!(adapt(&mut rust).unwrap(), 0);
    }

    #[test]
    fn ambiguous_bindings_remain_byte_identical() {
        for original in [
            "use app::*; fn f(){ thread::join(a,b); std::thread::join(c,d); }",
            "use std::thread; fn f<thread>() { thread::join(a,b); }",
            "use std::thread; fn f() { thread::join(a,b); type thread = Local; }",
            "use std::thread; fn f() { install!(); thread::join(a,b); }",
            "use custom as std; fn f(){ std::thread::join(a,b); }",
            "use local::thread; fn f(){ thread::join_with_stack(0,a,b); }",
            "use std::thread; fn f(){ other::thread::join(a,b); handle.join(); }",
            "fn f(){ trace!(std::thread::join(a,b)); } // std::thread::join(a,b)",
            "fn f(){ let _ = \"std::thread::join(a,b)\"; }",
            "#[cfg(feature=\"fake\")] use std::thread; fn f(){ thread::join(a,b); }",
        ] {
            let mut rust = original.to_owned();
            assert_eq!(adapt(&mut rust).unwrap(), 0, "{original}");
            assert_eq!(rust, original);
        }
    }

    #[test]
    fn absolute_path_survives_local_std_and_preserves_surrounding_text() {
        let mut rust =
            "mod std {}\n// α\nfn f(){ ::std::thread /* kept */ ::join(|| 1, || 2); }\n".to_owned();
        assert_eq!(adapt(&mut rust).unwrap(), 1);
        assert!(rust.starts_with("mod std {}\n// α\nfn f(){ "));
        assert!(rust.contains("crate::__rr_threads /* kept */ ::join"));
        assert!(rust.ends_with("(|| 1, || 2); }\n"));
        forward::parse(&rust).unwrap();
    }
}
