//! Resolve the call before replacing its callee. The projection deliberately
//! handles error-opaque operations separately from typed parser callbacks.
use super::*;

// An impl Serialize input stays in the original caller. Reject any use
// other than one direct, checked call to the original serializer. In
// particular, captures, shadowing and macros cannot inspect the wrapper.
struct ArgumentUse<'a> {
    name: &'a str,
    mentions: usize,
    opaque: bool,
}

impl syn::visit::Visit<'_> for ArgumentUse<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        self.mentions += usize::from(name(id) == self.name);
    }

    fn visit_macro(&mut self, _: &syn::Macro) {
        self.opaque = true;
    }

    fn visit_item(&mut self, _: &Item) {
        self.opaque = true;
    }

    fn visit_expr_closure(&mut self, _: &syn::ExprClosure) {
        self.opaque = true;
    }

    fn visit_expr_async(&mut self, _: &syn::ExprAsync) {
        self.opaque = true;
    }
}

impl Rewriter<'_, '_> {
    // Keep an owned struct parse separate from from_value. A JSON tree
    // cannot preserve duplicate fields, parse positions or typed errors.
    pub(super) fn visit_owned_json(&mut self, pat: &Pat, init: &mut syn::LocalInit) -> bool {
        let Pat::Type(t) = pat else { return false };
        let Expr::Try(q) = &mut *init.expr else {
            return false;
        };
        let Expr::Call(call) = &mut *q.expr else {
            return false;
        };
        if *t.ty != syn::parse_quote!(Self)
            || *call.func != syn::parse_quote!(serde_json::from_slice)
            || call.args.len() != 1
            || !self.outer_impl
            || self.core_library
            || self.local("serde_json", false)
            || init.diverge.is_some()
            || !call.attrs.is_empty()
            || !q.attrs.is_empty()
            || [
                self.module,
                &self.module[..root_depth(self.module)].to_vec(),
            ]
            .iter()
            .any(|owner| self.index.shadowed_macro(owner, "serde_json"))
        {
            return false;
        }
        let Some(id) = self.subject.clone() else {
            return false;
        };
        self.closure.json = true;
        self.closure.json_destinations.insert(id);
        self.closure
            .json_operations
            .insert("from_slice_owned".into());
        *call.func = syn::parse_quote!(__crabsden_parse_owned);
        self.visit_expr_mut(&mut call.args[0]);
        true
    }

    pub(in crate::modules::slice) fn select_json_argument(&mut self) {
        use syn::visit::Visit;
        let Item::Fn(f) = self.original else { return };
        if self.core_library
            || f.sig.asyncness.is_some()
            || !f.sig.generics.params.is_empty()
            || f.sig.generics.where_clause.is_some()
            || [
                self.module,
                &self.module[..root_depth(self.module)].to_vec(),
            ]
            .iter()
            .any(|owner| {
                self.index.bound(owner, "serde") || self.index.shadowed_macro(owner, "serde")
            })
        {
            return;
        }
        for arg in &f.sig.inputs {
            let syn::FnArg::Typed(arg) = arg else { return };
            let Pat::Ident(p) = &*arg.pat else { return };
            let Type::Reference(r) = &*arg.ty else {
                continue;
            };
            let Type::ImplTrait(t) = &*r.elem else {
                continue;
            };
            let Some(syn::TypeParamBound::Trait(bound)) = t.bounds.first() else {
                continue;
            };
            let path = &bound.path;
            let key = &p.ident;
            if *arg != syn::parse_quote!(#key: &impl #path)
                || !(path == &syn::parse_quote!(serde::Serialize)
                    || path == &syn::parse_quote!(::serde::Serialize)
                    || path.get_ident().is_some_and(|id| self.index.derive_import(self.module, &name(id))
                        .is_some_and(|i| matches!(i.path.as_slice(), [a,b] if a=="serde" && b=="Serialize"))))
            {
                continue;
            }
            let key = name(key);
            let mut uses = ArgumentUse {
                name: &key,
                mentions: 0,
                opaque: false,
            };
            uses.visit_block(&f.block);
            if !uses.opaque && uses.mentions == 1 {
                self.json_argument = Some(key);
                return;
            }
        }
    }

    pub(super) fn bind_json_argument(&mut self, arg: &mut syn::FnArg) -> bool {
        let Some(key) = &self.json_argument else {
            return false;
        };
        let syn::FnArg::Typed(arg) = arg else {
            return false;
        };
        if !matches!(&*arg.pat,Pat::Ident(p) if name(&p.ident) == *key) {
            return false;
        }
        self.visit_pat_mut(&mut arg.pat);
        *arg.ty = syn::parse_quote!(&impl crate::CrabsdenJsonSerialize);
        true
    }

    // The block import resolver has already established Target::Standard.
    // Keep the original variant paths until normal expression/pattern
    // rewriting. The bool distinguishes the single unit variant.
    pub(super) fn json_glob_variants(
        &mut self,
        resolved: &[Ident],
    ) -> Result<BTreeMap<String, bool>> {
        if !matches!(resolved, [root, ty] if root == "serde_json" && ty == "Value")
            || self.core_library
            || self.local("serde_json", false)
            || [
                self.module,
                &self.module[..root_depth(self.module)].to_vec(),
            ]
            .iter()
            .any(|owner| {
                self.index.bound(owner, "serde_json")
                    || self.index.shadowed_macro(owner, "serde_json")
                    || self.index.shadowed_macro(owner, "format")
            })
        {
            return Err(json::invalid());
        }
        self.closure.json = true;
        self.closure.json_operations.insert("value_debug".into());
        Ok(["Null", "Bool", "Number", "String", "Array", "Object"]
            .into_iter()
            .map(|variant| (variant.to_owned(), variant == "Null"))
            .collect())
    }

    // Infer only from a directly annotated binding or the tail of the
    // declaring function. An unrelated retained derive proves nothing
    // about the type expected at this conversion.
    fn decoder_target(&self, method: &Ident, source: &Path) -> Option<Type> {
        if source
            .segments
            .iter()
            .take(source.segments.len().checked_sub(1)?)
            .any(|s| !s.arguments.is_none())
        {
            return None;
        }
        match &source.segments.last()?.arguments {
            PathArguments::AngleBracketed(a) if a.args.len() == 1 => {
                let syn::GenericArgument::Type(ty) = a.args.first()? else {
                    return None;
                };
                return Some(ty.clone());
            }
            PathArguments::None => {}
            _ => return None,
        }
        if !matches!(name(method).as_str(), "unwrap" | "expect" | "ok") {
            return None;
        }
        let Item::Fn(f) = self.original else {
            return None;
        };
        let same_call = |expr: &Expr| {
            matches!(expr,Expr::MethodCall(m)
            if m.method == *method && m.method.span().byte_range() == method.span().byte_range())
        };
        let mut output = None;
        for stmt in &f.block.stmts {
            if let syn::Stmt::Local(local) = stmt
                && let Pat::Type(t) = &local.pat
                && let Some(init) = &local.init
                && same_call(&init.expr)
            {
                output = Some(&*t.ty);
            }
        }
        if let Some(syn::Stmt::Expr(expr, None)) = f.block.stmts.last()
            && same_call(expr)
            && let syn::ReturnType::Type(_, ty) = &f.sig.output
        {
            output = Some(&**ty);
        }
        let ty = output?;
        if method != "ok" {
            return Some(ty.clone());
        }
        let Type::Path(p) = ty else { return None };
        if p.qself.is_some()
            || p.path.leading_colon.is_some()
            || p.path.segments.len() != 1
            || p.path.segments[0].ident != "Option"
            || self.index.bound(self.module, "Option")
            || self.local("Option", false)
        {
            return None;
        }
        let PathArguments::AngleBracketed(a) = &p.path.segments[0].arguments else {
            return None;
        };
        let syn::GenericArgument::Type(inner) = a.args.first()? else {
            return None;
        };
        (a.args.len() == 1).then(|| inner.clone())
    }

    // Rust can coerce unrelated receivers in a new call. Require source
    // evidence of Value before selecting the compact tree encoder.
    fn compact_argument(&self, arg: &Expr) -> bool {
        let borrowed = |e: &Expr| {
            if let Expr::Path(p) = e
                && p.qself.is_none()
                && let Some(id) = p.path.get_ident()
            {
                self.json_binding(&name(id))
            } else {
                None
            }
        };
        if matches!(borrowed(arg), Some(json_macro::Leaf::BorrowedTree)) {
            return true;
        }
        let Expr::Reference(r) = arg else {
            return false;
        };
        if r.mutability.is_some() {
            return false;
        }
        if matches!(
            borrowed(&r.expr),
            Some(json_macro::Leaf::Tree | json_macro::Leaf::BorrowedTree)
        ) {
            return true;
        }
        match r.expr.as_ref() {
            Expr::Macro(m) => self.json_constructor(&m.mac.path),
            Expr::Call(c) => {
                let Expr::Path(path) = &*c.func else {
                    return false;
                };
                let parts: Vec<_> = path.path.segments.iter().map(|s| s.ident.clone()).collect();
                if path.qself.is_some()
                    || parts.is_empty()
                    || self.local(&name(&parts[0]), parts.len() == 1)
                {
                    return false;
                }
                let Ok(found) = self.index.find(
                    self.module,
                    &parts,
                    path.path.leading_colon.is_some(),
                    &mut BTreeSet::new(),
                ) else {
                    return false;
                };
                let Target::Item(id) = found.target else {
                    return false;
                };
                let Item::Fn(f) = self.index.item(&id) else {
                    return false;
                };
                if found.path.len() != 1 || !f.sig.generics.params.is_empty() {
                    return false;
                }
                let syn::ReturnType::Type(_, ty) = &f.sig.output else {
                    return false;
                };
                let Type::Path(result) = &**ty else {
                    return false;
                };
                let names: Vec<_> = result
                    .path
                    .segments
                    .iter()
                    .map(|s| s.ident.clone())
                    .collect();
                result.qself.is_none() && self.index.find(&id.0,&names,result.path.leading_colon.is_some(),&mut BTreeSet::new())
                    .is_ok_and(|r| matches!(r.target,Target::Standard) && matches!(r.path.as_slice(),[a,b] if a=="serde_json" && b=="Value"))
            }
            _ => false,
        }
    }

    pub(super) fn visit_json_operation(&mut self, node: &mut syn::ExprMethodCall) -> bool {
        let Expr::Call(call) = &mut *node.receiver else {
            return false;
        };
        let Expr::Path(p) = &mut *call.func else {
            return false;
        };
        let parts: Vec<_> = p.path.segments.iter().map(|s| s.ident.clone()).collect();
        if p.qself.is_some()
            || parts.is_empty()
            || (p.path.leading_colon.is_none() && self.local(&name(&parts[0]), parts.len() == 1))
        {
            return false;
        }
        let mut modules = BTreeSet::new();
        let Ok(found) = self.index.find(
            self.module,
            &parts,
            p.path.leading_colon.is_some(),
            &mut modules,
        ) else {
            return false;
        };
        let names: Vec<_> = found.path.iter().map(name).collect();
        let Some(op) = json::operation(&names) else {
            return false;
        };
        if !matches!(found.target, Target::Standard) {
            return false;
        }
        let consumed = match name(&node.method).as_str() {
            "unwrap" | "ok" | "is_ok" | "is_err" => node.args.is_empty(),
            "expect" => node.args.len() == 1,
            _ => false,
        };
        let argument = op == "to_vec"
            && node.method == "expect"
            && matches!(
                node.args.first(),
                Some(Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(_),
                    ..
                }))
            )
            && matches!(call.args.first(), Some(Expr::Path(a)) if a.qself.is_none() && a.attrs.is_empty()
                && a.path.get_ident().is_some_and(|i| self.json_argument.as_deref() == Some(&name(i))));
        if !consumed
            || self.core_library
            || !call.attrs.is_empty()
            || !p.attrs.is_empty()
            || node.turbofish.is_some()
            || call.args.len() != 1
            || (!matches!(op, "from_value" | "from_slice")
                && !argument
                && !self.compact_argument(&call.args[0]))
            || (!matches!(op, "from_value" | "from_slice")
                && p.path.segments.iter().any(|s| !s.arguments.is_none()))
            || [
                self.module,
                &self.module[..root_depth(self.module)].to_vec(),
            ]
            .iter()
            .any(|owner| {
                self.index.shadowed_macro(owner, "format")
                    || self.index.bound(owner, "serde_json")
                    || self.index.shadowed_macro(owner, "serde_json")
            })
        {
            self.error = Some(json::invalid());
            return true;
        }
        let target = quote::format_ident!("crabsden_json_{op}");
        let mut op = op;
        if argument {
            p.path = syn::parse_quote!(crate::CrabsdenJsonSerialize::crabsden_json_serialize);
        } else if op == "from_slice" {
            if node.method != "ok" || !node.attrs.is_empty() || !self.owned_parse_target(&p.path) {
                self.error = Some(json::invalid());
                return true;
            }
            p.path = syn::parse_quote!(__crabsden_parse_json);
            op = "from_slice_option";
        } else if op == "from_value" {
            let Some(mut ty) = self.decoder_target(&node.method, &p.path) else {
                self.error = Some(json::invalid());
                return true;
            };
            let Some(id) = super::super::nominal(self.index, self.module, &ty) else {
                self.error = Some(json::invalid());
                return true;
            };
            self.visit_type_mut(&mut ty);
            self.closure.json_destinations.insert(id);
            p.path = syn::parse_quote!(crate::#target::<#ty>);
        } else {
            p.path = syn::parse_quote!(crate::#target);
        }
        self.closure.modules.extend(modules);
        self.closure.json = true;
        self.closure
            .json_operations
            .insert(if argument { "serialize_argument" } else { op }.to_owned());
        for attr in &mut node.attrs {
            self.visit_attribute_mut(attr);
        }
        for arg in call.args.iter_mut().chain(&mut node.args) {
            self.visit_expr_mut(arg);
        }
        true
    }

    fn owned_parse_target(&mut self, path: &Path) -> bool {
        let mut segments = path.segments.iter();
        let Some(last) = segments.next_back() else {
            return false;
        };
        let PathArguments::AngleBracketed(args) = &last.arguments else {
            return false;
        };
        let Some(syn::GenericArgument::Type(mut ty)) = args.args.first().cloned() else {
            return false;
        };
        if segments.any(|s| !s.arguments.is_none())
            || args.colon2_token.is_none()
            || args.args.len() != 1
        {
            return false;
        }
        self.visit_type_mut(&mut ty);
        ty == syn::parse_quote!(crate::CrabsdenJsonValue)
    }
}
