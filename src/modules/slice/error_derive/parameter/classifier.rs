//! Propagate the same foreign cause through a family of derived errors.
//! The selected function only matches, borrows and rewraps an existing
//! error. It cannot inspect a foreign cause or request an implicit From.
use super::*;
use crate::modules::ErrorBinding;
use quote::{ToTokens, quote};
use std::collections::BTreeMap;
use syn::{Fields, FnArg, Generics, Pat, Stmt, parse_quote};

fn nominal(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    (p.qself.is_none()
        && p.path.leading_colon.is_none()
        && p.path.segments.len() == 2
        && p.path.segments[0].ident == "crate")
        .then(|| name(&p.path.segments[1].ident))
}

fn signature(f: &syn::ItemFn) -> Option<(String, String)> {
    let sig = &f.sig;
    let ReturnType::Type(_, output) = &sig.output else {
        return None;
    };
    let FnArg::Typed(arg) = sig.inputs.first()? else {
        return None;
    };
    if sig.inputs.len() != 1
        || ![arg.ty.as_ref(), output.as_ref()].iter().all(|ty|
            matches!(ty, Type::Path(p) if p.path.segments.iter().all(|s| s.arguments.is_none())))
        || sig.generics != Generics::default()
        || sig.abi.is_some()
        || sig.asyncness.is_some()
        || sig.constness.is_some()
        || sig.unsafety.is_some()
        || sig.variadic.is_some()
        || !matches!(&*arg.pat, Pat::Ident(i) if i.subpat.is_none() && i.by_ref.is_none() && name(&i.ident) != "Some")
        || crate::forward::is_test(f)
    {
        return None;
    }
    Some((nominal(&arg.ty)?, nominal(output)?))
}

pub(super) fn candidate(closure: &Closure, selected: &Id) -> bool {
    matches!(&closure.items[selected], Item::Fn(f) if signature(f).is_some())
}

#[derive(Default)]
struct References(BTreeSet<String>);
impl Visit<'_> for References {
    fn visit_type(&mut self, ty: &Type) {
        if let Some(key) = nominal(ty) {
            self.0.insert(key);
        }
        visit::visit_type(self, ty);
    }
}

type Arguments = BTreeMap<String, Vec<Ident>>;

// Only generated impls establish that a local declaration was modeled.
// Propagate each parameter to all its parents, including shared sources.
fn family(closure: &Closure) -> Result<Arguments> {
    let modeled = closure
        .error_impls
        .iter()
        .filter_map(|item| match item {
            Item::Impl(i) => nominal(&i.self_ty),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let mut edges = BTreeMap::new();
    let mut arguments = Arguments::new();
    for item in closure.items.values() {
        let (id, generics) = match item {
            Item::Enum(e) => (&e.ident, &e.generics),
            Item::Struct(s) => (&s.ident, &s.generics),
            _ => continue,
        };
        let key = name(id);
        if !modeled.contains(&key) {
            continue;
        }
        let mut children = References::default();
        children.visit_item(item);
        if edges.insert(key.clone(), children.0).is_some() {
            return Err(unsupported());
        }
        arguments.insert(
            key,
            generics.type_params().map(|p| p.ident.clone()).collect(),
        );
    }
    loop {
        let mut changed = false;
        for (parent, children) in &edges {
            for child in children {
                let Some(params) = arguments.get(child).cloned() else {
                    continue;
                };
                for p in params {
                    let current = arguments.get_mut(parent).ok_or_else(unsupported)?;
                    if !current.contains(&p) {
                        current.push(p);
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    arguments.retain(|_, params| !params.is_empty());
    Ok(arguments)
}

fn generics(params: &[Ident]) -> Generics {
    parse_quote!(<#(#params: ::std::error::Error + 'static),*>)
}

struct Apply<'a>(&'a Arguments);
impl VisitMut for Apply<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Some(key) = nominal(ty)
            && let Some(params) = self.0.get(&key)
            && let Type::Path(p) = ty
        {
            p.path.segments[1].arguments =
                PathArguments::AngleBracketed(parse_quote!(<#(#params),*>));
        } else {
            visit_mut::visit_type_mut(self, ty);
        }
    }
}

// Deriving Clone on a newly generic Arc<E<P>> would add a spurious P: Clone.
// Clone the fields themselves, just as on the original concrete declaration.
pub(in crate::modules::slice) fn clone_enum(en: &syn::ItemEnum) -> Result<Item> {
    let ty = &en.ident;
    let (params, args, _) = en.generics.split_for_impl();
    let mut arms = Vec::new();
    for v in &en.variants {
        let id = &v.ident;
        arms.push(match &v.fields {
            Fields::Unit => quote!(Self::#id => Self::#id),
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                quote!(Self::#id(__value) => Self::#id(::core::clone::Clone::clone(__value)))
            }
            _ => return Err(unsupported()),
        });
    }
    Ok(
        parse_quote!(impl #params ::core::clone::Clone for crate::#ty #args {
            fn clone(&self) -> Self { match self { #(#arms),* } }
        }),
    )
}

#[derive(Default)]
struct Body {
    variants: BTreeSet<(String, String)>,
    predicates: BTreeSet<String>,
    invalid: bool,
}
impl Body {
    fn variant(&self, path: &syn::Path) -> bool {
        path.leading_colon.is_none()
            && path.segments.len() == 3
            && path.segments[0].ident == "crate"
            && path.segments.iter().all(|s| s.arguments.is_none())
            && self
                .variants
                .contains(&(name(&path.segments[1].ident), name(&path.segments[2].ident)))
    }

    fn call(&self, path: &syn::Path) -> bool {
        self.variant(path)
            || path.is_ident("Some")
            || *path == parse_quote!(::std::sync::Arc::new)
            || (local(path, &self.predicates)
                && path.segments.iter().all(|s| s.arguments.is_none()))
    }
}

impl<'ast> Visit<'ast> for Body {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        let allowed = match expr {
            Expr::Block(b) => b.label.is_none(),
            Expr::Reference(r) => r.mutability.is_none(),
            Expr::Match(_) | Expr::Paren(_) => true,
            Expr::Path(p) => {
                p.qself.is_none() && (p.path.get_ident().is_some() || self.variant(&p.path))
            }
            Expr::Call(c) if c.args.len() == 1 => {
                if matches!(&*c.func,Expr::Path(p) if p.qself.is_none() && self.call(&p.path)) {
                    self.visit_expr(&c.args[0]);
                    return;
                }
                false
            }
            _ => false,
        };
        self.invalid |= !allowed;
        visit::visit_expr(self, expr);
    }
    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        self.invalid |= !matches!(stmt, Stmt::Local(_) | Stmt::Expr(_, None));
        visit::visit_stmt(self, stmt);
    }
    fn visit_pat(&mut self, p: &'ast Pat) {
        self.invalid |= match p {
            Pat::Ident(b) => b.subpat.is_some() || name(&b.ident) == "Some",
            Pat::Or(_) | Pat::Wild(_) => false,
            Pat::Path(p) => p.qself.is_some() || !self.variant(&p.path),
            Pat::TupleStruct(p) => {
                p.qself.is_some() || (!p.path.is_ident("Some") && !self.variant(&p.path))
            }
            _ => true,
        };
        visit::visit_pat(self, p);
    }
}

// Include macro tokens when checking for untracked uses of a generalized
// declaration. No rewriting takes place inside opaque tokens.
fn mentions(item: &Item, forbidden: &BTreeSet<String>) -> bool {
    let mut pending = vec![item.to_token_stream()];
    while let Some(stream) = pending.pop() {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Ident(id) if forbidden.contains(&name(&id)) => return true,
                proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                _ => {}
            }
        }
    }
    false
}

pub(super) fn specialize(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<ErrorParameter> {
    let args = family(closure)?;
    let Item::Fn(root) = &closure.items[selected] else {
        return Err(unsupported());
    };
    let (input, output) = signature(root).ok_or_else(unsupported)?;
    let params = args.get(&input).ok_or_else(unsupported)?;
    if !args
        .get(&output)
        .is_some_and(|p| p.len() == params.len() && p.iter().all(|i| params.contains(i)))
    {
        return Err(unsupported());
    }
    let mut forbidden = args.keys().cloned().collect::<BTreeSet<_>>();
    forbidden.insert(name(&root.sig.ident));
    let mut collision = Collision::default();
    collision.visit_item_fn(root);
    let mut body = Body::default();
    let mut payloads = BTreeMap::new();
    let mut concrete = BTreeMap::new();
    let mut anchor = None;
    for (id, p) in std::mem::take(&mut closure.parameters) {
        let Item::Enum(en) = &closure.items[&id] else {
            return Err(unsupported());
        };
        let owned = std::iter::once(ErrorPayload {
            variant: p.variant.clone(),
            parameter: p.parameter.clone(),
            argument: p.argument.clone(),
            package_version: p.package_version.clone(),
        })
        .chain(p.additional.clone())
        .collect::<Vec<_>>();
        for cause in &owned {
            let param = format_ident!("{}", cause.parameter);
            if !params.contains(&param) {
                return Err(unsupported());
            }
            concrete.insert(cause.parameter.clone(), cause.argument.clone());
        }
        let key = name(&en.ident);
        if anchor.is_none() && args.get(&key).is_some_and(|all| all.len() == owned.len()) {
            anchor = Some((id.clone(), p.clone()));
        }
        payloads.insert(id, (owned, p.omitted_from));
    }
    let (anchor, mut evidence) = anchor.ok_or_else(unsupported)?;
    let mut apply = Apply(&args);
    for item in &mut closure.error_impls {
        let Item::Impl(i) = item else {
            return Err(unsupported());
        };
        if let Some(key) = nominal(&i.self_ty)
            && let Some(all) = args.get(&key)
        {
            i.generics = generics(all);
            apply.visit_item_impl_mut(i);
        } else if mentions(item, &forbidden) {
            return Err(unsupported());
        }
    }
    for (id, item) in &mut closure.items {
        let (ident, attrs, decl) = match item {
            Item::Enum(e) => {
                for v in &e.variants {
                    if !payloads
                        .get(id)
                        .is_some_and(|(own, _)| own.iter().any(|p| p.variant == name(&v.ident)))
                    {
                        body.variants.insert((name(&e.ident), name(&v.ident)));
                    }
                }
                (&e.ident, &mut e.attrs, &mut e.generics)
            }
            Item::Struct(s) => (&s.ident, &mut s.attrs, &mut s.generics),
            Item::Fn(f) if id == selected => (&f.sig.ident, &mut f.attrs, &mut f.sig.generics),
            _ => {
                if mentions(item, &forbidden) {
                    return Err(unsupported());
                }
                if let Item::Fn(f) = item
                    && f.sig.generics == Generics::default()
                    && matches!(&f.sig.output, ReturnType::Type(_,ty) if **ty==parse_quote!(bool))
                    && matches!(f.sig.inputs.first(),Some(FnArg::Typed(arg)) if matches!(&*arg.ty,Type::Reference(r) if nominal(&r.elem).is_some()))
                {
                    body.predicates.insert(name(&f.sig.ident));
                }
                continue;
            }
        };
        let key = name(ident);
        let all = if id == selected {
            params
        } else if let Some(all) = args.get(&key) {
            all
        } else {
            if mentions(item, &forbidden) {
                return Err(unsupported());
            }
            continue;
        };
        if all.iter().any(|param| index.bound(&id.0, &name(param))) {
            return Err(unsupported());
        }
        let mut clone = false;
        if id != selected {
            collision.visit_item(index.item(id));
            for attr in attrs {
                if *attr == parse_quote!(#[derive(Clone, Debug)])
                    || *attr == parse_quote!(#[derive(Debug, Clone)])
                {
                    if index.shadowed_macro(&id.0, "Clone") || index.bound(&id.0, "__value") {
                        return Err(unsupported());
                    }
                    *attr = parse_quote!(#[derive(Debug)]);
                    clone = true;
                } else if !attr.path().is_ident("doc") && *attr != parse_quote!(#[derive(Debug)]) {
                    return Err(unsupported());
                }
            }
        }
        *decl = generics(all);
        if *id != anchor {
            let (own, omitted_from) = payloads.get(id).cloned().unwrap_or_default();
            evidence.related.push(ErrorBinding {
                path: format!("{}::{key}", label(&id.0)),
                arguments: all
                    .iter()
                    .map(|p| concrete.get(&name(p)).cloned().ok_or_else(unsupported))
                    .collect::<Result<_>>()?,
                payloads: own,
                omitted_from,
            });
        }
        apply.visit_item_mut(item);
        if clone {
            let Item::Enum(e) = item else {
                return Err(unsupported());
            };
            closure.error_impls.push(clone_enum(e)?);
        }
    }
    let Item::Fn(f) = &closure.items[selected] else {
        return Err(unsupported());
    };
    body.visit_block(&f.block);
    if collision.0 || body.invalid {
        return Err(unsupported());
    }
    Ok(evidence)
}
