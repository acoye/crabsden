//! Closed, single-owner array. No unchecked operation is retained. The field
//! layout, every method and both element loops must agree on the same storage.
use super::{Edit, MemoryEdit, binding, edit, local};
#[cfg(test)]
mod tests;

const STORAGE: &str = "use std::{vec::Vec as __V, mem::ManuallyDrop as __M, cell::Cell as __C};";
const EMPTY: &str = "{Self(__M::default(),__C::new(0))}";
const RELEASE: &str = "{let mut __v=__M::new(::std::mem::take(&mut *self.0).into_iter());\
    for __x in &mut *__v{::std::mem::drop(__x)}::std::mem::drop(__M::into_inner(__v))}";

fn grow(value: &syn::Ident) -> String {
    format!(
        "{{if self.0.len()==self.1.get(){{\
        let __n=2*self.0.len()+1;let mut __v=__V::new();\
        if __n>isize::MAX as usize||__v.try_reserve_exact(__n).is_err(){{::std::process::abort()}}\
        __v.append(&mut self.0);*self.0=__v;self.1.set(__n)\
        }}self.0.push({value})}}"
    )
}

fn duplicate(ty: &syn::Ident) -> String {
    format!(
        "{{let __n=self.0.len();let mut __v=__M::new(__V::new());\
        if __v.try_reserve_exact(__n).is_err(){{::std::process::abort()}}\
        for __x in self.0.iter(){{__v.push({ty}::clone(__x))}}Self(__v,__C::new(__n))}}"
    )
}
use crate::forward::name;
use syn::{Expr, Ident, ImplItem, ImplItemFn, Item, ItemImpl, Stmt, parse_quote, spanned::Spanned};

fn header(i: &ItemImpl) -> Option<ItemImpl> {
    if !i.attrs.iter().all(|a| a.path().is_ident("doc")) {
        return None;
    }
    let mut h = i.clone();
    h.items.clear();
    h.attrs.clear();
    Some(h)
}

fn ghost(source: &str, i: &ImplItem, key: &str) -> bool {
    *i == parse_quote!(X!();)
        && source
            .get(i.span().byte_range())
            .and_then(|s| s.split_once('='))
            .is_some_and(|(prefix, _)| prefix.split_whitespace().eq(["ghost", key]))
}

fn names(ids: &[&Ident]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    ids.iter().all(|id| {
        let s = name(id);
        !matches!(
            s.as_str(),
            "allocate"
                | "deallocate"
                | "ptr"
                | "NonNull"
                | "Owns"
                | "Clone"
                | "Drop"
                | "Send"
                | "Some"
                | "None"
                | "Option"
                | "usize"
                | "isize"
                | "std"
                | "core"
                | "__M"
                | "__V"
                | "__C"
                | "__n"
                | "__v"
                | "__x"
        ) && seen.insert(s)
    })
}

fn body(stmt: &Stmt, condition: Expr) -> Option<&[Stmt]> {
    let Stmt::Expr(Expr::While(w), None) = stmt else {
        return None;
    };
    (w.attrs.is_empty() && w.label.is_none() && *w.cond == condition).then_some(&w.body.stmts)
}

struct Array<'a> {
    owner: &'a Ident,
    ty: &'a Ident,
    data: &'a Ident,
    cap: &'a Ident,
    len: &'a Ident,
    get: &'a Ident,
}

impl Array<'_> {
    fn grows(&self, f: &ImplItemFn) -> Option<Edit> {
        let Self {
            owner,
            ty,
            data,
            cap,
            len,
            ..
        } = *self;
        let method = &f.sig.ident;
        let value = binding(f.sig.inputs.last()?)?;
        let [Stmt::Expr(Expr::If(test), None), write, inc] = f.block.stmts.as_slice() else {
            return None;
        };
        let [count, alloc, copy, free, replace, record] = test.then_branch.stmts.as_slice() else {
            return None;
        };
        let n = local(count)?;
        let p = local(alloc)?;
        if !names(&[owner, ty, value, n, p])
            || !test.attrs.is_empty()
            || test.else_branch.is_some()
            || f.sig != parse_quote!(fn #method(&mut self,#value:#ty))
            || *test.cond != parse_quote!(self.#len == self.#cap)
            || *count != parse_quote!(let #n = 2*self.#len+1;)
            || *alloc != parse_quote!(let #p = allocate::<#ty>(#n);)
            || *copy
                != parse_quote!(unsafe {ptr::copy_nonoverlapping(self.#data.as_ptr(),#p.as_ptr(),self.#len)};)
            || *free != parse_quote!(unsafe {deallocate(self.#data,self.#cap)};)
            || *replace != parse_quote!(self.#data=#p;)
            || *record != parse_quote!(self.#cap=#n;)
            || *write
                != parse_quote!(unsafe {ptr::write(self.#data.as_ptr().add(self.#len),#value)};)
            || *inc != parse_quote!(self.#len+=1;)
        {
            return None;
        }
        // Allocation happens before moving the old elements. The native
        // count limit applies even to zero-sized elements.
        Some(edit(&f.block, "buffer-grow", grow(value)))
    }

    fn removes(&self, f: &ImplItemFn) -> Option<Edit> {
        let Self { ty, data, len, .. } = *self;
        let method = &f.sig.ident;
        let [guard, dec, Stmt::Expr(last, None)] = f.block.stmts.as_slice() else {
            return None;
        };
        if f.sig != parse_quote!(fn #method(&mut self)->Option<#ty>)
            || *guard != parse_quote!(if self.#len==0{return None;})
            || *dec != parse_quote!(self.#len-=1;)
            || *last != parse_quote!(Some(unsafe{ptr::read(self.#data.as_ptr().add(self.#len))}))
        {
            return None;
        }
        Some(edit(&f.block, "buffer-pop", "{self.0.pop()}".into()))
    }

    fn access(&self, f: &ImplItemFn, mutable: bool) -> Option<Edit> {
        let Self {
            owner, ty, data, ..
        } = *self;
        let method = &f.sig.ident;
        let k = binding(f.sig.inputs.last()?)?;
        let m = mutable.then_some(quote::quote!(mut));
        if !names(&[owner, ty, k])
            || f.sig != parse_quote!(fn #method(&#m self,#k:usize)->&#m #ty)
            || f.block != parse_quote!({unsafe {&#m *self.#data.as_ptr().add(#k)}})
        {
            return None;
        }
        let mode = if mutable { "mut " } else { "" };
        Some(edit(
            &f.block,
            "buffer-access",
            format!("{{&{mode}self.0[{k}]}}"),
        ))
    }

    fn duplicates(&self, f: &ImplItemFn) -> Option<Edit> {
        let Self {
            owner,
            ty,
            data,
            cap,
            len,
            get,
        } = *self;
        let [length, allocation, init, cycle, Stmt::Expr(finish, None)] = f.block.stmts.as_slice()
        else {
            return None;
        };
        let p = local(allocation)?;
        let i = local(init)?;
        let [produce, write, inc] = body(cycle, parse_quote!(#i!=#len))? else {
            return None;
        };
        let v = local(produce)?;
        if !names(&[owner, ty, len, p, i, v])
            || f.sig != parse_quote!(fn clone(&self)->#owner<#ty>)
            || *length != parse_quote!(let #len=self.#len;)
            || *allocation != parse_quote!(let #p=allocate::<#ty>(#len);)
            || *init != parse_quote!(let mut #i=0;)
            || *produce != parse_quote!(let #v=#ty::clone(self.#get(#i));)
            || *write != parse_quote!(unsafe{ptr::write(#p.as_ptr().add(#i),#v)};)
            || *inc != parse_quote!(#i+=1;)
            || name(data) != name(p)
            || *finish != parse_quote!(#owner{#data,#cap:#len,#len})
        {
            return None;
        }
        // Do not use Vec::clone: even Copy elements can have observable Clone.
        // On unwind the native partial construction has no cleanup guard.
        Some(edit(&f.block, "buffer-clone", duplicate(ty)))
    }

    fn release(&self, f: &ImplItemFn) -> Option<Edit> {
        let Self {
            owner,
            ty,
            data,
            cap,
            len,
            ..
        } = *self;
        let [unpack, init, cycle, free] = f.block.stmts.as_slice() else {
            return None;
        };
        let i = local(init)?;
        let [destroy, inc] = body(cycle, parse_quote!(#i!=#len))? else {
            return None;
        };
        if !names(&[owner, ty, data, cap, len, i])
            || f.sig != parse_quote!(fn drop(&mut self))
            || *unpack != parse_quote!(let #owner{#data,#cap,#len}=*self;)
            || *init != parse_quote!(let mut #i=0;)
            || *destroy != parse_quote!(unsafe{ptr::drop_in_place(#data.as_ptr().add(#i))};)
            || *inc != parse_quote!(#i+=1;)
            || *free != parse_quote!(unsafe{deallocate(#data,#cap)};)
        {
            return None;
        }
        // Vec has no documented destruction order. Consume its iterator
        // explicitly and suppress cleanup of the remaining suffix on panic.
        Some(edit(&f.block, "buffer-drop", RELEASE.into()))
    }
}

pub(super) fn adapt(source: &str, preview: &str, file: &syn::File) -> Option<Vec<Edit>> {
    let [
        imports @ ..,
        Item::Struct(s),
        Item::Impl(model),
        Item::Impl(send),
        Item::Impl(api),
        Item::Impl(copy),
        Item::Impl(drop),
    ] = file.items.as_slice()
    else {
        return None;
    };
    if imports.len() != 3
        || file.shebang.is_some()
        || !file
            .attrs
            .iter()
            .all(|a| a.path().is_ident("doc") || *a == parse_quote!(#![total]))
        || !imports.contains(&parse_quote!(
            use core::marker::Owns;
        ))
        || !imports.contains(&parse_quote!(
            use core::ptr::{self, NonNull};
        ))
        || !imports.contains(&parse_quote!(
            use std::alloc::{allocate, deallocate};
        ))
    {
        return None;
    }
    let owner = &s.ident;
    let ty = &s.generics.type_params().next()?.ident;
    let mut fields = s.fields.iter();
    let data = fields.next()?.ident.as_ref()?;
    let cap = fields.next()?.ident.as_ref()?;
    let len = fields.next()?.ident.as_ref()?;
    if !names(&[owner, ty, data, cap, len])
        || *s != parse_quote!(pub struct #owner<#ty>{#data:NonNull<#ty>,#cap:usize,#len:usize,})
        || header(model)? != parse_quote!(unsafe impl<#ty> Owns for #owner<#ty>{})
        || model.items.len() != 4
        || !model
            .items
            .iter()
            .zip(["Value", "decode", "agrees", "definition"])
            .all(|(m, k)| ghost(source, m, k))
        || *send != parse_quote!(unsafe impl<#ty:Send> Send for #owner<#ty>{})
        || header(api)? != parse_quote!(impl<#ty> #owner<#ty>{})
        || header(copy)? != parse_quote!(impl<#ty:Clone> Clone for #owner<#ty>{})
        || header(drop)? != parse_quote!(impl<#ty:Drop> Drop for #owner<#ty>{})
    {
        return None;
    }
    let [clone_meta, ImplItem::Fn(clone)] = copy.items.as_slice() else {
        return None;
    };
    let [drop_meta, ImplItem::Fn(destroy)] = drop.items.as_slice() else {
        return None;
    };
    if !ghost(source, clone_meta, "is_clone") || !ghost(source, drop_meta, "dropped") {
        return None;
    }
    let [
        ImplItem::Fn(new),
        ImplItem::Fn(size),
        ImplItem::Fn(push),
        ImplItem::Fn(pop),
        ImplItem::Fn(read),
        ImplItem::Fn(write),
    ] = api.items.as_slice()
    else {
        return None;
    };
    for f in [new, size, push, pop, read, write, clone, destroy] {
        let sig = f.sig.span().byte_range();
        if source.get(sig.clone())? != preview.get(sig.clone())?
            || source
                .get(sig.end..f.block.span().byte_range().start)?
                .contains("ghost")
            || !f
                .attrs
                .iter()
                .all(|a| a.path().is_ident("doc") || *a == parse_quote!(#[total]))
            || (matches!(f.vis, syn::Visibility::Public(_)) != (f != clone && f != destroy))
        {
            return None;
        }
    }
    let create = &new.sig.ident;
    let length = &size.sig.ident;
    if new.sig != parse_quote!(fn #create()->#owner<#ty>)
        || new.block != parse_quote!({#owner{#data:allocate(0),#cap:0,#len:0}})
        || size.sig != parse_quote!(fn #length(&self)->usize)
        || size.block != parse_quote!({self.#len})
    {
        return None;
    }
    let array = Array {
        owner,
        ty,
        data,
        cap,
        len,
        get: &read.sig.ident,
    };
    let imports =
        imports.first()?.span().byte_range().start..imports.last()?.span().byte_range().end;
    let head =
        model.unsafety?.span.byte_range().start..model.brace_token.span.open().byte_range().start;
    Some(vec![
        (
            MemoryEdit {
                range: imports,
                operation: "buffer-storage",
            },
            STORAGE.into(),
        ),
        edit(
            s,
            "buffer-fields",
            format!("pub struct {owner}<{ty}>(__M<__V<{ty}>>,__C<usize>);"),
        ),
        (
            MemoryEdit {
                range: head,
                operation: "buffer-model",
            },
            format!("impl<{ty}> {owner}<{ty}>"),
        ),
        edit(send, "buffer-send", String::new()),
        edit(&new.block, "buffer-new", EMPTY.into()),
        edit(&size.block, "buffer-length", "{self.0.len()}".into()),
        array.grows(push)?,
        array.removes(pop)?,
        array.access(read, false)?,
        array.access(write, true)?,
        array.duplicates(clone)?,
        array.release(destroy)?,
    ])
}
