//! Native file residuals in a foreign-error slice. Track only concrete
//! signatures, unshadowed bindings and exact inherent mutable receivers.
use super::*;
use std::collections::BTreeMap;
use syn::{ExprMethodCall, FnArg, ImplItem, Pat, Signature, Stmt, parse_quote};

#[derive(Default)]
pub(super) struct Native {
    enabled: bool,
    pub(super) zip: Option<(Ident, Ident)>,
    producers: BTreeSet<String>,
    pub(super) implementations: BTreeSet<Id>,
    methods: BTreeMap<String, String>,
    receivers: BTreeMap<String, String>,
    pub(super) files: BTreeSet<String>,
    readers: BTreeSet<String>,
}

fn plain(expr: &Expr) -> Option<String> {
    let Expr::Path(p) = expr else { return None };
    if p.qself.is_some() || !p.attrs.is_empty() {
        return None;
    }
    p.path.get_ident().map(name)
}

fn binding(pat: &Pat) -> Option<&Ident> {
    let Pat::Ident(i) = pat else { return None };
    (i.attrs.is_empty() && i.subpat.is_none() && i.by_ref.is_none() && i.mutability.is_none())
        .then_some(&i.ident)
}

fn nominal(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    let id = &p.path.segments.last()?.ident;
    (*ty == parse_quote!(crate::#id)).then(|| name(id))
}

impl Native {
    pub(super) fn new(
        index: &Index<'_>,
        closure: &Closure,
        error: &Ident,
        source: &Ident,
        evidence: &mut ErrorParameter,
    ) -> Result<Self> {
        if !(closure.filesystem || closure.zip) || error != source {
            return Ok(Self::default());
        }
        let mut plan = Self {
            enabled: true,
            zip: if closure.zip {
                Some(crate::modules::slice::zip::payload(evidence).ok_or_else(unsupported)?)
            } else {
                None
            },
            ..Self::default()
        };
        for (id, item) in &closure.items {
            match item {
                Item::Fn(f)
                    if f.sig.output == parse_quote!(-> ::std::io::Result<::std::fs::File>)
                        && f.sig.asyncness.is_none()
                        && f.sig.generics.params.is_empty() =>
                {
                    plan.producers.insert(name(&f.sig.ident));
                }
                Item::Impl(i)
                    if i.items
                        .iter()
                        .any(|m| matches!(m,ImplItem::Fn(f) if result_error(&f.sig,error))) =>
                {
                    let owner = nominal(&i.self_ty).ok_or_else(unsupported)?;
                    if i.trait_.is_some()
                        || !i.generics.params.is_empty()
                        || i.generics.where_clause.is_some()
                    {
                        return Err(unsupported());
                    }
                    let (declaration, _) = closure.items.iter().find(|(_, v)| {
                        matches!(v,Item::Struct(s) if name(&s.ident)==owner && s.generics.params.is_empty())
                    }).ok_or_else(unsupported)?;
                    for m in &i.items {
                        let ImplItem::Fn(f) = m else {
                            return Err(unsupported());
                        };
                        let sig = &f.sig;
                        if !result_error(sig, error)
                            || sig.asyncness.is_some()
                            || sig.unsafety.is_some()
                            || sig.abi.is_some()
                            || sig.constness.is_some()
                            || sig.variadic.is_some()
                            || !sig.generics.params.is_empty()
                            || sig.generics.where_clause.is_some()
                            || !matches!(sig.inputs.first(),Some(r) if *r==parse_quote!(&mut self))
                            || reserved(&sig.ident)
                            || plan
                                .methods
                                .insert(name(&sig.ident), owner.clone())
                                .is_some()
                        {
                            return Err(unsupported());
                        }
                        evidence.functions.push(format!(
                            "{}::{owner}::{}",
                            label(&declaration.0),
                            name(&sig.ident)
                        ));
                    }
                    plan.implementations.insert(id.clone());
                }
                _ => {}
            }
        }
        // An imported extension could displace a standard method before
        // autoref. All external imports have already passed the slice guard.
        #[derive(Default)]
        struct Conflicts(bool);
        impl Visit<'_> for Conflicts {
            fn visit_trait_item_fn(&mut self, f: &syn::TraitItemFn) {
                self.0 |= matches!(
                    name(&f.sig.ident).as_str(),
                    "take" | "read_to_end" | "metadata" | "into"
                );
                visit::visit_trait_item_fn(self, f);
            }
        }
        let mut conflicts = Conflicts::default();
        for item in index.graph.modules.values().flat_map(|m| &m.items) {
            conflicts.visit_item(item);
        }
        if conflicts.0 {
            return Err(unsupported());
        }
        Ok(plan)
    }

    pub(super) fn clear(&mut self) {
        self.receivers.clear();
        self.files.clear();
        self.readers.clear();
    }
    pub(super) fn host(&self, arg: &FnArg) -> bool {
        if let Some((param, _)) = &self.zip
            && *arg == parse_quote!(__crabsden_zip: impl crate::CrabsdenZip<#param>)
        {
            return true;
        }
        self.enabled
            && (*arg == parse_quote!(__crabsden_fs: impl crate::CrabsdenFilesystem)
                || *arg == parse_quote!(__crabsden_fs: impl crate::CrabsdenDirectory))
    }
    pub(super) fn verified_input(&self, arg: &FnArg) -> bool {
        self.enabled
            && matches!(arg,FnArg::Typed(a) if binding(&a.pat).is_some_and(|id|!reserved(id) && !matches!(name(id).as_str(),"Ok"|"Err")) && *a.ty==parse_quote!(impl ::std::io::Read))
    }
    pub(super) fn enter(&mut self, sig: &Signature) {
        if !self.enabled {
            return;
        }
        for arg in &sig.inputs {
            if let FnArg::Typed(a) = arg
                && let Some(id) = binding(&a.pat)
            {
                if *a.ty == parse_quote!(impl ::std::io::Read) {
                    self.readers.insert(name(id));
                } else if let Type::Reference(r) = &*a.ty
                    && r.mutability.is_some()
                    && let Some(owner) = nominal(&r.elem)
                    && self.methods.values().any(|v| *v == owner)
                {
                    self.receivers.insert(name(id), owner);
                }
            }
        }
    }
    pub(super) fn method(&self, id: &Ident) -> bool {
        self.methods.contains_key(&name(id))
    }
    pub(super) fn shadow(&self, id: &Ident) -> bool {
        let key = name(id);
        self.files.contains(&key)
            || self.readers.contains(&key)
            || self.receivers.contains_key(&key)
    }
    pub(super) fn inherent(&self, m: &ExprMethodCall) -> bool {
        m.turbofish.is_none()
            && m.attrs.is_empty()
            && self.methods.get(&name(&m.method)).is_some_and(|owner| {
                plain(&m.receiver).is_some_and(|key| self.receivers.get(&key) == Some(owner))
            })
    }
    pub(super) fn producer(&self, expr: &Expr) -> bool {
        matches!(expr,Expr::Call(c) if c.attrs.is_empty() &&
            matches!(&*c.func,Expr::Path(p) if p.qself.is_none() && local(&p.path,&self.producers)
                && p.path.segments.iter().all(|s|s.arguments.is_none())))
    }
    pub(super) fn local(&mut self, l: &syn::Local) {
        if let Some(id) = self.file_local(l) {
            self.files.insert(id);
        }
    }
    pub(super) fn file_local(&self, l: &syn::Local) -> Option<String> {
        if let Pat::Ident(p) = &l.pat
            && p.attrs.is_empty()
            && p.by_ref.is_none()
            && p.subpat.is_none()
            && (p.mutability.is_none() || self.zip.is_some())
            && let Some(init) = &l.init
            && init.diverge.is_none()
            && let Expr::Try(t) = &*init.expr
            && self.producer(&t.expr)
        {
            return Some(name(&p.ident));
        }
        None
    }
    // Only the archive protocol emits these reserved names. The host pass
    // rejects collisions in the original code before specializing errors.
    pub(super) fn zip_residual(&self, expr: &Expr) -> Option<&Ident> {
        let (_, variant) = self.zip.as_ref()?;
        let Expr::MethodCall(m) = expr else {
            return None;
        };
        (m.args.len() == 1
            && m.turbofish.is_none()
            && m.attrs.is_empty()
            && matches!(
                name(&m.method).as_str(),
                "crabsden_zip_open" | "crabsden_zip_raw" | "crabsden_zip_index"
            ))
        .then_some(variant)
    }
    pub(super) fn io_call(&self, expr: &Expr) -> bool {
        if self.producer(expr) {
            return true;
        }
        let Expr::MethodCall(m) = expr else {
            return false;
        };
        if m.turbofish.is_some() || !m.attrs.is_empty() {
            return false;
        }
        match (name(&m.method).as_str(), m.args.len()) {
            ("crabsden_zip_read_to_end", 1) => self.zip.is_some(),
            ("metadata", 0) => plain(&m.receiver).is_some_and(|id| self.files.contains(&id)),
            ("read_to_end", 1) => matches!(&*m.receiver,Expr::MethodCall(take)
                if take.method=="take" && take.args.len()==1 && take.turbofish.is_none()
                && plain(&take.receiver).is_some_and(|id|self.readers.contains(&id))),
            _ => false,
        }
    }
}

impl Uses<'_> {
    pub(super) fn io_match(&mut self, m: &syn::ExprMatch) {
        self.visit_expr(&m.expr);
        for arm in &m.arms {
            self.visit_pat(&arm.pat);
            // Only a direct return fixes the target of Into to the
            // enclosing Result's error. Never infer it through another ?.
            if arm.guard.is_none()
                && let Pat::TupleStruct(p) = &arm.pat
                && p.qself.is_none()
                && p.path.is_ident("Err")
                && p.elems.len() == 1
                && let Some(id) = binding(&p.elems[0])
                && *arm.body == parse_quote!(return Err(#id.into()))
            {
                continue;
            }
            if let Some((_, guard)) = &arm.guard {
                self.visit_expr(guard)
            }
            self.visit_expr(&arm.body);
        }
    }

    // The host pass proves both operations return io::Result. Keep the
    // iterator's residual confined to the first binding of each iteration.
    pub(super) fn directory(&mut self, f: &syn::ExprForLoop) -> bool {
        if self.native.enabled
            && self.in_result
            && self.result_type().1.io
            && let Expr::Try(t) = &*f.expr
            && let Expr::MethodCall(call) = &*t.expr
            && call.method == "crabsden_read_from"
            && call.args.len() == 1
            && call.turbofish.is_none()
            && *call.receiver == parse_quote!(__crabsden_fs)
            && let Some(entry) = binding(&f.pat)
            && let Some((Stmt::Local(first), rest)) = f.body.stmts.split_first()
            && let Some(init) = &first.init
            && init.diverge.is_none()
            && *init.expr == parse_quote!(#entry?)
        {
            self.visit_expr(&t.expr);
            self.visit_pat(&f.pat);
            self.visit_pat(&first.pat);
            let files = self.native.files.clone();
            let slices = self.slices.clone();
            for stmt in rest {
                self.visit_stmt(stmt);
            }
            self.slices = slices;
            self.native.files = files;
            return true;
        }
        false
    }
}
