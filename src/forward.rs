//! Lossless lowering of a conservative, standalone subset of Rust.
mod format;
mod imports;
mod selected_test;
pub(crate) mod tls;
pub(crate) mod validate;
pub(crate) use selected_test::{TestMode, is_test};

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use proc_macro2::Span;
use serde::Serialize;
use syn::{File, ImplItem, Item, ItemFn, TraitItem, Type, UseTree, Visibility, spanned::Spanned};

use crate::{Diagnostic, Result, reverse::MAX_NESTING};
use validate::{Validator, extension_methods, standard_method, validate_contract};

/// The executable projection and the functions and obligations it contains.
#[derive(Debug)]
pub struct Lowered {
    pub rust: String,
    pub functions: Vec<String>,
    pub selected: Option<ItemFn>,
    pub obligations: Vec<String>,
    /// The retained syntax uses Rattle's standard library or its prelude.
    pub needs_std: bool,
}

/// Eligibility under single-function selection.
#[derive(Debug, Serialize)]
pub struct FunctionInfo {
    pub name: String,
    pub line: usize,
    pub eligible: bool,
    pub diagnostics: Vec<Diagnostic>,
}

pub(crate) fn parse(source: &str) -> Result<File> {
    // syn strips these before lexing. Reject them so input and AST offsets agree.
    if source.starts_with('\u{feff}') || (source.starts_with("#!") && !source.starts_with("#![")) {
        return Err(Diagnostic::at(
            "source-header",
            "a byte-order mark or shell interpreter line is unsupported",
            source,
            0,
        ));
    }
    let syntax =
        |error: syn::Error| error_at("rust-syntax", error.to_string(), source, error.span());
    let tokens: proc_macro2::TokenStream = source
        .parse()
        .map_err(|error| syntax(syn::Error::from(error)))?;
    check_nesting(&tokens, source)?;
    syn::parse2(tokens).map_err(syntax)
}

/// Bound delimiters and prefix operators before the recursive parser sees
/// them. A stack overflow would abort the process and lose a whole batch.
fn check_nesting(tokens: &proc_macro2::TokenStream, source: &str) -> Result<()> {
    use proc_macro2::TokenTree;
    let mut pending = vec![(tokens.clone().into_iter(), 0)];
    while let Some((stream, prefix)) = pending.last_mut() {
        let Some(token) = stream.next() else {
            pending.pop();
            continue;
        };
        *prefix = match &token {
            TokenTree::Punct(p) if matches!(p.as_char(), '!' | '-' | '*' | '&') => *prefix + 1,
            _ => 0,
        };
        let deep = *prefix > MAX_NESTING;
        if let TokenTree::Group(group) = &token {
            pending.push((group.stream().into_iter(), 0));
        }
        if deep || pending.len() > MAX_NESTING {
            return Err(error_at(
                "nesting-limit",
                format!("Rust syntax exceeds the nesting limit of {MAX_NESTING}"),
                source,
                token.span(),
            ));
        }
    }
    Ok(())
}

pub(super) fn error_at(
    code: &'static str,
    message: impl Into<String>,
    source: &str,
    span: Span,
) -> Diagnostic {
    Diagnostic::at(code, message, source, span.byte_range().start)
}

pub(crate) fn name(ident: &syn::Ident) -> String {
    let ident = ident.to_string();
    ident.strip_prefix("r#").unwrap_or(&ident).to_owned()
}

fn use_names(tree: &UseTree, parent: Option<&syn::Ident>, names: &mut Vec<String>) {
    match tree {
        UseTree::Path(path) => use_names(&path.tree, Some(&path.ident), names),
        UseTree::Name(item) if item.ident == "self" => {
            names.extend(parent.map(name));
        }
        UseTree::Name(item) => names.push(name(&item.ident)),
        UseTree::Rename(item) => names.push(name(&item.rename)),
        UseTree::Group(group) => {
            for tree in &group.items {
                use_names(tree, parent, names);
            }
        }
        UseTree::Glob(_) => {}
    }
}

pub(crate) fn has_glob(tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(path) => has_glob(&path.tree),
        UseTree::Group(group) => group.items.iter().any(has_glob),
        UseTree::Glob(_) => true,
        _ => false,
    }
}

/// Exactly the two outer test conditions covered by the crate's production
/// and test compilation passes. A .rt root can only use the positive form.
pub(crate) fn test_cfg(attr: &syn::Attribute) -> Option<bool> {
    let syn::Meta::List(list) = &attr.meta else {
        return None;
    };
    if !matches!(attr.style, syn::AttrStyle::Outer)
        || !list.path.is_ident("cfg")
        || !matches!(list.delimiter, syn::MacroDelimiter::Paren(_))
    {
        return None;
    }
    match list.parse_args::<syn::Meta>().ok()? {
        syn::Meta::Path(path) if path.is_ident("test") => Some(true),
        syn::Meta::List(inner)
            if inner.path.is_ident("not")
                && matches!(inner.delimiter, syn::MacroDelimiter::Paren(_))
                && inner
                    .parse_args::<syn::Ident>()
                    .is_ok_and(|id| id == "test") =>
        {
            Some(false)
        }
        _ => None,
    }
}

fn test_glob(item: &syn::ItemUse) -> bool {
    item.leading_colon.is_none()
        && matches!(item.vis, Visibility::Inherited)
        && matches!(&item.tree, UseTree::Path(p)
            if p.ident == "super" && matches!(&*p.tree, UseTree::Glob(_)))
}

fn import_paths(tree: &UseTree, mut parent: Vec<String>, visit: &mut impl FnMut(&[String], &str)) {
    let ident = match tree {
        UseTree::Path(path) => {
            parent.push(name(&path.ident));
            return import_paths(&path.tree, parent, visit);
        }
        UseTree::Group(group) => {
            for tree in &group.items {
                import_paths(tree, parent.clone(), visit);
            }
            return;
        }
        UseTree::Name(item) => &item.ident,
        UseTree::Rename(item) => &item.ident,
        UseTree::Glob(_) => return,
    };
    if ident != "self" {
        parent.push(name(ident));
    }
    if let Some(binding) = parent.last() {
        if let UseTree::Rename(item) = tree {
            visit(&parent, &name(&item.rename));
        } else {
            visit(&parent, binding);
        }
    }
}

fn has_method(item: &Item, method: &str) -> bool {
    match item {
        Item::Impl(item) => item.items.iter().any(|member| {
            matches!(member, ImplItem::Fn(function) if name(&function.sig.ident) == method)
        }),
        Item::Trait(item) => item.items.iter().any(|member| {
            matches!(member, TraitItem::Fn(function) if name(&function.sig.ident) == method)
        }),
        _ => false,
    }
}

pub(crate) fn needs_impl(item: &Item, members: &BTreeSet<String>) -> bool {
    let Item::Impl(item) = item else { return false };
    item.trait_.is_some()
        || item.items.iter().any(|member| {
            let ident = match member {
                ImplItem::Const(item) => &item.ident,
                ImplItem::Fn(item) => &item.sig.ident,
                ImplItem::Type(item) => &item.ident,
                _ => return true,
            };
            members.contains(&name(ident))
        })
}

// Item spans exclude ordinary comments. Skip trivia on an omitted item's
// trailing line without leaving the continuation of a nested block comment.
fn detached_trivia(gap: &str) -> &str {
    let bytes = gap.as_bytes();
    let mut depth = 0usize;
    let mut cursor = 0;
    while cursor < bytes.len() {
        match &bytes[cursor..] {
            [b'/', b'/', ..] if depth == 0 => {
                return gap[cursor..].split_once('\n').map_or("", |(_, rest)| rest);
            }
            [b'/', b'*', ..] => {
                depth += 1;
                cursor += 2;
            }
            [b'*', b'/', ..] if depth > 0 => {
                depth -= 1;
                cursor += 2;
            }
            [b'\n', ..] if depth == 0 => return &gap[cursor + 1..],
            _ => cursor += 1,
        }
    }
    ""
}

pub(crate) fn defined_names(item: &Item) -> Vec<String> {
    let ident = match item {
        Item::Fn(item) => &item.sig.ident,
        Item::Const(item) => &item.ident,
        Item::Enum(item) => &item.ident,
        Item::ExternCrate(item) => item.rename.as_ref().map_or(&item.ident, |(_, alias)| alias),
        Item::Mod(item) => &item.ident,
        Item::Static(item) => &item.ident,
        Item::Struct(item) => &item.ident,
        Item::Trait(item) => &item.ident,
        Item::TraitAlias(item) => &item.ident,
        Item::Type(item) => &item.ident,
        Item::Union(item) => &item.ident,
        Item::Use(item) => {
            let mut names = Vec::new();
            use_names(&item.tree, None, &mut names);
            return names;
        }
        _ => return Vec::new(),
    };
    vec![name(ident)]
}

fn impl_subject(item: &syn::ItemImpl) -> Option<String> {
    let Type::Path(path) = item.self_ty.as_ref() else {
        return None;
    };
    if path.qself.is_some() || path.path.leading_colon.is_some() {
        return None;
    }
    let segments: Vec<_> = path
        .path
        .segments
        .iter()
        .map(|segment| name(&segment.ident))
        .collect();
    match segments.as_slice() {
        [subject] => Some(subject.clone()),
        [root, subject] if matches!(root.as_str(), "crate" | "self") => Some(subject.clone()),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceScope {
    Standalone,
    Nested,
    // All declarations are retained. The whole crate must be compiled for
    // name resolution, including cross-file and imported method references.
    Crate,
}

struct Program<'a> {
    source: &'a str,
    scope: SourceScope,
    file: File,
    bindings: BTreeMap<String, Vec<usize>>,
    implementations: BTreeMap<String, Vec<usize>>,
    macros: BTreeSet<String>,
    test_context: Option<bool>,
    test_root: Option<usize>,
    test_imports: Option<Rc<BTreeSet<String>>>,
    extensions: BTreeMap<&'static str, Vec<usize>>,
    aliases: BTreeMap<String, Vec<String>>,
    // Only graph projections can supply canonical one-key declarations.
    thread_locals: BTreeMap<usize, Type>,
}

impl<'a> Program<'a> {
    fn parse(source: &'a str, nested: bool) -> Result<Self> {
        let scope = if nested {
            SourceScope::Nested
        } else {
            SourceScope::Standalone
        };
        Ok(Self::index(source, parse(source)?, scope))
    }

    fn index(source: &'a str, file: File, scope: SourceScope) -> Self {
        let mut bindings: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut implementations: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut macros = BTreeSet::new();
        let mut extensions: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for (index, item) in file.items.iter().enumerate() {
            for binding in defined_names(item) {
                bindings.entry(binding).or_default().push(index);
            }
            if let Item::Impl(item) = item
                && let Some(subject) = impl_subject(item)
            {
                implementations.entry(subject).or_default().push(index);
            }
            if let Item::Macro(item) = item {
                macros.extend(item.ident.iter().map(name));
            }
            if let Item::Type(item) = item
                && let Some(path) = validate::data::type_path(&item.ty)
            {
                aliases.insert(name(&item.ident), path);
            }
            if let Item::Use(item) = item {
                let mut methods = BTreeSet::new();
                import_paths(&item.tree, Vec::new(), &mut |path, binding| {
                    methods.extend(extension_methods(path).iter().copied());
                    if binding != "_" {
                        aliases.insert(binding.to_owned(), path.to_vec());
                    }
                });
                for method in methods {
                    extensions.entry(method).or_default().push(index);
                }
            }
        }
        let mut program = Self {
            source,
            scope,
            file,
            bindings,
            implementations,
            macros,
            test_context: None,
            test_root: None,
            test_imports: None,
            extensions,
            aliases,
            thread_locals: BTreeMap::new(),
        };
        program.index_io_imports();
        program
    }

    fn locate(&self, selected: &str) -> Result<usize> {
        let selected = selected.strip_prefix("r#").unwrap_or(selected);
        let indices: Vec<_> = self
            .bindings
            .get(selected)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&index| matches!(self.file.items[index], Item::Fn(_)))
            .collect();
        match indices.as_slice() {
            [index] => Ok(*index),
            [] => Err(Diagnostic::new(
                "function-not-found",
                "the requested top-level free function was not found",
            )),
            [index, ..] => Err(error_at(
                "ambiguous-function",
                "multiple top-level functions use the requested name",
                self.source,
                self.file.items[*index].span(),
            )),
        }
    }

    fn validate_headers(&self, selected: bool) -> Result<()> {
        let mut validator = Validator::new(self, false);
        for attr in &self.file.attrs {
            if self.scope == SourceScope::Crate
                && attr.path().is_ident("no_std")
                && matches!(attr.meta, syn::Meta::Path(_))
            {
                continue;
            }
            validator.attribute(attr);
        }
        if selected {
            // An item-position macro invocation can add declarations or imports
            // to any sibling's scope. Its expansion is unavailable to selection.
            for (index, item) in self.file.items.iter().enumerate() {
                if let Item::Macro(item) = item
                    && item.ident.is_none()
                    && !self.thread_locals.contains_key(&index)
                {
                    return Err(error_at(
                        "item-macro",
                        "an item macro invocation may change the selected function's scope",
                        self.source,
                        item.span(),
                    ));
                }
                match item {
                    Item::Use(item) if has_glob(&item.tree) => {
                        return Err(error_at(
                            "glob-import",
                            "a glob import can change the selected function's scope",
                            self.source,
                            item.span(),
                        ));
                    }
                    Item::ExternCrate(item)
                        if item
                            .attrs
                            .iter()
                            .any(|attr| attr.path().is_ident("macro_use")) =>
                    {
                        return Err(error_at(
                            "uncontrolled-macro",
                            "an implicit macro import can change the selected function's scope",
                            self.source,
                            item.span(),
                        ));
                    }
                    Item::Mod(item)
                        if item
                            .attrs
                            .iter()
                            .any(|attr| attr.path().is_ident("macro_use")) =>
                    {
                        return Err(error_at(
                            "uncontrolled-macro",
                            "an implicit macro import can change the selected function's scope",
                            self.source,
                            item.span(),
                        ));
                    }
                    _ => {}
                }
            }
        }
        validator.finish().map(|_| ())
    }

    fn resolve(
        &self,
        selected: Option<usize>,
        require_total: bool,
    ) -> Result<(BTreeSet<usize>, Vec<String>, bool)> {
        self.validate_headers(selected.is_some())?;
        let mut pending = match selected {
            Some(index) => BTreeSet::from([index]),
            None => (0..self.file.items.len()).collect(),
        };
        let mut included = BTreeSet::new();
        let mut obligations = BTreeSet::new();
        let mut calls = BTreeMap::new();
        let mut imports = BTreeMap::new();
        let mut methods = BTreeMap::new();
        let mut members = BTreeSet::new();
        let mut candidates = BTreeSet::new();
        let mut needs_std = false;
        let mut address = false;
        let mut timestamp = false;
        while let Some(index) = pending.pop_first() {
            if !included.insert(index) {
                continue;
            }
            let item = &self.file.items[index];
            let checked = if let Item::Macro(invocation) = item
                && self.thread_locals.contains_key(&index)
            {
                tls::declarations(self, invocation, !require_total, Some(index))?
            } else {
                let mut validator = Validator::new(self, require_total);
                validator.promote = selected == Some(index) && self.test_root.is_none();
                validator.item(item);
                validator.finish()?
            };
            needs_std |= checked.needs_std;
            address |= checked.address;
            timestamp |= checked.timestamp;
            if matches!(item, Item::Use(_)) {
                imports.insert(index, checked.dependencies.clone());
            }
            pending.extend(checked.dependencies);
            obligations.extend(checked.obligations);
            calls.insert(index, checked.calls);
            for member in checked.members.iter().chain(checked.methods.keys()) {
                if let Some(imports) = self.extensions.get(member.as_str()) {
                    pending.extend(imports.iter().copied());
                }
            }
            members.extend(checked.members);
            members.extend(checked.methods.keys().cloned());
            methods.extend(checked.methods);
            if selected.is_some() {
                for binding in defined_names(item) {
                    if let Some(impls) = self.implementations.get(&binding) {
                        candidates.extend(
                            impls
                                .iter()
                                .filter(|index| !included.contains(*index))
                                .copied(),
                        );
                    }
                }
                candidates.retain(|&candidate| {
                    if needs_impl(&self.file.items[candidate], &members) {
                        pending.insert(candidate);
                        false
                    } else {
                        true
                    }
                });
            }
        }
        for (&index, outgoing) in &imports {
            if reaches(index, outgoing, &imports) {
                return Err(error_at(
                    "cyclic-import",
                    "a use declaration resolves back to itself. Select a self-contained unit with a concrete definition",
                    self.source,
                    self.file.items[index].span(),
                ));
            }
        }
        // Typed clock calls were already reviewed. An unrelated retained
        // method named elapsed cannot establish that an opaque receiver
        // is local rather than an Instant or SystemTime.
        if timestamp && let Some(span) = methods.get("elapsed") {
            return Err(error_at(
                "ambiguous-method",
                "an unresolved elapsed call may read the host clock",
                self.source,
                *span,
            ));
        }
        for (method, span) in methods {
            if !standard_method(&method)
                && !self.extensions.contains_key(method.as_str())
                && !included
                    .iter()
                    .any(|&index| has_method(&self.file.items[index], &method))
            {
                return Err(error_at(
                    "unresolved-method",
                    "the method has no retained local declaration or supported standard method",
                    self.source,
                    span,
                ));
            }
        }
        // The target type of parse() can be inferred in another declaration.
        // Without full type inference, keep a slice that may dispatch to
        // Rattle's partial IP parsers out of the total profile.
        if require_total && address && (members.contains("parse") || members.contains("from_str")) {
            return Err(Diagnostic::new(
                "totality-address",
                "IP address parsing can dispatch to a partial FromStr implementation",
            ));
        }
        if require_total {
            self.recursion_obligations(&calls, &mut obligations);
        }
        Ok((included, obligations.into_iter().collect(), needs_std))
    }

    fn recursion_obligations(
        &self,
        calls: &BTreeMap<usize, BTreeSet<usize>>,
        obligations: &mut BTreeSet<String>,
    ) {
        for (&index, outgoing) in calls {
            if reaches(index, outgoing, calls) {
                let line = self.file.items[index].span().start().line;
                obligations.insert(format!(
                    "termination at line {line}: justify recursive calls"
                ));
            }
        }
    }

    fn project(&self, selected: usize, included: &BTreeSet<usize>) -> String {
        let mut output = String::new();
        if let Some(attr) = self.file.attrs.last() {
            output.push_str(&self.source[..attr.span().byte_range().end]);
            output.push_str("\n\n");
        }
        for &index in included {
            let item = &self.file.items[index];
            let range = item.span().byte_range();
            let previous_end = if index > 0 {
                self.file.items[index - 1].span().byte_range().end
            } else {
                self.file
                    .attrs
                    .last()
                    .map_or(0, |attr| attr.span().byte_range().end)
            };
            let gap = &self.source[previous_end..range.start];
            let leading = if index > 0 && !included.contains(&(index - 1)) {
                detached_trivia(gap)
            } else {
                gap
            }
            .trim();
            if !leading.is_empty() {
                output.push_str(leading);
                output.push('\n');
            }
            if index == selected
                && self.test_root.is_none()
                && let Item::Fn(function) = item
            {
                if let Visibility::Restricted(restricted) = &function.vis {
                    let visibility = restricted.span().byte_range();
                    output.push_str(&self.source[range.start..visibility.start]);
                    output.push_str("pub");
                    output.push_str(&self.source[visibility.end..range.end]);
                } else if matches!(function.vis, Visibility::Inherited) {
                    let insertion = signature_start(function);
                    output.push_str(&self.source[range.start..insertion]);
                    output.push_str("pub ");
                    output.push_str(&self.source[insertion..range.end]);
                } else {
                    output.push_str(&self.source[range]);
                }
            } else {
                output.push_str(&self.source[range]);
            }
            output.push_str("\n\n");
        }
        output.truncate(output.trim_end().len());
        output.push('\n');
        output
    }
}

fn reaches(
    target: usize,
    outgoing: &BTreeSet<usize>,
    calls: &BTreeMap<usize, BTreeSet<usize>>,
) -> bool {
    let mut pending: Vec<_> = outgoing.iter().copied().collect();
    let mut seen = BTreeSet::new();
    while let Some(index) = pending.pop() {
        if index == target {
            return true;
        }
        if seen.insert(index) {
            pending.extend(calls.get(&index).into_iter().flatten().copied());
        }
    }
    false
}

fn signature_start(function: &ItemFn) -> usize {
    function.sig.span().byte_range().start
}

/// Screen one retained crate file. The caller must load all declared files
/// and compile the complete crate without external dependencies. Recursion
/// hints cover direct calls within each module, not cross-module cycles.
pub(crate) fn validate_crate_file(source: &str, total: bool) -> Result<Vec<String>> {
    validate_target_file(source, total, true)
}

pub(crate) fn validate_target_file(
    source: &str,
    total: bool,
    standard: bool,
) -> Result<Vec<String>> {
    let file = parse(source)?;
    let standard = standard && !total && !file.attrs.iter().any(|a| a.path().is_ident("no_std"));
    let mut pending = vec![(file, None, None)];
    let mut obligations = BTreeSet::new();
    while let Some((file, context, imports)) = pending.pop() {
        let mut program = Program::index(source, file, SourceScope::Crate);
        program.test_context = context;
        program.test_imports = imports;
        let mut exported = None;
        // Inline modules introduce distinct item and macro scopes. Keep the
        // original spans, including all module attributes, on the declaration.
        for item in &mut program.file.items {
            if let Item::Mod(module) = item
                && let Some((_, items)) = &mut module.content
            {
                let gated = module.attrs.iter().find_map(test_cfg).or(context);
                // A private super::* in an inline test module can only see
                // this parent. Treat every possible binding as shadowing a
                // built-in, even through a chain of test modules or aliases.
                let inherited = (gated == Some(true)
                    && items
                        .iter()
                        .any(|i| matches!(i, Item::Use(u) if test_glob(u))))
                .then(|| {
                    Rc::clone(exported.get_or_insert_with(|| {
                        let mut names: BTreeSet<_> = program.bindings.keys().cloned().collect();
                        if let Some(parent) = &program.test_imports {
                            names.extend(parent.iter().cloned());
                        }
                        Rc::new(names)
                    }))
                });
                pending.push((
                    File {
                        shebang: None,
                        attrs: vec![],
                        items: std::mem::take(items),
                    },
                    gated,
                    inherited,
                ));
            }
        }
        program.validate_headers(false)?;
        if program
            .file
            .attrs
            .iter()
            .any(|a| a.path().is_ident("no_std"))
        {
            obligations.insert("Rust disables its standard prelude with #![no_std]. Rattle's library dependencies are selected by BUILD. Check trait resolution and use core-only mode when applicable.".into());
        }
        let mut calls = BTreeMap::new();
        for (index, item) in program.file.items.iter().enumerate() {
            if let Item::Macro(invocation) = item
                && invocation
                    .mac
                    .path
                    .segments
                    .last()
                    .is_some_and(|last| name(&last.ident) == "thread_local")
            {
                obligations
                    .extend(tls::declarations(&program, invocation, standard, None)?.obligations);
                continue;
            }
            let mut validator = Validator::new(&program, total);
            validator.item(item);
            let checked = validator.finish()?;
            obligations.extend(checked.obligations);
            if total && matches!(item, Item::Fn(_)) {
                calls.insert(index, checked.calls);
            }
        }
        program.recursion_obligations(&calls, &mut obligations);
    }
    Ok(obligations.into_iter().collect())
}

/// Parse and validate an entire Rust file or a top-level function and its dependencies.
pub fn lower(source: &str, selected: Option<&str>, require_total: bool) -> Result<Lowered> {
    lower_in_file(source, selected, require_total, false, TestMode::Reject)
}

pub(crate) fn lower_in_file(
    source: &str,
    selected: Option<&str>,
    require_total: bool,
    nested: bool,
    test_mode: TestMode,
) -> Result<Lowered> {
    let mut program = Program::parse(source, nested)?;
    let result = lower_program(&mut program, selected, require_total, test_mode);
    // Keep an unrelated host API branch out of a pure selection, including
    // its review obligations. Validate the entire new projection on retry.
    let host_only = match &result {
        Err(error) if error.code == "unresolved-path" => false,
        Err(error) if error.code != "totality-io" => return result,
        _ => true,
    };
    if selected.is_some()
        && let Some(split) = program.split_standard_imports(host_only)
        && let Ok(mut retry) = Program::parse(&split, nested)
        && let Ok(lowered) = lower_program(&mut retry, selected, require_total, test_mode)
    {
        return Ok(lowered);
    }
    result
}

fn lower_program(
    program: &mut Program<'_>,
    selected: Option<&str>,
    require_total: bool,
    test_mode: TestMode,
) -> Result<Lowered> {
    let source = program.source;
    let selected = selected
        .map(|selected| program.locate(selected))
        .transpose()?;
    if let Some(index) = selected {
        program.select_test(index, test_mode, require_total)?;
    }
    if test_mode == TestMode::Resolved {
        for (index, item) in program.file.items.iter().enumerate() {
            if let Item::Macro(m) = item
                && m.mac.path.leading_colon.is_some()
                && tls::literal(m)
                && let Ok(keys) = tls::keys(m)
                && let [key] = keys.as_slice()
            {
                if require_total {
                    return Err(error_at(
                        "totality-thread-local",
                        "thread-local storage requires safety mode without a contract",
                        source,
                        m.span(),
                    ));
                }
                program
                    .bindings
                    .entry(name(&key.ident))
                    .or_default()
                    .push(index);
                program.thread_locals.insert(index, (*key.ty).clone());
            }
        }
    }
    let (included, obligations, needs_std) = program.resolve(selected, require_total)?;
    let functions: Vec<_> = included
        .iter()
        .filter_map(|&index| match &program.file.items[index] {
            Item::Fn(function) => Some(name(&function.sig.ident)),
            _ => None,
        })
        .collect();
    let rust = selected.map_or_else(
        || source.to_owned(),
        |index| program.project(index, &included),
    );
    let selected = if let Some(index) = selected {
        let Item::Fn(original) = &program.file.items[index] else {
            unreachable!("located a free function")
        };
        let function = parse(&rust)?.items.into_iter().find_map(|item| match item {
            Item::Fn(function) if original.sig.ident == function.sig.ident => Some(function),
            _ => None,
        });
        Some(function.ok_or_else(|| {
            Diagnostic::new("projection", "the projected function could not be located")
        })?)
    } else {
        None
    };
    Ok(Lowered {
        rust,
        functions,
        selected,
        obligations,
        needs_std,
    })
}

/// Insert proof syntax into the executable projection without reprinting executable tokens.
pub fn annotate(lowered: &Lowered, ensures: Option<&str>, total: bool) -> Result<String> {
    let mut edits = Vec::new();
    let selected = lowered
        .selected
        .as_ref()
        .map(|function| name(&function.sig.ident));
    if let Some(contract) = ensures {
        if selected.is_none() {
            return Err(Diagnostic::new(
                "contract-target",
                "an ensures clause needs a selected function",
            ));
        }
        validate_contract(contract)?;
    }
    let source = &lowered.rust;
    let mut program = Program::parse(source, false)?;
    if let Some(root) = &lowered.selected
        && is_test(root)
    {
        if ensures.is_some() {
            return Err(Diagnostic::new(
                "test-contract",
                "a test cannot import an ordinary contract",
            ));
        }
        let index = program.locate(&name(&root.sig.ident))?;
        program.select_test(index, TestMode::Harness, total)?;
    }
    // This public API can be called with a stronger goal than lower().
    // Recheck the retained source before adding totality annotations.
    if total {
        program.resolve(None, true)?;
    }
    for item in program.file.items {
        let Item::Fn(function) = item else { continue };
        if total {
            edits.push((function.span().byte_range().start, "#[total]\n".to_owned()));
        }
        if let Some(contract) = ensures
            && selected.as_ref() == Some(&name(&function.sig.ident))
        {
            let at = function.block.brace_token.span.open().byte_range().start;
            edits.push((at, format!("\n    ensures {{\n{contract}\n    }}\n")));
        }
    }
    edits.sort_by_key(|(at, _)| *at);
    let mut result = source.clone();
    for (at, text) in edits.into_iter().rev() {
        result.insert_str(at, &text);
    }
    Ok(result)
}

/// Check each top-level free function using the same dependency rules as lowering.
pub fn inspect(source: &str) -> Result<Vec<FunctionInfo>> {
    inspect_file(source, false, TestMode::Reject)
}

pub(crate) fn inspect_file(
    source: &str,
    nested: bool,
    test_mode: TestMode,
) -> Result<Vec<FunctionInfo>> {
    let program = Program::parse(source, nested)?;
    let split = program.split_standard_imports(false);
    let retry = split
        .as_deref()
        .and_then(|s| Program::parse(s, nested).ok());
    Ok(program
        .file
        .items
        .iter()
        .filter_map(|item| {
            let Item::Fn(function) = item else {
                return None;
            };
            let name = name(&function.sig.ident);
            let diagnostics: Vec<_> = program
                .locate(&name)
                .and_then(|index| {
                    if test_mode == TestMode::RequireGraph && is_test(function) {
                        return Err(program.test_context_error(function));
                    }
                    program.resolve(Some(index), false)
                })
                .or_else(|error| {
                    if error.code == "unresolved-path"
                        && let Some(retry) = &retry
                        && let Ok(index) = retry.locate(&name)
                        && let Ok(result) = retry.resolve(Some(index), false)
                    {
                        return Ok(result);
                    }
                    Err(error)
                })
                .err()
                .into_iter()
                .collect();
            Some(FunctionInfo {
                name,
                line: function.sig.fn_token.span.start().line,
                eligible: diagnostics.is_empty(),
                diagnostics,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{lower, validate_crate_file};

    #[test]
    fn block_functions_and_qualified_pin_validate_their_entire_bodies() {
        let body = r#"
fn run(x: u8) -> u8 {
    let mut pinned = ::core::pin::pin!(helper(x));
    fn helper<T>(x: T) -> T { peer(x) }
    fn peer<U>(x: U) -> U { x }
    *pinned.as_mut()
}
"#;
        assert!(validate_crate_file(body, false).unwrap().is_empty());
        assert!(
            validate_crate_file(body, true)
                .unwrap()
                .iter()
                .any(|o| o.contains("block-local"))
        );
        for (src, code) in [
            ("fn f(n: u8) { fn g() -> u8 { n } }", "block-capture"),
            ("fn f() { fn g() { unsafe {} } }", "unsupported-expression"),
            ("fn f() { #[test] fn g() {} }", "test-function"),
            ("fn f() { unsafe fn g() {} }", "function-signature"),
            (
                "fn f() { fn g() { include_str!(\"x\"); } }",
                "uncontrolled-macro",
            ),
            (
                "fn f() { ::std::pin::pin!(unsafe {}); }",
                "unsupported-expression",
            ),
            ("fn f() { core::pin::pin!(1, 2); }", "macro-syntax"),
            (
                "use other as core; fn f() { core::pin::pin!(1); }",
                "uncontrolled-macro",
            ),
            (
                "fn f() { core::pin::pin!(env!(\"HOME\")); }",
                "uncontrolled-macro",
            ),
        ] {
            assert_eq!(
                validate_crate_file(src, false).unwrap_err().code,
                code,
                "{src}"
            );
        }
    }

    #[test]
    fn block_types_and_immutable_statics_use_item_scopes_and_normal_validation() {
        let body = r#"
fn result() -> u8 {
    fn first<T: Start>() -> T { T::VALUE }
    trait Start { const VALUE: Self; }
    impl Start for u8 { const VALUE: Self = COUNT; }
    static COUNT: u8 = 5;
    struct Bag(Word);
    type Word = u8;
    enum Fill { Some(Bag), Empty }
    match Fill::Some(Bag(first())) { Fill::Some(Bag(n)) => n, Fill::Empty => 0 }
}
"#;
        assert!(validate_crate_file(body, false).unwrap().is_empty());
        assert!(
            validate_crate_file(body, true)
                .unwrap()
                .iter()
                .any(|o| o.contains("block-local traits"))
        );
        for (src, code) in [
            ("fn f<T>() { struct Bad(T); }", "block-capture"),
            ("fn f<T>() { type Bad = T; }", "block-capture"),
            ("fn f(v:u8) { static X:u8 = v; }", "block-capture"),
            ("fn f() { static mut X:u8 = 1; }", "unsupported-item"),
            ("fn f() { unsafe trait Bad {} }", "unsupported-trait"),
            (
                "fn f() { trait Bad { fn read() { unsafe {} } } }",
                "unsupported-expression",
            ),
            (
                "fn f() { struct A; impl A { fn read(){ env!(\"X\"); } } }",
                "uncontrolled-macro",
            ),
            ("fn f() { enum E { A(*mut u8) } }", "unsupported-type"),
            ("fn f() { mod nested { pub fn func(){} } }", "block-item"),
            (
                "fn f() { #[derive(Unknown)] struct Bad; }",
                "unsupported-derive",
            ),
        ] {
            assert_eq!(
                validate_crate_file(src, false).unwrap_err().code,
                code,
                "{src}"
            );
        }
    }

    #[test]
    fn crate_files_keep_module_scopes_and_defer_name_resolution() {
        let source = r#"
#[path = "measure.rs"]
pub mod metric;
use crate::metric::{self as units, Scale as Ratio};
mod stats {
    pub(in crate::stats) mod scores {
        pub(super) fn count(input: &[u16]) -> u8 {
            use super::super::units::limit;
            let limit = limit(input.len());
            input[limit] as u8
        }
    }
}
impl crate::metric::Scale {
    pub fn first(&self) -> usize { self.bound().min(std::mem::size_of::<Ratio>()) }
}
"#;
        assert!(validate_crate_file(source, false).unwrap().is_empty());
        let obligations = validate_crate_file(source, true).unwrap();
        assert_eq!(obligations.len(), 2);
        assert!(obligations.iter().any(|o| o.contains("index bounds")));
        assert!(obligations.iter().any(|o| o.contains("converted value")));
        assert!(obligations.iter().all(|o| o.contains("line 10:")));
        assert!(lower(source, None, false).is_err());
    }

    #[test]
    fn crate_hints_for_local_recursion_respect_shadowing_and_module_boundaries() {
        let source = r#"fn again() { let again = || (); again(); }
mod inner {
    fn again() { self::repeat(); }
    fn repeat() { again(); }
    mod nested { fn repeat() { super::repeat(); } }
}"#;
        assert_eq!(
            validate_crate_file(source, true).unwrap(),
            [
                "termination at line 3: justify recursive calls",
                "termination at line 4: justify recursive calls",
            ]
        );
    }

    #[test]
    fn whole_targets_review_stream_and_clock_paths_before_delegating_linkage() {
        for (src, obligation) in [
            (
                "fn run(){let _guard=::std::io::Stdout::lock(&::std::io::stdout());}",
                "standard stream locks",
            ),
            (
                "use std::io as port; fn run(){let _s=port::stderr();}",
                "standard stream locks",
            ),
            (
                "fn run(){use std::time::Instant as Clock; let _t=Clock::now();}",
                "monotonic",
            ),
            (
                "use std::time::SystemTime; fn run(){let _t=<SystemTime>::now();}",
                "wall clock",
            ),
        ] {
            let notes = validate_crate_file(src, false).unwrap();
            assert!(
                notes.iter().any(|entry| entry.contains(obligation)),
                "{src}: {notes:?}"
            );
            assert_eq!(
                validate_crate_file(src, true).unwrap_err().code,
                "totality-io",
                "{src}"
            );
        }
        validate_crate_file(
            "struct Clock; impl Clock { fn now()->u8{4} } fn read()->u8{Clock::now()}",
            true,
        )
        .unwrap();
    }

    #[test]
    fn inert_raw_parameters_are_limited_to_empty_safe_byte_spans_in_whole_targets() {
        let source = "pub fn retain(address: *mut u8, count: usize) {}";
        validate_crate_file(source, false).unwrap();
        for bad in [
            source.replace("{}", "{ let _ = count; }"),
            source.replace("u8", "i8"),
            source.replace("*mut", "*const"),
            source.replace("count: usize", "count: usize, extra: *mut u8"),
            source.replace("fn retain", "unsafe fn retain"),
            format!("{source} fn other(p: *mut u8) {{}}"),
        ] {
            assert!(validate_crate_file(&bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn crate_files_reject_hidden_expansion_unsafe_and_unsupported_declarations() {
        for (body, code) in [
            ("fn f( {}", "rust-syntax"),
            ("unsafe fn f() {}", "function-signature"),
            ("extern \"C\" fn f() {}", "function-signature"),
            ("trait T { fn f(_: extern \"C\" fn()); }", "function-type"),
            ("unsafe impl crate::T for crate::V {}", "unsupported-impl"),
            ("impl crate::V { unsafe fn f(){} }", "function-signature"),
            ("extern \"C\" { fn f(); }", "unsupported-item"),
            ("static mut SLOT: u8 = 0;", "unsupported-item"),
            ("type A = *mut u8;", "unsupported-type"),
            ("union Bits { a: i32 }", "unsupported-item"),
            (
                "#[cfg(debug_assertions)] mod tests;",
                "conditional-compilation",
            ),
            (
                "#[path = concat!(\"x.rs\")] mod file;",
                "unsupported-attribute",
            ),
            ("#[path = \"x.rs\"] fn f() {}", "unsupported-attribute"),
            (
                "mod kid { #![feature(adt_const_params)] }",
                "unsupported-attribute",
            ),
            ("#[derive(Transform)] struct A;", "unsupported-derive"),
            ("macro_rules! hidden { () => {} }", "unsupported-item"),
            ("use super::*;", "glob-import"),
            (
                "use std::include as format; fn f(){format!(\"x\");}",
                "uncontrolled-macro",
            ),
            (
                "fn f(){use crate::hidden as vec; vec![];}",
                "uncontrolled-macro",
            ),
            (
                "fn f(){use crate::fake as std; std::vec![];}",
                "uncontrolled-macro",
            ),
            (
                "fn f(){let _ = format!(\"{}\", env!(\"TARGET\"));}",
                "uncontrolled-macro",
            ),
            (
                "fn f(){let _ = vec![unsafe { 1 }];}",
                "unsupported-expression",
            ),
            ("fn f(){let _ = format!(dynamic);}", "macro-syntax"),
        ] {
            let source = format!("mod outer {{ mod inner {{\n{body}\n}} }}");
            let error = validate_crate_file(&source, false).unwrap_err();
            assert_eq!(error.code, code, "{source}: {error}");
            assert!(error.line.is_some() && error.column.is_some());
        }
    }

    #[test]
    fn crate_tests_keep_both_configurations_and_assertion_obligations() {
        let source = r#"
#[cfg(not(test))]
pub fn count() -> usize { [1, 2][0] }
#[cfg(test)]
pub fn count() -> usize { 1 }
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checks() {
        let n = count();
        assert_eq!(n, 1, "expected {n}");
        assert!(matches!(Some(n), Some(value) if value > 0), "{}", n);
        assert_ne!(n, 0,);
    }
}
#[test]
fn direct() -> () { assert!(count() > 0); }
"#;
        assert!(validate_crate_file(source, false).unwrap().is_empty());
        let obligations = validate_crate_file(source, true).unwrap();
        assert!(obligations.iter().any(|o| o.contains("index bounds")));
        assert_eq!(
            obligations.iter().filter(|o| o.contains("panic")).count(),
            4
        );
        for declaration in [
            "#[cfg(test)] mod checks;",
            "#[cfg(not(test))] pub mod prod;",
            "#[cfg(test)] #[test] fn check() {}",
        ] {
            assert!(
                validate_crate_file(declaration, true).is_ok(),
                "{declaration}"
            );
        }
        let result = "#[test] fn check() -> Result<(), String> { Ok(()) }";
        assert!(validate_crate_file(result, false).is_ok());
        assert_eq!(
            validate_crate_file(result, true).unwrap_err().code,
            "test-result"
        );
    }

    #[test]
    fn test_gates_are_position_and_syntax_sensitive_and_never_skip_checks() {
        for (source, code) in [
            ("#![cfg(test)]", "conditional-compilation"),
            (
                "#[cfg_attr(test, inline)] fn f() {}",
                "conditional-compilation",
            ),
            ("#[cfg(any(test))] fn f() {}", "conditional-compilation"),
            ("#[cfg(not(unix))] fn f() {}", "conditional-compilation"),
            (
                "#[cfg(not(test, unix))] fn f() {}",
                "conditional-compilation",
            ),
            ("#[cfg{test}] fn f() {}", "conditional-compilation"),
            (
                "#[cfg(test)] #[cfg(not(test))] fn f() {}",
                "conditional-compilation",
            ),
            (
                "#[cfg(test)] mod m { #[cfg(not(test))] fn f() {} }",
                "conditional-compilation",
            ),
            (
                "#[cfg(test)] fn f() { #[cfg(test)] let a = 1; }",
                "conditional-compilation",
            ),
            (
                "struct T { #[cfg(test)] field: u8 }",
                "conditional-compilation",
            ),
            ("#[test] struct T;", "unsupported-attribute"),
            ("impl T { #[test] fn f() {} }", "unsupported-attribute"),
            ("#[test()] fn f() {}", "test-function"),
            ("#[test] #[test] fn f() {}", "test-function"),
            ("#[test] fn f(a:u8) {}", "test-function"),
            ("#[test] fn f<T>() {}", "test-function"),
            ("#[test] async fn f() {}", "test-function"),
            ("#[cfg(not(test))] #[test] fn f() {}", "test-function"),
            ("#[test] unsafe fn f() {}", "function-signature"),
            (
                "#[cfg(not(test))] fn f() { unsafe {} }",
                "unsupported-expression",
            ),
            (
                "#[cfg(test)] mod m { #[test] fn f() { assert!(unsafe { true }); } }",
                "unsupported-expression",
            ),
            (
                "#[test] fn f(){assert_eq!(1, 1, \"{}\", env!(\"TOKEN\"));}",
                "uncontrolled-macro",
            ),
            ("#[test] fn f(){assert_eq!(1);}", "macro-syntax"),
        ] {
            for total in [false, true] {
                let error = validate_crate_file(source, total).unwrap_err();
                assert_eq!(error.code, code, "{source}: {error}");
            }
        }
    }

    #[test]
    fn inline_test_globs_cannot_hide_macro_aliases() {
        for prefix in [
            "use std::include_str as assert;",
            "use std::env as assert;",
            "use core::arch::asm as r#assert;",
            "use core::arch::asm as hidden; use hidden as assert;",
        ] {
            for call in [
                r#"#[test] fn f() { assert!("x"); }"#,
                r#"mod more { use super::*; #[test] fn f() { assert!("x"); } }"#,
            ] {
                let source = format!("{prefix} #[cfg(test)] mod tests {{ use super::*; {call} }}");
                assert_eq!(
                    validate_crate_file(&source, false).unwrap_err().code,
                    "uncontrolled-macro"
                );
            }
        }
        let fake = "use crate::other as std; #[cfg(test)] mod tests { use super::*; #[test] fn f() { std::assert!(true); } }";
        assert_eq!(
            validate_crate_file(fake, false).unwrap_err().code,
            "uncontrolled-macro"
        );
        for source in [
            "mod m { use super::*; }",
            "#[cfg(test)] use super::*;",
            "#[cfg(test)] mod m { pub use super::*; }",
            "#[cfg(test)] mod m { use crate::*; }",
            "#[cfg(test)] mod m { use super::other::*; }",
            "#[cfg(test)] mod m { #[test] fn f() { use super::*; } }",
        ] {
            assert_eq!(
                validate_crate_file(source, false).unwrap_err().code,
                "glob-import",
                "{source}"
            );
        }
    }
}
