use super::{Exports, LevelImports, Owner, Policies, docs, imported};
use crate::forward::name;
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Expr, GenericArgument, Ident, Item, Pat, PathArguments, Stmt, Type,
    spanned::Spanned,
    visit::{self, Visit},
};

fn argument(args: &PathArguments) -> Option<&Type> {
    let PathArguments::AngleBracketed(a) = args else {
        return None;
    };
    if a.args.len() != 1 {
        return None;
    }
    let GenericArgument::Type(t) = a.args.first()? else {
        return None;
    };
    Some(t)
}

#[derive(Default)]
struct Names<'a> {
    libraries: BTreeMap<String, &'a Policies>,
    generics: BTreeMap<String, String>,
    allowed: BTreeSet<usize>,
}
impl Names<'_> {
    fn allow(&mut self, id: &Ident) {
        self.allowed.insert(id.span().byte_range().start);
    }
    fn wrappers(&mut self, mut ty: &Type) -> Option<Vec<String>> {
        let mut chain = Vec::new();
        loop {
            let Type::Path(p) = ty else { return None };
            if p.qself.is_some() || p.path.leading_colon.is_some() {
                return None;
            }
            let last = p.path.segments.last()?;
            let id = name(&last.ident);
            let (root, path) = match p.path.segments.len() {
                1 => (self.generics.get(&id)?.clone(), id.clone()),
                2 if p.path.segments[0].arguments.is_none() => {
                    let first = &p.path.segments[0].ident;
                    self.allow(first);
                    (name(first), format!("{first}::{}", last.ident))
                }
                _ => return None,
            };
            self.allow(&last.ident);
            chain.push(path);
            if *self.libraries.get(&root)?.kinds.get(&id)? {
                ty = argument(&last.arguments)?;
            } else {
                return last.arguments.is_none().then_some(chain);
            }
        }
    }
}

pub(super) fn convert(
    file: &syn::File,
    rust: &mut String,
    imports: &LevelImports<'_>,
) -> Option<()> {
    if !docs(&file.attrs) {
        return None;
    }
    let mut names = Names::default();
    let mut owner = None;
    for (&alias, library) in imports {
        if let Exports::Policies(p) = &library.1 {
            if owner.is_some_and(|id| id != p.owner) {
                return None;
            }
            owner = Some(p.owner.as_str());
            names.libraries.insert(alias.to_owned(), p);
        }
    }
    let root = owner?;
    let Exports::Owner(container) = &imports.get(root)?.1 else {
        return None;
    };
    let mut body = None;
    let mut pair = false;
    for item in &file.items {
        match item {
            Item::Use(u) => {
                let (alias, ids) = imported(u)?;
                if name(alias) == root {
                    for id in ids {
                        if name(id) == container.pair {
                            pair = true;
                        } else if !container.values.contains(&name(id)) {
                            return None;
                        }
                    }
                } else {
                    let p = names.libraries.get(&name(alias))?;
                    for id in ids {
                        // A private import of a concrete policy overrides
                        // default dispatch. Only type constructors are inert.
                        if !*p.kinds.get(&name(id))?
                            || names.generics.insert(name(id), name(alias)).is_some()
                        {
                            return None;
                        }
                    }
                }
            }
            Item::Fn(f)
                if f.sig.ident == "main"
                    && f.sig.inputs.is_empty()
                    && f.sig.generics.params.is_empty()
                    && body.is_none()
                    && docs(&f.attrs) =>
            {
                body = Some(&f.block)
            }
            _ => return None,
        }
    }
    if !pair {
        return None;
    }
    let body = body?;
    let mut check = Check {
        names,
        container,
        bindings: BTreeMap::new(),
        changes: Vec::new(),
        valid: true,
    };
    for stmt in &body.stmts {
        let Stmt::Local(local) = stmt else { continue };
        let Some(init) = &local.init else { continue };
        let Expr::Call(call) = &*init.expr else {
            continue;
        };
        let Expr::Path(p) = &*call.func else { continue };
        let path = &p.path;
        if p.qself.is_some()
            || path.leading_colon.is_some()
            || path.segments.len() != 2
            || name(&path.segments[0].ident) != container.pair
            || path.segments[1].ident != "new"
        {
            continue;
        }
        let (pat, ty) = match &local.pat {
            Pat::Type(t) => {
                let Type::Path(ty) = &*t.ty else { return None };
                if ty.qself.is_some()
                    || ty.path.leading_colon.is_some()
                    || ty.path.segments.len() != 1
                    || name(&ty.path.segments[0].ident) != container.pair
                    || !path.segments[0].arguments.is_none()
                {
                    return None;
                }
                (&*t.pat, argument(&ty.path.segments[0].arguments)?)
            }
            pat if !path.segments[0].arguments.is_none() => {
                (pat, argument(&path.segments[0].arguments)?)
            }
            _ => continue,
        };
        let Pat::Ident(binding) = pat else {
            return None;
        };
        if binding.by_ref.is_some()
            || binding.subpat.is_some()
            || binding.mutability.is_some()
            || call.args.len() != 2
            || !path.segments[1].arguments.is_none()
        {
            return None;
        }
        let chain = check.names.wrappers(ty)?;
        if check
            .bindings
            .insert(name(&binding.ident), chain.len())
            .is_some()
        {
            return None;
        }
        check.names.allow(&binding.ident);
        for arg in &call.args {
            let span = arg.span().byte_range();
            check
                .changes
                .push((span.start, format!("{}(", chain.join("("))));
            check.changes.push((span.end, ")".repeat(chain.len())));
        }
    }
    check.visit_block(body);
    if !check.valid || check.bindings.is_empty() {
        return None;
    }
    check
        .changes
        .sort_by_key(|(at, text)| (*at, text.starts_with(')')));
    let mut result = String::new();
    let mut cursor = 0;
    for (pos, s) in check.changes {
        result.push_str(rust.get(cursor..pos)?);
        result.push_str(&s);
        cursor = pos;
    }
    result.push_str(rust.get(cursor..)?);
    syn::parse_file(&result).ok()?;
    *rust = result;
    Some(())
}

struct Check<'a> {
    names: Names<'a>,
    container: &'a Owner,
    bindings: BTreeMap<String, usize>,
    changes: Vec<(usize, String)>,
    valid: bool,
}

impl Check<'_> {
    fn receiver(&mut self, e: &Expr) -> Option<usize> {
        let Expr::Path(p) = e else { return None };
        if p.qself.is_some() {
            return None;
        }
        let id = p.path.get_ident()?;
        let depth = *self.bindings.get(&name(id))?;
        self.names.allow(id);
        Some(depth)
    }
}

impl<'a> Visit<'a> for Check<'_> {
    fn visit_expr_field(&mut self, f: &'a syn::ExprField) {
        if let syn::Member::Named(id) = &f.member
            && self.container.fields.contains(&name(id))
            && let Some(depth) = self.receiver(&f.base)
        {
            self.changes
                .push((id.span().byte_range().end, ".0".repeat(depth)));
        }
        visit::visit_expr_field(self, f);
    }
    fn visit_expr_method_call(&mut self, m: &'a syn::ExprMethodCall) {
        if m.args.is_empty()
            && m.turbofish.is_none()
            && self.container.methods.contains(&name(&m.method))
        {
            self.receiver(&m.receiver);
        }
        visit::visit_expr_method_call(self, m);
    }
    fn visit_ident(&mut self, id: &'a Ident) {
        let s = name(id);
        if self.bindings.contains_key(&s)
            || self.names.libraries.contains_key(&s)
            || self.names.generics.contains_key(&s)
        {
            self.valid &= self.names.allowed.contains(&id.span().byte_range().start);
        }
    }
    fn visit_macro(&mut self, _: &'a syn::Macro) {
        self.valid = false;
    }
    fn visit_item(&mut self, _: &'a Item) {
        self.valid = false;
    }
    fn visit_attribute(&mut self, _: &'a syn::Attribute) {
        self.valid = false;
    }
}
