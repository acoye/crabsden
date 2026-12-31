//! Local glob bindings survive selection only when the declaration is
//! unambiguous and every step of its import path is visible.
use crabsden::{Result, project, to_rust};
use std::{fs, process::Command};

fn select(source: &str) -> Result<String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lib.rs");
    fs::write(&file, source).unwrap();
    let pkg = project::convert(&file, "example", Some("crate::app::run"), false, None)?;
    Ok(pkg.file("src/lib.rt").unwrap().to_owned())
}

// Compare every byte, including the wraparound, using only original test
// fixtures and their Rust projections. Never build an input project.
fn round_trip(source: &str, step: u8) {
    let dir = tempfile::tempdir().unwrap();
    let rt = select(source).unwrap();
    let output = to_rust(&rt, "example").unwrap();
    for (body, entry) in [
        (source, "app::run"),
        (output.file("src/lib.rs").unwrap(), "run"),
    ] {
        let harness = format!(
            "{body}\nfn main() {{ for n in 0..=u8::MAX {{ assert_eq!({entry}(n), n.wrapping_add({step})); }} }}"
        );
        fs::write(dir.path().join("proof.rs"), harness).unwrap();
        let executable = dir
            .path()
            .join(format!("compare{}", std::env::consts::EXE_SUFFIX));
        let build = Command::new("rustc")
            .current_dir(dir.path())
            .env("RUSTUP_TOOLCHAIN", "stable")
            .args(["--edition=2024", "--forbid=unsafe_code", "proof.rs", "-o"])
            .arg(&executable)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        assert!(
            Command::new(&executable)
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn parent_imports_keep_private_constants_patterns_and_impls() {
    round_trip(
        r#"
        const STEP:u8 = 3;
        struct Byte(u8);
        impl Byte { fn advance(self)->u8 { self.0.wrapping_add(STEP) } }
        fn skip()->u8 { 9 }
        mod app {
            use super::*;
            pub fn run(n:u8)->u8 {
                let skip = |value| Byte(value);
                match n { STEP => 6, other => skip(other).advance() }
            }
        }
    "#,
        3,
    );
    assert!(select("mod app {use crate::*; fn run() {}}").is_ok());
}

#[test]
fn explicit_names_shadow_conflicts_and_transitive_diamonds_keep_one_origin() {
    round_trip(
        r#"
        mod a {pub const N:u8=29; pub const K:u8=7; pub fn extra()->u8{20}}
        mod b {pub const N:u8=17; pub const K:u8=9; pub fn extra()->u8{30}}
        mod hidden {pub(crate) const S:u8=2;}
        mod left {pub(crate) use super::hidden::*;}
        mod right {pub(crate) use crate::hidden::*;}
        mod facade {pub(crate) use crate::{left::*,right::*};}
        mod app {
            use crate::{a::*, b::*, facade::*};
            use crate::b::N;
            const K:u8=1;
            pub fn run(n:u8)->u8 { n.wrapping_add(N + K + S) }
        }
    "#,
        20,
    );
}

#[test]
fn traces_module_sources_and_rewritten_aliases_in_a_gated_test() {
    let dir = tempfile::tempdir().unwrap();
    for (file, body) in [
        ("lib.rs", "mod details; mod api; #[cfg(test)] mod checks;"),
        ("details.rs", "pub(crate) fn next(x:u8)->u8 { x + 1 }"),
        (
            "api.rs",
            "pub(crate) use crate::details::next as increment;",
        ),
        (
            "checks.rs",
            "use super::api::*; #[test] fn check() {assert_eq!(increment(4),5);}",
        ),
    ] {
        fs::write(dir.path().join(file), body).unwrap();
    }
    let pkg = project::convert(
        &dir.path().join("lib.rs"),
        "example",
        Some("crate::checks::check"),
        false,
        None,
    )
    .unwrap();
    let evidence = pkg.report().resolution.as_ref().unwrap();
    assert_eq!(
        evidence.modules,
        ["crate", "crate::api", "crate::checks", "crate::details"]
    );
    assert_eq!(evidence.sources.len(), 4);
    let rt = pkg.file("src/lib.rt").unwrap();
    assert!(rt.contains("next") && !rt.contains("increment"), "{rt}");
}

#[test]
fn conflicting_transitive_imports_and_hidden_bindings_do_not_resolve() {
    for case in [
        "mod a {pub const N:u8=1;} mod b {pub const N:u8=2;} mod app {use crate::{a::*,b::*}; fn run()->u8{N}}",
        "mod a {pub const N:u8=1;} mod b {pub const N:u8=2;} mod layer {pub use crate::{a::*,b::*};} mod app {use super::layer::*; fn run()->u8{N}}",
        "mod a {const N:u8=1;} mod app {use crate::a::*; fn run()->u8{N}}",
        "mod a {pub const N:u8=1;} mod layer {use crate::a::*;} mod app {fn run()->u8{super::layer::N}}",
        "mod a {pub const N:u8=1;} mod layer {use crate::a::*;} mod app {use super::layer::*; fn run()->u8{N}}",
        "mod a {mod hidden {pub const N:u8=1;}} mod app {use crate::a::hidden::*; fn run()->u8{N}}",
        "mod a {pub struct X(u8);} mod app {use crate::a::*; fn run(){let _=X(1);}}",
        "mod a {pub const N:u8=1;} mod app {use super::a::*; fn run()->u8{missing()}}",
        "mod a {pub const N:u8=1;} mod app {use crate::a::*; type N=u8; fn run()->u8{match 2{N=>0,_=>1}}}",
        "mod a {pub const N:u8=1;} mod b {pub(super) mod c {pub(super) use crate::a::*;}} mod app {use crate::b::c::*; fn run()->u8{N}}",
    ] {
        assert!(select(case).is_err(), "{case}");
    }
}

#[test]
fn rejects_opaque_or_conditional_globs_before_flattening() {
    for case in [
        "mod app {use std::cmp::*; fn run(){}}",
        "mod app {use foreign::*; fn run(){}}",
        "mod a {pub enum E {A,B}} mod app {use crate::a::E::*; fn run(){}}",
        "mod a {pub use super::b::*;} mod b {pub use super::a::*;} mod app {use super::a::*; fn run(){}}",
        "mod a {} mod app {#[cfg(unix)] use super::a::*; fn run(){}}",
        "#[cfg(unix)] mod a {} mod app {use super::a::*; fn run(){}}",
        "mod a {pub use unknown::Item;} mod app {use super::a::*; fn run(){}}",
        "mod a {pub use std::io::Read as Stream;} mod app {use super::a::*; fn run(){}}",
        "mod a {pub trait Extra {fn len(&self)->usize;}} mod app {use super::a::*; fn run(){}}",
        "mod a {pub trait Extra {}} mod app {use super::a::*; fn Extra() {} fn run(){}}",
        "mod a {#[macro_export] macro_rules! vec {()=>{42}}} mod app {use crate::*; fn run(){vec!();}}",
        "mod a {macro_rules! vec {()=>{42}} pub(crate) use vec;} mod app {use super::a::*; fn run(){}}",
        "mod a {generate!();} mod app {use super::a::*; fn run(){}}",
    ] {
        assert!(select(case).is_err(), "{case}");
    }
}
