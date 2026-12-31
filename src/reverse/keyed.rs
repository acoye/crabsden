//! Cross-crate named keys. The defining crate owns each transparent wrapper.
//! Only a closed graph supplies the evidence to construct and project them.
mod client;
mod local;
use super::{LevelImports, Plan, erasure};
use crate::{Diagnostic, Result, forward::name};
use proc_macro2::{TokenStream, TokenTree};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Expr, Ident, ImplItem, Item, Stmt, Type, UseTree, parse_quote, spanned::Spanned};

#[derive(Default)]
pub(super) enum Exports {
    #[default]
    None,
    Owner(Owner),
    Policies(Policies),
    Local(local::Policy),
}

pub(super) struct Owner {
    pub pair: String,
    pub fields: BTreeSet<String>,
    pub methods: BTreeSet<String>,
    key: String,
    method: String,
    values: BTreeSet<String>,
}

#[derive(Default)]
pub(super) struct Policies {
    pub owner: String,
    pub kinds: BTreeMap<String, bool>,
    key: String,
    method: String,
    value: String,
}

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "named-key",
        "expected isolated named keys, a verified keyed container and explicit nonescaping construction",
    )
}

fn starts(tokens: &[TokenTree]) -> bool {
    matches!(tokens,[TokenTree::Ident(a),TokenTree::Ident(b),..] if a=="pub" && b=="impl")
}

pub(super) fn candidate(plan: &Plan<'_>) -> bool {
    str::from_utf8(&plan.preview).is_ok_and(|s| {
        s.contains("pub")
            && s.parse::<TokenStream>().is_ok_and(|stream| {
                stream
                    .into_iter()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .any(starts)
            })
    })
}

fn plain(ty: &Type) -> Option<&Ident> {
    let Type::Path(path) = ty else { return None };
    path.qself
        .is_none()
        .then(|| path.path.get_ident())
        .flatten()
}

fn docs(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().all(|a| a.path().is_ident("doc"))
}

fn imported(item: &syn::ItemUse) -> Option<(&Ident, Vec<&Ident>)> {
    if !item.attrs.is_empty()
        || item.leading_colon.is_some()
        || !matches!(item.vis, syn::Visibility::Inherited)
    {
        return None;
    }
    let UseTree::Path(p) = &item.tree else {
        return None;
    };
    let names = match &*p.tree {
        UseTree::Name(n) => vec![&n.ident],
        UseTree::Group(g) => g
            .items
            .iter()
            .map(|t| {
                if let UseTree::Name(n) = t {
                    Some(&n.ident)
                } else {
                    None
                }
            })
            .collect::<Option<_>>()?,
        _ => return None,
    };
    Some((&p.ident, names))
}

pub(super) fn provider(
    plan: &mut Plan<'_>,
    edits: &mut Vec<(usize, usize, String)>,
    exports: &mut Exports,
) -> Option<(syn::File, String)> {
    use TokenTree::Ident as Id;
    let tokens = str::from_utf8(&plan.preview)
        .ok()?
        .parse::<TokenStream>()
        .ok()?
        .into_iter()
        .collect::<Vec<_>>();
    let mut masked = plan.preview.clone();
    let mut original = BTreeMap::new();
    for index in 0..tokens.len() {
        let rest = &tokens[index..];
        if !starts(rest) {
            continue;
        }
        let Id(vis) = &rest[0] else { return None };
        let end = rest
            .iter()
            .take(14)
            .position(|t| matches!(t, TokenTree::Group(_)))?;
        let [.., Id(for_), Id(ty), Id(as_), Id(w)] = &rest[..end] else {
            return None;
        };
        if for_ != "for" || as_ != "as" || original.insert(name(w), ty.clone()).is_some() {
            return None;
        }
        for range in [
            vis.span().byte_range(),
            ty.span().byte_range().start..as_.span().byte_range().end,
        ] {
            if plan.source.as_bytes()[range.clone()] != plan.preview[range.clone()] {
                return None;
            }
            masked[range.clone()].fill(b' ');
            plan.erasures
                .push(erasure("named-key", range.start, range.end));
        }
    }
    let file = syn::parse_file(str::from_utf8(&masked).ok()?).ok()?;
    if !docs(&file.attrs) {
        return None;
    }
    if original.len() == 1 && original.values().next()? == "u8" {
        let (policy, extra) = local::provider(plan, &file, original.keys().next()?, edits)?;
        *exports = Exports::Local(policy);
        return Some((file, extra));
    }
    let mut policies = Policies::default();
    let mut extra = String::new();
    let mut imports = Vec::new();
    for item in &file.items {
        if let Item::Use(u) = item {
            let (root, names) = imported(u)?;
            if !policies.owner.is_empty() && policies.owner != name(root) {
                return None;
            }
            policies.owner = name(root);
            imports.extend(names.into_iter().map(name));
            continue;
        }
        let Item::Impl(i) = item else { return None };
        let witness = plain(&i.self_ty)?;
        let ty = original.remove(&name(witness))?;
        syn::parse2::<Ident>(TokenTree::Ident(ty.clone()).into()).ok()?;
        let (None, path, _) = i.trait_.as_ref()? else {
            return None;
        };
        let key = path.get_ident()?;
        if i.unsafety.is_some() || i.defaultness.is_some() || !docs(&i.attrs) {
            return None;
        }
        let mut method = None;
        for member in &i.items {
            match member {
                ImplItem::Macro(m)
                    if plan.erasures.iter().any(|e| {
                        e.kind == "ghost-member" && e.start == m.span().byte_range().start
                    }) => {}
                ImplItem::Fn(f) if method.is_none() => method = Some(f),
                _ => return None,
            }
        }
        let f = method?;
        let id = &f.sig.ident;
        if f.sig != parse_quote!(fn #id(&self)->u8)
            || !f.attrs.is_empty()
            || f.defaultness.is_some()
            || !matches!(f.vis, syn::Visibility::Inherited)
        {
            return None;
        }
        if !policies.key.is_empty() && (policies.key != name(key) || policies.method != name(id)) {
            return None;
        }
        policies.key = name(key);
        policies.method = name(id);
        let [Stmt::Expr(expr, None)] = f.block.stmts.as_slice() else {
            return None;
        };
        let generic = !i.generics.params.is_empty();
        if generic {
            if i.generics != parse_quote!(<#ty: #key>) {
                return None;
            }
            let Expr::Binary(bin) = expr else { return None };
            if !matches!(bin.op, syn::BinOp::Sub(_))
                || !matches!(&*bin.left, Expr::Lit(_))
                || *bin.right != parse_quote!(#ty::#id(self))
            {
                return None;
            }
            let at = witness.span().byte_range().end;
            edits.push((at, at, format!("<{ty}>")));
            let Expr::Call(call) = &*bin.right else {
                return None;
            };
            let span = call.args[0].span().byte_range();
            edits.push((span.start, span.start, "&".into()));
            edits.push((span.end, span.end, ".0".into()));
            extra.push_str(&format!("\n#[repr(transparent)] #[derive(Clone,Copy)] pub struct {witness}<{ty}>(pub {ty});\n"));
        } else {
            if i.generics != syn::Generics::default()
                || (!policies.value.is_empty() && policies.value != name(&ty))
            {
                return None;
            }
            policies.value = name(&ty);
            let Expr::Field(field) = expr else {
                return None;
            };
            if *field.base != parse_quote!(self) || !matches!(field.member, syn::Member::Named(_)) {
                return None;
            }
            let at = field.base.span().byte_range().end;
            edits.push((at, at, ".0".into()));
            extra.push_str(&format!(
                "\n#[repr(transparent)] #[derive(Clone,Copy)] pub struct {witness}(pub {ty});\n"
            ));
        }
        policies.kinds.insert(name(witness), generic);
    }
    imports.sort();
    let mut required = vec![policies.value.clone(), policies.key.clone()];
    required.sort();
    if !original.is_empty() || policies.value.is_empty() || imports != required {
        return None;
    }
    *exports = Exports::Policies(policies);
    Some((file, extra))
}

fn owner(original: &syn::File, file: &syn::File) -> Option<Owner> {
    if !docs(&original.attrs) {
        return None;
    }
    let mut keyed = original.items.iter().filter_map(|item| {
        let Item::Struct(s) = item else { return None };
        let key = s
            .attrs
            .iter()
            .find(|a| a.path().is_ident("keyed_by"))?
            .parse_args::<Ident>()
            .ok()?;
        Some((&s.ident, key))
    });
    let (pair, key) = keyed.next()?;
    if keyed.next().is_some() {
        return None;
    }
    let mut fields = BTreeSet::new();
    let mut methods = BTreeSet::new();
    let mut values = BTreeSet::new();
    let mut method = None;
    let mut implementation = None;
    for item in &file.items {
        match item {
            Item::Trait(t) if t.ident == key => {
                let [syn::TraitItem::Fn(f)] = t.items.as_slice() else {
                    return None;
                };
                let id = &f.sig.ident;
                if *item != parse_quote!(pub trait #key {fn #id(&self)->u8;}) {
                    return None;
                }
                method = Some(id);
            }
            Item::Struct(s) if matches!(s.vis, syn::Visibility::Public(_)) => {
                if s.ident == *pair {
                    let t = &s.generics.type_params().next()?.ident;
                    if s.generics != parse_quote!(<#t:#key>) || s.fields.len() != 2 {
                        return None;
                    }
                    for f in &s.fields {
                        if !matches!(f.vis, syn::Visibility::Public(_)) || plain(&f.ty)? != t {
                            return None;
                        }
                        fields.insert(name(f.ident.as_ref()?));
                    }
                } else if s.generics == syn::Generics::default()
                    && s.attrs
                        .iter()
                        .any(|a| *a == parse_quote!(#[derive(Clone, Copy)]))
                {
                    values.insert(name(&s.ident));
                } else {
                    return None;
                }
            }
            Item::Impl(i) if i.trait_.is_none() && implementation.is_none() => {
                implementation = Some(i)
            }
            Item::Impl(i) if matches!(&i.trait_,Some((None,path,_)) if path.is_ident(&key)) => {}
            _ => return None,
        }
    }
    let i = implementation?;
    let t = &i.generics.type_params().next()?.ident;
    if i.generics != parse_quote!(<#t:#key>)
        || *i.self_ty != parse_quote!(#pair<#t>)
        || fields.len() != 2
        || values.is_empty()
    {
        return None;
    }
    let mut has_new = false;
    for item in &i.items {
        let ImplItem::Fn(f) = item else { return None };
        if !matches!(f.vis, syn::Visibility::Public(_)) || !docs(&f.attrs) {
            return None;
        }
        let id = &f.sig.ident;
        if id == "new" {
            let mut args = f.sig.inputs.iter();
            let binding = |a: &syn::FnArg| match a {
                syn::FnArg::Typed(p) => Some(p.pat.clone()),
                _ => None,
            };
            let a = binding(args.next()?)?;
            let b = binding(args.next()?)?;
            if !matches!(&*a, syn::Pat::Ident(_))
                || !matches!(&*b, syn::Pat::Ident(_))
                || f.sig != parse_quote!(fn new(#a:#t,#b:#t)->Self)
            {
                return None;
            }
            has_new = true;
        } else if f.sig == parse_quote!(fn #id(&self)->u8) {
            methods.insert(name(id));
        } else {
            return None;
        }
        let mut check = Body {
            method: method?,
            valid: true,
        };
        syn::visit::Visit::visit_block(&mut check, &f.block);
        if !check.valid {
            return None;
        }
    }
    has_new.then_some(Owner {
        pair: name(pair),
        key: name(&key),
        method: name(method?),
        values,
        fields,
        methods,
    })
}

// A transparent wrapper cannot be observed by reflection, arbitrary generic
// calls or layout inspection in the original container implementation.
struct Body<'a> {
    method: &'a Ident,
    valid: bool,
}
impl<'a> syn::visit::Visit<'a> for Body<'_> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        self.valid &= match expr {
            Expr::If(_)
            | Expr::Block(_)
            | Expr::Struct(_)
            | Expr::Path(_)
            | Expr::Field(_)
            | Expr::Binary(_)
            | Expr::Lit(_) => true,
            Expr::MethodCall(m) => {
                m.method == *self.method && m.args.is_empty() && m.turbofish.is_none()
            }
            _ => false,
        };
        syn::visit::visit_expr(self, expr);
    }
    fn visit_stmt(&mut self, s: &'a Stmt) {
        self.valid &= matches!(s, Stmt::Expr(_, None));
        syn::visit::visit_stmt(self, s);
    }
}

pub(super) fn link(
    original: &syn::File,
    file: &syn::File,
    rust: &mut String,
    imports: &LevelImports<'_>,
    keys: Exports,
) -> Result<Exports> {
    let mut locals = imports
        .iter()
        .filter_map(|(&root, exports)| match &exports.1 {
            Exports::Local(p) => Some((root, p)),
            _ => None,
        });
    if let Some((root, p)) = locals.next() {
        if imports.len() != 1 || !matches!(keys, Exports::None) {
            return Err(invalid());
        }
        local::client(root, p, file, rust).ok_or_else(invalid)?;
        return Ok(Exports::None);
    }
    if let Exports::Local(mut p) = keys {
        if !imports.is_empty() {
            return Err(invalid());
        }
        p.validate(original, file).ok_or_else(invalid)?;
        return Ok(Exports::Local(p));
    }
    if let Exports::Policies(p) = &keys {
        let Some(Exports::Owner(o)) = imports.get(p.owner.as_str()).map(|e| &e.1) else {
            return Err(invalid());
        };
        if o.key != p.key || o.method != p.method || !o.values.contains(&p.value) {
            return Err(invalid());
        }
        return Ok(keys);
    }
    if imports
        .values()
        .any(|e| matches!(&e.1, Exports::Policies(_)))
    {
        client::convert(file, rust, imports).ok_or_else(invalid)?;
    }
    Ok(owner(original, file).map_or(Exports::None, Exports::Owner))
}
