//! Lower only uninitialized, single-value allocations. The same receiver must
//! obtain, resize and release each block with its original layout. A block can
//! never be inspected, forwarded, shadowed or used after consumption.
mod support;
use super::{Edit, MemoryEdit, binding, dyn_box, edit, integer_name, local};
use crate::{forward::name, reverse};
use std::collections::BTreeSet;
pub(super) use support::SUPPORT;
use syn::{
    Expr, FnArg, Ident, Item, ItemFn, Pat, Stmt, Type, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

fn available(id: &Ident) -> bool {
    let n = name(id);
    syn::parse_str::<Ident>(&id.to_string()).is_ok()
        && !integer_name(&n)
        && !matches!(
            n.as_str(),
            "Box"
                | "Allocator"
                | "Global"
                | "Arena"
                | "Ok"
                | "Drop"
                | "drop"
                | "size_of"
                | "align_of"
                | "load"
                | "store"
                | "std"
                | "core"
        )
}

fn path(expr: &Expr) -> Option<&Ident> {
    let Expr::Path(p) = expr else { return None };
    p.path
        .get_ident()
        .filter(|_| p.qself.is_none() && p.attrs.is_empty())
}

fn transfer(f: &ItemFn, edits: &mut Vec<Edit>) -> Option<()> {
    let [Stmt::Expr(Expr::Unsafe(body), None)] = f.block.stmts.as_slice() else {
        return None;
    };
    let [first, second, requests @ .., write, read, release, result] = body.block.stmts.as_slice()
    else {
        return None;
    };
    if requests.is_empty() || !body.attrs.is_empty() {
        return None;
    }
    let sig = &f.sig;
    let mut params = sig.generics.type_params();
    let data = params.next()?;
    let allocator = params.next()?;
    let (ty, alloc) = (&data.ident, &allocator.ident);
    let FnArg::Typed(input) = sig.inputs.first()? else {
        return None;
    };
    let Pat::Ident(var) = &*input.pat else {
        return None;
    };
    let value = &var.ident;
    let mut names = BTreeSet::new();
    if params.next().is_some()
        || !available(ty)
        || !available(alloc)
        || name(ty) == name(alloc)
        || *sig.inputs.first()? != parse_quote!(mut #value: #ty)
        || sig.output != parse_quote!(-> #ty)
        || !available(value)
        || !names.insert(name(value))
        || sig.generics.where_clause.is_some()
        || data != &parse_quote!(#ty)
        || allocator != &parse_quote!(#alloc: Allocator)
    {
        return None;
    }
    for arg in sig.inputs.iter().skip(1) {
        let id = binding(arg)?;
        let FnArg::Typed(input) = arg else {
            return None;
        };
        let Type::Reference(r) = &*input.ty else {
            return None;
        };
        if !available(id)
            || !names.insert(name(id))
            || r.mutability.is_some()
            || *r.elem != parse_quote!(#alloc)
        {
            return None;
        }
    }

    let (a, b) = (local(first)?, local(second)?);
    let (bytes, alignment) = if *first == parse_quote!(let #a = size_of::<#ty>();)
        && *second == parse_quote!(let #b = align_of::<#ty>();)
    {
        (a, b)
    } else if *first == parse_quote!(let #a = align_of::<#ty>();)
        && *second == parse_quote!(let #b = size_of::<#ty>();)
    {
        (b, a)
    } else {
        return None;
    };
    let Stmt::Local(initial) = requests.first()? else {
        return None;
    };
    let Expr::MethodCall(obtain) = &*initial.init.as_ref()?.expr else {
        return None;
    };
    let owner = path(&obtain.receiver)?;
    if !names.contains(&name(owner))
        || name(owner) == name(value)
        || ![bytes, alignment]
            .iter()
            .all(|id| available(id) && names.insert(name(id)))
    {
        return None;
    }
    edits.push(edit(&body.unsafe_token, "allocator-slot", String::new()));

    let mut active = None;
    for (i, request) in requests.iter().enumerate() {
        let Stmt::Local(stmt) = request else {
            return None;
        };
        let Pat::TupleStruct(ok) = &stmt.pat else {
            return None;
        };
        let Pat::Ident(p) = ok.elems.first()? else {
            return None;
        };
        let slot = &p.ident;
        let init = stmt.init.as_ref()?;
        let Expr::MethodCall(call) = &*init.expr else {
            return None;
        };
        let failure = &*init.diverge.as_ref()?.1;
        if !available(slot)
            || !names.insert(name(slot))
            || !stmt.attrs.is_empty()
            || stmt.pat != parse_quote!(Ok(#slot))
            || (*failure != parse_quote!({ return #value })
                && *failure != parse_quote!({ return #value; }))
        {
            return None;
        }
        let (expected, method, operation): (Expr, _, _) = match active {
            None => (
                parse_quote!(#owner.allocate(#bytes, #alignment)),
                "get",
                "slot-allocate",
            ),
            Some(previous) => (
                parse_quote!(#owner.reallocate(#previous, #bytes, #bytes, #alignment)),
                "grow",
                "slot-resize",
            ),
        };
        if *init.expr != expected {
            return None;
        }
        let mutable = if i + 1 == requests.len() { "mut " } else { "" };
        let range = stmt.let_token.span.byte_range().start..call.method.span().byte_range().end;
        edits.push((
            MemoryEdit { range, operation },
            format!("let Ok({mutable}{slot})={owner}.{method}"),
        ));
        active = Some(slot);
    }
    let slot = active?;
    if *write != parse_quote!(store(#slot as *mut #ty, #value);)
        || *read != parse_quote!(#value = load(#slot as *mut #ty);)
        || *release != parse_quote!(#owner.deallocate(#slot, #bytes, #alignment);)
        || !matches!(result, Stmt::Expr(e, None) if path(e)==Some(value))
    {
        return None;
    }
    edits.push(edit(write, "slot-store", format!("{slot}.put({value});")));
    edits.push(edit(read, "slot-load", format!("{value}={slot}.take();")));
    Some(())
}

// A private storage representation is valid only for clients that cannot
// observe it. Restrict observers to moves, borrows, construction and drop.
struct Clients<'a> {
    names: &'a BTreeSet<String>,
    valid: bool,
}
impl Visit<'_> for Clients<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        self.valid &= match expr {
            Expr::Call(c) => {
                if *c.func == parse_quote!(Arena::new_in)
                    || *c.func == parse_quote!(Box::new_in)
                    || *c.func == parse_quote!(drop)
                    || path(&c.func).is_some_and(|id| self.names.contains(&name(id)))
                {
                    for arg in &c.args {
                        self.visit_expr(arg)
                    }
                    return;
                }
                false
            }
            Expr::Path(_) => path(expr).is_some_and(|id| available(id) || id == "Global"),
            Expr::MethodCall(c) => {
                c.method == "reset" && c.turbofish.is_none() && c.args.is_empty()
            }
            Expr::Unary(u) => matches!(u.op, syn::UnOp::Deref(_)) && path(&u.expr).is_some(),
            Expr::Lit(_)
            | Expr::Reference(_)
            | Expr::Return(_)
            | Expr::Block(_)
            | Expr::Tuple(_) => true,
            _ => false,
        };
        visit::visit_expr(self, expr);
    }
    fn visit_pat(&mut self, pat: &Pat) {
        self.valid &= match pat {
            Pat::Ident(p) => available(&p.ident) && p.subpat.is_none(),
            Pat::TupleStruct(p) => p.path.is_ident("Ok"),
            Pat::Wild(_) => true,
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
    fn visit_type_ptr(&mut self, _: &syn::TypePtr) {
        self.valid = false;
    }
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.valid &= a.path().is_ident("doc") || *a == parse_quote!(#[derive(Drop)]);
    }
    fn visit_generic_param(&mut self, p: &syn::GenericParam) {
        self.valid &= match p {
            syn::GenericParam::Type(t) => available(&t.ident),
            syn::GenericParam::Lifetime(_) => true,
            _ => false,
        };
        visit::visit_generic_param(self, p);
    }
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    if !source.contains("Allocator")
        || source.contains("__rr_heap")
        || file.shebang.is_some()
        || !file
            .attrs
            .iter()
            .all(|a| a.path().is_ident("doc") || *a == parse_quote!(#![total]))
    {
        return None;
    }
    let mut imports = BTreeSet::from([
        "arena::Arena",
        "std::alloc::Global",
        "std::alloc::Allocator",
        "core::operations::align_of",
        "core::operations::size_of",
        "core::operations::load",
        "core::operations::store",
    ]);
    // A transfer-only module need not construct a global or an arena.
    // Never introduce a missing binding for a name used by the source.
    if !source.contains("Arena") {
        imports.remove("arena::Arena");
    }
    if !source.contains("Global") {
        imports.remove("std::alloc::Global");
    }
    let mut edits = Vec::new();
    let mut names = BTreeSet::new();
    for item in &file.items {
        let id = match item {
            Item::Use(u)
                if u.attrs.is_empty()
                    && u.leading_colon.is_none()
                    && matches!(u.vis, syn::Visibility::Inherited)
                    && dyn_box::import(&u.tree, "", &mut imports) =>
            {
                edits.push(edit(u, "allocator-import", String::new()));
                continue;
            }
            Item::Struct(s) if matches!(s.fields, syn::Fields::Unnamed(_)) => &s.ident,
            Item::Fn(f) => &f.sig.ident,
            _ => return None,
        };
        if !available(id) || !names.insert(name(id)) {
            return None;
        }
    }
    if !imports.is_empty() {
        return None;
    }
    let mut clients = Clients {
        names: &names,
        valid: true,
    };
    let mut checked = source.to_owned();
    for item in &file.items {
        match item {
            Item::Struct(s) => clients.visit_item_struct(s),
            Item::Fn(f) => {
                let range = f.sig.span().byte_range();
                if f.sig.unsafety.is_some()
                    || f.sig.abi.is_some()
                    || f.sig.asyncness.is_some()
                    || f.sig.constness.is_some()
                    || f.sig.variadic.is_some()
                    || source.get(range.clone())? != preview.get(range.clone())?
                    || source
                        .get(range.end..f.block.span().byte_range().start)?
                        .contains("ghost")
                {
                    return None;
                }
                if let [Stmt::Expr(Expr::Unsafe(u), None)] = f.block.stmts.as_slice() {
                    let body = f.block.span().byte_range();
                    if source.get(body.clone())? != preview.get(body)?
                        || !f.attrs.iter().all(|a| a.path().is_ident("doc"))
                    {
                        return None;
                    }
                    transfer(f, &mut edits)?;
                    checked.replace_range(u.unsafe_token.span.byte_range(), "      ");
                } else {
                    clients.visit_item_fn(f);
                }
            }
            _ => (),
        }
    }
    if !clients.valid || checked == source {
        return None;
    }
    // Preserve the original bindings for proof-use checks before changing
    // the names of imports or replacing any access.
    reverse::project(&checked).ok()?;
    Some(edits)
}
