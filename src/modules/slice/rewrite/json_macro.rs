//! Lower only constructors for the pinned default serde_json data model.
//! Interpolation must not invoke an unknown Serialize implementation. Objects
//! evaluate every entry in order, even when the last of several equal keys wins.
use super::*;
use proc_macro2::TokenStream;
use syn::{Lit, LitStr, braced, bracketed};

#[derive(Clone, Copy)]
pub(super) enum Leaf {
    Text,
    Path,
    Paths,
    Bool,
    Signed,
    Unsigned,
    Tree,
    BorrowedTree,
    Array,
    Object,
    Bytes(usize),
}

fn integer(ty: &str) -> Option<Leaf> {
    match ty {
        "i8" | "i16" | "i32" | "i64" => Some(Leaf::Signed),
        "u8" | "u16" | "u32" | "u64" => Some(Leaf::Unsigned),
        _ => None,
    }
}

// Unsuffixed literals default to i32 inside the borrowed Serialize call.
// Check the source range before widening, including the signed minimum.
fn literal(n: &syn::LitInt, negative: bool) -> Option<Leaf> {
    let ty = match n.suffix() {
        "" => "i32",
        suffix => suffix,
    };
    let kind = integer(ty)?;
    let bits: u32 = ty[1..].parse().ok()?;
    let magnitude = n.base10_parse::<u128>().ok()?;
    let fits = match kind {
        Leaf::Signed => magnitude < (1u128 << (bits - 1)) + u128::from(negative),
        Leaf::Unsigned => !negative && magnitude < (1u128 << bits),
        _ => false,
    };
    fits.then_some(kind)
}

impl Leaf {
    fn wrap(self, value: &Expr) -> TokenStream {
        let tree = quote!(crate::CrabsdenJsonValue);
        match self {
            Self::Text => quote!(#tree::String(::std::string::String::from(#value))),
            // serde_json::json! unwraps to_value, which fails for non-UTF-8
            // paths. Never replace invalid bytes with U+FFFD.
            Self::Path => quote!(#tree::String(::std::string::String::from(
                ::std::path::Path::to_str(#value).expect("path contains invalid UTF-8 characters")
            ))),
            Self::Paths => {
                let path = Self::Path.wrap(&syn::parse_quote!(__crabsden_path));
                quote!({
                    let __crabsden_slice = #value;
                    let mut __crabsden_paths = ::std::vec::Vec::new();
                    for __crabsden_path in __crabsden_slice {
                        __crabsden_paths.push(#path);
                    }
                    #tree::Array(__crabsden_paths)
                })
            }
            Self::Bool => quote!(#tree::Bool(#value)),
            Self::Signed => {
                quote!(#tree::Number(crate::CrabsdenJsonNumber::from((#value) as ::std::primitive::i64)))
            }
            Self::Unsigned => {
                quote!(#tree::Number(crate::CrabsdenJsonNumber::from((#value) as ::std::primitive::u64)))
            }
            // json! borrows its interpolations, including non-Copy arguments.
            Self::Tree => quote!(::std::clone::Clone::clone(&#value)),
            Self::BorrowedTree => quote!(::std::clone::Clone::clone(#value)),
            Self::Array => quote!(#tree::Array(::std::clone::Clone::clone(&#value))),
            Self::Object => quote!(#tree::Object(::std::clone::Clone::clone(&#value))),
            Self::Bytes(len) => quote!({
                let __crabsden_bytes = &#value;
                let mut __crabsden_items = ::std::vec::Vec::with_capacity(#len);
                for __crabsden_byte in __crabsden_bytes {
                    __crabsden_items.push(#tree::Number(crate::CrabsdenJsonNumber::from(
                        *__crabsden_byte as ::std::primitive::u64)));
                }
                #tree::Array(__crabsden_items)
            }),
        }
    }
}

impl Rewriter<'_, '_> {
    // Both the declaration and any selected alias have already passed path
    // resolution. A bare Map or a same-named local type is insufficient.
    fn json_object(&self, ty: &Type) -> bool {
        self.closure.json
            && !self.local("String", false)
            && !self.index.bound(self.module, "String")
            && *ty
                == syn::parse_quote!(::std::collections::BTreeMap<String, crate::CrabsdenJsonValue>)
    }

    pub(super) fn record_json_local(&mut self, node: &syn::Local) {
        if node.attrs.is_empty()
            && let Some(init) = &node.init
            && init.diverge.is_none()
            && let Pat::Type(t) = &node.pat
            && t.attrs.is_empty()
            && let Some(key) = plain_binding(&t.pat)
            && self.json_object(&t.ty)
            && self.scope().values.contains(&key)
        {
            self.scope().json_parameters.insert(key, Leaf::Object);
        }
    }

    pub(super) fn record_json_parameter(&mut self, arg: &syn::PatType) {
        let Pat::Ident(binding) = arg.pat.as_ref() else {
            return;
        };
        if binding.by_ref.is_some()
            || binding.subpat.is_some()
            || !arg.attrs.is_empty()
            || !binding.attrs.is_empty()
        {
            return;
        }
        let builtin = |id: &str| !self.local(id, false) && !self.index.bound(self.module, id);
        // Inspect types *after* normal name resolution and Value substitution.
        let ty = arg.ty.as_ref();
        let kind = match ty {
            // Serde implements Serialize for arrays of length 0 through
            // 32. A larger array cannot stand in for a serializable slice.
            Type::Array(a) if builtin("u8") && *a.elem == syn::parse_quote!(u8) => {
                let Expr::Lit(syn::ExprLit {
                    lit: Lit::Int(n),
                    attrs,
                }) = &a.len
                else {
                    return;
                };
                if !attrs.is_empty() || !matches!(n.suffix(), "" | "usize") {
                    return;
                }
                n.base10_parse::<usize>()
                    .ok()
                    .filter(|len| *len <= 32)
                    .map(Leaf::Bytes)
            }
            Type::Reference(r)
                if self.closure.json
                    && r.mutability.is_none()
                    && *r.elem == syn::parse_quote!(crate::CrabsdenJsonValue) =>
            {
                Some(Leaf::BorrowedTree)
            }
            Type::Reference(r)
                if r.mutability.is_none() && *r.elem == syn::parse_quote!([&::std::path::Path]) =>
            {
                Some(Leaf::Paths)
            }
            Type::Reference(r)
                if r.mutability.is_none() && *r.elem == syn::parse_quote!(::std::path::Path) =>
            {
                Some(Leaf::Path)
            }
            Type::Reference(r)
                if r.mutability.is_none()
                    && builtin("str")
                    && matches!(&*r.elem, Type::Path(p) if p.qself.is_none() && p.path.is_ident("str")) =>
            {
                Some(Leaf::Text)
            }
            Type::Path(p) if p.qself.is_none() => {
                if let Some(id) = p.path.get_ident().map(name).filter(|id| builtin(id)) {
                    if id == "bool" {
                        Some(Leaf::Bool)
                    } else {
                        integer(&id)
                    }
                } else if self.json_object(ty) {
                    Some(Leaf::Object)
                } else if self.closure.json && *ty == syn::parse_quote!(crate::CrabsdenJsonValue) {
                    Some(Leaf::Tree)
                } else if self.closure.json
                    && builtin("Vec")
                    && *ty == syn::parse_quote!(Vec<crate::CrabsdenJsonValue>)
                {
                    Some(Leaf::Array)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(kind) = kind {
            self.scope()
                .json_parameters
                .insert(name(&binding.ident), kind);
        }
    }

    pub(super) fn json_constructor(&self, path: &Path) -> bool {
        if self.core_library || path.segments.iter().any(|s| !s.arguments.is_none()) {
            return false;
        }
        match path.segments.len() {
            1 if path.leading_colon.is_none() => {
                let key = name(&path.segments[0].ident);
                !self.local(&key, false)
                    && self
                        .index
                        .derive_import(self.module, &key)
                        .is_some_and(|import| {
                            matches!(import.path.as_slice(), [root, mac]
                        if root == "serde_json" && mac == "json")
                        })
            }
            2 => path.segments[0].ident == "serde_json" && path.segments[1].ident == "json",
            _ => false,
        }
    }

    pub(super) fn lower_json(&mut self, node: &syn::ExprMacro) -> Result<Expr> {
        if !node.attrs.is_empty()
            || self.local("serde_json", false)
            || [
                self.module,
                &self.module[..root_depth(self.module)].to_vec(),
            ]
            .iter()
            .any(|scope| self.index.shadowed_macro(scope, "serde_json"))
        {
            return Err(json::invalid());
        }
        let tokens = node
            .mac
            .parse_body_with(|input: ParseStream| self.json_value(input))
            .map_err(|_| {
                Diagnostic::new(
                    "uncontrolled-macro",
                    "unsupported JSON constructor or interpolation",
                )
            })?;
        self.closure.json = true;
        syn::parse2(tokens).map_err(|_| json::invalid())
    }

    fn json_value(&mut self, input: ParseStream) -> syn::Result<TokenStream> {
        if self.json_depth >= 24 {
            return Err(input.error("JSON nesting limit exceeded"));
        }
        self.json_depth += 1;
        let result = self.json_inner(input);
        self.json_depth -= 1;
        result
    }

    fn json_inner(&mut self, input: ParseStream) -> syn::Result<TokenStream> {
        let tree = quote!(crate::CrabsdenJsonValue);
        let object = input.peek(syn::token::Brace);
        if object || input.peek(syn::token::Bracket) {
            let body;
            if object {
                braced!(body in input);
            } else {
                bracketed!(body in input);
            }
            let mut entries = Vec::new();
            while !body.is_empty() {
                let entry = if object {
                    let key: LitStr = body.parse()?;
                    if !key.suffix().is_empty() {
                        return Err(body.error("invalid key"));
                    }
                    body.parse::<Token![:]>()?;
                    let value = self.json_value(&body)?;
                    quote!((::std::string::String::from(#key), #value))
                } else {
                    self.json_value(&body)?
                };
                entries.push(entry);
                if !body.is_empty() {
                    body.parse::<Token![,]>()?;
                }
            }
            return Ok(if object && entries.is_empty() {
                quote!(#tree::Object(::std::collections::BTreeMap::new()))
            } else if object {
                // Evaluate the source expressions outside the generated
                // bindings' scope, then insert in order. Collecting a map
                // from an array need not retain the last duplicate.
                quote!({
                    let __crabsden_entries = [#(#entries),*];
                    let mut __crabsden_map = ::std::collections::BTreeMap::new();
                    for (__crabsden_key, __crabsden_value) in __crabsden_entries {
                        let _ = __crabsden_map.insert(__crabsden_key, __crabsden_value);
                    }
                    #tree::Object(__crabsden_map)
                })
            } else {
                quote!(#tree::Array(::std::vec::Vec::from([#(#entries),*])))
            });
        }
        let mut expr: Expr = input.parse()?;
        let kind = match &expr {
            Expr::Lit(x) if x.attrs.is_empty() => match &x.lit {
                Lit::Bool(_) => Some(Leaf::Bool),
                Lit::Str(s) if s.suffix().is_empty() => Some(Leaf::Text),
                Lit::Int(n) => literal(n, false),
                _ => None,
            },
            Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op, syn::UnOp::Neg(_)) => {
                match &*u.expr {
                    Expr::Lit(syn::ExprLit {
                        lit: Lit::Int(n),
                        attrs,
                    }) if attrs.is_empty() => literal(n, true),
                    _ => None,
                }
            }
            Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() => {
                let id = p
                    .path
                    .get_ident()
                    .ok_or_else(|| input.error("expected a binding"))?;
                if id == "null" {
                    return Ok(quote!(#tree::Null));
                }
                let key = name(id);
                self.json_binding(&key)
            }
            Expr::Macro(m) if m.attrs.is_empty() && self.json_constructor(&m.mac.path) => {
                self.visit_expr_mut(&mut expr);
                return Ok(quote!(#expr));
            }
            Expr::Macro(m) if m.attrs.is_empty() && m.mac.path.is_ident("format") => {
                self.visit_expr_mut(&mut expr);
                // serde_json serializes a borrowed string into fresh storage.
                return Ok(quote!(#tree::String(::std::string::String::from((#expr).as_str()))));
            }
            _ => None,
        };
        kind.map(|kind| kind.wrap(&expr))
            .ok_or_else(|| input.error("unsupported JSON interpolation"))
    }

    pub(super) fn json_binding(&self, key: &str) -> Option<Leaf> {
        self.scopes
            .iter()
            .rev()
            .find(|scope| scope.values.contains(key) || scope.items.has_value(key))
            .and_then(|scope| scope.json_parameters.get(key))
            .copied()
    }

    // Take the input type from the resolved slice, never from the spelling
    // of an iterator variable. Keep the pattern and body in their own scope.
    pub(super) fn visit_json_map(&mut self, call: &mut syn::ExprMethodCall) -> bool {
        let Some(binding) = self.path_map(call) else {
            return false;
        };
        self.visit_expr_mut(&mut call.receiver);
        let Expr::Closure(f) = &mut call.args[0] else {
            unreachable!()
        };
        self.visit_json_callback(f, &[binding], Leaf::Path);
        true
    }

    fn visit_json_callback(&mut self, f: &mut syn::ExprClosure, bindings: &[String], leaf: Leaf) {
        self.scoped(|this| {
            for input in &mut f.inputs {
                this.visit_pat_mut(input);
            }
            let scope = this.scope();
            for key in bindings {
                if scope.values.contains(key) {
                    scope.json_parameters.insert(key.clone(), leaf);
                }
            }
            this.visit_expr_mut(&mut f.body);
        });
    }

    pub(super) fn visit_text_callback(&mut self, pat: &Pat, init: &mut syn::LocalInit) -> bool {
        let Expr::Closure(f) = &mut *init.expr else {
            return false;
        };
        if init.diverge.is_some() || !plain_closure(f) || f.inputs.is_empty() {
            return false;
        }
        let Some(binding) = plain_binding(pat) else {
            return false;
        };
        let Some(args) = f
            .inputs
            .iter()
            .map(plain_binding)
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        if !self
            .json_text_calls
            .get_or_init(|| literal_calls(self.original))
            .contains(&(binding, args.len()))
        {
            return false;
        }
        self.visit_json_callback(f, &args, Leaf::Text);
        true
    }

    fn path_map(&self, call: &syn::ExprMethodCall) -> Option<String> {
        if call.method != "map"
            || !call.attrs.is_empty()
            || call.turbofish.is_some()
            || call.args.len() != 1
        {
            return None;
        }
        let Expr::Closure(f) = &call.args[0] else {
            return None;
        };
        if f.inputs.len() != 1 || !plain_closure(f) {
            return None;
        }
        let mut pat = &f.inputs[0];
        let mut source = &*call.receiver;
        if let Some(iter) = receiver(source, "enumerate") {
            let Pat::Tuple(t) = pat else { return None };
            if t.elems.len() != 2 || !t.attrs.is_empty() {
                return None;
            }
            pat = &t.elems[1];
            source = iter;
        }
        let Expr::Path(p) = receiver(source, "iter")? else {
            return None;
        };
        if self.scopes.iter().any(|scope| scope.block_traits)
            || !p.attrs.is_empty()
            || p.qself.is_some()
            || !matches!(
                self.json_binding(&name(p.path.get_ident()?)),
                Some(Leaf::Paths)
            )
        {
            return None;
        }
        plain_binding(pat)
    }

    // A type-erased collect is only a tree array when its element expression
    // is itself a checked JSON constructor. Recheck all paths as usual.
    pub(super) fn collected_json(&self, node: &syn::Local) -> Option<String> {
        let init = node.init.as_ref()?;
        let Expr::MethodCall(collect) = &*init.expr else {
            return None;
        };
        if !node.attrs.is_empty()
            || init.diverge.is_some()
            || !collect.attrs.is_empty()
            || collect.method != "collect"
            || !collect.args.is_empty()
            || self.local("Vec", false)
            || self.index.bound(self.module, "Vec")
            || collect.turbofish != Some(syn::parse_quote!(::<Vec<_>>))
        {
            return None;
        }
        let Expr::MethodCall(map) = &*collect.receiver else {
            return None;
        };
        self.path_map(map)?;
        let Expr::Closure(f) = &map.args[0] else {
            return None;
        };
        let tail = match &*f.body {
            Expr::Block(b) if b.attrs.is_empty() && b.label.is_none() => {
                let [syn::Stmt::Expr(expr, None)] = &b.block.stmts[..] else {
                    return None;
                };
                expr
            }
            expr => expr,
        };
        let Expr::Macro(m) = tail else { return None };
        if !self.json_constructor(&m.mac.path) {
            return None;
        }
        plain_binding(&node.pat)
    }
}

fn receiver<'a>(expr: &'a Expr, method: &str) -> Option<&'a Expr> {
    let Expr::MethodCall(call) = expr else {
        return None;
    };
    (call.method == method
        && call.attrs.is_empty()
        && call.turbofish.is_none()
        && call.args.is_empty())
    .then_some(&call.receiver)
}

fn plain_binding(pat: &Pat) -> Option<String> {
    let Pat::Ident(id) = pat else { return None };
    (id.attrs.is_empty() && id.subpat.is_none() && id.by_ref.is_none() && id.mutability.is_none())
        .then(|| name(&id.ident))
}

fn plain_closure(f: &syn::ExprClosure) -> bool {
    f.attrs.is_empty()
        && f.lifetimes.is_none()
        && f.constness.is_none()
        && f.movability.is_none()
        && f.asyncness.is_none()
        && matches!(f.output, syn::ReturnType::Default)
}

// Constrain an untyped local closure only when every use is a direct call
// with string literals. Count tokens too, so another binding, a function
// value, a field or an opaque macro containing the identifier disqualifies it.
fn literal_calls(item: &Item) -> BTreeSet<(String, usize)> {
    #[derive(Default)]
    struct Calls {
        counts: BTreeMap<(String, usize), usize>,
        in_vec: bool,
    }
    impl<'ast> Visit<'ast> for Calls {
        fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
            if let Expr::Path(p) = &*call.func
                && p.qself.is_none()
                && p.attrs.is_empty()
                && let Some(id) = p.path.get_ident()
                && !call.args.is_empty()
                && call.args.iter().all(|e| {
                    matches!(e, Expr::Lit(x) if x.attrs.is_empty()
                    && matches!(&x.lit, Lit::Str(s) if s.suffix().is_empty()))
                })
            {
                *self.counts.entry((name(id), call.args.len())).or_default() += 1;
            }
            syn::visit::visit_expr_call(self, call);
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            if !self.in_vec
                && mac.path.is_ident("vec")
                && let Ok(args) =
                    mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
            {
                self.in_vec = true;
                for arg in &args {
                    self.visit_expr(arg);
                }
                self.in_vec = false;
            }
        }
    }
    let mut calls = Calls::default();
    calls.visit_item(item);
    if calls.counts.is_empty() {
        return BTreeSet::new();
    }
    let mut occurrences = BTreeMap::<String, usize>::new();
    let mut stack = vec![item.to_token_stream()];
    while let Some(stream) = stack.pop() {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Group(g) => stack.push(g.stream()),
                proc_macro2::TokenTree::Ident(id) => {
                    *occurrences.entry(name(&id)).or_default() += 1
                }
                _ => {}
            }
        }
    }
    calls
        .counts
        .into_iter()
        .filter_map(|(key, count)| (occurrences.get(&key.0) == Some(&(count + 1))).then_some(key))
        .collect()
}
