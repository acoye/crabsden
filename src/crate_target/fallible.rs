//! Recoverable heap operations in closed private code. Stable Rust has no
//! fallible BTree insertion. Keep sorted entries in the very Vec we reserve.
//! Do not expose this representation through a public signature or layout query.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
};
use std::{collections::BTreeSet, ops::Range};
use syn::{
    Expr, Item, Pat, Type, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

const TREES: &str = r#"
mod __rr_ordered {
    pub struct BTreeMap<K, V>(Vec<(K, V)>);
    impl<K: Ord, V> BTreeMap<K, V> {
        pub fn new() -> Self { Self(Vec::new()) }
        pub fn get<Q: Ord + ?Sized>(&self, key: &Q) -> Option<&V>
        where K: ::std::borrow::Borrow<Q> {
            let at = self.0.binary_search_by(|(k, _)| k.borrow().cmp(key)).ok()?;
            Some(&self.0[at].1)
        }
        pub fn try_put(&mut self, key: K, value: V) -> Result<Option<V>, (K, V)> {
            match self.0.binary_search_by(|(k, _)| k.cmp(&key)) {
                Ok(at) => Ok(Some(::std::mem::replace(&mut self.0[at].1, value))),
                Err(at) => {
                    if self.0.try_reserve(1).is_err() {
                        return Err((key, value));
                    }
                    self.0.insert(at, (key, value));
                    Ok(None)
                }
            }
        }
    }
    pub struct BTreeSet<K>(BTreeMap<K, ()>);
    impl<K: Ord> BTreeSet<K> {
        pub fn new() -> Self { Self(BTreeMap::new()) }
        pub fn contains<Q: Ord + ?Sized>(&self, key: &Q) -> bool
        where K: ::std::borrow::Borrow<Q> {
            self.0.get(key).is_some()
        }
        pub fn try_put(&mut self, key: K) -> Result<bool, K> {
            match self.0.try_put(key, ()) {
                Ok(old) => Ok(old.is_none()),
                Err((key, _)) => Err(key),
            }
        }
    }
}
"#;

// Only an immediate match moving the payload out of a successful box sees
// this temporary. No conversion to Box or boxed slice can allocate again.
const SINGLE: &str = r#"
fn __rr_single<T>(value: T, _: ()) -> Result<Vec<T>, T> {
    let mut slot = Vec::new();
    if slot.try_reserve_exact(1).is_err() {
        return Err(value);
    }
    slot.push(value);
    Ok(slot)
}
"#;

type Edit = (Range<usize>, String);

#[derive(Default)]
struct Plan {
    edits: Vec<Edit>,
    functions: BTreeSet<String>,
    trees: BTreeSet<String>,
    global: bool,
    boxes: usize,
    puts: usize,
    invalid: bool,
}

fn reserved(id: &str) -> bool {
    matches!(
        id,
        "std"
            | "Global"
            | "Box"
            | "Vec"
            | "String"
            | "BTreeMap"
            | "BTreeSet"
            | "Ok"
            | "Err"
            | "Some"
            | "None"
            | "Option"
            | "Result"
    )
}

impl Plan {
    fn imports(&mut self, item: &Item) -> Option<()> {
        let Item::Use(u) = item else { return None };
        if *u
            == parse_quote!(
                use std::alloc::Global;
            )
            && !self.global
        {
            self.global = true;
        } else {
            let ids = forward::defined_names(item);
            if ids.is_empty()
                || ids.len() > 2
                || ids.iter().any(|id| {
                    !matches!(id.as_str(), "BTreeMap" | "BTreeSet")
                        || !self.trees.insert(id.clone())
                })
            {
                return None;
            }
            let ids = ids
                .iter()
                .map(|n| syn::parse_str::<syn::Ident>(n))
                .collect::<syn::Result<Vec<_>>>()
                .ok()?;
            let first = &ids[0];
            if *u != parse_quote!(use std::collections::{#(#ids),*};)
                && *u != parse_quote!(use std::collections::#first;)
            {
                return None;
            }
        }
        self.edits.push((u.span().byte_range(), String::new()));
        Some(())
    }

    fn boxed(&mut self, m: &syn::ExprMatch) -> Option<()> {
        let Expr::Call(call) = &*m.expr else {
            return None;
        };
        if *call.func != parse_quote!(Box::try_new_in)
            || !self.global
            || !call.attrs.is_empty()
            || call.args.len() != 2
            || call.args[1] != parse_quote!(Global)
        {
            return None;
        }
        let [ok, err] = m.arms.as_slice() else {
            return None;
        };
        let Pat::TupleStruct(pat) = &ok.pat else {
            return None;
        };
        let Pat::Ident(id) = pat.elems.first()? else {
            return None;
        };
        let slot = &id.ident;
        if ok.guard.is_some()
            || err.guard.is_some()
            || !ok.attrs.is_empty()
            || !err.attrs.is_empty()
            || ok.pat != parse_quote!(Ok(#slot))
            || *ok.body != parse_quote!(*#slot)
            || !matches!(&err.pat,Pat::TupleStruct(p) if p.path.is_ident("Err") && p.elems.len()==1)
        {
            return None;
        }
        self.edits
            .push((call.func.span().byte_range(), "__rr_single".into()));
        self.edits
            .push((call.args[1].span().byte_range(), "()".into()));
        self.edits.push((
            ok.body.span().byte_range(),
            format!("{slot}.into_iter().next().unwrap()"),
        ));
        self.boxes += 1;
        self.visit_expr(&call.args[0]);
        for arm in &m.arms {
            self.visit_arm(arm);
        }
        Some(())
    }
}

impl Visit<'_> for Plan {
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.invalid |= !a.path().is_ident("doc");
    }
    fn visit_item(&mut self, _: &Item) {
        self.invalid = true;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.invalid = true;
    }
    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        self.invalid |= reserved(&name(&p.ident));
        visit::visit_pat_ident(self, p);
    }
    fn visit_type(&mut self, ty: &Type) {
        self.invalid |= !matches!(ty, Type::Path(_) | Type::Tuple(_) | Type::Reference(_));
        visit::visit_type(self, ty);
    }
    fn visit_type_path(&mut self, ty: &syn::TypePath) {
        self.invalid |= ty.qself.is_some()
            || ty.path.leading_colon.is_some()
            || ty.path.segments.len() != 1
            || !matches!(
                name(&ty.path.segments[0].ident).as_str(),
                "BTreeMap"
                    | "BTreeSet"
                    | "Box"
                    | "Vec"
                    | "String"
                    | "Result"
                    | "Option"
                    | "bool"
                    | "char"
                    | "str"
                    | "u8"
                    | "u16"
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
            );
        visit::visit_type_path(self, ty);
    }
    fn visit_expr(&mut self, e: &Expr) {
        if let Expr::Match(m) = e
            && self.boxed(m).is_some()
        {
            return;
        }
        self.invalid |= !matches!(
            e,
            Expr::Path(_)
                | Expr::Call(_)
                | Expr::MethodCall(_)
                | Expr::Block(_)
                | Expr::Match(_)
                | Expr::If(_)
                | Expr::Let(_)
                | Expr::Binary(_)
                | Expr::Unary(_)
                | Expr::Lit(_)
                | Expr::Tuple(_)
                | Expr::Reference(_)
                | Expr::Return(_)
                | Expr::Assign(_)
                | Expr::Paren(_)
        );
        visit::visit_expr(self, e);
    }
    fn visit_expr_path(&mut self, p: &syn::ExprPath) {
        self.invalid |= p.qself.is_some()
            || !(p.path.get_ident().is_some_and(|id| id != "Global")
                || *p == parse_quote!(usize::MAX)
                || *p == parse_quote!(Vec::new)
                || *p == parse_quote!(String::new)
                || *p == parse_quote!(BTreeMap::new)
                || *p == parse_quote!(BTreeSet::new));
    }
    fn visit_expr_call(&mut self, c: &syn::ExprCall) {
        self.invalid |= !matches!(&*c.func,Expr::Path(p) if p.path.get_ident().is_none_or(|id|
            matches!(name(id).as_str(),"Ok"|"Err"|"Some") || self.functions.contains(&name(id))));
        visit::visit_expr_call(self, c);
    }
    fn visit_expr_method_call(&mut self, c: &syn::ExprMethodCall) {
        if c.turbofish.is_some() {
            self.invalid = true;
        }
        match name(&c.method).as_str() {
            "try_put" => self.puts += 1,
            "try_push" | "contains" | "get" | "is_some" | "is_none" => (),
            "is_ok" | "is_err" if matches!(&*c.receiver,Expr::MethodCall(r) if r.method=="try_reserve" && r.turbofish.is_none()) =>
            {
                // A native reservation error has a different type. Only
                // permit direct status tests that cannot observe the payload.
                let Expr::MethodCall(r) = &*c.receiver else {
                    return;
                };
                visit::visit_expr_method_call(self, r);
                self.invalid |= !c.args.is_empty();
                return;
            }
            "is_ok" | "is_err" => (),
            _ => self.invalid = true,
        }
        visit::visit_expr_method_call(self, c);
    }
}

fn plan(file: &syn::File) -> Option<Plan> {
    let mut plan = Plan::default();
    for a in &file.attrs {
        plan.visit_attribute(a);
    }
    for item in &file.items {
        match item {
            Item::Use(_) => plan.imports(item)?,
            Item::Fn(f)
                if matches!(f.vis, syn::Visibility::Inherited)
                    && f.sig.generics.params.is_empty()
                    && f.sig.generics.where_clause.is_none()
                    && f.sig.abi.is_none()
                    && f.sig.asyncness.is_none()
                    && f.sig.constness.is_none()
                    && !reserved(&name(&f.sig.ident)) =>
            {
                plan.functions.insert(name(&f.sig.ident));
            }
            _ => return None,
        }
    }
    for item in &file.items {
        if let Item::Fn(f) = item {
            plan.visit_item_fn(f);
        }
    }
    (!plan.invalid
        && (plan.boxes > 0) == plan.global
        && (plan.puts > 0) != plan.trees.is_empty()
        && plan.boxes + plan.puts > 0)
        .then_some(plan)
}

// Strip the checked imports before the existing vector pass. Add support
// afterwards, so generated implementation details never affect resolution.
pub(super) fn prepare(rust: &mut String) -> Result<(usize, String)> {
    if (!rust.contains("try_put") && !rust.contains("try_new_in")) || rust.contains("__rr_") {
        return Ok((0, String::new()));
    }
    let Some(mut plan) = plan(&forward::parse(rust)?) else {
        return Ok((0, String::new()));
    };
    if plan.edits.len() > 1024 {
        return Err(Diagnostic::new(
            "collection",
            "too many fallible operations",
        ));
    }
    plan.edits.sort_unstable_by_key(|e| e.0.start);
    let mut output = String::new();
    let mut offset = 0;
    for (range, replacement) in plan.edits {
        output.push_str(
            rust.get(offset..range.start)
                .ok_or_else(|| Diagnostic::new("collection", "overlapping fallible operations"))?,
        );
        output.push_str(&replacement);
        offset = range.end;
    }
    output.push_str(&rust[offset..]);
    *rust = output;
    let mut support = String::new();
    if plan.global {
        support.push_str(SINGLE);
    }
    if !plan.trees.is_empty() {
        support.push_str(TREES);
        for id in plan.trees {
            support.push_str(&format!("use __rr_ordered::{id};\n"));
        }
    }
    Ok((plan.boxes + plan.puts, support))
}
