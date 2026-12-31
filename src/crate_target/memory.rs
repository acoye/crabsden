//! Translate native raw accesses on borrowed slices and private integers.
//! Unmatched unsafe code still passes through the ordinary rejection path.
mod allocations;
mod byte_blocks;
pub(crate) mod dyn_box;
mod held;
mod linear;
mod linux_probe;
pub(crate) mod linux_process;
mod markers;
mod operations;
mod owned_buffer;
mod shared;
use crate::{Result, forward, reverse};
use serde::Serialize;
use std::{borrow::Cow, ops::Range};
use syn::{
    Block, Expr, FnArg, Ident, Item, ItemFn, Pat, Stmt, Type, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Serialize, Debug)]
pub struct MemoryEdit {
    pub range: Range<usize>,
    pub operation: &'static str,
}

type Edit = (MemoryEdit, String);

fn edit(node: &impl Spanned, operation: &'static str, text: String) -> Edit {
    (
        MemoryEdit {
            range: node.span().byte_range(),
            operation,
        },
        text,
    )
}

fn integer_name(name: &str) -> bool {
    matches!(
        name,
        "u8" | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
    )
}

fn integer(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none()
        && p.path.get_ident().is_some_and(|id| integer_name(&id.to_string())))
}

fn binding(arg: &FnArg) -> Option<&Ident> {
    let FnArg::Typed(arg) = arg else { return None };
    let Pat::Ident(p) = &*arg.pat else {
        return None;
    };
    let id = &p.ident;
    (*arg.pat == parse_quote!(#id) && arg.attrs.is_empty()).then_some(id)
}

fn local(stmt: &Stmt) -> Option<&Ident> {
    let Stmt::Local(l) = stmt else { return None };
    let Pat::Ident(p) = &l.pat else { return None };
    Some(&p.ident)
}

// For a read in a loop, check that neither the slice nor its optional
// pointer alias can be rebound or captured by an opaque scope.
struct Reads<'a> {
    slice: &'a Ident,
    pointer: Option<&'a Ident>,
    edits: Vec<Edit>,
    ambiguous: bool,
}

impl Visit<'_> for Reads<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        if self
            .pointer
            .is_some_and(|p| forward::name(id) == forward::name(p))
        {
            self.ambiguous = true;
        }
    }

    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        self.ambiguous |= forward::name(&p.ident) == forward::name(self.slice);
        visit::visit_pat_ident(self, p);
    }

    fn visit_item(&mut self, _: &Item) {
        self.ambiguous = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.ambiguous = true;
    }
    fn visit_expr_closure(&mut self, _: &syn::ExprClosure) {
        self.ambiguous = true;
    }
    fn visit_expr_async(&mut self, _: &syn::ExprAsync) {
        self.ambiguous = true;
    }

    fn visit_expr_unsafe(&mut self, node: &syn::ExprUnsafe) {
        if let Some(index) = self.checked_index(&node.block)
            && node.attrs.is_empty()
        {
            // A block returns a value. A bare indexing expression would
            // expose a borrowable place where the original made a copy.
            self.edits.push(edit(
                node,
                "slice-read",
                format!("{{{}[{index}]}}", self.slice),
            ));
        } else {
            self.ambiguous = true;
        }
    }
}

impl Reads<'_> {
    fn checked_index<'a>(&self, body: &'a Block) -> Option<&'a Ident> {
        let [Stmt::Expr(Expr::Unary(deref), None)] = body.stmts.as_slice() else {
            return None;
        };
        let Expr::MethodCall(add) = &*deref.expr else {
            return None;
        };
        let Expr::Path(arg) = add.args.first()? else {
            return None;
        };
        let index = arg.path.get_ident()?;
        let slice = self.slice;
        if forward::name(index) == forward::name(slice)
            || self
                .pointer
                .is_some_and(|p| forward::name(index) == forward::name(p))
        {
            return None;
        }
        let expected: Block = match self.pointer {
            Some(ptr) => parse_quote!({ *#ptr.add(#index) }),
            None => parse_quote!({ *#slice.as_ptr().add(#index) }),
        };
        (*body == expected).then_some(index)
    }
}

fn reads(f: &ItemFn, slice: &Ident) -> Option<Vec<Edit>> {
    let mut stmts = f.block.stmts.as_slice();
    let pointer = local(stmts.first()?).filter(|p| {
        let p = *p;
        !f.sig
            .inputs
            .iter()
            .filter_map(binding)
            .any(|arg| forward::name(p) == forward::name(arg))
            && stmts[0] == parse_quote!(let #p = #slice.as_ptr();)
    });
    let mut scan = Reads {
        slice,
        pointer,
        edits: vec![],
        ambiguous: false,
    };
    if pointer.is_some() {
        scan.edits
            .push(edit(&stmts[0], "slice-base", String::new()));
        stmts = &stmts[1..];
    }
    for stmt in stmts {
        scan.visit_stmt(stmt);
    }
    if scan.ambiguous || scan.edits.len() == usize::from(pointer.is_some()) {
        return None;
    }
    Some(scan.edits)
}

fn borrow(f: &ItemFn, slice: &Ident) -> Option<Edit> {
    let args = &f.sig.inputs;
    let first = binding(args.iter().nth(1)?)?;
    let body = &*f.block;
    if args.len() == 2
        && *body == parse_quote!({ unsafe { &mut *#slice.as_mut_ptr().add(#first) } })
    {
        return Some(edit(
            body,
            "slice-borrow",
            format!("{{&mut {slice}[{first}]}}"),
        ));
    }
    let second = binding(args.iter().nth(2)?)?;
    let ptr = local(body.stmts.first()?)?;
    if args.len() != 3
        || [slice, first, second]
            .iter()
            .any(|id| forward::name(id) == forward::name(ptr))
        || *body
            != parse_quote!({
                let #ptr = #slice.as_mut_ptr();
                unsafe { (&mut *#ptr.add(#first), &mut *#ptr.add(#second)) }
            })
    {
        return None;
    }
    // The safe API checks both bounds and distinctness. It returns the
    // references in argument order, even when the indices are descending.
    Some(edit(
        body,
        "disjoint-borrow",
        format!("{{{slice}.get_disjoint_mut([{first},{second}]).unwrap().into()}}"),
    ))
}

fn assignment(f: &ItemFn, target: &Ident, ty: &Type) -> Option<Edit> {
    let [Stmt::Expr(Expr::Unsafe(body), None)] = f.block.stmts.as_slice() else {
        return None;
    };
    let [Stmt::Expr(Expr::Assign(assign), None)] = body.block.stmts.as_slice() else {
        return None;
    };
    let Expr::Lit(literal) = &*assign.right else {
        return None;
    };
    let syn::Lit::Int(number) = &literal.lit else {
        return None;
    };
    (*f.block == parse_quote!({ unsafe { *(#target as *mut #ty) = #number } })).then(|| {
        edit(
            &f.block,
            "borrowed-write",
            format!("{{*{target}={number}}}"),
        )
    })
}

fn lower(f: &ItemFn) -> Option<Vec<Edit>> {
    let sig = &f.sig;
    if sig.abi.is_some()
        || sig.variadic.is_some()
        || sig.asyncness.is_some()
        || sig.constness.is_some()
        || sig.generics.where_clause.is_some()
    {
        return None;
    }
    let arg = sig.inputs.first()?;
    let id = binding(arg)?;
    let FnArg::Typed(arg) = arg else { return None };
    let Type::Reference(reference) = &*arg.ty else {
        return None;
    };
    for arg in sig.inputs.iter().skip(1) {
        let index = binding(arg)?;
        if *arg != parse_quote!(#index: usize) {
            return None;
        }
    }
    let mut edits = match &*reference.elem {
        Type::Slice(s)
            if reference.mutability.is_none()
                && integer(&s.elem)
                && sig.generics.params.is_empty() =>
        {
            reads(f, id)?
        }
        Type::Slice(s) if reference.mutability.is_some() => {
            let Type::Path(ty) = &*s.elem else {
                return None;
            };
            let t = ty.path.get_ident()?;
            let life = reference.lifetime.as_ref()?;
            let mut params = sig.generics.params.iter();
            let Some(syn::GenericParam::Lifetime(l)) = params.next() else {
                return None;
            };
            let Some(syn::GenericParam::Type(param)) = params.next() else {
                return None;
            };
            if ty.qself.is_some()
                || params.next().is_some()
                || l.lifetime != *life
                || param.ident != *t
                || !l.attrs.is_empty()
                || !l.bounds.is_empty()
                || !param.attrs.is_empty()
                || !param.bounds.is_empty()
                || param.default.is_some()
                || forward::name(t) == "usize"
            {
                return None;
            }
            let expected: syn::ReturnType = match sig.inputs.len() {
                2 => parse_quote!(-> &#life mut #t),
                3 => parse_quote!(-> (&#life mut #t, &#life mut #t)),
                _ => return None,
            };
            if sig.output != expected {
                return None;
            }
            vec![borrow(f, id)?]
        }
        ty if reference.mutability.is_some()
            && integer(ty)
            && sig.inputs.len() == 1
            && sig.generics.params.is_empty() =>
        {
            vec![assignment(f, id, ty)?]
        }
        _ => return None,
    };
    if let Some(keyword) = &sig.unsafety {
        if edits[0].0.range != f.block.span().byte_range()
            && !matches!(
                f.block.stmts.as_slice(),
                [Stmt::Expr(Expr::Unsafe(_), None)]
            )
        {
            return None;
        }
        edits.push(edit(keyword, "checked-signature", String::new()));
    }
    Some(edits)
}

fn inert_spans(file: &syn::File, source: &str, preview: &str) -> Option<Vec<Edit>> {
    // Preserve the ABI and raw address value. Never fabricate a reference
    // or an ownership transfer. Leave any nonempty body to normal rejection.
    if file
        .items
        .iter()
        .flat_map(forward::defined_names)
        .any(|s| matches!(s.as_str(), "usize" | "u8"))
    {
        return None;
    }
    let edits = file
        .items
        .iter()
        .filter_map(|item| {
            let Item::Fn(f) = item else { return None };
            let qualifier = f.sig.unsafety.as_ref()?;
            let body = f.block.span().byte_range();
            if !forward::validate::inert_byte_span(f)
                || source.get(body.clone())? != preview.get(body)?
            {
                return None;
            }
            Some(edit(qualifier, "inert-byte-span", String::new()))
        })
        .collect::<Vec<_>>();
    (!edits.is_empty()).then_some(edits)
}

pub(crate) fn prepare(source: &str, dialect: bool) -> Result<(Cow<'_, str>, Vec<MemoryEdit>)> {
    let unchanged = || (Cow::Borrowed(source), Vec::new());
    let pipe_only = !source.contains("unsafe");
    if dialect || (pipe_only && !(source.contains("linux") && source.contains("pipe"))) {
        return Ok(unchanged());
    }
    let preview = reverse::preview(source)?;
    let Ok(file) = syn::parse_file(&preview) else {
        return Ok(unchanged());
    };
    if file.attrs.iter().any(|a| a.path().is_ident("dialect")) {
        return Ok(unchanged());
    }
    let mut support = "";
    let mut edits = if pipe_only {
        // A pipe can be created and used without explicit descriptor closes.
        // Keep every other adapter behind the original unsafe-source gate.
        let Some(changes) = linux_process::adapt(source, &preview, &file) else {
            return Ok(unchanged());
        };
        support = linux_process::SUPPORT;
        changes
    } else if let Some(changes) = dyn_box::adapt(source, &preview, &file) {
        changes
    } else if let Some(changes) = allocations::adapt(source, &preview, &file) {
        support = allocations::SUPPORT;
        changes
    } else if let Some(changes) = byte_blocks::adapt(source, &file) {
        support = byte_blocks::SUPPORT;
        changes
    } else if let Some(changes) = held::adapt(source, &preview, &file) {
        changes
    } else if let Some(changes) = owned_buffer::adapt(source, &preview, &file) {
        changes
    } else if let Some(prepared) = markers::prepare(source, &preview, &file) {
        return Ok(prepared);
    } else if let Some(changes) = linux_probe::adapt(source, &preview, &file) {
        support = linux_probe::SUPPORT;
        changes
    } else if let Some(changes) = linux_process::adapt(source, &preview, &file) {
        support = linux_process::SUPPORT;
        changes
    } else if let Some(changes) = operations::adapt(&file.items) {
        changes
    } else if let Some(changes) = linear::adapt(&file.items) {
        changes
    } else if let Some(changes) = inert_spans(&file, source, &preview) {
        changes
    } else {
        if file.items.iter().any(|i| {
            if let Item::Macro(m) = i {
                // A masked proof import is a placeholder item. The normal
                // projection must still validate its exact grammar site.
                let at = m.mac.path.span().byte_range().start;
                return !m.mac.path.is_ident("X") || !source[at..].starts_with("ghost");
            }
            !matches!(i, Item::Fn(_) | Item::Mod(_))
                || forward::defined_names(i).iter().any(|s| integer_name(s))
        }) {
            return Ok(unchanged());
        }
        file.items
            .iter()
            .filter_map(|item| match item {
                Item::Fn(f) => lower(f),
                _ => None,
            })
            .flatten()
            .collect()
    };
    if edits.is_empty() {
        return Ok(unchanged());
    }
    // Keep every original proof coordinate. Never consume a masked proof
    // or an unrelated operation as part of a recognized expression.
    edits.sort_by_key(|(e, _)| e.range.start);
    let mut out = String::new();
    let mut last = 0;
    let mut report = vec![];
    for (change, replacement) in edits {
        let r = change.range.clone();
        let original = &source[r.clone()];
        let lines = original.matches('\n').count();
        if last > r.start || original != &preview[r.clone()] || replacement.len() + lines > r.len()
        {
            return Ok(unchanged());
        }
        out.push_str(&source[last..r.start]);
        out.push_str(&replacement);
        out.extend(std::iter::repeat_n('\n', lines));
        out.extend(std::iter::repeat_n(
            ' ',
            r.len() - replacement.len() - lines,
        ));
        last = r.end;
        report.push(change);
    }
    out.push_str(&source[last..]);
    out.push_str(support);
    Ok((Cow::Owned(out), report))
}
