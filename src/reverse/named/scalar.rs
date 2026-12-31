//! A scalar policy is a type argument, never a slice element. Each original
//! method lives in a block-local trait impl on the scalar itself. This keeps
//! receiver identity and ordinary dispatch outside that block unchanged.
use super::{Plan, erasure};
use crate::forward::name;
use proc_macro2::{Delimiter, TokenTree};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, Ident, ImplItem, Item, Pat, Token, UseTree,
    parse::Parser,
    parse_quote,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

type Edit = (usize, usize, String);
const EQ: &str = "LooseEq";
const ORD: &str = "LooseOrd";
const PART: &str = "LoosePartialOrd";

fn primitive(id: &str) -> bool {
    matches!(
        id,
        "u8" | "i8" | "u16" | "i16" | "u32" | "i32" | "u64" | "i64" | "f32" | "f64"
    )
}

#[derive(Default)]
struct Witness {
    ty: String,
    traits: BTreeSet<String>,
}

fn imports(u: &syn::ItemUse) -> Option<BTreeSet<String>> {
    if !u.attrs.is_empty()
        || u.leading_colon.is_some()
        || !matches!(u.vis, syn::Visibility::Inherited)
    {
        return None;
    }
    let mut tree = &u.tree;
    for id in ["std", "lang", "rust"] {
        let UseTree::Path(p) = tree else { return None };
        if p.ident != id {
            return None;
        }
        tree = &p.tree;
    }
    let mut traits = BTreeSet::new();
    let mut add = |leaf: &UseTree| {
        let UseTree::Name(n) = leaf else { return None };
        let id = name(&n.ident);
        (matches!(id.as_str(), EQ | ORD | PART) && traits.insert(id)).then_some(())
    };
    if let UseTree::Group(g) = tree {
        for leaf in &g.items {
            add(leaf)?;
        }
    } else {
        add(tree)?;
    }
    Some(traits)
}

pub(super) fn project(
    plan: &mut Plan<'_>,
    items: &[TokenTree],
    edits: &mut Vec<Edit>,
) -> Option<(syn::File, String)> {
    if plan.source.contains("__rr_") || plan.source.contains("__Rr") {
        return None;
    }
    let mut masked = plan.preview.clone();
    let mut witnesses = BTreeMap::<String, Witness>::new();
    let mut headers = BTreeSet::new();
    for window in items.windows(7) {
        use TokenTree::{Group, Ident as Id};
        let [
            Id(start),
            Id(tr),
            Id(for_),
            Id(ty),
            Id(as_),
            Id(w),
            Group(body),
        ] = window
        else {
            continue;
        };
        if start != "impl" || for_ != "for" || as_ != "as" || body.delimiter() != Delimiter::Brace {
            continue;
        }
        let kind = tr.to_string();
        let scalar = ty.to_string();
        let id = w.to_string();
        if !matches!(kind.as_str(), EQ | ORD | PART)
            || !primitive(&scalar)
            || id.starts_with("r#")
            || primitive(&id)
            || matches!(
                id.as_str(),
                EQ | ORD
                    | PART
                    | "std"
                    | "Ord"
                    | "Ordering"
                    | "Some"
                    | "Option"
                    | "None"
                    | "PartialOrd"
                    | "Self"
            )
        {
            return None;
        }
        let entry = witnesses.entry(id).or_insert_with(|| Witness {
            ty: scalar.clone(),
            ..Witness::default()
        });
        if entry.ty != scalar || !entry.traits.insert(kind) {
            return None;
        }
        headers.insert(start.span().byte_range().start);
        let range = ty.span().byte_range().start..as_.span().byte_range().end;
        if plan.source.as_bytes()[range.clone()] != plan.preview[range.clone()] {
            return None;
        }
        masked[range.clone()].fill(b' ');
        plan.erasures
            .push(erasure("named-scalar", range.start, range.end));
    }
    if witnesses.is_empty() {
        return None;
    }
    let file = syn::parse_file(str::from_utf8(&masked).ok()?).ok()?;
    if !file
        .attrs
        .iter()
        .all(|a| a.path().is_ident("doc") || a.path().is_ident("total"))
    {
        return None;
    }
    let mut imported = BTreeSet::new();
    let mut ordering = false;
    let mut calls = Calls {
        witnesses: &witnesses,
        dispatchers: BTreeMap::new(),
        valid: true,
    };
    for item in &file.items {
        match item {
            Item::Use(_)
                if *item
                    == parse_quote!(
                        use std::cmp::Ordering;
                    )
                    && !ordering =>
            {
                ordering = true
            }
            Item::Use(u) => {
                let set = imports(u)?;
                if set.is_empty() || !set.is_disjoint(&imported) {
                    return None;
                }
                imported.extend(set);
                let r = u.span().byte_range();
                edits.push((r.start, r.end, String::new()));
            }
            Item::Impl(i) if headers.remove(&i.impl_token.span.byte_range().start) => {
                let syn::Type::Path(p) = &*i.self_ty else {
                    return None;
                };
                let id = name(p.path.get_ident()?);
                implementation(i, &witnesses.get(&id)?.ty, edits)?;
            }
            Item::Fn(f) if !f.sig.generics.params.is_empty() => {
                let body = f.block.span().byte_range();
                if plan.source.as_bytes()[body.clone()] != plan.preview[body] {
                    return None;
                }
                let tr = dispatcher(f, edits)?;
                if calls.dispatchers.insert(name(&f.sig.ident), tr).is_some() {
                    return None;
                }
            }
            Item::Fn(f) if f.attrs.iter().all(|a| a.path().is_ident("doc")) => {}
            Item::Static(s) if matches!(s.mutability, syn::StaticMutability::None) => {}
            _ => return None,
        }
    }
    if !headers.is_empty()
        || !ordering
        || calls.dispatchers.is_empty()
        || !calls.dispatchers.values().all(|k| imported.contains(*k))
    {
        return None;
    }
    let mut support = String::new();
    for (id, w) in &witnesses {
        if !w.traits.is_subset(&imported)
            || (w.ty.starts_with('f')
                && w.traits.contains(ORD)
                && !(w.traits.contains(EQ) && w.traits.contains(PART)))
        {
            return None;
        }
        support.push_str(&format!("\nstruct {id};\n"));
    }
    for kind in imported {
        support.push_str(&policy(&kind));
    }
    for item in &file.items {
        match item {
            Item::Fn(f) if f.sig.generics.params.is_empty() => calls.visit_item_fn(f),
            Item::Static(s) => calls.visit_item_static(s),
            Item::Impl(i) => {
                for member in &i.items {
                    if let ImplItem::Fn(m) = member {
                        calls.visit_block(&m.block);
                    }
                }
            }
            _ => {}
        }
    }
    calls.valid.then_some((file, support))
}

fn names(kind: &str) -> (&'static str, &'static str) {
    if kind == ORD {
        ("cmp", "Ordering")
    } else {
        ("partial_cmp", "Option<Ordering>")
    }
}

fn policy(kind: &str) -> String {
    if kind == EQ {
        return "\n#[allow(dead_code)] trait LooseEq {}\n".into();
    }
    let (method, out) = names(kind);
    let law = if kind == ORD { "Ord" } else { "PartialOrd" };
    format!(
        "
trait {kind} {{
    type Scalar;
    fn __rr_pair(a: &Self::Scalar, b: &Self::Scalar) -> {out};
}}
impl<T: ::std::cmp::{law}> {kind} for T {{
    type Scalar = T;
    fn __rr_pair(a: &T, b: &T) -> {out} {{ ::std::cmp::{law}::{method}(a, b) }}
}}
"
    )
}

fn implementation(i: &syn::ItemImpl, scalar: &str, edits: &mut Vec<Edit>) -> Option<()> {
    if !i.attrs.iter().all(|a| a.path().is_ident("doc"))
        || i.unsafety.is_some()
        || i.defaultness.is_some()
        || i.generics != syn::Generics::default()
    {
        return None;
    }
    let (negative, path, _) = i.trait_.as_ref()?;
    if negative.is_some() {
        return None;
    }
    let kind = path.get_ident()?.to_string();
    if kind == EQ {
        return i.items.is_empty().then_some(());
    }
    let [ImplItem::Fn(f)] = i.items.as_slice() else {
        return None;
    };
    let Some(syn::FnArg::Typed(other)) = f.sig.inputs.last() else {
        return None;
    };
    let Pat::Ident(p) = &*other.pat else {
        return None;
    };
    let (method, out) = names(&kind);
    let sig = syn::parse_str::<syn::Signature>(&format!(
        "fn {method}(&self, {}: &{scalar}) -> {out}",
        p.ident
    ))
    .ok()?;
    if f.sig != sig
        || !f.attrs.is_empty()
        || !matches!(f.vis, syn::Visibility::Inherited)
        || f.defaultness.is_some()
    {
        return None;
    }
    let start = i.brace_token.span.open().byte_range().end;
    let end = i.brace_token.span.close().byte_range().start;
    edits.push((
        start,
        start,
        format!(
            "
        type Scalar = {scalar};
        fn __rr_pair(__rr_a: &{scalar}, __rr_b: &{scalar}) -> {out} {{
            trait __RrCompare {{ fn {method}(&self, other: &{scalar}) -> {out}; }}
            impl __RrCompare for {scalar} {{
    "
        ),
    ));
    edits.push((
        end,
        end,
        format!(
            "
            }}
            <{scalar} as __RrCompare>::{method}(__rr_a, __rr_b)
        }}
    "
        ),
    ));
    Some(())
}

fn dispatcher(f: &syn::ItemFn, edits: &mut Vec<Edit>) -> Option<&'static str> {
    let parameter = &f.sig.generics.type_params().next()?.ident;
    let [syn::FnArg::Typed(a), syn::FnArg::Typed(b)] = f.sig.inputs.iter().collect::<Vec<_>>()[..]
    else {
        return None;
    };
    let (Pat::Ident(a), Pat::Ident(b)) = (&*a.pat, &*b.pat) else {
        return None;
    };
    let (left, right, id) = (&a.ident, &b.ident, &f.sig.ident);
    for kind in [ORD, PART] {
        let (method, out) = names(kind);
        let signature = format!(
            "fn {id}<{parameter}: {kind}>({left}: &[{parameter}], {right}: &[{parameter}]) -> {out}"
        );
        let expected = syn::parse_str::<syn::ItemFn>(&format!(
            "{signature} {{ {kind}::{method}(&{left}, &{right}) }}"
        ))
        .ok()?;
        if *f != expected {
            continue;
        }
        for input in &f.sig.inputs {
            let syn::FnArg::Typed(arg) = input else {
                return None;
            };
            let syn::Type::Reference(r) = &*arg.ty else {
                return None;
            };
            let syn::Type::Slice(s) = &*r.elem else {
                return None;
            };
            let at = s.elem.span().byte_range().end;
            edits.push((at, at, "::Scalar".into()));
        }
        let range = f.block.span().byte_range();
        let tie = if kind == ORD {
            "::std::cmp::Ordering::Equal"
        } else {
            "::std::option::Option::Some(::std::cmp::Ordering::Equal)"
        };
        let lengths = format!("::std::cmp::Ord::cmp(&{left}.len(), &{right}.len())");
        let fallback = if kind == ORD {
            lengths
        } else {
            format!("::std::option::Option::Some({lengths})")
        };
        // Compare even equal-valued pairs. None is a terminal result, not a tie.
        edits.push((
            range.start,
            range.end,
            format!(
                "{{
            {left}.iter().zip({right}.iter())
                .map(|(__rr_a,__rr_b)| <{parameter} as {kind}>::__rr_pair(__rr_a,__rr_b))
                .find(|__rr_result| *__rr_result != {tie})
                .unwrap_or_else(|| {fallback})
        }}"
            ),
        ));
        return Some(kind);
    }
    None
}

// Witness names are allowed only as explicit arguments of verified helpers.
// Visit assertion arguments too, since Rust's syntax tree stores them as tokens.
struct Calls<'a> {
    witnesses: &'a BTreeMap<String, Witness>,
    dispatchers: BTreeMap<String, &'static str>,
    valid: bool,
}

impl<'a> Visit<'a> for Calls<'_> {
    fn visit_ident(&mut self, id: &'a Ident) {
        let s = name(id);
        self.valid &= !self.witnesses.contains_key(&s)
            && !self.dispatchers.contains_key(&s)
            && !matches!(s.as_str(), EQ | PART | ORD | "Self");
    }
    fn visit_item(&mut self, _: &'a Item) {
        self.valid = false;
    }
    fn visit_attribute(&mut self, a: &'a syn::Attribute) {
        self.valid &= a.path().is_ident("doc");
    }
    fn visit_expr_method_call(&mut self, call: &'a syn::ExprMethodCall) {
        self.valid &= !matches!(name(&call.method).as_str(), "cmp" | "partial_cmp");
        visit::visit_expr_method_call(self, call);
    }
    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && p.attrs.is_empty()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 1
            && call.args.len() == 2
            && let Some(kind) = self.dispatchers.get(&name(&p.path.segments[0].ident))
            && let syn::PathArguments::AngleBracketed(args) = &p.path.segments[0].arguments
            && args.args.len() == 1
            && let Some(syn::GenericArgument::Type(syn::Type::Path(ty))) = args.args.first()
            && ty.qself.is_none()
            && let Some(id) = ty.path.get_ident()
        {
            let id = name(id);
            self.valid &= primitive(&id)
                || self
                    .witnesses
                    .get(&id)
                    .is_some_and(|w| w.traits.contains(*kind));
            for arg in &call.args {
                self.visit_expr(arg);
            }
            return;
        }
        visit::visit_expr_call(self, call);
    }
    fn visit_macro(&mut self, m: &'a syn::Macro) {
        if ["assert", "assert_eq", "assert_ne"]
            .iter()
            .any(|id| m.path.is_ident(id))
            && let Ok(args) =
                Punctuated::<Expr, Token![,]>::parse_terminated.parse2(m.tokens.clone())
        {
            for arg in &args {
                self.visit_expr(arg);
            }
        } else {
            self.valid = false;
        }
    }
}
