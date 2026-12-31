//! A closed two-party try-once protocol. The SeqCst order cannot put both
//! stores after the opposite loads, so at most one worker accesses the byte.
//! Consumption waits for the join. Reject all other access to this storage.
use super::{Edit, atomic, edit, name};
use crate::crate_target::memory::{binding, local};
use std::collections::BTreeSet;
use syn::{Expr, Ident, Item, ItemFn, ItemStruct, Pat, Stmt, Visibility, parse_quote};

const SUPPORT: &str = "
type __RrByte = ::core::sync::atomic::AtomicU8;
fn __rr_increment(byte: &__RrByte) {
    use ::core::sync::atomic::Ordering::Relaxed;
    byte.store(byte.load(Relaxed) + 1, Relaxed);
}
";

fn distinct(ids: &[&Ident]) -> Option<()> {
    (ids.iter().map(|id| name(id)).collect::<BTreeSet<_>>().len() == ids.len()).then_some(())
}

fn arguments<const N: usize>(f: &ItemFn) -> Option<[&Ident; N]> {
    let ids = f
        .sig
        .inputs
        .iter()
        .map(binding)
        .collect::<Option<Vec<_>>>()?;
    distinct(&ids)?;
    ids.try_into().ok()
}

fn run(start: &Ident, worker: &Ident, end: &Ident, main: &ItemFn) -> Option<()> {
    let [init @ Stmt::Local(value), pair, Stmt::Expr(result, None)] = main.block.stmts.as_slice()
    else {
        return None;
    };
    let Pat::Tuple(tuple) = &value.pat else {
        return None;
    };
    let names = tuple
        .elems
        .iter()
        .map(|p| match p {
            Pat::Ident(i) => Some(&i.ident),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let [a, b, x, y, z] = names.as_slice() else {
        return None;
    };
    distinct(&[a, b, x, y, z, worker, end])?;
    if main.sig != parse_quote!(fn main() -> u8)
        || *init != parse_quote!(let (#a,#b,#x,#y,#z) = #start();)
        || (*pair
            != parse_quote!(thread::join(|| {#worker(&#a,&#b,&#x,#y)}, || {#worker(&#b,&#a,&#x,#z)},);)
            && *pair
                != parse_quote!(thread::join(|| {#worker(&#a,&#b,&#x,#y)}, || {#worker(&#b,&#a,&#x,#z)});))
        || (*result != parse_quote!(#end(#a,#b,#x))
            && *result != parse_quote!(if #end(#a,#b,#x) <= 1 {0} else {1}))
    {
        return None;
    }
    Some(())
}

pub(super) fn adapt(
    source: &str,
    file: &syn::File,
    models: &[&ItemStruct],
    cell: &ItemStruct,
    changes: &mut Vec<Edit>,
    support: &mut String,
) -> Option<()> {
    if source.contains("__RrByte")
        || source.contains("__rr_increment")
        || models.len() != 3
        || models.iter().any(|s| {
            s.vis != Visibility::Inherited
                || !s.generics.params.is_empty()
                || s.attrs.iter().any(|a| !a.path().is_ident("doc"))
                || s.fields
                    .iter()
                    .any(|f| f.vis != Visibility::Inherited || !f.attrs.is_empty())
        })
    {
        return None;
    }
    let lock = models.iter().find(|s| atomic(s, file).is_some())?;
    let flag = &lock.ident;
    let int = &lock.fields.iter().next()?.ty;
    let token = &models.iter().find(|s| s.fields.is_empty())?.ident;
    let data = &cell.ident;
    let mut functions = Vec::new();
    let mut imports = Vec::new();
    for item in &file.items {
        match item {
            Item::Use(_) => imports.push(item),
            Item::Fn(f)
                if f.vis == Visibility::Inherited
                    && f.attrs
                        .iter()
                        .all(|a| a.path().is_ident("doc") || *a == parse_quote!(#[total])) =>
            {
                functions.push(f)
            }
            Item::Struct(s) if models.contains(&s) => (),
            Item::Impl(i) if matches!(&i.trait_, Some((None, path, _)) if path.is_ident("Owns") || path.is_ident("Sync") || path.is_ident("Send")) =>
                {}
            _ => return None,
        }
    }
    let has = |item: Item| imports.contains(&&item);
    let cell_import = imports.iter().copied().find(|i| {
        **i == parse_quote!(
            use std::cell::UnsafeCell;
        )
    })?;
    if imports.len() != 4
        || !has(parse_quote!(
            use std::thread;
        ))
        || !has(parse_quote!(use std::sync::atomic::{#int,Ordering};))
        || !matches!(&cell.fields,syn::Fields::Unnamed(f) if f.unnamed.len()==1)
    {
        return None;
    }
    let [start, worker, end, main] = functions.as_slice() else {
        return None;
    };
    let (make, action, take) = (&start.sig.ident, &worker.sig.ident, &end.sig.ident);
    run(make, action, take, main)?;

    let [first, second, Stmt::Expr(Expr::Tuple(out), None)] = start.block.stmts.as_slice() else {
        return None;
    };
    let (u, v) = (local(first)?, local(second)?);
    distinct(&[u, v, flag, token, data])?;
    if start.sig != parse_quote!(fn #make() -> (#flag,#flag,#data,#token,#token))
        || *first != parse_quote!(let #u = #flag(#int::new(0));)
        || *second != parse_quote!(let #v = #flag(#int::new(0));)
        || *out != parse_quote!((#u,#v,#data(UnsafeCell::new(0)),#token {},#token {}))
    {
        return None;
    }
    let Expr::Call(ctor) = &out.elems[2] else {
        return None;
    };

    let [own, peer, byte, key] = arguments(worker)?;
    let [_, _, Stmt::Expr(Expr::If(condition), None)] = worker.block.stmts.as_slice() else {
        return None;
    };
    if worker.sig
        != parse_quote!(fn #action(#own: &#flag, #peer: &#flag, #byte: &#data, #key: #token))
        || *worker.block
            != parse_quote!({
                let #token {} = #key;
                #own.0.store(1,Ordering::SeqCst);
                if #peer.0.load(Ordering::SeqCst) == 0 { unsafe { *#byte.0.get() += 1 }; }
            })
    {
        return None;
    }
    let [a, b, x] = arguments(end)?;
    if end.sig != parse_quote!(fn #take(#a:#flag,#b:#flag,#x:#data) -> u8)
        || *end.block != parse_quote!({#a.0.into_inner(); #b.0.into_inner(); #x.0.into_inner()})
    {
        return None;
    }
    changes.extend([
        edit(cell_import, "shared-byte-import", String::new()),
        edit(
            &cell.fields.iter().next()?.ty,
            "shared-byte-storage",
            "__RrByte".into(),
        ),
        edit(
            ctor.args.first()?,
            "shared-byte-init",
            "__RrByte::new(0)".into(),
        ),
        edit(
            condition.then_branch.stmts.first()?,
            "shared-byte-increment",
            format!("__rr_increment(&{byte}.0);"),
        ),
    ]);
    support.push_str(SUPPORT);
    Some(())
}
