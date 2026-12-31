//! A closed native binary can use a pinned per-thread allocator exclusively
//! through byte boxes. Keep the original program for proof and TLS checks.
//! Replace allocator selection only after the normal projection succeeds.
use super::super::{Loaded, MemoryEdit, project_loaded};
use crate::{Diagnostic, Result, checks, forward::name, package::Package, reverse};
use std::{collections::BTreeSet, path::Path};
use syn::{
    Expr, Ident, Item, Pat, Type, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

#[cfg(test)]
mod tests;
pub(super) mod tracked;

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "byte-allocator",
        "expected a closed native binary using the pinned per-thread allocator only through unobservable byte boxes",
    )
}

fn available(id: &Ident) -> bool {
    !matches!(
        name(id).as_str(),
        "Box"
            | "PerThread"
            | "Global"
            | "Drop"
            | "drop"
            | "Option"
            | "Some"
            | "None"
            | "std"
            | "alloc"
            | "bump"
            | "thread"
            | "thread_local"
            | "access"
            | "u8"
    )
}

struct Client<'a> {
    heap: &'a Ident,
    calls: BTreeSet<String>,
    key: Option<Ident>,
    bytes: BTreeSet<String>,
    tail: Option<usize>,
    join: bool,
    destructor: bool,
    boxed: bool,
    valid: bool,
}

impl Client<'_> {
    fn binding(&self, id: &Ident) -> bool {
        available(id)
            && name(id) != name(self.heap)
            && self.key.as_ref().is_none_or(|key| name(key) != name(id))
    }

    // A specialized constructor must not silently change the type of an
    // otherwise unconstrained integer expression or its arithmetic.
    fn byte(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Path(p) => p
                .path
                .get_ident()
                .is_some_and(|id| self.bytes.contains(&name(id))),
            Expr::Lit(l) => matches!(&l.lit, syn::Lit::Int(i) if i.suffix() == "u8"
                || (i.suffix().is_empty() && self.tail == Some(i.span().byte_range().start))),
            _ => self.destructor && *expr == parse_quote!(*self.0),
        }
    }
}

// Positive grammar. No address-taking, casts, allocation introspection,
// generic dispatch, external calls, callbacks supplied by other crates,
// unexamined macros, or nested items.
impl Visit<'_> for Client<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        self.valid &= match expr {
            Expr::Call(call) => {
                let Expr::Path(p) = &*call.func else {
                    self.valid = false;
                    return;
                };
                let allowed = if *p == parse_quote!(Box::new) {
                    self.boxed = true;
                    call.args.len() == 1 && self.byte(&call.args[0])
                } else if *p == parse_quote!(thread::join) {
                    self.join
                        && !self.destructor
                        && call.args.len() == 2
                        && call.args.iter().all(|arg| matches!(arg, Expr::Closure(_)))
                } else {
                    p.attrs.is_empty()
                        && p.qself.is_none()
                        && p.path.get_ident().is_some_and(|id| {
                            id == "drop" || (!self.destructor && self.calls.contains(&name(id)))
                        })
                };
                self.valid &= call.attrs.is_empty() && allowed;
                for arg in &call.args {
                    self.visit_expr(arg);
                }
                return;
            }
            Expr::MethodCall(m) => {
                self.valid &= m.attrs.is_empty()
                    && !self.destructor
                    && m.turbofish.is_none()
                    && m.method == "replace"
                    && m.args.len() == 1
                    && self
                        .key
                        .as_ref()
                        .is_some_and(|id| *m.receiver == parse_quote!(#id));
                for arg in &m.args {
                    self.visit_expr(arg);
                }
                return;
            }
            Expr::Path(p) => {
                p.qself.is_none() && p.path.get_ident().is_some_and(|id| self.binding(id))
            }
            Expr::Unary(u) => matches!(u.op, syn::UnOp::Deref(_)),
            Expr::Lit(l) => matches!(&l.lit, syn::Lit::Int(i) if matches!(i.suffix(), "" | "u8")),
            Expr::Field(f) => matches!(f.member, syn::Member::Unnamed(_)),
            Expr::Closure(c) => {
                c.inputs.is_empty() && c.asyncness.is_none() && c.lifetimes.is_none()
            }
            Expr::Binary(_) | Expr::Block(_) | Expr::Paren(_) | Expr::Tuple(_) => true,
            _ => false,
        };
        visit::visit_expr(self, expr);
    }

    fn visit_type(&mut self, ty: &Type) {
        self.valid &= *ty == parse_quote!(u8) || *ty == parse_quote!(Box<u8>);
    }

    fn visit_fn_arg(&mut self, arg: &syn::FnArg) {
        visit::visit_fn_arg(self, arg);
        if let syn::FnArg::Typed(a) = arg
            && *a.ty == parse_quote!(u8)
            && let Pat::Ident(p) = &*a.pat
            && p.by_ref.is_none()
        {
            self.bytes.insert(name(&p.ident));
        }
    }

    fn visit_pat(&mut self, pat: &Pat) {
        self.valid &= match pat {
            Pat::Ident(p) => {
                // A rebinding invalidates even a proven byte parameter.
                self.bytes.remove(&name(&p.ident));
                self.binding(&p.ident)
                    && !self.calls.contains(&name(&p.ident))
                    && p.subpat.is_none()
            }
            Pat::Tuple(_) | Pat::Wild(_) => true,
            _ => false,
        };
        visit::visit_pat(self, pat);
    }

    fn visit_item(&mut self, _: &Item) {
        self.valid = false;
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.valid = false;
    }

    fn visit_attribute(&mut self, _: &syn::Attribute) {
        self.valid = false;
    }
}

fn plan(source: &str, system: &BTreeSet<String>) -> Option<Vec<Item>> {
    let shadow = reverse::preview(source).ok()?;
    let file = syn::parse_file(&shadow).ok()?;
    if source.contains("__rr_")
        || file.shebang.is_some()
        || file
            .attrs
            .iter()
            .any(|a| !a.path().is_ident("doc") && *a != parse_quote!(#![total]))
    {
        return None;
    }
    let heap = file.items.iter().find_map(|i| match i {
        Item::Static(s) => Some(&s.ident),
        _ => None,
    })?;
    if !available(heap) {
        return None;
    }
    let mut remove = Vec::new();
    let mut imports = Vec::new();
    let mut client = Client {
        heap,
        calls: BTreeSet::from(["Some".to_owned()]),
        key: None,
        bytes: BTreeSet::new(),
        tail: None,
        join: false,
        destructor: false,
        boxed: false,
        valid: true,
    };
    let mut record = None;
    for item in &file.items {
        match item {
            Item::Use(_) => {
                if imports.contains(item) {
                    return None;
                }
                imports.push(item.clone());
                if *item
                    == parse_quote!(
                        use bump::PerThread;
                    )
                    || *item
                        == parse_quote!(
                            use alloc::boxed::Box;
                        )
                {
                    remove.push(item.clone());
                } else if *item
                    == parse_quote!(
                        use std::thread;
                    )
                {
                    client.join = true;
                } else if *item
                    != parse_quote!(
                        use access::thread_local;
                    )
                    && *item
                        != parse_quote!(
                            use std::alloc::Global;
                        )
                {
                    return None;
                }
            }
            Item::Static(_)
                if *item
                    == parse_quote!(#[global_allocator] static #heap: PerThread = PerThread;) =>
            {
                remove.push(item.clone());
            }
            Item::Struct(s) => {
                let id = &s.ident;
                if record.replace(id).is_some()
                    || *item != parse_quote!(struct #id(Box<u8>);)
                    || !client.calls.insert(name(id))
                {
                    return None;
                }
            }
            Item::Fn(f) if client.calls.insert(name(&f.sig.ident)) => (),
            Item::Macro(_) | Item::Impl(_) => (),
            _ => return None,
        }
    }
    let has_box = imports.contains(&parse_quote!(
        use alloc::boxed::Box;
    ));
    if !imports.contains(&parse_quote!(
        use bump::PerThread;
    )) || has_box && !system.contains("alloc")
        || (!has_box || client.join) && !system.contains("std")
        || !system.contains("bump")
    {
        return None;
    }
    for item in &file.items {
        if let Item::Macro(m) = item {
            let key: syn::ItemStatic = m.mac.parse_body().ok()?;
            let id = &key.ident;
            let ty = record?;
            if !m.attrs.is_empty()
                || m.ident.is_some()
                || !m.mac.path.is_ident("thread_local")
                || !imports.contains(&parse_quote!(
                    use access::thread_local;
                ))
                || !imports.contains(&parse_quote!(
                    use std::alloc::Global;
                ))
                || !system.contains("access")
                || !system.contains("std")
                || key != parse_quote!(#[uses(Global)] static #id: Option<#ty> = None;)
                || !client.binding(id)
                || client.key.replace(id.clone()).is_some()
            {
                return None;
            }
        }
    }
    for item in &file.items {
        match item {
            Item::Fn(f) => {
                let sig = &f.sig;
                if !client.binding(&sig.ident)
                    || sig.generics != syn::Generics::default()
                    || sig.unsafety.is_some()
                    || sig.abi.is_some()
                    || sig.asyncness.is_some()
                    || sig.constness.is_some()
                    || sig.variadic.is_some()
                    || sig.receiver().is_some()
                {
                    return None;
                }
                client.bytes.clear();
                client.tail = None;
                if sig.output == parse_quote!(-> u8)
                    && let Some(syn::Stmt::Expr(Expr::Unary(u), None)) = f.block.stmts.last()
                    && let Expr::Call(call) = &*u.expr
                    && *call.func == parse_quote!(Box::new)
                    && let Some(arg) = call.args.first()
                {
                    client.tail = Some(arg.span().byte_range().start);
                }
                client.visit_item_fn(f);
            }
            Item::Struct(s) if !client.binding(&s.ident) => return None,
            Item::Impl(i) => {
                let [syn::ImplItem::Fn(f)] = i.items.as_slice() else {
                    return None;
                };
                let ty = record?;
                let body = &f.block;
                if *item != parse_quote!(impl Drop for #ty { fn drop(&mut self) #body }) {
                    return None;
                }
                client.destructor = true;
                client.bytes.clear();
                client.tail = None;
                client.visit_block(body);
                client.destructor = false;
            }
            _ => (),
        }
    }
    (client.valid
        && (client.key.is_some()
            == imports.contains(&parse_quote!(
                use access::thread_local;
            )))
        && (client.key.is_some()
            == imports.contains(&parse_quote!(
                use std::alloc::Global;
            )))
        && client.boxed
        && remove.iter().all(|item| {
            let span = item.span().byte_range();
            source.get(span.clone()) == shadow.get(span)
        }))
    .then_some(remove)
}

pub(super) fn project(input: &Path, name: &str, system: &BTreeSet<String>) -> Result<Package> {
    let loaded = Loaded::read(input, None)?;
    if !loaded.target.binary || loaded.sources.len() != 1 || !loaded.dialects.is_empty() {
        return Err(invalid());
    }
    let remove = plan(&loaded.sources[&loaded.target.root], system).ok_or_else(invalid)?;
    let (mut pkg, _) = project_loaded(loaded, name, false, &Default::default(), false)?;
    let mut rust = pkg.file("src/main.rs").ok_or_else(invalid)?.to_owned();
    let parsed = syn::parse_file(&rust).map_err(|_| invalid())?;
    let report = pkg.report.crate_target.as_mut().ok_or_else(invalid)?;
    let file = report.files.get_mut(&report.root).ok_or_else(invalid)?;
    for item in remove.into_iter().rev() {
        let mut matches = parsed.items.iter().filter(|node| **node == item);
        let found = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() {
            return Err(invalid());
        }
        rust.replace_range(found.span().byte_range(), "");
        file.memory_edits.push(MemoryEdit {
            range: item.span().byte_range(),
            operation: "thread-byte-pool",
        });
    }
    file.memory_edits.sort_by_key(|e| e.range.start);
    rust.push('\n');
    rust.push_str(include_str!("bump/support.rs"));
    pkg.add("src/main.rs", rust);
    pkg.report.obligations.push("Byte boxes use shared per-thread slabs. Rust retains each slab until the pool and all transferred owners release it. Allocation lifetime, layout, host runtime allocations and out-of-memory behavior can differ. The source global allocator and its proof do not transfer.".into());
    checks::compile(pkg)
}
