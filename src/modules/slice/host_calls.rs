//! Compute a closed set of ordinary direct callers before changing signatures.
//! Adapters only see canonical, resolved paths in the flattened syntax tree.
use super::super::HostBinding;
use super::*;
use crate::package::digest;
use quote::ToTokens;
use syn::{Expr, Path, Token, parse_quote, punctuated::Punctuated, visit_mut};

pub(super) trait Adapter {
    const MODULE: &'static str;
    const ARGUMENT: &'static str;
    const INTERFACE: &'static str;
    const BRIDGE: &'static str;
    const TESTS: bool = false;

    fn error() -> Diagnostic;
    fn parameter() -> syn::FnArg;
    fn parameter_for(_: &BTreeSet<String>) -> syn::FnArg {
        Self::parameter()
    }
    fn lower(&self, expr: &Expr, operations: &mut BTreeSet<String>) -> Result<Option<Expr>>;

    fn remaining_path(&self, _: &mut Path) -> Result<()> {
        Err(Self::error())
    }
    fn check(&self, _: &syn::Signature, _: &BTreeSet<String>) -> Result<()> {
        Ok(())
    }
    fn external(path: &Path) -> bool {
        path.leading_colon.is_some()
            && path
                .segments
                .first()
                .is_some_and(|s| s.ident == Self::MODULE)
    }
}

pub(super) fn identifiers(node: &impl ToTokens, names: &mut BTreeSet<String>) {
    let mut work = vec![node.to_token_stream()];
    while let Some(tokens) = work.pop() {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Ident(id) => {
                    names.insert(name(&id));
                }
                proc_macro2::TokenTree::Group(g) => work.push(g.stream()),
                _ => {}
            }
        }
    }
}

pub(super) fn local(path: &Path) -> Option<String> {
    (path.leading_colon.is_none() && path.segments.len() == 2 && path.segments[0].ident == "crate")
        .then(|| name(&path.segments[1].ident))
}
pub(super) fn direct(call: &syn::ExprCall) -> Option<&Path> {
    let Expr::Path(p) = &*call.func else {
        return None;
    };
    (p.qself.is_none()
        && p.attrs.is_empty()
        && p.path.segments.iter().all(|s| s.arguments.is_none()))
    .then_some(&p.path)
}

// The first traversal replaces only resolved external operations and
// records the call graph. The second injects the argument into its callers.
struct Pass<'a, A> {
    adapter: &'a A,
    bind: Option<&'a BTreeSet<String>>,
    calls: BTreeSet<String>,
    forbidden: BTreeSet<String>,
    operations: BTreeSet<String>,
    invalid: bool,
}

impl<'a, A> Pass<'a, A> {
    fn new(adapter: &'a A, bind: Option<&'a BTreeSet<String>>) -> Self {
        Self {
            adapter,
            bind,
            calls: BTreeSet::new(),
            forbidden: BTreeSet::new(),
            operations: BTreeSet::new(),
            invalid: false,
        }
    }
}

impl<A: Adapter> VisitMut for Pass<'_, A> {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if self.bind.is_none() {
            match self.adapter.lower(expr, &mut self.operations) {
                Ok(Some(mut out)) => {
                    visit_mut::visit_expr_mut(self, &mut out);
                    *expr = out;
                    return;
                }
                Ok(None) => {}
                Err(_) => {
                    self.invalid = true;
                    return;
                }
            }
        }
        if let Expr::Call(call) = expr
            && let Some(p) = direct(call)
            && let Some(key) = local(p)
        {
            for arg in &mut call.args {
                self.visit_expr_mut(arg);
            }
            if self.bind.is_some_and(|set| set.contains(&key)) {
                let parameter = syn::Ident::new(A::ARGUMENT, proc_macro2::Span::call_site());
                call.args.push(parse_quote!(#parameter));
            }
            self.calls.insert(key);
            return;
        }
        visit_mut::visit_expr_mut(self, expr);
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        if let Some(key) = local(path) {
            self.forbidden.insert(key);
        }
        if A::external(path) && self.adapter.remaining_path(path).is_err() {
            self.invalid = true;
            return;
        }
        visit_mut::visit_path_mut(self, path);
    }

    // Only descend into expression lists whose grammar was checked. Hidden
    // calls, constants and deferred execution cannot acquire a new input.
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if mac
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "matches")
        {
            // The module visitor already parsed the pattern and guard.
            // Only the scrutinee is in the caller's lexical scope.
            let parts = mac.parse_body_with(|input: syn::parse::ParseStream| {
                let arg = input.parse::<Expr>()?;
                input.parse::<Token![,]>()?;
                Ok((arg, input.parse::<proc_macro2::TokenStream>()?))
            });
            if let Ok((mut value, tail)) = parts {
                identifiers(&tail, &mut self.forbidden);
                self.visit_expr_mut(&mut value);
                mac.tokens = quote::quote!(#value, #tail);
            } else {
                self.invalid = true;
            }
            return;
        }
        let format = forward::validate::format_arguments(mac).ok().flatten();
        if let Some(f) = &format {
            self.forbidden.extend(f.captures.iter().cloned());
        }
        if (format.is_some() || mac.path.is_ident("vec"))
            && let Ok(mut args) =
                mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        {
            for arg in &mut args {
                self.visit_expr_mut(arg);
            }
            mac.tokens = args.into_token_stream();
        } else {
            identifiers(mac, &mut self.forbidden);
        }
    }
    fn visit_item_mut(&mut self, item: &mut Item) {
        identifiers(item, &mut self.forbidden);
    }
    fn visit_expr_closure_mut(&mut self, x: &mut syn::ExprClosure) {
        identifiers(x, &mut self.forbidden);
    }
    fn visit_expr_async_mut(&mut self, x: &mut syn::ExprAsync) {
        identifiers(x, &mut self.forbidden);
    }
    fn visit_expr_const_mut(&mut self, x: &mut syn::ExprConst) {
        identifiers(x, &mut self.forbidden);
    }
    fn visit_type_mut(&mut self, x: &mut Type) {
        identifiers(x, &mut self.forbidden);
    }
    fn visit_expr_repeat_mut(&mut self, x: &mut syn::ExprRepeat) {
        self.visit_expr_mut(&mut x.expr);
        identifiers(&x.len, &mut self.forbidden);
    }
}

pub(super) fn bind<A: Adapter>(
    adapter: &A,
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<HostBinding> {
    let mut pass = Pass::new(adapter, None);
    let mut functions = BTreeSet::new();
    let mut operations = BTreeSet::new();
    let mut incoming = BTreeMap::<String, Vec<String>>::new();
    let mut existing = BTreeSet::new();
    for (id, item) in &mut closure.items {
        identifiers(index.item(id), &mut existing);
        let Item::Fn(f) = item else {
            identifiers(item, &mut pass.forbidden);
            continue;
        };
        identifiers(&f.sig.inputs, &mut pass.forbidden);
        identifiers(&f.sig.generics, &mut pass.forbidden);
        identifiers(&f.sig.output, &mut pass.forbidden);
        pass.visit_block_mut(&mut f.block);
        let key = name(&f.sig.ident);
        if !pass.operations.is_empty() {
            adapter.check(&f.sig, &pass.operations)?;
            functions.insert(key.clone());
            operations.append(&mut pass.operations);
        }
        for callee in std::mem::take(&mut pass.calls) {
            incoming.entry(callee).or_default().push(key.clone());
        }
    }
    let mut pending = functions.iter().cloned().collect::<Vec<_>>();
    while let Some(key) = pending.pop() {
        for caller in incoming.get(&key).into_iter().flatten() {
            if functions.insert(caller.clone()) {
                pending.push(caller.clone());
            }
        }
    }
    if pass.invalid
        || pass.forbidden.contains(A::MODULE)
        || pass.forbidden.contains(A::ARGUMENT)
        || !pass.forbidden.is_disjoint(&functions)
        || existing
            .iter()
            .any(|s| s == A::ARGUMENT || s.starts_with("Crabsden") || s.starts_with("crabsden_"))
        || !matches!(closure.items.get(selected),Some(Item::Fn(f)) if functions.contains(&name(&f.sig.ident)))
    {
        return Err(A::error());
    }
    let mut test_scenario = None;
    let mut pass = Pass::new(adapter, Some(&functions));
    for (id, item) in &mut closure.items {
        let Item::Fn(f) = item else {
            continue;
        };
        if !functions.contains(&name(&f.sig.ident)) {
            continue;
        }
        if f.sig.ident == "main"
            || f.sig.constness.is_some()
            || f.sig.abi.is_some()
            || f.sig.asyncness.is_some()
            || f.sig.unsafety.is_some()
            || f.sig.variadic.is_some()
        {
            return Err(A::error());
        }
        if forward::is_test(f) {
            if !A::TESTS
                || id != selected
                || !index.graph.main.harness
                || !f.sig.inputs.is_empty()
                || !f.sig.generics.params.is_empty()
                || f.sig.generics.where_clause.is_some()
                || !matches!(f.sig.output, syn::ReturnType::Default)
                || f.attrs.len() != 1
                || !matches!(&f.attrs[0].meta,syn::Meta::Path(p) if p.is_ident("test"))
                || !closure.cargo.fields.is_empty()
                || closure.process
            {
                return Err(A::error());
            }
            test_scenario = Some(f.sig.ident.to_string());
            f.attrs.clear();
        }
        f.sig.inputs.push(A::parameter_for(&operations));
        pass.visit_block_mut(&mut f.block);
    }
    if pass.invalid || index.graph.main.harness != test_scenario.is_some() {
        return Err(A::error());
    }
    Ok(HostBinding {
        functions,
        operations,
        test_scenario,
        interface_sha256: digest(A::INTERFACE),
        rust_backend_sha256: digest(A::BRIDGE),
    })
}
