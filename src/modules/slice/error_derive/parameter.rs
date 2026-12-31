//! Each foreign payload is a type parameter, never a stand-in value.
//! The field, From conversion and source downcast all use the same type.
use super::{BTreeSet, Diagnostic, ErrorParameter, Id, Index, Item, Result, Type, name};
use crate::modules::{ErrorPayload, label, slice::Closure};
use quote::format_ident;
use syn::{
    Expr, GenericArgument, Ident, PathArguments, ReturnType,
    visit::{self, Visit},
    visit_mut::{self, VisitMut},
};
const PARAM: &str = "__CrabsdenCause";
mod classifier;
pub(in crate::modules::slice) use classifier::clone_enum;
mod collection;
mod file;
pub(in crate::modules::slice) mod parser;

pub(super) fn unsupported() -> Diagnostic {
    Diagnostic::new(
        "unsupported-derive",
        "a foreign error requires verified tuple conversions and either direct Result calls with known residuals or a closed error classifier",
    )
}

pub(in crate::modules) fn check_manifest(
    base: &std::path::Path,
    manifest: &toml::Value,
) -> Result<()> {
    let package = manifest.get("package").ok_or_else(unsupported)?;
    if package.get("workspace").is_some()
        || manifest
            .get("lib")
            .and_then(|lib| lib.get("edition"))
            .is_some()
        || ["bin", "test", "example", "bench"]
            .iter()
            .filter_map(|k| manifest.get(k).and_then(toml::Value::as_array))
            .flatten()
            .any(|t| t.get("edition").is_some())
        || ["workspace", "target", "patch", "replace"]
            .iter()
            .any(|k| manifest.get(k).is_some())
        || base.ancestors().skip(1).any(|p| {
            !matches!(std::fs::symlink_metadata(p.join("Cargo.toml")),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound)
        })
    {
        return Err(unsupported());
    }
    Ok(())
}

fn reserved(id: &Ident) -> bool {
    name(id).starts_with(PARAM)
}

#[derive(Default)]
struct Collision(bool);
impl Visit<'_> for Collision {
    fn visit_ident(&mut self, id: &Ident) {
        self.0 |= reserved(id);
    }
}

pub(super) fn prepare(
    index: &Index<'_>,
    id: &Id,
    en: &mut syn::ItemEnum,
    previous: &[(Id, ErrorParameter)],
) -> Result<Option<ErrorParameter>> {
    // Different source declarations can share the same foreign type.
    let mut known = std::collections::BTreeMap::new();
    for (_, p) in previous {
        known.insert(p.argument.clone(), p.parameter.clone());
        for extra in &p.additional {
            known.insert(extra.argument.clone(), extra.parameter.clone());
        }
    }
    let mut payloads = Vec::new();
    let mut conversions = 0;
    let mut seen = BTreeSet::new();
    for variant in &en.variants {
        for field in &variant.fields {
            let from = field.attrs.iter().any(|a| a.path().is_ident("from"));
            conversions += usize::from(from);
            let (root, argument, version) = if field.ty == syn::parse_quote!(serde_json::Error) {
                ("serde_json", "serde_json::Error", "1.0.154")
            } else if field.ty == syn::parse_quote!(zip::result::ZipError) {
                ("zip", "zip::result::ZipError", "4.6.1")
            } else if field.ty == syn::parse_quote!(png::DecodingError) {
                ("png", "png::DecodingError", "0.18.1")
            } else {
                continue;
            };
            if index.bound(&id.0, root) {
                continue;
            }
            if !from
                || !matches!(&variant.fields, syn::Fields::Unnamed(f) if f.unnamed.len()==1)
                || !seen.insert(argument)
                || index.shadowed_macro(&vec![], root)
                || index.shadowed_macro(&id.0, root)
            {
                return Err(unsupported());
            }
            let count = known.len();
            let parameter = known
                .entry(argument.to_owned())
                .or_insert_with(|| {
                    if count == 0 {
                        PARAM.to_owned()
                    } else {
                        format!("{PARAM}{}", count + 1)
                    }
                })
                .clone();
            if index.bound(&id.0, &parameter) {
                return Err(unsupported());
            }
            payloads.push(ErrorPayload {
                variant: name(&variant.ident),
                parameter,
                argument: argument.into(),
                package_version: version.into(),
            });
        }
    }
    if payloads.is_empty() {
        return Ok(None);
    }
    let mut collision = Collision::default();
    collision.visit_item_enum(en);
    if collision.0
        || index.graph.main.harness
        || index.shadowed_macro(&vec![], "thiserror")
        || en
            .attrs
            .iter()
            .any(|a| !a.path().is_ident("doc") && *a != syn::parse_quote!(#[derive(Debug)]))
    {
        return Err(unsupported());
    }
    // A generic From<P> would overlap any other From implementation when
    // P is that other payload. Keep named variant constructors and every
    // concrete conversion. The graph check below forbids foreign residuals.
    let mut omitted_from = Vec::new();
    for payload in &payloads {
        let variant = en
            .variants
            .iter_mut()
            .find(|v| name(&v.ident) == payload.variant)
            .ok_or_else(unsupported)?;
        let ident = format_ident!("{}", payload.parameter);
        variant.fields.iter_mut().next().ok_or_else(unsupported)?.ty = syn::parse_quote!(#ident);
        en.generics
            .params
            .push(syn::parse_quote!(#ident: ::std::error::Error + 'static));
        if conversions > 1 {
            omitted_from.push(payload.variant.clone());
        }
    }
    let mut payloads = payloads.into_iter();
    let first = payloads.next().ok_or_else(unsupported)?;
    Ok(Some(ErrorParameter {
        json_from_slice: false,
        type_path: format!("{}::{}", label(&id.0), name(&en.ident)),
        variant: first.variant,
        parameter: first.parameter,
        argument: first.argument,
        package_version: first.package_version,
        additional: payloads.collect(),
        omitted_from,
        functions: Vec::new(),
        wrapper: None,
        wrapper_payloads: Vec::new(),
        wrapper_functions: Vec::new(),
        related: Vec::new(),
    }))
}

pub(super) fn implementations(items: &mut [Item], evidence: &ErrorParameter) -> Result<()> {
    let params = std::iter::once(&evidence.parameter)
        .chain(evidence.additional.iter().map(|p| &p.parameter))
        .map(|p| format_ident!("{}", p))
        .collect::<Vec<_>>();
    for item in items {
        let Item::Impl(i) = item else {
            return Err(unsupported());
        };
        i.generics = syn::parse_quote!(<#(#params: ::std::error::Error + 'static),*>);
        let ty = &i.self_ty;
        *i.self_ty = syn::parse_quote!(#ty<#(#params),*>);
    }
    Ok(())
}

// After resolution all calls and constructors use flattened crate paths.
// Collect the complete set of affected functions before checking bodies,
// so declaration order, reexports and mutual recursion do not matter.
fn local(path: &syn::Path, functions: &BTreeSet<String>) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == 2
        && path.segments[0].ident == "crate"
        && functions.contains(&name(&path.segments[1].ident))
}

fn returns_error(f: &syn::ItemFn, error: &Ident) -> bool {
    result_error(&f.sig, error)
}

fn result_error(sig: &syn::Signature, error: &Ident) -> bool {
    let ReturnType::Type(_, ty) = &sig.output else {
        return false;
    };
    let Type::Path(path) = &**ty else {
        return false;
    };
    let mut bare = path.path.clone();
    let Some(last) = bare.segments.last_mut() else {
        return false;
    };
    let PathArguments::AngleBracketed(args) = std::mem::take(&mut last.arguments) else {
        return false;
    };
    path.qself.is_none()
        && (bare.is_ident("Result")
            || bare == syn::parse_quote!(::std::result::Result)
            || bare == syn::parse_quote!(::core::result::Result))
        && args.args.len() == 2
        && matches!(args.args[0], GenericArgument::Type(_))
        && args.args[1] == syn::parse_quote!(crate::#error)
}

#[derive(Default)]
struct Constructors {
    variants: BTreeSet<(String, usize)>,
    io: bool,
    wraps: Option<Ident>,
}

fn constructors(index: &Index<'_>, id: &Id, source: &Id) -> Result<Constructors> {
    let Item::Enum(original) = index.item(id) else {
        return Err(unsupported());
    };
    let mut set = Constructors::default();
    for v in &original.variants {
        if let Some(field) = v
            .fields
            .iter()
            .find(|f| f.attrs.iter().any(|a| a.path().is_ident("from")))
        {
            match super::classify(index, &id.0, &field.ty) {
                Ok(super::Kind::Error(super::Cause::Io)) => set.io = true,
                Ok(super::Kind::Error(super::Cause::Local(inner))) if &inner == source => {
                    set.wraps = Some(v.ident.clone());
                }
                _ => {}
            }
        } else if !matches!(v.fields, syn::Fields::Named(_)) {
            set.variants.insert((name(&v.ident), v.fields.len()));
        }
    }
    Ok(set)
}

struct Uses<'a> {
    native: file::Native,
    ty: &'a Ident,
    source: &'a Ident,
    outer: Constructors,
    inner: Constructors,
    functions: BTreeSet<String>,
    inner_functions: BTreeSet<String>,
    returns_inner: bool,
    files: BTreeSet<String>,
    slices: BTreeSet<String>,
    collects: bool,
    in_result: bool,
    invalid: bool,
}

impl Uses<'_> {
    fn result_type(&self) -> (&Ident, &Constructors) {
        if self.returns_inner {
            (self.source, &self.inner)
        } else {
            (self.ty, &self.outer)
        }
    }

    fn construction(&mut self, expr: &Expr) {
        let (constructor, arg) = match expr {
            Expr::Call(c) if c.args.len() == 1 => (&*c.func, Some(&c.args[0])),
            Expr::Path(_) => (expr, None),
            _ => {
                self.invalid = true;
                return;
            }
        };
        let (ty, constructors) = self.result_type();
        if let Expr::Path(p) = constructor
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 3
            && p.path.segments[0].ident == "crate"
            && p.path.segments[1].ident == *ty
            && constructors
                .variants
                .contains(&(name(&p.path.segments[2].ident), usize::from(arg.is_some())))
            && p.path.segments.iter().all(|s| s.arguments.is_none())
        {
            if let Some(arg) = arg {
                self.visit_expr(arg);
            }
        } else {
            self.invalid = true;
        }
    }

    fn block(&mut self, block: &syn::Block) {
        let Some((tail, statements)) = block.stmts.split_last() else {
            self.invalid = true;
            return;
        };
        let prior = self.slices.clone();
        let files = self.native.files.clone();
        for stmt in statements {
            self.visit_stmt(stmt);
        }
        if let syn::Stmt::Expr(expr, None) = tail {
            self.output(expr);
        } else {
            self.visit_stmt(tail);
        }
        self.slices = prior;
        self.native.files = files;
    }

    // Both ? and map_err(Outer::Variant) can use a direct inner call.
    // Never infer that edge through a closure, local alias or trait method.
    fn inner_call(&mut self, expr: &Expr) -> bool {
        if self.in_result
            && !self.returns_inner
            && self.outer.wraps.is_some()
            && let Expr::Call(c) = expr
            && let Expr::Path(p) = &*c.func
            && p.qself.is_none()
            && local(&p.path, &self.inner_functions)
            && p.path.segments.iter().all(|s| s.arguments.is_none())
        {
            for arg in &c.args {
                self.visit_expr(arg);
            }
            return true;
        }
        false
    }

    // Only the same error can cross a tail or return boundary.
    // In particular, never infer an arbitrary .into() or ? conversion.
    fn output(&mut self, expr: &Expr) {
        match expr {
            Expr::MethodCall(m) if self.native.inherent(m) => {
                for arg in &m.args {
                    self.visit_expr(arg);
                }
            }
            Expr::MethodCall(c) if c.method == "collect" => self.collection(c),
            Expr::Call(c)
                if matches!(&*c.func,Expr::Path(p) if p.qself.is_none()
                && local(&p.path,&self.functions)
                && local(&p.path,&self.inner_functions) == self.returns_inner
                && p.path.segments.iter().all(|s|s.arguments.is_none())) =>
            {
                for arg in &c.args {
                    self.visit_expr(arg);
                }
            }
            Expr::Call(c) if c.args.len() == 1 => {
                if matches!(&*c.func, Expr::Path(p) if p.qself.is_none() && p.path.is_ident("Err"))
                {
                    self.construction(&c.args[0]);
                } else if matches!(&*c.func, Expr::Path(p) if p.qself.is_none() && p.path.is_ident("Ok"))
                {
                    self.visit_expr(&c.args[0]);
                } else {
                    self.invalid = true;
                }
            }
            Expr::MethodCall(c) if c.args.len() == 1 && c.turbofish.is_none() => {
                let outer = self.ty;
                if c.method == "map_err"
                    && let Some(variant) = &self.outer.wraps
                    && c.args[0] == syn::parse_quote!(crate::#outer::#variant)
                    && self.inner_call(&c.receiver)
                {
                    return;
                }
                self.visit_expr(&c.receiver);
                if c.method == "ok_or" {
                    self.construction(&c.args[0]);
                } else if matches!(name(&c.method).as_str(), "map_err" | "ok_or_else")
                    && let Expr::Closure(f) = &c.args[0]
                    && ((c.method == "map_err"
                        && f.inputs.len() == 1
                        && matches!(f.inputs[0], syn::Pat::Wild(_)))
                        || (c.method == "ok_or_else" && f.inputs.is_empty()))
                    && matches!(f.output, ReturnType::Default)
                {
                    let prior = std::mem::take(&mut self.in_result);
                    self.construction(&f.body);
                    self.in_result = prior;
                } else {
                    self.invalid = true;
                }
            }
            Expr::If(i) => {
                let Some((_, otherwise)) = &i.else_branch else {
                    self.invalid = true;
                    return;
                };
                self.visit_expr(&i.cond);
                self.block(&i.then_branch);
                self.output(otherwise);
            }
            Expr::Block(b) if b.label.is_none() => self.block(&b.block),
            Expr::Match(m) => {
                self.visit_expr(&m.expr);
                for arm in &m.arms {
                    self.visit_pat(&arm.pat);
                    if let Some((_, guard)) = &arm.guard {
                        self.visit_expr(guard);
                    }
                    self.output(&arm.body);
                }
            }
            Expr::Paren(p) => self.output(&p.expr),
            Expr::Return(r) => self.visit_expr_return(r),
            _ => self.invalid = true,
        }
    }
}

impl<'ast> Visit<'ast> for Uses<'_> {
    fn visit_ident(&mut self, id: &'ast Ident) {
        self.invalid |= name(id) == name(self.ty) || name(id) == name(self.source) || reserved(id);
    }
    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        self.slices.remove(&name(&pat.ident));
        self.invalid |= matches!(name(&pat.ident).as_str(), "Ok" | "Err")
            || self.files.contains(&name(&pat.ident))
            || self.native.shadow(&pat.ident);
        visit::visit_pat_ident(self, pat);
    }
    fn visit_fn_arg(&mut self, arg: &'ast syn::FnArg) {
        if !self.native.host(arg) {
            visit::visit_fn_arg(self, arg);
        }
    }
    fn visit_type_impl_trait(&mut self, _: &'ast syn::TypeImplTrait) {
        self.invalid = true;
    }
    fn visit_block(&mut self, block: &'ast syn::Block) {
        let prior = self.slices.clone();
        let files = self.native.files.clone();
        visit::visit_block(self, block);
        self.slices = prior;
        self.native.files = files;
    }
    fn visit_local(&mut self, local: &'ast syn::Local) {
        let split = self.split_bindings(local);
        for attr in &local.attrs {
            self.visit_attribute(attr);
        }
        // The binding only shadows the receiver after the initializer.
        if let Some(init) = &local.init {
            self.visit_local_init(init);
        }
        self.visit_pat(&local.pat);
        self.slices.extend(split);
        if self.in_result {
            self.native.local(local);
        }
    }
    fn visit_path(&mut self, p: &'ast syn::Path) {
        self.invalid |= local(p, &self.functions)
            || (p.segments.len() > 1
                && p.segments
                    .last()
                    .is_some_and(|s| self.native.method(&s.ident)));
        visit::visit_path(self, p);
    }
    fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
        // Only output() handles a proven receiver. A local variable may
        // share the name, an unrelated method invocation may not.
        self.invalid |= self.native.method(&m.method);
        visit::visit_expr_method_call(self, m);
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // Resolution has already checked the built-in macro and captures.
        // Bind never rewrites inside tokens. Admit only reviewed built-ins
        // with no error paths, result boundaries or rewritten functions.
        let mut pending = vec![mac.tokens.clone()];
        self.invalid |= !mac
            .path
            .segments
            .last()
            .is_some_and(|s| matches!(name(&s.ident).as_str(), "format" | "matches" | "vec"));
        while let Some(stream) = pending.pop() {
            for token in stream {
                match token {
                    proc_macro2::TokenTree::Ident(id) => {
                        self.visit_ident(&id);
                        self.invalid |= self.native.method(&id)
                            || self.functions.contains(&name(&id))
                            || self.files.contains(&name(&id))
                            || name(&id) == "return";
                    }
                    proc_macro2::TokenTree::Punct(p) => self.invalid |= p.as_char() == '?',
                    proc_macro2::TokenTree::Group(g) => pending.push(g.stream()),
                    _ => {}
                }
            }
        }
        if let Ok(Some(args)) = crate::forward::validate::format_arguments(mac) {
            self.invalid |= args.captures.iter().any(|id| {
                self.functions.contains(id)
                    || id.starts_with(PARAM)
                    || *id == name(self.ty)
                    || *id == name(self.source)
            });
        }
    }
    fn visit_item(&mut self, item: &'ast Item) {
        if self.in_result || matches!(item, Item::Fn(_) | Item::Trait(_)) {
            self.invalid = true;
        } else {
            visit::visit_item(self, item);
        }
    }
    fn visit_expr_closure(&mut self, f: &'ast syn::ExprClosure) {
        let prior = std::mem::take(&mut self.in_result);
        visit::visit_expr_closure(self, f);
        self.in_result = prior;
    }
    fn visit_expr_async(&mut self, block: &'ast syn::ExprAsync) {
        // Both return and ? target this future's output, even without await.
        let prior = std::mem::take(&mut self.in_result);
        visit::visit_expr_async(self, block);
        self.in_result = prior;
    }
    fn visit_expr_return(&mut self, r: &'ast syn::ExprReturn) {
        if self.in_result
            && let Some(expr) = &r.expr
        {
            self.output(expr);
        } else {
            visit::visit_expr_return(self, r);
        }
    }
    fn visit_expr_try(&mut self, q: &'ast syn::ExprTry) {
        if self.native.zip_residual(&q.expr).is_some() {
            self.invalid |= !self.in_result;
            visit::visit_expr_try(self, q);
            return;
        }
        if self.in_result && self.result_type().1.io && self.native.io_call(&q.expr) {
            visit::visit_expr_try(self, q);
            return;
        }
        if self.native.zip.is_some()
            && matches!(&*q.expr, Expr::MethodCall(m) if m.method == "crabsden_zip_read_to_end")
        {
            self.invalid = true;
            return;
        }
        // A direct inner call can cross exactly one verified #[from] edge
        // at a residual boundary. A tail return never inserts From.
        if self.inner_call(&q.expr) {
            return;
        }
        // A non-shadowed &mut std::fs::File can only yield io::Error
        // through these reviewed standard Read and Seek operations.
        if self.in_result
            && self.result_type().1.io
            && let Expr::MethodCall(m) = &*q.expr
            && matches!(name(&m.method).as_str(), "seek" | "read_exact")
            && m.args.len() == 1
            && m.turbofish.is_none()
            && matches!(&*m.receiver, Expr::Path(p) if p.qself.is_none() && p.path.get_ident().is_some_and(|id|self.files.contains(&name(id))))
        {
            visit::visit_expr_try(self, q);
        } else if self.in_result {
            self.output(&q.expr);
        } else {
            visit::visit_expr_try(self, q);
        }
    }

    fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
        if self.in_result && self.result_type().1.io && self.native.producer(&m.expr) {
            self.io_match(m);
        } else {
            visit::visit_expr_match(self, m);
        }
    }

    fn visit_expr_for_loop(&mut self, loop_: &'ast syn::ExprForLoop) {
        if !self.directory(loop_) {
            visit::visit_expr_for_loop(self, loop_);
        }
    }
}

// Every admitted path in an affected body is a verified direct call or
// constructor. Explicit type arguments keep ? from inferring another cause.
struct Bind<'a> {
    uses: &'a Uses<'a>,
    arguments: syn::AngleBracketedGenericArguments,
    inner_arguments: syn::AngleBracketedGenericArguments,
}

impl VisitMut for Bind<'_> {
    fn visit_expr_try_mut(&mut self, q: &mut syn::ExprTry) {
        visit_mut::visit_expr_try_mut(self, q);
        if self.uses.native.zip.is_some()
            && let Expr::MethodCall(m) = &mut *q.expr
            && m.method == "crabsden_zip_read_to_end"
        {
            m.method = syn::parse_quote!(read_to_end);
            if let Expr::MethodCall(take) = &*m.receiver {
                let reader = &take.receiver;
                let limit = &take.args[0];
                *m.receiver = syn::parse_quote!(::std::io::Read::take(#reader, #limit));
            }
        }
        if let Some(variant) = self.uses.native.zip_residual(&q.expr) {
            // A generic From<P> would overlap From<io::Error>. Name the
            // exact original #[from] variant at this residual instead.
            let error = self.uses.result_type().0;
            let arguments = &self.arguments;
            let expr = &q.expr;
            *q.expr = syn::parse_quote!(#expr.map_err(crate::#error #arguments ::#variant));
        }
    }

    fn visit_local_mut(&mut self, local: &mut syn::Local) {
        if self.uses.native.file_local(local).is_some() {
            // The declaration itself is the evidence for the forward
            // validator, which does not infer a helper's return type.
            let pat = &local.pat;
            local.pat = syn::Pat::Type(syn::parse_quote!(#pat: ::std::fs::File));
        }
        visit_mut::visit_local_mut(self, local);
    }
    fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
        if self.uses.native.inherent(call) {
            call.turbofish = Some(self.arguments.clone());
        }
        // Rewrite only the explicit target admitted by collection().
        let error = self.uses.result_type().0;
        if self.uses.collects
            && call.method == "collect"
            && let Some(fish) = &mut call.turbofish
            && *fish == syn::parse_quote!(::<Result<Vec<_>, crate::#error>>)
        {
            let args = if self.uses.returns_inner {
                &self.inner_arguments.args
            } else {
                &self.arguments.args
            };
            *fish = syn::parse_quote!(::<Result<Vec<_>, crate::#error<#args>>>);
        }
        visit_mut::visit_expr_method_call_mut(self, call);
    }
    fn visit_path_mut(&mut self, path: &mut syn::Path) {
        if local(path, &self.uses.inner_functions)
            || (path.segments.len() == 3
                && path.segments[0].ident == "crate"
                && path.segments[1].ident == *self.uses.source)
        {
            path.segments[1].arguments =
                PathArguments::AngleBracketed(self.inner_arguments.clone());
        } else if local(path, &self.uses.functions)
            || (path.segments.len() == 3
                && path.segments[0].ident == "crate"
                && path.segments[1].ident == *self.uses.ty)
        {
            path.segments[1].arguments = PathArguments::AngleBracketed(self.arguments.clone());
        } else {
            visit_mut::visit_path_mut(self, path);
        }
    }
}

// A single modeled tuple conversion may wrap the foreign-payload enum.
// Rewrite only generated impls for that exact wrapper. Other occurrences
// (inputs, a second wrapper, manual impls, other result types) fail Uses.
fn wrapper(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
    subject: &Id,
    evidence: &mut ErrorParameter,
) -> Result<Id> {
    let Some(Item::Enum(inner)) = closure.items.get(subject) else {
        return Err(unsupported());
    };
    let Some(Item::Fn(root)) = closure.items.get(selected) else {
        return Err(unsupported());
    };
    if returns_error(root, &inner.ident) {
        return Ok(subject.clone());
    }
    let inner_name = &inner.ident;
    let bare: Type = syn::parse_quote!(crate::#inner_name);
    let generics = inner.generics.clone();
    let params = generics.type_params().map(|p| &p.ident).collect::<Vec<_>>();
    let instantiated: Type = syn::parse_quote!(crate::#inner_name<#(#params),*>);
    let id = closure
        .items
        .iter()
        .find_map(|(id, item)| match item {
            Item::Enum(en) if returns_error(root, &en.ident) => Some(id.clone()),
            _ => None,
        })
        .ok_or_else(unsupported)?;
    let Some(Item::Enum(outer)) = closure.items.get_mut(&id) else {
        return Err(unsupported());
    };
    let Item::Enum(original) = index.item(&id) else {
        return Err(unsupported());
    };
    let mut collision = Collision::default();
    collision.visit_item_enum(original);
    if collision.0
        || !original.generics.params.is_empty()
        || outer.generics.params.len() != evidence.wrapper_payloads.len()
        || outer.generics.where_clause.is_some()
        || params.iter().any(|p| index.bound(&id.0, &name(p)))
        || outer
            .attrs
            .iter()
            .any(|a| !a.path().is_ident("doc") && *a != syn::parse_quote!(#[derive(Debug)]))
    {
        return Err(unsupported());
    }
    let mut found = false;
    for (variant, old) in outer.variants.iter_mut().zip(&original.variants) {
        for field in &mut variant.fields {
            if field.ty == bare {
                if found
                    || !matches!(&old.fields,syn::Fields::Unnamed(fields) if fields.unnamed.len()==1
                    && fields.unnamed[0].attrs.iter().any(|a|a.path().is_ident("from")))
                {
                    return Err(unsupported());
                }
                field.ty = instantiated.clone();
                found = true;
            }
        }
    }
    if !found {
        return Err(unsupported());
    }
    let outer_name = &outer.ident;
    let (_, own, _) = outer.generics.split_for_impl();
    let wrapper: Type = syn::parse_quote!(crate::#outer_name #own);
    let mut combined = generics;
    combined.params.extend(outer.generics.params.clone());
    outer.generics = combined;
    let (_, all, _) = outer.generics.split_for_impl();
    let wrapper_instantiated: Type = syn::parse_quote!(crate::#outer_name #all);
    struct Substitute<'a>(&'a Type, &'a Type);
    impl VisitMut for Substitute<'_> {
        fn visit_type_mut(&mut self, ty: &mut Type) {
            if ty == self.0 {
                *ty = self.1.clone();
            } else {
                visit_mut::visit_type_mut(self, ty);
            }
        }
    }
    let mut modeled = false;
    for item in &mut closure.error_impls {
        if let Item::Impl(i) = item
            && *i.self_ty == wrapper
        {
            modeled = true;
            i.generics = outer.generics.clone();
            *i.self_ty = wrapper_instantiated.clone();
            Substitute(&bare, &instantiated).visit_item_impl_mut(i);
        }
    }
    if !modeled {
        return Err(unsupported());
    }
    evidence.wrapper = Some(format!("{}::{}", label(&id.0), name(outer_name)));
    Ok(id)
}

// Discovery order depends on module paths. Only the selected return type
// can be the outer enum. The field and generated From edge are checked next.
fn parameters(closure: &mut Closure, selected: &Id) -> Result<(Id, ErrorParameter)> {
    let mut pending = std::mem::take(&mut closure.parameters);
    if pending.len() == 1 {
        return pending.pop().ok_or_else(unsupported);
    }
    let Some(Item::Fn(root)) = closure.items.get(selected) else {
        return Err(unsupported());
    };
    let pos = pending.iter().position(|(id, _)| {
        matches!(closure.items.get(id), Some(Item::Enum(e)) if returns_error(root, &e.ident))
    }).ok_or_else(unsupported)?;
    let (_, outer) = pending.remove(pos);
    let (inner, mut evidence) = pending.pop().ok_or_else(unsupported)?;
    let arguments = std::iter::once(&evidence.argument)
        .chain(evidence.additional.iter().map(|p| &p.argument))
        .collect::<BTreeSet<_>>();
    // Independent type variables must not split a single concrete cause.
    // Every outer payload competes with the inner #[from] conversion.
    if outer.omitted_from.len() != outer.additional.len() + 1
        || std::iter::once(&outer.argument)
            .chain(outer.additional.iter().map(|p| &p.argument))
            .any(|arg| arguments.contains(arg))
    {
        return Err(unsupported());
    }
    evidence.wrapper_payloads.push(ErrorPayload {
        variant: outer.variant,
        parameter: outer.parameter,
        argument: outer.argument,
        package_version: outer.package_version,
    });
    evidence.wrapper_payloads.extend(outer.additional);
    Ok((inner, evidence))
}

// The owned-record parser verifies the byte read, parse and immediate
// validator call separately. Every remaining statement uses the same
// explicit-return checks as an ordinary foreign-error function.
pub(in crate::modules::slice) fn bind_record_method(
    index: &Index<'_>,
    subject: &Id,
    error: &Ident,
    parameter: &Ident,
    method: &mut syn::ImplItemFn,
    checked: &BTreeSet<usize>,
) -> Result<()> {
    let mut uses = Uses {
        native: file::Native::default(),
        ty: error,
        source: error,
        outer: constructors(index, subject, subject)?,
        inner: Constructors::default(),
        files: BTreeSet::new(),
        slices: BTreeSet::new(),
        collects: false,
        functions: BTreeSet::new(),
        inner_functions: BTreeSet::new(),
        returns_inner: false,
        in_result: true,
        invalid: false,
    };
    if !uses.outer.io || !result_error(&method.sig, error) {
        return Err(unsupported());
    }
    for (n, stmt) in method.block.stmts.iter().enumerate() {
        if !checked.contains(&n) {
            uses.visit_stmt(stmt);
        }
    }
    if uses.invalid || uses.collects {
        return Err(unsupported());
    }
    Bind {
        uses: &uses,
        arguments: syn::parse_quote!(::<#parameter>),
        inner_arguments: syn::parse_quote!(::<#parameter>),
    }
    .visit_block_mut(&mut method.block);
    method
        .sig
        .generics
        .params
        .push(syn::parse_quote!(#parameter: ::std::error::Error + 'static));
    let ReturnType::Type(_, ty) = &mut method.sig.output else {
        return Err(unsupported());
    };
    let Type::Path(path) = &mut **ty else {
        return Err(unsupported());
    };
    let Some(last) = path.path.segments.last_mut() else {
        return Err(unsupported());
    };
    let PathArguments::AngleBracketed(args) = &mut last.arguments else {
        return Err(unsupported());
    };
    args.args[1] = syn::parse_quote!(crate::#error<#parameter>);
    Ok(())
}

pub(in crate::modules::slice) fn specialize(
    index: &Index<'_>,
    closure: &mut Closure,
    selected: &Id,
) -> Result<ErrorParameter> {
    if closure.json_operations.contains("from_slice_owned") {
        return crate::modules::slice::json::owned::specialize(index, closure, selected);
    }
    let parser = closure.parser.take();
    if let Some(plan) = &parser {
        plan.check(closure, selected)?;
    } else if classifier::candidate(closure, selected) {
        return classifier::specialize(index, closure, selected);
    }
    if closure.parameters.len() > 2 {
        return Err(unsupported());
    }
    let (subject, mut evidence) = parameters(closure, selected)?;
    let subject = &subject;
    let output = wrapper(index, closure, selected, subject, &mut evidence)?;
    let Some(Item::Enum(inner)) = closure.items.get(subject) else {
        return Err(unsupported());
    };
    let source = inner.ident.clone();
    let Some(Item::Enum(en)) = closure.items.get(&output) else {
        return Err(unsupported());
    };
    let error = en.ident.clone();
    let generics = en.generics.clone();
    let params = generics.type_params().map(|p| &p.ident).collect::<Vec<_>>();
    let inner_generics = inner.generics.clone();
    let inner_params = inner_generics
        .type_params()
        .map(|p| &p.ident)
        .collect::<Vec<_>>();
    let mut uses = Uses {
        native: file::Native::new(index, closure, &error, &source, &mut evidence)?,
        ty: &error,
        source: &source,
        outer: constructors(index, &output, subject)?,
        inner: constructors(index, subject, subject)?,
        files: BTreeSet::new(),
        slices: BTreeSet::new(),
        collects: false,
        functions: BTreeSet::new(),
        inner_functions: BTreeSet::new(),
        returns_inner: false,
        in_result: false,
        invalid: false,
    };
    let mut affected = BTreeSet::new();
    for (id, item) in &closure.items {
        if let Item::Fn(f) = item
            && (returns_error(f, &error) || returns_error(f, &source))
        {
            let sig = &f.sig;
            let only_lifetimes = sig.generics.params.iter().all(|p| {
                matches!(p, syn::GenericParam::Lifetime(l) if l.bounds.is_empty() && l.attrs.is_empty())
            });
            if !(only_lifetimes || (parser.is_some() && id == selected))
                || sig.generics.where_clause.is_some()
                || sig.asyncness.is_some()
                || sig.abi.is_some()
                || sig.constness.is_some()
                || sig.variadic.is_some()
                || sig.unsafety.is_some()
                || crate::forward::is_test(f)
                || reserved(&sig.ident)
                || !uses.functions.insert(name(&sig.ident))
            {
                return Err(unsupported());
            }
            let path = format!("{}::{}", label(&id.0), name(&sig.ident));
            if source != error && returns_error(f, &source) {
                uses.inner_functions.insert(name(&sig.ident));
            } else if !evidence.wrapper_payloads.is_empty() {
                evidence.wrapper_functions.push(path.clone());
            }
            evidence.functions.push(path);
            affected.insert(id.clone());
        }
    }
    if !affected.contains(selected) {
        return Err(unsupported());
    }
    // The modeled enums are not ordinary uses. Check their other fields
    // separately so an Arc or another nested reference cannot accidentally
    // retain an unspecialized error type.
    let wrapped: Type = syn::parse_quote!(crate::#source<#(#inner_params),*>);
    for (id, en) in [(subject, inner), (&output, en)] {
        for field in en.variants.iter().flat_map(|v| &v.fields) {
            if en.generics.type_params().any(|p| {
                let param = &p.ident;
                field.ty == syn::parse_quote!(#param)
            }) || id != subject && field.ty == wrapped
            {
                continue;
            }
            uses.visit_type(&field.ty);
        }
    }
    let mut targets = Vec::new();
    for (id, item) in &mut closure.items {
        if id == subject || *id == output {
            continue;
        }
        if uses.native.implementations.contains(id) {
            let Item::Impl(i) = item else {
                return Err(unsupported());
            };
            for member in &mut i.items {
                let syn::ImplItem::Fn(method) = member else {
                    return Err(unsupported());
                };
                targets.push((id, &mut method.sig, &mut method.block));
            }
            continue;
        }
        if !affected.contains(id) {
            if let Item::Fn(f) = item {
                uses.visit_item_fn(f);
            } else {
                uses.visit_item(item);
            }
            continue;
        }
        let Item::Fn(f) = item else {
            return Err(unsupported());
        };
        targets.push((id, &mut f.sig, &mut *f.block));
    }
    for (id, sig, block) in targets {
        uses.native.clear();
        for arg in &sig.inputs {
            if !uses.native.verified_input(arg) {
                uses.visit_fn_arg(arg);
            }
        }
        uses.native.enter(sig);
        for arg in &sig.inputs {
            if let syn::FnArg::Typed(a) = arg
                && let syn::Pat::Ident(p) = &*a.pat
                && p.subpat.is_none()
                && p.by_ref.is_none()
            {
                if *a.ty == syn::parse_quote!(&mut ::std::fs::File) {
                    uses.files.insert(name(&p.ident));
                } else if matches!(&*a.ty, Type::Reference(r) if r.mutability.is_none() && matches!(&*r.elem,Type::Slice(_)))
                {
                    uses.slices.insert(name(&p.ident));
                }
            }
        }
        let ReturnType::Type(_, ty) = &mut sig.output else {
            return Err(unsupported());
        };
        let Type::Path(path) = &mut **ty else {
            return Err(unsupported());
        };
        let PathArguments::AngleBracketed(args) = &mut path
            .path
            .segments
            .last_mut()
            .ok_or_else(unsupported)?
            .arguments
        else {
            return Err(unsupported());
        };
        uses.visit_generic_argument(&args.args[0]);
        uses.returns_inner = uses.inner_functions.contains(&name(&sig.ident));
        uses.in_result = true;
        let terminal = parser.as_ref().filter(|_| id == selected);
        if terminal.is_some() {
            for stmt in &block.stmts {
                uses.visit_stmt(stmt);
            }
        } else {
            uses.block(block);
        }
        uses.in_result = false;
        uses.files.clear();
        uses.slices.clear();
        if uses.invalid {
            return Err(unsupported());
        }
        if uses.returns_inner {
            args.args[1] = syn::parse_quote!(#wrapped);
            sig.generics.params.extend(inner_generics.params.clone());
        } else {
            args.args[1] = syn::parse_quote!(crate::#error<#(#params),*>);
            sig.generics.params.extend(generics.params.clone());
        }
        Bind {
            uses: &uses,
            arguments: syn::parse_quote!(::<#(#params),*>),
            inner_arguments: syn::parse_quote!(::<#(#inner_params),*>),
        }
        .visit_block_mut(block);
        if let Some(plan) = terminal {
            plan.attach(sig, block, &error, &mut evidence)?;
        }
    }
    if uses.invalid {
        return Err(unsupported());
    }
    if uses.collects {
        collection::check_dispatch(index)?;
    }
    Ok(evidence)
}
