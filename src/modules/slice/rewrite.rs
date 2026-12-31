use super::*;
pub(super) mod cargo;
mod decoder;
mod directory;
mod glob;
mod json_macro;
mod json_operation;
use quote::quote;
use syn::{
    Expr, GenericParam, Ident, Pat, Path, PathArguments, PathSegment, Token, Visibility,
    parse::ParseStream,
    punctuated::Punctuated,
    visit_mut::{self, VisitMut},
};

#[derive(Default)]
struct Scope {
    directory: BTreeMap<String, Ident>,
    types: BTreeSet<String>,
    values: BTreeSet<String>,
    strings: BTreeSet<String>,
    decoders: BTreeSet<String>,
    encoders: BTreeSet<String>,
    block_traits: bool,
    variants: Option<glob::Variants>,
    json_parameters: BTreeMap<String, json_macro::Leaf>,
    impl_subject: Option<Id>,
    items: forward::validate::BlockItems,
}

pub(super) struct Rewriter<'a, 'g> {
    index: &'a Index<'g>,
    module: &'a ModuleId,
    core_library: bool,
    closure: &'a mut Closure,
    scopes: Vec<Scope>,
    original: &'a Item,
    subject: Option<Id>,
    receiver: Option<Receiver>,
    outer_impl: bool,
    json_depth: usize,
    json_argument: Option<String>,
    json_text_calls: std::cell::OnceCell<BTreeSet<(String, usize)>>,
    error: Option<Diagnostic>,
}

// A byte string or literal range cannot name a user struct. Its contains
// method must not make an unrelated private inherent method reachable.
// Other expressions keep the normal conservative dispatch checks.
fn literal_membership(call: &syn::ExprMethodCall) -> bool {
    if call.method != "contains" || call.args.len() != 1 || call.turbofish.is_some() {
        return false;
    }
    let mut expr = call.receiver.as_ref();
    while let Expr::Paren(p) = expr {
        expr = &p.expr;
    }
    match expr {
        Expr::Lit(l) => matches!(l.lit, syn::Lit::ByteStr(_) | syn::Lit::Str(_)),
        Expr::Range(range) => {
            let Some((Expr::Lit(start), Expr::Lit(end))) =
                range.start.as_deref().zip(range.end.as_deref())
            else {
                return false;
            };
            matches!(
                (&start.lit, &end.lit),
                (syn::Lit::Byte(_), syn::Lit::Byte(_))
                    | (syn::Lit::Char(_), syn::Lit::Char(_))
                    | (syn::Lit::Int(_), syn::Lit::Int(_))
            )
        }
        _ => false,
    }
}

impl<'a, 'g> Rewriter<'a, 'g> {
    pub fn new(index: &'a Index<'g>, id: &'a Id, closure: &'a mut Closure) -> Self {
        Self {
            index,
            module: &id.0,
            core_library: index.core_library(&id.0),
            original: index.item(id),
            closure,
            scopes: vec![Scope::default()],
            subject: None,
            receiver: None,
            outer_impl: false,
            json_depth: 0,
            json_argument: None,
            json_text_calls: Default::default(),
            error: None,
        }
    }

    pub fn finish(self) -> Result<()> {
        if self.json_argument.is_some()
            && !self.closure.json_operations.contains("serialize_argument")
        {
            return Err(json::invalid());
        }
        self.error.map_or(Ok(()), Err)
    }

    fn attempt(&mut self, f: impl FnOnce(&mut Self) -> Result<()>) {
        if self.error.is_none() {
            self.error = f(self).err().or_else(|| self.error.take());
        }
    }

    fn scoped(&mut self, f: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope::default());
        f(self);
        self.scopes.pop();
    }

    fn scope(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("root scope")
    }

    // Only top-level impls with a concrete nominal subject. The normal
    // visitor independently resolves and retains the original type path.
    fn resolve_subject(&self) -> Option<Id> {
        let Item::Impl(i) = self.original else {
            return None;
        };
        let Type::Path(ty) = &*i.self_ty else {
            return None;
        };
        if self.scopes.len() != 1
            || !i.generics.params.is_empty()
            || ty.qself.is_some()
            || ty.path.segments.iter().any(|s| !s.arguments.is_none())
        {
            return None;
        }
        self.struct_path(&ty.path)
    }

    fn struct_path(&self, path: &Path) -> Option<Id> {
        if path.is_ident("Self") {
            return self.subject.clone();
        }
        let parts: Vec<_> = path.segments.iter().map(|s| s.ident.clone()).collect();
        if path.leading_colon.is_none() && self.local(&name(parts.first()?), false) {
            return None;
        }
        let found = self
            .index
            .find(
                self.module,
                &parts,
                path.leading_colon.is_some(),
                &mut BTreeSet::new(),
            )
            .ok()?;
        match found.target {
            Target::Item(id)
                if found.path.len() == 1 && matches!(self.index.item(&id), Item::Struct(_)) =>
            {
                Some(id)
            }
            _ => None,
        }
    }

    fn struct_expression(&self, node: &syn::ExprStruct) -> Option<Id> {
        if node.qself.is_some() {
            return None;
        }
        self.struct_path(&node.path)
    }

    fn direct_field(&self, expr: &syn::ExprField) -> Option<Result<()>> {
        if let Expr::Struct(literal) = &*expr.base {
            return self.field_visibility(&self.struct_expression(literal)?, &expr.member);
        }
        let receiver = self.receiver?;
        let id = self.subject.as_ref()?;
        if let (Expr::MethodCall(call), syn::Member::Unnamed(n)) = (&*expr.base, &expr.member) {
            // Look at the unsliced impl: dependency discovery can reopen it
            // later in the worklist. Visiting the call below retains the method.
            let Item::Impl(i) = self.original else {
                return None;
            };
            if i.trait_.is_none()
                && i.generics.where_clause.is_none()
                && is_self(&call.receiver)
                && call.args.is_empty()
                && call.turbofish.is_none()
                && i.items
                    .iter()
                    .any(|member| receiver.returns_tuple(member, &call.method, n.index))
            {
                return Some(Ok(()));
            }
        }
        if !is_self(&expr.base) {
            return None;
        }
        self.field_visibility(id, &expr.member)
    }

    fn field_visibility(&self, id: &Id, member: &syn::Member) -> Option<Result<()>> {
        let Item::Struct(s) = self.index.item(id) else {
            return None;
        };
        let field = match (&s.fields, member) {
            (syn::Fields::Named(fields), syn::Member::Named(label)) => fields
                .named
                .iter()
                .find(|f| f.ident.as_ref().is_some_and(|id| name(id) == name(label)))?,
            (syn::Fields::Unnamed(fields), syn::Member::Unnamed(n)) => {
                fields.unnamed.iter().nth(n.index as usize)?
            }
            _ => return None,
        };
        Some(lookup::visible(&field.vis, &id.0, self.module))
    }

    fn string_source(&self, expr: &Expr) -> bool {
        forward::validate::string_source(expr, |id| {
            self.scopes
                .iter()
                .rev()
                .find(|s| s.values.contains(id) || s.items.has_value(id))
                .is_some_and(|s| s.strings.contains(id))
        })
    }

    fn local(&self, key: &str, value: bool) -> bool {
        self.scopes.iter().rev().any(|scope| {
            if value {
                scope.values.contains(key) || scope.items.has_value(key)
            } else {
                scope.types.contains(key) || scope.items.types.contains(key)
            }
        })
    }

    fn member(&mut self, key: String) -> Result<()> {
        self.associated(key, MemberOwner::Unknown)
    }

    fn associated(&mut self, key: String, owner: MemberOwner) -> Result<()> {
        if self.core_library && matches!(key.as_str(), "to_string" | "to_owned") {
            return Err(prelude_error());
        }
        self.index.extensions(
            self.module,
            &key,
            self.scopes.iter().any(|s| s.items.unix_extension(&key)),
            &mut self.closure.modules,
            &mut self.closure.imports,
        )?;
        self.closure
            .callers
            .entry(key.clone())
            .or_default()
            .entry(self.module.clone())
            .or_default()
            .insert(owner);
        self.closure.members.insert(key);
        Ok(())
    }

    fn check_constructor(&self, id: &Id) -> Result<()> {
        if let Item::Struct(s) = self.index.item(id)
            && let syn::Fields::Unnamed(fields) = &s.fields
        {
            for field in &fields.unnamed {
                lookup::visible(&field.vis, &id.0, self.module)?;
            }
        }
        Ok(())
    }

    fn path(&mut self, path: &mut Path, value: bool, qself: &mut Option<syn::QSelf>) -> Result<()> {
        self.qualify_directory(path)?;
        self.qualify_variant(path, qself.is_some())?;
        for segment in &mut path.segments {
            self.visit_path_arguments_mut(&mut segment.arguments);
        }
        if let Some(q) = qself {
            self.visit_type_mut(&mut q.ty);
            if q.position == 0 {
                return self.member(name(&path.segments.last().ok_or_else(malformed)?.ident));
            }
        }
        let parts: Vec<_> = path.segments.iter().map(|s| s.ident.clone()).collect();
        let first = name(parts.first().ok_or_else(malformed)?);
        if path.leading_colon.is_none() {
            if first == "Self"
                && value
                && parts.len() == 1
                && let Some(subject) = self
                    .scopes
                    .iter()
                    .rev()
                    .find_map(|s| s.impl_subject.as_ref())
            {
                self.check_constructor(subject)?;
            }
            if first == "Self"
                || (first == "self" && parts.len() == 1)
                || self.local(&first, value && parts.len() == 1)
            {
                if parts.len() > 1 {
                    let subject = if first == "Self"
                        && self.outer_impl
                        && parts.len() == 2
                        && qself.is_none()
                    {
                        self.subject.clone().map(MemberOwner::Declaration)
                    } else {
                        None
                    };
                    self.associated(
                        name(parts.last().expect("path segment")),
                        subject.unwrap_or(MemberOwner::Unknown),
                    )?;
                }
                return Ok(());
            }
            if !self.index.bound(self.module, &first) && forward::validate::prelude(&first) {
                if self.core_library
                    && matches!(
                        first.as_str(),
                        "Box" | "Vec" | "String" | "ToOwned" | "ToString"
                    )
                {
                    return Err(prelude_error());
                }
                if self.closure.qualify_result
                    && first == "Result"
                    && !value
                    && parts.len() == 1
                    && qself.is_none()
                {
                    *path = syn::parse_quote!(::core::result::#path);
                    return Ok(());
                }
                if parts.len() > 1 {
                    let owner = if parts.len() == 2
                        && qself.is_none()
                        && matches!(
                            first.as_str(),
                            "Vec" | "Box" | "String" | "Option" | "Result"
                        ) {
                        MemberOwner::Prelude
                    } else {
                        MemberOwner::Unknown
                    };
                    self.associated(name(parts.last().expect("path segment")), owner)?;
                }
                self.closure.prelude.insert(first);
                return Ok(());
            }
        }
        if value && qself.is_none() && sha256::constructor(self.index, self.module, path) {
            self.closure.sha256.insert(self.module.clone());
            let member = &parts[1];
            *path = syn::parse_quote!(crate::__CrabsdenSha256::#member);
            return Ok(());
        }
        let mut found = self.index.find(
            self.module,
            &parts,
            path.leading_colon.is_some(),
            &mut self.closure.modules,
        )?;
        let mut replacement: Vec<PathSegment> = match found.target {
            Target::Module(_) => return Err(malformed()),
            Target::Item(id) => {
                path.leading_colon = None;
                if found.path.len() > 1 {
                    let owner = if found.path.len() == 2
                        && qself.is_none()
                        && matches!(self.index.item(&id), Item::Struct(_) | Item::Enum(_))
                    {
                        MemberOwner::Declaration(id.clone())
                    } else {
                        MemberOwner::Unknown
                    };
                    self.associated(name(found.path.last().expect("path segment")), owner)?;
                } else if value {
                    self.check_constructor(&id)?;
                }
                if let Some(replacement) = self.closure.renames.get(&id) {
                    found.path[0] = replacement.clone();
                }
                self.closure.pending.insert(id);
                vec![syn::parse_quote!(crate)]
            }
            Target::Standard => {
                if unwind::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    if !value
                        || qself.is_some()
                        || self.index.core_library(self.module)
                        || self.index.bound(self.module, "std")
                        || self
                            .index
                            .bound(&self.module[..root_depth(self.module)].to_vec(), "std")
                        || path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(unwind::invalid());
                    }
                    self.closure.unwind = true;
                }
                if zip::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    let root = self.module[..root_depth(self.module)].to_vec();
                    if !value
                        || qself.is_some()
                        || self.index.core_library(self.module)
                        || self.index.shadowed_macro(self.module, "zip")
                        || self.index.shadowed_macro(&root, "zip")
                        || path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(zip::invalid());
                    }
                    self.closure.zip = true;
                }
                if png::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    let root = self.module[..root_depth(self.module)].to_vec();
                    if !value
                        || qself.is_some()
                        || self.index.core_library(self.module)
                        || self.index.png_shadowed(self.module)
                        || self.index.png_shadowed(&root)
                        || path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(png::invalid());
                    }
                    self.closure.png = true;
                }
                if filesystem::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    let root = self.module[..root_depth(self.module)].to_vec();
                    if qself.is_some()
                        || self.index.core_library(self.module)
                        || self.index.bound(self.module, "rustix")
                        || self.index.bound(&root, "rustix")
                        || self.index.shadowed_macro(self.module, "rustix")
                        || self.index.shadowed_macro(&root, "rustix")
                        || path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(filesystem::invalid());
                    }
                    self.closure.filesystem = true;
                }
                if compression::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    if !value
                        || qself.is_some()
                        || self.index.bound(self.module, "flate2")
                        || self.index.shadowed_macro(self.module, "flate2")
                        || self.index.shadowed_macro(
                            &self.module[..root_depth(self.module)].to_vec(),
                            "flate2",
                        )
                        || self
                            .index
                            .bound(&self.module[..root_depth(self.module)].to_vec(), "flate2")
                        || self.index.core_library(self.module)
                        || path.segments.iter().any(|s| !s.arguments.is_none())
                    {
                        return Err(compression::invalid());
                    }
                    self.closure.compression = true;
                }
                if let [root, module, ty, method] = found.path.as_slice()
                    && root == "std"
                    && ((module == "fs" && ty == "Permissions" && method == "from_mode")
                        || (module == "ffi" && ty == "OsString" && method == "from_vec"))
                {
                    // Unix trait constructors require the exact import at the call site.
                    self.member(name(method))?;
                }
                if json::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    if qself.is_some()
                        || (found.path[1] == "Map"
                            && (value
                                || self.local("String", false)
                                || self.index.bound(self.module, "String")))
                    {
                        return Err(json::invalid());
                    }
                    json::rewrite(self.index, self.module, path, &found.path)?;
                    if found.path.get(2).is_some_and(|id| id == "take") {
                        self.closure.json_operations.insert("take".into());
                    }
                    self.closure.json = true;
                    return Ok(());
                }
                if crate::process::path(&found.path.iter().map(name).collect::<Vec<_>>()) {
                    if self.index.bound(self.module, "std")
                        || self
                            .index
                            .bound(&self.module[..root_depth(self.module)].to_vec(), "std")
                        || qself.is_some()
                    {
                        return Err(Diagnostic::new(
                            "process-host",
                            "a command host requires an unshadowed standard library path",
                        ));
                    }
                    self.closure.process = true;
                }
                path.leading_colon = Some(Default::default());
                vec![]
            }
        };
        // Keep the entire associated suffix, including generic arguments.
        // An imported alias may stand for several segments, e.g. E::Variant.
        let removed = found.removed;
        let shared = parts.len() - removed;
        if path
            .segments
            .iter()
            .take(removed)
            .any(|s| !matches!(s.arguments, PathArguments::None))
        {
            return Err(malformed());
        }
        let added = (replacement.len() + found.path.len())
            .checked_sub(shared)
            .ok_or_else(malformed)?;
        if let Some(q) = qself {
            q.position = q.position.checked_sub(removed).ok_or_else(malformed)? + added;
        }
        replacement.extend(found.path.into_iter().map(PathSegment::from));
        for (segment, original) in replacement
            .iter_mut()
            .rev()
            .zip(path.segments.iter().rev())
            .take(shared)
        {
            segment.arguments = original.arguments.clone();
        }
        path.segments = replacement.into_iter().collect();
        Ok(())
    }

    fn pattern(&mut self, pat: &mut Pat) -> Result<()> {
        if self.variant_pattern(pat)? {
            return Ok(());
        }
        let Pat::Ident(binding) = pat else {
            return Ok(());
        };
        let key = name(&binding.ident);
        if binding.by_ref.is_none() && binding.mutability.is_none() && binding.subpat.is_none() {
            if self
                .scopes
                .iter()
                .any(|scope| scope.items.constants.contains(&key))
            {
                return Ok(());
            }
            if self.index.bound(self.module, &key) {
                let found = self.index.find(
                    self.module,
                    std::slice::from_ref(&binding.ident),
                    false,
                    &mut self.closure.modules,
                )?;
                let constant = match found.target {
                    Target::Item(ref id) => {
                        matches!(
                            self.index.item(id),
                            Item::Const(_)
                                | Item::Struct(syn::ItemStruct {
                                    fields: syn::Fields::Unit,
                                    ..
                                })
                        ) || found.path.len() > 1
                    }
                    Target::Standard => key.chars().next().is_some_and(char::is_uppercase),
                    _ => false,
                };
                if constant {
                    let ident = binding.ident.clone();
                    *pat = Pat::Path(syn::ExprPath {
                        attrs: binding.attrs.clone(),
                        qself: None,
                        path: ident.into(),
                    });
                    return Ok(());
                }
            } else if key == "None" {
                self.closure.prelude.insert(key);
                return Ok(());
            }
        }
        self.scope().strings.remove(&key);
        self.scope().decoders.remove(&key);
        self.scope().encoders.remove(&key);
        self.scope().json_parameters.remove(&key);
        self.scope().values.insert(key.clone());
        self.closure.bindings.insert(key);
        Ok(())
    }

    fn macro_body(&mut self, mac: &mut syn::Macro) -> Result<()> {
        let first = name(&mac.path.segments.first().ok_or_else(malformed)?.ident);
        if mac.path.leading_colon.is_none() && self.index.shadowed_macro(self.module, &first) {
            return Err(Diagnostic::new(
                "uncontrolled-macro",
                "a local declaration can shadow this macro",
            ));
        }
        let kind = name(&mac.path.segments.last().ok_or_else(malformed)?.ident);
        if self.core_library
            && (first == "std"
                || !matches!(
                    kind.as_str(),
                    "assert"
                        | "assert_eq"
                        | "assert_ne"
                        | "matches"
                        | "panic"
                        | "unreachable"
                        | "write"
                        | "writeln"
                ))
        {
            return Err(prelude_error());
        }
        let syntax = |_| Diagnostic::new("macro-syntax", "unsupported built-in macro arguments");
        if let Some(parsed) = forward::validate::format_arguments(mac).map_err(syntax)? {
            // Both macros dispatch through a method not spelled in the input.
            if matches!(kind.as_str(), "write" | "writeln") {
                self.member("write_fmt".to_owned())?;
            }
            for capture in parsed.captures {
                if self.local(&capture, true) {
                    continue;
                }
                let ident = syn::parse_str::<Ident>(&capture).map_err(syntax)?;
                let found =
                    self.index
                        .find(self.module, &[ident], false, &mut self.closure.modules)?;
                if let Target::Item(id) = found.target
                    && found.path.len() == 1
                    && name(&found.path[0]) == capture
                    && !self.closure.renames.contains_key(&id)
                {
                    self.closure.pending.insert(id);
                } else {
                    return Err(Diagnostic::new(
                        "format-capture",
                        "cannot flatten an implicit format alias",
                    ));
                }
            }
            let mut args = mac
                .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
                .map_err(syntax)?;
            let prefix = match kind.as_str() {
                "assert" | "debug_assert" | "write" | "writeln" => 1,
                "assert_eq" | "assert_ne" => 2,
                _ => 0,
            };
            for (n, expr) in args.iter_mut().enumerate() {
                if n > prefix
                    && let Expr::Assign(assign) = expr
                    && matches!(assign.left.as_ref(), Expr::Path(p) if p.path.get_ident().is_some())
                {
                    self.visit_expr_mut(&mut assign.right);
                } else {
                    self.visit_expr_mut(expr);
                }
            }
            mac.tokens = quote!(#args);
        } else if kind == "matches" {
            mac.tokens = mac
                .parse_body_with(|input: ParseStream| {
                    let mut value: Expr = input.parse()?;
                    self.visit_expr_mut(&mut value);
                    input.parse::<Token![,]>()?;
                    let mut pat = Pat::parse_multi_with_leading_vert(input)?;
                    let mut guard = None;
                    if input.peek(Token![if]) {
                        input.parse::<Token![if]>()?;
                        guard = Some(input.parse::<Expr>()?);
                    }
                    let comma = input.parse::<Option<Token![,]>>()?;
                    self.scoped(|this| {
                        this.visit_pat_mut(&mut pat);
                        if let Some(expr) = &mut guard {
                            this.visit_expr_mut(expr);
                        }
                    });
                    let guard = guard.map(|expr| quote!(if #expr));
                    Ok(quote!(#value, #pat #guard #comma))
                })
                .map_err(syntax)?;
        } else if kind == "vec" {
            let tokens = &mac.tokens;
            let mut array: Expr = syn::parse2(quote!([#tokens])).map_err(syntax)?;
            self.visit_expr_mut(&mut array);
            match array {
                Expr::Array(a) => {
                    mac.tokens = a.elems.into_token_stream();
                }
                Expr::Repeat(a) => {
                    let value = a.expr;
                    let len = a.len;
                    mac.tokens = quote!(#value;#len);
                }
                _ => return Err(malformed()),
            }
        } else {
            return Err(Diagnostic::new(
                "uncontrolled-macro",
                "macro arguments cannot be resolved statically",
            ));
        }
        Ok(())
    }
}

fn malformed() -> Diagnostic {
    Diagnostic::new(
        "module-path",
        "this path cannot be flattened without changing its meaning",
    )
}

fn is_self(expr: &Expr) -> bool {
    matches!(expr, Expr::Path(p) if p.qself.is_none() && p.path.is_ident("self"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Value,
    Shared,
    Mutable,
}

impl Receiver {
    fn of(item: &syn::ImplItem) -> Option<Self> {
        let syn::ImplItem::Fn(f) = item else {
            return None;
        };
        let r = f.sig.receiver()?;
        if r.colon_token.is_some() {
            None
        } else if r.reference.is_none() {
            Some(Self::Value)
        } else if r.mutability.is_some() {
            Some(Self::Mutable)
        } else {
            Some(Self::Shared)
        }
    }

    // Rust searches an exact inherent receiver before trait methods. Do not
    // assume this for a method requiring autoref, reborrow or dereference.
    fn returns_tuple(self, item: &syn::ImplItem, method: &Ident, index: u32) -> bool {
        let syn::ImplItem::Fn(f) = item else {
            return false;
        };
        name(&f.sig.ident) == name(method)
            && Self::of(item) == Some(self)
            && f.attrs.iter().all(|a| a.path().is_ident("doc"))
            && f.sig.asyncness.is_none()
            && f.sig.inputs.len() == 1
            && f.sig.generics.params.is_empty()
            && f.sig.generics.where_clause.is_none()
            && matches!(&f.sig.output, syn::ReturnType::Type(_, ty)
                if matches!(&**ty, Type::Tuple(t) if (index as usize) < t.elems.len()))
    }
}

impl VisitMut for Rewriter<'_, '_> {
    fn visit_item_impl_mut(&mut self, item: &mut syn::ItemImpl) {
        // Resolve an impl's original type before rewriting imports. Self(...)
        // must obey the same field privacy as an explicit constructor.
        if let Type::Path(ty) = item.self_ty.as_ref() {
            self.attempt(|this| {
                let parts: Vec<_> = ty.path.segments.iter().map(|s| s.ident.clone()).collect();
                let found = this.index.find(
                    this.module,
                    &parts,
                    ty.path.leading_colon.is_some(),
                    &mut this.closure.modules,
                )?;
                if let Target::Item(subject) = found.target {
                    this.scope().impl_subject = Some(subject);
                }
                Ok(())
            });
        }
        visit_mut::visit_item_impl_mut(self, item);
    }

    fn visit_item_mut(&mut self, item: &mut Item) {
        // A nested item's parameters and generic bindings must not escape
        // to later statements or to the next declaration in the block.
        let outer = self.subject.take();
        let prior = self.outer_impl;
        self.outer_impl = self.scopes.len() == 1 && matches!(item, Item::Impl(_));
        self.subject = self.resolve_subject();
        self.scoped(|this| visit_mut::visit_item_mut(this, item));
        self.subject = outer;
        self.outer_impl = prior;
    }

    fn visit_expr_field_mut(&mut self, expr: &mut syn::ExprField) {
        // A known field cannot refer to an unrelated struct's namesake.
        // Missing fields might use Deref, so keep the broad check.
        if let Some(result) = self.direct_field(expr) {
            self.attempt(|_| result);
            for attr in &mut expr.attrs {
                self.visit_attribute_mut(attr);
            }
            self.visit_expr_mut(&mut expr.base);
        } else {
            visit_mut::visit_expr_field_mut(self, expr);
        }
    }

    fn visit_member_mut(&mut self, member: &mut syn::Member) {
        let label = match member {
            syn::Member::Named(ident) => name(ident),
            syn::Member::Unnamed(index) => index.index.to_string(),
        };
        self.closure
            .fields
            .entry(label)
            .or_default()
            .insert(self.module.clone());
    }

    fn visit_attribute_mut(&mut self, attr: &mut syn::Attribute) {
        // Cargo builds the linked library without the test crate's cfg(test).
        if root_depth(self.module) > 0
            && (attr.path().is_ident("cfg")
                || attr.path().is_ident("cfg_attr")
                || attr.path().is_ident("test"))
        {
            self.error = Some(Diagnostic::new(
                "conditional-compilation",
                "a test-dependent library declaration cannot be moved into the harness",
            ));
        }
        // Attribute paths are not ordinary type/value references. Leave the
        // full attribute for the forward validator, including cfg and derives.
        if forward::validate::formatter_skip(attr)
            && self.index.shadowed_macro(self.module, "rustfmt")
        {
            self.error = Some(Diagnostic::new(
                "unsupported-attribute",
                "the formatter tool may be shadowed in its original module",
            ));
        }
        if attr
            .path()
            .get_ident()
            .is_some_and(|id| name(id) == "derive")
        {
            self.attempt(|this| {
                let names = forward::validate::standard_derives(attr).ok_or_else(|| {
                    Diagnostic::new(
                        "unsupported-derive",
                        "only supported standard derives can be retained without macro expansion",
                    )
                })?;
                // Ordinary type and value declarations do not bind macros.
                if this.index.shadowed_attribute(this.module, "derive")
                    || names
                        .iter()
                        .any(|id| this.index.shadowed_attribute(this.module, id))
                {
                    return Err(Diagnostic::new(
                        "unsupported-derive",
                        "a derive may be shadowed in its original module",
                    ));
                }
                Ok(())
            });
        }
    }

    fn visit_visibility_mut(&mut self, vis: &mut Visibility) {
        if let Visibility::Restricted(r) = vis
            && !r.path.is_ident("crate")
            && !r.path.is_ident("self")
        {
            self.attempt(|this| lookup::visible(vis, this.module, this.module));
            *vis = syn::parse_quote!(pub(crate));
        }
    }

    fn visit_path_mut(&mut self, path: &mut Path) {
        self.attempt(|this| this.path(path, false, &mut None));
    }

    fn visit_expr_path_mut(&mut self, node: &mut syn::ExprPath) {
        self.attempt(|this| this.path(&mut node.path, true, &mut node.qself));
    }

    fn visit_type_path_mut(&mut self, node: &mut syn::TypePath) {
        self.attempt(|this| this.path(&mut node.path, false, &mut node.qself));
    }

    fn visit_expr_method_call_mut(&mut self, node: &mut syn::ExprMethodCall) {
        let method = name(&node.method);
        if self.encoder_finish(node)
            || literal_membership(node)
            || (forward::validate::string_adapter(&method) && self.string_source(&node.receiver))
        {
            self.attempt(|this| this.index.check_extension(this.module, &method));
        } else {
            self.attempt(|this| this.member(method));
        }
        if !self.visit_json_operation(node) && !self.visit_json_map(node) {
            visit_mut::visit_expr_method_call_mut(self, node);
        }
    }

    fn visit_fn_arg_mut(&mut self, arg: &mut syn::FnArg) {
        if self.bind_json_argument(arg) {
            return;
        }
        visit_mut::visit_fn_arg_mut(self, arg);
        if let syn::FnArg::Typed(argument) = arg {
            self.record_json_parameter(argument);
        }
        if let syn::FnArg::Typed(argument) = arg
            && let Some(id) = forward::validate::string_parameter(argument)
            && !self.index.bound(self.module, "str")
            && !self.local("str", false)
        {
            self.scope().strings.insert(id);
        }
    }

    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        if self.error.is_some() {
            return;
        }
        if let Expr::MethodCall(call) = expr
            && self.decoder_take(call)
        {
            self.attempt(|this| this.check_read());
            if self.error.is_some() {
                return;
            }
            let receiver = &call.receiver;
            let limit = &call.args[0];
            *expr = syn::parse_quote!(::std::io::Read::take(#receiver, #limit));
        } else if let Expr::MethodCall(call) = expr
            && self.inherent_adapter(call)
        {
            let method = &call.method;
            let args = &call.args;
            let fish = &call.turbofish;
            *expr = syn::parse_quote!(Self::#method #fish(self, #args));
        }
        if let Expr::Macro(invocation) = expr {
            let result = if self.json_constructor(&invocation.mac.path) {
                self.lower_json(invocation)
            } else if let Some(variable) = crate::modules::cargo_variable(&invocation.mac) {
                self.lower_cargo(invocation, variable)
            } else {
                return visit_mut::visit_expr_mut(self, expr);
            };
            match result {
                Ok(replacement) => *expr = replacement,
                Err(error) => self.error = Some(error),
            }
        } else {
            visit_mut::visit_expr_mut(self, expr);
        }
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        self.attempt(|this| this.macro_body(mac));
    }

    fn visit_generics_mut(&mut self, generics: &mut syn::Generics) {
        for param in &generics.params {
            match param {
                GenericParam::Type(p) => {
                    self.scope().types.insert(name(&p.ident));
                }
                GenericParam::Const(p) => {
                    self.scope().types.insert(name(&p.ident));
                    self.scope().values.insert(name(&p.ident));
                }
                _ => {}
            }
        }
        visit_mut::visit_generics_mut(self, generics);
    }

    fn visit_pat_mut(&mut self, pat: &mut Pat) {
        self.attempt(|this| this.pattern(pat));
        visit_mut::visit_pat_mut(self, pat);
        if let Pat::Type(t) = pat {
            self.record_json_parameter(t);
        }
    }

    fn visit_expr_struct_mut(&mut self, node: &mut syn::ExprStruct) {
        // A struct expression names its owner. Construction requires access
        // even to fields supplied implicitly by a functional update.
        let owner = self.struct_expression(node);
        if let Some(id) = &owner
            && let Item::Struct(s) = self.index.item(id)
        {
            self.attempt(|this| {
                for field in &s.fields {
                    lookup::visible(&field.vis, &id.0, this.module)?;
                }
                Ok(())
            });
        } else if node.rest.is_some() {
            self.attempt(|_| {
                Err(Diagnostic::new(
                    "module-visibility",
                    "cannot determine visibility of inherited fields in a struct update",
                ))
            });
        }
        self.visit_attributes_mut(&mut node.attrs);
        if let Some(qself) = &mut node.qself {
            self.visit_qself_mut(qself);
        }
        self.visit_path_mut(&mut node.path);
        for field in &mut node.fields {
            self.visit_attributes_mut(&mut field.attrs);
            if owner.is_none() {
                self.visit_member_mut(&mut field.member);
            }
            self.visit_expr_mut(&mut field.expr);
            if field.colon_token.is_none()
                && !matches!(&field.expr,Expr::Path(p) if p.path.get_ident().is_some())
            {
                field.colon_token = Some(Default::default());
            }
        }
        if let Some(rest) = &mut node.rest {
            self.visit_expr_mut(rest);
        }
    }

    fn visit_field_pat_mut(&mut self, node: &mut syn::FieldPat) {
        visit_mut::visit_field_pat_mut(self, node);
        if node.colon_token.is_none() && matches!(node.pat.as_ref(), Pat::Path(_)) {
            node.colon_token = Some(Default::default());
        }
    }

    fn visit_local_mut(&mut self, node: &mut syn::Local) {
        // Initializers and let-else fallback use the preceding scope.
        let text = forward::validate::string_bindings(node, |expr| self.string_source(expr));
        let tree = self.collected_json(node);
        if let Some(init) = &mut node.init
            && !self.visit_owned_json(&node.pat, init)
            && !self.visit_text_callback(&node.pat, init)
        {
            self.visit_local_init_mut(init);
        }
        self.visit_pat_mut(&mut node.pat);
        self.record_stream(node);
        self.record_json_local(node);
        let scope = self.scope();
        if let Some(key) = tree
            && scope.values.contains(&key)
        {
            scope.json_parameters.insert(key, json_macro::Leaf::Array);
        }
        scope
            .strings
            .extend(text.into_iter().filter(|id| scope.values.contains(id)));
    }

    fn visit_expr_let_mut(&mut self, node: &mut syn::ExprLet) {
        self.visit_expr_mut(&mut node.expr);
        self.visit_pat_mut(&mut node.pat);
    }

    fn visit_expr_for_loop_mut(&mut self, node: &mut syn::ExprForLoop) {
        self.visit_expr_mut(&mut node.expr);
        self.scoped(|this| {
            this.visit_pat_mut(&mut node.pat);
            this.visit_block_mut(&mut node.body);
        });
    }

    fn visit_expr_if_mut(&mut self, node: &mut syn::ExprIf) {
        self.scoped(|this| {
            this.visit_expr_mut(&mut node.cond);
            this.visit_block_mut(&mut node.then_branch);
        });
        if let Some((_, expr)) = &mut node.else_branch {
            self.visit_expr_mut(expr);
        }
    }

    fn visit_expr_while_mut(&mut self, node: &mut syn::ExprWhile) {
        self.scoped(|this| visit_mut::visit_expr_while_mut(this, node));
    }

    fn visit_block_mut(&mut self, node: &mut syn::Block) {
        self.scoped(|this| {
            this.attempt(|this| this.import_directory(node));
            this.attempt(|this| this.import_variants(node));
            if this.error.is_some() {
                return;
            }
            this.scope().items = forward::validate::BlockItems::index(node);
            this.scope().block_traits = node.stmts.iter().any(|s| {
                matches!(
                    s,
                    syn::Stmt::Item(Item::Use(_) | Item::Trait(_) | Item::TraitAlias(_))
                )
            });
            // A retained block import is visible to sibling helpers too.
            // Never turn it into a reference to a same-named module item.
            // The forward validator still checks each standard import.
            for stmt in &node.stmts {
                let syn::Stmt::Item(item @ Item::Use(import)) = stmt else {
                    continue;
                };
                let names = forward::defined_names(item);
                let shadowed_root = import.leading_colon.is_none()
                    && ["std", "core", "alloc"]
                        .iter()
                        .any(|id| this.index.bound(this.module, id));
                if shadowed_root
                    || names
                        .iter()
                        .any(|id| id != "_" && this.index.bound(this.module, id))
                {
                    this.error = Some(Diagnostic::new(
                        "module-collision",
                        "a block import may bind a different name after flattening",
                    ));
                    return;
                }
                this.scope().types.extend(names.iter().cloned());
                this.scope().values.extend(names);
            }
            visit_mut::visit_block_mut(this, node);
        });
    }

    fn visit_arm_mut(&mut self, node: &mut syn::Arm) {
        self.scoped(|this| visit_mut::visit_arm_mut(this, node));
    }

    fn visit_expr_closure_mut(&mut self, node: &mut syn::ExprClosure) {
        self.scoped(|this| visit_mut::visit_expr_closure_mut(this, node));
    }

    fn visit_trait_item_mut(&mut self, node: &mut syn::TraitItem) {
        self.scoped(|this| visit_mut::visit_trait_item_mut(this, node));
    }

    fn visit_impl_item_mut(&mut self, node: &mut syn::ImplItem) {
        let outer = self.receiver;
        self.receiver = Receiver::of(node);
        self.scoped(|this| visit_mut::visit_impl_item_mut(this, node));
        self.receiver = outer;
    }
}
