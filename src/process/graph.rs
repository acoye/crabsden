//! Method identities in the already-resolved, flattened module slice.
//! Never pick a method by spelling alone. Refuse uncertain receivers that
//! could invoke a host-dependent declaration, including shadowed bindings.
use super::{BTreeMap, BTreeSet, Item, Path, Visit, local, name, parse_quote, visit};
use syn::{Expr, ImplItem, ItemImpl, Pat, ReturnType, Signature, Type};

pub(super) fn subject(i: &ItemImpl) -> Option<String> {
    if i.trait_.is_some() || !i.generics.params.is_empty() || i.generics.where_clause.is_some() {
        return None;
    }
    nominal(&i.self_ty)
}

fn nominal(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    if p.qself.is_some() || p.path.segments.iter().any(|s| !s.arguments.is_none()) {
        return None;
    }
    local(&p.path)
}

#[derive(Default)]
pub(super) struct Methods {
    units: BTreeSet<String>,
    by_call: BTreeMap<(String, usize), BTreeSet<String>>,
    constructors: BTreeSet<(String, bool)>,
}

// Result aliases must preserve their first argument as the success value.
fn result_ok<'a>(ty: &'a Type, aliases: &BTreeSet<String>) -> Option<&'a Type> {
    let Type::Path(t) = ty else { return None };
    if t.qself.is_some() {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &t.path.segments.last()?.arguments else {
        return None;
    };
    let mut path = t.path.clone();
    path.segments.last_mut()?.arguments = syn::PathArguments::None;
    let arity = if path.is_ident("Result")
        || path == parse_quote!(::std::result::Result)
        || path == parse_quote!(::core::result::Result)
    {
        2
    } else if path == parse_quote!(::std::io::Result)
        || local(&path).is_some_and(|id| aliases.contains(&id))
    {
        1
    } else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(ok) if args.args.len() == arity => Some(ok),
        _ => None,
    }
}

impl Methods {
    pub(super) fn new(file: &syn::File) -> Self {
        let mut methods = Self::default();
        let aliases: BTreeSet<_> = file
            .items
            .iter()
            .filter_map(|item| {
                let Item::Type(t) = item else { return None };
                let param = &t.generics.type_params().next()?.ident;
                (t.generics.params.len() == 1
                    && result_ok(&t.ty, &BTreeSet::new()) == Some(&parse_quote!(#param)))
                .then(|| name(&t.ident))
            })
            .collect();
        for item in &file.items {
            if let Item::Struct(s) = item
                && matches!(s.fields, syn::Fields::Unit)
            {
                methods.units.insert(name(&s.ident));
            }
            let Item::Impl(i) = item else { continue };
            let Some(owner) = subject(i) else { continue };
            for member in &i.items {
                let ImplItem::Fn(f) = member else { continue };
                let method = name(&f.sig.ident);
                let key = format!("{owner}::{method}");
                if f.sig.receiver().is_some() {
                    methods
                        .by_call
                        .entry((method, f.sig.inputs.len() - 1))
                        .or_default()
                        .insert(key);
                    continue;
                }
                let ReturnType::Type(_, ty) = &f.sig.output else {
                    continue;
                };
                let same =
                    |ty: &Type| *ty == parse_quote!(Self) || nominal(ty).as_ref() == Some(&owner);
                if same(ty) {
                    methods.constructors.insert((key, false));
                } else if result_ok(ty, &aliases).is_some_and(same) {
                    methods.constructors.insert((key, true));
                }
            }
        }
        methods
    }
    pub(super) fn candidates(&self, call: &syn::ExprMethodCall) -> impl Iterator<Item = &String> {
        self.by_call
            .get(&(name(&call.method), call.args.len()))
            .into_iter()
            .flatten()
    }
}

#[derive(Default)]
pub(super) struct Scope {
    owner: Option<String>,
    receivers: BTreeMap<String, String>,
    files: BTreeSet<String>,
}

impl Scope {
    pub(super) fn new(
        owner: Option<String>,
        sig: &Signature,
        block: &syn::Block,
        methods: &Methods,
    ) -> Self {
        let mut scope = Self {
            owner,
            ..Self::default()
        };
        for arg in &sig.inputs {
            if let syn::FnArg::Typed(a) = arg
                && let Pat::Ident(p) = &*a.pat
                && p.subpat.is_none()
                && p.by_ref.is_none()
            {
                if *a.ty == parse_quote!(::std::fs::File) {
                    scope.files.insert(name(&p.ident));
                }
                let ty = match &*a.ty {
                    Type::Reference(r) => &*r.elem,
                    other => other,
                };
                if let Some(key) = nominal(ty) {
                    scope.receivers.insert(name(&p.ident), key);
                }
            }
        }
        // Only top-level, unshadowed locals created by a concrete struct
        // literal or a verified associated constructor.
        for stmt in &block.stmts {
            if let syn::Stmt::Local(local) = stmt
                && let Pat::Ident(p) = &local.pat
                && p.subpat.is_none()
                && p.by_ref.is_none()
                && let Some(init) = &local.init
            {
                if let Some(owner) = scope.constructor(&init.expr, methods) {
                    scope.receivers.insert(name(&p.ident), owner);
                } else if opened_file(&init.expr) {
                    scope.files.insert(name(&p.ident));
                }
            }
        }
        #[derive(Default)]
        struct Count(BTreeMap<String, usize>);
        impl Visit<'_> for Count {
            fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
                *self.0.entry(name(&p.ident)).or_default() += 1;
                visit::visit_pat_ident(self, p);
            }
            fn visit_macro(&mut self, mac: &syn::Macro) {
                if let Some(args) = super::format_args(mac) {
                    for expr in &args {
                        self.visit_expr(expr);
                    }
                }
            }
        }
        let mut count = Count::default();
        count.visit_signature(sig);
        count.visit_block(block);
        scope
            .receivers
            .retain(|key, _| count.0.get(key) == Some(&1));
        scope.files.retain(|key| count.0.get(key) == Some(&1));
        scope
    }

    pub(super) fn file(&self, expr: &Expr) -> bool {
        opened_file(expr)
            || matches!(expr,Expr::Path(p) if p.qself.is_none() &&
            p.path.get_ident().is_some_and(|id|self.files.contains(&name(id))))
    }

    fn constructor(&self, expr: &Expr, methods: &Methods) -> Option<String> {
        if let Expr::Path(p) = expr
            && p.qself.is_none()
        {
            return local(&p.path).filter(|key| methods.units.contains(key));
        }
        if let Expr::Struct(s) = expr
            && s.qself.is_none()
        {
            return local(&s.path);
        }
        let (expr, fallible) = match expr {
            Expr::Try(q) => (&*q.expr, true),
            e => (e, false),
        };
        let Expr::Call(call) = expr else { return None };
        let Expr::Path(p) = &*call.func else {
            return None;
        };
        let key = self.path(&p.path)?;
        if p.qself.is_some() || !methods.constructors.contains(&(key.clone(), fallible)) {
            return None;
        }
        Some(key.split_once("::")?.0.to_owned())
    }
    pub(super) fn path(&self, path: &Path) -> Option<String> {
        if path.leading_colon.is_some() {
            return None;
        }
        let s = &path.segments;
        if s.len() == 3 && s[0].ident == "crate" {
            return Some(format!("{}::{}", name(&s[1].ident), name(&s[2].ident)));
        }
        if s.len() == 2 && s[0].ident == "Self" {
            return Some(format!("{}::{}", self.owner.as_ref()?, name(&s[1].ident)));
        }
        local(path)
    }
    pub(super) fn method(&self, call: &syn::ExprMethodCall) -> Option<String> {
        let Expr::Path(path) = &*call.receiver else {
            return None;
        };
        if path.qself.is_some() {
            return None;
        }
        if let Some(owner) = local(&path.path) {
            return Some(format!("{owner}::{}", name(&call.method)));
        }
        let id = name(path.path.get_ident()?);
        let owner = if id == "self" {
            self.owner.as_ref()?
        } else {
            self.receivers.get(&id)?
        };
        Some(format!("{owner}::{}", name(&call.method)))
    }
}

// Stdio has several From implementations. Only this one takes ownership
// of a file and is represented by stream_from_file in the host interface.
fn opened_file(expr: &Expr) -> bool {
    let result = match expr {
        Expr::Try(q) => &*q.expr,
        Expr::MethodCall(m)
            if m.turbofish.is_none()
                && ((m.method == "unwrap" && m.args.is_empty())
                    || (m.method == "expect" && m.args.len() == 1)) =>
        {
            &*m.receiver
        }
        _ => return false,
    };
    matches!(result,Expr::Call(c) if c.args.len()==1 && matches!(&*c.func,Expr::Path(p) if
        p.qself.is_none() && (p.path==parse_quote!(::std::fs::File::create)
            || p.path==parse_quote!(::std::fs::File::open))))
}
