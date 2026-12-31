//! A closed client may observe the last request when its allocator only
//! logs sizes and increments a relaxed counter before forwarding. Check
//! every allocator method and every source of requests before rewriting.
use super::{
    BTreeSet, Ident, Item, Loaded, MemoryEdit, Package, Path, Result, checks, invalid, name,
    parse_quote, project_loaded, reverse,
};
use crate::{Erasure, package::digest};
use quote::quote;
use syn::{Expr, ImplItem, ItemFn, ItemImpl, Pat, Stmt, spanned::Spanned};

pub(in crate::crate_target::workspace) struct Plan {
    original: String,
    prepared: String,
    removed: Vec<MemoryEdit>,
    ghosts: Vec<Erasure>,
    callback: Ident,
}

impl Plan {
    pub(in crate::crate_target::workspace) fn project(
        self,
        input: &Path,
        name: &str,
    ) -> Result<Package> {
        let loaded = Loaded::read(input, None)?;
        if !loaded.target.binary
            || loaded.sources.len() != 1
            || !loaded.local_keys
            || !loaded.dialects.is_empty()
            || digest(&loaded.sources[&loaded.target.root]) != self.prepared
        {
            return Err(invalid());
        }
        let (mut pkg, _) = project_loaded(loaded, name, false, &Default::default(), false)?;
        let target = pkg.report.crate_target.as_mut().ok_or_else(invalid)?;
        let file = target.files.get_mut(&target.root).ok_or_else(invalid)?;
        if file.input_sha256 != self.prepared
            || file.thread_joins.is_none()
            || file.thread_local_edits.is_empty()
            || !file.memory_edits.is_empty()
        {
            return Err(invalid());
        }
        file.input_sha256.clone_from(&self.original);
        file.memory_edits = self.removed;
        file.erasures.extend(self.ghosts);
        file.erasures.sort_by_key(|e| e.start);
        pkg.report.erasures.clone_from(&file.erasures);
        pkg.report.input_sha256 = self.original;
        let mut rust = pkg.file("src/main.rs").ok_or_else(invalid)?.to_owned();
        let callback = self.callback;
        rust.push_str(
            &quote! {
                use self::__rr_tracked::Box;
                use self::#callback as __rr_note_request;
            }
            .to_string(),
        );
        rust.push_str(include_str!("tracked_support.rs"));
        pkg.add("src/main.rs", rust);
        pkg.report.obligations.push("Tracked byte owners call the source size observer on allocation and drop, counting allocation requests with a relaxed atomic. Only explicit source boxes are tracked. Rust runtime allocations are excluded. Review host allocation, reclamation, exhaustion and worker cleanup. No global allocator, raw pointer code or allocator proof transfers.".into());
        checks::compile(pkg)
    }
}

fn binding(arg: &syn::FnArg) -> Option<&Ident> {
    let syn::FnArg::Typed(a) = arg else {
        return None;
    };
    let Pat::Ident(p) = &*a.pat else { return None };
    Some(&p.ident)
}

fn distinct(ids: &[&Ident]) -> bool {
    ids.iter().map(|id| name(id)).collect::<BTreeSet<_>>().len() == ids.len()
        && ids.iter().all(|id| {
            super::available(id)
                && !matches!(
                    name(id).as_str(),
                    "usize"
                        | "AtomicUsize"
                        | "Allocator"
                        | "AllocError"
                        | "Ordering"
                        | "Result"
                        | "core"
                        | "main"
                )
        })
}

// Match concrete syntax, including the complete forwarding argument list.
// Ghost declarations have already been checked at their own member sites.
fn forwarding(i: &ItemImpl, ty: &Ident, delegate: &Ident, callback: &Ident) -> Option<()> {
    let mut methods = BTreeSet::new();
    for method in &i.items {
        let ImplItem::Fn(f) = method else { return None };
        let key = &f.sig.ident;
        if !methods.insert(name(key)) {
            return None;
        }
        let mut args = f.sig.inputs.iter().skip(1);
        let a = binding(args.next()?)?;
        let b = binding(args.next()?)?;
        let expected: ImplItem = match name(key).as_str() {
            "allocate" | "allocate_zeroed" if distinct(&[a, b, callback]) => parse_quote!(
                fn #key(&self, #a:usize, #b:usize) -> Result<*mut u8,AllocError> {
                    #callback(#a);
                    self.#delegate().#key(#a,#b)
                }
            ),
            "deallocate" => {
                let c = binding(args.next()?)?;
                if !distinct(&[a, b, c, callback]) {
                    return None;
                }
                parse_quote!(unsafe fn deallocate(&self,#a:*mut u8,#b:usize,#c:usize) {
                    #callback(#b);
                })
            }
            _ => return None,
        };
        if *method != expected {
            return None;
        }
    }
    let mut header = i.clone();
    header.items.clear();
    (methods.len() == 3 && header == parse_quote!(unsafe impl Allocator for #ty {})).then_some(())
}

fn byte(expr: &Expr, inferred: bool) -> bool {
    matches!(expr,Expr::Lit(l) if l.attrs.is_empty() && matches!(&l.lit,syn::Lit::Int(n) if (n.suffix()=="u8" || (inferred && n.suffix().is_empty())) && n.base10_parse::<u8>().is_ok()))
}

fn observation(result: &Stmt, key: &Ident) -> bool {
    let Stmt::Expr(expr, None) = result else {
        return false;
    };
    if *expr == parse_quote!(#key.replace(0) as u8) {
        return true;
    }
    let Expr::Cast(cast) = expr else { return false };
    let Expr::Paren(p) = cast.expr.as_ref() else {
        return false;
    };
    let Expr::Binary(bin) = p.expr.as_ref() else {
        return false;
    };
    let Expr::Lit(literal) = bin.right.as_ref() else {
        return false;
    };
    let syn::Lit::Int(n) = &literal.lit else {
        return false;
    };
    matches!(n.suffix(), "" | "usize")
        && n.base10_parse::<u16>().is_ok_and(|v| v > 0)
        && *expr == parse_quote!((#key.replace(0) % #n) as u8)
}

// Only a kept byte and fixed-size byte arrays. No address, allocator,
// counter or layout inspection. The final observation follows a nonzero
// explicit allocation on the requesting thread.
fn program(main: &ItemFn, worker: &ItemFn, latest: &Ident, retained: &Ident) -> Option<()> {
    let work = &worker.sig.ident;
    let [Stmt::Expr(Expr::MethodCall(m), Some(_))] = worker.block.stmts.as_slice() else {
        return None;
    };
    let Expr::Call(some) = m.args.first()? else {
        return None;
    };
    let Expr::Call(boxed) = some.args.first()? else {
        return None;
    };
    let value = boxed.args.first()?;
    if !byte(value, true)
        || *worker != parse_quote!(fn #work() { #retained.replace(Some(Box::new(#value))); })
    {
        return None;
    }
    let [join, allocations @ .., result] = main.block.stmts.as_slice() else {
        return None;
    };
    if allocations.is_empty()
        || *join != parse_quote!(thread::join(|| #work(), || #work());)
        || !observation(result, latest)
        || !main.attrs.is_empty()
        || main.vis != syn::Visibility::Inherited
        || main.sig != parse_quote!(fn main() -> u8)
    {
        return None;
    }
    let mut bytes = 0usize;
    let mut owners = BTreeSet::new();
    for stmt in allocations {
        if let Stmt::Expr(Expr::Call(call), Some(_)) = stmt
            && let Some(Expr::Path(p)) = call.args.first()
            && let Some(id) = p.path.get_ident()
            && *stmt == parse_quote!(drop(#id);)
            && owners.remove(&name(id))
        {
            continue;
        }
        let Stmt::Local(local) = stmt else {
            return None;
        };
        let Pat::Ident(pat) = &local.pat else {
            return None;
        };
        let id = &pat.ident;
        let Expr::Call(call) = &*local.init.as_ref()?.expr else {
            return None;
        };
        let Expr::Repeat(repeat) = call.args.first()? else {
            return None;
        };
        let Expr::Lit(len) = &*repeat.len else {
            return None;
        };
        let syn::Lit::Int(n) = &len.lit else {
            return None;
        };
        let size = n.base10_parse::<usize>().ok()?;
        bytes = bytes.checked_add(size)?;
        if !distinct(&[id, latest, retained, work])
            || !owners.insert(name(id))
            || !repeat.attrs.is_empty()
            || !len.attrs.is_empty()
            || !byte(&repeat.expr, false)
            || !matches!(n.suffix(), "" | "usize")
            || size == 0
            || bytes > 65536
            || *stmt != parse_quote!(let #id = Box::new(#repeat);)
        {
            return None;
        }
    }
    Some(())
}

fn validate(file: &syn::File) -> Option<(Vec<MemoryEdit>, Ident)> {
    // Keep the thread and TLS imports for the standard projection pass.
    let mut imports: Vec<(Item, bool)> = vec![
        (
            parse_quote!(
                use access::thread_local;
            ),
            false,
        ),
        (
            parse_quote!(
                use std::alloc::Global;
            ),
            false,
        ),
        (
            parse_quote!(
                use std::thread;
            ),
            false,
        ),
        (
            parse_quote!(
                use bump::PerThread;
            ),
            true,
        ),
        (
            parse_quote!(
                use core::alloc::{AllocError, Allocator};
            ),
            true,
        ),
        (
            parse_quote!(
                use std::sync::atomic::{AtomicUsize, Ordering};
            ),
            true,
        ),
    ];
    let mut removed = Vec::new();
    let (
        mut heap,
        mut wrapper,
        mut counter,
        mut allocator,
        mut tls,
        mut worker,
        mut main,
        mut observer,
    ) = (None, None, None, None, None, None, None, None);
    for item in &file.items {
        let remove = match item {
            Item::Use(_) => {
                let pos = imports.iter().position(|(u, _)| u == item)?;
                imports.remove(pos).1
            }
            Item::Static(s) if heap.replace(s).is_none() => true,
            Item::Struct(s) if wrapper.replace(s).is_none() => true,
            Item::Impl(i) if i.trait_.is_some() && allocator.replace(i).is_none() => true,
            Item::Impl(i) if i.trait_.is_none() && counter.replace(i).is_none() => true,
            Item::Macro(m) if tls.replace(m).is_none() => false,
            Item::Fn(f) if f.sig.ident == "main" && main.replace(f).is_none() => false,
            Item::Fn(f)
                if f.sig.ident != "main"
                    && f.sig.inputs.is_empty()
                    && worker.replace(f).is_none() =>
            {
                false
            }
            Item::Fn(f) if !f.sig.inputs.is_empty() && observer.replace(f).is_none() => false,
            _ => return None,
        };
        if remove {
            removed.push(MemoryEdit {
                range: item.span().byte_range(),
                operation: "tracked-byte-owner",
            });
        }
    }
    let (s, wrapper, i, m, worker, observer) =
        (heap?, wrapper?, counter?, tls?, worker?, observer?);
    let (store, ty, callback) = (&s.ident, &wrapper.ident, &observer.sig.ident);
    let mut record = wrapper.clone();
    if !record.attrs.iter().all(|a| {
        let syn::Meta::NameValue(n) = &a.meta else { return false };
        a.path().is_ident("doc") && matches!(&n.value,Expr::Lit(l) if l.attrs.is_empty() && matches!(l.lit,syn::Lit::Str(_)))
    }) {
        return None;
    }
    record.attrs.clear();
    let [ImplItem::Fn(inner)] = i.items.as_slice() else {
        return None;
    };
    let delegate = &inner.sig.ident;
    if !imports.is_empty()
        || record != parse_quote!(struct #ty(PerThread,AtomicUsize);)
        || *s
            != parse_quote!(#[global_allocator] static #store:#ty = #ty(PerThread,AtomicUsize::new(0));)
        || *i
            != parse_quote!(impl #ty { fn #delegate(&self)->&PerThread {
                self.1.fetch_add(1,Ordering::Relaxed);
                &self.0
            }})
    {
        return None;
    }
    forwarding(allocator?, ty, delegate, callback)?;
    let keys: syn::File = m.mac.parse_body().ok()?;
    let [Item::Static(a), Item::Static(b)] = keys.items.as_slice() else {
        return None;
    };
    let (latest, retained) = (&a.ident, &b.ident);
    let arg = binding(observer.sig.inputs.first()?)?;
    if !distinct(&[store, ty, callback, &worker.sig.ident, latest, retained])
        || !distinct(&[arg, latest])
        || !m.attrs.is_empty()
        || m.ident.is_some()
        || !m.mac.path.is_ident("thread_local")
        || keys
            != parse_quote!(static #latest:usize=0; #[uses(Global)] static #retained:Option<Box<u8>> = None;)
        || *observer != parse_quote!(fn #callback(#arg:usize) { #latest.replace(#arg); })
    {
        return None;
    }
    program(main?, worker, latest, retained)?;
    Some((removed, callback.clone()))
}

pub(in crate::crate_target::workspace) fn prepare(
    source: &mut String,
    system: &BTreeSet<String>,
) -> Result<Option<Plan>> {
    if !["access", "std", "bump"]
        .iter()
        .all(|key| system.contains(*key))
        || source.contains("__rr_")
    {
        return Ok(None);
    }
    let (shadow, ghosts) = reverse::preview_with_ranges(source)?;
    let Ok(mut file) = syn::parse_file(&shadow) else {
        return Ok(None);
    };
    if file.shebang.is_some()
        || file
            .attrs
            .iter()
            .any(|a| !a.path().is_ident("doc") && *a != parse_quote!(#![total]))
    {
        return Ok(None);
    }
    if ghosts.len() > 64 {
        return Ok(None);
    }
    // Ghost masking is the only permitted difference between this preview
    // and the original source. Each range must match a whole impl member.
    let mut last = 0;
    for ghost in &ghosts {
        if ghost.kind != "ghost-member"
            || ghost.start < last
            || source.get(last..ghost.start) != shadow.get(last..ghost.start)
        {
            return Ok(None);
        }
        last = ghost.end;
    }
    if source.get(last..) != shadow.get(last..) {
        return Ok(None);
    }
    let mut count = 0;
    for item in &mut file.items {
        if let Item::Impl(i) = item
            && i.unsafety.is_some()
        {
            i.items.retain(|member| {
                let span = member.span().byte_range();
                if matches!(member, ImplItem::Macro(_))
                    && ghosts.iter().any(|g| {
                        g.kind == "ghost-member" && g.start == span.start && g.end == span.end
                    })
                {
                    count += 1;
                    false
                } else {
                    true
                }
            });
        }
    }
    if ghosts.len() != count {
        return Ok(None);
    }
    let Some((removed, callback)) = validate(&file) else {
        return Ok(None);
    };
    let original = digest(source.as_str());
    let mut bytes = source.as_bytes().to_owned();
    for edit in &removed {
        for byte in &mut bytes[edit.range.clone()] {
            if !matches!(*byte, b'\r' | b'\n') {
                *byte = b' ';
            }
        }
    }
    *source = String::from_utf8(bytes).map_err(|_| invalid())?;
    Ok(Some(Plan {
        original,
        prepared: digest(source.as_str()),
        removed,
        ghosts,
        callback,
    }))
}
