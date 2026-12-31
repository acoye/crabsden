//! An owner may supply both the ordinary byte key and a named one.
//! Only a verified constructor and a forwarding function see the wrapper.
use super::{Body, Plan, docs, imported, name, plain};
use std::collections::BTreeSet;
use syn::{
    Expr, Ident, ImplItem, Item, Stmt, Visibility, parse_quote,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(in crate::reverse) struct Policy {
    witness: String,
    key: Ident,
    method: Ident,
    fields: BTreeSet<String>,
    pair: Option<Ident>,
}

pub(super) fn provider(
    plan: &Plan<'_>,
    file: &syn::File,
    witness: &str,
    edits: &mut Vec<(usize, usize, String)>,
) -> Option<(Policy, String)> {
    let imp = file.items.iter().find_map(|it| match it {
        Item::Impl(i) if name(plain(&i.self_ty)?) == witness => Some(i),
        _ => None,
    })?;
    let (None, path, _) = imp.trait_.as_ref()? else {
        return None;
    };
    let key = path.get_ident()?;
    let id = plain(&imp.self_ty)?;
    if !docs(&imp.attrs)
        || imp.unsafety.is_some()
        || imp.defaultness.is_some()
        || imp.generics != syn::Generics::default()
    {
        return None;
    }
    let mut method = None;
    for member in &imp.items {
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
    let m = &f.sig.ident;
    let [Stmt::Expr(Expr::Binary(b), None)] = f.block.stmts.as_slice() else {
        return None;
    };
    if !f.attrs.is_empty()
        || f.defaultness.is_some()
        || !matches!(f.vis, Visibility::Inherited)
        || f.sig != parse_quote!(fn #m(&self)->u8)
        || !b.attrs.is_empty()
        || !matches!(b.op, syn::BinOp::Sub(_))
        || !matches!(&*b.left,Expr::Lit(l) if l.attrs.is_empty() && matches!(l.lit,syn::Lit::Int(_)))
        || *b.right != parse_quote!(*self)
    {
        return None;
    }
    let Expr::Unary(u) = &*b.right else {
        return None;
    };
    let span = u.expr.span().byte_range();
    edits.push((span.start, span.start, "&".into()));
    edits.push((span.end, span.end, ".0".into()));
    Some((
        Policy {
            witness: witness.into(),
            key: key.clone(),
            method: m.clone(),
            fields: BTreeSet::new(),
            pair: None,
        },
        format!("\n#[repr(transparent)] pub struct {id}(pub ::core::primitive::u8);\n"),
    ))
}

// Reject aliases, private imports (which would select a different default),
// local shadowing and opaque macro references before rewriting any calls.
struct Uses<'a> {
    policy: &'a Policy,
    allowed: BTreeSet<usize>,
    valid: bool,
}
impl<'a> Uses<'a> {
    fn new(policy: &'a Policy) -> Self {
        Self {
            policy,
            allowed: BTreeSet::new(),
            valid: true,
        }
    }
    fn allow(&mut self, id: &Ident) {
        self.allowed.insert(id.span().byte_range().start);
    }
}
impl Visit<'_> for Uses<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        if name(id) == self.policy.witness {
            self.valid &= self.allowed.contains(&id.span().byte_range().start);
        }
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.valid = false
    }
    fn visit_stmt(&mut self, s: &Stmt) {
        self.valid &= !matches!(s, Stmt::Item(_));
        visit::visit_stmt(self, s);
    }
    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.valid &= a.path().is_ident("doc") || *a == parse_quote!(#[repr(transparent)]);
    }
}

impl Policy {
    pub(super) fn validate(&mut self, original: &syn::File, file: &syn::File) -> Option<()> {
        let key = &self.key;
        let method = &self.method;
        let mut uses = Uses::new(self);
        let mut trait_ok = false;
        let mut default_ok = false;
        let mut named = false;
        let mut pair = None;
        // The only runtime declaration of the policy type is our appended wrapper.
        let (Item::Struct(wrapper), items) = file.items.split_last()? else {
            return None;
        };
        if name(&wrapper.ident) != self.witness {
            return None;
        }
        uses.allow(&wrapper.ident);
        for it in items {
            match it {
                Item::Trait(t) if t.ident == *key => {
                    trait_ok = *it == parse_quote!(pub trait #key {fn #method(&self)->u8;});
                }
                Item::Impl(i) if plain(&i.self_ty).is_some_and(|id| name(id) == self.witness) => {
                    if named || !matches!(&i.trait_,Some((None,path,_)) if path.is_ident(key)) {
                        return None;
                    }
                    named = true;
                    uses.allow(plain(&i.self_ty)?);
                }
                Item::Impl(i) if matches!(&i.trait_,Some((None,path,_)) if path.is_ident(key)) => {
                    if *i.self_ty != parse_quote!(u8) || default_ok {
                        return None;
                    }
                    default_ok = true;
                }
                Item::Struct(s)
                    if s.generics.type_params().count() == 2
                        && matches!(s.vis, Visibility::Public(_)) =>
                {
                    let mut types = s.generics.type_params();
                    let t = &types.next()?.ident;
                    let v = &types.next()?.ident;
                    let keyed = original.items.iter().any(|it| {
                        let Item::Struct(o) = it else { return false };
                        o.ident == s.ident
                            && o.attrs
                                .iter()
                                .any(|a| *a == parse_quote!(#[keyed_by(#key)]))
                    });
                    if s.generics == parse_quote!(<#t:#key,#v>)
                        && s.fields.len() == 3
                        && keyed
                        && pair.replace(s).is_some()
                    {
                        return None;
                    }
                }
                Item::Use(_)
                    if *it
                        == parse_quote!(
                            use core::hash::Hash;
                        ) => {}
                Item::Impl(_) | Item::Trait(_) | Item::Struct(_) | Item::Enum(_) => {}
                _ => return None,
            }
            if crate::forward::defined_names(it).iter().any(|n| n == "u8") {
                return None;
            }
        }
        uses.visit_file(file);
        if !uses.valid || !trait_ok || !default_ok || !named {
            return None;
        }
        let pair = pair?;
        let mut params = pair.generics.type_params();
        let k = &params.next()?.ident;
        let v = &params.next()?.ident;
        for f in &pair.fields {
            if !matches!(f.vis, Visibility::Public(_)) || !f.attrs.is_empty() {
                return None;
            }
            if plain(&f.ty)? == k {
                self.fields.insert(name(f.ident.as_ref()?));
            } else if plain(&f.ty)? != v {
                return None;
            }
        }
        if self.fields.len() != 2 {
            return None;
        }
        let p = &pair.ident;
        for it in &file.items {
            let Item::Impl(i) = it else { continue };
            let syn::Type::Path(ty) = &*i.self_ty else {
                continue;
            };
            if !ty.path.segments.first().is_some_and(|s| s.ident == *p) {
                continue;
            }
            if i.trait_.is_some()
                || i.generics != pair.generics
                || *i.self_ty != parse_quote!(#p<#k,#v>)
            {
                return None;
            }
            for member in &i.items {
                let ImplItem::Fn(f) = member else { return None };
                if f.sig.ident != "new" {
                    continue;
                }
                let [a, b, c] = arguments(&f.sig)?;
                if f.sig != parse_quote!(fn new(#a:#k,#b:#k,#c:#v)->Self)
                    || !matches!(f.vis, Visibility::Public(_))
                {
                    return None;
                }
                let mut check = Body {
                    method,
                    valid: true,
                };
                check.visit_block(&f.block);
                if !check.valid || self.pair.replace(p.clone()).is_some() {
                    return None;
                }
            }
        }
        self.pair.as_ref()?;
        Some(())
    }
}

fn arguments<const N: usize>(sig: &syn::Signature) -> Option<[&Ident; N]> {
    sig.inputs
        .iter()
        .map(|arg| {
            let syn::FnArg::Typed(a) = arg else {
                return None;
            };
            let syn::Pat::Ident(p) = &*a.pat else {
                return None;
            };
            Some(&p.ident)
        })
        .collect::<Option<Vec<_>>>()?
        .try_into()
        .ok()
}

fn forwarder(f: &syn::ItemFn, key: &Ident, pair: &Ident) -> Option<String> {
    let id = &f.sig.ident;
    let k = &f.sig.generics.type_params().next()?.ident;
    let [a, b] = arguments(&f.sig)?;
    if f.sig != parse_quote!(fn #id<#k:#key>(#a:#k,#b:#k)->#pair<#k,()>)
        || *f.block != parse_quote!({#pair::new(#a,#b,())})
    {
        return None;
    }
    Some(name(id))
}

pub(super) fn client(root: &str, p: &Policy, file: &syn::File, rust: &mut String) -> Option<()> {
    let mut helper = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut uses = Uses::new(p);
    let pair = p.pair.as_ref()?;
    for it in &file.items {
        match it {
            Item::Use(u) => {
                let (alias, ids) = imported(u)?;
                if name(alias) != root {
                    return None;
                }
                names.extend(ids.into_iter().map(name));
            }
            Item::Fn(f) => {
                if let Some(id) = forwarder(f, &p.key, pair) {
                    helper.insert(id);
                }
            }
            Item::Struct(_) | Item::Impl(_) | Item::Enum(_) | Item::Static(_) => {}
            _ => return None,
        }
        if crate::forward::defined_names(it)
            .iter()
            .any(|id| id == root || id == "u8")
        {
            return None;
        }
    }
    if !names.contains(&name(pair)) || !names.contains(&name(&p.key)) {
        return None;
    }
    let mut edits = Vec::new();
    for it in &file.items {
        let Item::Fn(f) = it else { continue };
        let [Stmt::Local(l), Stmt::Expr(Expr::Binary(b), None)] = f.block.stmts.as_slice() else {
            continue;
        };
        let Some(init) = &l.init else { continue };
        let Expr::Call(call) = &*init.expr else {
            continue;
        };
        let Expr::Path(path) = &*call.func else {
            continue;
        };
        if path.qself.is_some()
            || path.path.leading_colon.is_some()
            || path.path.segments.len() != 1
        {
            continue;
        }
        let segment = &path.path.segments[0];
        let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
            continue;
        };
        let Some(syn::GenericArgument::Type(syn::Type::Path(ty))) = args.args.first() else {
            continue;
        };
        if !helper.contains(&name(&segment.ident))
            || ty.qself.is_some()
            || ty.path.leading_colon.is_some()
            || ty.path.segments.len() != 2
            || name(&ty.path.segments[0].ident) != root
            || name(&ty.path.segments[1].ident) != p.witness
        {
            continue;
        }
        let f_id = &f.sig.ident;
        let syn::Pat::Ident(binding) = &l.pat else {
            return None;
        };
        let id = &binding.ident;
        if f.sig != parse_quote!(fn #f_id()->bool)
            || args.args.len() != 1
            || ty.path.segments.iter().any(|s| !s.arguments.is_none())
            || call.args.len() != 2
            || init.diverge.is_some()
            || l.pat != parse_quote!(#id)
            || !matches!(
                b.op,
                syn::BinOp::Le(_)
                    | syn::BinOp::Lt(_)
                    | syn::BinOp::Ge(_)
                    | syn::BinOp::Gt(_)
                    | syn::BinOp::Eq(_)
                    | syn::BinOp::Ne(_)
            )
        {
            return None;
        }
        // Both sides must read ordinary bytes. No policy-typed aggregate escapes.
        for value in [&b.left, &b.right] {
            let Expr::Field(field) = &**value else {
                return None;
            };
            let syn::Member::Named(member) = &field.member else {
                return None;
            };
            if *field.base != parse_quote!(#id) || !p.fields.contains(&name(member)) {
                return None;
            }
            edits.push((member.span().byte_range().end, ".0".to_owned()));
        }
        let library = &ty.path.segments[0].ident;
        let witness = &ty.path.segments[1].ident;
        uses.allow(witness);
        for arg in &call.args {
            let range = arg.span().byte_range();
            edits.push((range.start, format!("{library}::{witness}(")));
            edits.push((range.end, ")".into()));
        }
    }
    uses.visit_file(file);
    if !uses.valid || edits.is_empty() {
        return None;
    }
    edits.sort_by_key(|(at, _)| *at);
    let mut result = String::new();
    let mut cursor = 0;
    for (at, text) in edits {
        result.push_str(rust.get(cursor..at)?);
        result.push_str(&text);
        cursor = at;
    }
    result.push_str(rust.get(cursor..)?);
    syn::parse_file(&result).ok()?;
    *rust = result;
    Some(())
}
