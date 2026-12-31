//! Explicit subprocess boundary for graph-backed Rust function selection.
//! The pinned Rattle standard library has no process builder. Lift the
//! builder to a type parameter through free functions and concrete inherent
//! methods. In Rust, a caller can supply the standard implementation.
use crate::{
    Diagnostic, Result,
    forward::{self, name},
    package::digest,
};
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Item, Path, parse_quote,
    visit::{self, Visit},
    visit_mut::{self, VisitMut},
};

mod children;
mod graph;
use graph::{Methods, Scope};

const INTERFACE: &str = include_str!("process/interface.rs");
const BACKEND: &str = include_str!("process/backend.rs");
const RESERVED: &[&str] = &[
    "CrabsdenCommand",
    "CrabsdenOutput",
    "CrabsdenExit",
    "CrabsdenHost",
    "CrabsdenChild",
];

pub(crate) const OBLIGATION: &str = "This selection abstracts process construction and execution behind CrabsdenCommand. Supply a trusted host implementation in Rattle. Rust can bind CrabsdenHost to std::process::Command. Check the program, argument bytes, working directory, environment, stream redirection, permissions, blocking, signal exits and output limits. Argument and environment inspection collect borrowed values into temporary vectors. CrabsdenOutput owns stdout and stderr bytes. CrabsdenExit retains success and the optional exit code only. The extended Rust host uses real Stdio streams. Its Debug output shows translated status fields and byte vectors. Diagnostic and panic text can differ from std::process. If the command spawns a child, review pipe backpressure, output bounds, cleanup on every error and the need to reap each child. Dropping a handle does not wait for it. No process was run by this conversion. No totality or subprocess proof transfers.";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProcessHost {
    pub functions: Vec<String>,
    pub interface_sha256: String,
    pub rust_backend_sha256: String,
}

pub(crate) fn path(parts: &[String]) -> bool {
    matches!(parts, [root,module,ty,rest @ ..] if root=="std" && module=="process" && match ty.as_str() {
        "Command" => rest.is_empty() || matches!(rest,[m] if m=="new"),
        "Stdio" => rest.is_empty() || matches!(rest,[m] if matches!(m.as_str(),"from"|"null"|"inherit"|"piped")),
        "Output" | "ExitStatus" => rest.is_empty(),
        _=>false,
    })
}

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "process-host",
        "expected unshadowed command paths in ordinary functions or concrete inherent methods with direct calls and a supported process interface",
    )
}

pub(crate) fn contract() -> Diagnostic {
    Diagnostic::new(
        "totality-process",
        "a command host is an external effect and cannot carry a totality or Anneal claim",
    )
}

fn process(p: &Path) -> bool {
    p.leading_colon.is_some()
        && path(
            &p.segments
                .iter()
                .map(|s| name(&s.ident))
                .collect::<Vec<_>>(),
        )
}

fn local(p: &Path) -> Option<String> {
    (p.leading_colon.is_none() && p.segments.len() == 2 && p.segments[0].ident == "crate")
        .then(|| name(&p.segments[1].ident))
}

// Keep the original file-only interface and digest intact for earlier
// packages. Extend only the redirection section of both trusted templates.
fn streams(template: &str, section: &str) -> Result<String> {
    let (before, tail) = template.split_once("    fn stdout(").ok_or_else(invalid)?;
    let (_, after) = tail.split_once("    fn status(").ok_or_else(invalid)?;
    Ok(format!("{before}{section}    fn status({after}")
        .replace("process host v1.", "process host v2."))
}

// Keep both previous command interfaces byte-stable. Only a checked
// local spawn selects the third version with an associated child type.
fn child_templates() -> Result<(String, String)> {
    let interface = streams(INTERFACE, include_str!("process/streams.inc"))?
        .replace("process host v2.", "process host v3.")
        .replace("    fn status(", "    type Child: crate::CrabsdenChild;\n    fn spawn(&mut self) -> ::std::io::Result<Self::Child>;\n    fn status(");
    let backend = streams(BACKEND, include_str!("process/streams_backend.inc"))?
        .replace("    fn status(", "    type Child = ::std::process::Child;\n    fn spawn(&mut self) -> ::std::io::Result<Self::Child> { ::std::process::Command::spawn(self) }\n    fn status(");
    Ok((
        format!("{interface}\n{}", include_str!("process/child.inc")),
        format!("{backend}\n{}", include_str!("process/child_backend.inc")),
    ))
}

// Result::unwrap_err and diagnostic formatters need the success type
// to implement Debug on both sides. Edit only the trusted definitions.
fn diagnostic_interface(interface: &str) -> String {
    interface.replace(
        "pub struct Crabsden",
        "#[derive(Debug)]\npub struct Crabsden",
    )
}

fn format_args(mac: &syn::Macro) -> Option<syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>> {
    crate::forward::validate::format_arguments(mac).ok()??;
    mac.parse_body_with(syn::punctuated::Punctuated::parse_terminated)
        .ok()
}

struct Uses<'a> {
    scope: &'a Scope,
    methods: &'a Methods,
    command: bool,
    streams: bool,
    spawns: usize,
    diagnostics: bool,
    referenced: BTreeSet<String>,
    forbidden: BTreeSet<String>,
    invalid: bool,
}

impl<'a> Uses<'a> {
    fn new(scope: &'a Scope, methods: &'a Methods) -> Self {
        Self {
            scope,
            methods,
            command: false,
            streams: false,
            spawns: 0,
            diagnostics: false,
            referenced: BTreeSet::new(),
            forbidden: BTreeSet::new(),
            invalid: false,
        }
    }
}
impl<'ast> Visit<'ast> for Uses<'_> {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(p) = &*call.func
            && process(&p.path)
        {
            self.invalid |= p.path.segments.len() != 4
                || p.qself.is_some()
                || call.args.len()
                    != usize::from(matches!(
                        name(&p.path.segments[3].ident).as_str(),
                        "new" | "from"
                    ))
                || (p.path.segments[3].ident == "from" && !self.scope.file(&call.args[0]));
            // An uncalled Stdio::from function item has no visible source
            // type. Only admit the checked, direct File conversion here.
            if p.path.segments.len() == 4 && p.path.segments[3].ident == "from" {
                self.visit_path(&p.path);
                for arg in &call.args {
                    self.visit_expr(arg);
                }
                return;
            }
        }
        visit::visit_expr_call(self, call);
    }
    fn visit_expr_path(&mut self, expr: &'ast syn::ExprPath) {
        self.invalid |= process(&expr.path)
            && expr.path.segments.len() == 4
            && expr.path.segments[3].ident == "from";
        visit::visit_expr_path(self, expr);
    }
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.streams |= call.method == "stdin";
        self.diagnostics |= matches!(name(&call.method).as_str(), "unwrap_err" | "expect_err");
        if let Some(key) = self.scope.method(call)
            && self
                .methods
                .candidates(call)
                .any(|candidate| *candidate == key)
        {
            self.referenced.insert(key);
        } else {
            if name(&call.method) == "spawn" {
                self.invalid |= !children::spawn(call);
                self.spawns += 1;
            }
            self.forbidden
                .extend(self.methods.candidates(call).cloned());
        }
        visit::visit_expr_method_call(self, call);
    }
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        if let syn::Stmt::Item(item) = stmt {
            // Nested items cannot capture an enclosing type parameter.
            let scope = Scope::default();
            let mut nested = Uses::new(&scope, self.methods);
            nested.visit_item(item);
            self.invalid |= nested.command || nested.invalid;
            self.forbidden.extend(nested.referenced);
            self.forbidden.extend(nested.forbidden);
        } else {
            visit::visit_stmt(self, stmt);
        }
    }
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some(args) = format_args(mac) {
            self.diagnostics = true;
            for arg in &args {
                self.visit_expr(arg);
            }
        } else {
            // Unsupported token trees may hide a renamed function or method.
            let mut work = vec![mac.tokens.clone()];
            while let Some(stream) = work.pop() {
                for token in stream {
                    match token {
                        proc_macro2::TokenTree::Ident(id) => {
                            self.visit_ident(&id);
                            let key = name(&id);
                            self.invalid |= matches!(
                                key.as_str(),
                                "Command" | "Stdio" | "Output" | "ExitStatus"
                            );
                            self.forbidden.insert(key);
                        }
                        proc_macro2::TokenTree::Group(g) => work.push(g.stream()),
                        _ => {}
                    }
                }
            }
        }
    }
    fn visit_ident(&mut self, id: &syn::Ident) {
        self.invalid |= RESERVED.contains(&name(id).as_str());
    }

    fn visit_path(&mut self, p: &'ast Path) {
        if process(p) {
            self.command = true;
            self.streams |= p.segments[2].ident == "Stdio";
            self.invalid |= p.segments.iter().any(|s| !s.arguments.is_none());
        } else if let Some(binding) = self.scope.path(p) {
            self.referenced.insert(binding);
        }
        visit::visit_path(self, p);
    }
}

struct Bind<'a> {
    scope: &'a Scope,
    required: &'a BTreeSet<String>,
    invalid: bool,
}

impl VisitMut for Bind<'_> {
    fn visit_path_mut(&mut self, p: &mut Path) {
        if process(p) {
            *p = match (
                name(&p.segments[2].ident).as_str(),
                p.segments.iter().nth(3).map(|s| name(&s.ident)).as_deref(),
            ) {
                ("Command", None) => parse_quote!(CrabsdenHost),
                ("Command", Some("new")) => parse_quote!(CrabsdenHost::new),
                ("Stdio", None) => parse_quote!(CrabsdenHost::Stream),
                ("Stdio", Some("from")) => parse_quote!(CrabsdenHost::stream_from_file),
                ("Stdio", Some("piped")) => parse_quote!(CrabsdenHost::stream_piped),
                ("Stdio", Some("inherit")) => parse_quote!(CrabsdenHost::stream_inherit),
                ("Stdio", Some("null")) => parse_quote!(CrabsdenHost::stream_null),
                ("Output", None) => parse_quote!(crate::CrabsdenOutput),
                ("ExitStatus", None) => parse_quote!(crate::CrabsdenExit),
                _ => {
                    self.invalid = true;
                    return;
                }
            };
        } else if self
            .scope
            .path(p)
            .is_some_and(|id| self.required.contains(&id))
        {
            if p.segments.iter().any(|s| !s.arguments.is_none()) {
                self.invalid = true;
                return;
            }
            if let Some(last) = p.segments.last_mut() {
                last.arguments = syn::PathArguments::AngleBracketed(parse_quote!(::<CrabsdenHost>));
            }
        } else {
            visit_mut::visit_path_mut(self, p);
        }
    }

    fn visit_expr_method_call_mut(&mut self, call: &mut syn::ExprMethodCall) {
        let affected = self
            .scope
            .method(call)
            .is_some_and(|id| self.required.contains(&id));
        visit_mut::visit_expr_method_call_mut(self, call);
        if affected
            && call
                .turbofish
                .replace(parse_quote!(::<CrabsdenHost>))
                .is_some()
        {
            self.invalid = true;
        }
    }

    fn visit_macro_mut(&mut self, mac: &mut syn::Macro) {
        if let Some(mut args) = format_args(mac) {
            for arg in &mut args {
                self.visit_expr_mut(arg);
            }
            mac.tokens = args.to_token_stream();
        }
    }
}

#[derive(Default)]
struct Graph {
    scopes: BTreeMap<String, Scope>,
    users: BTreeSet<String>,
    incoming: BTreeMap<String, Vec<String>>,
    forbidden: BTreeSet<String>,
    streams: bool,
    children: bool,
    diagnostics: bool,
    methods: Methods,
}

fn shadows_host(id: &str) -> bool {
    matches!(
        id,
        "std"
            | "AsRef"
            | "Sized"
            | "IntoIterator"
            | "Option"
            | "Vec"
            | "Ok"
            | "From"
            | "Into"
            | "bool"
            | "u8"
            | "u32"
            | "i32"
    )
}

impl Graph {
    fn scan(
        &mut self,
        owner: Option<String>,
        sig: &syn::Signature,
        block: &syn::Block,
    ) -> Result<()> {
        let key = owner.as_ref().map_or_else(
            || name(&sig.ident),
            |ty| format!("{ty}::{}", name(&sig.ident)),
        );
        let scope = Scope::new(owner, sig, block, &self.methods);
        let mut uses = Uses::new(&scope, &self.methods);
        uses.visit_signature(sig);
        uses.visit_block(block);
        if uses.spawns > 0 {
            if !children::checked(sig, block, uses.spawns) {
                return Err(invalid());
            }
            self.children = true;
        }
        if uses.invalid {
            return Err(invalid());
        }
        if uses.command {
            self.users.insert(key.clone());
        }
        self.streams |= uses.streams;
        self.diagnostics |= uses.diagnostics;
        self.forbidden.extend(uses.forbidden);
        for callee in uses.referenced {
            self.incoming.entry(callee).or_default().push(key.clone());
        }
        if self.scopes.insert(key, scope).is_some() {
            return Err(invalid());
        }
        Ok(())
    }

    fn collect(file: &syn::File) -> Result<Self> {
        let mut graph = Self {
            methods: Methods::new(file),
            ..Self::default()
        };
        for item in &file.items {
            if forward::defined_names(item)
                .iter()
                .any(|id| shadows_host(id))
            {
                return Err(invalid());
            }
            let rest;
            let dependency = match item {
                Item::Fn(f) => {
                    graph.scan(None, &f.sig, &f.block)?;
                    continue;
                }
                Item::Impl(i) if graph::subject(i).is_some() => {
                    let owner = graph::subject(i);
                    for member in &i.items {
                        if let syn::ImplItem::Fn(f) = member {
                            graph.scan(owner.clone(), &f.sig, &f.block)?;
                        }
                    }
                    let mut other = i.clone();
                    other.items.retain(|m| !matches!(m, syn::ImplItem::Fn(_)));
                    rest = Item::Impl(other);
                    &rest
                }
                _ => item,
            };
            let scope = Scope::default();
            let mut uses = Uses::new(&scope, &graph.methods);
            uses.visit_item(dependency);
            if uses.invalid || uses.command {
                return Err(invalid());
            }
            graph.forbidden.extend(uses.referenced);
            graph.forbidden.extend(uses.forbidden);
        }
        let mut work: Vec<_> = graph.users.iter().cloned().collect();
        while let Some(callee) = work.pop() {
            for caller in graph.incoming.get(&callee).into_iter().flatten() {
                if graph.users.insert(caller.clone()) {
                    work.push(caller.clone());
                }
            }
        }
        if !graph.users.iter().any(|k| !k.contains("::"))
            || graph.users.iter().any(|k| {
                graph.forbidden.contains(k)
                    || k.split_once("::")
                        .is_some_and(|(_, member)| graph.forbidden.contains(member))
            })
        {
            return Err(invalid());
        }
        Ok(graph)
    }

    fn bind(&self, key: &str, sig: &mut syn::Signature, block: &mut syn::Block) -> Result<()> {
        if !self.users.contains(key) {
            return Ok(());
        }
        if (key == "main" && entry_return(sig).is_none())
            || sig.constness.is_some()
            || sig.abi.is_some()
            || sig.asyncness.is_some()
            || sig.unsafety.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
        {
            return Err(invalid());
        }
        let mut bind = Bind {
            scope: &self.scopes[key],
            required: &self.users,
            invalid: false,
        };
        bind.visit_signature_mut(sig);
        bind.visit_block_mut(block);
        if bind.invalid {
            return Err(invalid());
        }
        sig.generics
            .params
            .push(parse_quote!(CrabsdenHost: crate::CrabsdenCommand));
        Ok(())
    }
}

pub(crate) fn lower(source: &mut String) -> Result<ProcessHost> {
    let mut file = forward::parse(source)?;
    let graph = Graph::collect(&file)?;
    for item in &mut file.items {
        match item {
            Item::Fn(f) => {
                let key = name(&f.sig.ident);
                if graph.users.contains(&key) && forward::is_test(f) {
                    return Err(invalid());
                }
                graph.bind(&key, &mut f.sig, &mut f.block)?;
            }
            Item::Impl(i) => {
                let Some(owner) = graph::subject(i) else {
                    continue;
                };
                for member in &mut i.items {
                    if let syn::ImplItem::Fn(f) = member {
                        graph.bind(
                            &format!("{owner}::{}", name(&f.sig.ident)),
                            &mut f.sig,
                            &mut f.block,
                        )?;
                    }
                }
            }
            _ => {}
        }
    }
    let (interface, backend) = if graph.children {
        child_templates()?
    } else if graph.streams {
        (
            streams(INTERFACE, include_str!("process/streams.inc"))?,
            streams(BACKEND, include_str!("process/streams_backend.inc"))?,
        )
    } else {
        (INTERFACE.to_owned(), BACKEND.to_owned())
    };
    let interface = if graph.diagnostics {
        diagnostic_interface(&interface)
    } else {
        interface
    };
    file.items.extend(forward::parse(&interface)?.items);
    *source = file
        .attrs
        .iter()
        .map(|attribute| attribute.to_token_stream().to_string())
        .chain(file.items.iter().map(|item| {
            let one = syn::File {
                shebang: None,
                attrs: vec![],
                items: vec![item.clone()],
            };
            let text = prettyplease::unparse(&one);
            if forward::parse(&text).is_ok_and(|parsed| parsed == one) {
                text
            } else {
                item.to_token_stream().to_string()
            }
        }))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(ProcessHost {
        functions: graph.users.into_iter().collect(),
        interface_sha256: digest(&interface),
        rust_backend_sha256: digest(&backend),
    })
}

// Only admit ordinary entry points with a known termination convention.
// The return spelling goes into a generated wrapper, so never splice user text.
pub(crate) fn entry_return(sig: &syn::Signature) -> Option<&'static str> {
    if !sig.inputs.is_empty()
        || sig.variadic.is_some()
        || sig.constness.is_some()
        || sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.abi.is_some()
    {
        return None;
    }
    match &sig.output {
        syn::ReturnType::Default => Some(""),
        syn::ReturnType::Type(_, ty) if **ty == parse_quote!(()) => Some(""),
        syn::ReturnType::Type(_, ty)
            if **ty == parse_quote!(::std::process::ExitCode)
                || **ty == parse_quote!(std::process::ExitCode) =>
        {
            Some(" -> ::std::process::ExitCode")
        }
        _ => None,
    }
}

// An unused exit impl can disappear during selection. Any other impl must
// name an independently declared type in the flattened file. Matching the
// last path segment alone would allow an alias to replace exit methods.
struct ImplementationCheck<'a> {
    nested: bool,
    required: &'a Item,
    owners: BTreeSet<String>,
    invalid: bool,
}

impl Visit<'_> for ImplementationCheck<'_> {
    fn visit_item(&mut self, item: &Item) {
        if let Item::Impl(implementation) = item {
            if self.nested {
                self.invalid = true;
                return;
            }
            if item == self.required {
                return;
            }
            let syn::Type::Path(ty) = implementation.self_ty.as_ref() else {
                self.invalid = true;
                return;
            };
            let owner = local(&ty.path).or_else(|| ty.path.get_ident().map(name));
            self.invalid |= ty.qself.is_some() || !owner.is_some_and(|o| self.owners.contains(&o));
        }
        let prior = std::mem::replace(&mut self.nested, true);
        visit::visit_item(self, item);
        self.nested = prior;
    }
}

// Supply real command execution only to an exact generated interface. A
// library caller must explicitly instantiate the generic host. Never inspect
// a comment or a name alone to decide which operations to bind.
pub(crate) fn bind(source: &str, rust: &mut String) -> Result<bool> {
    if !source.starts_with("#![targets(\"x86_64-linux\")]\n#![dialect(Rust)]\n")
        || !source.contains("CrabsdenCommand")
    {
        return Ok(false);
    }
    let file = forward::parse(rust)?;
    let (child_interface, child_backend) = child_templates()?;
    let has_children = forward::parse(&child_interface)?
        .items
        .first()
        .is_some_and(|item| file.items.contains(item));
    let extended = streams(INTERFACE, include_str!("process/streams.inc"))?;
    let is_extended = forward::parse(&extended)?
        .items
        .first()
        .is_some_and(|item| file.items.contains(item));
    let base = if has_children {
        &child_interface
    } else if is_extended {
        &extended
    } else {
        INTERFACE
    };
    let with_debug = forward::parse(&diagnostic_interface(base))?;
    let template = if with_debug
        .items
        .iter()
        .any(|item| matches!(item, Item::Struct(_)) && file.items.contains(item))
    {
        with_debug
    } else {
        forward::parse(base)?
    };
    if !file.items.iter().any(|i|matches!(i,Item::Fn(f) if f.sig.generics.params.first()==Some(&parse_quote!(CrabsdenHost: crate::CrabsdenCommand)))) {
        return Ok(false);
    }
    // A second binding could shadow an otherwise matching template.
    let names = file
        .items
        .iter()
        .flat_map(forward::defined_names)
        .collect::<Vec<_>>();
    if names.iter().any(|id| shadows_host(id))
        || file
            .items
            .iter()
            .any(|i| matches!(i, Item::Use(u) if forward::has_glob(&u.tree)))
    {
        return Err(invalid());
    }
    for required in &template.items {
        if forward::defined_names(required)
            .iter()
            .any(|key| names.iter().filter(|n| *n == key).count() != 1)
        {
            return Err(invalid());
        }
        if matches!(required, Item::Impl(_)) {
            let mut check = ImplementationCheck {
                nested: false,
                required,
                owners: file
                    .items
                    .iter()
                    .filter(|item| matches!(item, Item::Struct(_) | Item::Enum(_) | Item::Union(_)))
                    .flat_map(forward::defined_names)
                    .filter(|id| !RESERVED.contains(&id.as_str()))
                    .collect(),
                invalid: false,
            };
            check.visit_file(&file);
            if check.invalid || file.items.iter().filter(|i| *i == required).count() > 1 {
                return Err(invalid());
            }
            continue;
        }
        if file.items.iter().filter(|i| *i == required).count() != 1 {
            return Err(invalid());
        }
    }
    rust.push('\n');
    if has_children {
        rust.push_str(&child_backend);
    } else if is_extended {
        rust.push_str(&streams(
            BACKEND,
            include_str!("process/streams_backend.inc"),
        )?);
    } else {
        rust.push_str(BACKEND);
    }
    Ok(true)
}
