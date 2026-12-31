//! Reconstruct the native file tree from archived declarations. The names
//! are never used to open files, even when the input directory still exists.
use super::{Contract, binding, contract, crate_total, doc, parse_file};
use crate::{
    crate_target::TargetReport,
    package::{Package, digest},
    tree,
};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, visit::Visit};

#[cfg(test)]
fn select_package(
    pkg: &Package,
    target: &TargetReport,
    function: &str,
) -> Result<Contract, String> {
    plan(pkg, target, Some(function))?
        .remove(function)
        .ok_or("selection missing".into())
}

// Resolve contracts and generated bodies together. All-functions selection
// uses the same archived bytes and visits each module exactly once.
pub(in super::super) fn plan(
    pkg: &Package,
    target: &TargetReport,
    only: Option<&str>,
) -> Result<BTreeMap<String, Contract>, String> {
    if target.edition != "2024"
        || !target.root.ends_with(".rt")
        || !tree::valid_path(&target.root, tree::Language::Rattle)
    {
        return Err("native proofs require an edition 2024 Rattle root".into());
    }
    if let Some(function) = only
        && !function
            .split("::")
            .all(|part| binding(part) && syn::parse_str::<syn::Ident>(part).is_ok())
    {
        return Err("expected a canonical native function path".into());
    }
    let base = target.root.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut pending = vec![String::new()];
    crate::anneal::validate_set(target.files.values().map(|file| file.output.as_str()))
        .map_err(|error| error.to_string())?;
    let mut remaining = target.files.iter().collect::<BTreeMap<_, _>>();
    let mut total = false;
    let mut selected = BTreeMap::new();
    while let Some(module) = pending.pop() {
        let root = module.is_empty();
        let (input, output) = if root {
            let stem = if target.binary { "main" } else { "lib" };
            (target.root.clone(), format!("src/{stem}.rs"))
        } else {
            // tree::Location::Named resolves native files as foo.rt, with
            // descendants in foo/. foo/mod.rs and foo.rs are Rust dialect
            // and cannot supply native contracts. foo/mod.rt is not loaded.
            let stem = module.replace("::", "/");
            let input = if base.is_empty() {
                format!("{stem}.rt")
            } else {
                format!("{base}/{stem}.rt")
            };
            (input, format!("src/{stem}.rs"))
        };
        let report = remaining
            .remove(&input)
            .ok_or("missing or repeated native module")?;
        let source = pkg
            .file(&format!("formal/rattle/{input}"))
            .ok_or("missing archived native module")?;
        if report.input_sha256 != digest(source) || report.output != output {
            return Err("native module source or output path mismatch".into());
        }
        let mut parsed = parse_file(source, root && target.binary)?;
        let default = crate_total(&parsed.file)?;
        if root {
            total = default;
        } else if default {
            return Err("only a crate root may establish native default totality".into());
        }
        let rust = pkg.file(&output).ok_or("missing generated native module")?;
        let mut generated = syn::parse_file(rust).map_err(|error| error.to_string())?;
        // A selected byte function can coexist with ghost implementations
        // for the core token. Check both imports and the whole support module
        // before excluding this pair from the free-function namespace.
        if root && only.is_some() && report.sync_adaptations == Some(1) {
            let import: Item = syn::parse_quote!(
                use core::marker::Brand;
            );
            let local: Item = syn::parse_quote!(
                use crate::__rr_sync::Brand;
            );
            let support: Item = syn::parse_str(crate::crate_target::BRAND_MODULE).unwrap();
            let index = parsed
                .file
                .items
                .iter()
                .position(|i| *i == import)
                .ok_or("expected the standard Brand import")?;
            if generated.items.pop() != Some(support) || generated.items.get(index) != Some(&local)
            {
                return Err("generated token support changed".into());
            }
            parsed.file.items.remove(index);
            generated.items.remove(index);
        }
        if only.is_some() {
            exclude_test_modules(source, &mut parsed.file, &mut generated)?;
        }
        let children = declarations(&parsed.file, false)?;
        let data = |i: &&Item| matches!(i, Item::Const(_) | Item::Static(_));
        if !parsed
            .file
            .items
            .iter()
            .filter(data)
            .eq(generated.items.iter().filter(data))
        {
            return Err("immutable native data changed".into());
        }
        if crate_total(&generated)? || declarations(&generated, root && target.binary)? != children
        {
            return Err("generated native module declarations changed".into());
        }
        if only.is_none() {
            // A serviceable standalone selection can have unsupported neighbors.
            // Never omit methods, generated implementations or hidden callables
            // when the user requested the entire inventory.
            if parsed
                .file
                .items
                .iter()
                .chain(&generated.items)
                .any(|it| !matches!(it, Item::Fn(_) | Item::Mod(_)))
                || parsed.erasures.iter().any(|e| {
                    matches!(
                        e.kind.as_str(),
                        "model-impl" | "model-import" | "ghost-member"
                    )
                })
            {
                return Err("all-functions requires only free functions and file modules".into());
            }
        }
        let originals = functions(&parsed.file);
        let emitted = functions(&generated);
        let mut bodies = emitted.clone();
        let mut checked_helpers = BTreeSet::new();
        let specs = pkg.file("formal/rattle/specs/Lib.antt");
        let classify = |f| contract(&parsed, &originals, source, specs, f, total);
        for item in &parsed.file.items {
            let Item::Fn(f) = item else { continue };
            let leaf = f.sig.ident.to_string();
            let path = if root {
                leaf.clone()
            } else {
                format!("{module}::{leaf}")
            };
            if only.is_some_and(|p| p != path) {
                continue;
            }
            if !binding(&leaf) || syn::parse_str::<syn::Ident>(&leaf).is_err() {
                return Err("expected a canonical native function path".into());
            }
            let proof = classify(f).map_err(|why| format!("{path}: {why}"))?;
            let entry = target.binary && path == "main";
            let symbol = if entry { "__rr_entry" } else { &leaf };
            let body = bodies
                .remove(symbol)
                .ok_or("selected function is absent from generated module")?;
            // A matching proof shape alone cannot bind the signature, local
            // names or attributes of the generated item to the archived one.
            if !unchanged(f, body, entry) {
                return Err(format!("{path}: generated native function changed"));
            }
            if let Contract::Natural(n) = &proof {
                n.check(|helper| {
                    let original = originals
                        .get(helper)
                        .ok_or("missing natural-bound helper")?;
                    let rust = emitted
                        .get(helper)
                        .ok_or("missing generated natural-bound helper")?;
                    if !unchanged(original, rust, false) {
                        return Err(format!("{path}: generated natural-bound helper changed"));
                    }
                    classify(original)
                })?;
            } else if let Contract::GuardedCall(helper) = &proof {
                let original = originals
                    .get(helper)
                    .ok_or("missing guarded Boolean helper")?;
                let rust = emitted
                    .get(helper)
                    .ok_or("missing generated Boolean helper")?;
                if classify(original)? != Contract::GuardedSecond
                    || !unchanged(original, rust, false)
                {
                    return Err(format!(
                        "{path}: expected an unchanged guarded Boolean helper"
                    ));
                }
            } else if let Contract::PredicateCall(helper) = &proof {
                // Only a direct transport can discharge this contract. Do
                // not follow further calls or assume another job succeeded.
                if checked_helpers.insert(helper.clone()) {
                    let original = originals
                        .get(helper)
                        .ok_or("missing local transport helper")?;
                    let rust = emitted
                        .get(helper)
                        .ok_or("missing generated transport helper")?;
                    if classify(original)? != Contract::PredicateTransport
                        || !unchanged(original, rust, false)
                    {
                        return Err(format!(
                            "{path}: expected an unchanged predicate transport helper"
                        ));
                    }
                }
            }
            super::super::check_body(body, &proof)
                .map_err(|error| format!("{path}: {}", error.message))?;
            if selected.insert(path, proof).is_some() {
                return Err("duplicate native function".into());
            }
        }
        if only.is_none() {
            if root && target.binary {
                let adapter = bodies
                    .remove("main")
                    .ok_or("missing process entry adapter")?;
                if !selected.contains_key("main")
                    || *adapter
                        != syn::parse_quote!(
                            fn main() -> ::std::process::ExitCode {
                                ::std::process::ExitCode::from(__rr_entry())
                            }
                        )
                {
                    return Err("unexpected process entry adapter".into());
                }
            }
            if !bodies.is_empty() {
                return Err("additional generated function outside the native inventory".into());
            }
        }
        for child in children {
            pending.push(if root {
                child
            } else {
                format!("{module}::{child}")
            });
        }
    }
    if !remaining.is_empty() {
        return Err("undeclared file in native package".into());
    }
    if selected.is_empty() {
        return Err("no matching native contract functions".into());
    }
    Ok(selected)
}

pub(super) fn functions(file: &syn::File) -> BTreeMap<String, &syn::ItemFn> {
    file.items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some((f.sig.ident.to_string(), f)),
            _ => None,
        })
        .collect()
}

fn unchanged(source: &syn::ItemFn, generated: &syn::ItemFn, entry: bool) -> bool {
    // parse_file already masks the proof clauses, leaving the totality
    // marker for classification. Only the binary root changes its name.
    let mut expected = source.clone();
    expected.attrs.retain(|a| !a.path().is_ident("total"));
    if entry {
        expected.sig.ident = syn::parse_quote!(__rr_entry);
    }
    expected == *generated
}

#[derive(Default)]
struct ConditionalOrMacro(bool);

impl<'ast> Visit<'ast> for ConditionalOrMacro {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.0 |= attr
            .path()
            .get_ident()
            .is_some_and(|id| matches!(crate::forward::name(id).as_str(), "cfg" | "cfg_attr"));
        syn::visit::visit_attribute(self, attr);
    }
    fn visit_macro(&mut self, _: &'ast syn::Macro) {
        self.0 = true;
    }
}

// The ordinary library build never loads an inline #[cfg(test)] module.
// Check it against a fresh projection, including any status wrappers, before
// excluding it from a single production selection. The archived and compiled
// files still contain the module. All-functions selection cannot skip it.
fn exclude_test_modules(
    source: &str,
    parsed: &mut syn::File,
    generated: &mut syn::File,
) -> Result<(), String> {
    let guard: syn::Attribute = syn::parse_quote!(#[cfg(test)]);
    let mut indices = parsed
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let Item::Mod(m) = item else { return None };
            (m.unsafety.is_none()
                && m.content.is_some()
                && binding(&m.ident.to_string())
                && m.attrs.iter().filter(|a| !doc(&a.meta)).eq([&guard]))
            .then_some(i)
        })
        .rev()
        .peekable();
    if indices.peek().is_none() {
        return Ok(());
    }
    let mut projected = crate::reverse::project(source)
        .map_err(|e| e.to_string())?
        .rust;
    crate::crate_target::test_status::adapt(&mut projected).map_err(|e| e.to_string())?;
    let check = syn::parse_file(&projected).map_err(|e| e.to_string())?;
    let indices = indices.collect::<Vec<_>>();
    for i in indices {
        let Some(expected @ Item::Mod(_)) = check.items.get(i) else {
            return Err("unmatched test module".into());
        };
        if generated.items.get(i) != Some(expected) {
            return Err("generated test module changed".into());
        }
        parsed.items.remove(i);
        generated.items.remove(i);
    }
    Ok(())
}

pub(super) fn declarations(
    file: &syn::File,
    binary_output: bool,
) -> Result<BTreeSet<String>, String> {
    let mut unsupported = ConditionalOrMacro::default();
    unsupported.visit_file(file);
    if file.shebang.is_some() || unsupported.0 {
        return Err("expected unconditional native declarations without macros".into());
    }
    let mut names = BTreeSet::new();
    let mut children = BTreeSet::new();
    for item in &file.items {
        match item {
            Item::Mod(m)
                if m.content.is_none()
                    && m.unsafety.is_none()
                    && m.attrs.iter().all(|attr| doc(&attr.meta))
                    && binding(&m.ident.to_string()) =>
            {
                children.insert(m.ident.to_string());
            }
            Item::Fn(_) | Item::Struct(_) | Item::Trait(_) | Item::Impl(_) => {}
            item if super::character::literal(item) => {}
            _ => return Err("unsupported item or import in native contract scope".into()),
        }
        for name in crate::forward::defined_names(item) {
            let entry = binary_output && matches!(item, Item::Fn(f) if f.sig.ident == "__rr_entry");
            if !(entry || binding(&name)) || !names.insert(name) {
                return Err("duplicate or shadowing native binding".into());
            }
        }
    }
    Ok(children)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const NESTED: &str = "nested::ops::mirror";
    const LEAF: &str = "pub fn mirror(b: u8) -> u8 ensures { result ≡ b } { b }";

    fn package(root: &str, leaf: &str) -> (Package, TargetReport) {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("lib.rt"), root).unwrap();
        fs::write(src.join("nested.rt"), "/// Inner functions.\npub mod ops;").unwrap();
        fs::write(src.join("nested/ops.rt"), leaf).unwrap();
        let mut pkg = crate::crate_target::preserve_rattle(dir.path(), "sample", None).unwrap();
        let target = pkg.report.crate_target.take().unwrap();
        // Selection runs after the original source directory disappears.
        (pkg, target)
    }

    #[test]
    fn distinguishes_root_and_nested_functions_and_inherits_crate_totality() {
        let (pkg, target) = package(
            "#![total]\npub mod nested; pub fn mirror() -> u8 ensures { result ≡ 5 } { 5 }",
            LEAF,
        );
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::Identity)
        );
        assert_eq!(
            select_package(&pkg, &target, "mirror"),
            Ok(Contract::Constant(5))
        );
        for invalid in [
            "nested::mirror",
            "ops::mirror",
            "crate::nested::ops::mirror",
            "::nested::ops::mirror",
            "nested::::ops::mirror",
            "nested/ops::mirror",
            "nested::r#ops::mirror",
            "nested::ops::mirror ",
            "nested::ops::mirror!()",
            "nested::ops::mirror\n",
            "nested::ops::mirror\"",
            "nested::ops::mirror::",
        ] {
            assert!(
                select_package(&pkg, &target, invalid).is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn selected_items_match_the_archive_even_when_their_proof_shape_survives() {
        let leaf = "#[inline] #[total] pub fn mirror(b: u8) -> u8 ensures { result ≡ b } { b }";
        let (mut pkg, target) = package("pub mod nested;", leaf);
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::Identity)
        );
        assert!(plan(&pkg, &target, None).is_ok());
        let path = "src/nested/ops.rs";
        let rust = pkg.file(path).unwrap().to_owned();
        for changed in [
            rust.replace("#[inline]", ""),
            rust.replace("pub fn", "fn"),
            rust.replace("b: u8", "other: u8")
                .replace("{ b }", "{ other }"),
        ] {
            assert_ne!(changed, rust);
            pkg.add(path, changed);
            assert!(select_package(&pkg, &target, NESTED).is_err());
            assert!(plan(&pkg, &target, None).is_err());
        }

        // The literal template would accept the generated body even though
        // the archived computation is a different expression.
        let (mut pkg, target) = package(
            "pub mod nested;",
            "#[total] pub fn mirror() -> u8 ensures { result ≡ 5 } { 2 + 3 }",
        );
        pkg.add(path, "pub fn mirror() -> u8 { 5 }".into());
        assert!(select_package(&pkg, &target, NESTED).is_err());
    }

    #[test]
    fn entry_renaming_preserves_the_original_signature_and_attributes() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("src")).unwrap();
        fs::write(
            dir.path().join("src/main.rt"),
            "/// Status.\n#[total] fn main() -> u8 ensures { result ≡ 5 } { 5 }",
        )
        .unwrap();
        let mut pkg = crate::crate_target::preserve_rattle(dir.path(), "sample", None).unwrap();
        let target = pkg.report.crate_target.take().unwrap();
        assert_eq!(
            select_package(&pkg, &target, "main"),
            Ok(Contract::Constant(5))
        );
        assert!(plan(&pkg, &target, None).is_ok());
        let path = "src/main.rs";
        let rust = pkg.file(path).unwrap().to_owned();
        for changed in [
            rust.replace("-> u8", "-> u16"),
            rust.replace("Status.", "Other."),
            rust.replace("fn __rr_entry", "pub fn __rr_entry"),
        ] {
            assert_ne!(changed, rust);
            pkg.add(path, changed);
            assert!(select_package(&pkg, &target, "main").is_err());
            assert!(plan(&pkg, &target, None).is_err());
        }
    }

    #[test]
    fn caller_tracking_must_be_preserved_on_the_exact_selected_function() {
        let tracked = format!("#[track_caller] {LEAF}");
        let (mut pkg, target) = package("pub mod nested;", &format!("#[total] {tracked}"));
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::Identity)
        );
        let path = "src/nested/ops.rs";
        let original = pkg.file(path).unwrap().to_owned();
        assert!(original.contains("#[track_caller]"));
        for replacement in [
            original.replace("#[track_caller]", ""),
            original.replace("#[track_caller]", "#[track_caller()]"),
            format!("#[track_caller] {original}"),
            original.replace("{ b }", "{ 1 }"),
        ] {
            assert_ne!(replacement, original);
            pkg.add(path, replacement);
            assert!(select_package(&pkg, &target, NESTED).is_err());
        }
        let (mut unmarked, target) = package("#![total]\npub mod nested;", LEAF);
        for added in [original.replace("track_caller", "r#track_caller"), original] {
            unmarked.add(path, added);
            assert!(select_package(&unmarked, &target, NESTED).is_err());
        }
    }

    #[test]
    fn character_proofs_require_unchanged_passive_data_and_the_actual_cast() {
        let leaf = "static TABLE: [char; 2] = ['a', 'b'];
            struct Tag { mark: char }
            const DEMO: Tag = Tag { mark: 'c' };
            pub fn mirror(id: u8) -> char ensures { result ≡ id } { id as char }";
        let root = "#![total]\npub mod nested;";
        let (mut pkg, target) = package(root, leaf);
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::ByteToChar)
        );
        assert!(plan(&pkg, &target, None).is_err());
        let path = "src/nested/ops.rs";
        let rust = pkg.file(path).unwrap().to_owned();
        for changed in [
            rust.replace("'a'", "'z'"),
            rust.replace("'c'", "'d'"),
            rust.replace("id as char", "DEMO.mark"),
            rust.replace("id as char", "'b'"),
        ] {
            assert_ne!(changed, rust);
            pkg.add(path, changed);
            assert!(select_package(&pkg, &target, NESTED).is_err());
        }
        for source in [
            leaf.replace("static TABLE", "static mut TABLE"),
            leaf.replace("'a'", "{ 'a' }"),
            leaf.replace("'c'", "TABLE[0]"),
            leaf.replace("id as char", "DEMO.mark"),
        ] {
            assert!(super::super::select(&format!("#![total]\n{source}"), None, "mirror").is_err());
        }
    }

    #[test]
    fn predicate_calls_require_the_exact_local_helper_even_for_single_selection() {
        let root = "#![total]\npub mod nested; pub fn carry(n: u8) -> u8 { 9 }";
        let leaf = "fn carry<level z>(v: u8) -> u8 where z >= 1, logic z
                ensures { specs.Preserves v result } { v }
            pub fn mirror<level h>(b: u8) -> u8 where h >= 1, logic h
                ghost color: { ℕ → Type 0 }
                requires { color b } ensures { color result } { carry(b) }";
        let module = "from Prim.Native.Nat use ℕ
abbrev pub Preserves : (lo hi : ℕ) → Type 1
Preserves lo hi = (Family : ℕ → Type 0) → Family lo → Family hi";
        let (mut pkg, target) = package(root, leaf);
        const SPEC: &str = "formal/rattle/specs/Lib.antt";
        const RUST: &str = "src/nested/ops.rs";
        assert!(select_package(&pkg, &target, NESTED).is_err());
        pkg.add(SPEC, module.replace("Family hi", "Family lo"));
        assert!(select_package(&pkg, &target, NESTED).is_err());
        pkg.add(SPEC, module.into());
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::PredicateCall("carry".into()))
        );
        let rust = pkg.file(RUST).unwrap().to_owned();
        for changed in [
            rust.replace("carry(b)", "b"),
            rust.replace("carry(b)", "crate::carry(b)"),
            rust.replace("carry(b)", "carry(0)"),
            rust.replace("{ v }", "{ 0 }"),
            rust.replace("fn carry", "#[track_caller] fn carry"),
            rust.replace("fn carry", "fn different"),
        ] {
            assert_ne!(changed, rust);
            pkg.add(RUST, changed);
            assert!(select_package(&pkg, &target, NESTED).is_err());
        }
        for changed in [
            leaf.replace("specs.Preserves v result", "result ≡ v"),
            leaf.replace("specs.Preserves v result", "specs.Preserves result v"),
            leaf.replace("{ v }", "{ 0 }"),
            leaf.replace("{ v }", "{ mirror(v) }"),
        ] {
            let (mut pkg, target) = package(root, &changed);
            pkg.add(SPEC, module.into());
            assert!(select_package(&pkg, &target, NESTED).is_err(), "{changed}");
        }
    }

    #[test]
    fn natural_chains_require_unchanged_generated_helpers_in_the_same_module() {
        let root = "#![total]\npub mod nested; pub fn carry(n: u8) -> u8 { 9 }";
        let leaf = "fn carry(z: u8) -> u8 ghost g: { ℕ }
                requires { z < g } ensures { result < g } { z }
            fn relay(n: u8) -> u8 ghost h: { ℕ }
                requires { n < h } ensures { result < h + 8 }
                { let temp = carry(n); carry(temp) }
            pub fn mirror() -> u8 ensures { result < 16 } { relay(7) }";
        let (mut pkg, target) = package(root, leaf);
        let proof = select_package(&pkg, &target, NESTED).unwrap();
        let Contract::Natural(n) = proof else {
            panic!("expected natural contract")
        };
        let spec = n.spec(NESTED).replacen("__ROOT__", NESTED, 1);
        for name in ["carry", "relay", "mirror"] {
            assert!(spec.contains(&format!("rust-path-v1::nested::ops::{name}")));
        }
        let path = "src/nested/ops.rs";
        let rust = pkg.file(path).unwrap().to_owned();
        for changed in [
            rust.replace("{ z }", "{ 0 }"),
            rust.replace("fn carry", "#[track_caller] fn carry"),
            rust.replace("carry(temp)", "crate::carry(temp)"),
            rust.replace("carry(temp)", "carry(n)"),
            rust.replace("relay(7)", "relay(8)"),
        ] {
            assert_ne!(changed, rust);
            pkg.add(path, changed);
            assert!(select_package(&pkg, &target, NESTED).is_err());
        }
    }

    #[test]
    fn nested_maximum_uses_only_the_archived_crate_specification() {
        let (mut pkg, target) = package(
            "pub mod nested;",
            "#[total] pub fn pick(x: u8, y: u8) -> u8
             ensures { result ≡ specs.upper x y } { if x < y { y } else { x } }",
        );
        let spec = "from Prim.Native.Nat use ℕ
from native.Bool use ltb
from std.Bool use cond
abbrev pub upper : ℕ → ℕ → ℕ
upper x y = cond (ltb x y) y x";
        let path = "nested::ops::pick";
        pkg.add("formal/rattle/src/nested/specs/Lib.antt", spec.into());
        assert!(select_package(&pkg, &target, path).is_err());
        pkg.add("formal/rattle/specs/Lib.antt", spec.into());
        assert_eq!(select_package(&pkg, &target, path), Ok(Contract::Maximum));
        let generated = "src/nested/ops.rs";
        let rust = pkg.file(generated).unwrap().to_owned();
        pkg.add(generated, rust.replace("u8", "u16"));
        assert!(select_package(&pkg, &target, path).is_err());
        pkg.add(generated, rust);
        pkg.add(
            "formal/rattle/specs/Lib.antt",
            spec.replace(") y x", ") x y"),
        );
        assert!(select_package(&pkg, &target, path).is_err());
    }

    #[test]
    fn totality_must_be_on_the_root_or_selected_function() {
        let (pkg, target) = package("pub mod nested;", &format!("#[total] {LEAF}"));
        assert_eq!(
            select_package(&pkg, &target, NESTED),
            Ok(Contract::Identity)
        );
        let (pkg, target) = package("pub mod nested; #[total] fn other() {}", LEAF);
        assert!(select_package(&pkg, &target, NESTED).is_err());
    }

    #[test]
    fn excludes_ambiguous_or_conditional_declarations() {
        for source in [
            "mod specs;",
            "mod r#result;",
            "mod nested; struct nested;",
            "mod nested; fn r#nested() {}",
            "mod nested; use other::*;",
            "mod nested; use other::ops as specs;",
            "mod nested {}",
            "mod r#nested;",
            "#[cfg(unix)] mod nested;",
            "#[cfg_attr(test, path = \"alt.rt\")] mod nested;",
            "#[path = \"alt.rt\"] mod nested;",
            "expand!(); mod nested;",
            "mod nested; fn other() { produce!(); }",
        ] {
            assert!(
                declarations(&syn::parse_file(source).unwrap(), false).is_err(),
                "{source}"
            );
        }
    }

    #[test]
    fn verifies_files_and_declarations_on_both_sides() {
        let (mut pkg, mut target) = package("#![total]\npub mod nested;", LEAF);
        let input = "src/nested/ops.rt";
        target.files.get_mut(input).unwrap().output = "src/other.rs".into();
        assert!(select_package(&pkg, &target, NESTED).is_err());
        target.files.get_mut(input).unwrap().output = "src/nested/ops.rs".into();
        pkg.add("src/nested.rs", "pub mod other;".into());
        assert!(select_package(&pkg, &target, NESTED).is_err());
        pkg.add("src/nested.rs", "pub mod ops;".into());
        assert!(select_package(&pkg, &target, NESTED).is_ok());
        pkg.add(
            "formal/rattle/src/nested/ops.rt",
            format!("// changed\n{LEAF}"),
        );
        assert!(select_package(&pkg, &target, NESTED).is_err());
        pkg.add("formal/rattle/src/nested/ops.rt", LEAF.into());
        let meta = target.files.remove(input).unwrap();
        target.files.insert("src/nested/ops/mod.rt".into(), meta);
        assert!(select_package(&pkg, &target, NESTED).is_err());
    }
}
