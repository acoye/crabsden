//! Cargo expands env! at build time. Keep that input explicit and immutable
//! through direct free-function calls. No command, environment or path lookup
//! can recover the original value after migration.
use super::*;
use crate::modules::CargoContext;
use syn::visit;

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "cargo-context",
        "expected an unshadowed Cargo variable in an ordinary function with direct callers",
    )
}

impl Rewriter<'_, '_> {
    pub(super) fn lower_cargo(
        &mut self,
        invocation: &syn::ExprMacro,
        variable: String,
    ) -> Result<Expr> {
        let Item::Fn(_) = self.original else {
            return Err(invalid());
        };
        if !invocation.attrs.is_empty()
            || root_depth(self.module) != 0
            || self.local("env", false)
            || self.index.shadowed_macro(self.module, "env")
            || (self.closure.cargo.fields.is_empty() && self.index.export_risk(self.module, "env"))
        {
            return Err(invalid());
        }
        let field = if variable == "CARGO_MANIFEST_DIR" {
            syn::parse_quote!(manifest_dir)
        } else {
            syn::parse_quote!(binary)
        };
        let context = &mut self.closure.cargo;
        if context
            .fields
            .insert(name(&field), variable.clone())
            .is_some_and(|prior| prior != variable)
        {
            return Err(invalid());
        }
        Ok(syn::parse_quote!(__crabsden_cargo.#field))
    }
}

impl CargoContext {
    // This adapter is for the original Cargo target, never the projected
    // library. The target supplies its own build inputs at compile time.
    pub(crate) fn test_adapter(
        &self,
        library: &str,
        process: Option<&crate::modules::ProcessHost>,
    ) -> Result<Option<String>> {
        let Some(test) = &self.test_scenario else {
            return Ok(None);
        };
        let test = syn::parse_str::<Ident>(test).map_err(|_| invalid())?;
        let library = syn::parse_str::<Ident>(library).map_err(|_| invalid())?;
        let host = process
            .filter(|host| host.functions.contains(&name(&test)))
            .map(|_| quote!(::<::std::process::Command>));
        let fields = self.fields.iter().map(|(field, key)| {
            let field = quote::format_ident!("{field}");
            quote!(#field: ::core::env!(#key))
        });
        let file: syn::File = syn::parse_quote! {
            #[test]
            fn #test() {
                static INPUT: ::#library::CrabsdenCargo = ::#library::CrabsdenCargo {
                    #(#fields,)*
                };
                ::#library::#test #host (&INPUT)
            }
        };
        Ok(Some(prettyplease::unparse(&file)))
    }

    pub(in crate::modules::slice) fn support(&self) -> String {
        let fields = self
            .fields
            .keys()
            .map(|name| quote::format_ident!("{name}"));
        // The alias keeps the new 'static borrow out of lifetime elision on
        // functions that already return a reference tied to a single input.
        quote!(
            pub struct CrabsdenCargo { #(pub #fields: &'static ::std::primitive::str,)* }
            pub type CrabsdenCargoRef = &'static crate::CrabsdenCargo;
        )
        .to_string()
    }
}

fn identifiers(tokens: proc_macro2::TokenStream, mut visit: impl FnMut(String)) {
    let mut pending = vec![tokens];
    while let Some(stream) = pending.pop() {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Ident(id) => visit(name(&id)),
                proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                _ => {}
            }
        }
    }
}

fn local(path: &Path) -> Option<String> {
    (path.leading_colon.is_none() && path.segments.len() == 2 && path.segments[0].ident == "crate")
        .then(|| name(&path.segments[1].ident))
}

fn callee(call: &syn::ExprCall) -> Option<String> {
    let Expr::Path(p) = &*call.func else {
        return None;
    };
    if p.qself.is_some() || p.path.segments.iter().any(|s| !s.arguments.is_none()) {
        return None;
    }
    local(&p.path)
}

#[derive(Default)]
struct Calls {
    direct: BTreeSet<String>,
    forbidden: BTreeSet<String>,
    context: bool,
}

impl Calls {
    fn forbid(&mut self, node: &impl ToTokens) {
        identifiers(node.to_token_stream(), |key| {
            self.forbidden.insert(key);
        });
    }

    fn scan(&mut self, f: &syn::ItemFn) {
        // A test may use a small local adapter to assemble the arguments
        // of a helper. Only enter that closure if it cannot escape the test.
        let wrappers = if forward::is_test(f) {
            LocalCalls::check(&f.block)
        } else {
            BTreeSet::new()
        };
        for stmt in &f.block.stmts {
            if let Some((id, closure)) = wrapper(stmt)
                && wrappers.contains(&name(id))
            {
                visit::visit_expr_closure(self, closure);
            } else {
                self.visit_stmt(stmt);
            }
        }
    }
}

fn wrapper(stmt: &syn::Stmt) -> Option<(&Ident, &syn::ExprClosure)> {
    let syn::Stmt::Local(local) = stmt else {
        return None;
    };
    let syn::Pat::Ident(binding) = &local.pat else {
        return None;
    };
    let init = local.init.as_ref()?;
    let Expr::Closure(f) = &*init.expr else {
        return None;
    };
    if binding.by_ref.is_some()
        || binding.mutability.is_some()
        || binding.subpat.is_some()
        || init.diverge.is_some()
        || f.capture.is_some()
        || f.asyncness.is_some()
        || !matches!(&*f.body, Expr::Call(call) if callee(call).is_some())
    {
        return None;
    }
    Some((&binding.ident, f))
}

// Exactly one immutable binding and at least one direct call. Any other
// reference, shadow, nested capture or mention in macro tokens disqualifies
// the binding, including implicit captures in format strings.
#[derive(Default)]
struct LocalCalls {
    candidates: BTreeSet<String>,
    called: BTreeSet<String>,
}

impl LocalCalls {
    fn check(block: &syn::Block) -> BTreeSet<String> {
        let mut uses = Self::default();
        let mut seen = BTreeSet::new();
        for stmt in &block.stmts {
            if let Some((id, f)) = wrapper(stmt)
                && seen.insert(name(id))
            {
                uses.candidates.insert(name(id));
                uses.visit_expr_closure(f);
            } else if !uses.candidates.is_empty() {
                uses.visit_stmt(stmt);
            }
        }
        uses.candidates.retain(|key| uses.called.contains(key));
        uses.candidates
    }

    fn exclude(&mut self, node: &impl ToTokens) {
        identifiers(node.to_token_stream(), |id| {
            self.candidates.remove(&id);
        });
    }
}

impl<'ast> Visit<'ast> for LocalCalls {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.qself.is_none()
            && let Some(id) = p.path.get_ident()
        {
            self.called.insert(name(id));
            for arg in &call.args {
                self.visit_expr(arg);
            }
        } else {
            visit::visit_expr_call(self, call);
        }
    }
    fn visit_ident(&mut self, id: &Ident) {
        self.candidates.remove(&name(id));
    }
    fn visit_expr_closure(&mut self, f: &'ast syn::ExprClosure) {
        self.exclude(f);
    }
    fn visit_expr_async(&mut self, f: &'ast syn::ExprAsync) {
        self.exclude(f);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.exclude(mac);
        if let Ok(Some(format)) = forward::validate::format_arguments(mac) {
            for capture in format.captures {
                self.candidates.remove(&capture);
            }
        }
    }
}

fn arguments(mac: &syn::Macro) -> Option<Punctuated<Expr, Token![,]>> {
    // Both passes use the same expression grammar. Other token trees may
    // contain constant lengths or patterns and cannot capture an argument.
    if mac.path.segments.last()?.ident != "vec"
        && forward::validate::format_arguments(mac).ok()?.is_none()
    {
        return None;
    }
    mac.parse_body_with(Punctuated::parse_terminated).ok()
}

impl<'ast> Visit<'ast> for Calls {
    fn visit_ident(&mut self, id: &Ident) {
        self.context |= id == "__crabsden_cargo";
    }
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Some(key) = callee(call) {
            self.direct.insert(key);
            for arg in &call.args {
                self.visit_expr(arg);
            }
        } else {
            visit::visit_expr_call(self, call);
        }
    }

    fn visit_path(&mut self, path: &'ast Path) {
        if let Some(key) = local(path) {
            self.forbidden.insert(key);
        }
        visit::visit_path(self, path);
    }

    // Nested items and constants cannot capture a function argument.
    fn visit_item(&mut self, item: &'ast Item) {
        self.forbid(item);
    }
    fn visit_type(&mut self, ty: &'ast Type) {
        self.forbid(ty);
    }
    fn visit_generic_argument(&mut self, argument: &'ast syn::GenericArgument) {
        self.forbid(argument);
    }
    // A caller-supplied reference can change a closure's captures or turn a
    // mutable borrow of a temporary into a mutable borrow of a shared field.
    fn visit_expr_closure(&mut self, expr: &'ast syn::ExprClosure) {
        self.forbid(expr);
    }
    fn visit_expr_async(&mut self, expr: &'ast syn::ExprAsync) {
        self.forbid(expr);
    }
    fn visit_expr_reference(&mut self, expr: &'ast syn::ExprReference) {
        if expr.mutability.is_some() {
            self.forbid(expr);
        } else {
            visit::visit_expr_reference(self, expr);
        }
    }
    fn visit_expr_repeat(&mut self, expr: &'ast syn::ExprRepeat) {
        self.visit_expr(&expr.expr);
        self.forbid(&expr.len);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some(args) = arguments(mac) {
            for arg in &args {
                self.visit_expr(arg);
            }
        } else {
            self.forbid(mac);
        }
        if let Ok(Some(format)) = forward::validate::format_arguments(mac) {
            self.forbidden.extend(format.captures);
        }
    }
}

struct Bind<'a>(&'a BTreeSet<String>);
impl VisitMut for Bind<'_> {
    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if let Some(mut args) = arguments(mac) {
            for arg in &mut args {
                self.visit_expr_mut(arg);
            }
            mac.tokens = args.into_token_stream();
        }
    }

    fn visit_expr_call_mut(&mut self, call: &mut syn::ExprCall) {
        visit_mut::visit_expr_call_mut(self, call);
        if callee(call).is_some_and(|name| self.0.contains(&name)) {
            call.args.push(syn::parse_quote!(__crabsden_cargo));
        }
    }
}

pub(in crate::modules::slice) fn bind(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<CargoContext> {
    let mut context = std::mem::take(&mut closure.cargo);
    let mut incoming = BTreeMap::<String, Vec<String>>::new();
    let mut uses = Calls::default();
    for (id, item) in &closure.items {
        let mut reserved = false;
        identifiers(index.item(id).to_token_stream(), |key| {
            reserved |= matches!(
                key.as_str(),
                "CrabsdenCargo" | "CrabsdenCargoRef" | "__crabsden_cargo"
            );
        });
        if reserved {
            return Err(invalid());
        }
        if let Item::Fn(f) = item {
            uses.forbid(&f.sig.inputs);
            uses.forbid(&f.sig.output);
            uses.forbid(&f.sig.generics);
            uses.scan(f);
            // These are the final flattened names, after alias resolution
            // and any renaming of distinct same-spelled local declarations.
            if std::mem::take(&mut uses.context) {
                context.functions.insert(name(&f.sig.ident));
            }
            for callee in std::mem::take(&mut uses.direct) {
                incoming.entry(callee).or_default().push(name(&f.sig.ident));
            }
        } else {
            uses.forbid(item);
        }
    }
    let mut pending = context.functions.iter().cloned().collect::<Vec<_>>();
    while let Some(key) = pending.pop() {
        for caller in incoming.get(&key).into_iter().flatten() {
            if context.functions.insert(caller.clone()) {
                pending.push(caller.clone());
            }
        }
    }
    if uses.forbidden.contains("__crabsden_cargo")
        || !context.functions.is_disjoint(&uses.forbidden)
        || !matches!(closure.items.get(selected), Some(Item::Fn(f)) if context.functions.contains(&name(&f.sig.ident)))
    {
        return Err(invalid());
    }
    for (id, item) in &mut closure.items {
        let Item::Fn(f) = item else { continue };
        // A linked #[test] cannot take a context (or a generic process
        // host). Export only the selected plain test as a callable scenario.
        // Never reinterpret harness options such as ignore or should_panic.
        if forward::is_test(f) {
            let unit = match &f.sig.output {
                syn::ReturnType::Default => true,
                syn::ReturnType::Type(_, ty) => {
                    matches!(&**ty, Type::Tuple(t) if t.elems.is_empty())
                }
            };
            if id != selected
                || !index.graph.main.harness
                || !f.sig.inputs.is_empty()
                || f.sig.generics != syn::Generics::default()
                || !unit
                || !matches!(f.attrs.as_slice(), [test] if *test == syn::parse_quote!(#[test]))
            {
                return Err(invalid());
            }
            context.test_scenario = Some(f.sig.ident.to_string());
            f.attrs.remove(0);
        }
        if !context.functions.contains(&name(&f.sig.ident)) {
            continue;
        }
        if name(&f.sig.ident) == "main"
            || f.sig.constness.is_some()
            || f.sig.abi.is_some()
            || f.sig.asyncness.is_some()
            || f.sig.unsafety.is_some()
            || f.sig.variadic.is_some()
            || !f.sig.generics.params.is_empty()
            || f.sig.generics.where_clause.is_some()
        {
            return Err(invalid());
        }
        f.sig
            .inputs
            .push(syn::parse_quote!(__crabsden_cargo: crate::CrabsdenCargoRef));
        Bind(&context.functions).visit_block_mut(&mut f.block);
    }
    if index.graph.main.harness != context.test_scenario.is_some() {
        return Err(invalid());
    }
    Ok(context)
}
