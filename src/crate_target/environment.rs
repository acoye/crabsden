//! Unix byte arguments and literal environment lookups. Keep std::env intact
//! for ordinary Rust uses. Only private, directly recognized byte readers
//! acquire the support type. The original process inputs are never consulted
//! by the translator.
use crate::{Diagnostic, Result, forward, package::Package};
use std::collections::BTreeMap;
use std::ops::Range;
use syn::{
    Expr, ExprCall, FnArg, Item, Lit, Pat, Stmt, Type, UseTree, Visibility,
    spanned::Spanned,
    visit::{self, Visit},
};

const ARGUMENTS: &str = r#"
    static INPUT: ::std::sync::OnceLock<Vec<::std::ffi::OsString>> = ::std::sync::OnceLock::new();

    pub(super) struct Args(
        ::std::slice::Iter<'static, ::std::ffi::OsString>,
        ::std::marker::PhantomData<::std::env::Args>,
    );

    pub(super) fn args() -> Args {
        Args(INPUT.get_or_init(|| ::std::env::args_os().collect()).iter(), ::std::marker::PhantomData)
    }

    impl Args {
        pub(super) fn next_bytes(&mut self) -> Option<&'static [u8]> {
            self.0.next().map(|s| s.as_bytes())
        }
    }

    fn text(s: &::std::ffi::OsString) -> String {
        match s.to_str() {
            Some(s) => s.to_owned(),
            None => ::std::process::abort(),
        }
    }

    impl Iterator for Args {
        type Item = String;
        fn next(&mut self) -> Option<String> { self.0.next().map(text) }
        fn size_hint(&self) -> (usize, Option<usize>) { self.0.size_hint() }
    }

    impl DoubleEndedIterator for Args {
        fn next_back(&mut self) -> Option<String> { self.0.next_back().map(text) }
    }

    impl ExactSizeIterator for Args {}
"#;

const TRY_ARGS: &str = r#"
    pub(super) fn try_args() -> Result<::std::vec::IntoIter<String>, ::std::string::FromUtf8Error> {
        let mut words = Vec::new();
        for argument in ::std::env::args_os() {
            words.push(String::from_utf8(argument.into_vec())?);
        }
        Ok(words.into_iter())
    }
"#;

// A name containing '=' matches a prefix of the raw entry. For example,
// querying A=B finds c in A=B=c. Search in order even for repeated keys.
const LOOKUP: &str = r#"
    fn lookup(name: &[u8]) -> Option<Vec<u8>> {
        if name.is_empty() || name.contains(&0) { return None; }
        if !name.contains(&b'=') {
            return ::std::env::var_os(::std::ffi::OsStr::from_bytes(name)).map(|v| v.into_vec());
        }
        for (key, value) in ::std::env::vars_os() {
            let Some(suffix) = name.strip_prefix(key.as_bytes()) else { continue };
            if suffix.is_empty() { return Some(value.as_bytes().to_vec()); }
            if let Some(prefix) = suffix.strip_prefix(b"=")
                && let Some(rest) = value.as_bytes().strip_prefix(prefix)
                && let Some(bytes) = rest.strip_prefix(b"=")
            {
                return Some(bytes.to_vec());
            }
        }
        None
    }
"#;

// Keep each cache tied to its original literal even when this generated
// module can be named by another file. No caller supplies a key at runtime.
fn accessor(index: usize, key: &[u8]) -> String {
    let bytes = syn::LitByteStr::new(key, proc_macro2::Span::call_site());
    let literal = quote::quote!(#bytes);
    format!(
        "
    static VALUE_{index}: ::std::sync::OnceLock<Option<Vec<u8>>> = ::std::sync::OnceLock::new();
    pub(super) fn value_{index}() -> Option<&'static [u8]> {{
        VALUE_{index}.get_or_init(|| lookup({literal})).as_deref()
    }}
"
    )
}

type Edit = (Range<usize>, &'static str);

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::new("environment", message)
}

fn glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => glob(&p.tree),
        UseTree::Group(g) => g.items.iter().any(glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

#[derive(Default)]
struct Imports {
    env: bool,
    args: bool,
    local_items: bool,
}

impl Imports {
    fn inspect(file: &syn::File) -> Option<Self> {
        let mut imports = Self::default();
        for item in &file.items {
            if forward::defined_names(item)
                .iter()
                .any(|id| id == "std" || id == "__rr_environment")
            {
                return None;
            }
            match item {
                Item::Fn(_) | Item::Const(_) | Item::Struct(_) | Item::Enum(_) | Item::Impl(_) => {}
                Item::Mod(m) if m.content.is_none() => imports.local_items = true,
                Item::Use(u) if !glob(&u.tree) => {
                    let UseTree::Path(root) = &u.tree else {
                        return None;
                    };
                    if matches!(
                        forward::name(&root.ident).as_str(),
                        "self" | "super" | "crate"
                    ) {
                        imports.local_items = true;
                        continue;
                    }
                    if root.ident == "std"
                        && u.attrs.is_empty()
                        && matches!(u.vis, Visibility::Inherited)
                    {
                        match &*root.tree {
                            UseTree::Name(id) if id.ident == "env" => imports.env = true,
                            UseTree::Path(env) if env.ident == "env" => {
                                let mut member = |t: &UseTree| match t {
                                    UseTree::Name(id) if id.ident == "self" => imports.env = true,
                                    UseTree::Name(id) if id.ident == "Args" => imports.args = true,
                                    _ => {}
                                };
                                match &*env.tree {
                                    UseTree::Group(g) => g.items.iter().for_each(member),
                                    leaf => member(leaf),
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => return None,
            }
        }
        Some(imports)
    }

    fn member(&self, path: &syn::Path, member: &str) -> bool {
        let parts = &path.segments;
        if parts.iter().any(|s| !s.arguments.is_none()) {
            return false;
        }
        match parts.len() {
            1 => member == "Args" && self.args && path.is_ident(member),
            2 => {
                self.env
                    && path.leading_colon.is_none()
                    && parts[0].ident == "env"
                    && parts[1].ident == member
            }
            3 => parts[0].ident == "std" && parts[1].ident == "env" && parts[2].ident == member,
            _ => false,
        }
    }

    fn call<'a>(&self, call: &'a ExprCall, name: &str) -> Option<&'a syn::Path> {
        let Expr::Path(p) = &*call.func else {
            return None;
        };
        (p.qself.is_none() && p.attrs.is_empty() && self.member(&p.path, name)).then_some(&p.path)
    }
}

fn literal(expr: &Expr) -> Option<Vec<u8>> {
    match expr {
        Expr::Lit(e) if e.attrs.is_empty() => match &e.lit {
            Lit::ByteStr(bytes) if bytes.suffix().is_empty() => Some(bytes.value()),
            _ => None,
        },
        Expr::MethodCall(m)
            if m.method == "as_bytes"
                && m.args.is_empty()
                && m.turbofish.is_none()
                && m.attrs.is_empty() =>
        {
            let Expr::Lit(e) = &*m.receiver else {
                return None;
            };
            let Lit::Str(s) = &e.lit else { return None };
            (e.attrs.is_empty() && s.suffix().is_empty()).then(|| s.value().into_bytes())
        }
        _ => None,
    }
}

#[derive(Default)]
struct Providers {
    opaque: bool,
    custom: bool,
}

impl Visit<'_> for Providers {
    fn visit_item_macro(&mut self, _: &syn::ItemMacro) {
        self.opaque = true;
    }

    fn visit_attribute(&mut self, a: &syn::Attribute) {
        self.opaque |= [
            "macro_use",
            "macro_export",
            "cfg_attr",
            "no_std",
            "no_implicit_prelude",
        ]
        .iter()
        .any(|name| a.path().is_ident(name));
    }

    fn visit_trait_item(&mut self, item: &syn::TraitItem) {
        self.custom |= match item {
            syn::TraitItem::Fn(f) => forward::name(&f.sig.ident) == "next_bytes",
            syn::TraitItem::Macro(_) | syn::TraitItem::Verbatim(_) => true,
            _ => false,
        };
        visit::visit_trait_item(self, item);
    }
}

// Dependencies may introduce a trait through an otherwise ordinary import.
// Check their final staged Rust, including transitively re-exported traits.
pub(super) fn guard(package: &Package) -> Result<()> {
    let Some(target) = package.report().crate_target.as_ref() else {
        return Ok(());
    };
    let files = std::iter::once(target)
        .chain(target.dependencies.values().map(Box::as_ref))
        .flat_map(|t| t.files.values());
    let mut args = false;
    for file in files
        .clone()
        .filter(|f| f.environment_adaptations.is_some())
    {
        let source = package.file(&file.output).ok_or_else(super::drift)?;
        args |= forward::parse(source)?.items.iter().any(|item| matches!(item,
            Item::Mod(m) if m.ident == "__rr_environment" && m.content.as_ref().is_some_and(|(_, items)|
                items.iter().any(|i| matches!(i, Item::Struct(s) if s.ident == "Args"))
            )
        ));
    }
    if args {
        for file in files {
            let source = package.file(&file.output).ok_or_else(super::drift)?;
            let mut providers = Providers::default();
            providers.visit_file(&forward::parse(source)?);
            if providers.opaque || providers.custom {
                return Err(invalid(
                    "cannot rule out an existing next_bytes method in the dependency graph",
                ));
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Plan {
    arguments: Vec<Edit>,
    fallible: Vec<Edit>,
    variables: Vec<(Range<usize>, Vec<u8>)>,
}

struct Readers<'a> {
    imports: &'a Imports,
    bindings: BTreeMap<String, usize>,
    consumers: BTreeMap<String, usize>,
    opaque: bool,
    plan: Plan,
}

impl Visit<'_> for Readers<'_> {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        self.opaque |= matches!(stmt, Stmt::Item(_) | Stmt::Macro(_));
        visit::visit_stmt(self, stmt);
    }

    fn visit_pat(&mut self, pat: &Pat) {
        self.opaque |= matches!(pat, Pat::Macro(_));
        visit::visit_pat(self, pat);
    }

    fn visit_pat_ident(&mut self, pat: &syn::PatIdent) {
        *self.bindings.entry(forward::name(&pat.ident)).or_default() += 1;
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr_method_call(&mut self, m: &syn::ExprMethodCall) {
        if m.method == "next_bytes" && m.args.is_empty() && m.turbofish.is_none() {
            if let Expr::Path(p) = &*m.receiver
                && p.qself.is_none()
                && let Some(id) = p.path.get_ident()
            {
                self.consumers
                    .entry(forward::name(id))
                    .or_insert(id.span().byte_range().start);
            } else if let Expr::Call(c) = &*m.receiver
                && c.args.is_empty()
                && let Some(p) = self.imports.call(c, "args")
            {
                self.plan
                    .arguments
                    .push((p.span().byte_range(), "self::__rr_environment::args"));
            }
        }
        visit::visit_expr_method_call(self, m);
    }

    fn visit_expr_call(&mut self, c: &ExprCall) {
        if c.args.is_empty()
            && let Some(p) = self.imports.call(c, "try_args")
        {
            self.plan
                .fallible
                .push((p.span().byte_range(), "self::__rr_environment::try_args"));
        } else if c.args.len() == 1
            && let Some(p) = self.imports.call(c, "var_bytes")
            && let Some(key) = literal(&c.args[0])
        {
            let range = p.span().byte_range().start..c.paren_token.span.close().byte_range().end;
            self.plan.variables.push((range, key));
        }
        visit::visit_expr_call(self, c);
    }
}

impl Readers<'_> {
    fn consumer(&self, pat: &Pat, start: usize) -> bool {
        let Pat::Ident(id) = pat else { return false };
        let name = forward::name(&id.ident);
        id.by_ref.is_none()
            && id.subpat.is_none()
            && self.bindings.get(&name) == Some(&1)
            && self
                .consumers
                .get(&name)
                .is_some_and(|&use_at| use_at >= start)
    }

    fn plan(imports: &Imports, f: &syn::ItemFn) -> Plan {
        if !f.sig.generics.params.is_empty() {
            return Plan::default();
        }
        let mut this = Readers {
            imports,
            bindings: BTreeMap::new(),
            consumers: BTreeMap::new(),
            opaque: false,
            plan: Plan::default(),
        };
        this.visit_item_fn(f);
        if this.opaque {
            return Plan::default();
        }
        if matches!(f.vis, Visibility::Inherited) {
            for arg in &f.sig.inputs {
                if let FnArg::Typed(a) = arg
                    && this.consumer(&a.pat, 0)
                {
                    let ty = match &*a.ty {
                        Type::Reference(r) if r.mutability.is_some() => &*r.elem,
                        ty => ty,
                    };
                    if let Type::Path(p) = ty
                        && p.qself.is_none()
                        && imports.member(&p.path, "Args")
                    {
                        this.plan
                            .arguments
                            .push((p.path.span().byte_range(), "self::__rr_environment::Args"));
                    }
                }
            }
        }
        for stmt in &f.block.stmts {
            let Stmt::Local(l) = stmt else { continue };
            let (pat, annotation) = match &l.pat {
                Pat::Type(t) => {
                    let Type::Path(p) = &*t.ty else { continue };
                    if p.qself.is_some() || !imports.member(&p.path, "Args") {
                        continue;
                    }
                    (&*t.pat, Some(p.path.span().byte_range()))
                }
                other => (other, None),
            };
            if l.attrs.is_empty()
                && this.consumer(pat, l.semi_token.span.byte_range().end)
                && let Some(init) = &l.init
                && let Expr::Call(c) = &*init.expr
                && c.args.is_empty()
                && let Some(path) = imports.call(c, "args")
            {
                if let Some(range) = annotation {
                    this.plan
                        .arguments
                        .push((range, "self::__rr_environment::Args"));
                }
                this.plan
                    .arguments
                    .push((path.span().byte_range(), "self::__rr_environment::args"));
            }
        }
        this.plan
    }
}

pub(super) fn adapt(rust: &mut String) -> Result<usize> {
    if !rust.contains("next_bytes") && !rust.contains("var_bytes") && !rust.contains("try_args") {
        return Ok(0);
    }
    let file = forward::parse(rust)?;
    let Some(imports) = Imports::inspect(&file) else {
        return Ok(0);
    };
    let mut providers = Providers::default();
    providers.visit_file(&file);
    if providers.opaque {
        return Ok(0);
    }
    let mut plan = Plan::default();
    for item in &file.items {
        if let Item::Fn(f) = item {
            let local = Readers::plan(&imports, f);
            plan.variables.extend(local.variables);
            plan.fallible.extend(local.fallible);
            // A local import could supply an extension method on Args.
            // Fully resolved std::env functions need no method lookup.
            if !providers.custom && !imports.local_items {
                plan.arguments.extend(local.arguments);
            }
        }
    }
    let args = !plan.arguments.is_empty();
    let vars = !plan.variables.is_empty();
    let fallible = !plan.fallible.is_empty();
    if !args && !vars && !fallible {
        return Ok(0);
    }
    if plan.arguments.len() + plan.variables.len() + plan.fallible.len() > 1024 {
        return Err(invalid(
            "too many byte input adaptations in one source file",
        ));
    }
    let mut edits: Vec<_> = plan
        .arguments
        .into_iter()
        .chain(plan.fallible)
        .map(|(range, text)| (range, text.to_owned()))
        .collect();
    let mut functions = String::new();
    for (index, (range, key)) in plan.variables.into_iter().enumerate() {
        functions.push_str(&accessor(index, &key));
        edits.push((range, format!("self::__rr_environment::value_{index}()")));
    }
    edits.sort_unstable_by_key(|e| e.0.start);
    let mut updated = String::new();
    let mut offset = 0;
    for (range, replacement) in &edits {
        updated.push_str(
            rust.get(offset..range.start)
                .ok_or_else(|| invalid("overlapping byte input adaptations"))?,
        );
        updated.push_str(replacement);
        offset = range.end;
    }
    updated.push_str(&rust[offset..]);
    updated.push_str("\nmod __rr_environment {\n");
    if args || vars {
        updated.push_str("    use ::std::os::unix::ffi::OsStrExt;\n");
    }
    if fallible || vars {
        updated.push_str("    use ::std::os::unix::ffi::OsStringExt;\n");
    }
    if fallible {
        updated.push_str(TRY_ARGS);
    }
    if args {
        updated.push_str(ARGUMENTS);
    }
    if vars {
        updated.push_str(LOOKUP);
        updated.push_str(&functions);
    }
    updated.push_str("}\n");
    *rust = updated;
    Ok(edits.len())
}
