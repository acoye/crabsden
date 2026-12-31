//! Rattle's fallible collection operations are not ordinary infallible
//! pushes. Reserve before mutation, and return the input on push failure.
//! No extension trait or method is introduced into the caller's scope.
mod fresh;
mod storage;
use crate::{Diagnostic, Result, forward};
pub(super) use fresh::guard;
use std::collections::BTreeMap;
use std::ops::Range;
use syn::{
    Expr, ExprMethodCall, FnArg, Item, ItemFn, Pat, Stmt, Type, UseTree, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

type Edit = (Range<usize>, String);
const MAX_EDITS: usize = 1024;

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new("collection", message)
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

// Treat unknown imports and item-generating macros conservatively. A
// locally imported extension trait can already supply try_push on Vec.
#[derive(Default)]
struct Scan {
    hidden_std: bool,
    opaque: bool,
    check_tree: bool,
    allocator: Option<Range<usize>>,
    aborts: Vec<Edit>,
}

impl Visit<'_> for Scan {
    fn visit_item(&mut self, item: &Item) {
        for id in forward::defined_names(item) {
            self.hidden_std |= id == "std";
            self.opaque |= storage::reserved(&id);
        }
        match item {
            Item::Fn(_) | Item::Const(_) | Item::Enum(_) | Item::Struct(_) => {}
            Item::Impl(i) if i.trait_.is_none() => {}
            Item::Use(u)
                if *u
                    == parse_quote!(
                        use std::io;
                    ) => {}
            Item::Use(u)
                if *u
                    == parse_quote!(
                        use std::alloc::out_of_memory;
                    ) =>
            {
                self.aborts.push((
                    u.span().byte_range(),
                    "use ::std::process::abort as out_of_memory;".into(),
                ));
            }
            Item::Use(u)
                if *u
                    == parse_quote!(
                        use std::alloc::AllocError;
                    ) =>
            {
                self.opaque |= self.allocator.replace(u.span().byte_range()).is_some();
            }
            Item::Use(u) if glob(&u.tree) => self.hidden_std = true,
            Item::Use(u)
                if u.leading_colon.is_none()
                    && u.attrs.is_empty()
                    && matches!(u.vis, syn::Visibility::Inherited)
                    && matches!(&u.tree, UseTree::Path(p) if p.ident == "crate") =>
            {
                self.check_tree = true;
            }
            Item::Macro(_) => self.hidden_std = true,
            _ => self.opaque = true,
        }
        visit::visit_item(self, item);
    }

    fn visit_block(&mut self, block: &syn::Block) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Item(_) => self.opaque = true,
                // In the guarded constructor path these statements are
                // opaque. We never rewrite their arguments.
                Stmt::Macro(m) if fresh::diagnostic(m) => self.opaque = true,
                Stmt::Macro(_) => self.hidden_std = true,
                _ => {}
            }
        }
        visit::visit_block(self, block);
    }

    fn visit_attribute(&mut self, attr: &syn::Attribute) {
        if [
            "no_implicit_prelude",
            "no_std",
            "macro_use",
            "macro_export",
            "cfg_attr",
        ]
        .iter()
        .any(|n| attr.path().is_ident(n))
        {
            self.hidden_std = true;
        }
    }

    fn visit_expr_macro(&mut self, mac: &syn::ExprMacro) {
        self.check_tree |= mac.mac.path.is_ident("vec");
        visit::visit_expr_macro(self, mac);
    }

    fn visit_type_param(&mut self, param: &syn::TypeParam) {
        self.hidden_std |= forward::name(&param.ident) == "std";
        visit::visit_type_param(self, param);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        self.opaque |= matches!(pat, Pat::Macro(_));
        visit::visit_pat(self, pat);
    }

    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if let Expr::Path(path) = &*call.func
            && call.args.is_empty()
            && (*path == parse_quote!(std::alloc::out_of_memory)
                || *path == parse_quote!(::std::alloc::out_of_memory))
        {
            // The source has no allocation layout. Preserve termination
            // without unwinding, not a particular platform signal.
            self.aborts
                .push((path.span().byte_range(), "::std::process::abort".into()));
        }
        visit::visit_expr_call(self, call);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bytes,
    Vector,
    Text,
}

fn kind(ty: &Type) -> Option<Kind> {
    if *ty == parse_quote!(Vec<u8>) {
        Some(Kind::Bytes)
    } else if let Type::Path(path) = ty
        && path.qself.is_none()
        && path.path.leading_colon.is_none()
        && path.path.segments.len() == 1
        && path.path.segments[0].ident == "Vec"
        && let syn::PathArguments::AngleBracketed(args) = &path.path.segments[0].arguments
        && args.args.len() == 1
        && matches!(args.args.first(), Some(syn::GenericArgument::Type(_)))
    {
        Some(Kind::Vector)
    } else if *ty == parse_quote!(String) {
        Some(Kind::Text)
    } else {
        None
    }
}

// A call-local function retains the argument evaluation context (including
// early returns), consumes each argument once, and checks the receiver type.
// Nothing from a source expression is placed inside the helper body.
fn operation(
    kind: Kind,
    method: &str,
    arity: usize,
) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match (kind, method, arity) {
        (Kind::Bytes | Kind::Vector, "try_push", 1) => Some((
            "<T>",
            "v: &mut ::std::vec::Vec<T>, x: T",
            "T",
            "if v.try_reserve(1).is_err() { return ::std::result::Result::Err(x); }
             v.push(x);",
        )),
        (Kind::Bytes | Kind::Vector, "try_insert", 2) => Some((
            "<T>",
            "v: &mut ::std::vec::Vec<T>, i: usize, x: T",
            "T",
            "if i > v.len() { ::std::process::abort(); }
             if v.try_reserve(1).is_err() { return ::std::result::Result::Err(x); }
             v.insert(i, x);",
        )),
        (Kind::Bytes | Kind::Vector, "try_extend_from_copies", 1) => Some((
            "<T: ::std::marker::Copy>",
            "v: &mut ::std::vec::Vec<T>, xs: &[T]",
            "AllocError",
            "v.try_reserve(xs.len()).map_err(|_| AllocError)?;
             for &x in xs { v.push(x); }",
        )),
        (Kind::Bytes | Kind::Vector, "try_extend_from_slice", 1) => Some((
            "<T: ::std::clone::Clone>",
            "v: &mut ::std::vec::Vec<T>, xs: &[T]",
            "AllocError",
            "v.try_reserve(xs.len()).map_err(|_| AllocError)?;
             for x in xs { v.push(<T as ::std::clone::Clone>::clone(x)); }",
        )),
        // Rattle can use a type-specific bulk fill and explicit drop
        // ordering. Restrict resize to bytes, where neither is observable.
        (Kind::Bytes, "try_resize", 2) => Some((
            "",
            "v: &mut ::std::vec::Vec<u8>, len: usize, x: u8",
            "AllocError",
            "if len <= v.len() { v.truncate(len); } else {
                v.try_reserve(len - v.len()).map_err(|_| AllocError)?;
                while v.len() < len { v.push(x); }
             }",
        )),
        (Kind::Text, "try_push", 1) => Some((
            "",
            "v: &mut ::std::string::String, x: char",
            "AllocError",
            "v.try_reserve(x.len_utf8()).map_err(|_| AllocError)?; v.push(x);",
        )),
        (Kind::Text, "try_push_str", 1) => Some((
            "",
            "v: &mut ::std::string::String, s: &str",
            "AllocError",
            "v.try_reserve(s.len()).map_err(|_| AllocError)?; v.push_str(s);",
        )),
        _ => None,
    }
}

// Count bindings before editing. A second binding, even in a different
// branch, can make a name unreliable as evidence for an inferred type.
#[derive(Default)]
struct Bindings(BTreeMap<String, usize>);

impl Visit<'_> for Bindings {
    fn visit_pat_ident(&mut self, pat: &syn::PatIdent) {
        *self.0.entry(forward::name(&pat.ident)).or_default() += 1;
        visit::visit_pat_ident(self, pat);
    }
}

#[derive(Default)]
struct Calls {
    receivers: BTreeMap<String, (Kind, bool, usize)>,
    edits: Vec<Edit>,
    allocator: bool,
}

impl Calls {
    fn collect(f: &ItemFn, allocator: bool) -> Vec<Edit> {
        if !f.sig.generics.params.is_empty() {
            return vec![];
        }
        let mut calls = Self {
            allocator,
            ..Self::default()
        };
        for arg in &f.sig.inputs {
            if let FnArg::Typed(arg) = arg
                && let Pat::Ident(id) = &*arg.pat
                && id.by_ref.is_none()
                && id.subpat.is_none()
            {
                let (ty, borrowed) = match &*arg.ty {
                    Type::Reference(r) if r.mutability.is_some() => (&*r.elem, true),
                    ty => (ty, false),
                };
                if let Some(k) = kind(ty) {
                    calls
                        .receivers
                        .insert(forward::name(&id.ident), (k, borrowed, 0));
                }
            }
        }
        for stmt in &f.block.stmts {
            let Stmt::Local(local) = stmt else { continue };
            let (pattern, ty) = match &local.pat {
                Pat::Type(t) => (&*t.pat, Some(&*t.ty)),
                pat => (pat, None),
            };
            let Pat::Ident(id) = pattern else { continue };
            if id.by_ref.is_some() || id.subpat.is_some() || !local.attrs.is_empty() {
                continue;
            }
            let k = if let Some(ty) = ty {
                kind(ty)
            } else if let Some(init) = &local.init
                && storage::vector(&init.expr)
            {
                Some(Kind::Vector)
            } else if let Some(init) = &local.init
                && *init.expr == parse_quote!(String::new())
            {
                Some(Kind::Text)
            } else if let Some(init) = &local.init
                && *init.expr == parse_quote!(Vec::<u8>::new())
            {
                Some(Kind::Bytes)
            } else if let Some(init) = &local.init
                && *init.expr == parse_quote!(Vec::new())
            {
                let ident = &id.ident;
                if f.sig.output == parse_quote!(-> Result<Vec<u8>, AllocError>)
                    && let Some(Stmt::Expr(last, None)) = f.block.stmts.last()
                    && *last == parse_quote!(Ok(#ident))
                {
                    Some(Kind::Bytes)
                } else {
                    Some(Kind::Vector)
                }
            } else {
                None
            };
            if let Some(k) = k {
                calls.receivers.insert(
                    forward::name(&id.ident),
                    (k, false, local.semi_token.span.byte_range().end),
                );
            }
        }
        let mut bindings = Bindings::default();
        bindings.visit_item_fn(f);
        if bindings.0.contains_key("Ok") {
            return vec![];
        }
        calls
            .receivers
            .retain(|name, _| bindings.0.get(name) == Some(&1));
        calls.visit_block(&f.block);
        calls.edits
    }
}

impl Visit<'_> for Calls {
    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if self.edits.len() > MAX_EDITS {
            return;
        }
        if let Some(edit) = storage::allocate(call, false) {
            self.edits.push(edit);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, method: &ExprMethodCall) {
        visit::visit_expr_method_call(self, method);
        if self.edits.len() > MAX_EDITS {
            return;
        }
        let Expr::Path(path) = &*method.receiver else {
            return;
        };
        let Some(id) = path.path.get_ident() else {
            return;
        };
        let name = forward::name(id);
        let Some(&(kind, borrowed, declared)) = self.receivers.get(&name) else {
            return;
        };
        let start = id.span().byte_range().start;
        if start < declared
            || method.turbofish.is_some()
            || !path.attrs.is_empty()
            || path.qself.is_some()
        {
            return;
        }
        let method_name = forward::name(&method.method);
        let arity = method.args.len();
        let range = start..method.paren_token.span.open().byte_range().end;
        if kind != Kind::Text {
            match (method_name.as_str(), arity) {
                ("extend_zeroed", 1) => {
                    self.edits.push((range, storage::extend(id, borrowed)));
                    return;
                }
                ("destroy_empty", 0) if !borrowed => {
                    self.edits.push((range, storage::destroy(id)));
                    return;
                }
                _ => {}
            }
        }
        let Some((params, args, err, body)) = operation(kind, &method_name, arity) else {
            return;
        };
        if err == "AllocError" && !self.allocator {
            return;
        }
        let deref = if borrowed { "*" } else { "" };
        let helper = format!(
            "({{ fn __rr_grow{params}({args}) -> ::std::result::Result<(), {err}> {{
                {body} ::std::result::Result::Ok(())
            }} __rr_grow }})(&mut {deref}{id}, "
        );
        self.edits.push((range, helper));
    }
}

pub(super) fn adapt(
    rust: &mut String,
    sources: &BTreeMap<std::path::PathBuf, String>,
) -> Result<usize> {
    if !["try_", "out_of_memory", "zeroed", "destroy_empty"]
        .iter()
        .any(|s| rust.contains(s))
    {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    let mut scan = Scan::default();
    scan.visit_file(&file);
    if scan.hidden_std {
        return Ok(0);
    }
    let mut edits = scan.aborts;
    if rust.contains("extend_zeroed") || (scan.opaque && rust.contains("zeroed")) {
        edits.extend(fresh::collect(&file, sources, scan.opaque));
    }
    if !scan.opaque
        && (!scan.check_tree || storage::closed(sources))
        // A synthesized AllocError must never become part of a public
        // interface, including fields, constants or associated functions.
        && (scan.allocator.is_none() || file.items.iter().all(|i| match i {
            Item::Use(_) => true,
            Item::Fn(f) => matches!(f.vis, syn::Visibility::Inherited),
            _ => false,
        }))
    {
        let start = edits.len();
        for item in &file.items {
            if edits.len() > MAX_EDITS {
                break;
            }
            if let Item::Fn(f) = item {
                edits.extend(Calls::collect(f, scan.allocator.is_some()));
            }
        }
        if edits.len() > start
            && let Some(range) = scan.allocator
        {
            edits.push((
                range,
                "#[derive(Clone, Copy, PartialEq, Eq, Debug)] struct AllocError;".into(),
            ));
        }
    }
    if edits.len() > MAX_EDITS {
        return Err(invalid(
            "too many collection adaptations in one source file",
        ));
    }
    edits.sort_unstable_by_key(|e| e.0.start);
    let mut output = String::new();
    let mut pos = 0;
    for (range, replacement) in &edits {
        output.push_str(
            rust.get(pos..range.start)
                .ok_or_else(|| invalid("overlapping collection adaptations"))?,
        );
        output.push_str(replacement);
        pos = range.end;
    }
    output.push_str(&rust[pos..]);
    *rust = output;
    Ok(edits.len())
}
