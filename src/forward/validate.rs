use std::collections::{BTreeMap, BTreeSet};

pub(crate) use super::format::format_arguments;
use proc_macro2::Span;
use syn::{
    Arm, Attribute, BinOp, Block, Expr, FnArg, GenericParam, Generics, ImplItem, Item, Lit, Macro,
    Meta, Pat, Path, Stmt, TraitItem, Type, UseTree, Visibility,
    parse::ParseStream,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

use crate::{Diagnostic, Result};

mod channel;
pub(super) mod data;
mod host;
mod inherent;
mod sync;
mod unix;
use super::{Program, SourceScope, error_at, impl_subject, imports, name, test_cfg, test_glob};
use data::{DataType, Receiver};
pub(crate) use unix::unix_member;

// Check the supported spellings separately from the macro namespace. The
// module resolver must check both before dropping any original imports.
pub(crate) fn standard_derives(attr: &Attribute) -> Option<Vec<String>> {
    let names = attr
        .parse_args_with(Punctuated::<syn::Ident, syn::Token![,]>::parse_terminated)
        .ok()?;
    names
        .iter()
        .map(name)
        .map(|id| match id.as_str() {
            "Clone" | "Copy" | "Debug" | "Default" | "Eq" | "Hash" | "Ord" | "PartialEq"
            | "PartialOrd" => Some(id),
            _ => None,
        })
        .collect()
}

// This exact outer tool attribute is inert in the Rust dialect. Other
// qualified attributes can require expansion or observe the build.
pub(crate) fn formatter_skip(attr: &Attribute) -> bool {
    matches!(attr.style, syn::AttrStyle::Outer)
        && matches!(&attr.meta, Meta::Path(path) if path.leading_colon.is_none()
            && path.segments.len() == 2
            && path.segments[0].ident == "rustfmt"
            && path.segments[1].ident == "skip"
            && path.segments.iter().all(|s| s.arguments.is_none()))
}

#[derive(Default)]
pub(super) struct Checked {
    pub needs_std: bool,
    pub address: bool,
    pub timestamp: bool,
    pub dependencies: BTreeSet<usize>,
    pub calls: BTreeSet<usize>,
    pub obligations: BTreeSet<String>,
    pub methods: BTreeMap<String, Span>,
    pub members: BTreeSet<String>,
}

#[derive(Default)]
struct Scope {
    values: BTreeSet<String>,
    strings: BTreeSet<String>,
    receivers: BTreeMap<String, Receiver>,
    optional_records: BTreeMap<String, usize>,
    types: BTreeSet<String>,
    items: BlockItems,
    item_boundary: bool,
    imports: BTreeSet<String>,
    extensions: BTreeSet<&'static str>,
    aliases: BTreeMap<String, Vec<String>>,
}

// Only infer &str from an unshadowed parameter, a literal or an operation
// whose result is another string slice. Other receivers still require the
// usual import and ambiguity checks.
pub(crate) fn string_parameter(argument: &syn::PatType) -> Option<String> {
    let Pat::Ident(binding) = argument.pat.as_ref() else {
        return None;
    };
    let Type::Reference(reference) = argument.ty.as_ref() else {
        return None;
    };
    matches!(reference.elem.as_ref(), Type::Path(path) if path.qself.is_none() && path.path.is_ident("str"))
        .then(|| name(&binding.ident))
}

pub(crate) fn string_source(expr: &Expr, known: impl Fn(&str) -> bool + Copy) -> bool {
    match expr {
        Expr::Lit(x) => matches!(x.lit, Lit::Str(_)),
        Expr::Path(p) if p.qself.is_none() => p.path.get_ident().is_some_and(|id| known(&name(id))),
        Expr::Paren(p) => string_source(&p.expr, known),
        Expr::MethodCall(m)
            if matches!(name(&m.method).as_str(), "trim" | "trim_start" | "trim_end") =>
        {
            string_source(&m.receiver, known)
        }
        Expr::Try(t) => matches!(t.expr.as_ref(), Expr::MethodCall(m)
            if matches!(name(&m.method).as_str(), "strip_prefix" | "strip_suffix")
                && string_source(&m.receiver, known)),
        _ => false,
    }
}

pub(crate) fn string_adapter(method: &str) -> bool {
    matches!(method, "bytes" | "lines" | "split")
}

// Evaluate the initializer in the old scope. In particular, a split may
// rebind its own receiver. Both passes must agree before omitting a trait
// import or ignoring a same-named method in another module.
pub(crate) fn string_bindings(local: &syn::Local, known: impl Fn(&Expr) -> bool) -> Vec<String> {
    let Some(init) = &local.init else {
        return vec![];
    };
    match &local.pat {
        Pat::Ident(binding) if known(&init.expr) => vec![name(&binding.ident)],
        Pat::Tuple(pair) if pair.elems.len() == 2 => {
            let split = match init.expr.as_ref() {
                Expr::Try(t) => &t.expr,
                Expr::MethodCall(m)
                    if m.method == "unwrap_or"
                        && m.turbofish.is_none()
                        && m.args.len() == 1
                        && matches!(&m.args[0], Expr::Tuple(fallback)
                        if fallback.elems.len() == 2 && fallback.elems.iter().all(&known)) =>
                {
                    &m.receiver
                }
                _ => return vec![],
            };
            if !matches!(split.as_ref(), Expr::MethodCall(m)
                if matches!(name(&m.method).as_str(), "split_once" | "rsplit_once")
                && m.turbofish.is_none() && m.args.len() == 1 && known(&m.receiver))
            {
                return vec![];
            }
            pair.elems
                .iter()
                .filter_map(|pat| match pat {
                    Pat::Ident(id) if id.by_ref.is_none() && id.subpat.is_none() => {
                        Some(name(&id.ident))
                    }
                    _ => None,
                })
                .collect()
        }
        _ => vec![],
    }
}

// Unlike parameters and let bindings, these are visible throughout a block
// and to sibling items. Share the index with the module rewriter so a name
// resolved here as local cannot become a qualified outer path on retry.
#[derive(Default)]
pub(crate) struct BlockItems {
    pub types: BTreeSet<String>,
    pub constants: BTreeSet<String>,
    functions: BTreeSet<String>,
    trait_methods: BTreeSet<String>,
    unix_traits: BTreeSet<unix::Extension>,
}

impl BlockItems {
    pub fn index(block: &Block) -> Self {
        let mut items = Self::default();
        for stmt in &block.stmts {
            let Stmt::Item(item) = stmt else { continue };
            match item {
                Item::Const(c) => {
                    items.constants.insert(name(&c.ident));
                }
                Item::Static(s) => {
                    items.constants.insert(name(&s.ident));
                }
                Item::Fn(f) => {
                    items.functions.insert(name(&f.sig.ident));
                }
                Item::Use(u) => super::import_paths(&u.tree, Vec::new(), &mut |path, _| {
                    if let Some(ext) = unix::Extension::import(path) {
                        items.unix_traits.insert(ext);
                    }
                }),
                Item::Struct(s) => {
                    let id = name(&s.ident);
                    items.types.insert(id.clone());
                    match s.fields {
                        syn::Fields::Unit => {
                            items.constants.insert(id);
                        }
                        syn::Fields::Unnamed(_) => {
                            items.functions.insert(id);
                        }
                        _ => {}
                    }
                }
                Item::Type(_) | Item::Enum(_) | Item::Trait(_) => {
                    items.types.extend(super::defined_names(item));
                    if let Item::Trait(t) = item {
                        for member in &t.items {
                            if let TraitItem::Fn(f) = member {
                                items.trait_methods.insert(name(&f.sig.ident));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        items
    }

    pub fn has_value(&self, id: &str) -> bool {
        self.constants.contains(id) || self.functions.contains(id)
    }

    pub fn unix_extension(&self, member: &str) -> bool {
        self.unix_traits
            .iter()
            .any(|ext| ext.members().contains(&member))
    }
}

#[derive(Clone, Copy)]
enum Namespace {
    Type,
    Value,
}

// An empty body and a fixed signature exclude dereference, pointer
// arithmetic, ownership transfer, user-defined argument patterns and ABI
// changes. Callers must still check the safety qualifier independently.
pub(crate) fn inert_byte_span(f: &syn::ItemFn) -> bool {
    let mut args = f.sig.inputs.iter();
    let (Some(FnArg::Typed(first)), Some(FnArg::Typed(second))) = (args.next(), args.next()) else {
        return false;
    };
    let (Pat::Ident(p), Pat::Ident(n)) = (&*first.pat, &*second.pat) else {
        return false;
    };
    let (ptr, len, id, qualifier) = (&p.ident, &n.ident, &f.sig.ident, &f.sig.unsafety);
    f.block.stmts.is_empty()
        && matches!(*first.ty, Type::Ptr(_))
        && syn::parse2::<syn::Signature>(
            quote::quote!(#qualifier fn #id(#ptr: *mut u8, #len: usize)),
        )
        .is_ok_and(|expected| f.sig == expected)
}

pub(super) struct Validator<'a, 'src> {
    program: &'a Program<'src>,
    total: bool,
    scopes: Vec<Scope>,
    checked: Checked,
    diagnostic: Option<Diagnostic>,
    test_condition: Option<usize>,
    inert_span: bool,
    stream_methods: BTreeSet<&'static str>,
    cursor: bool,
    ambiguous_adapters: BTreeMap<String, Span>,
    string_adapters: BTreeMap<String, Span>,
    pub promote: bool,
}

impl<'a, 'src> Validator<'a, 'src> {
    pub fn new(program: &'a Program<'src>, total: bool) -> Self {
        Self {
            program,
            total,
            scopes: vec![Scope::default()],
            checked: Checked::default(),
            diagnostic: None,
            test_condition: None,
            inert_span: false,
            stream_methods: BTreeSet::new(),
            cursor: false,
            ambiguous_adapters: BTreeMap::new(),
            string_adapters: BTreeMap::new(),
            promote: false,
        }
    }

    pub fn finish(mut self) -> Result<Checked> {
        if let Some(error) = self.diagnostic {
            return Err(error);
        }
        // An inherent string call never needs a stream import. If another
        // binding keeps that same grouped import, preserve the conservative
        // ambiguity check on the whole group.
        for (method, span) in self.string_adapters {
            if self
                .program
                .extensions
                .get(method.as_str())
                .is_some_and(|imports| {
                    imports
                        .iter()
                        .any(|id| self.checked.dependencies.contains(id))
                })
            {
                self.ambiguous_adapters.insert(method, span);
            }
        }
        // A string or iterator adapter alone is not evidence that the I/O
        // trait is used. Require an explicit stream type or trait reference.
        for (method, span) in self.ambiguous_adapters {
            if !self.stream_methods.contains(method.as_str()) && !self.cursor {
                return Err(error_at(
                    "ambiguous-method",
                    "use an explicit stream type or a qualified I/O trait call for this adapter",
                    self.program.source,
                    span,
                ));
            }
        }
        // A qualified trait bound can supply a method without a separate
        // import. Preserve the member for local impl and import selection.
        for method in self.stream_methods {
            if self.checked.methods.remove(method).is_some() {
                self.checked.members.insert(method.to_owned());
            }
        }
        Ok(self.checked)
    }

    pub fn item(&mut self, item: &Item) {
        if self.program.scope == SourceScope::Crate || self.program.test_root.is_some() {
            self.check_test_attributes(item);
        }
        self.visit_item(item);
    }

    fn check_test_attributes(&mut self, item: &Item) {
        // Only outer attributes on module-level items are in the common
        // Rust/Rattle subset. Neither configuration skips any validation.
        let attrs = match item {
            Item::ExternCrate(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::Const(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            _ => return,
        };
        let mut context = self.program.test_context;
        for attr in attrs {
            if let Some(condition) = test_cfg(attr) {
                if self.test_condition.is_some() || context == Some(!condition) {
                    self.reject(
                        "conditional-compilation",
                        "duplicate or contradictory test conditions are unsupported",
                        attr.span(),
                    );
                }
                self.test_condition = Some(attr.span().byte_range().start);
                context = Some(condition);
            }
        }
        if let Item::Fn(f) = item {
            let mut tests = attrs.iter().filter(|a| a.path().is_ident("test"));
            if let Some(attr) = tests.next() {
                let sig = &f.sig;
                if context == Some(false)
                    || tests.next().is_some()
                    || !matches!(attr.style, syn::AttrStyle::Outer)
                    || !matches!(attr.meta, Meta::Path(_))
                    || !sig.inputs.is_empty()
                    || !sig.generics.params.is_empty()
                    || sig.asyncness.is_some()
                    || sig.constness.is_some()
                {
                    self.reject(
                        "test-function",
                        "expected one bare #[test] on a synchronous, non-generic test function with no arguments",
                        attr.span(),
                    );
                }
                if self.total
                    && let syn::ReturnType::Type(_, ty) = &sig.output
                    && !matches!(&**ty, Type::Tuple(tuple) if tuple.elems.is_empty())
                {
                    self.reject(
                        "test-result",
                        "total tests must return unit because a Result test needs unconfined execution",
                        ty.span(),
                    );
                }
            }
        }
    }

    fn inherited(&self, name: &str) -> bool {
        self.program
            .test_imports
            .as_ref()
            .is_some_and(|imports| imports.contains(name))
    }

    pub fn attribute(&mut self, attr: &Attribute) {
        self.visit_attribute(attr);
    }

    fn reject(&mut self, code: &'static str, message: &'static str, span: Span) {
        if self.diagnostic.is_none() {
            self.diagnostic = Some(error_at(code, message, self.program.source, span));
        }
    }

    fn obligation(&mut self, kind: &str, span: Span, message: &str) {
        if self.total {
            self.checked
                .obligations
                .insert(format!("{kind} at line {}: {message}", span.start().line,));
        }
    }

    fn scoped(&mut self, perform: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope::default());
        perform(self);
        self.scopes.pop();
    }

    fn scope(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("base lexical scope")
    }

    fn generic_scope(&mut self, generics: &Generics) {
        for param in &generics.params {
            match param {
                GenericParam::Type(param) => {
                    self.scope().types.insert(name(&param.ident));
                }
                GenericParam::Const(param) => {
                    // A plain identifier in a generic argument is initially
                    // parsed by syn as a type before Rust resolves it.
                    let name = name(&param.ident);
                    self.scope().types.insert(name.clone());
                    self.scope().values.insert(name);
                }
                GenericParam::Lifetime(_) => {}
            }
        }
    }

    fn local(&mut self, name: &str, namespace: Namespace, span: Span) -> bool {
        let mut captures = true;
        for scope in self.scopes.iter().rev() {
            if scope.imports.contains(name)
                || (matches!(namespace, Namespace::Type) && scope.items.types.contains(name))
                || (matches!(namespace, Namespace::Value) && scope.items.has_value(name))
            {
                return true;
            }
            // Block items may refer to enclosing items and imports, but
            // cannot capture parameters, let bindings or generic arguments.
            if match namespace {
                Namespace::Type => scope.types.contains(name),
                Namespace::Value => scope.values.contains(name),
            } {
                if !captures {
                    self.reject(
                        "block-capture",
                        "a block item cannot use an enclosing local binding or generic parameter",
                        span,
                    );
                }
                return true;
            }
            captures &= !scope.item_boundary;
        }
        false
    }

    fn string_source(&self, expr: &Expr) -> bool {
        string_source(expr, |id| {
            self.scopes
                .iter()
                .rev()
                .find(|s| s.values.contains(id) || s.items.has_value(id) || s.imports.contains(id))
                .is_some_and(|s| s.strings.contains(id))
        })
    }

    fn bind(&mut self, pat: &Pat) {
        let mut bindings = Bindings::default();
        bindings.visit_pat(pat);
        for binding in bindings.0 {
            if !self.pattern_constant(&binding) {
                self.scope().strings.remove(&binding);
                self.scope().receivers.remove(&binding);
                self.scope().optional_records.remove(&binding);
                self.scope().values.insert(binding);
            }
        }
    }

    fn pattern_constant(&self, name: &str) -> bool {
        self.scopes
            .iter()
            .any(|scope| scope.items.constants.contains(name))
            || matches!(name, "None")
            || self
                .program
                .bindings
                .get(name)
                .into_iter()
                .flatten()
                .any(|&index| match &self.program.file.items[index] {
                    Item::Const(_) => true,
                    Item::Struct(item) => matches!(item.fields, syn::Fields::Unit),
                    Item::Use(_) => name.chars().next().is_some_and(char::is_uppercase),
                    _ => false,
                })
    }

    fn binding(&mut self, root: &str, span: Span) -> Option<usize> {
        let indices = self.program.bindings.get(root)?;
        match indices.as_slice() {
            [index] => {
                self.checked.dependencies.insert(*index);
                Some(*index)
            }
            _ if self.program.scope == SourceScope::Crate => None,
            _ => {
                self.reject(
                    "ambiguous-dependency",
                    "multiple declarations can define a referenced name",
                    span,
                );
                None
            }
        }
    }

    fn resolve_path(&mut self, path: &Path, namespace: Namespace) -> Option<usize> {
        let segments: Vec<_> = path
            .segments
            .iter()
            .map(|segment| name(&segment.ident))
            .collect();
        self.resolve_segments(
            &segments,
            path.leading_colon.is_some(),
            namespace,
            path.span(),
        )
    }

    fn resolve_segments(
        &mut self,
        segments: &[String],
        absolute: bool,
        namespace: Namespace,
        span: Span,
    ) -> Option<usize> {
        let first = segments.first().map(String::as_str)?;
        if self.program.scope == SourceScope::Crate {
            self.review_crate_effects(segments, span);
            // Record unambiguous calls for termination hints. A bare crate::
            // may denote another file's root, so don't assume it's this module.
            if !absolute {
                match segments {
                    [id] if !self.local(id, namespace, span) => return self.binding(id, span),
                    [root, id] if root == "self" => return self.binding(id, span),
                    _ => {}
                }
            }
            return None;
        }
        if !absolute {
            if first == "super" || (first == "crate" && self.program.scope == SourceScope::Nested) {
                self.reject(
                    "parent-scope",
                    "a parent module is outside this standalone source file",
                    span,
                );
                return None;
            }
            if first == "crate" || (first == "self" && segments.len() > 1) {
                if let Some(second) = segments.get(1)
                    && self.program.bindings.contains_key(second)
                {
                    return self.path_binding(&segments[1..], span);
                }
                self.reject(
                    "unresolved-path",
                    "a crate or module path has no declaration in this source file",
                    span,
                );
                return None;
            }
            if (segments.len() == 1 && self.local(first, namespace, span))
                || (segments.len() > 1 && self.local(first, Namespace::Type, span))
            {
                self.review_alias(segments, self.scopes.len(), span);
                return None;
            }
            if self.program.bindings.contains_key(first) {
                return self.path_binding(segments, span);
            }
            if prelude(first) {
                self.checked.needs_std |=
                    matches!(first, "Box" | "Vec" | "String" | "ToString" | "ToOwned");
                return None;
            }
        }
        if standard_path(segments) {
            self.review_standard(segments, span, false);
            return None;
        }
        self.reject(
            "unresolved-path",
            "a path is outside the represented local scope or supported standard library",
            span,
        );
        None
    }

    fn path_binding(&mut self, path: &[String], span: Span) -> Option<usize> {
        let binding = self.binding(&path[0], span)?;
        if self.program.thread_locals.contains_key(&binding) {
            self.reject(
                "thread-local-access",
                "a selected thread-local key requires a direct supported method call",
                span,
            );
        }
        self.review_alias(path, 0, span);
        Some(binding)
    }

    // The graph resolves every retained key access to crate::KEY. Do not
    // add LocalKey's methods to the generic standard-method allowlist.
    fn thread_local_method(&mut self, expr: &syn::ExprMethodCall, method: &str) -> bool {
        let Expr::Path(receiver) = &*expr.receiver else {
            return false;
        };
        let path = &receiver.path;
        if self.program.thread_locals.is_empty()
            || receiver.qself.is_some()
            || path.leading_colon.is_some()
            || path.segments.len() != 2
            || path.segments[0].ident != "crate"
            || path.segments.iter().any(|s| !s.arguments.is_none())
        {
            return false;
        }
        let key = name(&path.segments[1].ident);
        let Some([index]) = self.program.bindings.get(&key).map(Vec::as_slice) else {
            return false;
        };
        let Some(ty) = self.program.thread_locals.get(index) else {
            return false;
        };
        let kind = data::type_path(ty);
        let cell = match kind.as_deref() {
            Some([root, module, kind])
                if matches!(root.as_str(), "core" | "std") && module == "cell" =>
            {
                match kind.as_str() {
                    "Cell" => Some(Receiver::ThreadCell),
                    "RefCell" => Some(Receiver::ThreadRefCell),
                    _ => None,
                }
            }
            _ => None,
        };
        let supported = match (method, expr.args.len()) {
            ("with" | "try_with", 1) => true,
            ("with_borrow" | "with_borrow_mut", 1) => cell == Some(Receiver::ThreadRefCell),
            ("get", 0) => cell == Some(Receiver::ThreadCell),
            ("set" | "replace", 1) | ("take", 0) => cell.is_some(),
            _ => false,
        };
        if !supported || expr.turbofish.is_some() {
            self.reject(
                "thread-local-access",
                "unsupported thread-local method or arguments",
                expr.span(),
            );
        }
        self.checked.dependencies.insert(*index);
        for attr in expr.attrs.iter().chain(&receiver.attrs) {
            self.visit_attribute(attr);
        }
        for arg in &expr.args {
            if let Expr::Closure(f) = arg {
                if f.inputs.len() != 1
                    && matches!(
                        method,
                        "with" | "try_with" | "with_borrow" | "with_borrow_mut"
                    )
                {
                    self.reject(
                        "thread-local-access",
                        "a thread-local callback takes one argument",
                        f.span(),
                    );
                }
                self.closure(
                    f,
                    if matches!(method, "with" | "try_with") {
                        cell
                    } else {
                        None
                    },
                );
            } else {
                self.visit_expr(arg);
            }
        }
        true
    }

    // Resolve each alias in its declaring scope, not at the call site.
    // Keep the suffixes until we know the root so even long alias chains
    // need only one concatenation. Dependency and cycle checks still run.
    fn expand_alias(&self, path: &[String], mut depth: usize) -> Option<Vec<String>> {
        let mut path = path;
        let mut seen = BTreeSet::new();
        let mut suffixes = Vec::new();
        loop {
            let (first, rest) = path.split_first()?;
            if matches!(first.as_str(), "self" | "crate") {
                path = rest;
                depth = 0;
                continue;
            }
            if matches!(first.as_str(), "std" | "core") {
                break;
            }
            let local = self.scopes[..depth].iter().rposition(|scope| {
                scope.imports.contains(first)
                    || scope.types.contains(first)
                    || scope.items.types.contains(first)
            });
            let next = if let Some(index) = local {
                depth = index + 1;
                self.scopes[index].aliases.get(first)
            } else {
                depth = 0;
                self.program.aliases.get(first)
            };
            let next = next?;
            if !seen.insert((depth, first)) {
                return None;
            }
            suffixes.push(rest);
            path = next;
        }
        let mut expanded = path.to_vec();
        for suffix in suffixes.into_iter().rev() {
            expanded.extend_from_slice(suffix);
        }
        Some(expanded)
    }

    // Whole targets leave unrelated paths to the compiler. Still account
    // for the host effects of visible standard stream, thread and clock paths.
    fn review_crate_effects(&mut self, path: &[String], span: Span) {
        let Some(expanded) = self.expand_alias(path, self.scopes.len()) else {
            return;
        };
        if unix::supported(&expanded) {
            self.review_unix(&expanded, span);
        } else if matches!(expanded.as_slice(), [root, module, item, ..]
            if root == "std" && module == "io" && imports::standard_stream(item))
        {
            self.review_stream_handle(span);
        } else if channel::path(&expanded) && expanded.len() > 3 {
            self.review_channel(span);
        } else if expanded.get(1).is_some_and(|s| s == "thread")
            && let Some(api) = host::classify(&expanded)
        {
            self.review_host(api, span);
        } else if let Some(data) = DataType::from_path(&expanded)
            && let Some(api) = expanded.get(3).and_then(|id| data.clock(id))
        {
            self.review_host(api, span);
        }
    }

    fn review_alias(&mut self, path: &[String], depth: usize, span: Span) {
        let Some(expanded) = self.expand_alias(path, depth) else {
            return;
        };
        if !matches!(
            expanded.get(1).map(String::as_str),
            Some(
                "io" | "fs"
                    | "os"
                    | "ptr"
                    | "path"
                    | "env"
                    | "process"
                    | "time"
                    | "net"
                    | "sync"
                    | "task"
                    | "thread"
            )
        ) {
            return;
        }
        if standard_path(&expanded) {
            self.review_standard(&expanded, span, false);
        } else {
            self.reject(
                "unresolved-path",
                "the expanded path is outside the supported standard library",
                span,
            );
        }
    }

    fn review_wake(&mut self, span: Span) {
        if self.total {
            self.reject(
                "totality-waker",
                "Rattle waker dispatch can invoke a partial task implementation",
                span,
            );
        }
        self.checked.obligations.insert(
            "Review waker dispatch and the task implementation for progress and panics.".into(),
        );
    }

    fn review_standard(&mut self, path: &[String], span: Span, imported: bool) {
        self.checked.needs_std |= path.first().is_some_and(|root| root == "std");
        if pointer_equality(path) {
            self.checked.obligations.insert(
                "Check that pointer equality compares sized pointees. Rattle compares addresses and requires sized types. Rust can also compare wide pointer metadata. Do not infer value equality or distinct allocations from an address comparison.".into(),
            );
        }
        if unix::supported(path) {
            self.review_unix(path, span);
        }
        if let Some(api) = host::classify(path) {
            self.review_host(api, span);
        }
        if channel::path(path) && path.len() > 3 {
            self.review_channel(span);
        }
        if matches!(path, [root, module, _, ..] if root == "std" && module == "fs") {
            self.review_filesystem(span);
            if path.iter().skip(2).any(|s| {
                matches!(
                    s.as_str(),
                    "Permissions" | "set_permissions" | "set_readonly"
                )
            }) {
                self.review_permissions();
            }
        }
        if matches!(path, [root, module, item, member] if root == "std" && module == "path"
            && matches!(item.as_str(), "Path" | "PathBuf")
            && DataType::FilePath.methods().contains(&member.as_str()))
        {
            self.review_filesystem(span);
        }
        if let Some(data) = DataType::from_path(path)
            && !imported
        {
            if let Some(api) = path.get(3).and_then(|id| data.clock(id)) {
                self.review_host(api, span);
            }
            match data {
                DataType::Sync(kind) => self.review_sync(kind, span),
                DataType::Arc => {
                    self.checked.obligations.insert(
                        "Review Arc ownership, reference-count observations and clone and drop behavior under concurrency.".into()
                    );
                }
                DataType::Waker
                    if path
                        .get(3)
                        .is_some_and(|id| data.methods().contains(&id.as_str())) =>
                {
                    self.review_wake(span)
                }
                DataType::Duration if path.get(3).is_some_and(|id| id == "new") => {
                    self.obligation(
                        "safety",
                        span,
                        "justify that normalizing the duration cannot overflow",
                    );
                }
                DataType::Instant
                | DataType::SystemTime
                | DataType::SystemTimeError
                | DataType::Epoch => {
                    self.checked.timestamp = true;
                    self.checked.obligations.insert(
                        "Review the representable range of times and the behavior of timestamp differences on the target.".into()
                    );
                }
                DataType::Ipv4 | DataType::Ipv6 | DataType::AddrParseError => {
                    self.checked.address = true;
                    self.checked.obligations.insert(
                        "Check IP address syntax, canonical formatting and range classification on the target. Rattle address parsing is partial. An address predicate alone does not establish reachability or permission to connect.".into()
                    );
                }
                _ => {}
            }
        }
        if atomic_path(path) {
            self.checked.obligations.insert(
                "Review atomic orderings and target widths. Rattle reads acquire and writes release even for relaxed operations. Rust permits weaker behavior.".into(),
            );
        }
        if let [root, module, item, ..] = path
            && root == "std"
            && module == "io"
        {
            if imports::standard_stream(item) {
                self.review_stream_handle(span);
            }
            if matches!(
                item.as_str(),
                "BufReader" | "BufWriter" | "copy" | "read_to_string"
            ) {
                if self.total {
                    self.reject(
                        "totality-io",
                        "buffered and streaming I/O can dispatch to blocking operations",
                        span,
                    );
                }
                self.checked.obligations.insert(
                    "Review blocking I/O, short transfers and errors. Check for unread buffered bytes and explicitly flush pending output before dropping or exiting.".into()
                );
            }
            let methods = imports::io_methods(item);
            if !methods.is_empty() {
                if self.total {
                    self.reject("totality-io", "stream traits can dispatch to blocking, unconfined I/O and cannot be made total", span);
                }
                self.checked.obligations.insert(
                    "Review stream implementations for blocking I/O, short transfers and error handling.".into()
                );
            }
            if !imported {
                self.stream_methods.extend(methods);
                if item == "Cursor" {
                    self.cursor = true;
                    self.stream_methods.extend(imports::CURSOR_METHODS);
                }
                if item == "BufRead" {
                    self.stream_methods.extend(imports::io_methods("Read"));
                }
            }
            self.checked.obligations.insert(
                "Review platform error codes and error messages against the Rattle I/O library."
                    .into(),
            );
        }
    }

    fn review_stream_handle(&mut self, span: Span) {
        if self.total {
            self.reject(
                "totality-io",
                "shared standard streams can block on locks or I/O",
                span,
            );
        }
        self.checked.obligations.insert(
            "Review standard stream locks, reentrant access, buffering and short transfers. Check redirected descriptors and UTF-8 input errors, and flush buffered writes explicitly.".into()
        );
    }

    fn review_filesystem(&mut self, span: Span) {
        if self.total {
            self.reject(
                "totality-io",
                "filesystem access can block and requires unconfined I/O",
                span,
            );
        }
        self.checked.obligations.insert(
            "Restrict filesystem access to trusted ordinary files and directories. Rule out special files and devices, including through links or races. Rattle does not guarantee memory safety for special files.".into(),
        );
        self.checked.obligations.insert(
            "Review partial, unconfined filesystem I/O before running this code. Check path and byte conversions, creation flags, permissions, blocking, truncation, removal and effects on failure. Verify file-open preconditions and allowed system calls separately.".into(),
        );
    }

    fn review_permissions(&mut self) {
        self.checked.obligations.insert(
            "Check the resulting access mode and the target of any links. On Unix clearing the read-only flag can grant write access to everyone.".into()
        );
    }

    fn path_arguments(&mut self, path: &Path) {
        for segment in &path.segments {
            self.visit_path_arguments(&segment.arguments);
        }
    }

    fn qualified_member(&mut self, ty: &Type, member: &Path) {
        let mut ty = ty;
        loop {
            ty = match ty {
                Type::Reference(r) => &r.elem,
                Type::Paren(p) => &p.elem,
                _ => break,
            };
        }
        if let Some(mut path) = data::type_path(ty) {
            path.extend(member.segments.iter().map(|s| name(&s.ident)));
            if self.program.scope == SourceScope::Crate {
                self.review_crate_effects(&path, member.span());
            } else {
                self.review_alias(&path, self.scopes.len(), member.span());
            }
        }
    }

    fn associated_member(&mut self, path: &Path, qualified: bool) {
        let scope_segments = if qualified {
            0
        } else if path
            .segments
            .first()
            .is_some_and(|first| matches!(name(&first.ident).as_str(), "crate" | "self"))
        {
            2
        } else {
            1
        };
        if path.segments.len() > scope_segments
            && let Some(last) = path.segments.last()
        {
            self.checked.members.insert(name(&last.ident));
        }
    }

    fn signature(&mut self, sig: &syn::Signature) {
        if sig.unsafety.is_some() || sig.abi.is_some() || sig.variadic.is_some() {
            self.reject(
                "function-signature",
                "unsafe, foreign ABI and variadic functions are unsupported",
                sig.span(),
            );
            return;
        }
        if self.total
            && let Some(token) = sig.asyncness
        {
            self.reject_async_total(token.span);
        }
        self.generic_scope(&sig.generics);
        visit::visit_signature(self, sig);
        for input in &sig.inputs {
            match input {
                FnArg::Receiver(_) => {
                    if let Some(record) = self
                        .scopes
                        .iter()
                        .rev()
                        .find_map(|s| s.receivers.get("self").copied())
                    {
                        self.scope().receivers.insert("self".into(), record);
                    }
                    self.scope().values.insert("self".to_owned());
                }
                FnArg::Typed(argument) => {
                    self.bind(&argument.pat);
                    if let Some(receiver) = self.typed_receiver(&argument.ty) {
                        self.remember_receiver(&argument.pat, receiver);
                        if receiver == Receiver::Option {
                            self.remember_optional_record(argument);
                        }
                    }
                    if let Some(id) = string_parameter(argument)
                        && !self.program.bindings.contains_key("str")
                        && !self.local("str", Namespace::Type, argument.span())
                    {
                        self.scope().strings.insert(id);
                    }
                }
            }
        }
    }

    fn reject_async_total(&mut self, span: Span) {
        self.reject(
            "async-totality",
            "Rattle totality covers individual polls and does not guarantee future completion",
            span,
        );
    }

    fn closure(&mut self, expr: &syn::ExprClosure, inferred: Option<Receiver>) {
        if expr.asyncness.is_some() || expr.movability.is_some() || expr.constness.is_some() {
            self.reject(
                "unsupported-closure",
                "async, static and const closures are unsupported",
                expr.span(),
            );
            return;
        }
        self.scoped(|this| {
            for attr in &expr.attrs {
                this.visit_attribute(attr);
            }
            for pat in &expr.inputs {
                this.visit_pat(pat);
                this.bind(pat);
                if let Pat::Type(t) = pat
                    && let Some(receiver) = this.typed_receiver(&t.ty)
                {
                    this.remember_receiver(pat, receiver);
                } else if let Some(receiver) = inferred
                    && matches!(pat, Pat::Ident(_))
                {
                    this.remember_receiver(pat, receiver);
                }
            }
            this.visit_return_type(&expr.output);
            this.visit_expr(&expr.body);
        });
    }

    fn condition(&mut self, expr: &Expr) {
        match expr {
            Expr::Let(expr) => {
                visit::visit_expr_let(self, expr);
                self.bind(&expr.pat);
            }
            Expr::Binary(expr) if matches!(expr.op, BinOp::And(_)) => {
                for attr in &expr.attrs {
                    self.visit_attribute(attr);
                }
                self.condition(&expr.left);
                self.condition(&expr.right);
            }
            _ => self.visit_expr(expr),
        }
    }

    fn method(&mut self, method: String, span: Span) {
        let local = self
            .scopes
            .iter()
            .any(|scope| scope.extensions.contains(method.as_str()));
        if self.program.scope != SourceScope::Crate
            && standard_method(&method)
            && (local || self.program.extensions.contains_key(method.as_str()))
            && io_method(&method)
        {
            self.ambiguous_adapters.insert(method.clone(), span);
        }
        if local {
            // Still retain a matching inherent method on a local receiver.
            self.checked.members.insert(method);
        } else {
            self.checked.methods.entry(method).or_insert(span);
        }
    }

    fn import(&mut self, tree: &UseTree, mut path: Vec<String>, absolute: bool, local: bool) {
        match tree {
            UseTree::Path(item) => {
                path.push(name(&item.ident));
                self.import(&item.tree, path, absolute, local);
            }
            UseTree::Name(_) | UseTree::Rename(_) => {
                let (ident, alias) = match tree {
                    UseTree::Name(item) => (&item.ident, None),
                    UseTree::Rename(item) => (&item.ident, Some(name(&item.rename))),
                    _ => unreachable!(),
                };
                if ident != "self" {
                    path.push(name(ident));
                }
                let namespace = standard_prefix(&path) && path.len() == 2;
                // Rust's `use std::env as alias` can rename the env! macro
                // too. Keep the reverse projection's external macro guard.
                if self.program.scope != SourceScope::Crate
                    && namespace
                    && path[1] == "env"
                    && ident != "self"
                    && alias.is_some()
                {
                    self.reject(
                        "unresolved-path",
                        "use std::env::{self as alias} for a module-only alias without renaming env!",
                        tree.span(),
                    );
                    return;
                }
                if !local {
                    if self.program.scope != SourceScope::Crate
                        && alias
                            .as_deref()
                            .is_some_and(|id| matches!(id, "std" | "core" | "alloc"))
                    {
                        self.reject(
                            "ambiguous-dependency",
                            "an import shadows a standard library root",
                            tree.span(),
                        );
                        return;
                    }
                    if namespace && (absolute || !self.program.bindings.contains_key(&path[0])) {
                        self.checked.needs_std |= path[0] == "std";
                        return;
                    }
                    // This use renames an existing module binding. Retain the
                    // declaration, then check every suffix at its use site.
                    if !absolute
                        && let [id] = path.as_slice()
                        && self
                            .expand_alias(&path, 0)
                            .is_some_and(|p| imports::io_namespace(&p))
                    {
                        self.binding(id, tree.span());
                        self.checked.needs_std = true;
                        return;
                    }
                    self.resolve_segments(&path, absolute, Namespace::Type, tree.span());
                    return;
                }
                if self.program.scope == SourceScope::Crate {
                    self.resolve_segments(&path, absolute, Namespace::Type, tree.span());
                    if let Some(binding) = alias.or_else(|| path.last().cloned()) {
                        if binding != "_" && matches!(path.first(), Some(root) if root == "std") {
                            self.scope().aliases.insert(binding.clone(), path);
                        }
                        self.scope().imports.insert(binding);
                    }
                    return;
                }
                if (!standard_path(&path) && !namespace)
                    || (!absolute
                        && (self.program.bindings.contains_key(&path[0])
                            || self.local(&path[0], Namespace::Type, tree.span())))
                {
                    self.reject(
                        "unresolved-path",
                        "block imports must use an explicit, unshadowed standard library path",
                        tree.span(),
                    );
                    return;
                }
                self.review_standard(&path, tree.span(), true);
                let alias = alias.unwrap_or_else(|| path.last().unwrap().clone());
                if alias != "_" {
                    self.scope().aliases.insert(alias.clone(), path.clone());
                }
                if matches!(alias.as_str(), "std" | "core" | "alloc")
                    || (alias != "_" && !self.scope().imports.insert(alias))
                {
                    self.reject(
                        "ambiguous-dependency",
                        "block import shadows another import or a standard library root",
                        tree.span(),
                    );
                }
                self.scope().extensions.extend(extension_methods(&path));
            }
            UseTree::Group(item) => {
                for tree in &item.items {
                    self.import(tree, path.clone(), absolute, local);
                }
            }
            UseTree::Glob(item) => self.reject(
                "glob-import",
                "a glob import does not expose a statically enumerable scope",
                item.span(),
            ),
        }
    }
}

#[derive(Default)]
struct Bindings(Vec<String>);

impl<'ast> Visit<'ast> for Bindings {
    fn visit_pat_ident(&mut self, item: &'ast syn::PatIdent) {
        self.0.push(name(&item.ident));
        if let Some((_, subpat)) = &item.subpat {
            self.visit_pat(subpat);
        }
    }
}

impl<'ast> Visit<'ast> for Validator<'_, '_> {
    fn visit_item(&mut self, item: &'ast Item) {
        match item {
            Item::ExternCrate(ext) if self.program.scope == SourceScope::Crate => {
                // A retained crate is compiled with exactly its declared
                // direct imports. Implicit macro imports stay unsupported.
                self.visit_visibility(&ext.vis);
                for attr in &ext.attrs {
                    self.visit_attribute(attr);
                }
            }
            Item::Mod(module)
                if self.program.scope == SourceScope::Crate && module.unsafety.is_none() =>
            {
                // The module loader separately confines these paths. Inline
                // bodies are indexed and validated in their own module scope.
                for attr in &module.attrs {
                    if attr.path().is_ident("path")
                        && matches!(attr.style, syn::AttrStyle::Outer)
                        && matches!(&attr.meta, Meta::NameValue(meta) if string_literal(&meta.value))
                    {
                        continue;
                    }
                    self.visit_attribute(attr);
                }
            }
            Item::Static(item) if matches!(item.mutability, syn::StaticMutability::None) => {
                self.scoped(|this| visit::visit_item_static(this, item));
            }
            Item::Type(alias)
                if self.program.scope != SourceScope::Crate
                    && matches!(name(&alias.ident).as_str(), "core" | "std" | "alloc") =>
            {
                self.reject(
                    "ambiguous-dependency",
                    "a type alias shadows a standard library root",
                    alias.ident.span(),
                );
            }
            Item::Fn(_)
            | Item::Const(_)
            | Item::Struct(_)
            | Item::Enum(_)
            | Item::Type(_)
            | Item::Impl(_)
            | Item::Trait(_)
            | Item::Use(_) => {
                self.scoped(|this| visit::visit_item(this, item));
            }
            _ => self.reject(
                "unsupported-item",
                "this Rust item is outside the supported migration subset",
                item.span(),
            ),
        }
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        if !self.promote || self.scopes.iter().any(|scope| scope.item_boundary) {
            self.visit_visibility(&function.vis);
        }
        for attr in &function.attrs {
            if (self.program.scope == SourceScope::Crate && attr.path().is_ident("test"))
                || (self.program.test_root == Some(function.sig.fn_token.span.byte_range().start)
                    && ["test", "ignore", "should_panic"]
                        .iter()
                        .any(|id| attr.path().is_ident(id)))
            {
                // Shape and placement were checked at the item boundary.
                continue;
            }
            self.visit_attribute(attr);
        }
        self.inert_span = self.program.scope == SourceScope::Crate && inert_byte_span(function);
        self.signature(&function.sig);
        self.inert_span = false;
        self.visit_block(&function.block);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        for attr in &item.attrs {
            if attr.path().is_ident("repr")
                && let Ok(args) =
                    attr.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
                && args.iter().any(|arg| {
                    arg.path().is_ident("C")
                        || arg.path().is_ident("i128")
                        || arg.path().is_ident("u128")
                })
            {
                self.reject(
                    "unsupported-attribute",
                    "Rattle does not support C or 128-bit enum representation",
                    attr.span(),
                );
            }
        }
        visit::visit_item_enum(self, item);
    }

    fn visit_impl_item(&mut self, item: &'ast ImplItem) {
        match item {
            ImplItem::Const(_) | ImplItem::Type(_) => {
                self.scoped(|this| visit::visit_impl_item(this, item))
            }
            ImplItem::Fn(function) => self.scoped(|this| {
                this.visit_visibility(&function.vis);
                for attr in &function.attrs {
                    this.visit_attribute(attr);
                }
                this.signature(&function.sig);
                this.visit_block(&function.block);
            }),
            _ => self.reject(
                "unsupported-impl-item",
                "this implementation member cannot be migrated",
                item.span(),
            ),
        }
    }

    fn visit_trait_item(&mut self, item: &'ast TraitItem) {
        match item {
            TraitItem::Const(_) | TraitItem::Type(_) => {
                self.scoped(|this| visit::visit_trait_item(this, item))
            }
            TraitItem::Fn(function) => self.scoped(|this| {
                for attr in &function.attrs {
                    this.visit_attribute(attr);
                }
                this.signature(&function.sig);
                if let Some(block) = &function.default {
                    this.visit_block(block);
                }
            }),
            _ => self.reject(
                "unsupported-trait-item",
                "this trait member cannot be migrated",
                item.span(),
            ),
        }
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if item.unsafety.is_some() || item.auto_token.is_some() {
            self.reject(
                "unsupported-trait",
                "unsafe and auto traits are unsupported",
                item.span(),
            );
        }
        self.scope().types.insert("Self".to_owned());
        visit::visit_item_trait(self, item);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let subject = impl_subject(item).and_then(|subject| {
            let [index] = self.program.bindings.get(&subject)?.as_slice() else {
                return None;
            };
            Some(&self.program.file.items[*index])
        });
        if item.unsafety.is_some()
            || item.defaultness.is_some()
            || item
                .trait_
                .as_ref()
                .is_some_and(|(negative, _, _)| negative.is_some())
            || (!matches!(subject, Some(Item::Struct(_) | Item::Enum(_)))
                && self.program.scope != SourceScope::Crate)
        {
            self.reject("unsupported-impl", "only safe, non-specialized implementations for a local struct or enum are supported", item.span());
            return;
        }
        // Tuple and unit structs also introduce a constructor in the value
        // namespace. A nested item still cannot capture the enclosing Self.
        if matches!(subject, Some(Item::Struct(s)) if !matches!(s.fields, syn::Fields::Named(_))) {
            self.scope().values.insert("Self".to_owned());
        }
        self.scope().types.insert("Self".to_owned());
        if let Some(Receiver::Record(index)) =
            self.declared_receiver(&item.self_ty, 0, Some(&item.generics), 0)
        {
            self.scope()
                .receivers
                .insert("self".into(), Receiver::Record(index));
        }
        visit::visit_item_impl(self, item);
    }

    fn visit_generics(&mut self, generics: &'ast Generics) {
        self.generic_scope(generics);
        visit::visit_generics(self, generics);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.visit_visibility(&item.vis);
        for attr in &item.attrs {
            self.visit_attribute(attr);
        }
        if !(self.program.test_imports.is_some() && test_glob(item)) {
            self.import(&item.tree, Vec::new(), item.leading_colon.is_some(), false);
        }
    }

    fn visit_visibility(&mut self, visibility: &'ast Visibility) {
        if self.program.scope != SourceScope::Crate
            && let Visibility::Restricted(restricted) = visibility
            && !restricted.path.is_ident("crate")
            && !restricted.path.is_ident("self")
        {
            self.reject(
                "parent-scope",
                "restricted visibility reaches outside the standalone module",
                restricted.span(),
            );
        }
    }

    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        let path = attr.path();
        let Some(ident) = path.get_ident() else {
            if formatter_skip(attr)
                && !self.program.bindings.contains_key("rustfmt")
                && !self.program.macros.contains("rustfmt")
                && !self.inherited("rustfmt")
                && !self.scopes.iter().any(|scope| {
                    scope.imports.contains("rustfmt")
                        || scope.items.types.contains("rustfmt")
                        || scope.types.contains("rustfmt")
                })
            {
                return;
            }
            self.reject(
                "unsupported-attribute",
                "scoped attributes may require a compiler or macro expansion",
                attr.span(),
            );
            return;
        };
        let ident = name(ident);
        match (ident.as_str(), &attr.meta) {
            ("cfg", _) if self.test_condition == Some(attr.span().byte_range().start) => {}
            ("cfg" | "cfg_attr", _) => self.reject("conditional-compilation", "conditional compilation can select different Rust and Rattle programs", attr.span()),
            ("derive", Meta::List(_)) => {
                if !standard_derives(attr).is_some_and(|names| names.iter().all(|ident| {
                    !self.program.macros.contains(ident)
                        && !self.inherited(ident)
                        && !self.scopes.iter().any(|scope| scope.imports.contains(ident))
                        && !self.program.bindings.get(ident).into_iter().flatten().any(|&index| {
                            matches!(self.program.file.items[index], Item::Use(_))
                        })
                })) {
                    self.reject("unsupported-derive", "only supported, unshadowed standard derives can be retained", attr.span());
                }
            }
            ("inline" | "cold" | "must_use" | "deprecated" | "default" | "non_exhaustive", Meta::Path(_)) => {}
            ("doc" | "must_use" | "deprecated", Meta::NameValue(meta)) if string_literal(&meta.value) => {}
            ("allow" | "warn" | "deny" | "forbid" | "expect" | "inline" | "deprecated" | "repr" | "doc", Meta::List(list))
                if inert_attribute_arguments(&ident, list) => {}
            _ => self.reject("unsupported-attribute", "this attribute may change execution, layout or proof conditions and cannot be carried forward", attr.span()),
        }
    }

    fn visit_block(&mut self, block: &'ast Block) {
        self.scoped(|this| {
            this.scope().items = BlockItems::index(block);
            for stmt in &block.stmts {
                if let Stmt::Item(Item::Type(item)) = stmt
                    && let Some(path) = data::type_path(&item.ty)
                {
                    this.scope().aliases.insert(name(&item.ident), path);
                }
                if let Stmt::Item(Item::Use(item)) = stmt {
                    this.visit_visibility(&item.vis);
                    this.import(&item.tree, Vec::new(), item.leading_colon.is_some(), true);
                }
            }
            for stmt in &block.stmts {
                match stmt {
                    Stmt::Local(local) => {
                        visit::visit_local(this, local);
                        let record = this.optional_record_binding(local);
                        let text = string_bindings(local, |expr| this.string_source(expr));
                        let receiver = if let Pat::Type(t) = &local.pat {
                            this.typed_receiver(&t.ty)
                        } else {
                            local
                                .init
                                .as_ref()
                                .and_then(|init| this.receiver(&init.expr))
                        };
                        this.bind(&local.pat);
                        if let Some((id, index)) = record {
                            this.scope().receivers.insert(id, Receiver::Record(index));
                        }
                        if let Some(receiver) = receiver {
                            this.remember_receiver(&local.pat, receiver);
                        }
                        let scope = this.scope();
                        scope
                            .strings
                            .extend(text.into_iter().filter(|id| scope.values.contains(id)));
                    }
                    Stmt::Item(Item::Use(item)) => {
                        for attr in &item.attrs {
                            this.visit_attribute(attr);
                        }
                    }
                    Stmt::Item(item @ Item::Fn(f)) => {
                        this.scoped(|this| {
                            this.scope().item_boundary = true;
                            if let Some(test) = f.attrs.iter().find(|a| a.path().is_ident("test")) {
                                this.reject(
                                    "test-function",
                                    "a block-local function cannot be a test target",
                                    test.span(),
                                );
                            }
                            this.obligation(
                                "termination",
                                f.sig.ident.span(),
                                "check block-local calls and any recursion",
                            );
                            this.visit_item(item);
                        });
                    }
                    Stmt::Item(
                        item @ (Item::Const(_)
                        | Item::Static(_)
                        | Item::Type(_)
                        | Item::Struct(_)
                        | Item::Enum(_)),
                    ) => this.scoped(|this| {
                        this.scope().item_boundary = true;
                        this.visit_item(item);
                    }),
                    Stmt::Item(item @ (Item::Trait(_) | Item::Impl(_)))
                        if this.program.scope == SourceScope::Crate =>
                    {
                        this.scoped(|this| {
                            this.scope().item_boundary = true;
                            this.obligation(
                                "termination",
                                item.span(),
                                "check calls through block-local traits and implementations",
                            );
                            this.visit_item(item);
                        });
                    }
                    Stmt::Item(item) => this.reject(
                        "block-item",
                        "block-local declarations cannot be resolved by this migration profile",
                        item.span(),
                    ),
                    _ => this.visit_stmt(stmt),
                }
            }
        });
    }

    fn visit_arm(&mut self, arm: &'ast Arm) {
        self.scoped(|this| {
            for attr in &arm.attrs {
                this.visit_attribute(attr);
            }
            this.visit_pat(&arm.pat);
            this.bind(&arm.pat);
            if let Some((_, guard)) = &arm.guard {
                this.condition(guard);
            }
            this.visit_expr(&arm.body);
        });
    }

    fn visit_pat(&mut self, pat: &'ast Pat) {
        if matches!(pat, Pat::Verbatim(_)) {
            self.reject(
                "unsupported-pattern",
                "this pattern is outside the migration subset",
                pat.span(),
            );
        } else {
            visit::visit_pat(self, pat);
        }
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        let binding = name(&pat.ident);
        if self.pattern_constant(&binding)
            && !self
                .scopes
                .iter()
                .any(|scope| scope.items.constants.contains(&binding))
        {
            self.binding(&binding, pat.ident.span());
        }
        visit::visit_pat_ident(self, pat);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Async(_) | Expr::Await(_) if self.total => self.reject_async_total(expr.span()),
            Expr::Const(_)
            | Expr::RawAddr(_)
            | Expr::TryBlock(_)
            | Expr::Unsafe(_)
            | Expr::Verbatim(_)
            | Expr::Yield(_) => {
                self.reject(
                    "unsupported-expression",
                    "unsafe, inline const, raw address and unstable execution forms are unsupported",
                    expr.span(),
                );
                return;
            }
            Expr::Loop(_) | Expr::While(_) | Expr::ForLoop(_) => {
                self.obligation(
                    "termination",
                    expr.span(),
                    "justify the loop's bound or decreasing measure",
                );
            }
            Expr::Index(_) => self.obligation("safety", expr.span(), "justify index bounds"),
            Expr::Cast(cast) => self.obligation(
                "safety",
                cast.as_token.span,
                "justify that the converted value fits the destination type",
            ),
            Expr::Binary(binary) if arithmetic(&binary.op) => {
                self.obligation(
                    "safety",
                    binary.op.span(),
                    "justify integer arithmetic bounds and valid operands where applicable",
                );
            }
            Expr::Unary(unary) if matches!(unary.op, syn::UnOp::Neg(_)) => {
                self.obligation(
                    "safety",
                    unary.op.span(),
                    "justify negation range where applicable",
                );
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }

    fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_expr(&expr.expr);
        let items = self.receiver(&expr.expr);
        self.scoped(|this| {
            this.visit_pat(&expr.pat);
            this.bind(&expr.pat);
            match items {
                Some(Receiver::Items(data)) => {
                    this.remember_receiver(&expr.pat, Receiver::Value(data))
                }
                // read_dir returns a fallible iterator of fallible entries.
                Some(Receiver::Directory) => {
                    this.remember_receiver(&expr.pat, Receiver::EntryResult)
                }
                _ => {}
            }
            this.visit_block(&expr.body);
        });
    }

    fn visit_expr_while(&mut self, expr: &'ast syn::ExprWhile) {
        self.scoped(|this| {
            for attr in &expr.attrs {
                this.visit_attribute(attr);
            }
            this.condition(&expr.cond);
            this.visit_block(&expr.body);
        });
    }

    fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
        self.scoped(|this| {
            for attr in &expr.attrs {
                this.visit_attribute(attr);
            }
            this.condition(&expr.cond);
            this.visit_block(&expr.then_branch);
        });
        if let Some((_, otherwise)) = &expr.else_branch {
            self.visit_expr(otherwise);
        }
    }

    fn visit_expr_closure(&mut self, expr: &'ast syn::ExprClosure) {
        self.closure(expr, None);
    }

    fn visit_expr_call(&mut self, expr: &'ast syn::ExprCall) {
        self.unix_call(expr);
        if self.program.scope != SourceScope::Crate {
            let mut callee = &*expr.func;
            while let Expr::Paren(inner) = callee {
                callee = &inner.expr;
            }
            if let Expr::Path(p) = callee
                && p.qself.is_none()
                && !self.shadowed_std(&p.path)
                && self
                    .expand_alias(
                        &p.path
                            .segments
                            .iter()
                            .map(|s| name(&s.ident))
                            .collect::<Vec<_>>(),
                        self.scopes.len(),
                    )
                    .as_deref()
                    .is_some_and(pointer_equality)
                && (expr.args.len() != 2 || p.path.segments.iter().any(|s| !s.arguments.is_none()))
            {
                self.reject(
                    "unresolved-path",
                    "pointer equality requires two arguments and inferred types",
                    p.span(),
                );
            }
        }
        if let Expr::Path(path) = expr.func.as_ref() {
            self.inherent_call(path, expr.args.len());
            self.check_data_call(path, expr.args.len());
            if self.thread_call(expr, path) {
                return;
            }
        }
        if let Expr::Path(path) = expr.func.as_ref()
            && path.qself.is_none()
            && let Some(index) = self.resolve_path(&path.path, Namespace::Value)
        {
            let segment_count = path.path.segments.len();
            let explicit_local =
                path.path.segments.first().is_some_and(|segment| {
                    matches!(name(&segment.ident).as_str(), "crate" | "self")
                });
            if (segment_count == 1 || (explicit_local && segment_count == 2))
                && matches!(self.program.file.items[index], Item::Fn(_))
            {
                self.checked.calls.insert(index);
            }
        }
        visit::visit_expr_call(self, expr);
    }

    fn visit_expr_method_call(&mut self, expr: &'ast syn::ExprMethodCall) {
        let method = name(&expr.method);
        if self.thread_local_method(expr, &method) {
            return;
        }
        if matches!(
            method.as_str(),
            "expect"
                | "unwrap"
                | "unwrap_err"
                | "expect_err"
                | "div_ceil"
                | "next_multiple_of"
                | "as_chunks"
                | "as_chunks_mut"
        ) {
            self.obligation(
                "safety",
                expr.method.span(),
                "justify the method's panic preconditions",
            );
        }
        if matches!(method.as_str(), "lock" | "read_line" | "lines")
            && let Some(Receiver::Value(
                data @ (DataType::StandardInput | DataType::StandardOutput),
            )) = self.receiver(&expr.receiver)
            && data.methods().contains(&method.as_str())
        {
            if expr.turbofish.is_some() || expr.args.len() != usize::from(method == "read_line") {
                self.reject(
                    "unresolved-method",
                    "invalid standard stream method arguments",
                    expr.method.span(),
                );
            }
            self.review_stream_handle(expr.method.span());
        } else if !self.program.thread_locals.is_empty()
            && matches!(
                (
                    self.receiver(&expr.receiver),
                    method.as_str(),
                    expr.args.len()
                ),
                (Some(Receiver::ThreadCell), "set", 1)
                    | (
                        Some(Receiver::ThreadRefCell),
                        "borrow" | "borrow_mut" | "try_borrow" | "try_borrow_mut",
                        0
                    )
            )
            || self.thread_method(expr, &method)
            || self.channel_method(expr, &method)
            || self.sync_method(expr, &method)
            || self.collection_method(expr, &method)
            || self.inherent_method(expr, &method)
            || self.unix_method(expr, &method)
        {
            // Typed dispatch has already checked any required trait import.
        } else if string_adapter(&method) && self.string_source(&expr.receiver) {
            self.string_adapters.insert(method, expr.method.span());
        } else if data::method(&method)
            && let Some(Receiver::Value(data)) = self.receiver(&expr.receiver)
            && data.methods().contains(&method.as_str())
        {
            if let Some(api) = data.clock(&method) {
                self.review_host(api, expr.method.span());
            }
            if (method == "elapsed"
                || (data == DataType::File && method == "try_clone")
                || (data == DataType::Duration && method == "as_nanos")
                || (data == DataType::DirEntry && method == "path")
                || matches!(data, DataType::Ipv4 | DataType::Ipv6 | DataType::FilePath))
                && (!expr.args.is_empty()
                    || expr.turbofish.is_some()
                    || self.trait_conflict(&method))
            {
                self.reject(
                    "ambiguous-method",
                    "expected an unambiguous inherent method without arguments",
                    expr.method.span(),
                );
            }
            if data == DataType::Waker {
                self.review_wake(expr.method.span());
            }
            if data == DataType::FilePath {
                self.review_filesystem(expr.method.span());
            }
            if matches!(method.as_str(), "set_permissions" | "set_readonly") {
                self.review_permissions();
            }
            self.checked.members.insert(method);
        } else {
            self.method(method, expr.method.span());
        }
        // Carry the observed input type into this callback only.
        if expr.args.len() == 1
            && let Some(Expr::Closure(callback)) = expr.args.first()
            && callback.inputs.len() == 1
            && let Some(inferred) = self
                .filesystem_callback(expr)
                .or_else(|| self.retain_callback(expr))
        {
            if inferred == Receiver::EntryResult && matches!(callback.inputs[0], Pat::Type(_)) {
                self.reject(
                    "unresolved-method",
                    "expected an inferred directory entry result",
                    callback.inputs[0].span(),
                );
            }
            for attr in &expr.attrs {
                self.visit_attribute(attr);
            }
            self.visit_expr(&expr.receiver);
            self.closure(callback, Some(inferred));
        } else {
            visit::visit_expr_method_call(self, expr);
        }
    }

    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.unix_constructor(expr);
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        if let Some(qself) = &expr.qself {
            self.visit_type(&qself.ty);
            if qself.position != 0 {
                self.resolve_path(&expr.path, Namespace::Type);
            } else {
                self.qualified_member(&qself.ty, &expr.path);
            }
        } else {
            self.resolve_path(&expr.path, Namespace::Value);
        }
        self.associated_member(&expr.path, expr.qself.is_some());
        self.path_arguments(&expr.path);
    }

    fn visit_type_path(&mut self, expr: &'ast syn::TypePath) {
        self.associated_member(&expr.path, expr.qself.is_some());
        if let Some(qself) = &expr.qself {
            self.visit_type(&qself.ty);
            if qself.position == 0 {
                self.qualified_member(&qself.ty, &expr.path);
                self.path_arguments(&expr.path);
                return;
            }
        }
        self.visit_path(&expr.path);
    }

    fn visit_type(&mut self, ty: &'ast Type) {
        if matches!(ty, Type::Verbatim(_)) || (!self.inert_span && matches!(ty, Type::Ptr(_))) {
            self.reject(
                "unsupported-type",
                "raw pointers and unparsed types are unsupported",
                ty.span(),
            );
        } else {
            visit::visit_type(self, ty);
        }
    }

    fn visit_type_bare_fn(&mut self, ty: &'ast syn::TypeBareFn) {
        if ty.unsafety.is_some() || ty.abi.is_some() || ty.variadic.is_some() {
            self.reject(
                "function-type",
                "unsafe, foreign ABI and variadic function types are unsupported",
                ty.span(),
            );
            return;
        }
        visit::visit_type_bare_fn(self, ty);
    }

    fn visit_path(&mut self, path: &'ast Path) {
        self.resolve_path(path, Namespace::Type);
        self.path_arguments(path);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        self.builtin_macro(mac);
    }
}

fn string_literal(expr: &Expr) -> bool {
    matches!(expr, Expr::Lit(expr) if matches!(expr.lit, Lit::Str(_)))
}

fn inert_attribute_arguments(attribute: &str, list: &syn::MetaList) -> bool {
    let args = list.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated);
    args.is_ok_and(|args| {
        args.iter().all(|arg| match (attribute, arg) {
            ("allow" | "warn" | "deny" | "forbid" | "expect", Meta::Path(_)) => true,
            ("allow" | "warn" | "deny" | "forbid" | "expect", Meta::NameValue(meta)) => {
                meta.path.is_ident("reason") && string_literal(&meta.value)
            }
            ("inline", Meta::Path(path)) => path.is_ident("always") || path.is_ident("never"),
            ("deprecated", Meta::NameValue(meta)) => {
                (meta.path.is_ident("since") || meta.path.is_ident("note"))
                    && string_literal(&meta.value)
            }
            ("doc", Meta::Path(path)) => path.is_ident("hidden"),
            ("doc", Meta::NameValue(meta)) => {
                meta.path.is_ident("alias") && string_literal(&meta.value)
            }
            ("repr", Meta::Path(path)) => path.get_ident().is_some_and(|ident| {
                matches!(
                    name(ident).as_str(),
                    "C" | "Rust"
                        | "transparent"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                )
            }),
            ("repr", Meta::List(list)) => {
                list.path.is_ident("align") && list.parse_args::<syn::LitInt>().is_ok()
            }
            _ => false,
        })
    })
}

fn arithmetic(op: &BinOp) -> bool {
    matches!(
        op,
        BinOp::Add(_)
            | BinOp::Sub(_)
            | BinOp::Mul(_)
            | BinOp::Div(_)
            | BinOp::Rem(_)
            | BinOp::Shl(_)
            | BinOp::Shr(_)
            | BinOp::AddAssign(_)
            | BinOp::SubAssign(_)
            | BinOp::MulAssign(_)
            | BinOp::DivAssign(_)
            | BinOp::RemAssign(_)
            | BinOp::ShlAssign(_)
            | BinOp::ShrAssign(_)
    )
}

pub(crate) fn prelude(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "Box"
            | "Vec"
            | "String"
            | "ToString"
            | "Option"
            | "Some"
            | "None"
            | "Result"
            | "Ok"
            | "Err"
            | "AsMut"
            | "AsRef"
            | "Clone"
            | "Copy"
            | "Default"
            | "DoubleEndedIterator"
            | "Drop"
            | "Eq"
            | "ExactSizeIterator"
            | "Extend"
            | "Fn"
            | "FnMut"
            | "FnOnce"
            | "From"
            | "FromIterator"
            | "Future"
            | "Into"
            | "IntoFuture"
            | "IntoIterator"
            | "Iterator"
            | "Ord"
            | "PartialEq"
            | "PartialOrd"
            | "Send"
            | "Sized"
            | "Sync"
            | "ToOwned"
            | "TryFrom"
            | "TryInto"
            | "Unpin"
            | "drop"
            | "size_of"
            | "size_of_val"
            | "align_of"
            | "align_of_val"
    )
}

fn atomic_path(segments: &[String]) -> bool {
    matches!(segments, [root, module, atomic, item, ..]
        if matches!(root.as_str(), "core" | "std") && module == "sync" && atomic == "atomic"
        && matches!(item.as_str(), "Ordering" | "AtomicBool" | "AtomicU8" | "AtomicU16" |
           "AtomicU32" | "AtomicU64" | "AtomicUsize" | "AtomicI8" | "AtomicI16" |
           "AtomicI32" | "AtomicI64" | "AtomicIsize" | "fence" | "compiler_fence"))
}

/// An import alias may designate a namespace without granting access to
/// everything in it. The module resolver checks the complete expanded path.
pub(crate) fn standard_prefix(segments: &[String]) -> bool {
    match segments {
        [root, module] => {
            (root == "std"
                && matches!(
                    module.as_str(),
                    "io" | "fs" | "env" | "process" | "net" | "thread"
                ))
                || (matches!(root.as_str(), "core" | "std")
                    && matches!(module.as_str(), "sync" | "time" | "ptr"))
        }
        [root, module, atomic] => {
            matches!(root.as_str(), "core" | "std") && module == "sync" && atomic == "atomic"
        }
        _ => false,
    }
}

fn pointer_equality(path: &[String]) -> bool {
    matches!(path, [root, module, method] if matches!(root.as_str(), "std" | "core")
        && module == "ptr" && method == "eq")
}

pub(crate) fn standard_path(segments: &[String]) -> bool {
    if matches!(segments, [root, module, item, rest @ ..] if root == "std" && module == "ffi" && item == "CStr"
        && (rest.is_empty() || rest == ["to_bytes"]))
    {
        return true;
    }
    if channel::path(segments) || unix::supported(segments) || pointer_equality(segments) {
        return true;
    }
    if let Some(data) = DataType::from_path(segments) {
        return data.supports(&segments[3..]);
    }
    if atomic_path(segments) || imports::io_path(segments) || host::classify(segments).is_some() {
        return true;
    }
    if let [root, module, item] = segments
        && root == "std"
        && module == "fs"
    {
        return matches!(
            item.as_str(),
            "read"
                | "read_to_string"
                | "write"
                | "metadata"
                | "symlink_metadata"
                | "set_permissions"
                | "read_link"
                | "exists"
                | "read_dir"
                | "canonicalize"
                | "create_dir"
                | "create_dir_all"
                | "copy"
                | "rename"
                | "remove_file"
                | "remove_dir"
                | "remove_dir_all"
        );
    }
    if let [root, module, item, ..] = segments
        && root == "std"
        && matches!(
            (module.as_str(), item.as_str()),
            ("path", "Path" | "PathBuf" | "Component" | "Components")
                | ("ffi", "OsStr" | "OsString")
                | ("io", "Result" | "Error" | "ErrorKind")
        )
    {
        return true;
    }
    matches!(segments, [root, module, ..]
        if matches!(root.as_str(), "std" | "core" | "alloc")
            && matches!(module.as_str(), "array" | "borrow" | "boxed" | "cell" | "clone" | "cmp"
                | "collections" | "convert" | "default" | "error" | "fmt" | "future" | "hash" | "iter" | "marker"
                | "mem" | "num" | "ops" | "option" | "pin" | "primitive" | "rc" | "result" | "slice" | "str"
                | "string" | "task" | "vec"))
}

pub(crate) fn io_method(member: &str) -> bool {
    ["Read", "Write", "BufRead", "Seek"]
        .iter()
        .any(|name| imports::io_methods(name).contains(&member))
}

pub(crate) fn extension_methods(path: &[String]) -> &'static [&'static str] {
    if let Some(ext) = unix::Extension::import(path) {
        return ext.members();
    }
    let [root, module, trait_name] = path else {
        return &[];
    };
    if !matches!(root.as_str(), "std" | "core" | "alloc") {
        return &[];
    }
    match (module.as_str(), trait_name.as_str()) {
        ("io", item) if root == "std" => imports::io_methods(item),
        ("borrow", "Borrow") => &["borrow"],
        ("borrow", "BorrowMut") => &["borrow_mut"],
        ("fmt", "Write") => &["write_char", "write_fmt", "write_str"],
        ("future", "Future") => &["poll"],
        ("future", "IntoFuture") => &["into_future"],
        ("hash", "Hash") => &["hash", "hash_slice"],
        ("hash", "Hasher") => &[
            "finish",
            "write",
            "write_u8",
            "write_u16",
            "write_u32",
            "write_u64",
            "write_u128",
            "write_usize",
            "write_i8",
            "write_i16",
            "write_i32",
            "write_i64",
            "write_i128",
            "write_isize",
        ],
        ("ops", "Deref") => &["deref"],
        ("ops", "DerefMut") => &["deref_mut"],
        ("ops", "RangeBounds") => &["start_bound", "end_bound", "contains"],
        ("str", "FromStr") => &["from_str"],
        _ => &[],
    }
}

pub(super) fn standard_method(method: &str) -> bool {
    matches!(
        method,
        // Common scalar, slice, collection and iterator operations. Local
        // methods with other names must be represented by an impl or trait.
        "abs"
            | "abs_diff"
            | "all"
            | "and"
            | "and_then"
            | "any"
            | "as_bytes"
            | "as_chunks"
            | "as_chunks_mut"
            | "as_deref"
            | "as_deref_mut"
            | "as_encoded_bytes"
            | "as_mut"
            | "as_mut_slice"
            | "as_os_str"
            | "as_path"
            | "as_ref"
            | "as_slice"
            | "as_str"
            | "binary_search"
            | "binary_search_by"
            | "binary_search_by_key"
            | "bytes"
            | "capacity"
            | "cast"
            | "chain"
            | "char_indices"
            | "chars"
            | "chunks"
            | "chunks_exact"
            | "chunks_mut"
            | "clamp"
            | "clear"
            | "clone"
            | "compare_exchange"
            | "compare_exchange_weak"
            | "fetch_add"
            | "fetch_sub"
            | "kind"
            | "load"
            | "raw_os_error"
            | "store"
            | "cloned"
            | "cmp"
            | "collect"
            | "compare"
            | "components"
            | "contains"
            | "contains_key"
            | "copied"
            | "copy_from_slice"
            | "count"
            | "count_ones"
            | "count_zeros"
            | "cycle"
            | "dedup"
            | "div_ceil"
            | "div_euclid"
            | "display"
            | "drain"
            | "ends_with"
            | "entry"
            | "enumerate"
            | "eq_ignore_ascii_case"
            | "err"
            | "expect"
            | "expect_err"
            | "extend"
            | "extend_from_slice"
            | "extension"
            | "file_name"
            | "file_stem"
            | "filter"
            | "filter_map"
            | "find"
            | "find_map"
            | "first"
            | "first_mut"
            | "flat_map"
            | "flatten"
            | "fold"
            | "get"
            | "get_mut"
            | "insert"
            | "into"
            | "into_boxed_slice"
            | "into_bytes"
            | "into_iter"
            | "into_future"
            | "into_owned"
            | "into_values"
            | "into_vec"
            | "is_ascii"
            | "is_alphabetic"
            | "is_alphanumeric"
            | "is_ascii_alphabetic"
            | "is_ascii_alphanumeric"
            | "is_ascii_digit"
            | "is_ascii_hexdigit"
            | "is_ascii_lowercase"
            | "is_ascii_uppercase"
            | "is_ascii_whitespace"
            | "is_absolute"
            | "is_char_boundary"
            | "is_control"
            | "is_empty"
            | "is_err"
            | "is_finite"
            | "is_infinite"
            | "is_lowercase"
            | "is_nan"
            | "is_none"
            | "is_none_or"
            | "is_numeric"
            | "is_ok"
            | "is_power_of_two"
            | "is_relative"
            | "is_some"
            | "is_some_and"
            | "is_uppercase"
            | "is_whitespace"
            | "iter"
            | "iter_mut"
            | "join"
            | "keys"
            | "last"
            | "leading_zeros"
            | "len"
            | "lines"
            | "map"
            | "map_err"
            | "map_or"
            | "map_or_else"
            | "match_indices"
            | "matches"
            | "max"
            | "min"
            | "next"
            | "next_back"
            | "next_multiple_of"
            | "nth"
            | "ok"
            | "ok_or"
            | "ok_or_else"
            | "or"
            | "or_else"
            | "or_default"
            | "or_insert"
            | "or_insert_with"
            | "parent"
            | "partition"
            | "partition_point"
            | "parse"
            | "peek"
            | "peekable"
            | "poll"
            | "pop"
            | "position"
            | "powf"
            | "powi"
            | "product"
            | "push"
            | "push_str"
            | "rem_euclid"
            | "remove"
            | "repeat"
            | "replace"
            | "replacen"
            | "reserve"
            | "resize"
            | "retain"
            | "rev"
            | "reverse"
            | "rfind"
            | "rotate_left"
            | "rotate_right"
            | "rsplit"
            | "rsplit_once"
            | "scan"
            | "skip"
            | "skip_while"
            | "sort"
            | "sort_by"
            | "sort_by_key"
            | "sort_unstable"
            | "sort_unstable_by_key"
            | "split"
            | "split_at"
            | "split_at_mut"
            | "split_first"
            | "split_last"
            | "split_once"
            | "split_whitespace"
            | "sqrt"
            | "starts_with"
            | "step_by"
            | "strip_prefix"
            | "strip_suffix"
            | "sum"
            | "swap"
            | "take"
            | "take_while"
            | "then"
            | "then_some"
            | "to_ascii_lowercase"
            | "to_ascii_uppercase"
            | "to_be"
            | "to_be_bytes"
            | "to_le"
            | "to_le_bytes"
            | "to_lowercase"
            | "to_owned"
            | "to_path_buf"
            | "to_str"
            | "to_string"
            | "to_string_lossy"
            | "to_uppercase"
            | "to_vec"
            | "trailing_zeros"
            | "transpose"
            | "trim"
            | "trim_end"
            | "trim_end_matches"
            | "trim_matches"
            | "trim_start"
            | "trim_start_matches"
            | "try_fold"
            | "try_into"
            | "unwrap"
            | "unwrap_err"
            | "unwrap_or"
            | "unwrap_or_default"
            | "unwrap_or_else"
            | "values"
            | "windows"
            | "with_extension"
            | "zip"
            | "checked_add"
            | "checked_div"
            | "checked_mul"
            | "checked_neg"
            | "checked_pow"
            | "checked_rem"
            | "checked_shl"
            | "checked_shr"
            | "checked_sub"
            | "overflowing_add"
            | "overflowing_mul"
            | "overflowing_sub"
            | "saturating_add"
            | "saturating_mul"
            | "saturating_sub"
            | "wrapping_add"
            | "wrapping_mul"
            | "wrapping_shl"
            | "wrapping_shr"
            | "wrapping_sub"
    )
}

impl Validator<'_, '_> {
    fn builtin_macro(&mut self, mac: &Macro) {
        let segments: Vec<_> = mac
            .path
            .segments
            .iter()
            .map(|part| name(&part.ident))
            .collect();
        self.checked.needs_std |= matches!(segments.as_slice(), [root, _, ..] if root == "std")
            || matches!(segments.as_slice(), [id] if matches!(id.as_str(), "vec" | "format" | "format_args" | "print" | "println" | "eprint" | "eprintln" | "write" | "writeln"));
        let macro_name = match segments.as_slice() {
            [root, module, ident]
                if matches!(root.as_str(), "core" | "std")
                    && module == "pin"
                    && ident == "pin"
                    && (mac.path.leading_colon.is_some()
                        || (!self.program.bindings.contains_key(root)
                            && !self.inherited(root)
                            && !self.scopes.iter().any(|scope| scope.imports.contains(root)))) =>
            {
                match mac.parse_body::<Expr>() {
                    Ok(expr) => self.visit_expr(&expr),
                    Err(_) => self.reject(
                        "macro-syntax",
                        "pin! requires a single expression",
                        mac.span(),
                    ),
                }
                return;
            }
            [name]
                if mac.path.leading_colon.is_none()
                    && !self.scopes.iter().any(|scope| scope.imports.contains(name))
                    && !self.program.bindings.contains_key(name)
                    && !self.inherited(name)
                    && !self.program.macros.contains(name) =>
            {
                name
            }
            [root, name]
                if matches!(root.as_str(), "std" | "core" | "alloc")
                    && (mac.path.leading_colon.is_some()
                        || (!self.program.bindings.contains_key(root)
                            && !self.inherited(root)
                            && !self.scopes.iter().any(|scope| scope.imports.contains(root)))) =>
            {
                name
            }
            _ => {
                // Only the module graph can establish the pinned dependency
                // and rule out shadowing before lowering a JSON constructor.
                let candidate = match segments.as_slice() {
                    [id] if mac.path.leading_colon.is_none()
                        && !self.program.macros.contains(id)
                        && !self.scopes.iter().any(|scope| scope.imports.contains(id)) =>
                    {
                        self.program.aliases.get(id).map(Vec::as_slice)
                    }
                    [_, _] => Some(segments.as_slice()),
                    _ => None,
                };
                if matches!(candidate, Some([root, item]) if root == "serde_json" && item == "json")
                    && !self.program.bindings.contains_key("serde_json")
                {
                    self.reject(
                        "unresolved-macro",
                        "a JSON constructor requires dependency and module resolution",
                        mac.span(),
                    );
                    return;
                }
                self.reject(
                    "uncontrolled-macro",
                    "the macro may expand to code outside the migration subset",
                    mac.span(),
                );
                return;
            }
        };
        let parsed = match macro_name.as_str() {
            "env" if crate::modules::cargo_variable(mac).is_some() => {
                self.reject(
                    "unresolved-macro",
                    "a Cargo variable requires a verified package and explicit caller input",
                    mac.span(),
                );
                return;
            }
            "matches" => mac.parse_body_with(|input: ParseStream| {
                let value: Expr = input.parse()?;
                input.parse::<syn::Token![,]>()?;
                let pat = Pat::parse_multi_with_leading_vert(input)?;
                let guard = if input.peek(syn::Token![if]) {
                    input.parse::<syn::Token![if]>()?;
                    Some(input.parse::<Expr>()?)
                } else {
                    None
                };
                if input.peek(syn::Token![,]) {
                    input.parse::<syn::Token![,]>()?;
                }
                self.visit_expr(&value);
                self.scoped(|this| {
                    this.visit_pat(&pat);
                    this.bind(&pat);
                    if let Some(guard) = &guard {
                        this.condition(guard);
                    }
                });
                Ok(())
            }),
            "vec" => mac.parse_body_with(|input: ParseStream| {
                if input.is_empty() {
                    return Ok(());
                }
                let first: Expr = input.parse()?;
                self.visit_expr(&first);
                if input.peek(syn::Token![;]) {
                    input.parse::<syn::Token![;]>()?;
                    self.visit_expr(&input.parse::<Expr>()?);
                } else if input.peek(syn::Token![,]) {
                    input.parse::<syn::Token![,]>()?;
                    let rest = Punctuated::<Expr, syn::Token![,]>::parse_terminated(input)?;
                    for expr in &rest {
                        self.visit_expr(expr);
                    }
                }
                Ok(())
            }),
            _ => match format_arguments(mac) {
                Ok(Some(arguments)) => {
                    if macro_name == "debug_assert" {
                        self.checked.obligations.insert(
                            "Match debug_assertions across Rust and Rattle builds. A disabled debug assertion evaluates neither its condition nor its message arguments.".into(),
                        );
                    }
                    match macro_name.as_str() {
                        "write" | "writeln" => self.method("write_fmt".to_owned(), mac.span()),
                        "print" | "println" | "eprint" | "eprintln" => {
                            if self.total {
                                self.reject(
                                    "totality-io",
                                    "printing requires unconfined I/O and cannot be made total",
                                    mac.span(),
                                );
                            }
                        }
                        "format" | "format_args" => {}
                        _ => self.obligation(
                            "safety",
                            mac.span(),
                            "justify that explicit panic branches are unreachable",
                        ),
                    }
                    for capture in arguments.captures {
                        self.resolve_segments(
                            &[capture],
                            false,
                            Namespace::Value,
                            arguments.literal_span,
                        );
                    }
                    for expr in &arguments.expressions {
                        self.visit_expr(expr);
                    }
                    Ok(())
                }
                Ok(None) => {
                    self.reject("uncontrolled-macro", "the macro may inspect the build environment, panic differently or expand to unsupported code", mac.span());
                    return;
                }
                Err(error) => Err(error),
            },
        };
        if let Err(error) = parsed {
            self.reject(
                "macro-syntax",
                "the built-in macro arguments are outside the migration subset",
                error.span(),
            );
        }
    }
}

/// Check the balance of a single clause before embedding it in Rattle source.
/// The Rattle compiler provides the actual AnTT parse and proof judgment.
pub(super) fn validate_contract(contract: &str) -> Result<()> {
    if contract.trim().is_empty() {
        return Err(Diagnostic::new(
            "empty-contract",
            "an ensures clause needs a proposition",
        ));
    }
    let mut braces = Vec::new();
    let mut quoted = None;
    let mut escape = false;
    // Lexical constructs with delimiter treatment that differs from a plain
    // proposition are refused until the AnTT lexer can be shared.
    let mut characters = contract.char_indices().peekable();
    while let Some((offset, character)) = characters.next() {
        if let Some(close) = quoted {
            if matches!(character, '\n' | '\r') {
                return Err(Diagnostic::at(
                    "contract-token",
                    "quoted names and strings must stay on one line",
                    contract,
                    offset,
                ));
            }
            if escape {
                escape = false;
            } else if character == '\\' && close == '"' {
                escape = true;
            } else if character == close {
                quoted = None;
            }
            continue;
        }
        if matches!(character, '"' | '«') {
            quoted = Some(if character == '"' { '"' } else { '»' });
            continue;
        }
        if matches!(
            (character, characters.peek().map(|(_, next)| *next)),
            ('/', Some('/' | '*')) | ('-', Some('-' | '}')) | ('{', Some('-')) | ('b', Some('\''))
        ) || character.is_control() && !matches!(character, '\n' | '\r' | '\t')
        {
            return Err(Diagnostic::at(
                "contract-token",
                "comment, byte literal or control syntax is unsupported in an inline contract",
                contract,
                offset,
            ));
        }
        match character {
            '(' => braces.push(')'),
            '[' => braces.push(']'),
            '{' => braces.push('}'),
            ')' | ']' | '}' if braces.pop() != Some(character) => {
                return Err(Diagnostic::at(
                    "contract-delimiter",
                    "contract delimiters are unbalanced",
                    contract,
                    offset,
                ));
            }
            _ => {}
        }
    }
    if quoted.is_some() || !braces.is_empty() {
        return Err(Diagnostic::at(
            "contract-delimiter",
            "a contract string or delimiter is unclosed",
            contract,
            contract.len(),
        ));
    }
    Ok(())
}
