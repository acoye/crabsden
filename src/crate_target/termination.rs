//! Rattle's user abort stops the process immediately. Rust panic, exit,
//! allocation failure and message-reporting panics are distinct operations.
use crate::{Diagnostic, Result, forward::name};
mod tree;
use proc_macro2::{TokenStream, TokenTree};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use syn::{
    Expr, Ident, Item, Pat, Stmt, Token, UseTree, braced, parenthesized,
    parse::{Parse, ParseStream},
    parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};
pub(super) use tree::adapt_tree;

const ABORT: &str = "::std::process::abort";
const SUPPORT: &str = include_str!("termination/report.rs");
pub(super) const SIGILL_OBLIGATION: &str = "Diagnostic aborts attempt one stderr write of up to 1024 bytes, then unblock and raise SIGILL on the calling thread. Require the default SIGILL disposition, no pending signal or interfering handler, and permission to deliver signals. If delivery fails or returns, the runtime aborts and may deliver SIGABRT. The signal is software-generated and carries no hardware fault address. Review stream locking and short or failed writes. Postconditions do not guarantee a normal return.";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum DiagnosticAbort {
    Reject,
    Portable,
    Sigill,
}

impl DiagnosticAbort {
    pub(super) fn support(self) -> String {
        match self {
            Self::Portable => SUPPORT.into(),
            Self::Sigill => SUPPORT.replace(ABORT, "::crabsden_unix::raise_sigill"),
            Self::Reject => unreachable!("rejected before emitting diagnostic support"),
        }
    }
}
type Edit = (Range<usize>, String);

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new("termination", message)
}

// Parse one expression-guard rule, never an arbitrary macro invocation or a
// string containing code. Keep the matcher, repetition and call sites intact.
struct Guard(syn::ExprPath);

impl Parse for Guard {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let matcher;
        parenthesized!(matcher in input);
        matcher.parse::<Token![$]>()?;
        let test: Ident = matcher.parse()?;
        matcher.parse::<Token![:]>()?;
        let fragment: Ident = matcher.parse()?;
        if fragment != "expr" || !matcher.is_empty() {
            return Err(matcher.error("expected a single expression"));
        }
        input.parse::<Token![=>]>()?;
        let body;
        braced!(body in input);
        body.parse::<Token![if]>()?;
        body.parse::<Token![!]>()?;
        body.parse::<Token![$]>()?;
        if body.parse::<Ident>()? != test {
            return Err(body.error("expected the bound expression"));
        }
        let failure;
        braced!(failure in body);
        let path: syn::ExprPath = failure.parse()?;
        let args;
        parenthesized!(args in failure);
        failure.parse::<Option<Token![;]>>()?;
        input.parse::<Option<Token![;]>>()?;
        if path != parse_quote!(core::process::abort)
            || !args.is_empty()
            || !failure.is_empty()
            || !body.is_empty()
            || !input.is_empty()
        {
            return Err(input.error("expected only a core process abort"));
        }
        Ok(Self(path))
    }
}

// A call-site binding can affect a path emitted by macro_rules. Admit only
// local companions with no imports, reserved paths or nested expansions.
// Inspect both definitions and arguments, including grouped token trees.
fn transparent(tokens: TokenStream) -> bool {
    tokens.into_iter().all(|token| match token {
        TokenTree::Group(g) => transparent(g.stream()),
        TokenTree::Ident(id) => !matches!(
            name(&id).as_str(),
            "core"
                | "std"
                | "process"
                | "abort"
                | "use"
                | "extern"
                | "mod"
                | "macro_rules"
                | "macro"
                | "concat"
                | "include"
        ),
        TokenTree::Punct(p) => !matches!(p.as_char(), '#' | '!'),
        TokenTree::Literal(_) => true,
    })
}

#[derive(Default)]
struct Scope {
    hidden: BTreeSet<String>,
    modules: BTreeMap<String, Range<usize>>,
    roots: BTreeMap<String, usize>,
    module_calls: BTreeMap<String, usize>,
    imports: Vec<Edit>,
    calls: Vec<(Vec<String>, Edit)>,
    reports: Vec<Edit>,
    opaque: bool,
    definitions: BTreeSet<String>,
    invocations: BTreeSet<String>,
    guards: Vec<(String, Edit)>,
}

fn diagnostic_call(call: &syn::ExprCall) -> Option<(&syn::ExprPath, &Ident)> {
    let Expr::Path(p) = &*call.func else {
        return None;
    };
    if p.qself.is_some()
        || !p.attrs.is_empty()
        || !call.attrs.is_empty()
        || p.path.segments.len() != 3
        || p.path.segments.iter().any(|s| !s.arguments.is_none())
        || p.path.segments[0].ident != "core"
        || p.path.segments[1].ident != "panicking"
    {
        return None;
    }
    let function = &p.path.segments[2].ident;
    ((function == "abort" && call.args.len() == 1)
        || (function == "abort_at" && call.args.len() == 2))
        .then_some((p, function))
}

impl Visit<'_> for Scope {
    fn visit_item(&mut self, item: &Item) {
        if let Item::Use(u) = item
            && u.attrs.is_empty()
            && matches!(u.vis, syn::Visibility::Inherited)
            && let UseTree::Path(root) = &u.tree
            && root.ident == "core"
        {
            let alias = match &*root.tree {
                UseTree::Name(p) if p.ident == "process" => Some(name(&p.ident)),
                UseTree::Rename(p) if p.ident == "process" => Some(name(&p.rename)),
                UseTree::Path(p)
                    if p.ident == "process"
                        && (matches!(&*p.tree, UseTree::Name(i) if i.ident == "abort")
                            || matches!(&*p.tree, UseTree::Rename(i) if i.ident == "abort")) =>
                {
                    self.imports
                        .push((root.ident.span().byte_range(), "std".into()));
                    None
                }
                _ => None,
            };
            if let Some(alias) = alias
                && !matches!(alias.as_str(), "core" | "std" | "abort")
                && self
                    .modules
                    .insert(alias, root.ident.span().byte_range())
                    .is_none()
            {
                return;
            }
        }
        self.hidden.extend(crate::forward::defined_names(item));
        self.opaque |= matches!(item, Item::Mod(_) | Item::ForeignMod(_) | Item::Verbatim(_));
        visit::visit_item(self, item);
    }

    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.opaque |= [
            "macro_export",
            "macro_use",
            "cfg_attr",
            "no_std",
            "no_implicit_prelude",
        ]
        .iter()
        .any(|id| a.path().is_ident(id));
    }

    fn visit_use_glob(&mut self, _: &syn::UseGlob) {
        self.opaque = true;
    }

    fn visit_use_tree(&mut self, tree: &UseTree) {
        let id = match tree {
            UseTree::Path(p) => Some(&p.ident),
            UseTree::Name(p) => Some(&p.ident),
            UseTree::Rename(p) => Some(&p.ident),
            _ => None,
        };
        if let Some(id) = id {
            *self.roots.entry(name(id)).or_default() += 1;
        }
        visit::visit_use_tree(self, tree);
    }

    fn visit_path(&mut self, path: &syn::Path) {
        if path.leading_colon.is_none()
            && let Some(first) = path.segments.first()
        {
            *self.roots.entry(name(&first.ident)).or_default() += 1;
        }
        visit::visit_path(self, path);
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        self.opaque |= matches!(stmt, Stmt::Item(_));
        visit::visit_stmt(self, stmt);
    }

    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        self.hidden.insert(name(&p.ident));
        visit::visit_pat_ident(self, p);
    }

    fn visit_generic_param(&mut self, param: &syn::GenericParam) {
        match param {
            syn::GenericParam::Type(p) => {
                self.hidden.insert(name(&p.ident));
            }
            syn::GenericParam::Const(p) => {
                self.hidden.insert(name(&p.ident));
            }
            _ => {}
        }
        visit::visit_generic_param(self, param);
    }

    fn visit_item_macro(&mut self, m: &syn::ItemMacro) {
        let Some(id) = &m.ident else {
            return visit::visit_item_macro(self, m);
        };
        let ident = name(id);
        if !m.mac.path.is_ident("macro_rules")
            || !m.attrs.iter().all(|a| a.path().is_ident("doc"))
            || !self.definitions.insert(ident.clone())
        {
            self.opaque = true;
        } else if let Ok(Guard(path)) = syn::parse2(m.mac.tokens.clone()) {
            self.guards
                .push((ident, (path.span().byte_range(), ABORT.into())));
        } else if !transparent(m.mac.tokens.clone()) {
            self.opaque = true;
        }
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        if let Some(id) = mac.path.get_ident()
            && transparent(mac.tokens.clone())
        {
            self.invocations.insert(name(id));
        } else {
            self.opaque = true;
        }
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        // A native root has no implicit caller location. Replace just the
        // callee so argument typing, effect order and nested calls survive.
        if let Some((p, function)) = diagnostic_call(call) {
            self.reports.push((
                p.span().byte_range(),
                format!("crate::__rr_panic::{function}"),
            ));
        }
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && p.attrs.is_empty()
            && call.args.is_empty()
            && p.path.segments.last().is_some_and(|s| s.ident == "abort")
            && p.path.segments.iter().all(|s| s.arguments.is_none())
            && (p.path.leading_colon.is_none() || p.path.segments.len() == 3)
        {
            if p.path.segments.len() == 2 {
                *self
                    .module_calls
                    .entry(name(&p.path.segments[0].ident))
                    .or_default() += 1;
            } else {
                self.calls.push((
                    p.path.segments.iter().map(|s| name(&s.ident)).collect(),
                    (p.span().byte_range(), ABORT.into()),
                ));
            }
        }
        visit::visit_expr_call(self, call);
    }
}

// Empty destruction is a consuming operation with a precondition. Limit it
// to fresh standard containers in functions that cannot import an extension
// trait or hide the original local binding.
fn containers(file: &syn::File, edits: &mut Vec<Edit>) {
    let mut imports = BTreeSet::new();
    for item in &file.items {
        match item {
            Item::Struct(_) | Item::Enum(_) | Item::Fn(_) | Item::Const(_) => {}
            Item::Use(u) if u.attrs.is_empty() => {
                let UseTree::Path(root) = &u.tree else { return };
                let UseTree::Path(p) = &*root.tree else {
                    return;
                };
                if root.ident != "std" || p.ident != "collections" {
                    return;
                }
                let mut leaf = |tree: &UseTree| {
                    let UseTree::Name(n) = tree else { return false };
                    matches!(name(&n.ident).as_str(), "HashMap" | "LinkedList")
                        && imports.insert(name(&n.ident))
                };
                match &*p.tree {
                    UseTree::Group(g) if g.items.iter().all(&mut leaf) => {}
                    other if leaf(other) => {}
                    _ => return,
                }
            }
            _ => return,
        }
    }
    for item in &file.items {
        let Item::Fn(f) = item else { continue };
        if !f.sig.generics.params.is_empty() {
            continue;
        }
        let mut bindings = Bindings::default();
        bindings.visit_item_fn(f);
        let mut locals = BTreeMap::new();
        for stmt in &f.block.stmts {
            if let Stmt::Local(l) = stmt
                && let Pat::Ident(p) = &l.pat
                && p.subpat.is_none()
                && p.by_ref.is_none()
                && l.attrs.is_empty()
                && bindings.0.get(&name(&p.ident)) == Some(&1)
                && let Some(init) = &l.init
            {
                let kind = if *init.expr == parse_quote!(HashMap::new()) {
                    "HashMap"
                } else if *init.expr == parse_quote!(LinkedList::new()) {
                    "LinkedList"
                } else {
                    continue;
                };
                if imports.contains(kind) {
                    locals.insert(name(&p.ident), kind);
                }
            } else if let Stmt::Expr(Expr::MethodCall(m), Some(_)) = stmt
                && m.attrs.is_empty()
                && m.method == "destroy_empty"
                && m.args.is_empty()
                && m.turbofish.is_none()
                && let Expr::Path(path) = &*m.receiver
                && path.attrs.is_empty()
                && path.qself.is_none()
                && let Some(id) = path.path.get_ident()
                && let Some(kind) = locals.get(&name(id))
            {
                edits.push((m.span().byte_range(), format!(
                    "{{ if !::std::collections::{kind}::is_empty(&{id}) {{ ::std::process::abort(); }}
                       ::std::mem::drop({id}) }}"
                )));
            }
        }
    }
}

#[derive(Default)]
struct Bindings(BTreeMap<String, usize>);
impl Visit<'_> for Bindings {
    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        *self.0.entry(name(&p.ident)).or_default() += 1;
        visit::visit_pat_ident(self, p);
    }
}

// A closed set of free functions cannot install handlers through external
// calls, hooks, aliases or foreign libraries. Reject even unused imports.
// Check the remaining identifiers and calls before adding runtime helpers.
#[derive(Default)]
struct Closed {
    external: bool,
    functions: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for Closed {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.external |= !attr.path().is_ident("doc");
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.external |= path.get_ident().is_none();
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if diagnostic_call(call).is_some() {
            for arg in &call.args {
                self.visit_expr(arg);
            }
            return;
        }
        self.external |= !matches!(&*call.func, Expr::Path(p)
            if p.qself.is_none() && p.path.get_ident().is_some_and(|id| self.functions.contains(&name(id))));
        visit::visit_expr_call(self, call);
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.external |= self.functions.contains(&name(&pat.ident));
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr_method_call(&mut self, _: &'ast syn::ExprMethodCall) {
        self.external = true;
    }
}

fn closed_binary(file: &syn::File) -> bool {
    let mut guard = Closed::default();
    for item in &file.items {
        let Item::Fn(f) = item else { return false };
        guard.functions.insert(name(&f.sig.ident));
    }
    guard.visit_file(file);
    !guard.external
}

pub(super) fn adapt(rust: &mut String, mode: DiagnosticAbort) -> Result<(usize, usize)> {
    if !rust.contains("abort") && !rust.contains("destroy_empty") {
        return Ok((0, 0));
    }
    let file = crate::forward::parse(rust)?;
    let mut scope = Scope::default();
    scope.visit_file(&file);
    if scope.opaque || scope.hidden.contains("std") {
        return Ok((0, 0));
    }
    let mut edits = Vec::new();
    let mut reports = 0;
    if scope.definitions.is_empty() && scope.invocations.is_empty() {
        let core = !scope.hidden.contains("core");
        if core {
            if !scope.reports.is_empty() {
                if mode == DiagnosticAbort::Reject
                    || (mode == DiagnosticAbort::Sigill && !closed_binary(&file))
                {
                    return Err(invalid(
                        "SIGILL delivery requires a standalone native Linux or macOS binary with only free functions and no external calls or signal hooks. Use --portable-abort only for a standalone native root that permits a different signal",
                    ));
                }
                if rust.contains("__rr_panic") {
                    return Err(invalid("reserved diagnostic abort module name"));
                }
                reports = scope.reports.len();
                edits.extend(scope.reports);
            }
            edits.extend(scope.imports);
            // Even importing core::process is unstable on Rust. Changing
            // its origin is safe only if all uses are calls to abort().
            for (alias, range) in scope.modules {
                if !scope.hidden.contains(&alias)
                    && scope.module_calls.contains_key(&alias)
                    && scope.roots.get(&alias) == scope.module_calls.get(&alias)
                {
                    edits.push((range, "std".into()));
                }
            }
        }
        for (path, edit) in scope.calls {
            let builtin = match path.as_slice() {
                [_] => !scope.hidden.contains("abort"),
                [root, module, _] => core && root == "core" && module == "process",
                _ => false,
            };
            if builtin {
                edits.push(edit);
            }
        }
        if rust.contains("destroy_empty") {
            containers(&file, &mut edits);
        }
    } else if !scope.hidden.contains("core")
        && scope.invocations.is_subset(&scope.definitions)
        && file
            .items
            .iter()
            .all(|i| matches!(i, Item::Macro(_) | Item::Fn(_) | Item::Const(_)))
    {
        for (ident, edit) in scope.guards {
            if scope.invocations.contains(&ident) {
                edits.push(edit);
            }
        }
    }
    if edits.len() > 1024 {
        return Err(invalid("too many termination adaptations"));
    }
    if edits.is_empty() {
        return Ok((0, 0));
    }
    edits.sort_unstable_by_key(|e| e.0.start);
    let mut output = String::new();
    let mut pos = 0;
    for (range, replacement) in &edits {
        output.push_str(
            rust.get(pos..range.start)
                .ok_or_else(|| invalid("overlapping termination adaptations"))?,
        );
        output.push_str(replacement);
        pos = range.end;
    }
    output.push_str(&rust[pos..]);
    *rust = output;
    Ok((edits.len() - reports, reports))
}
