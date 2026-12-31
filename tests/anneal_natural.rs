use crabsden::{
    anneal::{emit_native, emit_native_all},
    crate_target,
};
use std::fs;

fn library(source: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rt"), source).unwrap();
    dir
}

const CHAIN: &str = "#![total]
pub fn echo(key: u8) -> u8
    ghost cap: { ℕ } requires { key < cap } ensures { result < cap }
    { key }
pub fn relay(x: u8) -> u8
    ghost bound: { ℕ } requires { x < bound } ensures { result < bound + 7 }
    { let saved = echo(x); echo(saved) }
pub fn sample() -> u8 ensures { result < 263 } { relay(255) }
pub fn wrap(index: u8) -> u8 ensures { result < index + 1 } { echo(index) }";

#[test]
fn inventory_retains_natural_quantification_including_bounds_beyond_a_byte() {
    let input = library(CHAIN);
    let pkg = emit_native_all(input.path(), "sample").unwrap();
    let formal = pkg.report().formal.as_ref().unwrap();
    assert_eq!(formal.status, "proof_generated_unverified");
    assert_eq!(formal.selected_units.len(), 4);
    for (job, (expected, term)) in formal.selected_units.iter().zip([
        ("ghost_bound_u8", "guarded (entryProgForBody p 0)"),
        ("ghost_relay_u8", "(input x) x (limit + 7)"),
        ("ghost_literal_u8", "initial.toNat < 256 ∧ 256 + 7 = 263"),
        ("ghost_call_u8", "(input x) x (x.toNat + 1)"),
    ]) {
        assert_eq!(job.unit.postcondition, expected);
        assert!(job.unit.byte_interval.is_none());
        assert_eq!(job.unit.mir_profile, 1);
        assert!(job.unit.audit.is_none());
        let spec = pkg.file(&format!("{}/Spec.lean", job.proof_root)).unwrap();
        for required in [
            term,
            "∀ (x : BitVec 8) (limit : Nat), x.toNat < limit →",
            "out = result y ∧ y.toNat < limit",
            "SatisfiesPost p q (bounded limit) ∧ ¬ Diverges p q",
            "SatisfiesPost p q (fun out => out = result x)",
            "Behavior p q (result x)",
            "p.entryDefId = 0",
        ] {
            assert!(spec.contains(required), "{required}");
        }
        let proof = pkg.file(&format!("{}/Proof.lean", job.proof_root)).unwrap();
        assert!(!proof.contains("-- INCLUDE"));
        assert!(!proof.contains("__"));
    }
    assert_eq!(
        pkg.report()
            .obligations
            .iter()
            .filter(|o| o.contains("logical natural"))
            .count(),
        2
    );
}

#[test]
fn single_selection_checks_both_helpers_and_the_exact_literal_pick() {
    for s in [
        CHAIN.replace("key < cap", "key ≤ cap"),
        CHAIN.replace("result < cap", "result ≡ key"),
        CHAIN.replace("pub fn echo", "#[partial] pub fn echo"),
        CHAIN.replace("{ key }", "{ 0 }"),
        CHAIN.replace("echo(saved)", "echo(x)"),
        CHAIN.replace("echo(saved)", "relay(saved)"),
        CHAIN.replace("bound + 7", "bound + 8"),
        CHAIN.replace("relay(255)", "relay(254)"),
        CHAIN.replace("relay(255)", "relay(0xff)"),
        CHAIN.replace("relay(255)", "self::relay(255)"),
        CHAIN.replace("relay(255)", "echo(255)"),
        CHAIN.replace("263", "256"),
        CHAIN.replace("263", "262"),
    ] {
        let input = library(&s);
        assert!(
            emit_native(input.path(), "sample", "sample").is_err(),
            "{s}"
        );
    }
}

#[test]
fn compact_core_brand_support_does_not_expand_selected_scope() {
    let input = library(&format!(
        "{CHAIN}
        use core::marker::Brand;
        trait Class {{ ghost number: {{ ℕ }}; }}
        impl Class for Brand {{ ghost number = {{ 19 }}; }}
        fn consume<T: Class>() {{}}"
    ));
    let pkg = emit_native(input.path(), "sample", "wrap").unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(rust.contains("use crate::__rr_sync::Brand;"));
    assert!(rust.contains("#[derive(Clone, Copy)]"));
    assert_eq!(rust.matches("struct Brand;").count(), 1);
    assert!(!rust.contains("Mutex"));
    assert!(!pkg.file("anneal/Spec.lean").unwrap().contains("Brand"));
    assert!(emit_native_all(input.path(), "sample").is_err());
    let shadowed = library(
        "mod core { pub mod marker { pub struct Brand; } }
        use core::marker::Brand; pub fn token() -> Brand { Brand }",
    );
    let pkg = crate_target::to_rust(shadowed.path(), "sample", None).unwrap();
    assert!(!pkg.file("src/lib.rs").unwrap().contains("__rr_sync"));
    let mixed = library(
        "mod core { pub mod marker { pub struct Brand; } }
        use core::marker::Brand;
        use std::sync::Mutex;
        pub fn token() -> Mutex<Brand> { Mutex::new(Brand) }",
    );
    let pkg = crate_target::to_rust(mixed.path(), "sample", None).unwrap();
    let rust = pkg.file("src/lib.rs").unwrap();
    assert!(rust.contains("use core::marker::Brand;"));
    assert!(rust.contains("use crate::__rr_sync::Mutex;"));
}

#[test]
fn root_extern_aliases_cannot_replace_a_childs_nonzero_brand() {
    // Both traversal orders matter. Aliases in the crate root participate
    // in the extern prelude even when the child names an absolute path.
    for (alias, child, path) in [
        ("core", "early", "core::marker::Brand"),
        ("r#core", "tail", "::core::marker::Brand"),
        ("std", "token", "std::marker::Brand"),
    ] {
        let input = library(&format!(
            "extern crate self as {alias};
             pub mod marker {{ pub struct Brand(pub u8); }}
             mod {child};
             pub fn width() -> usize {{ {child}::width() }}"
        ));
        let host = if alias == "std" { "core" } else { "std" };
        fs::write(
            input.path().join(format!("src/{child}.rt")),
            format!("use {path}; pub fn width() -> usize {{ {host}::mem::size_of::<Brand>() }}"),
        )
        .unwrap();
        assert_eq!(
            crate_target::to_rust(input.path(), "sample", None)
                .unwrap_err()
                .code,
            "sync-runtime",
            "{path}"
        );
    }
}

#[test]
fn ordinary_root_module_does_not_shadow_another_files_extern_prelude() {
    let input = library(
        "mod core { pub mod marker { pub struct Brand(pub u8); } }
         mod child;
         pub fn width() -> usize { child::width() }",
    );
    fs::write(
        input.path().join("src/child.rt"),
        "pub fn width() -> usize { std::mem::size_of::<core::marker::Brand>() }",
    )
    .unwrap();
    let pkg = crate_target::to_rust(input.path(), "sample", None).unwrap();
    assert!(
        pkg.file("src/child.rs")
            .unwrap()
            .contains("crate::__rr_sync::Brand")
    );
}

#[test]
fn core_and_standard_tokens_share_one_nominal_type_across_modules() {
    let input = library(
        "use std::marker::Brand;
        mod nested;
        pub fn token() -> Brand { nested::both().1 }",
    );
    fs::write(
        input.path().join("src/nested.rt"),
        "use ::core::marker::Brand as Token;
        pub fn both() -> (Token, core::marker::Brand) { let t = Token; (t, t) }",
    )
    .unwrap();
    let pkg = crate_target::to_rust(input.path(), "sample", None).unwrap();
    assert_eq!(
        pkg.file("src/lib.rs")
            .unwrap()
            .matches("struct Brand;")
            .count(),
        1
    );
    assert!(
        pkg.file("src/nested.rs")
            .unwrap()
            .contains("crate::__rr_sync::Brand as Token")
    );
}
