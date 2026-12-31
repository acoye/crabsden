//! Resolve a direct RustCrypto dependency, limiting the substitute to
//! computations that observe bytes, never the state or output representation.
use super::{BTreeMap, BTreeSet, Closure, Diagnostic, Index, Item, ModuleId, Result, name};
use syn::{
    Expr, Pat, Path,
    visit::{self, Visit},
};

pub(in crate::modules) const SUPPORT: &str = include_str!("sha256/runtime.rs");
const TYPE: &str = "__CrabsdenSha256";

fn invalid() -> Diagnostic {
    Diagnostic::new(
        "digest-dependency",
        "expected local sha2 0.10 Sha256 computations with a byte slice or fixed byte field and unambiguous dispatch",
    )
}

pub(in crate::modules) fn check_manifest(
    base: &std::path::Path,
    manifest: &toml::Value,
    rustix_fs: bool,
    lock: &str,
) -> Result<()> {
    let package = manifest.get("package").ok_or_else(invalid)?;
    let lib = manifest.get("lib");
    let version = manifest
        .get("dependencies")
        .and_then(|d| d.get("sha2"))
        .and_then(toml::Value::as_str);
    if !matches!(version, Some("0.10" | "0.10.9" | "=0.10.9"))
        || !matches!(
            package.get("edition").and_then(toml::Value::as_str),
            Some("2018" | "2021" | "2024")
        )
        || package.get("workspace").is_some()
        || base.join(".cargo").try_exists().map_err(|_| invalid())?
        || package.get("name").and_then(toml::Value::as_str) == Some("sha2")
        || lib
            .and_then(|t| t.get("name"))
            .and_then(toml::Value::as_str)
            == Some("sha2")
        || lib.and_then(|t| t.get("edition")).is_some()
        || ["bin", "example", "test", "bench"]
            .iter()
            .filter_map(|k| manifest.get(k).and_then(toml::Value::as_array))
            .flatten()
            .any(|target| target.get("edition").is_some())
        || ["patch", "replace", "target", "workspace"]
            .iter()
            .any(|k| manifest.get(k).is_some())
        || ["dev-dependencies", "dev_dependencies"]
            .iter()
            .any(|k| manifest.get(k).and_then(|d| d.get("sha2")).is_some())
        || base
            .ancestors()
            .skip(1)
            .any(|p| match std::fs::symlink_metadata(p.join("Cargo.toml")) {
                Ok(_) => true,
                Err(e) => e.kind() != std::io::ErrorKind::NotFound,
            })
    {
        return Err(invalid());
    }
    let data: toml::Value = toml::from_str(lock).map_err(|_| invalid())?;
    let packages = data
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(invalid)?;
    let pinned = |key: &str, version: &str, checksum: &str| {
        let mut matches = packages
            .iter()
            .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some(key));
        matches.next().is_some_and(|p| {
            p.get("version").and_then(toml::Value::as_str) == Some(version)
                && p.get("checksum").and_then(toml::Value::as_str) == Some(checksum)
                && p.get("source").and_then(toml::Value::as_str)
                    == Some("registry+https://github.com/rust-lang/crates.io-index")
        }) && matches.next().is_none()
    };
    if !pinned(
        "sha2",
        "0.10.9",
        "a7507d819769d01a365ab707794a4084392c824f54a7a6a7862f8c3d0892b283",
    ) {
        return Err(invalid());
    }
    if rustix_fs {
        // The reviewed rustix fs namespace has no extension trait for our
        // calls. A substituted package could add one, even under an alias.
        let dep = manifest
            .get("dependencies")
            .and_then(|d| d.get("rustix"))
            .and_then(toml::Value::as_table)
            .ok_or_else(invalid)?;
        if dep.len() != 2
            || dep.get("version").and_then(toml::Value::as_str) != Some("1")
            || !matches!(dep.get("features").and_then(toml::Value::as_array).map(Vec::as_slice),Some([f]) if f.as_str()==Some("fs"))
            || ["dev-dependencies", "dev_dependencies"]
                .iter()
                .any(|k| manifest.get(k).and_then(|d| d.get("rustix")).is_some())
            || !pinned(
                "rustix",
                "1.1.6",
                "e5e76742e5294153d4dde1207dbec5bdd81eef6fabdc0d2118babadabfd858aa",
            )
        {
            return Err(invalid());
        }
    }
    Ok(())
}

// The caller has already checked generic parameters and block-local items.
pub(super) fn constructor(index: &Index<'_>, module: &ModuleId, path: &Path) -> bool {
    if path.leading_colon.is_some()
        || path.segments.len() != 2
        || path.segments.iter().any(|s| !s.arguments.is_none())
    {
        return false;
    }
    let member = &path.segments[1].ident;
    (member == "new" || member == "digest")
        && index.derive_import(module, &name(&path.segments[0].ident)).is_some_and(|import|
            matches!(import.path.as_slice(), [root, member] if root == "sha2" && member == "Sha256"))
        && !index.bound(module, "sha2")
        && index.imports_digest(module)
}

fn call<'a>(expr: &'a Expr, member: &str, arity: usize) -> Option<&'a syn::ExprCall> {
    let Expr::Call(c) = expr else { return None };
    let Expr::Path(p) = &*c.func else { return None };
    let s = &p.path.segments;
    (c.args.len() == arity
        && p.qself.is_none()
        && s.len() == 3
        && s[0].ident == "crate"
        && s[1].ident == TYPE
        && s[2].ident == member)
        .then_some(c)
}

fn state(local: &syn::Local) -> Option<String> {
    let Pat::Ident(p) = &local.pat else {
        return None;
    };
    let init = local.init.as_ref()?;
    if p.by_ref.is_some() || p.subpat.is_some() || init.diverge.is_some() {
        return None;
    }
    call(&init.expr, "new", 0).map(|_| name(&p.ident))
}

#[derive(Default)]
struct Bindings {
    counts: BTreeMap<String, usize>,
    states: BTreeSet<String>,
}

impl Visit<'_> for Bindings {
    fn visit_local(&mut self, local: &syn::Local) {
        if let Some(key) = state(local) {
            self.states.insert(key);
        }
        visit::visit_local(self, local);
    }
    fn visit_pat_ident(&mut self, p: &syn::PatIdent) {
        *self.counts.entry(name(&p.ident)).or_default() += 1;
        visit::visit_pat_ident(self, p);
    }
}

struct Guard<'a> {
    byte_fields: &'a BTreeSet<(String, String)>,
    byte_consumers: &'a BTreeSet<String>,
    states: BTreeSet<String>,
    invalid: bool,
}

impl Guard<'_> {
    fn receiver(&self, m: &syn::ExprMethodCall) -> bool {
        m.turbofish.is_none()
            && matches!(&*m.receiver, Expr::Path(p) if p.qself.is_none() &&
            p.path.get_ident().is_some_and(|id| self.states.contains(&name(id))))
    }

    fn output(&mut self, e: &Expr) -> bool {
        if let Some(c) = call(e, "digest", 1) {
            self.visit_expr(&c.args[0]);
            return true;
        }
        matches!(e,Expr::MethodCall(m) if self.receiver(m) && m.method=="finalize" && m.args.is_empty())
    }
}

impl Visit<'_> for Guard<'_> {
    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        // A direct, resolved free function with a concrete byte slice
        // parameter observes neither the state nor the output container.
        // Do not infer this from a method name or a generic AsRef bound.
        if call.attrs.is_empty()
            && call.args.len() == 1
            && let Some(path) = super::host_calls::direct(call)
            && let Some(callee) = super::host_calls::local(path)
            && self.byte_consumers.contains(&callee)
            && let Expr::Reference(r) = &call.args[0]
            && r.attrs.is_empty()
            && r.mutability.is_none()
            && self.output(&r.expr)
        {
            return;
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_struct(&mut self, expr: &syn::ExprStruct) {
        let path = &expr.path;
        if expr.qself.is_some()
            || path.leading_colon.is_some()
            || path.segments.len() != 2
            || path.segments[0].ident != "crate"
            || path.segments.iter().any(|s| !s.arguments.is_none())
        {
            return visit::visit_expr_struct(self, expr);
        }
        let record = name(&path.segments[1].ident);
        for attr in &expr.attrs {
            self.visit_attribute(attr);
        }
        self.visit_path(path);
        for field in &expr.fields {
            // The original output and the adapter output have different
            // types. Only a fixed destination witnessed in this slice can
            // force both Into calls to produce the same byte array.
            if field.attrs.is_empty()
                && let syn::Member::Named(label) = &field.member
                && self.byte_fields.contains(&(record.clone(), name(label)))
                && let Expr::MethodCall(m) = &field.expr
                && m.attrs.is_empty()
                && m.method == "into"
                && m.turbofish.is_none()
                && m.args.is_empty()
                && self.output(&m.receiver)
            {
                continue;
            }
            self.visit_field_value(field);
        }
        if let Some(rest) = &expr.rest {
            self.visit_expr(rest);
        }
    }

    fn visit_signature(&mut self, sig: &syn::Signature) {
        self.invalid |= sig.asyncness.is_some() && !self.states.is_empty();
        visit::visit_signature(self, sig);
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        // Formatting a byte slice may need this trait for write!. Its
        // methods cannot change dispatch on any supported digest operation.
        self.invalid |=
            item != &syn::parse_quote!(
                use std::fmt::Write;
            ) && item
                != &syn::parse_quote!(
                    use ::std::fmt::Write;
                );
    }

    fn visit_local(&mut self, local: &syn::Local) {
        if state(local).is_none() {
            visit::visit_local(self, local);
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Closure(_) | Expr::Async(_) | Expr::Await(_) if !self.states.is_empty() => {
                // A captured state could make the representation observable.
                self.invalid = true;
                return;
            }
            Expr::MethodCall(m) if m.args.len() == 1 && m.turbofish.is_none() => {
                if self.receiver(m) && m.method == "update" {
                    self.visit_expr(&m.args[0]);
                    return;
                }
                if (m.method == "copy_from_slice" || m.method == "write_all")
                    && let Expr::Reference(r) = &m.args[0]
                    && r.mutability.is_none()
                    && self.output(&r.expr)
                {
                    self.visit_expr(&m.receiver);
                    return;
                }
            }
            Expr::Index(i) if matches!(&*i.index, Expr::Range(_)) && self.output(&i.expr) => {
                self.visit_expr(&i.index);
                return;
            }
            Expr::Path(p)
                if p.path
                    .get_ident()
                    .is_some_and(|id| self.states.contains(&name(id))) =>
            {
                self.invalid = true;
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }

    fn visit_ident(&mut self, id: &syn::Ident) {
        // Any mention not consumed above can expose the substitute.
        self.invalid |= id == TYPE;
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        let tokens = mac.tokens.to_string();
        self.invalid |= tokens.contains(TYPE) || self.states.iter().any(|id| tokens.contains(id));
    }
}

#[derive(Default)]
struct Conflicts(bool);

impl Visit<'_> for Conflicts {
    fn visit_signature(&mut self, sig: &syn::Signature) {
        if sig.receiver().is_some()
            && matches!(
                name(&sig.ident).as_str(),
                "copy_from_slice" | "write_all" | "finalize" | "update" | "into"
            )
        {
            self.0 = true;
        }
    }

    fn visit_item_mod(&mut self, _: &syn::ItemMod) {
        // The graph visitor walks every inline and out-of-line module once.
    }
}

pub(super) fn check(
    index: &Index<'_>,
    closure: &Closure,
    serde_imports: &mut super::serde_derive::Imports,
) -> Result<bool> {
    // Conservatively reject collisions with the template and user-defined
    // consumers where an argument's exact type might affect dispatch.
    let mut conflicts = Conflicts::default();
    for (module, source) in &index.graph.modules {
        for item in &source.items {
            conflicts.visit_item(item);
        }
        if [
            TYPE, "AsRef", "Into", "u8", "u32", "u64", "usize", "sha2", "rustix", "std", "core",
            "alloc",
        ]
        .iter()
        .any(|id| index.bound(module, id))
        {
            return Err(invalid());
        }
    }
    if conflicts.0 {
        return Err(invalid());
    }
    // Unknown imports, even `as _`, can change method priority on a
    // digest or its destination. Check the original caller scope.
    let mut rustix_fs = false;
    for owner in &closure.sha256 {
        for item in &index.graph.module(owner)?.items {
            if !matches!(item, Item::Use(_)) {
                continue;
            }
            for key in super::forward::defined_names(item) {
                let import = index.derive_import(owner, &key).ok_or_else(invalid)?;
                let path = &import.path;
                let root = path.first().map(name).ok_or_else(invalid)?;
                if matches!(root.as_str(), "core" | "alloc" | "std")
                    || (root == "sha2"
                        && matches!(path.as_slice(), [_, ty] if ty=="Digest" || ty=="Sha256"))
                    || index.known_import(owner, import)
                {
                    continue;
                }
                if (!closure.serde_omissions.is_empty()
                    || closure.json_operations.contains("serialize_argument"))
                    && root == "serde"
                    && matches!(path.as_slice(), [_, key] if key=="Serialize" || key=="Deserialize")
                    && serde_imports.passive(index, closure, owner, path)
                {
                    continue;
                }
                if root == "rustix" && matches!(path.as_slice(), [_, fs, _] if fs=="fs") {
                    rustix_fs = true;
                    continue;
                }
                return Err(invalid());
            }
        }
    }
    let bytes: syn::Type = syn::parse_quote!([u8; 32]);
    let mut fixed_returns = vec![bytes.clone()];
    let slice: syn::Type = syn::parse_quote!(&[u8]);
    let mut byte_consumers = BTreeSet::new();
    let mut byte_fields = BTreeSet::new();
    for item in closure.items.values() {
        if let Item::Fn(f) = item
            && f.sig.generics.params.is_empty()
            && f.sig.generics.where_clause.is_none()
            && f.sig.variadic.is_none()
            && f.sig.inputs.len() == 1
            && let Some(syn::FnArg::Typed(arg)) = f.sig.inputs.first()
            && arg.attrs.is_empty()
            && *arg.ty == slice
        {
            byte_consumers.insert(name(&f.sig.ident));
        }
        if let Item::Type(t) = item
            && t.generics.params.is_empty()
            && *t.ty == bytes
        {
            let id = &t.ident;
            fixed_returns.push(syn::parse_quote!(crate::#id));
        }
        if let Item::Struct(s) = item
            && s.generics.params.is_empty()
        {
            for f in &s.fields {
                if let Some(label) = &f.ident
                    && f.ty == bytes
                {
                    byte_fields.insert((name(&s.ident), name(label)));
                }
            }
        }
    }
    for item in closure.items.values() {
        let mut names = Bindings::default();
        names.visit_item(item);
        if names
            .states
            .iter()
            .any(|key| names.counts.get(key) != Some(&1))
        {
            return Err(invalid());
        }
        let mut guard = Guard {
            states: names.states,
            byte_fields: &byte_fields,
            byte_consumers: &byte_consumers,
            invalid: false,
        };
        // A declared fixed-size byte return forces the same Into target
        // as a fixed byte field. Inspect the tail's digest input as usual
        // and continue checking the complete signature and preceding body.
        if let Item::Fn(f) = item
            && f.sig.generics.params.is_empty()
            && let syn::ReturnType::Type(_, ty) = &f.sig.output
            && fixed_returns.contains(ty)
            && let Some(syn::Stmt::Expr(Expr::MethodCall(m), None)) = f.block.stmts.last()
            && m.attrs.is_empty()
            && m.method == "into"
            && m.turbofish.is_none()
            && m.args.is_empty()
            && guard.output(&m.receiver)
        {
            let mut prefix = f.clone();
            prefix.block.stmts.pop();
            guard.visit_item_fn(&prefix);
        } else {
            guard.visit_item(item);
        }
        if guard.invalid {
            return Err(invalid());
        }
    }
    Ok(rustix_fs)
}

#[cfg(test)]
mod tests {
    include!("sha256/runtime.rs");
    use sha2::{Digest, Sha256};

    #[test]
    fn one_shot_and_incremental_match_rustcrypto() {
        let data = (0..=u8::MAX).cycle().take(65537).collect::<Vec<_>>();
        for n in (0..=260).chain([511, 512, 513, 8191, 8192, 8193, 65535, 65536, 65537]) {
            let bytes = &data[..n];
            let expected: [u8; 32] = Sha256::digest(bytes).into();
            assert_eq!(__CrabsdenSha256::digest(bytes), expected, "length {n}");
            for step in [1, 17, 63, 64, 65, 1234] {
                let mut h = __CrabsdenSha256::new();
                h.update([]);
                for part in bytes.chunks(step) {
                    h.update(part);
                }
                assert_eq!(h.finalize(), expected, "length {n}, step {step}");
            }
        }
    }
}
