//! Translate a closed byte reservation interface. The only legal uses of a
//! block are returning it, forwarding it by value and giving it back once.
//! Raw addresses, layout, reads and writes are deliberately outside this model.
use super::{Edit, binding, edit, local};
use crate::{forward::name, reverse};
use std::collections::BTreeSet;
use syn::{
    Attribute, Expr, FnArg, Ident, ImplItem, Item, ItemFn, ItemImpl, ItemTrait, Pat, Signature,
    Stmt, TraitItem, Type, TypeParamBound, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

// The native primitive aborts on failure. None remains a distinct, recoverable
// result of a user implementation. Empty requests need no physical allocation.
// Keep the original count separate from the capacity granted by the allocator.
// The elided output lifetime borrows the receiver. The marker also prevents
// gaining Send or Sync. Only explicit release destroys the uninitialized store.
pub(super) const SUPPORT: &str = r#"
pub struct __Block<'a>(
    ::std::mem::ManuallyDrop<::std::vec::Vec<u8>>,
    usize,
    ::std::marker::PhantomData<&'a ::std::rc::Rc<()>>,
);
fn __rr_reserve(count: usize) -> __Block<'static> {
    let mut storage = ::std::vec::Vec::new();
    if storage.try_reserve_exact(count).is_err() {
        ::std::process::abort()
    }
    __Block(::std::mem::ManuallyDrop::new(storage), count, ::std::marker::PhantomData)
}
fn __rr_release(block: __Block<'_>, count: usize) {
    if block.1 != count {
        ::std::process::abort()
    }
    ::std::mem::drop(::std::mem::ManuallyDrop::into_inner(block.0))
}
"#;

fn distinct(ids: &[&Ident]) -> bool {
    let mut seen = BTreeSet::new();
    ids.iter().all(|id| {
        let id = name(id);
        !matches!(
            id.as_str(),
            "Some"
                | "Option"
                | "std"
                | "core"
                | "alloc"
                | "NonNull"
                | "u8"
                | "usize"
                | "bool"
                | "Clone"
                | "Copy"
        ) && seen.insert(id)
    })
}

fn docs(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|a| a.path().is_ident("doc"))
}

struct Interface<'a> {
    api: &'a Ident,
    unit: &'a Ident,
    acquire: &'a Ident,
    release: &'a Ident,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Implementation {
    Heap,
    Shared,
}

impl Interface<'_> {
    fn signatures<'a>(
        &self,
        get: &'a Signature,
        put: &'a Signature,
    ) -> Option<(&'a Ident, &'a Ident, &'a Ident)> {
        let (a, b) = (self.acquire, self.release);
        let count = binding(get.inputs.get(1)?)?;
        let block = binding(put.inputs.get(1)?)?;
        let size = binding(put.inputs.get(2)?)?;
        (distinct(&[self.unit, count])
            && distinct(&[self.unit, block, size])
            && *get == parse_quote!(fn #a(&self, #count: usize) -> Option<NonNull<u8>>)
            && *put == parse_quote!(unsafe fn #b(&self, #block: NonNull<u8>, #size: usize)))
        .then_some((count, block, size))
    }

    fn implementation(&self, source: &str, item: &ItemImpl) -> Option<Implementation> {
        let [proofs @ .., ImplItem::Fn(get), ImplItem::Fn(put)] = item.items.as_slice() else {
            return None;
        };
        for proof in proofs {
            let ImplItem::Macro(m) = proof else {
                return None;
            };
            if !m.mac.path.is_ident("X")
                || !source
                    .get(m.mac.path.span().byte_range().start..)?
                    .starts_with("ghost")
            {
                return None;
            }
        }
        let (count, block, size) = self.signatures(&get.sig, &put.sig)?;
        let (api, unit, a, b) = (self.api, self.unit, self.acquire, self.release);
        let mut header = item.clone();
        header.items.clear();
        if header == parse_quote!(impl #api for #unit {}) {
            return (get.block == parse_quote!({ Some(alloc::allocate(#count)) })
                && put.block == parse_quote!({ unsafe { alloc::deallocate(#block,#size) } }))
            .then_some(Implementation::Heap);
        }
        let ty = &item.generics.type_params().next()?.ident;
        (distinct(&[api, unit, ty])
            && header == parse_quote!(impl<#ty: #api> #api for &#ty {})
            && get.block == parse_quote!({ #ty::#a(*self, #count) })
            && put.block == parse_quote!({ unsafe { #ty::#b(*self, #block, #size) } }))
        .then_some(Implementation::Shared)
    }

    fn probe(&self, f: &ItemFn) -> Option<()> {
        let api = self.api;
        let fun = &f.sig.ident;
        let arg = f.sig.inputs.first()?;
        let receiver = binding(arg)?;
        let count = binding(f.sig.inputs.get(1)?)?;
        let sig: Signature = if let Some(param) = f.sig.generics.type_params().next() {
            let t = &param.ident;
            if !distinct(&[api, self.unit, t]) {
                return None;
            }
            parse_quote!(fn #fun<#t: #api>(#receiver: &#t, #count: usize) -> bool)
        } else {
            let FnArg::Typed(p) = arg else { return None };
            let Type::Reference(r) = &*p.ty else {
                return None;
            };
            let Type::TraitObject(obj) = &*r.elem else {
                return None;
            };
            let TypeParamBound::Trait(bound) = obj.bounds.first()? else {
                return None;
            };
            let args = &bound.path.segments.first()?.arguments;
            // Only a bare level name is permitted here. The common level
            // pass establishes its scope and the trait's logic position.
            match args {
                syn::PathArguments::None => {}
                syn::PathArguments::AngleBracketed(a)
                    if a.colon2_token.is_none()
                        && a.args.len() == 1
                        && matches!(&a.args[0], syn::GenericArgument::Type(Type::Path(p))
                        if p.qself.is_none() && p.path.get_ident().is_some()) => {}
                _ => return None,
            }
            parse_quote!(fn #fun(#receiver: &dyn #api #args, #count: usize) -> bool)
        };
        let result = local(f.block.stmts.first()?)?;
        let Stmt::Local(found) = f.block.stmts.get(1)? else {
            return None;
        };
        let Pat::TupleStruct(some) = &found.pat else {
            return None;
        };
        let Pat::Ident(id) = some.elems.first()? else {
            return None;
        };
        let block = &id.ident;
        let (a, b) = (self.acquire, self.release);
        (distinct(&[self.unit, receiver, count, result, block])
            && f.sig == sig
            && *f.block
                == parse_quote!({
                    let #result = #receiver.#a(#count);
                    let Some(#block) = #result else { return false; };
                    unsafe { #receiver.#b(#block,#count) };
                    true
                }))
        .then_some(())
    }

    fn wrapper(&self, f: &ItemFn, probes: &BTreeSet<String>) -> Option<()> {
        let fun = &f.sig.ident;
        let count = binding(f.sig.inputs.first()?)?;
        let unit = self.unit;
        let var = local(f.block.stmts.first()?)?;
        let Stmt::Expr(Expr::Call(call), None) = f.block.stmts.get(1)? else {
            return None;
        };
        let Expr::Path(path) = &*call.func else {
            return None;
        };
        let target = path.path.get_ident()?;
        (probes.contains(&name(target))
            && distinct(&[unit, count, var, target])
            && f.sig == parse_quote!(fn #fun(#count: usize) -> bool)
            && *f.block == parse_quote!({ let #var = #unit; #target(&#var,#count) }))
        .then_some(())
    }
}

fn declarations<'a>(
    source: &str,
    t: &'a ItemTrait,
    unit: &'a syn::ItemStruct,
) -> Option<Interface<'a>> {
    let [proofs @ .., TraitItem::Fn(get), TraitItem::Fn(put)] = t.items.as_slice() else {
        return None;
    };
    for proof in proofs {
        let TraitItem::Macro(m) = proof else {
            return None;
        };
        if !m.mac.path.is_ident("X")
            || !source
                .get(m.mac.path.span().byte_range().start..)?
                .starts_with("ghost")
        {
            return None;
        }
    }
    let api = &t.ident;
    let unit_name = &unit.ident;
    let vis = &t.vis;
    let mut header = t.clone();
    header.items.clear();
    header.attrs.clear();
    let mut data = unit.clone();
    data.attrs.clear();
    let data_vis = &unit.vis;
    let interface = Interface {
        api,
        unit: unit_name,
        acquire: &get.sig.ident,
        release: &put.sig.ident,
    };
    if !distinct(&[api, unit_name])
        || interface.acquire == interface.release
        || !docs(&t.attrs)
        || header != parse_quote!(#vis trait #api {})
        || data != parse_quote!(#data_vis struct #unit_name;)
        || get.default.is_some()
        || put.default.is_some()
    {
        return None;
    }
    interface.signatures(&get.sig, &put.sig)?;
    Some(interface)
}

// Collect only after validating the entire executable surface. Keep identifiers
// and argument expressions in place, including the borrow in each forwarder.
#[derive(Default)]
struct Edits {
    changes: Vec<Edit>,
    invalid: bool,
}

impl Visit<'_> for Edits {
    fn visit_attribute(&mut self, a: &Attribute) {
        self.invalid |= !matches!(
            a.path().get_ident().map(name).as_deref(),
            Some("doc" | "total" | "partial" | "derive")
        );
    }
    fn visit_signature(&mut self, sig: &Signature) {
        if let Some(token) = sig.unsafety {
            self.changes
                .push(edit(&token, "block-signature", String::new()));
        }
        visit::visit_signature(self, sig);
    }
    fn visit_expr_unsafe(&mut self, e: &syn::ExprUnsafe) {
        self.changes
            .push(edit(&e.unsafe_token, "block-release", String::new()));
        visit::visit_expr_unsafe(self, e);
    }
    fn visit_type(&mut self, ty: &Type) {
        if *ty == parse_quote!(NonNull<u8>) {
            self.changes
                .push(edit(ty, "block-owner", "__Block<'_>".into()));
        } else {
            visit::visit_type(self, ty);
        }
    }
    fn visit_expr_call(&mut self, e: &syn::ExprCall) {
        if *e.func == parse_quote!(alloc::allocate) {
            self.changes
                .push(edit(&e.func, "block-reserve", "__rr_reserve".into()));
        } else if *e.func == parse_quote!(alloc::deallocate) {
            self.changes
                .push(edit(&e.func, "block-return", "__rr_release".into()));
        }
        visit::visit_expr_call(self, e);
    }
}

pub(super) fn adapt(source: &str, file: &syn::File) -> Option<Vec<Edit>> {
    if !source.contains("NonNull")
        || source.contains("__Block")
        || source.contains("__rr_")
        || file.shebang.is_some()
    {
        return None;
    }
    let mut edits = Edits::default();
    let mut api = None;
    let mut unit = None;
    let mut ptr = false;
    let mut heap = false;
    let mut names = BTreeSet::new();
    for item in &file.items {
        match item {
            Item::Use(_)
                if !ptr
                    && (*item
                        == parse_quote!(
                            use core::ptr::NonNull;
                        )
                        || *item
                            == parse_quote!(
                                use std::ptr::NonNull;
                            )) =>
            {
                ptr = true;
                edits
                    .changes
                    .push(edit(item, "block-storage", String::new()));
            }
            Item::Use(_)
                if !heap
                    && *item
                        == parse_quote!(
                            use std::alloc;
                        ) =>
            {
                heap = true;
                edits.changes.push(edit(item, "block-heap", String::new()));
            }
            Item::Trait(t) if api.is_none() => api = Some(t),
            Item::Struct(s) if unit.is_none() => unit = Some(s),
            Item::Impl(_) => (),
            Item::Fn(f) if distinct(&[&f.sig.ident]) && names.insert(name(&f.sig.ident)) => (),
            _ => return None,
        }
    }
    let shape = declarations(source, api?, unit?)?;
    let mut implementations = BTreeSet::new();
    let mut probes = BTreeSet::new();
    let mut wrappers = Vec::new();
    for item in &file.items {
        match item {
            Item::Impl(i) => {
                if !implementations.insert(shape.implementation(source, i)?) {
                    return None;
                }
            }
            Item::Fn(f) if f.sig.inputs.len() == 1 => wrappers.push(f),
            Item::Fn(f) => {
                shape.probe(f)?;
                probes.insert(name(&f.sig.ident));
            }
            _ => (),
        }
    }
    for f in wrappers {
        shape.wrapper(f, &probes)?;
    }
    if !ptr || !heap || !implementations.contains(&Implementation::Heap) {
        return None;
    }
    edits.visit_file(file);
    if edits.invalid {
        return None;
    }
    // Validate proof uses before hiding the original pointer and heap paths.
    let mut checked = source.to_owned();
    for (change, _) in &edits.changes {
        if source.get(change.range.clone())? == "unsafe" {
            checked.replace_range(change.range.clone(), "      ");
        }
    }
    reverse::project(&checked).ok()?;
    Some(edits.changes)
}
